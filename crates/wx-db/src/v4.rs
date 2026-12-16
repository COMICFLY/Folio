//! Complete WeChat PC v4 decrypted SQLite backend covering all 9 v4 database groups:
//! `contact/contact.db`, `session/session.db`, `message/message_*.db`, `message/biz_message_*.db`,
//! `head_image/head_image.db`, `message/media_*.db`, `hardlink/hardlink.db`,
//! `emoticon/emoticon.db`, `Audio2Text.db`.

use crate::compression::decompress_v4_content;
use crate::merge::merge_db_dir;
use crate::xml_parser::build_payload;
use md5::{Digest, Md5};
use rayon::prelude::*;
use rusqlite::{Connection, OpenFlags};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use wx_core::{
    Contact, ContactType, DataBaseBackend, Gender, HardLinkMedia, Message, MessagePayload,
    MessageType, Result, SessionSummary, TimeRange, WeChatVersion, WxError, proto_wire,
};

pub struct DatabaseV4 {
    db_dir: PathBuf,
    contact_db: PathBuf,
    session_db: PathBuf,
    head_image_db: PathBuf,
    hardlink_db: PathBuf,
    emoticon_db: PathBuf,
    audio2text_db: PathBuf,
    message_dbs: Vec<PathBuf>,
    biz_message_dbs: Vec<PathBuf>,
    media_dbs: Vec<PathBuf>,
    my_wxid: String,
    contact_cache: OnceLock<HashMap<String, Contact>>,
}

