//! Complete WeChat PC v4 decrypted SQLite backend covering all 9 v4 database groups:
//! `contact/contact.db`, `session/session.db`, `message/message_*.db`, `message/biz_message_*.db`,
//! `head_image/head_image.db`, `message/media_*.db`, `hardlink/hardlink.db`,
//! `emoticon/emoticon.db`, `Audio2Text.db`.

use crate::compression::decompress_v4_content;
use crate::merge::merge_db_dir;
use crate::xml_parser::build_payload;
use md5::{Digest, Md5};
use rusqlite::{Connection, OpenFlags};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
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

        Ok(Self {
            contact_db: find(&["contact/contact.db", "contact.db"]),
            session_db: find(&["session/session.db", "session.db"]),
            head_image_db: find(&["head_image/head_image.db", "head_image.db"]),
            hardlink_db: find(&["hardlink/hardlink.db", "hardlink.db"]),
            emoticon_db: find(&["emoticon/emoticon.db", "emoticon.db"]),
            audio2text_db: find(&["Audio2Text.db", "audio2text.db"]),
            message_dbs,
            biz_message_dbs,
            media_dbs,
            my_wxid: String::new(),
            db_dir: dir,
        })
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
        contact_map: &HashMap<String, Contact>,
    ) -> Vec<Message> {
        let Ok(conn) = Self::open_ro(db_path) else {
            return Vec::new();
        };
        if !Self::table_exists(&conn, table) {
            return Vec::new();
        }
        let sql = format!(
            "SELECT msg.local_id, msg.server_id, msg.local_type, msg.sort_seq,
                    COALESCE(Name2Id.user_name, ''), msg.create_time, COALESCE(msg.status, 0),
                    msg.message_content, msg.compress_content, msg.packed_info_data
             FROM \"{table}\" AS msg
             LEFT JOIN Name2Id ON msg.real_sender_id = Name2Id.rowid
             ORDER BY msg.sort_seq ASC"
        );
        let Ok(mut stmt) = conn.prepare(&sql) else {
            return Vec::new();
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
            return Vec::new();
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

            let is_sender = !self.my_wxid.is_empty() && sender_id == self.my_wxid;
            let display_name = contact_map
                .get(&sender_id)
                .map(|c| c.display_name().to_string())
                .unwrap_or_else(|| sender_id.clone());

            let mut payload = build_payload(msg_type, local_type, &content);
            if !packed.is_empty()
                && let Ok(pi) = proto_wire::decode_packed_info(&packed)
            {
                match &mut payload {
                    MessagePayload::Audio { audio_text, .. } => {
                        if let Some(t) = pi.audio_text {
                            *audio_text = t;
                        }
                    }
                    MessagePayload::Image { path, .. } => {
                        if let Some(f) = pi.img_filename {
                            *path = f;
                        }
                    }
                    MessagePayload::Video { path, .. } => {
                        if let Some(f) = pi.video_filename {
                            *path = f;
                        }
                    }
                    MessagePayload::File { file_name, .. } => {
                        if file_name.is_empty()
                            && let Some(f) = pi.file_filename
                        {
                            *file_name = f;
                        }
                    }
                    _ => {}
                }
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
                str_time: Message::format_timestamp(ts),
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
        out
    }
}

impl DataBaseBackend for DatabaseV4 {
    fn version(&self) -> WeChatVersion {
        WeChatVersion::V4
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
        if !self.contact_db.exists() {
            return Ok(Vec::new());
        }
        let conn = Self::open_ro(&self.contact_db)?;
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

        let sql_full = "SELECT username, alias, remark, nick_name, small_head_url, big_head_url, extra_buffer FROM contact";
        let sql_min = "SELECT username, alias, remark, nick_name, small_head_url, big_head_url, NULL FROM contact";
        let mut stmt = conn
            .prepare(sql_full)
            .or_else(|_| conn.prepare(sql_min))
            .map_err(|e| WxError::Database(e.to_string()))?;

        let rows = stmt
            .query_map([], |row| {
                let wxid: String = row.get(0)?;
                let extra: Vec<u8> = row.get::<_, Option<Vec<u8>>>(6)?.unwrap_or_default();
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
                Ok(Contact {
                    wxid,
                    alias: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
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
                })
            })
            .map_err(|e| WxError::Database(e.to_string()))?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    fn get_contact_by_username(&self, wxid: &str) -> Result<Option<Contact>> {
        Ok(self.get_contacts()?.into_iter().find(|c| c.wxid == wxid))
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
        let contacts: HashMap<String, Contact> = self
            .get_contacts()?
            .into_iter()
            .map(|c| (c.wxid.clone(), c))
            .collect();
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
        let contact_map: HashMap<String, Contact> = self
            .get_contacts()
            .unwrap_or_default()
            .into_iter()
            .map(|c| (c.wxid.clone(), c))
            .collect();

        let dbs = if username.starts_with("gh_") && !self.biz_message_dbs.is_empty() {
            &self.biz_message_dbs
        } else {
            &self.message_dbs
        };

        let mut all = Vec::new();
        for db_path in dbs {
            all.extend(self.query_v4_message_db(db_path, &table, username, time_range, &contact_map));
        }
        all.sort_by_key(|m| (m.timestamp, m.sort_seq, m.local_id));
        Ok(all)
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
        let sql = format!("SELECT {col} FROM kNonStoreEmoticonTable WHERE md5 = ?1");
        Ok(conn.query_row(&sql, [md5], |r| r.get::<_, String>(0)).ok())
    }

    fn get_hardlink_image(&self, md5: &str) -> Result<Option<HardLinkMedia>> {
        self.query_v4_hardlink("image_hardlink_info_v3", md5)
    }

    fn get_hardlink_video(&self, md5: &str) -> Result<Option<HardLinkMedia>> {
        self.query_v4_hardlink("video_hardlink_info_v3", md5)
    }

    fn get_hardlink_file(&self, md5: &str) -> Result<Option<HardLinkMedia>> {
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
