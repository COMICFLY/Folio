//! Complete WeChat PC v3 decrypted SQLite backend covering all 14 v3 databases:
//! `MicroMsg.db`, `Multi/MSG*.db`, `OpenIMContact.db`, `OpenIMMsg.db`, `OpenIMMedia.db`,
//! `PublicMsg.db`, `Misc.db`, `Multi/MediaMSG*.db`, `Emotion.db`,
//! `HardLinkImage.db`, `HardLinkVideo.db`, `HardLinkFile.db`, `Favorite.db`, `Audio2Text.db`.

use crate::compression::decompress_v3_lz4;
use crate::merge::merge_db_dir;
use crate::xml_parser::build_payload;
use rayon::prelude::*;
use rusqlite::{Connection, OpenFlags};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use wx_core::{
    Contact, ContactType, DataBaseBackend, FavoriteItem, Gender, HardLinkMedia, Message,
    MessageType, Result, SessionSummary, TimeRange, WeChatVersion, WxError, proto_wire,
};

pub struct DatabaseV3 {
    db_dir: PathBuf,
    micro_msg_path: PathBuf,
    open_im_contact_path: PathBuf,
    open_im_msg_path: PathBuf,
    open_im_media_path: PathBuf,
    public_msg_path: PathBuf,
    misc_path: PathBuf,
    emotion_path: PathBuf,
    hardlink_image_path: PathBuf,
    hardlink_video_path: PathBuf,
    hardlink_file_path: PathBuf,
    favorite_path: PathBuf,
    audio2text_path: PathBuf,
    msg_db_paths: Vec<PathBuf>,
    media_db_paths: Vec<PathBuf>,
    contact_cache: OnceLock<HashMap<String, Contact>>,
}

impl DatabaseV3 {
    pub fn open(db_dir: impl AsRef<Path>) -> Result<Self> {
        let dir = db_dir.as_ref().to_path_buf();
        let find = |names: &[&str]| -> PathBuf {
            names
                .iter()
                .map(|n| dir.join(n))
                .find(|p| p.exists())
                .unwrap_or_else(|| dir.join(names[0]))
        };

        let mut msg_db_paths = collect_series_dbs(&dir, "MSG");
        msg_db_paths.sort();
        let mut media_db_paths = collect_series_dbs(&dir, "MediaMSG");
        media_db_paths.sort();

        Ok(Self {
            micro_msg_path: find(&["MicroMsg.db", "Msg/MicroMsg.db"]),
            open_im_contact_path: find(&["OpenIMContact.db", "Msg/OpenIMContact.db"]),
            open_im_msg_path: find(&["OpenIMMsg.db", "Msg/OpenIMMsg.db"]),
            open_im_media_path: find(&["OpenIMMedia.db", "Msg/OpenIMMedia.db"]),
            public_msg_path: find(&["PublicMsg.db", "Msg/PublicMsg.db"]),
            misc_path: find(&["Misc.db", "Msg/Misc.db"]),
            emotion_path: find(&["Emotion.db", "Msg/Emotion.db"]),
            hardlink_image_path: find(&["HardLinkImage.db", "Msg/HardLinkImage.db"]),
            hardlink_video_path: find(&["HardLinkVideo.db", "Msg/HardLinkVideo.db"]),
            hardlink_file_path: find(&["HardLinkFile.db", "Msg/HardLinkFile.db"]),
            favorite_path: find(&["Favorite.db", "Msg/Favorite.db"]),
            audio2text_path: find(&["Audio2Text.db", "Msg/Audio2Text.db"]),
            msg_db_paths,
            media_db_paths,
            contact_cache: OnceLock::new(),
            db_dir: dir,
        })
    }

    fn contact_map(&self) -> &HashMap<String, Contact> {
        self.contact_cache.get_or_init(|| {
            self.load_contacts_internal(true)
                .unwrap_or_default()
                .into_iter()
                .map(|c| (c.wxid.clone(), c))
                .collect()
        })
    }

    /// Decode WeChat PC v3 `Contact.ExtraBuf` TLV binary (gender, signature, (country, province, city)).
    fn decode_v3_extra_buf(buf: &[u8]) -> (Gender, String, (String, String, String)) {
        let mut gender = Gender::Unknown;
        let mut signature = String::new();
        let mut country = String::new();
        let mut province = String::new();
        let mut city = String::new();

        let mut i = 0usize;
        while i + 5 <= buf.len() {
            let tag = &buf[i..i + 4];
            let typ = buf[i + 4];
            i += 5;
            match typ {
                0x04 if i + 4 <= buf.len() => {
                    let v = u32::from_le_bytes(buf[i..i + 4].try_into().unwrap());
                    i += 4;
                    if tag == [0x74, 0x75, 0x2C, 0x06] {
                        gender = match v {
                            1 => Gender::Male,
                            2 => Gender::Female,
                            _ => Gender::Unknown,
                        };
                    }
                }
                0x18 if i + 4 <= buf.len() => {
                    let n = u32::from_le_bytes(buf[i..i + 4].try_into().unwrap()) as usize;
                    i += 4;
                    if i + n > buf.len() {
                        break;
                    }
                    let raw = &buf[i..i + n];
                    i += n;
                    let u16s: Vec<u16> = raw
                        .chunks_exact(2)
                        .map(|c| u16::from_le_bytes([c[0], c[1]]))
                        .take_while(|&v| v != 0)
                        .collect();
                    let s = String::from_utf16_lossy(&u16s).trim().to_string();
                    match tag {
                        [0x46, 0xCF, 0x10, 0xC4] => signature = s,
                        [0xA4, 0xD9, 0x02, 0x4A] => country = s,
                        [0xE2, 0xEA, 0xA8, 0xD1] => province = s,
                        [0x1D, 0x02, 0x5B, 0xBF] => city = s,
                        _ => {}
                    }
                }
                _ => break,
            }
        }
        (gender, signature, (country, province, city))
    }