impl DatabaseV4 {
    pub fn open(db_dir: impl AsRef<Path>) -> Result<Self> {
        let dir = db_dir.as_ref().to_path_buf();
        let find = |names: &[&str]| -> PathBuf {
            names
                .iter()
                .map(|n| dir.join(n))
                .find(|p| p.exists())
                .unwrap_or_else(|| dir.join(names[0]))
        };

        let mut message_dbs = collect_v4_series(&dir, "message_");
        message_dbs.sort();
        let mut biz_message_dbs = collect_v4_series(&dir, "biz_message_");
        biz_message_dbs.sort();
        let mut media_dbs = collect_v4_series(&dir, "media_");
        media_dbs.sort();

        let contact_db = find(&["contact/contact.db", "contact.db"]);
        let my_wxid = Self::auto_detect_my_wxid(&message_dbs, &contact_db, &dir);

        Ok(Self {
            contact_db,
            session_db: find(&["session/session.db", "session.db"]),
            head_image_db: find(&["head_image/head_image.db", "head_image.db"]),
            hardlink_db: find(&["hardlink/hardlink.db", "hardlink.db"]),
            emoticon_db: find(&["emoticon/emoticon.db", "emoticon.db"]),
            audio2text_db: find(&["Audio2Text.db", "audio2text.db"]),
            message_dbs,
            biz_message_dbs,
            media_dbs,
            my_wxid,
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

    /// Auto-detect the owner account's exact `wxid` from v4 `message_*.db` 1-on-1 DM tables:
    /// in any DM table `Msg_<md5(talker)>`, a `real_sender_id` whose `Name2Id.user_name != talker`
    /// is the local owner account. Falls back to stripping the `_<4hex>` suffix from the folder name.
    fn auto_detect_my_wxid(message_dbs: &[PathBuf], contact_db: &Path, db_dir: &Path) -> String {
        let mut votes: HashMap<String, usize> = HashMap::new();
        for db_path in message_dbs {
            let Ok(conn) = Self::open_ro(db_path) else {
                continue;
            };
            let mut id_to_user: HashMap<i64, String> = HashMap::new();
            let mut md5_to_user: HashMap<String, String> = HashMap::new();
            if let Ok(mut stmt) = conn.prepare("SELECT rowid, user_name FROM Name2Id")
                && let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
            {
                for (id, user) in rows.flatten() {
                    if !user.is_empty() {
                        if !user.ends_with("@chatroom") && !user.starts_with("gh_") {
                            let mut hasher = Md5::new();
                            hasher.update(user.as_bytes());
                            md5_to_user.insert(hex::encode(hasher.finalize()), user.clone());
                        }
                        id_to_user.insert(id, user);
                    }
                }
            }
            if md5_to_user.is_empty() {
                continue;
            }
            let tables: Vec<String> = conn
                .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'Msg_%'")
                .ok()
                .and_then(|mut s| {
                    s.query_map([], |r| r.get::<_, String>(0))
                        .ok()
                        .map(|rows| rows.flatten().collect())
                })
                .unwrap_or_default();
            let mut checked = 0usize;
            for table in tables {
                let Some(hash) = table.strip_prefix("Msg_") else {
                    continue;
                };
                let Some(talker) = md5_to_user.get(hash) else {
                    continue;
                };
                let sql = format!("SELECT DISTINCT real_sender_id FROM \"{table}\" LIMIT 5");
                if let Ok(mut stmt) = conn.prepare(&sql)
                    && let Ok(rows) = stmt.query_map([], |r| r.get::<_, i64>(0))
                {
                    for rid in rows.flatten() {
                        if let Some(u) = id_to_user.get(&rid)
                            && u != talker
                            && !u.ends_with("@chatroom")
                        {
                            *votes.entry(u.clone()).or_insert(0) += 1;
                        }
                    }
                }
                checked += 1;
                if checked >= 40 {
                    break;
                }
            }
            if votes.values().copied().max().unwrap_or(0) >= 3 {
                break;
            }
        }
        if let Some((best, _)) = votes.into_iter().max_by_key(|(_, c)| *c) {
            return best;
        }
        // Fallback: strip `_<4hex>` suffix from parent folder name and verify in `contact.db`
        if let Some(folder) = db_dir
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
        {
            let stripped = strip_v4_folder_suffix(folder);
            if let Ok(conn) = Self::open_ro(contact_db)
                && conn
                    .query_row(
                        "SELECT username FROM contact WHERE username = ?1",
                        [stripped],
                        |r| r.get::<_, String>(0),
                    )
                    .is_ok()
            {
                return stripped.to_string();
            }
            if !stripped.is_empty() {
                return stripped.to_string();
            }
        }
        String::new()
    }

    pub fn with_my_wxid(mut self, wxid: impl Into<String>) -> Self {
        self.my_wxid = wxid.into();
        self
    }

    fn open_ro(path: &Path) -> Result<Connection> {
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| WxError::Database(format!("open {}: {e}", path.display())))
    }

    fn talker_table_name(username: &str) -> String {
        let mut hasher = Md5::new();
        hasher.update(username.as_bytes());
        format!("Msg_{}", hex::encode(hasher.finalize()))
    }

    fn table_exists(conn: &Connection, table: &str) -> bool {
        conn.query_row(
            "SELECT name FROM sqlite_master WHERE type='table' AND name=?1",
            [table],
            |r| r.get::<_, String>(0),
        )
        .is_ok()
    }

    fn query_v4_message_db(
        &self,
        db_path: &Path,
        table: &str,
        username: &str,
        time_range: Option<TimeRange>,
        limit_latest: Option<usize>,
        contact_map: &HashMap<String, Contact>,
    ) -> (Vec<Message>, usize) {
        let Ok(conn) = Self::open_ro(db_path) else {
            return (Vec::new(), 0);
        };
        if !Self::table_exists(&conn, table) {
            return (Vec::new(), 0);
        }
        let mut where_parts: Vec<String> = Vec::new();
        if let Some(tr) = time_range {
            if let Some(s) = tr.start {
                where_parts.push(format!("msg.create_time >= {s}"));
            }
            if let Some(e) = tr.end {
                where_parts.push(format!("msg.create_time <= {e}"));
            }
        }
        let where_clause = if where_parts.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", where_parts.join(" AND "))
        };
        let shard_total: usize = if limit_latest.is_some() {
            conn.query_row(
                &format!("SELECT COUNT(*) FROM \"{table}\" AS msg {where_clause}"),
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0)
            .max(0) as usize
        } else {
            0
        };
        let order_clause = if let Some(lim) = limit_latest {
            format!("ORDER BY msg.sort_seq DESC, msg.local_id DESC LIMIT {lim}")
        } else {
            "ORDER BY msg.sort_seq ASC".to_string()
        };
        let sql = format!(
            "SELECT msg.local_id, msg.server_id, msg.local_type, msg.sort_seq,
                    COALESCE(Name2Id.user_name, ''), msg.create_time, COALESCE(msg.status, 0),
                    msg.message_content, msg.compress_content, msg.packed_info_data
             FROM \"{table}\" AS msg
             LEFT JOIN Name2Id ON msg.real_sender_id = Name2Id.rowid
             {where_clause}
             {order_clause}"
        );
        let Ok(mut stmt) = conn.prepare(&sql) else {
            return (Vec::new(), 0);
        };
        let Ok(rows) = stmt.query_map([], |r| {
            let mc_bytes: Vec<u8> = match r.get_ref(7)? {
                rusqlite::types::ValueRef::Blob(b) => b.to_vec(),
                rusqlite::types::ValueRef::Text(t) => t.to_vec(),
                _ => Vec::new(),
            };
            let cc_bytes: Vec<u8> = match r.get_ref(8)? {
                rusqlite::types::ValueRef::Blob(b) => b.to_vec(),
                rusqlite::types::ValueRef::Text(t) => t.to_vec(),
                _ => Vec::new(),
            };
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                r.get::<_, i64>(2)?,
                r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                r.get::<_, String>(4).unwrap_or_default(),
                r.get::<_, i64>(5)?,
                r.get::<_, i32>(6).unwrap_or(0),
                mc_bytes,
                cc_bytes,
                r.get::<_, Option<Vec<u8>>>(9)?.unwrap_or_default(),
            ))
        }) else {
            return (Vec::new(), 0);
        };

