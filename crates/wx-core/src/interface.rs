use crate::{Contact, Message, MessageType, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WeChatVersion {
    V3,
    V4,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct TimeRange {
    pub start: Option<i64>,
    pub end: Option<i64>,
}

impl TimeRange {
    pub fn contains(&self, ts: i64) -> bool {
        if let Some(s) = self.start
            && ts < s
        {
            return false;
        }
        if let Some(e) = self.end
            && ts > e
        {
            return false;
        }
        true
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummary {
    pub username: String,
    pub display_name: String,
    pub summary: String,
    pub last_timestamp: i64,
    pub unread_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FavoriteItem {
    pub local_id: i64,
    pub fav_type: i64,
    pub from_user: String,
    pub real_chat_name: String,
    pub search_key: String,
    pub update_time: i64,
    pub xml_content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardLinkMedia {
    pub md5: String,
    pub file_name: String,
    pub dir1: String,
    pub dir2: String,
    pub file_size: u64,
    pub modify_time: i64,
}

/// WeChat Moments (朋友圈) feed item for `exporter_pyq`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MomentFeed {
    pub feed_id: String,
    pub username: String,
    pub nickname: String,
    pub timestamp: i64,
    pub str_time: String,
    pub feed_type: i32,
    pub content: String,
    pub media_urls: Vec<String>,
    pub link_title: Option<String>,
    pub link_url: Option<String>,
    pub location: Option<String>,
}

/// Persistent application settings mirroring `app/data/config.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub db_dir: String,
    pub wx_dir: String,
    pub output_dir: String,
    pub resources_dir: String,
    pub my_wxid: String,
    pub my_nickname: String,
    pub xor_key: u8,
    pub openai_base_url: String,
    pub openai_api_key: String,
    pub openai_model: String,
    #[serde(default)]
    pub dark_mode: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            db_dir: String::new(),
            wx_dir: String::new(),
            output_dir: "./data/export".to_string(),
            resources_dir: "./_internal/exporter/resources".to_string(),
            my_wxid: String::new(),
            my_nickname: "我".to_string(),
            xor_key: 0,
            openai_base_url: "https://api.openai.com/v1".to_string(),
            openai_api_key: String::new(),
            openai_model: "gpt-4o-mini".to_string(),
            dark_mode: false,
        }
    }
}

impl AppConfig {
    pub fn load(path: impl AsRef<Path>) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: impl AsRef<Path>) -> Result<()> {
        if let Some(p) = path.as_ref().parent() {
            std::fs::create_dir_all(p)?;
        }
        let s = serde_json::to_string_pretty(self)
            .map_err(|e| crate::WxError::Parse(e.to_string()))?;
        std::fs::write(path, s)?;
        Ok(())
    }
}

/// Unified database trait mirroring `wxManager.db_main.DataBaseInterface`,
/// abstracting over WeChat PC v3 (`DataBaseV3`) and v4 (`DataBaseV4`).
pub trait DataBaseBackend: Send + Sync {
    fn version(&self) -> WeChatVersion;

    /// Auto-detected owner account `wxid` when determinable from the database (e.g. Weixin v4).
    fn detected_my_wxid(&self) -> Option<String> {
        None
    }

    fn get_sessions(&self) -> Result<Vec<SessionSummary>>;
    fn get_contacts(&self) -> Result<Vec<Contact>>;
    fn get_contact_by_username(&self, wxid: &str) -> Result<Option<Contact>>;
    fn get_chatroom_members(&self, chatroom_wxid: &str) -> Result<Vec<Contact>>;

    fn get_messages(&self, username: &str, time_range: Option<TimeRange>) -> Result<Vec<Message>>;
    /// Fast indexed query returning `(latest_messages_asc, total_count)` for instant UI loading.
    fn get_latest_messages(&self, username: &str, limit: usize) -> Result<(Vec<Message>, usize)> {
        let all = self.get_messages(username, None)?;
        let total = all.len();
        let start = total.saturating_sub(limit);
        Ok((all[start..].to_vec(), total))
    }
    /// Fetch a chronological context window centered around `(target_server_id, target_local_id, target_timestamp)`
    /// for exact jump-to-message navigation from search results (prefers globally unique `MsgSvrID` across shards).
    fn get_messages_around(
        &self,
        username: &str,
        target_server_id: i64,
        target_local_id: i64,
        target_timestamp: i64,
        half_window: usize,
    ) -> Result<(Vec<Message>, usize)> {
        let all = self.get_messages(username, None)?;
        let total = all.len();
        if total == 0 {
            return Ok((Vec::new(), 0));
        }
        let idx = (target_server_id != 0)
            .then(|| {
                all.iter()
                    .position(|m| m.server_id == target_server_id && m.timestamp == target_timestamp)
                    .or_else(|| all.iter().position(|m| m.server_id == target_server_id))
            })
            .flatten()
            .or_else(|| {
                all.iter()
                    .position(|m| m.local_id == target_local_id && m.timestamp == target_timestamp)
            })
            .or_else(|| {
                all.iter()
                    .enumerate()
                    .min_by_key(|(_, m)| (m.timestamp - target_timestamp).abs())
                    .map(|(i, _)| i)
            })
            .unwrap_or(total - 1);
        let start = idx.saturating_sub(half_window);
        let end = (idx + half_window + 1).min(total);
        Ok((all[start..end].to_vec(), total))
    }
    /// Fetch a chronological context window centered on the first message at or after `start_ts`
    /// (falling back to the last message if `start_ts` is beyond the newest message).
    /// Returns `(messages_slice, total_count, Option<(server_id, local_id, timestamp)>)`.
    fn get_messages_at_timestamp(
        &self,
        username: &str,
        start_ts: i64,
        half_window: usize,
    ) -> Result<(Vec<Message>, usize, Option<(i64, i64, i64)>)> {
        let all = self.get_messages(username, None)?;
        let total = all.len();
        if total == 0 {
            return Ok((Vec::new(), 0, None));
        }
        let idx = all
            .iter()
            .position(|m| m.timestamp >= start_ts)
            .unwrap_or(total - 1);
        let target = &all[idx];
        let target_ids = Some((target.server_id, target.local_id, target.timestamp));
        let start = idx.saturating_sub(half_window);
        let end = (idx + half_window + 1).min(total);
        Ok((all[start..end].to_vec(), total, target_ids))
    }
    fn get_messages_paged(
        &self,
        username: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<Message>> {
        let msgs = self.get_messages(username, None)?;
        Ok(msgs.into_iter().skip(offset).take(limit).collect())
    }
    fn get_messages_by_type(
        &self,
        username: &str,
        msg_type: MessageType,
        time_range: Option<TimeRange>,
    ) -> Result<Vec<Message>>;
    fn get_messages_by_keyword(
        &self,
        username: Option<&str>,
        keyword: &str,
        time_range: Option<TimeRange>,
        limit: usize,
    ) -> Result<Vec<Message>>;
    fn get_message_by_server_id(&self, username: &str, server_id: i64) -> Result<Option<Message>>;
    fn get_messages_calendar(&self, username: &str) -> Result<Vec<String>>;

    fn get_avatar_buffer(&self, username: &str) -> Result<Option<Vec<u8>>>;
    fn get_media_buffer(&self, server_id: i64, is_open_im: bool) -> Result<Option<Vec<u8>>>;
    fn get_emoji_url(&self, md5: &str, thumb: bool) -> Result<Option<String>>;
    fn get_emoji_desc(&self, md5: &str) -> Result<Option<String>> {
        let _ = md5;
        Ok(None)
    }
    fn get_hardlink_image(&self, md5: &str) -> Result<Option<HardLinkMedia>> {
        let _ = md5;
        Ok(None)
    }
    fn get_hardlink_video(&self, md5: &str) -> Result<Option<HardLinkMedia>> {
        let _ = md5;
        Ok(None)
    }
    fn get_hardlink_file(&self, md5: &str) -> Result<Option<HardLinkMedia>> {
        let _ = md5;
        Ok(None)
    }
    fn get_audio_text(&self, server_id: i64) -> Result<Option<String>> {
        let _ = server_id;
        Ok(None)
    }
    fn get_favorites(&self, talker: Option<&str>) -> Result<Vec<FavoriteItem>> {
        let _ = talker;
        Ok(Vec::new())
    }

    fn merge_from(&mut self, other_db_dir: &Path) -> Result<usize>;
}