    /// Load contacts from `MicroMsg.db` + `OpenIMContact.db`.
    /// When `include_group_strangers` is `false`, excludes non-friend group members (`Type == 4`)
    /// and deleted/inactive rows (`Type == 0` / `DelFlag != 0`) not present in `Session`, so
    /// contact lists and total counts accurately reflect real friends, groups, and active chats.
    fn load_contacts_internal(&self, include_group_strangers: bool) -> Result<Vec<Contact>> {
        let mut contacts = Vec::new();
        let labels = self.load_label_map();

        if self.micro_msg_path.exists() {
            let conn = Self::open_ro(&self.micro_msg_path)?;
            let session_set: std::collections::HashSet<String> = if include_group_strangers {
                std::collections::HashSet::new()
            } else {
                conn.prepare("SELECT strUsrName FROM Session")
                    .ok()
                    .and_then(|mut s| {
                        s.query_map([], |r| r.get::<_, String>(0))
                            .ok()
                            .map(|rows| rows.flatten().collect())
                    })
                    .unwrap_or_default()
            };

            let query_full = "SELECT c.UserName, c.Alias, c.Type, c.Remark, c.NickName,
                        COALESCE(h.smallHeadImgUrl, ''), COALESCE(h.bigHeadImgUrl, ''),
                        COALESCE(c.LabelIDList, ''), c.ExtraBuf, COALESCE(c.DelFlag, 0)
                 FROM Contact c
                 LEFT JOIN ContactHeadImgUrl h ON c.UserName = h.usrName";
            let query_with_labels =
                "SELECT c.UserName, c.Alias, c.Type, c.Remark, c.NickName,
                        COALESCE(h.smallHeadImgUrl, ''), COALESCE(h.bigHeadImgUrl, ''),
                        COALESCE(c.LabelIDList, ''), NULL, 0
                 FROM Contact c
                 LEFT JOIN ContactHeadImgUrl h ON c.UserName = h.usrName";
            let query_basic = "SELECT c.UserName, c.Alias, c.Type, c.Remark, c.NickName,
                        COALESCE(h.smallHeadImgUrl, ''), COALESCE(h.bigHeadImgUrl, ''), '', NULL, 0
                 FROM Contact c
                 LEFT JOIN ContactHeadImgUrl h ON c.UserName = h.usrName";

            let mut stmt = conn
                .prepare(query_full)
                .or_else(|_| conn.prepare(query_with_labels))
                .or_else(|_| conn.prepare(query_basic))
                .map_err(|e| WxError::Database(e.to_string()))?;

            let rows = stmt
                .query_map([], |row| {
                    let wxid: String = row.get(0)?;
                    let flag = row.get::<_, Option<i32>>(2)?.unwrap_or(0);
                    let del_flag = row.get::<_, Option<i32>>(9)?.unwrap_or(0);
                    let label_ids = row.get::<_, Option<String>>(7)?.unwrap_or_default();
                    let extra_buf = row.get::<_, Option<Vec<u8>>>(8)?.unwrap_or_default();
                    let (gender, signature, region) = if extra_buf.is_empty() {
                        (Gender::Unknown, String::new(), (String::new(), String::new(), String::new()))
                    } else {
                        Self::decode_v3_extra_buf(&extra_buf)
                    };
                    let label_list: Vec<String> = label_ids
                        .split(',')
                        .filter(|s| !s.is_empty())
                        .map(|id| labels.get(id).cloned().unwrap_or_else(|| id.to_string()))
                        .collect();
                    let contact_type = if wxid.ends_with("@chatroom") {
                        ContactType::Chatroom
                    } else if wxid.starts_with("gh_") {
                        ContactType::Public
                    } else if wxid.ends_with("@openim") {
                        ContactType::OpenIm
                    } else {
                        ContactType::Normal
                    };
                    Ok((
                        del_flag,
                        Contact {
                            wxid,
                            alias: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                            flag,
                            remark: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                            nickname: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                            small_head_img_url: row.get::<_, Option<String>>(5)?.unwrap_or_default(),
                            big_head_img_url: row.get::<_, Option<String>>(6)?.unwrap_or_default(),
                            contact_type,
                            gender,
                            signature,
                            region,
                            label_list,
                            ..Contact::default()
                        },
                    ))
                })
                .map_err(|e| WxError::Database(e.to_string()))?;

            for (del_flag, c) in rows.flatten() {
                if !include_group_strangers {
                    if del_flag != 0 {
                        continue;
                    }
                    let is_real_friend = (c.flag & 1) != 0;
                    let is_chatroom = c.contact_type == ContactType::Chatroom;
                    let in_session = session_set.contains(&c.wxid);
                    // Exclude group-chat strangers (`Type == 4`) & non-contact rows (`Type == 0`)
                    if !is_real_friend && !is_chatroom && !in_session {
                        continue;
                    }
                }
                contacts.push(c);
            }
        }

        // Append Enterprise WeChat OpenIM contacts if present
        if self.open_im_contact_path.exists()
            && let Ok(conn) = Self::open_ro(&self.open_im_contact_path)
            && let Ok(mut stmt) = conn.prepare(
                "SELECT UserName, NickName, Type, Remark, BigHeadImgUrl, SmallHeadImgUrl
                 FROM OpenIMContact WHERE Type != 0 AND Type != 4",
            )
            && let Ok(rows) = stmt.query_map([], |r| {
                Ok(Contact {
                    wxid: r.get(0)?,
                    nickname: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    flag: r.get::<_, Option<i32>>(2)?.unwrap_or(0),
                    remark: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    big_head_img_url: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                    small_head_img_url: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                    contact_type: ContactType::OpenIm,
                    ..Contact::default()
                })
            })
        {
            contacts.extend(rows.filter_map(|r| r.ok()));
        }

        Ok(contacts)
    }