        let mut out = Vec::new();
        for (local_id, server_id, local_type, sort_seq, sender_username, ts, status, mc, cc, packed) in
            rows.flatten()
        {
            if let Some(tr) = time_range
                && !tr.contains(ts)
            {
                continue;
            }
            let msg_type = MessageType::from_v4(local_type);
            let mut content = decompress_v4_content(&mc);
            if content.is_empty() && !cc.is_empty() {
                content = decompress_v4_content(&cc);
            }

            // Strip `wxid:\n` prefix on group chat messages
            let mut sender_id = sender_username;
            if username.ends_with("@chatroom")
                && let Some((prefix, rest)) = content.split_once(":\n")
                && !prefix.contains('\n')
                && prefix.len() < 64
            {
                if sender_id.is_empty() {
                    sender_id = prefix.to_string();
                }
                content = rest.to_string();
            }

            // In a 1-on-1 DM, Weixin 4.x sometimes stores the original author in `real_sender_id`
            // for forwarded merged-chat / file messages. Attribute non-talker non-system messages
            // to the local user so they appear on the right and don't create phantom 3rd speakers.
            let is_dm = !username.ends_with("@chatroom");
            let is_sender = if is_dm {
                if !sender_id.is_empty()
                    && sender_id != username
                    && !matches!(msg_type, MessageType::System | MessageType::Pat)
                {
                    if !self.my_wxid.is_empty() && sender_id != self.my_wxid {
                        sender_id = self.my_wxid.clone();
                    }
                    true
                } else {
                    false
                }
            } else {
                !self.my_wxid.is_empty() && sender_id == self.my_wxid
            };
            let display_name = contact_map
                .get(&sender_id)
                .map(|c| c.display_name().to_string())
                .unwrap_or_else(|| sender_id.clone());

            let mut payload = build_payload(msg_type, local_type, &content);
            if let MessagePayload::Pat { title, .. } = &mut payload {
                *title = resolve_pat_template(title, contact_map, &self.my_wxid);
            }
            let str_time = Message::format_timestamp(ts);
            let ym = str_time.get(..7).unwrap_or("");
            let talker_md5 = table.strip_prefix("Msg_").unwrap_or("");

            if !packed.is_empty()
                && let Ok(pi) = proto_wire::decode_packed_info(&packed)
            {
                match &mut payload {
                    MessagePayload::Audio { audio_text, .. } => {
                        if let Some(t) = pi.audio_text {
                            *audio_text = t;
                        }
                    }
                    MessagePayload::Image {
                        path, thumb_path, ..
                    } => {
                        if let Some(f) = pi.img_filename {
                            let stem = f.strip_suffix(".dat").unwrap_or(&f);
                            if !talker_md5.is_empty() && !ym.is_empty() && !f.contains('/') && !f.contains('\\') {
                                *path = format!("msg/attach/{talker_md5}/{ym}/Img/{stem}.dat");
                                *thumb_path = format!("msg/attach/{talker_md5}/{ym}/Img/{stem}_t.dat");
                            } else {
                                *path = f;
                            }
                        }
                    }
                    MessagePayload::Video { path, .. } => {
                        if let Some(f) = pi.video_filename {
                            if !ym.is_empty() && !f.contains('/') && !f.contains('\\') {
                                *path = format!("msg/video/{ym}/{f}");
                            } else {
                                *path = f;
                            }
                        }
                    }
                    MessagePayload::File {
                        path, file_name, ..
                    } => {
                        if file_name.is_empty()
                            && let Some(f) = pi.file_filename
                        {
                            *file_name = f;
                        }
                        if path.is_empty() && !file_name.is_empty() && !ym.is_empty() {
                            *path = format!("msg/file/{ym}/{file_name}");
                        }
                    }
                    _ => {}
                }
            } else if let MessagePayload::File {
                path, file_name, ..
            } = &mut payload
                && path.is_empty()
                && !file_name.is_empty()
                && !ym.is_empty()
            {
                *path = format!("msg/file/{ym}/{file_name}");
            }

            let xml_content = if matches!(msg_type, MessageType::Text | MessageType::System) {
                String::new()
            } else {
                content
            };

            out.push(Message {
                local_id,
                server_id,
                sort_seq,
                timestamp: ts,
                str_time,
                msg_type,
                talker_id: username.to_string(),
                is_sender,
                sender_id,
                display_name,
                avatar_src: String::new(),
                status,
                payload,
                xml_content,
            });
        }
        if limit_latest.is_some() {
            out.reverse();
            (out, shard_total)
        } else {
            let cnt = out.len();
            (out, cnt)
        }
    }
}

impl DataBaseBackend for DatabaseV4 {
    fn version(&self) -> WeChatVersion {
        WeChatVersion::V4
    }

    fn detected_my_wxid(&self) -> Option<String> {
        (!self.my_wxid.is_empty()).then(|| self.my_wxid.clone())
    }

    fn get_sessions(&self) -> Result<Vec<SessionSummary>> {
        if !self.session_db.exists() {
            return Ok(Vec::new());
        }
        let conn = Self::open_ro(&self.session_db)?;
        let mut stmt = conn
            .prepare(
                "SELECT username, COALESCE(last_sender_display_name, username),
                        COALESCE(summary, ''), COALESCE(last_timestamp, 0), COALESCE(unread_count, 0)
                 FROM SessionTable ORDER BY sort_timestamp DESC",
            )
            .map_err(|e| WxError::Database(e.to_string()))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(SessionSummary {
                    username: row.get(0).unwrap_or_default(),
                    display_name: row.get(1).unwrap_or_default(),
                    summary: row.get(2).unwrap_or_default(),
                    last_timestamp: row.get(3).unwrap_or(0),
                    unread_count: row.get(4).unwrap_or(0),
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
        if !self.contact_db.exists() {
            return Ok(Vec::new());
        }
        let conn = Self::open_ro(&self.contact_db)?;
        let ext_buf: Option<Vec<u8>> = conn
            .query_row(
                "SELECT ext_buffer FROM chat_room WHERE username = ?1",
                [chatroom_wxid],
                |r| r.get(0),
            )
            .ok();
        let Some(blob) = ext_buf else {
            return Ok(Vec::new());
        };
        let members = proto_wire::decode_chatroom_members(&blob).unwrap_or_default();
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
        let table = Self::talker_table_name(username);
        let contact_map = self.contact_map();

        let dbs = if username.starts_with("gh_") && !self.biz_message_dbs.is_empty() {
            &self.biz_message_dbs
        } else {
            &self.message_dbs
        };

        let shard_msgs: Vec<Vec<Message>> = dbs
            .par_iter()
            .map(|db_path| {
                self.query_v4_message_db(db_path, &table, username, time_range, None, contact_map)
                    .0
            })
            .collect();
        let mut all = Vec::new();
        for chunk in shard_msgs {
            all.extend(chunk);
        }
        all.sort_by_key(|m| (m.timestamp, m.sort_seq, m.local_id));
        Ok(all)
    }

    fn get_latest_messages(&self, username: &str, limit: usize) -> Result<(Vec<Message>, usize)> {
        let table = Self::talker_table_name(username);
        let contact_map = self.contact_map();

        let dbs = if username.starts_with("gh_") && !self.biz_message_dbs.is_empty() {
            &self.biz_message_dbs
        } else {
            &self.message_dbs
        };

        let shard_results: Vec<(Vec<Message>, usize)> = dbs
            .par_iter()
            .map(|db_path| {
                self.query_v4_message_db(
                    db_path,
                    &table,
                    username,
                    None,
                    Some(limit),
                    contact_map,
                )
            })
            .collect();
        let mut all = Vec::new();
        let mut total = 0usize;
        for (chunk, cnt) in shard_results {
            all.extend(chunk);
            total += cnt;
        }
        all.sort_by_key(|m| (m.timestamp, m.sort_seq, m.local_id));
        if all.len() > limit {
            all.drain(0..all.len() - limit);
        }
        Ok((all, total))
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
        let kw = keyword.to_lowercase();
        let targets: Vec<String> = match username {
            Some(u) => vec![u.to_string()],
            None => self
                .get_sessions()?
                .into_iter()
                .map(|s| s.username)
                .collect(),
        };
        let mut hits = Vec::new();
        for u in targets {
            for m in self.get_messages(&u, time_range)? {
                if m.to_text().to_lowercase().contains(&kw) {
                    hits.push(m);
                    if hits.len() >= limit {
                        return Ok(hits);
                    }
                }
            }
        }
        Ok(hits)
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
        if !self.head_image_db.exists() {
            return Ok(None);
        }
        let conn = Self::open_ro(&self.head_image_db)?;
        Ok(conn
            .query_row(
                "SELECT image_buffer FROM head_image WHERE username = ?1",
                [username],
                |row| row.get::<_, Vec<u8>>(0),
            )
            .ok())
    }

    fn get_media_buffer(&self, server_id: i64, _is_open_im: bool) -> Result<Option<Vec<u8>>> {
        for db_path in &self.media_dbs {
            let Ok(conn) = Self::open_ro(db_path) else {
                continue;
            };
            if let Ok(buf) = conn.query_row(
                "SELECT voice_data FROM VoiceInfo WHERE svr_id = ?1",
                [server_id],
                |r| r.get::<_, Vec<u8>>(0),
            ) {
                return Ok(Some(buf));
            }
        }
        Ok(None)
    }

    fn get_emoji_url(&self, md5: &str, thumb: bool) -> Result<Option<String>> {
        if !self.emoticon_db.exists() {
            return Ok(None);
        }
        let conn = Self::open_ro(&self.emoticon_db)?;
        let col = if thumb { "thumb_url" } else { "cdn_url" };
        for table in ["kNonStoreEmoticonTable", "kStoreEmoticonTable"] {
            let sql = format!("SELECT {col} FROM {table} WHERE md5 = ?1");
            if let Ok(url) = conn.query_row(&sql, [md5], |r| r.get::<_, String>(0))
                && !url.trim().is_empty()
            {
                return Ok(Some(url.replace("&amp;", "&")));
            }
        }
        Ok(None)
    }

    fn get_hardlink_image(&self, md5: &str) -> Result<Option<HardLinkMedia>> {
        if let Some(hit) = self.query_v4_hardlink("image_hardlink_info_v4", md5)? {
            return Ok(Some(hit));
        }
        self.query_v4_hardlink("image_hardlink_info_v3", md5)
    }

    fn get_hardlink_video(&self, md5: &str) -> Result<Option<HardLinkMedia>> {
        if let Some(hit) = self.query_v4_hardlink("video_hardlink_info_v4", md5)? {
            return Ok(Some(hit));
        }
        self.query_v4_hardlink("video_hardlink_info_v3", md5)
    }

    fn get_hardlink_file(&self, md5: &str) -> Result<Option<HardLinkMedia>> {
        if let Some(hit) = self.query_v4_hardlink("file_hardlink_info_v4", md5)? {
            return Ok(Some(hit));
        }
        self.query_v4_hardlink("file_hardlink_info_v3", md5)
    }

    fn get_audio_text(&self, server_id: i64) -> Result<Option<String>> {
        if !self.audio2text_db.exists() {
            return Ok(None);
        }
        let conn = Self::open_ro(&self.audio2text_db)?;
        Ok(conn
            .query_row(
                "SELECT Text FROM Audio2Text WHERE msgSvrId = ?1",
                [server_id],
                |r| r.get::<_, String>(0),
            )
            .ok())
    }

    fn merge_from(&mut self, other_db_dir: &Path) -> Result<usize> {
        merge_db_dir(&self.db_dir, other_db_dir)
    }
}

impl DatabaseV4 {
    /// Load contacts from v4 `contact/contact.db`.
    /// When `include_group_strangers` is `false`, excludes non-friend group members
    /// (`flag == 4` / `local_type == 3`) and deleted/inactive rows (`delete_flag != 0` / `flag == 0`)
    /// not present in `SessionTable`, matching `DatabaseV3::load_contacts_internal`.
    fn load_contacts_internal(&self, include_group_strangers: bool) -> Result<Vec<Contact>> {
        if !self.contact_db.exists() {
            return Ok(Vec::new());
        }
        let conn = Self::open_ro(&self.contact_db)?;
        let session_set: std::collections::HashSet<String> = if include_group_strangers
            || !self.session_db.exists()
        {
            std::collections::HashSet::new()
        } else {
            Self::open_ro(&self.session_db)
                .ok()
                .and_then(|sc| {
                    sc.prepare("SELECT username FROM SessionTable")
                        .ok()
                        .and_then(|mut s| {
                            s.query_map([], |r| r.get::<_, String>(0))
                                .ok()
                                .map(|rows| rows.flatten().collect())
                        })
                })
                .unwrap_or_default()
        };

        let mut label_map: HashMap<String, String> = HashMap::new();
        if let Ok(mut ls) = conn.prepare("SELECT label_id_, label_name_ FROM contact_label")
            && let Ok(rows) = ls.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0).map(|v| v.to_string()).unwrap_or_default(),
                    r.get::<_, String>(1).unwrap_or_default(),
                ))
            })
        {
            for (k, v) in rows.flatten() {
                label_map.insert(k, v);
            }
        }

        let sql_full = "SELECT username, alias, remark, nick_name, small_head_url, big_head_url, extra_buffer, COALESCE(flag, 0), COALESCE(delete_flag, 0) FROM contact";
        let sql_compat = "SELECT username, alias, remark, nick_name, small_head_url, big_head_url, extra_buffer, 1, 0 FROM contact";
        let sql_min = "SELECT username, alias, remark, nick_name, small_head_url, big_head_url, NULL, 1, 0 FROM contact";
        let mut stmt = conn
            .prepare(sql_full)
            .or_else(|_| conn.prepare(sql_compat))
            .or_else(|_| conn.prepare(sql_min))
            .map_err(|e| WxError::Database(e.to_string()))?;

        let rows = stmt
            .query_map([], |row| {
                let wxid: String = row.get(0)?;
                let extra: Vec<u8> = row.get::<_, Option<Vec<u8>>>(6)?.unwrap_or_default();
                let flag: i32 = row.get::<_, Option<i32>>(7)?.unwrap_or(0);
                let del_flag: i32 = row.get::<_, Option<i32>>(8)?.unwrap_or(0);
                let mut gender = Gender::Unknown;
                let mut signature = String::new();
                let mut region = (String::new(), String::new(), String::new());
                let mut label_list = Vec::new();

                if !extra.is_empty()
                    && let Ok(ci) = proto_wire::decode_contact_info(&extra)
                {
                    gender = Gender::from_u32(ci.gender);
                    signature = ci.signature;
                    region = (ci.country, ci.province, ci.city);
                    label_list = ci
                        .label_list
                        .split(',')
                        .filter(|s| !s.is_empty())
                        .map(|id| label_map.get(id).cloned().unwrap_or_else(|| id.to_string()))
                        .collect();
                }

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
                        remark: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        nickname: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                        small_head_img_url: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                        big_head_img_url: row.get::<_, Option<String>>(5)?.unwrap_or_default(),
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

        let mut contacts = Vec::new();
        for (del_flag, c) in rows.flatten() {
            if !include_group_strangers {
                if del_flag != 0 {
                    continue;
                }
                let is_real_friend = (c.flag & 1) != 0;
                let is_chatroom = c.contact_type == ContactType::Chatroom;
                let in_session = session_set.contains(&c.wxid);
                if !is_real_friend && !is_chatroom && !in_session {
                    continue;
                }
            }
            contacts.push(c);
        }
        Ok(contacts)
    }

    fn query_v4_hardlink(&self, table: &str, md5: &str) -> Result<Option<HardLinkMedia>> {
        if !self.hardlink_db.exists() {
            return Ok(None);
        }
        let conn = Self::open_ro(&self.hardlink_db)?;
        let sql = format!(
            "SELECT h.file_size, h.file_name, COALESCE(d1.username,''), COALESCE(d2.username,''), COALESCE(h.modify_time,0)
             FROM {table} h
             JOIN dir2id d1 ON d1.rowid = h.dir1
             LEFT JOIN dir2id d2 ON d2.rowid = h.dir2 AND h.dir2 != 0
             WHERE h.md5 = ?1"
        );
        Ok(conn
            .query_row(&sql, [md5], |r| {
                Ok(HardLinkMedia {
                    md5: md5.to_string(),
                    file_size: r.get::<_, i64>(0).unwrap_or(0) as u64,
                    file_name: r.get(1)?,
                    dir1: r.get(2)?,
                    dir2: r.get(3)?,
                    modify_time: r.get(4)?,
                })
            })
            .ok())
    }
}