    fn open_ro(path: &Path) -> Result<Connection> {
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| WxError::Database(format!("open {}: {e}", path.display())))
    }

    fn load_label_map(&self) -> HashMap<String, String> {
        let mut map = HashMap::new();
        let Ok(conn) = Self::open_ro(&self.micro_msg_path) else {
            return map;
        };
        let Ok(mut stmt) = conn.prepare("SELECT LabelId, LabelName FROM ContactLabel") else {
            return map;
        };
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0).map(|v| v.to_string()).unwrap_or_default(),
                r.get::<_, String>(1).unwrap_or_default(),
            ))
        }) {
            for (k, v) in rows.flatten() {
                map.insert(k, v);
            }
        }
        map
    }

    #[allow(clippy::too_many_arguments)]
    fn parse_row(
        local_id: i64,
        server_id: i64,
        msg_type_raw: i64,
        sub_type: i64,
        is_sender: bool,
        timestamp: i64,
        sequence: i64,
        status: i32,
        talker: String,
        str_content: String,
        bytes_extra: Vec<u8>,
        compress_content: Vec<u8>,
        contact_map: &HashMap<String, Contact>,
    ) -> Message {
        let msg_type = MessageType::from_v3(msg_type_raw, sub_type);
        let effective_content = if !compress_content.is_empty()
            && (str_content.is_empty()
                || (msg_type_raw == 49 && !str_content.contains("<appmsg")))
        {
            decompress_v3_lz4(&compress_content).unwrap_or(str_content)
        } else {
            str_content
        };

        let mut sender_id = if is_sender {
            "me".to_string()
        } else {
            talker.clone()
        };

        let mut payload = build_payload(msg_type, msg_type_raw, &effective_content);

        // Extract local media paths from `BytesExtra` protobuf (key=3 thumb, key=4 original)
        if !bytes_extra.is_empty()
            && let Ok(pairs) = proto_wire::decode_bytes_extra(&bytes_extra)
        {
            if talker.ends_with("@chatroom")
                && !is_sender
                && let Some((_, wxid)) = pairs.iter().find(|(k, _)| *k == 1)
            {
                sender_id = wxid.clone();
            }
            let p_thumb = pairs
                .iter()
                .find(|(k, _)| *k == 3)
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            let p_orig = pairs
                .iter()
                .find(|(k, _)| *k == 4)
                .map(|(_, v)| v.clone())
                .unwrap_or_default();

            match &mut payload {
                wx_core::MessagePayload::Image {
                    path, thumb_path, ..
                }
                | wx_core::MessagePayload::Video {
                    path, thumb_path, ..
                } => {
                    if !p_orig.is_empty() {
                        *path = p_orig;
                    }
                    if !p_thumb.is_empty() {
                        *thumb_path = p_thumb;
                    }
                }
                wx_core::MessagePayload::File { path, .. } => {
                    if !p_orig.is_empty() {
                        *path = p_orig;
                    } else if !p_thumb.is_empty() {
                        *path = p_thumb;
                    }
                }
                _ => {}
            }
        }

        let display_name = contact_map
            .get(&sender_id)
            .map(|c| c.display_name().to_string())
            .unwrap_or_else(|| sender_id.clone());

        let xml_content = if matches!(msg_type, MessageType::Text | MessageType::System) {
            String::new()
        } else {
            effective_content
        };

        Message {
            local_id,
            server_id,
            sort_seq: sequence,
            timestamp,
            str_time: Message::format_timestamp(timestamp),
            msg_type,
            talker_id: talker,
            is_sender,
            sender_id,
            display_name,
            avatar_src: String::new(),
            status,
            payload,
            xml_content,
        }
    }

    fn query_msg_table(
        &self,
        db_path: &Path,
        table: &str,
        sub_type_col: &str,
        has_compress: bool,
        username: &str,
        time_range: Option<TimeRange>,
        limit_latest: Option<usize>,
        contact_map: &HashMap<String, Contact>,
    ) -> (Vec<Message>, usize) {
        let Ok(conn) = Self::open_ro(db_path) else {
            return (Vec::new(), 0);
        };
        let compress_expr = if has_compress {
            "CompressContent"
        } else {
            "NULL"
        };

        // Fast indexed path for `MSG` table via `Name2ID` + `MsgTalkerIdSeqIndex(talkerId, sequence DESC)`
        if table == "MSG" {
            let talker_id: Option<i64> = conn
                .query_row(
                    "SELECT rowid FROM Name2ID WHERE UsrName = ?1",
                    [username],
                    |r| r.get(0),
                )
                .ok();
            // If Name2ID exists and user isn't in it, skip this shard immediately (0ms!)
            let has_name2id: bool = conn
                .query_row(
                    "SELECT 1 FROM sqlite_master WHERE type='table' AND name='Name2ID'",
                    [],
                    |_| Ok(true),
                )
                .unwrap_or(false);
            if has_name2id {
                let Some(tid) = talker_id else {
                    return (Vec::new(), 0);
                };
                let shard_count: usize = conn
                    .query_row(
                        "SELECT COUNT(*) FROM MSG WHERE TalkerId = ?1",
                        [tid],
                        |r| r.get::<_, i64>(0),
                    )
                    .unwrap_or(0) as usize;
                if shard_count == 0 {
                    return (Vec::new(), 0);
                }

                let sql = if let Some(lim) = limit_latest {
                    format!(
                        "SELECT localId, MsgSvrID, Type, {sub_type_col}, IsSender, CreateTime,
                                COALESCE(Sequence, CreateTime * 1000), COALESCE(Status, 0),
                                StrTalker, StrContent, BytesExtra, {compress_expr}
                         FROM MSG WHERE TalkerId = ?1 ORDER BY Sequence DESC LIMIT {lim}"
                    )
                } else {
                    format!(
                        "SELECT localId, MsgSvrID, Type, {sub_type_col}, IsSender, CreateTime,
                                COALESCE(Sequence, CreateTime * 1000), COALESCE(Status, 0),
                                StrTalker, StrContent, BytesExtra, {compress_expr}
                         FROM MSG WHERE TalkerId = ?1 ORDER BY Sequence ASC"
                    )
                };
                if let Ok(mut stmt) = conn.prepare(&sql)
                    && let Ok(rows) = stmt.query_map([tid], |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, Option<i64>>(1)?.unwrap_or(0),
                            row.get::<_, i64>(2)?,
                            row.get::<_, Option<i64>>(3)?.unwrap_or(0),
                            row.get::<_, i64>(4)? != 0,
                            row.get::<_, i64>(5)?,
                            row.get::<_, Option<i64>>(6)?.unwrap_or(0),
                            row.get::<_, Option<i32>>(7)?.unwrap_or(0),
                            row.get::<_, String>(8)?,
                            row.get::<_, Option<String>>(9)?.unwrap_or_default(),
                            row.get::<_, Option<Vec<u8>>>(10)?.unwrap_or_default(),
                            row.get::<_, Option<Vec<u8>>>(11)?.unwrap_or_default(),
                        ))
                    })
                {
                    let mut out = Vec::new();
                    for r in rows.flatten() {
                        if let Some(tr) = time_range
                            && !tr.contains(r.5)
                        {
                            continue;
                        }
                        out.push(Self::parse_row(
                            r.0, r.1, r.2, r.3, r.4, r.5, r.6, r.7, r.8, r.9, r.10, r.11,
                            contact_map,
                        ));
                    }
                    return (out, shard_count);
                }
            }
        }

        // Generic fallback for PublicMsg / ChatCRMsg / test DBs without Name2ID
        let order_clause = if let Some(lim) = limit_latest {
            format!("ORDER BY CreateTime DESC, localId DESC LIMIT {lim}")
        } else {
            "ORDER BY CreateTime ASC, localId ASC".to_string()
        };
        let sql = format!(
            "SELECT localId, MsgSvrID, Type, {sub_type_col}, IsSender, CreateTime,
                    CreateTime * 1000, COALESCE(Status, 0),
                    StrTalker, StrContent, BytesExtra, {compress_expr}
             FROM {table} WHERE StrTalker = ?1 {order_clause}"
        );
        let Ok(mut stmt) = conn.prepare(&sql) else {
            return (Vec::new(), 0);
        };
        let Ok(rows) = stmt.query_map([username], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<i64>>(1)?.unwrap_or(0),
                row.get::<_, i64>(2)?,
                row.get::<_, Option<i64>>(3)?.unwrap_or(0),
                row.get::<_, i64>(4)? != 0,
                row.get::<_, i64>(5)?,
                row.get::<_, Option<i64>>(6)?.unwrap_or(0),
                row.get::<_, Option<i32>>(7)?.unwrap_or(0),
                row.get::<_, String>(8)?,
                row.get::<_, Option<String>>(9)?.unwrap_or_default(),
                row.get::<_, Option<Vec<u8>>>(10)?.unwrap_or_default(),
                row.get::<_, Option<Vec<u8>>>(11)?.unwrap_or_default(),
            ))
        }) else {
            return (Vec::new(), 0);
        };

        let mut out = Vec::new();
        for r in rows.flatten() {
            if let Some(tr) = time_range
                && !tr.contains(r.5)
            {
                continue;
            }
            out.push(Self::parse_row(
                r.0, r.1, r.2, r.3, r.4, r.5, r.6, r.7, r.8, r.9, r.10, r.11, contact_map,
            ));
        }
        let cnt = out.len();
        (out, cnt)
    }
}