fn resolve_pat_template(
    template: &str,
    contact_map: &HashMap<String, Contact>,
    my_wxid: &str,
) -> String {
    if !template.contains("${") {
        return template.to_string();
    }
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        if let Some(end) = after.find('}') {
            let token = &after[..end];
            // Strip optional `@placeholder` suffix (e.g. `${wxid_xxx@textstatusicon}`)
            let key = token.split('@').next().unwrap_or(token);
            if token.ends_with("@textstatusicon") {
                // Skip status icon placeholder tokens
            } else if !my_wxid.is_empty() && key == my_wxid {
                out.push('我');
            } else if let Some(c) = contact_map.get(key) {
                out.push_str(c.display_name());
            } else {
                out.push_str(key);
            }
            rest = &after[end + 1..];
        } else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

fn strip_v4_folder_suffix(folder: &str) -> &str {
    if let Some((prefix, suffix)) = folder.rsplit_once('_')
        && suffix.len() == 4
        && suffix.chars().all(|c| c.is_ascii_hexdigit())
        && !prefix.is_empty()
    {
        return prefix;
    }
    folder
}

fn collect_v4_series(root: &Path, prefix: &str) -> Vec<PathBuf> {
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
    fn reads_zstd_messages_from_v4_sqlite() {
        let dir = std::env::temp_dir().join(format!("memotrace_v4_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("contact")).unwrap();
        std::fs::create_dir_all(dir.join("message")).unwrap();

        let cdb = Connection::open(dir.join("contact/contact.db")).unwrap();
        cdb.execute_batch(
            "CREATE TABLE contact (username TEXT, alias TEXT, remark TEXT, nick_name TEXT, small_head_url TEXT, big_head_url TEXT, extra_buffer BLOB);
             INSERT INTO contact VALUES ('wxid_carol', 'carol', 'Carol V4', 'Carol', '', '', NULL);",
        )
        .unwrap();

        let table = DatabaseV4::talker_table_name("wxid_carol");
        let mdb = Connection::open(dir.join("message/message_0.db")).unwrap();
        let compressed = zstd::stream::encode_all(&b"Hello from v4 Zstd!"[..], 3).unwrap();
        mdb.execute_batch(&format!(
            "CREATE TABLE Name2Id (rowid INTEGER PRIMARY KEY, user_name TEXT);
             INSERT INTO Name2Id VALUES (1, 'wxid_carol');
             CREATE TABLE \"{table}\" (local_id INT, server_id INT, local_type INT, sort_seq INT, real_sender_id INT, create_time INT, status INT, message_content BLOB, compress_content BLOB, packed_info_data BLOB);"
        ))
        .unwrap();
        mdb.execute(
            &format!("INSERT INTO \"{table}\" VALUES (1, 9001, 1, 100, 1, 1730000000, 0, ?1, NULL, NULL)"),
            [&compressed],
        )
        .unwrap();

        let db = DatabaseV4::open(&dir).unwrap();
        let msgs = db.get_messages("wxid_carol", None).unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].to_text(), "Hello from v4 Zstd!");
        assert_eq!(msgs[0].display_name, "Carol V4");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