impl DataBaseBackend for DatabaseV3 {
    fn version(&self) -> WeChatVersion {
        WeChatVersion::V3
    }

    fn get_sessions(&self) -> Result<Vec<SessionSummary>> {
        if !self.micro_msg_path.exists() {
            return Ok(Vec::new());
        }
        let conn = Self::open_ro(&self.micro_msg_path)?;
        let mut stmt = conn
            .prepare(
                "SELECT strUsrName, COALESCE(strNickName, strUsrName), COALESCE(strContent, ''),
                        COALESCE(nTime, 0), COALESCE(nUnReadCount, 0)
                 FROM Session ORDER BY nTime DESC, nOrder DESC",
            )
            .map_err(|e| WxError::Database(e.to_string()))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(SessionSummary {
                    username: row.get::<_, String>(0).unwrap_or_default(),
                    display_name: row.get::<_, String>(1).unwrap_or_default(),
                    summary: row.get::<_, String>(2).unwrap_or_default(),
                    last_timestamp: row.get::<_, i64>(3).unwrap_or(0),
                    unread_count: row.get::<_, i64>(4).unwrap_or(0),
                })
            })
            .map_err(|e| WxError::Database(e.to_string()))?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    fn get_contacts(&self) -> Result<Vec<Contact>> {
        self.load_contacts_internal(false)
    }

    fn get_contact_by_username(&self, wxid: &str) -> Result<Option<Contact>> {
        Ok(self.contact_map().get(wxid).cloned())
    }

    fn get_chatroom_members(&self, chatroom_wxid: &str) -> Result<Vec<Contact>> {
        if !self.micro_msg_path.exists() {
            return Ok(Vec::new());
        }
        let conn = Self::open_ro(&self.micro_msg_path)?;
        let room_data: Option<Vec<u8>> = conn
            .query_row(
                "SELECT RoomData FROM ChatRoom WHERE ChatRoomName = ?1",
                [chatroom_wxid],
                |row| row.get(0),
            )
            .ok();
        let Some(blob) = room_data else {
            return Ok(Vec::new());
        };
        let members = proto_wire::decode_chatroom_members(&blob)?;
        let contacts = self.contact_map();
        Ok(members
            .into_iter()
            .map(|m| {
                let mut c = contacts.get(&m.wxid).cloned().unwrap_or_else(|| Contact {
                    wxid: m.wxid.clone(),
                    nickname: m.display_name.clone(),
                    ..Contact::default()
                });
                if !m.display_name.is_empty() && c.remark.is_empty() {
                    c.remark = m.display_name;
                }
                c
            })
            .collect())
    }

    fn get_messages(&self, username: &str, time_range: Option<TimeRange>) -> Result<Vec<Message>> {
        let contact_map = self.contact_map();
        let mut all = Vec::new();
        if username.ends_with("@openim") && self.open_im_msg_path.exists() {
            let (rows, _) = self.query_msg_table(
                &self.open_im_msg_path,
                "ChatCRMsg",
                "statusEx",
                false,
                username,
                time_range,
                None,
                contact_map,
            );
            all.extend(rows);
        } else if username.starts_with("gh_") && self.public_msg_path.exists() {
            let (rows, _) = self.query_msg_table(
                &self.public_msg_path,
                "PublicMsg",
                "SubType",
                true,
                username,
                time_range,
                None,
                contact_map,
            );
            all.extend(rows);
        }

        let shard_msgs: Vec<Vec<Message>> = self
            .msg_db_paths
            .par_iter()
            .map(|db_path| {
                self.query_msg_table(
                    db_path,
                    "MSG",
                    "SubType",
                    true,
                    username,
                    time_range,
                    None,
                    contact_map,
                )
                .0
            })
            .collect();
        for chunk in shard_msgs {
            all.extend(chunk);
        }

        all.sort_by_key(|m| (m.timestamp, m.sort_seq, m.local_id));
        Ok(all)
    }

    fn get_latest_messages(&self, username: &str, limit: usize) -> Result<(Vec<Message>, usize)> {
        let contact_map = self.contact_map();
        let mut all = Vec::new();
        let mut total = 0usize;

        if username.ends_with("@openim") && self.open_im_msg_path.exists() {
            let (rows, cnt) = self.query_msg_table(
                &self.open_im_msg_path,
                "ChatCRMsg",
                "statusEx",
                false,
                username,
                None,
                Some(limit),
                contact_map,
            );
            all.extend(rows);
            total += cnt;
        } else if username.starts_with("gh_") && self.public_msg_path.exists() {
            let (rows, cnt) = self.query_msg_table(
                &self.public_msg_path,
                "PublicMsg",
                "SubType",
                true,
                username,
                None,
                Some(limit),
                contact_map,
            );
            all.extend(rows);
            total += cnt;
        }

        let shard_results: Vec<(Vec<Message>, usize)> = self
            .msg_db_paths
            .par_iter()
            .map(|db_path| {
                self.query_msg_table(
                    db_path,
                    "MSG",
                    "SubType",
                    true,
                    username,
                    None,
                    Some(limit),
                    contact_map,
                )
            })
            .collect();
        for (rows, cnt) in shard_results {
            all.extend(rows);
            total += cnt;
        }

        all.sort_by_key(|m| (m.timestamp, m.sort_seq, m.local_id));
        if all.len() > limit {
            let start = all.len() - limit;
            all = all.split_off(start);
        }
        let final_total = total.max(all.len());
        Ok((all, final_total))
    }

    fn get_messages_by_type(
        &self,
        username: &str,
        msg_type: MessageType,
        time_range: Option<TimeRange>,
    ) -> Result<Vec<Message>> {
        Ok(self
            .get_messages(username, time_range)?
            .into_iter()
            .filter(|m| m.msg_type == msg_type)
            .collect())
    }

    fn get_messages_by_keyword(
        &self,
        username: Option<&str>,
        keyword: &str,
        time_range: Option<TimeRange>,
        limit: usize,
    ) -> Result<Vec<Message>> {
        let tokens: Vec<String> = keyword
            .split_whitespace()
            .map(|t| t.to_lowercase())
            .filter(|t| !t.is_empty())
            .collect();

        let fuzzy_match = |text: &str| -> bool {
            if tokens.is_empty() {
                return true;
            }
            let lower = text.to_lowercase();
            // Multi-token AND match OR fuzzy subsequence when single token has >= 2 chars
            if tokens.len() > 1 {
                tokens.iter().all(|t| lower.contains(t))
            } else {
                let needle = &tokens[0];
                if lower.contains(needle) {
                    return true;
                }
                // Subsequence fuzzy match (e.g. "微信导出" matches "微信聊天记录导出")
                let mut chars = lower.chars();
                needle.chars().all(|nc| chars.any(|hc| hc == nc))
            }
        };

        if let Some(u) = username {
            let mut results = Vec::new();
            for m in self.get_messages(u, time_range)? {
                if tokens.is_empty()
                    || fuzzy_match(&m.to_text())
                    || fuzzy_match(&m.display_name)
                {
                    results.push(m);
                }
            }
            // Keep most recent `limit` matches in chronological order
            if results.len() > limit {
                results = results.split_off(results.len() - limit);
            }
            return Ok(results);
        }

        if tokens.is_empty() {
            return Ok(Vec::new());
        }

        // Parallel global fuzzy search across all MSG*.db shards:
        // 1) Fast SQL LIKE on `StrContent` (plain text + uncompressed messages)
        // 2) Parallel decompress scan of `Type=49` rows (merged chats, quotes, links, files, videos)
        let contact_map = self.contact_map();
        let like_patterns: Vec<String> = if tokens.len() > 1 {
            tokens.iter().map(|t| format!("%{t}%")).collect()
        } else {
            let mut pat = String::from("%");
            for ch in tokens[0].chars() {
                pat.push(ch);
                pat.push('%');
            }
            vec![pat]
        };

        let mut where_parts = Vec::with_capacity(like_patterns.len());
        for i in 0..like_patterns.len() {
            where_parts.push(format!("StrContent LIKE ?{}", i + 1));
        }
        let sql_text = format!(
            "SELECT localId, MsgSvrID, Type, SubType, IsSender, CreateTime,
                    CreateTime * 1000, COALESCE(Status, 0),
                    StrTalker, StrContent, BytesExtra, CompressContent
             FROM MSG WHERE Type IN (1, 42, 48, 66, 10000, 11000) AND {} ORDER BY CreateTime DESC LIMIT ?{}",
            where_parts.join(" AND "),
            like_patterns.len() + 1
        );
        let sql_comp = "SELECT localId, MsgSvrID, Type, SubType, IsSender, CreateTime,
                               CreateTime * 1000, COALESCE(Status, 0),
                               StrTalker, StrContent, BytesExtra, CompressContent
                        FROM MSG WHERE Type = 49 AND CompressContent IS NOT NULL
                        ORDER BY CreateTime DESC";

        let shard_hits: Vec<Vec<Message>> = self
            .msg_db_paths
            .par_iter()
            .map(|db_path| {
                let Ok(conn) = Self::open_ro(db_path) else {
                    return Vec::new();
                };
                let mut out = Vec::new();
                let mut seen_ids = std::collections::HashSet::new();

                if let Ok(mut stmt) = conn.prepare(&sql_text) {
                    let mut params: Vec<rusqlite::types::Value> = like_patterns
                        .iter()
                        .map(|p| rusqlite::types::Value::Text(p.clone()))
                        .collect();
                    params.push(rusqlite::types::Value::Integer(limit as i64));

                    if let Ok(rows) = stmt.query_map(rusqlite::params_from_iter(params), |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, Option<i64>>(1)?.unwrap_or(0),
                            row.get::<_, i64>(2)?,
                            row.get::<_, Option<i64>>(3)?.unwrap_or(0),
                            row.get::<_, i64>(4)? != 0,
                            row.get::<_, i64>(5)?,
                            row.get::<_, Option<i64>>(6)?.unwrap_or(0),
                            row.get::<_, Option<i32>>(7)?.unwrap_or(0),
                            row.get::<_, String>(8)?,
                            row.get::<_, Option<String>>(9)?.unwrap_or_default(),
                            row.get::<_, Option<Vec<u8>>>(10)?.unwrap_or_default(),
                            row.get::<_, Option<Vec<u8>>>(11)?.unwrap_or_default(),
                        ))
                    }) {
                        for r in rows.flatten() {
                            if let Some(tr) = time_range
                                && !tr.contains(r.5)
                            {
                                continue;
                            }
                            let msg = Self::parse_row(
                                r.0, r.1, r.2, r.3, r.4, r.5, r.6, r.7, r.8, r.9, r.10, r.11,
                                contact_map,
                            );
                            if fuzzy_match(&msg.to_text()) || fuzzy_match(&msg.display_name) {
                                seen_ids.insert((msg.local_id, msg.timestamp));
                                out.push(msg);
                            }
                        }
                    }
                }

                // Also scan compressed Type=49 cards (Merged chats, Quotes, Links, Files)
                if let Ok(mut stmt) = conn.prepare(sql_comp)
                    && let Ok(rows) = stmt.query_map([], |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, Option<i64>>(1)?.unwrap_or(0),
                            row.get::<_, i64>(2)?,
                            row.get::<_, Option<i64>>(3)?.unwrap_or(0),
                            row.get::<_, i64>(4)? != 0,
                            row.get::<_, i64>(5)?,
                            row.get::<_, Option<i64>>(6)?.unwrap_or(0),
                            row.get::<_, Option<i32>>(7)?.unwrap_or(0),
                            row.get::<_, String>(8)?,
                            row.get::<_, Option<String>>(9)?.unwrap_or_default(),
                            row.get::<_, Option<Vec<u8>>>(10)?.unwrap_or_default(),
                            row.get::<_, Option<Vec<u8>>>(11)?.unwrap_or_default(),
                        ))
                    })
                {
                    let mut comp_hits = 0usize;
                    for r in rows.flatten() {
                        if let Some(tr) = time_range
                            && !tr.contains(r.5)
                        {
                            continue;
                        }
                        if seen_ids.contains(&(r.0, r.5)) {
                            continue;
                        }
                        let msg = Self::parse_row(
                            r.0, r.1, r.2, r.3, r.4, r.5, r.6, r.7, r.8, r.9, r.10, r.11,
                            contact_map,
                        );
                        if fuzzy_match(&msg.to_text()) {
                            out.push(msg);
                            comp_hits += 1;
                            if comp_hits >= limit {
                                break;
                            }
                        }
                    }
                }
                out
            })
            .collect();

        let mut results: Vec<Message> = shard_hits.into_iter().flatten().collect();
        results.sort_by_key(|m| std::cmp::Reverse(m.timestamp));
        results.truncate(limit);
        results.reverse();
        Ok(results)
    }

    fn get_message_by_server_id(&self, username: &str, server_id: i64) -> Result<Option<Message>> {
        Ok(self
            .get_messages(username, None)?
            .into_iter()
            .find(|m| m.server_id == server_id))
    }

    fn get_messages_calendar(&self, username: &str) -> Result<Vec<String>> {
        let mut days: Vec<String> = self
            .get_messages(username, None)?
            .into_iter()
            .map(|m| m.str_time.chars().take(10).collect())
            .collect();
        days.sort();
        days.dedup();
        Ok(days)
    }

    fn get_avatar_buffer(&self, username: &str) -> Result<Option<Vec<u8>>> {
        if !self.misc_path.exists() {
            return Ok(None);
        }
        let conn = Self::open_ro(&self.misc_path)?;
        let buf: Option<Vec<u8>> = conn
            .query_row(
                "SELECT smallHeadBuf FROM ContactHeadImg1 WHERE usrName = ?1",
                [username],
                |row| row.get(0),
            )
            .ok();
        Ok(buf)
    }

    fn get_media_buffer(&self, server_id: i64, is_open_im: bool) -> Result<Option<Vec<u8>>> {
        if is_open_im && self.open_im_media_path.exists() {
            let conn = Self::open_ro(&self.open_im_media_path)?;
            if let Ok(buf) = conn.query_row(
                "SELECT Buf FROM OpenIMMedia WHERE Reserved0 = ?1",
                [server_id],
                |r| r.get::<_, Vec<u8>>(0),
            ) {
                return Ok(Some(buf));
            }
        }
        for db_path in &self.media_db_paths {
            let Ok(conn) = Self::open_ro(db_path) else {
                continue;
            };
            if let Ok(buf) = conn.query_row(
                "SELECT Buf FROM Media WHERE Reserved0 = ?1",
                [server_id],
                |row| row.get::<_, Vec<u8>>(0),
            ) {
                return Ok(Some(buf));
            }
        }
        Ok(None)
    }

    fn get_emoji_url(&self, md5: &str, thumb: bool) -> Result<Option<String>> {
        if !self.emotion_path.exists() {
            return Ok(None);
        }
        let conn = Self::open_ro(&self.emotion_path)?;
        let sql = if thumb {
            "SELECT CASE WHEN thumburl IS NULL OR thumburl = '' THEN cdnurl ELSE thumburl END FROM CustomEmotion WHERE md5 = ?1"
        } else {
            "SELECT CDNUrl FROM CustomEmotion WHERE md5 = ?1"
        };
        Ok(conn.query_row(sql, [md5], |r| r.get::<_, String>(0)).ok())
    }

    fn get_emoji_desc(&self, md5: &str) -> Result<Option<String>> {
        if !self.emotion_path.exists() {
            return Ok(None);
        }
        let conn = Self::open_ro(&self.emotion_path)?;
        let upper = md5.to_uppercase();
        let raw: Option<Vec<u8>> = conn
            .query_row(
                "SELECT Des FROM EmotionDes1 WHERE MD5 = ?1 OR MD5 = ?2",
                (md5, &upper),
                |r| r.get(0),
            )
            .ok();
        if let Some(blob) = raw
            && let Ok(items) = proto_wire::decode_emoji_desc(&blob)
            && let Some((_, d)) = items
                .iter()
                .find(|(l, _)| l.starts_with("zh"))
                .or_else(|| items.first())
        {
            return Ok(Some(d.clone()));
        }
        Ok(None)
    }

    fn get_hardlink_image(&self, md5: &str) -> Result<Option<HardLinkMedia>> {
        if !self.hardlink_image_path.exists() {
            return Ok(None);
        }
        let conn = Self::open_ro(&self.hardlink_image_path)?;
        let row = conn
            .query_row(
                "SELECT MD5, FileName, d1.Dir, d2.Dir
                 FROM HardLinkImageAttribute a
                 JOIN HardLinkImageID d1 ON a.DirID1 = d1.DirID
                 JOIN HardLinkImageID d2 ON a.DirID2 = d2.DirID
                 WHERE a.MD5 = ?1",
                [md5],
                |r| {
                    Ok(HardLinkMedia {
                        md5: r.get(0)?,
                        file_name: r.get(1)?,
                        dir1: r.get(2)?,
                        dir2: r.get(3)?,
                        file_size: 0,
                        modify_time: 0,
                    })
                },
            )
            .ok();
        Ok(row)
    }

    fn get_hardlink_video(&self, md5: &str) -> Result<Option<HardLinkMedia>> {
        if !self.hardlink_video_path.exists() {
            return Ok(None);
        }
        let conn = Self::open_ro(&self.hardlink_video_path)?;
        let row = conn
            .query_row(
                "SELECT MD5, FileName, d2.Dir
                 FROM HardLinkVideoAttribute a
                 JOIN HardLinkVideoID d2 ON a.DirID2 = d2.DirID
                 WHERE a.MD5 = ?1",
                [md5],
                |r| {
                    Ok(HardLinkMedia {
                        md5: r.get(0)?,
                        file_name: r.get(1)?,
                        dir1: String::new(),
                        dir2: r.get(2)?,
                        file_size: 0,
                        modify_time: 0,
                    })
                },
            )
            .ok();
        Ok(row)
    }

    fn get_hardlink_file(&self, md5: &str) -> Result<Option<HardLinkMedia>> {
        if !self.hardlink_file_path.exists() {
            return Ok(None);
        }
        let conn = Self::open_ro(&self.hardlink_file_path)?;
        let row = conn
            .query_row(
                "SELECT MD5, FileName, d2.Dir
                 FROM HardLinkFileAttribute a
                 JOIN HardLinkFileID d2 ON a.DirID2 = d2.DirID
                 WHERE a.MD5 = ?1",
                [md5],
                |r| {
                    Ok(HardLinkMedia {
                        md5: r.get(0)?,
                        file_name: r.get(1)?,
                        dir1: String::new(),
                        dir2: r.get(2)?,
                        file_size: 0,
                        modify_time: 0,
                    })
                },
            )
            .ok();
        Ok(row)
    }

    fn get_audio_text(&self, server_id: i64) -> Result<Option<String>> {
        if !self.audio2text_path.exists() {
            return Ok(None);
        }
        let conn = Self::open_ro(&self.audio2text_path)?;
        Ok(conn
            .query_row(
                "SELECT Text FROM Audio2Text WHERE msgSvrId = ?1",
                [server_id],
                |r| r.get::<_, String>(0),
            )
            .ok())
    }

    fn get_favorites(&self, talker: Option<&str>) -> Result<Vec<FavoriteItem>> {
        if !self.favorite_path.exists() {
            return Ok(Vec::new());
        }
        let conn = Self::open_ro(&self.favorite_path)?;
        let sql = if talker.is_some() {
            "SELECT FavLocalID, Type, COALESCE(FromUser,''), COALESCE(RealChatName,''), COALESCE(SearchKey,''), COALESCE(UpdateTime,0), COALESCE(XmlBuf,'') FROM FavItems WHERE StrTalker = ?1"
        } else {
            "SELECT FavLocalID, Type, COALESCE(FromUser,''), COALESCE(RealChatName,''), COALESCE(SearchKey,''), COALESCE(UpdateTime,0), COALESCE(XmlBuf,'') FROM FavItems"
        };
        let mut stmt = conn.prepare(sql).map_err(|e| WxError::Database(e.to_string()))?;
        let map_row = |r: &rusqlite::Row<'_>| {
            Ok(FavoriteItem {
                local_id: r.get(0)?,
                fav_type: r.get(1)?,
                from_user: r.get(2)?,
                real_chat_name: r.get(3)?,
                search_key: r.get(4)?,
                update_time: r.get(5)?,
                xml_content: r.get(6)?,
            })
        };
        let rows: Vec<FavoriteItem> = if let Some(t) = talker {
            stmt.query_map([t], map_row)
                .map_err(|e| WxError::Database(e.to_string()))?
                .filter_map(|r| r.ok())
                .collect()
        } else {
            stmt.query_map([], map_row)
                .map_err(|e| WxError::Database(e.to_string()))?
                .filter_map(|r| r.ok())
                .collect()
        };
        Ok(rows)
    }

    fn merge_from(&mut self, other_db_dir: &Path) -> Result<usize> {
        merge_db_dir(&self.db_dir, other_db_dir)
    }
}

fn collect_series_dbs(root: &Path, prefix: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in walkdir::WalkDir::new(root)
        .max_depth(3)
        .into_iter()
        .flatten()
    {
        if !entry.file_type().is_file() {
            continue;
        }
        if let Some(name) = entry.file_name().to_str()
            && name.starts_with(prefix)
            && name.ends_with(".db")
            && name[prefix.len()..name.len() - 3]
                .chars()
                .all(|c| c.is_ascii_digit())
        {
            out.push(entry.into_path());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_contacts_and_messages_from_v3_sqlite() {
        let dir = std::env::temp_dir().join(format!("memotrace_v3_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let micro = Connection::open(dir.join("MicroMsg.db")).unwrap();
        micro
            .execute_batch(
                "CREATE TABLE Contact (UserName TEXT, Alias TEXT, Type INT, Remark TEXT, NickName TEXT);
                 CREATE TABLE ContactHeadImgUrl (usrName TEXT, smallHeadImgUrl TEXT, bigHeadImgUrl TEXT);
                 CREATE TABLE Session (strUsrName TEXT, strNickName TEXT, strContent TEXT, nTime INT, nUnReadCount INT, nOrder INT);
                 INSERT INTO Contact VALUES ('wxid_bob', 'bob123', 3, 'Bob Remark', 'Bob');
                 INSERT INTO Session VALUES ('wxid_bob', 'Bob', 'Hello Rust', 1700000000, 0, 1);",
            )
            .unwrap();

        let msg_db = Connection::open(dir.join("MSG0.db")).unwrap();
        msg_db
            .execute_batch(
                "CREATE TABLE MSG (localId INT, MsgSvrID INT, Type INT, SubType INT, IsSender INT, CreateTime INT, Sequence INT, Status INT, StrTalker TEXT, StrContent TEXT, BytesExtra BLOB, CompressContent BLOB);
                 INSERT INTO MSG VALUES (1, 10001, 1, 0, 0, 1700000000, 1700000000000, 0, 'wxid_bob', 'Hello from v3', NULL, NULL);
                 INSERT INTO MSG VALUES (2, 10002, 1, 0, 1, 1700000060, 1700000060000, 0, 'wxid_bob', 'Hi back!', NULL, NULL);",
            )
            .unwrap();

        let db = DatabaseV3::open(&dir).unwrap();
        assert_eq!(db.get_contacts().unwrap().len(), 1);
        assert_eq!(db.get_sessions().unwrap().len(), 1);
        let msgs = db.get_messages("wxid_bob", None).unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].to_text(), "Hello from v3");
        assert_eq!(msgs[0].display_name, "Bob Remark");

        let hits = db.get_messages_by_keyword(None, "Hello", None, 10).unwrap();
        assert_eq!(hits.len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
