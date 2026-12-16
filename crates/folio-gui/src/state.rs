//! Folio (拾笺) application state, directory auto-discovery, and background worker channel.

use crate::audio::VoicePlayer;
use crate::images::ImageCache;
use crate::stats::{
    MessageStatsReport, PersonDetailQuery, PersonDetailReport, SpeakerSort, StatsDatePreset,
    StatsDirectionFilter, StatsPreviewQuery, StatsPreviewResult, StatsPreviewTarget, StatsQuery,
    StatsScope, StatsTypeFilter, compute_message_stats, compute_person_detail,
    query_stats_preview_messages, time_range_for_stats_preset,
};
use chrono::{Datelike, Duration, Local, NaiveDate, TimeZone};
use eframe::egui::Vec2;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use wx_core::{
    AppConfig, Contact, ContactType, DataBaseBackend, Message, MessageType, TimeRange,
    WeChatVersion,
};
use wx_decrypt::{DetectedWeChatEnv, OneClickResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavTab {
    Chat,
    Stats,
    Export,
    Tools,
    Settings,
    About,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatsRankTab {
    TopChats,
    Speakers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormatChoice {
    Html,
    Pdf,
    Docx,
    Xlsx,
    Csv,
    Markdown,
    Json,
    Txt,
}

impl ExportFormatChoice {
    pub const ALL: [Self; 8] = [
        Self::Html,
        Self::Pdf,
        Self::Docx,
        Self::Xlsx,
        Self::Csv,
        Self::Markdown,
        Self::Json,
        Self::Txt,
    ];

    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            Self::Html => "HTML 网页归档",
            Self::Pdf => "PDF 打印文档",
            Self::Docx => "DOCX Word 文档",
            Self::Xlsx => "XLSX Excel 表格",
            Self::Csv => "CSV 逗号分隔表",
            Self::Markdown => "Markdown 按日分节",
            Self::Json => "JSON 结构化数据",
            Self::Txt => "TXT 纯文本",
        }
    }

    pub fn badge(self) -> &'static str {
        match self {
            Self::Html => "HTML",
            Self::Pdf => "PDF",
            Self::Docx => "DOCX",
            Self::Xlsx => "XLSX",
            Self::Csv => "CSV",
            Self::Markdown => "MD",
            Self::Json => "JSON",
            Self::Txt => "TXT",
        }
    }

    pub fn to_exporter_fmt(self) -> wx_exporter::ExportFormat {
        match self {
            Self::Html => wx_exporter::ExportFormat::Html,
            Self::Pdf => wx_exporter::ExportFormat::Pdf,
            Self::Docx => wx_exporter::ExportFormat::Docx,
            Self::Xlsx => wx_exporter::ExportFormat::Xlsx,
            Self::Csv => wx_exporter::ExportFormat::Csv,
            Self::Markdown => wx_exporter::ExportFormat::Markdown,
            Self::Json => wx_exporter::ExportFormat::Json,
            Self::Txt => wx_exporter::ExportFormat::Txt,
        }
    }

    pub fn supports_media(self) -> bool {
        self.to_exporter_fmt().supports_media()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContactFilter {
    All,
    Friends,
    Groups,
    OpenIm,
    Services,
}

impl ContactFilter {
    pub const ALL: [(Self, &'static str); 5] = [
        (Self::All, "全部"),
        (Self::Friends, "好友"),
        (Self::Groups, "群聊"),
        (Self::OpenIm, "企微"),
        (Self::Services, "服务号"),
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContactSort {
    RecentTime,
    NameAsc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlobalSearchScope {
    All,
    Direct,
    Groups,
}

impl GlobalSearchScope {
    pub const ALL: [(Self, &'static str); 3] = [
        (Self::All, "全部"),
        (Self::Direct, "仅私聊"),
        (Self::Groups, "仅群聊"),
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatDatePreset {
    All,
    Last7Days,
    Last30Days,
    ThisYear,
    Custom,
}

impl ChatDatePreset {
    pub const ALL: [(Self, &'static str); 5] = [
        (Self::All, "全部日期"),
        (Self::Last7Days, "近7天"),
        (Self::Last30Days, "近30天"),
        (Self::ThisYear, "今年"),
        (Self::Custom, "自定义"),
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatTypeFilter {
    All,
    Text,
    Image,
    Audio,
    Video,
    File,
    Link,
    Merged,
}

impl ChatTypeFilter {
    pub const ALL: [(Self, &'static str); 8] = [
        (Self::All, "全部"),
        (Self::Text, "文本"),
        (Self::Image, "图片"),
        (Self::Audio, "语音"),
        (Self::Video, "视频"),
        (Self::File, "文件"),
        (Self::Link, "链接"),
        (Self::Merged, "合并记录"),
    ];

    pub fn matches(self, m: &Message) -> bool {
        match self {
            Self::All => true,
            Self::Text => matches!(m.msg_type, MessageType::Text | MessageType::Quote),
            Self::Image => m.msg_type == MessageType::Image,
            Self::Audio => m.msg_type == MessageType::Audio,
            Self::Video => matches!(m.msg_type, MessageType::Video | MessageType::WeChatVideo),
            Self::File => m.msg_type == MessageType::File,
            Self::Link => matches!(m.msg_type, MessageType::LinkMessage | MessageType::FavNote),
            Self::Merged => m.msg_type == MessageType::MergedMessages,
        }
    }
}

pub fn clean_session_preview(raw: &str) -> String {
    let mut s = raw.trim();
    // Strip group sender prefix `wxid_xxx:\n` if present
    if let Some((prefix, rest)) = s.split_once(":\n")
        && prefix.len() < 64
        && !prefix.contains('\n')
    {
        s = rest.trim();
    }
    if s.starts_with('<') {
        if let Some(t) = wx_db::xml_parser::extract_tag_text(s, "title")
            && !t.is_empty()
        {
            return collapse_single_line(&t);
        }
        let stripped = wx_db::xml_parser::strip_xml_tags(s);
        if stripped.is_empty() {
            return "[富媒体消息]".to_string();
        }
        return collapse_single_line(&stripped);
    }
    collapse_single_line(s)
}

/// Canonical session-list preview formatter used by both startup hydration and click-to-load,
/// guaranteeing consistent formatting and group speaker prefixes before and after clicking.
pub fn format_message_preview(wxid: &str, last: &Message, contacts: &[Contact]) -> Option<String> {
    let preview = clean_session_preview(&last.to_text());
    if preview.is_empty() {
        return None;
    }
    if wxid.ends_with("@chatroom")
        && !last.is_sender
        && !matches!(last.msg_type, MessageType::System | MessageType::Pat)
    {
        let sender_name = if !last.display_name.is_empty() && last.display_name != last.sender_id {
            last.display_name.clone()
        } else if !last.sender_id.is_empty() {
            contacts
                .iter()
                .find(|c| c.wxid == last.sender_id)
                .map(|c| c.display_name().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| last.display_name.clone())
        } else {
            String::new()
        };
        if !sender_name.is_empty() {
            return Some(format!("{sender_name}: {preview}"));
        }
    }
    Some(preview)
}

/// Format an initial `SessionTable` / `Session` row preview (including group speaker prefix)
/// while waiting for exact message-table hydration in the background.
fn format_raw_session_summary(
    username: &str,
    display_name: &str,
    raw_summary: &str,
    contacts: &[Contact],
) -> Option<String> {
    let trimmed = raw_summary.trim();
    let (prefix_sender, body_raw) = if let Some((prefix, rest)) = trimmed.split_once(":\n")
        && prefix.len() < 64
        && !prefix.contains('\n')
    {
        (Some(prefix.trim()), rest.trim())
    } else {
        (None, trimmed)
    };
    let preview = clean_session_preview(body_raw);
    if preview.is_empty() {
        return None;
    }
    if username.ends_with("@chatroom") {
        let sender = if !display_name.is_empty() && display_name != username {
            display_name.to_string()
        } else if let Some(px) = prefix_sender {
            contacts
                .iter()
                .find(|c| c.wxid == px)
                .map(|c| c.display_name().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| px.to_string())
        } else {
            String::new()
        };
        if !sender.is_empty()
            && !preview.starts_with(&format!("{sender}:"))
            && !preview.starts_with(&format!("{sender}："))
        {
            return Some(format!("{sender}: {preview}"));
        }
    }
    Some(preview)
}

fn collapse_single_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Identifies WeChat Official Accounts, Service Accounts, and built-in system notification accounts.
pub fn is_service_or_system(c: &Contact) -> bool {
    if c.contact_type == ContactType::Public || c.wxid.starts_with("gh_") {
        return true;
    }
    matches!(
        c.wxid.as_str(),
        "notifymessage"
            | "newsapp"
            | "weixin"
            | "fmessage"
            | "medianote"
            | "floatbottle"
            | "qmessage"
            | "qqmail"
            | "tmessage"
            | "mphelper"
            | "officialaccounts"
            | "brandsessionholder"
            | "brandservicesessionholder"
            | "appbrand_notify_message"
            | "appbrandcustomerservicemsg"
            | "readerapp"
            | "blogapp"
            | "facebookapp"
            | "qqfriend"
            | "masssendapp"
            | "feedsapp"
            | "voipapp"
            | "voicevoipapp"
            | "voiceinputapp"
            | "linkedinplugin"
            | "lbsapp"
            | "shakeapp"
            | "bottleapp"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JumpTarget {
    pub server_id: i64,
    pub local_id: i64,
    pub timestamp: i64,
}

impl JumpTarget {
    pub fn from_message(m: &Message) -> Self {
        Self {
            server_id: m.server_id,
            local_id: m.local_id,
            timestamp: m.timestamp,
        }
    }

    pub fn matches(&self, m: &Message) -> bool {
        if self.server_id != 0 && m.server_id != 0 {
            m.server_id == self.server_id
        } else {
            m.local_id == self.local_id && m.timestamp == self.timestamp
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonthlyChartRange {
    Last6,
    Last12,
    Last24,
    All,
    Custom,
}

impl MonthlyChartRange {
    pub const ALL: [(Self, &'static str); 5] = [
        (Self::Last6, "近6月"),
        (Self::Last12, "近12月"),
        (Self::Last24, "近24月"),
        (Self::All, "全部"),
        (Self::Custom, "自定义"),
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollGoal {
    None,
    Target(JumpTarget),
    Bottom,
}

#[derive(Debug, Clone)]
pub struct StatsSnapshot {
    pub scope: StatsScope,
    pub date_preset: StatsDatePreset,
    pub start_date: String,
    pub end_date: String,
    pub type_filter: StatsTypeFilter,
    pub direction: StatsDirectionFilter,
    pub member: Option<String>,
    pub calendar_year: Option<i32>,
    pub focus_date: Option<NaiveDate>,
    pub focus_weekday_hour: Option<(usize, usize)>,
}

impl StatsSnapshot {
    pub fn short_label(&self) -> String {
        let base = match &self.scope {
            StatsScope::Global => "全局总统计".to_string(),
            StatsScope::Conversation { name, .. } => name.clone(),
        };
        if let Some(fd) = self.focus_date {
            return format!("{base} · {}", fd.format("%Y-%m-%d"));
        }
        if let Some((wd, hr)) = self.focus_weekday_hour {
            let wd_names = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];
            return format!("{base} · {} {:02}:00", wd_names[wd.min(6)], hr);
        }
        if self.date_preset == StatsDatePreset::Custom {
            let s = self.start_date.trim();
            let e = self.end_date.trim();
            if !s.is_empty() && !e.is_empty() {
                return format!("{base} · {s}~{e}");
            }
            if !s.is_empty() {
                return format!("{base} · {s}起");
            }
            if !e.is_empty() {
                return format!("{base} · 至{e}");
            }
            return format!("{base} · 自定义");
        }
        if self.date_preset != StatsDatePreset::All {
            let p_lbl = StatsDatePreset::ALL
                .iter()
                .find(|(p, _)| *p == self.date_preset)
                .map(|(_, l)| *l)
                .unwrap_or("自定义");
            return format!("{base} · {p_lbl}");
        }
        base
    }
}

#[derive(Debug, Clone)]
pub struct ImportedArchive {
    pub wxid: String,
    pub name: String,
    pub source_format: String,
    #[allow(dead_code)]
    pub source_path: String,
    pub imported_at: String,
    pub file_path: PathBuf,
    pub messages: Vec<Message>,
}

impl ImportedArchive {
    pub fn date_span(&self) -> String {
        let first = self
            .messages
            .first()
            .map(|m| m.str_time.get(..10).unwrap_or(&m.str_time))
            .unwrap_or("");
        let last = self
            .messages
            .last()
            .map(|m| m.str_time.get(..10).unwrap_or(&m.str_time))
            .unwrap_or("");
        if first.is_empty() && last.is_empty() {
            "未知时间".to_string()
        } else if first == last || last.is_empty() {
            first.to_string()
        } else {
            format!("{first} ~ {last}")
        }
    }
}

pub enum BgResult {
    ContactsLoaded(
        Result<
            (
                Vec<Contact>,
                HashMap<String, i64>,
                HashMap<String, String>,
                WeChatVersion,
            ),
            String,
        >,
    ),
    SessionPreviewsHydrated {
        summaries: HashMap<String, String>,
        times: HashMap<String, i64>,
    },
    MessagesLoaded {
        seq: u64,
        wxid: String,
        scroll_to_bottom: bool,
        result: Result<(Vec<Message>, usize), String>,
    },
    MessagesAroundLoaded {
        seq: u64,
        wxid: String,
        target: JumpTarget,
        result: Result<(Vec<Message>, usize), String>,
    },
    SelfProfileLoaded(Option<Contact>),
    EnvDetected(DetectedWeChatEnv),
    ChatroomMembersLoaded {
        wxid: String,
        members: Vec<Contact>,
    },
    GlobalSearchLoaded {
        keyword: String,
        result: Result<Vec<Message>, String>,
    },
    ChatSearchLoaded {
        wxid: String,
        keyword: String,
        result: Result<Vec<Message>, String>,
    },
    StatsLoaded {
        seq: u64,
        result: Result<MessageStatsReport, String>,
    },
    ChatStatsModalLoaded {
        seq: u64,
        result: Result<MessageStatsReport, String>,
    },
    StatsPreviewLoaded {
        seq: u64,
        result: Result<StatsPreviewResult, String>,
    },
    PersonDetailLoaded {
        seq: u64,
        result: Result<PersonDetailReport, String>,
    },
    StatsMembersLoaded {
        wxid: String,
        members: Vec<Contact>,
    },
    ChatActiveDatesLoaded {
        wxid: String,
        dates: BTreeMap<NaiveDate, usize>,
    },
    ExportProgress(wx_exporter::ExportProgress),
    ExportFinished(Result<String, String>),
    ImportFinished(Result<(Vec<ImportedArchive>, String), String>),
    OneClickProgress(String),
    OneClickFinished(Result<OneClickResult, String>),
    ToolLog(String),
}

pub fn auto_discover_paths(exe_dir: &Path) -> (Option<PathBuf>, Option<PathBuf>) {
    let mut roots = vec![exe_dir.to_path_buf()];
    if let Some(p) = exe_dir.parent() {
        roots.push(p.to_path_buf());
        if let Some(gp) = p.parent() {
            roots.push(gp.to_path_buf());
        }
    }

    let mut found_res = None;
    for r in &roots {
        let p = r.join("_internal").join("exporter").join("resources");
        if p.exists() {
            found_res = Some(p);
            break;
        }
    }

    let mut found_db = None;
    for r in &roots {
        for base in [
            r.join("folio_data"),
            r.join("app").join("Database").join("Msg"),
        ] {
            if base.exists()
                && let Ok(entries) = std::fs::read_dir(&base)
            {
                for entry in entries.flatten() {
                    let candidate = entry.path().join("Msg");
                    if candidate.join("MicroMsg.db").exists()
                        || candidate.join("contact.db").exists()
                        || candidate.join("contact").join("contact.db").exists()
                    {
                        found_db = Some(candidate);
                        break;
                    }
                    if entry.path().join("MicroMsg.db").exists()
                        || entry.path().join("contact.db").exists()
                    {
                        found_db = Some(entry.path());
                        break;
                    }
                }
            }
            if found_db.is_some() {
                break;
            }
        }
        if found_db.is_some() {
            break;
        }
        for sub in ["decrypted_db", "db"] {
            let p = r.join(sub);
            if p.join("MicroMsg.db").exists() || p.join("contact.db").exists() {
                found_db = Some(p);
                break;
            }
        }
        if found_db.is_some() {
            break;
        }
    }

    (found_db, found_res)
}

pub struct FolioApp {
    pub tab: NavTab,
    pub config_path: PathBuf,
    pub config: AppConfig,
    pub db: Option<Arc<dyn DataBaseBackend>>,
    pub db_version: Option<WeChatVersion>,

    // Chat state
    pub contacts: Vec<Contact>,
    pub session_times: HashMap<String, i64>,
    pub session_summaries: HashMap<String, String>,
    pub category_filter: ContactFilter,
    pub contact_sort: ContactSort,
    pub services_expanded: bool,
    pub selected_wxid: Option<String>,
    pub loaded_wxid: Option<String>,
    pub selected_name: String,
    pub current_chatroom_members: Vec<Contact>,
    pub messages: Vec<Message>,
    pub messages_total: usize,
    pub msg_display_limit: usize,
    pub expanded_merged_ids: HashSet<i64>,
    pub msg_load_seq: u64,
    pub jump_target_msg: Option<JumpTarget>,
    pub scroll_goal: ScrollGoal,
    pub viewing_historical_slice: bool,
    pub my_profile: Option<Contact>,
    pub detected_env: DetectedWeChatEnv,
    // Global search dropdown state (left panel: contacts + groups + all chats)
    pub global_search_query: String,
    pub global_search_open: bool,
    pub global_search_focus: bool,
    pub global_search_scope: GlobalSearchScope,
    pub global_search_last_dispatched: String,
    pub global_search_hits: Vec<Message>,
    pub global_search_loading: bool,

    // In-conversation search dropdown state (right chat header: current chat only)
    pub chat_search_query: String,
    pub chat_search_open: bool,
    pub chat_search_focus: bool,
    pub chat_search_date_preset: ChatDatePreset,
    pub chat_search_start_date: String,
    pub chat_search_end_date: String,
    pub chat_search_member: Option<String>,
    pub chat_member_picker_open: bool,
    pub chat_member_picker_query: String,
    pub chat_search_type: ChatTypeFilter,
    pub chat_search_last_dispatched: String,
    pub chat_search_hits: Vec<Message>,
    pub chat_search_loading: bool,

    // Per-conversation Date Jump dropdown state
    pub chat_date_jump_open: bool,
    pub chat_date_jump_str: String,
    pub chat_active_dates_wxid: Option<String>,
    pub chat_active_dates: BTreeMap<NaiveDate, usize>,
    pub chat_active_dates_loading: bool,

    pub status_text: String,
    pub last_error: bool,

    // Message Statistics state (Global + Per-Conversation with full filters & back-level history)
    pub stats_scope: StatsScope,
    pub stats_date_preset: StatsDatePreset,
    pub stats_start_date: String,
    pub stats_end_date: String,
    pub stats_type: StatsTypeFilter,
    pub stats_direction: StatsDirectionFilter,
    pub stats_member: Option<String>,
    pub stats_member_picker_open: bool,
    pub stats_member_picker_query: String,
    pub stats_chat_picker_open: bool,
    pub stats_chat_picker_query: String,
    pub stats_include_services: bool,
    pub stats_speaker_query: String,
    pub stats_speaker_sort: SpeakerSort,
    pub stats_rank_tab: StatsRankTab,
    pub stats_calendar_year: Option<i32>,
    pub stats_calendar_show_all: bool,
    pub stats_focus_month: Option<String>,
    pub stats_focus_date: Option<NaiveDate>,
    pub stats_focus_weekday_hour: Option<(usize, usize)>,
    pub stats_monthly_range: MonthlyChartRange,
    pub stats_monthly_start: String,
    pub stats_monthly_end: String,
    pub stats_history: Vec<StatsSnapshot>,
    pub stats_loading: bool,
    pub stats_seq: u64,
    pub stats_report: Option<MessageStatsReport>,
    pub stats_members_cache: Vec<Contact>,

    // Standalone Stats Message Filter & Previewer Modal state
    pub stats_preview_open: bool,
    pub stats_preview_opened_this_frame: bool,
    pub stats_preview_target: Option<StatsPreviewTarget>,
    pub stats_preview_query: String,
    pub stats_preview_date_preset: StatsDatePreset,
    pub stats_preview_start_date: String,
    pub stats_preview_end_date: String,
    pub stats_preview_type: StatsTypeFilter,
    pub stats_preview_direction: StatsDirectionFilter,
    pub stats_preview_chat_filter: Option<String>,
    pub stats_preview_member_filter: Option<String>,
    pub stats_preview_focus_date: Option<NaiveDate>,
    pub stats_preview_focus_weekday_hour: Option<(usize, usize)>,
    pub stats_preview_newest_first: bool,
    pub stats_preview_loading: bool,
    pub stats_preview_seq: u64,
    pub stats_preview_result: StatsPreviewResult,

    // Standalone Conversation Stats Modal state (opened from chat header without switching tabs)
    pub chat_stats_modal_open: bool,
    pub chat_stats_modal_opened_this_frame: bool,
    pub chat_stats_modal_wxid: String,
    pub chat_stats_modal_name: String,
    pub chat_stats_modal_date_preset: StatsDatePreset,
    pub chat_stats_modal_start_date: String,
    pub chat_stats_modal_end_date: String,
    pub chat_stats_modal_type: StatsTypeFilter,
    pub chat_stats_modal_direction: StatsDirectionFilter,
    pub chat_stats_modal_focus_month: Option<String>,
    pub chat_stats_monthly_range: MonthlyChartRange,
    pub chat_stats_monthly_start: String,
    pub chat_stats_monthly_end: String,
    pub chat_stats_modal_report: Option<MessageStatsReport>,
    pub chat_stats_modal_loading: bool,
    pub chat_stats_modal_seq: u64,

    // Person Detail Modal state
    pub person_detail_open: bool,
    pub person_detail_opened_this_frame: bool,
    pub person_detail_loading: bool,
    pub person_detail_seq: u64,
    pub person_detail_report: Option<PersonDetailReport>,

    // Export & Import archive state
    pub export_format: ExportFormatChoice,
    pub export_media: wx_exporter::MediaExportOptions,
    pub export_progress: Option<wx_exporter::ExportProgress>,
    pub export_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    pub export_log: String,
    pub imported_archives: Vec<ImportedArchive>,
    pub import_custom_name: String,
    pub import_log: String,
    pub chat_export_open: bool,
    pub chat_export_filters_open: bool,
    pub chat_export_media_open: bool,
    pub chat_export_date_preset: ChatDatePreset,
    pub chat_export_start_date: String,
    pub chat_export_end_date: String,
    pub chat_export_type: ChatTypeFilter,
    pub chat_export_member: Option<String>,
    pub chat_export_keyword: String,
    pub chat_export_member_picker_open: bool,
    pub chat_export_member_picker_query: String,

    // Tools state
    pub show_advanced_tools: bool,
    pub one_click_status: String,
    pub dec_is_v4: bool,
    pub dec_key: String,
    pub dec_src_dir: String,
    pub dec_dst_dir: String,
    pub dat_src_dir: String,
    pub dat_dst_dir: String,
    pub dat_xor_hex: String,
    pub merge_src_dir: String,
    pub tool_log: String,

    // Image cache, voice player & lightbox
    pub image_cache: ImageCache,
    pub voice_player: VoicePlayer,
    pub lightbox_path: Option<PathBuf>,
    pub lightbox_zoom: f32,
    pub lightbox_pan: Vec2,

    // Background worker channel
    pub tx: Sender<BgResult>,
    pub rx: Receiver<BgResult>,
    pub busy: bool,
}

impl FolioApp {
    pub fn new() -> Self {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));
        let config_path = exe_dir.join("folio_config.json");
        let legacy_path = exe_dir.join("memotrace_rs_config.json");
        let mut config = if config_path.exists() {
            AppConfig::load(&config_path)
        } else if legacy_path.exists() {
            AppConfig::load(&legacy_path)
        } else {
            AppConfig::default()
        };

        let (auto_db, auto_res) = auto_discover_paths(&exe_dir);
        if config.db_dir.is_empty()
            && let Some(d) = auto_db
        {
            config.db_dir = d.display().to_string();
        }
        // Auto-infer my_wxid & wx_dir from db_dir parent folder (e.g. folio_data/wxid_xxx/Msg) if empty
        let wxid_guess = Path::new(&config.db_dir)
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .map(|s| s.to_string());
        if config.my_wxid.is_empty()
            && let Some(ref wxid) = wxid_guess
            && (wxid.starts_with("wxid_") || !wxid.eq_ignore_ascii_case("Database"))
        {
            config.my_wxid = wxid.clone();
        }
        if config.wx_dir.is_empty()
            && let Some(profile) = std::env::var_os("USERPROFILE")
            && let Some(ref wxid) = wxid_guess
        {
            let cand = PathBuf::from(&profile)
                .join("Documents")
                .join("WeChat Files")
                .join(wxid);
            if cand.exists() {
                config.wx_dir = cand.display().to_string();
            }
        }
        if (!Path::new(&config.resources_dir).exists() || config.resources_dir.is_empty())
            && let Some(r) = auto_res
        {
            config.resources_dir = r.display().to_string();
        }
        if config.output_dir.is_empty() || config.output_dir == "./data/export" {
            config.output_dir = exe_dir.join("folio_exports").display().to_string();
        }

        let (tx, rx) = mpsc::channel();
        let mut app = Self {
            tab: NavTab::Chat,
            config_path,
            config,
            db: None,
            db_version: None,
            contacts: Vec::new(),
            session_times: HashMap::new(),
            session_summaries: HashMap::new(),
            category_filter: ContactFilter::All,
            contact_sort: ContactSort::RecentTime,
            services_expanded: false,
            selected_wxid: None,
            loaded_wxid: None,
            selected_name: String::new(),
            current_chatroom_members: Vec::new(),
            messages: Vec::new(),
            messages_total: 0,
            msg_display_limit: 200,
            expanded_merged_ids: HashSet::new(),
            msg_load_seq: 0,
            jump_target_msg: None,
            scroll_goal: ScrollGoal::None,
            viewing_historical_slice: false,
            my_profile: None,
            detected_env: DetectedWeChatEnv::default(),
            global_search_query: String::new(),
            global_search_open: false,
            global_search_focus: false,
            global_search_scope: GlobalSearchScope::All,
            global_search_last_dispatched: String::new(),
            global_search_hits: Vec::new(),
            global_search_loading: false,
            chat_search_query: String::new(),
            chat_search_open: false,
            chat_search_focus: false,
            chat_search_date_preset: ChatDatePreset::All,
            chat_search_start_date: String::new(),
            chat_search_end_date: String::new(),
            chat_search_member: None,
            chat_member_picker_open: false,
            chat_member_picker_query: String::new(),
            chat_search_type: ChatTypeFilter::All,
            chat_search_last_dispatched: String::new(),
            chat_search_hits: Vec::new(),
            chat_search_loading: false,
            chat_date_jump_open: false,
            chat_date_jump_str: Local::now().format("%Y-%m-%d").to_string(),
            chat_active_dates_wxid: None,
            chat_active_dates: BTreeMap::new(),
            chat_active_dates_loading: false,
            status_text: "未连接数据库".to_string(),
            last_error: false,
            stats_scope: StatsScope::Global,
            stats_date_preset: StatsDatePreset::All,
            stats_start_date: String::new(),
            stats_end_date: String::new(),
            stats_type: StatsTypeFilter::All,
            stats_direction: StatsDirectionFilter::All,
            stats_member: None,
            stats_member_picker_open: false,
            stats_member_picker_query: String::new(),
            stats_chat_picker_open: false,
            stats_chat_picker_query: String::new(),
            stats_include_services: false,
            stats_speaker_query: String::new(),
            stats_speaker_sort: SpeakerSort::Total,
            stats_rank_tab: StatsRankTab::TopChats,
            stats_calendar_year: None,
            stats_calendar_show_all: false,
            stats_monthly_range: MonthlyChartRange::Last12,
            stats_monthly_start: String::new(),
            stats_monthly_end: String::new(),
            stats_focus_month: None,
            stats_focus_date: None,
            stats_focus_weekday_hour: None,
            stats_history: Vec::new(),
            stats_loading: false,
            stats_seq: 0,
            stats_report: None,
            stats_members_cache: Vec::new(),
            stats_preview_open: false,
            stats_preview_opened_this_frame: false,
            stats_preview_target: None,
            stats_preview_query: String::new(),
            stats_preview_date_preset: StatsDatePreset::All,
            stats_preview_start_date: String::new(),
            stats_preview_end_date: String::new(),
            stats_preview_type: StatsTypeFilter::All,
            stats_preview_direction: StatsDirectionFilter::All,
            stats_preview_chat_filter: None,
            stats_preview_member_filter: None,
            stats_preview_focus_date: None,
            stats_preview_focus_weekday_hour: None,
            stats_preview_newest_first: true,
            stats_preview_loading: false,
            stats_preview_seq: 0,
            stats_preview_result: StatsPreviewResult::default(),
            chat_stats_modal_open: false,
            chat_stats_modal_opened_this_frame: false,
            chat_stats_modal_wxid: String::new(),
            chat_stats_modal_name: String::new(),
            chat_stats_modal_date_preset: StatsDatePreset::All,
            chat_stats_modal_start_date: String::new(),
            chat_stats_modal_end_date: String::new(),
            chat_stats_modal_type: StatsTypeFilter::All,
            chat_stats_modal_direction: StatsDirectionFilter::All,
            chat_stats_modal_focus_month: None,
            chat_stats_modal_report: None,
            chat_stats_modal_loading: false,
            chat_stats_modal_seq: 0,
            chat_stats_monthly_range: MonthlyChartRange::Last12,
            chat_stats_monthly_start: String::new(),
            chat_stats_monthly_end: String::new(),
            person_detail_open: false,
            person_detail_opened_this_frame: false,
            person_detail_loading: false,
            person_detail_seq: 0,
            person_detail_report: None,
            export_format: ExportFormatChoice::Html,
            export_media: wx_exporter::MediaExportOptions::default(),
            export_progress: None,
            export_cancel: None,
            export_log: String::new(),
            imported_archives: Vec::new(),
            import_custom_name: String::new(),
            import_log: String::new(),
            chat_export_open: false,
            chat_export_filters_open: false,
            chat_export_media_open: false,
            chat_export_date_preset: ChatDatePreset::All,
            chat_export_start_date: String::new(),
            chat_export_end_date: String::new(),
            chat_export_type: ChatTypeFilter::All,
            chat_export_member: None,
            chat_export_keyword: String::new(),
            chat_export_member_picker_open: false,
            chat_export_member_picker_query: String::new(),
            show_advanced_tools: false,
            one_click_status: String::new(),
            dec_is_v4: false,
            dec_key: String::new(),
            dec_src_dir: String::new(),
            dec_dst_dir: exe_dir.join("decrypted_db").display().to_string(),
            dat_src_dir: String::new(),
            dat_dst_dir: exe_dir.join("decoded_images").display().to_string(),
            dat_xor_hex: String::new(),
            merge_src_dir: String::new(),
            tool_log: String::new(),
            image_cache: ImageCache::new(),
            voice_player: VoicePlayer::new(),
            lightbox_path: None,
            lightbox_zoom: 1.0,
            lightbox_pan: Vec2::ZERO,
            tx,
            rx,
            busy: false,
        };

        app.imported_archives = load_imported_archives_from_disk();
        app.merge_imported_into_contacts();

        if !app.config.db_dir.is_empty() && Path::new(&app.config.db_dir).exists() {
            app.reload_database();
        } else if let Some(first) = app.imported_archives.first().cloned() {
            app.load_messages_for(first.wxid, first.name);
        }
        app.refresh_detected_env();
        app
    }

    pub fn imported_archives_dir() -> PathBuf {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));
        exe_dir.join("folio_imports")
    }

    pub fn merge_imported_into_contacts(&mut self) {
        self.contacts
            .retain(|c| !c.wxid.starts_with("imported::"));
        for arch in &self.imported_archives {
            let contact = Contact {
                wxid: arch.wxid.clone(),
                nickname: arch.name.clone(),
                remark: format!("{} [导入]", arch.name),
                ..Contact::default()
            };
            self.contacts.insert(0, contact);
            if let Some(last) = arch.messages.last() {
                self.session_times
                    .insert(arch.wxid.clone(), last.timestamp);
                let preview = clean_session_preview(&last.to_text());
                if !preview.is_empty() {
                    self.session_summaries.insert(arch.wxid.clone(), preview);
                }
            }
        }
    }

    pub fn trigger_import_files(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() || self.busy {
            return;
        }
        let (paths, deduped) = dedup_import_batch(paths);
        let custom_name = if paths.len() == 1 {
            let s = self.import_custom_name.trim().to_string();
            (!s.is_empty()).then_some(s)
        } else {
            None
        };
        let imports_dir = Self::imported_archives_dir();
        self.busy = true;
        self.last_error = false;
        self.status_text = format!("正在导入 {} 个归档文件…", paths.len());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = std::fs::create_dir_all(&imports_dir);
            let mut imported = Vec::new();
            let mut errors = Vec::new();
            let mut total_msgs = 0usize;
            for (idx, p) in paths.iter().enumerate() {
                let name_override = if idx == 0 {
                    custom_name.as_deref()
                } else {
                    None
                };
                match import_single_archive_file(p, &imports_dir, name_override, idx) {
                    Ok(arch) => {
                        total_msgs += arch.messages.len();
                        imported.push(arch);
                    }
                    Err(e) => {
                        let fname = p
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("未知文件");
                        errors.push(format!("{fname}: {e}"));
                    }
                }
            }
            let res = if imported.is_empty() {
                Err(errors.join("；"))
            } else {
                let mut msg = format!(
                    "已导入 {} 个会话（共 {} 条消息）",
                    imported.len(),
                    total_msgs
                );
                if deduped > 0 {
                    msg.push_str(&format!("，已自动去重 {deduped} 个同名低优先级文件"));
                }
                if !errors.is_empty() {
                    msg.push_str(&format!("，{} 个文件跳过（{}）", errors.len(), errors[0]));
                }
                Ok((imported, msg))
            };
            let _ = tx.send(BgResult::ImportFinished(res));
        });
    }

    pub fn trigger_import_folder(&mut self, dir: PathBuf) {
        let mut paths = Vec::new();
        collect_importable_files_recursive(&dir, &mut paths);
        paths.sort();
        if paths.is_empty() {
            self.last_error = true;
            self.import_log = format!(
                "目录 {}（含子目录）中未找到可导入的 JSON / CSV / XLSX / MD / TXT 会话归档",
                dir.display()
            );
            self.status_text = "未找到可导入文件".to_string();
            return;
        }
        self.trigger_import_files(paths);
    }

    pub fn remove_imported_archive(&mut self, wxid: &str) {
        if let Some(pos) = self.imported_archives.iter().position(|a| a.wxid == wxid) {
            let removed = self.imported_archives.remove(pos);
            let _ = std::fs::remove_file(&removed.file_path);
            self.contacts.retain(|c| c.wxid != wxid);
            self.session_times.remove(wxid);
            self.session_summaries.remove(wxid);
            if self.selected_wxid.as_deref() == Some(wxid) {
                self.selected_wxid = None;
                self.selected_name.clear();
                self.loaded_wxid = None;
                self.messages.clear();
                self.messages_total = 0;
            }
            self.last_error = false;
            self.import_log = format!("已移除导入会话「{}」", removed.name);
            self.status_text = self.import_log.clone();
        }
    }

    pub fn refresh_detected_env(&mut self) {
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let env = wx_decrypt::detect_wechat_env();
            let _ = tx.send(BgResult::EnvDetected(env));
        });
    }

    pub fn trigger_one_click(&mut self) {
        if self.busy {
            return;
        }
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));
        let out_root = exe_dir.join("folio_data");
        let vlist = PathBuf::from(&self.config.resources_dir).join("version_list.json");
        let vlist_opt = vlist.exists().then_some(vlist);

        self.busy = true;
        self.last_error = false;
        self.one_click_status = "1/4 正在检测本机运行中的微信进程...".to_string();
        self.status_text = "正在一键解析".to_string();

        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let tx_prog = std::sync::Mutex::new(tx.clone());
            let res = wx_decrypt::one_click_extract_and_decrypt(
                &out_root,
                vlist_opt.as_deref(),
                move |step| {
                    if let Ok(guard) = tx_prog.lock() {
                        let _ = guard.send(BgResult::OneClickProgress(step.to_string()));
                    }
                },
            )
            .map_err(|e| e.to_string());
            let _ = tx.send(BgResult::OneClickFinished(res));
        });
    }

    pub fn reload_database(&mut self) {
        let dir = PathBuf::from(&self.config.db_dir);
        if !dir.exists() {
            self.last_error = true;
            self.status_text = "数据库路径不存在".to_string();
            return;
        }
        match wx_db::open_database(&dir) {
            Ok(backend) => {
                if let Some(real_wxid) = backend.detected_my_wxid()
                    && !real_wxid.is_empty()
                    && self.config.my_wxid != real_wxid
                {
                    self.config.my_wxid = real_wxid;
                    let _ = self.config.save(&self.config_path);
                }
                wx_decrypt::configure_v4_image_keys(&self.config.my_wxid);
                let arc_db: Arc<dyn DataBaseBackend> = Arc::from(backend);
                self.db = Some(arc_db.clone());
                self.global_search_hits.clear();
                self.global_search_last_dispatched.clear();
                self.chat_search_hits.clear();
                self.chat_search_last_dispatched.clear();
                self.stats_report = None;
                self.busy = true;
                self.last_error = false;
                self.status_text = "正在读取联系人".to_string();
                let tx = self.tx.clone();
                let my_wxid = self.config.my_wxid.clone();
                std::thread::spawn(move || {
                    let ver = arc_db.version();
                    if !my_wxid.is_empty()
                        && let Ok(me) = arc_db.get_contact_by_username(&my_wxid)
                    {
                        let _ = tx.send(BgResult::SelfProfileLoaded(me));
                    }
                    let res = arc_db
                        .get_contacts()
                        .map(|mut contacts| {
                            let mut times: HashMap<String, i64> = HashMap::new();
                            let mut summaries: HashMap<String, String> = HashMap::new();
                            if let Ok(sessions) = arc_db.get_sessions() {
                                for s in sessions {
                                    let prev_ts = times.get(&s.username).copied().unwrap_or(0);
                                    if s.last_timestamp >= prev_ts {
                                        times.insert(s.username.clone(), s.last_timestamp);
                                        if let Some(formatted) = format_raw_session_summary(
                                            &s.username,
                                            &s.display_name,
                                            &s.summary,
                                            &contacts,
                                        ) {
                                            summaries.insert(s.username, formatted);
                                        }
                                    }
                                }
                            }
                            contacts.sort_by(|a, b| {
                                let ta = times.get(&a.wxid).copied().unwrap_or(0);
                                let tb = times.get(&b.wxid).copied().unwrap_or(0);
                                tb.cmp(&ta).then_with(|| {
                                    a.display_name()
                                        .to_lowercase()
                                        .cmp(&b.display_name().to_lowercase())
                                })
                            });
                            (contacts, times, summaries, ver)
                        })
                        .map_err(|e| e.to_string());
                    let hydrate_contacts = res.as_ref().ok().map(|(c, _, _, _)| c.clone());
                    let _ = tx.send(BgResult::ContactsLoaded(res));

                    // Background hydration: fill missing previews, resolve group speaker names,
                    // and unify formatting with click-to-load (`format_message_preview`) in 2 waves.
                    if let Some(contacts) = hydrate_contacts {
                        let non_service: Vec<&Contact> = contacts
                            .iter()
                            .filter(|c| !is_service_or_system(c))
                            .collect();
                        let mut wave_summaries = HashMap::new();
                        let mut wave_times = HashMap::new();
                        for (idx, c) in non_service.iter().enumerate() {
                            if let Ok((msgs, _)) = arc_db.get_latest_messages(&c.wxid, 1)
                                && let Some(last) = msgs.last()
                            {
                                if last.timestamp > 0 {
                                    wave_times.insert(c.wxid.clone(), last.timestamp);
                                }
                                if let Some(formatted) =
                                    format_message_preview(&c.wxid, last, &contacts)
                                {
                                    wave_summaries.insert(c.wxid.clone(), formatted);
                                }
                            }
                            if idx == 59 && (!wave_summaries.is_empty() || !wave_times.is_empty()) {
                                let _ = tx.send(BgResult::SessionPreviewsHydrated {
                                    summaries: std::mem::take(&mut wave_summaries),
                                    times: std::mem::take(&mut wave_times),
                                });
                            }
                        }
                        if !wave_summaries.is_empty() || !wave_times.is_empty() {
                            let _ = tx.send(BgResult::SessionPreviewsHydrated {
                                summaries: wave_summaries,
                                times: wave_times,
                            });
                        }
                    }
                });
            }
            Err(e) => {
                self.last_error = true;
                self.status_text = format!("打开失败: {e}");
            }
        }
    }

    pub fn is_selected_chatroom(&self) -> bool {
        self.selected_wxid
            .as_deref()
            .is_some_and(|id| id.ends_with("@chatroom"))
    }

    pub fn has_active_chat_filters(&self) -> bool {
        self.chat_search_date_preset != ChatDatePreset::All
            || self.chat_search_member.is_some()
            || self.chat_search_type != ChatTypeFilter::All
    }

    pub fn has_active_export_filters(&self) -> bool {
        self.chat_export_date_preset != ChatDatePreset::All
            || self.chat_export_member.is_some()
            || self.chat_export_type != ChatTypeFilter::All
            || !self.chat_export_keyword.trim().is_empty()
    }

    pub fn chat_search_time_range(&self) -> Option<TimeRange> {
        Self::time_range_for_preset(
            self.chat_search_date_preset,
            &self.chat_search_start_date,
            &self.chat_search_end_date,
        )
    }

    pub fn time_range_for_preset(
        preset: ChatDatePreset,
        start_str: &str,
        end_str: &str,
    ) -> Option<TimeRange> {
        let now = Local::now();
        match preset {
            ChatDatePreset::All => None,
            ChatDatePreset::Last7Days => Some(TimeRange {
                start: Some((now - Duration::days(7)).timestamp()),
                end: None,
            }),
            ChatDatePreset::Last30Days => Some(TimeRange {
                start: Some((now - Duration::days(30)).timestamp()),
                end: None,
            }),
            ChatDatePreset::ThisYear => {
                let start = NaiveDate::from_ymd_opt(now.year(), 1, 1)
                    .and_then(|d| d.and_hms_opt(0, 0, 0))
                    .and_then(|dt| Local.from_local_datetime(&dt).single())
                    .map(|dt| dt.timestamp());
                Some(TimeRange { start, end: None })
            }
            ChatDatePreset::Custom => {
                let start = parse_local_date_bound(start_str, false);
                let end = parse_local_date_bound(end_str, true);
                if start.is_none() && end.is_none() {
                    None
                } else {
                    Some(TimeRange { start, end })
                }
            }
        }
    }

    pub fn arm_scroll_goal(&mut self, goal: ScrollGoal) {
        self.scroll_goal = goal;
    }

    pub fn cancel_scroll_goal(&mut self) {
        self.scroll_goal = ScrollGoal::None;
    }

    pub fn load_messages_for(&mut self, wxid: String, display_name: String) {
        if let Some(arch) = self
            .imported_archives
            .iter()
            .find(|a| a.wxid == wxid)
            .cloned()
        {
            let switched = self.selected_wxid.as_deref() != Some(wxid.as_str());
            if switched {
                self.chat_date_jump_open = false;
                self.chat_active_dates_wxid = None;
                self.chat_active_dates.clear();
                self.chat_active_dates_loading = false;
                self.chat_search_hits.clear();
                self.chat_search_last_dispatched.clear();
                self.chat_search_loading = false;
                self.chat_search_member = None;
                self.chat_member_picker_open = false;
                self.chat_member_picker_query.clear();
                self.chat_export_member = None;
                self.chat_export_member_picker_open = false;
                self.chat_export_member_picker_query.clear();
                self.current_chatroom_members.clear();
            }
            self.msg_load_seq = self.msg_load_seq.wrapping_add(1);
            self.selected_wxid = Some(wxid.clone());
            self.selected_name = if display_name.is_empty() {
                arch.name.clone()
            } else {
                display_name
            };
            self.loaded_wxid = Some(wxid);
            self.jump_target_msg = None;
            self.viewing_historical_slice = false;
            self.messages_total = arch.messages.len();
            self.messages = arch.messages;
            self.busy = false;
            self.last_error = false;
            self.arm_scroll_goal(ScrollGoal::Bottom);
            self.status_text = format!("已加载导入归档 · {} 条消息", self.messages_total);
            return;
        }
        let Some(db) = self.db.clone() else { return };
        let switched = self.selected_wxid.as_deref() != Some(wxid.as_str());
        if switched {
            self.chat_date_jump_open = false;
            self.chat_active_dates_wxid = None;
            self.chat_active_dates.clear();
            self.chat_active_dates_loading = false;
            self.chat_search_hits.clear();
            self.chat_search_last_dispatched.clear();
            self.chat_search_loading = false;
            self.chat_search_member = None;
            self.chat_member_picker_open = false;
            self.chat_member_picker_query.clear();
            self.chat_export_member = None;
            self.chat_export_member_picker_open = false;
            self.chat_export_member_picker_query.clear();
            self.current_chatroom_members.clear();
        }
        self.msg_load_seq = self.msg_load_seq.wrapping_add(1);
        let seq = self.msg_load_seq;
        self.selected_wxid = Some(wxid.clone());
        self.selected_name = display_name;
        self.jump_target_msg = None;
        self.cancel_scroll_goal();
        self.viewing_historical_slice = false;
        self.msg_display_limit = 200;
        let limit = self.msg_display_limit;
        self.busy = true;
        self.last_error = false;
        self.status_text = "正在加载记录".to_string();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = db
                .get_latest_messages(&wxid, limit)
                .map_err(|e| e.to_string());
            let _ = tx.send(BgResult::MessagesLoaded {
                seq,
                wxid: wxid.clone(),
                scroll_to_bottom: true,
                result,
            });
            if wxid.ends_with("@chatroom")
                && let Ok(members) = db.get_chatroom_members(&wxid)
            {
                let _ = tx.send(BgResult::ChatroomMembersLoaded { wxid, members });
            }
        });
    }

    /// Jump directly to a specific historical message from search results,
    /// loading a ±120-message context window and scrolling/highlighting the exact target row.
    pub fn load_messages_around(
        &mut self,
        wxid: String,
        display_name: String,
        target: JumpTarget,
    ) {
        let Some(db) = self.db.clone() else { return };
        let switched = self.selected_wxid.as_deref() != Some(wxid.as_str());
        if switched {
            self.chat_date_jump_open = false;
            self.chat_active_dates_wxid = None;
            self.chat_active_dates.clear();
            self.chat_active_dates_loading = false;
            self.chat_search_hits.clear();
            self.chat_search_last_dispatched.clear();
            self.chat_search_loading = false;
            self.chat_search_member = None;
            self.chat_member_picker_open = false;
            self.chat_member_picker_query.clear();
            self.chat_export_member = None;
            self.chat_export_member_picker_open = false;
            self.chat_export_member_picker_query.clear();
            self.current_chatroom_members.clear();
        }
        self.msg_load_seq = self.msg_load_seq.wrapping_add(1);
        let seq = self.msg_load_seq;
        self.selected_wxid = Some(wxid.clone());
        self.selected_name = display_name;
        self.jump_target_msg = Some(target);

        // Fast path: if already loaded in current conversation, scroll immediately without hitting DB!
        if !switched && self.messages.iter().any(|m| target.matches(m)) {
            self.arm_scroll_goal(ScrollGoal::Target(target));
            self.status_text = "已定位到目标消息".to_string();
            return;
        }

        // Wait until the new context slice arrives before snapping scroll offset
        self.cancel_scroll_goal();
        self.busy = true;
        self.last_error = false;
        self.status_text = "正在定位历史消息…".to_string();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = db
                .get_messages_around(&wxid, target.server_id, target.local_id, target.timestamp, 120)
                .map_err(|e| e.to_string());
            let _ = tx.send(BgResult::MessagesAroundLoaded {
                seq,
                wxid: wxid.clone(),
                target,
                result,
            });
            if switched
                && wxid.ends_with("@chatroom")
                && let Ok(members) = db.get_chatroom_members(&wxid)
            {
                let _ = tx.send(BgResult::ChatroomMembersLoaded { wxid, members });
            }
        });
    }

    pub fn trigger_global_search(&mut self) {
        let kw = self.global_search_query.trim().to_string();
        if kw.is_empty() {
            self.global_search_hits.clear();
            self.global_search_last_dispatched.clear();
            self.global_search_loading = false;
            return;
        }
        let Some(db) = self.db.clone() else { return };
        self.global_search_last_dispatched = kw.clone();
        self.global_search_loading = true;

        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = db
                .get_messages_by_keyword(None, &kw, None, 160)
                .map_err(|e| e.to_string());
            let _ = tx.send(BgResult::GlobalSearchLoaded {
                keyword: kw,
                result,
            });
        });
    }

    pub fn trigger_chat_search(&mut self) {
        let kw = self.chat_search_query.trim().to_string();
        let has_filters = self.has_active_chat_filters();
        if kw.is_empty() && !has_filters {
            self.chat_search_hits.clear();
            self.chat_search_last_dispatched.clear();
            self.chat_search_loading = false;
            return;
        }
        let Some(db) = self.db.clone() else { return };
        let Some(wxid) = self.selected_wxid.clone() else { return };
        let time_range = self.chat_search_time_range();
        let member_filter = self.chat_search_member.clone();
        let type_filter = self.chat_search_type;
        self.chat_search_last_dispatched = kw.clone();
        self.chat_search_loading = true;

        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let scan_limit = if kw.is_empty() { 50_000 } else { 5_000 };
            let result = db
                .get_messages_by_keyword(Some(&wxid), &kw, time_range, scan_limit)
                .map(|mut list| {
                    let is_group = wxid.ends_with("@chatroom");
                    list.retain(|m| {
                        if !type_filter.matches(m) {
                            return false;
                        }
                        if let Some(ref mem) = member_filter {
                            if mem == "me" {
                                if !m.is_sender {
                                    return false;
                                }
                            } else if is_group {
                                if m.is_sender || m.sender_id != *mem {
                                    return false;
                                }
                            } else if m.is_sender
                                || (!m.sender_id.is_empty() && m.sender_id != *mem)
                            {
                                return false;
                            }
                        }
                        true
                    });
                    if list.len() > 200 {
                        list = list.split_off(list.len() - 200);
                    }
                    list
                })
                .map_err(|e| e.to_string());
            let _ = tx.send(BgResult::ChatSearchLoaded {
                wxid,
                keyword: kw,
                result,
            });
        });
    }

    pub fn open_lightbox(&mut self, path: PathBuf) {
        self.lightbox_path = Some(path);
        self.lightbox_zoom = 1.0;
        self.lightbox_pan = Vec2::ZERO;
    }

    /// Open the standalone Stats Message Filter & Previewer modal for a leaderboard
    /// conversation or speaker, inheriting the current statistics filters & heatmap drill-down
    /// without leaving the Statistics tab.
    pub fn open_stats_preview(
        &mut self,
        target: StatsPreviewTarget,
        initial_type: StatsTypeFilter,
    ) {
        self.stats_preview_open = true;
        self.stats_preview_opened_this_frame = true;
        self.stats_preview_target = Some(target);
        self.stats_preview_query.clear();
        self.stats_preview_date_preset = self.stats_date_preset;
        self.stats_preview_start_date = self.stats_start_date.clone();
        self.stats_preview_end_date = self.stats_end_date.clone();
        self.stats_preview_type = initial_type;
        self.stats_preview_direction = self.stats_direction;
        self.stats_preview_chat_filter = None;
        self.stats_preview_member_filter = None;
        self.stats_preview_focus_date = self.stats_focus_date;
        self.stats_preview_focus_weekday_hour = self.stats_focus_weekday_hour;
        self.stats_preview_newest_first = true;
        self.stats_preview_result = StatsPreviewResult::default();
        self.trigger_stats_preview_query();
    }

    pub fn trigger_stats_preview_query(&mut self) {
        let Some(db) = self.db.clone() else { return };
        let Some(target) = self.stats_preview_target.clone() else {
            return;
        };
        self.stats_preview_seq = self.stats_preview_seq.wrapping_add(1);
        let seq = self.stats_preview_seq;
        self.stats_preview_loading = true;

        let query = StatsPreviewQuery {
            target,
            time_range: time_range_for_stats_preset(
                self.stats_preview_date_preset,
                &self.stats_preview_start_date,
                &self.stats_preview_end_date,
            ),
            type_filter: self.stats_preview_type,
            direction: self.stats_preview_direction,
            keyword: self.stats_preview_query.clone(),
            chat_filter: self.stats_preview_chat_filter.clone(),
            member_filter: self.stats_preview_member_filter.clone(),
            include_services: self.stats_include_services,
            my_wxid: self.config.my_wxid.clone(),
            focus_date: self.stats_preview_focus_date,
            focus_weekday_hour: self.stats_preview_focus_weekday_hour,
            limit: 500,
        };
        let contacts = self.contacts.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = query_stats_preview_messages(db.as_ref(), &contacts, &query)
                .map_err(|e| e.to_string());
            let _ = tx.send(BgResult::StatsPreviewLoaded { seq, result });
        });
    }

    pub fn open_person_detail(
        &mut self,
        wxid: String,
        fallback_name: String,
        is_me: bool,
        scope_chat: Option<(String, String)>,
    ) {
        let Some(db) = self.db.clone() else {
            return;
        };
        self.person_detail_open = true;
        self.person_detail_opened_this_frame = true;
        self.person_detail_loading = true;
        self.person_detail_report = None;
        self.person_detail_seq = self.person_detail_seq.wrapping_add(1);
        let seq = self.person_detail_seq;

        let my_nickname = self
            .contacts
            .iter()
            .find(|c| !self.config.my_wxid.is_empty() && c.wxid == self.config.my_wxid)
            .map(|c| c.display_name().to_string())
            .unwrap_or_default();

        let query = PersonDetailQuery {
            wxid,
            fallback_name,
            is_me,
            scope_chat,
            include_services: self.stats_include_services,
            my_wxid: self.config.my_wxid.clone(),
            my_nickname,
        };
        let contacts = self.contacts.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = compute_person_detail(db.as_ref(), &contacts, &query)
                .map_err(|e| e.to_string());
            let _ = tx.send(BgResult::PersonDetailLoaded { seq, result });
        });
    }

    pub fn snapshot_stats(&self) -> StatsSnapshot {
        StatsSnapshot {
            scope: self.stats_scope.clone(),
            date_preset: self.stats_date_preset,
            start_date: self.stats_start_date.clone(),
            end_date: self.stats_end_date.clone(),
            type_filter: self.stats_type,
            direction: self.stats_direction,
            member: self.stats_member.clone(),
            calendar_year: self.stats_calendar_year,
            focus_date: self.stats_focus_date,
            focus_weekday_hour: self.stats_focus_weekday_hour,
        }
    }

    pub fn push_stats_history(&mut self) {
        let snap = self.snapshot_stats();
        if self
            .stats_history
            .last()
            .is_some_and(|prev| prev.short_label() == snap.short_label())
        {
            return;
        }
        self.stats_history.push(snap);
        if self.stats_history.len() > 24 {
            self.stats_history.remove(0);
        }
    }

    pub fn restore_stats_snapshot(&mut self, snap: StatsSnapshot) {
        let prev_wxid = match &self.stats_scope {
            StatsScope::Conversation { wxid, .. } => Some(wxid.clone()),
            StatsScope::Global => None,
        };
        let next_wxid = match &snap.scope {
            StatsScope::Conversation { wxid, .. } => Some(wxid.clone()),
            StatsScope::Global => None,
        };
        self.stats_scope = snap.scope;
        self.stats_date_preset = snap.date_preset;
        self.stats_start_date = snap.start_date;
        self.stats_end_date = snap.end_date;
        self.stats_type = snap.type_filter;
        self.stats_direction = snap.direction;
        self.stats_member = snap.member;
        self.stats_calendar_year = snap.calendar_year;
        self.stats_focus_date = snap.focus_date;
        self.stats_focus_weekday_hour = snap.focus_weekday_hour;
        self.stats_chat_picker_open = false;
        self.stats_member_picker_open = false;

        if prev_wxid != next_wxid {
            self.stats_members_cache.clear();
            if let Some(wxid) = next_wxid
                && wxid.ends_with("@chatroom")
                && let Some(db) = self.db.clone()
            {
                let tx = self.tx.clone();
                std::thread::spawn(move || {
                    if let Ok(members) = db.get_chatroom_members(&wxid) {
                        let _ = tx.send(BgResult::StatsMembersLoaded { wxid, members });
                    }
                });
            }
        }
        self.trigger_stats_query();
    }

    pub fn pop_stats_history(&mut self) -> bool {
        if let Some(snap) = self.stats_history.pop() {
            self.restore_stats_snapshot(snap);
            true
        } else {
            false
        }
    }

    pub fn load_chat_active_dates(&mut self) {
        let Some(db) = self.db.clone() else { return };
        let Some(wxid) = self.selected_wxid.clone() else { return };
        if self.chat_active_dates_wxid.as_deref() == Some(wxid.as_str())
            && !self.chat_active_dates.is_empty()
        {
            return;
        }
        self.chat_active_dates_loading = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let mut map: BTreeMap<NaiveDate, usize> = BTreeMap::new();
            if let Ok(msgs) = db.get_messages(&wxid, None) {
                for m in msgs {
                    if let Some(dt) = Local.timestamp_opt(m.timestamp, 0).single() {
                        *map.entry(dt.date_naive()).or_insert(0) += 1;
                    }
                }
            }
            let _ = tx.send(BgResult::ChatActiveDatesLoaded { wxid, dates: map });
        });
    }

    /// Jump directly to the first message on or after `date` in the currently selected conversation.
    pub fn jump_to_chat_date(&mut self, date: NaiveDate) {
        let Some(db) = self.db.clone() else { return };
        let Some(wxid) = self.selected_wxid.clone() else { return };
        let Some(start_ts) = date
            .and_hms_opt(0, 0, 0)
            .and_then(|dt| Local.from_local_datetime(&dt).earliest())
            .map(|dt| dt.timestamp())
        else {
            return;
        };

        self.chat_date_jump_str = date.format("%Y-%m-%d").to_string();
        self.chat_date_jump_open = false;
        self.msg_load_seq = self.msg_load_seq.wrapping_add(1);
        let seq = self.msg_load_seq;
        self.cancel_scroll_goal();
        self.busy = true;
        self.last_error = false;
        self.status_text = format!("正在跳转至 {}…", date.format("%Y-%m-%d"));
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res = db
                .get_messages_at_timestamp(&wxid, start_ts, 120)
                .map_err(|e| e.to_string());
            match res {
                Ok((list, total, Some((sid, lid, ts)))) => {
                    let _ = tx.send(BgResult::MessagesAroundLoaded {
                        seq,
                        wxid,
                        target: JumpTarget {
                            server_id: sid,
                            local_id: lid,
                            timestamp: ts,
                        },
                        result: Ok((list, total)),
                    });
                }
                Ok((list, total, None)) => {
                    let _ = tx.send(BgResult::MessagesLoaded {
                        seq,
                        wxid,
                        scroll_to_bottom: true,
                        result: Ok((list, total)),
                    });
                }
                Err(e) => {
                    let _ = tx.send(BgResult::MessagesAroundLoaded {
                        seq,
                        wxid,
                        target: JumpTarget {
                            server_id: 0,
                            local_id: 0,
                            timestamp: start_ts,
                        },
                        result: Err(e),
                    });
                }
            }
        });
    }

    pub fn open_conversation_stats(&mut self, wxid: String, name: String) {
        let changed = match &self.stats_scope {
            StatsScope::Conversation { wxid: cur, .. } => cur != &wxid,
            StatsScope::Global => true,
        };
        if changed && self.tab == NavTab::Stats {
            self.push_stats_history();
        }
        self.stats_scope = StatsScope::Conversation {
            wxid: wxid.clone(),
            name,
        };
        if changed {
            self.stats_member = None;
            self.stats_member_picker_open = false;
            self.stats_member_picker_query.clear();
            self.stats_members_cache.clear();
            if wxid.ends_with("@chatroom")
                && let Some(db) = self.db.clone()
            {
                let tx = self.tx.clone();
                std::thread::spawn(move || {
                    if let Ok(members) = db.get_chatroom_members(&wxid) {
                        let _ = tx.send(BgResult::StatsMembersLoaded { wxid, members });
                    }
                });
            }
        }
        self.tab = NavTab::Stats;
        self.trigger_stats_query();
    }

    pub fn open_chat_stats_modal(&mut self, wxid: String, name: String) {
        let same = self.chat_stats_modal_wxid == wxid;
        self.chat_stats_modal_open = true;
        self.chat_stats_modal_opened_this_frame = true;
        if !same {
            self.chat_stats_modal_wxid = wxid;
            self.chat_stats_modal_name = name;
            self.chat_stats_modal_date_preset = StatsDatePreset::All;
            self.chat_stats_modal_start_date.clear();
            self.chat_stats_modal_end_date.clear();
            self.chat_stats_modal_type = StatsTypeFilter::All;
            self.chat_stats_modal_direction = StatsDirectionFilter::All;
            self.chat_stats_modal_focus_month = None;
            self.chat_stats_modal_report = None;
        } else {
            self.chat_stats_modal_name = name;
        }
        self.trigger_chat_stats_modal_query();
    }

    pub fn trigger_chat_stats_modal_query(&mut self) {
        let Some(db) = self.db.clone() else { return };
        if self.chat_stats_modal_wxid.is_empty() {
            return;
        }
        self.chat_stats_modal_seq = self.chat_stats_modal_seq.wrapping_add(1);
        let seq = self.chat_stats_modal_seq;
        self.chat_stats_modal_loading = true;

        let my_nick = self
            .my_profile
            .as_ref()
            .map(|c| c.display_name().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.config.my_nickname.clone());

        let query = StatsQuery {
            scope: StatsScope::Conversation {
                wxid: self.chat_stats_modal_wxid.clone(),
                name: self.chat_stats_modal_name.clone(),
            },
            time_range: time_range_for_stats_preset(
                self.chat_stats_modal_date_preset,
                &self.chat_stats_modal_start_date,
                &self.chat_stats_modal_end_date,
            ),
            type_filter: self.chat_stats_modal_type,
            direction: self.chat_stats_modal_direction,
            member_wxid: None,
            include_services: true,
            my_wxid: self.config.my_wxid.clone(),
            my_nickname: my_nick,
            focus_month: self.chat_stats_modal_focus_month.clone(),
            focus_date: None,
            focus_weekday_hour: None,
        };
        let contacts = self.contacts.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = compute_message_stats(db.as_ref(), &contacts, &query)
                .map_err(|e| e.to_string());
            let _ = tx.send(BgResult::ChatStatsModalLoaded { seq, result });
        });
    }

    pub fn trigger_stats_query(&mut self) {
        let Some(db) = self.db.clone() else { return };
        self.stats_seq = self.stats_seq.wrapping_add(1);
        let seq = self.stats_seq;
        self.stats_loading = true;
        self.last_error = false;
        self.status_text = match &self.stats_scope {
            StatsScope::Global => "正在汇总全局消息统计…".to_string(),
            StatsScope::Conversation { name, .. } => format!("正在统计「{name}」…"),
        };

        let my_nick = self
            .my_profile
            .as_ref()
            .map(|c| c.display_name().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.config.my_nickname.clone());

        let query = StatsQuery {
            scope: self.stats_scope.clone(),
            time_range: time_range_for_stats_preset(
                self.stats_date_preset,
                &self.stats_start_date,
                &self.stats_end_date,
            ),
            type_filter: self.stats_type,
            direction: self.stats_direction,
            member_wxid: match self.stats_scope {
                StatsScope::Conversation { .. } => self.stats_member.clone(),
                StatsScope::Global => None,
            },
            include_services: self.stats_include_services,
            my_wxid: self.config.my_wxid.clone(),
            my_nickname: my_nick,
            focus_month: self.stats_focus_month.clone(),
            focus_date: self.stats_focus_date,
            focus_weekday_hour: self.stats_focus_weekday_hour,
        };
        let contacts = self.contacts.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = compute_message_stats(db.as_ref(), &contacts, &query)
                .map_err(|e| e.to_string());
            let _ = tx.send(BgResult::StatsLoaded { seq, result });
        });
    }

    pub fn load_more_messages(&mut self) {
        let Some(db) = self.db.clone() else { return };
        let Some(wxid) = self.selected_wxid.clone() else { return };
        self.msg_load_seq = self.msg_load_seq.wrapping_add(1);
        let seq = self.msg_load_seq;
        self.cancel_scroll_goal();
        self.msg_display_limit += 300;
        let limit = self.msg_display_limit;
        self.busy = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = db
                .get_latest_messages(&wxid, limit)
                .map_err(|e| e.to_string());
            let _ = tx.send(BgResult::MessagesLoaded {
                seq,
                wxid,
                scroll_to_bottom: false,
                result,
            });
        });
    }

    pub fn poll_background(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            if !matches!(
                msg,
                BgResult::ExportProgress(_) | BgResult::SessionPreviewsHydrated { .. }
            ) {
                self.busy = false;
            }
            match msg {
                BgResult::SessionPreviewsHydrated { summaries, times } => {
                    for (wxid, preview) in summaries {
                        self.session_summaries.insert(wxid, preview);
                    }
                    let mut times_updated = false;
                    for (wxid, ts) in times {
                        let prev = self.session_times.get(&wxid).copied().unwrap_or(0);
                        if ts > prev {
                            self.session_times.insert(wxid, ts);
                            times_updated = true;
                        }
                    }
                    if times_updated {
                        let times_ref = &self.session_times;
                        self.contacts.sort_by(|a, b| {
                            let ta = times_ref.get(&a.wxid).copied().unwrap_or(0);
                            let tb = times_ref.get(&b.wxid).copied().unwrap_or(0);
                            tb.cmp(&ta).then_with(|| {
                                a.display_name()
                                    .to_lowercase()
                                    .cmp(&b.display_name().to_lowercase())
                            })
                        });
                    }
                }
                BgResult::ContactsLoaded(Ok((list, times, summaries, ver))) => {
                    self.db_version = Some(ver);
                    self.last_error = false;
                    let friends = list
                        .iter()
                        .filter(|c| !is_service_or_system(c) && !c.is_chatroom() && !c.is_open_im())
                        .count();
                    let groups = list.iter().filter(|c| c.is_chatroom()).count();
                    self.status_text = format!("{ver:?} · {friends} 好友 · {groups} 群聊");
                    self.session_times = times;
                    self.session_summaries = summaries;
                    // Resolve own display nickname from contacts if still default
                    if !self.config.my_wxid.is_empty()
                        && let Some(me_c) = list.iter().find(|c| c.wxid == self.config.my_wxid)
                    {
                        if self.my_profile.is_none() {
                            self.my_profile = Some(me_c.clone());
                        }
                        if self.config.my_nickname.is_empty() || self.config.my_nickname == "我" {
                            self.config.my_nickname = me_c.display_name().to_string();
                        }
                    }
                // Refresh currently selected chat (or auto-select first non-service chat on initial load)
                let reload_target = if let Some(sel) = self.selected_wxid.clone() {
                    let name = list
                        .iter()
                        .find(|c| c.wxid == sel)
                        .map(|c| c.display_name().to_string())
                        .unwrap_or_else(|| self.selected_name.clone());
                    Some((sel, name))
                } else {
                    list.iter()
                        .find(|c| !is_service_or_system(c))
                        .or_else(|| list.first())
                        .map(|c| (c.wxid.clone(), c.display_name().to_string()))
                };
                self.contacts = list;
                self.merge_imported_into_contacts();
                if let Some((wxid, name)) = reload_target {
                    self.load_messages_for(wxid, name);
                }
                }
                BgResult::SelfProfileLoaded(me) => {
                    if let Some(ref c) = me {
                        if !c.nickname.is_empty() {
                            self.config.my_nickname = c.nickname.clone();
                        }
                    }
                    self.my_profile = me;
                }
                BgResult::EnvDetected(env) => {
                    self.detected_env = env;
                }
                BgResult::ContactsLoaded(Err(e)) => {
                    self.last_error = true;
                    self.status_text = format!("读取失败: {e}");
                }
                BgResult::MessagesLoaded {
                    seq,
                    wxid,
                    scroll_to_bottom,
                    result,
                } => match result {
                    Ok((list, total)) => {
                        if seq == self.msg_load_seq
                            && self.selected_wxid.as_deref() == Some(wxid.as_str())
                        {
                            self.last_error = false;
                            self.loaded_wxid = Some(wxid.clone());
                            self.messages_total = total;
                            self.viewing_historical_slice = false;
                            if let Some(last) = list.last()
                                && let Some(formatted) =
                                    format_message_preview(&wxid, last, &self.contacts)
                            {
                                self.session_summaries.insert(wxid.clone(), formatted);
                            }
                            self.status_text = format!("共 {total} 条");
                            self.messages = list;
                            if scroll_to_bottom {
                                self.arm_scroll_goal(ScrollGoal::Bottom);
                            }
                        }
                    }
                    Err(e) => {
                        if seq == self.msg_load_seq {
                            self.last_error = true;
                            self.status_text = format!("加载失败: {e}");
                        }
                    }
                },
                BgResult::MessagesAroundLoaded {
                    seq,
                    wxid,
                    target,
                    result,
                } => match result {
                    Ok((list, total)) => {
                        if seq == self.msg_load_seq
                            && self.selected_wxid.as_deref() == Some(wxid.as_str())
                        {
                            self.last_error = false;
                            self.loaded_wxid = Some(wxid.clone());
                            self.messages_total = total;
                            self.jump_target_msg = Some(target);
                            self.arm_scroll_goal(ScrollGoal::Target(target));
                            self.viewing_historical_slice = true;
                            self.status_text = "已定位到目标消息".to_string();
                            self.messages = list;
                        }
                    }
                    Err(e) => {
                        if seq == self.msg_load_seq {
                            self.last_error = true;
                            self.status_text = format!("定位失败: {e}");
                        }
                    }
                },
                BgResult::ChatroomMembersLoaded { wxid, members } => {
                    if self.selected_wxid.as_deref() == Some(wxid.as_str()) {
                        self.current_chatroom_members = members;
                    }
                }
                BgResult::GlobalSearchLoaded { keyword, result } => {
                    self.global_search_loading = false;
                    if self.global_search_query.trim() == keyword {
                        match result {
                            Ok(list) => {
                                self.last_error = false;
                                self.global_search_hits = list;
                            }
                            Err(e) => {
                                self.last_error = true;
                                self.status_text = format!("全局搜索失败: {e}");
                            }
                        }
                    }
                }
                BgResult::ChatSearchLoaded {
                    wxid,
                    keyword,
                    result,
                } => {
                    self.chat_search_loading = false;
                    if self.selected_wxid.as_deref() == Some(wxid.as_str())
                        && self.chat_search_query.trim() == keyword
                    {
                        match result {
                            Ok(list) => {
                                self.last_error = false;
                                self.chat_search_hits = list;
                            }
                            Err(e) => {
                                self.last_error = true;
                                self.status_text = format!("会话搜索失败: {e}");
                            }
                        }
                    }
                }
                BgResult::StatsLoaded { seq, result } => {
                    if seq == self.stats_seq {
                        self.stats_loading = false;
                        match result {
                            Ok(r) => {
                                self.last_error = false;
                                self.status_text = format!("统计完成 · {} 条消息", r.total_messages);
                                self.stats_report = Some(r);
                            }
                            Err(e) => {
                                self.last_error = true;
                                self.status_text = format!("统计失败: {e}");
                            }
                        }
                    }
                }
                BgResult::ChatStatsModalLoaded { seq, result } => {
                    if seq == self.chat_stats_modal_seq {
                        self.chat_stats_modal_loading = false;
                        match result {
                            Ok(r) => {
                                self.last_error = false;
                                self.chat_stats_modal_report = Some(r);
                            }
                            Err(e) => {
                                self.last_error = true;
                                self.status_text = format!("会话统计失败: {e}");
                            }
                        }
                    }
                }
                BgResult::StatsPreviewLoaded { seq, result } => {
                    if seq == self.stats_preview_seq {
                        self.stats_preview_loading = false;
                        match result {
                            Ok(r) => {
                                self.last_error = false;
                                self.stats_preview_result = r;
                            }
                            Err(e) => {
                                self.last_error = true;
                                self.status_text = format!("预览加载失败: {e}");
                            }
                        }
                    }
                }
                BgResult::PersonDetailLoaded { seq, result } => {
                    if seq == self.person_detail_seq {
                        self.person_detail_loading = false;
                        match result {
                            Ok(r) => {
                                self.last_error = false;
                                self.person_detail_report = Some(r);
                            }
                            Err(e) => {
                                self.last_error = true;
                                self.status_text = format!("个人详情加载失败: {e}");
                            }
                        }
                    }
                }
                BgResult::StatsMembersLoaded { wxid, members } => {
                    if matches!(&self.stats_scope, StatsScope::Conversation { wxid: cur, .. } if cur == &wxid)
                    {
                        self.stats_members_cache = members;
                    }
                }
                BgResult::ChatActiveDatesLoaded { wxid, dates } => {
                    self.chat_active_dates_loading = false;
                    if self.selected_wxid.as_deref() == Some(wxid.as_str()) {
                        if let Some(&latest_d) = dates.keys().next_back() {
                            self.chat_date_jump_str = latest_d.format("%Y-%m-%d").to_string();
                        }
                        self.chat_active_dates_wxid = Some(wxid);
                        self.chat_active_dates = dates;
                    }
                }
                BgResult::ExportProgress(prog) => {
                    self.busy = true;
                    self.status_text = prog.stage.clone();
                    self.export_progress = Some(prog);
                }
                BgResult::ExportFinished(Ok(msg)) => {
                    self.last_error = false;
                    self.export_progress = None;
                    self.export_cancel = None;
                    self.export_log = msg;
                    self.status_text = "导出完成".to_string();
                }
                BgResult::ExportFinished(Err(e)) => {
                    self.last_error = true;
                    self.export_progress = None;
                    self.export_cancel = None;
                    self.export_log = format!("导出失败: {e}");
                    self.status_text = "导出失败".to_string();
                }
                BgResult::ImportFinished(Ok((items, msg))) => {
                    self.busy = false;
                    self.last_error = false;
                    self.import_custom_name.clear();
                    for item in items {
                        self.imported_archives.retain(|a| a.wxid != item.wxid);
                        self.imported_archives.insert(0, item);
                    }
                    self.merge_imported_into_contacts();
                    self.import_log = msg.clone();
                    self.status_text = msg;
                }
                BgResult::ImportFinished(Err(e)) => {
                    self.busy = false;
                    self.last_error = true;
                    self.import_log = format!("导入失败: {e}");
                    self.status_text = "导入失败".to_string();
                }
                BgResult::OneClickProgress(step) => {
                    self.busy = true;
                    self.one_click_status = step.clone();
                    self.status_text = step;
                }
                BgResult::OneClickFinished(Ok(res)) => {
                    self.last_error = false;
                    self.config.db_dir = res.decrypted_db_dir.display().to_string();
                    if let Some(ref wdir) = res.info.wx_dir {
                        self.config.wx_dir = wdir.clone();
                    }
                    if let Some(ref wxid) = res.info.wxid {
                        self.config.my_wxid = wxid.clone();
                    }
                    if let Some(ref nick) = res.info.nickname {
                        self.config.my_nickname = nick.clone();
                    }
                    self.config.xor_key = res.xor_key;
                    let _ = self.config.save(&self.config_path);

                    let summary = format!(
                        "一键解析完成：已识别 {} ({:?})，成功解密 {}/{} 个数据库，已自动载入归档",
                        res.info.wxid.as_deref().unwrap_or(&res.info.process_name),
                        res.info.version_family,
                        res.decrypted_dbs,
                        res.total_dbs
                    );
                    self.one_click_status = summary.clone();
                    self.tool_log = summary;
                    self.tab = NavTab::Chat;
                    self.reload_database();
                }
                BgResult::OneClickFinished(Err(e)) => {
                    self.last_error = true;
                    self.one_click_status = e.clone();
                    self.tool_log = e;
                    self.status_text = "一键解析未完成".to_string();
                }
                BgResult::ToolLog(text) => {
                    self.tool_log = text;
                    self.status_text = "任务完成".to_string();
                }
            }
        }
    }
}

fn parse_local_date_bound(raw: &str, end_of_day: bool) -> Option<i64> {
    let s = raw.trim().replace(['/', '.'], "-");
    if s.is_empty() {
        return None;
    }
    let date = if let Ok(d) = NaiveDate::parse_from_str(&s, "%Y-%m-%d") {
        d
    } else if s.len() == 7 {
        // Accept `YYYY-MM`
        let parts: Vec<&str> = s.split('-').collect();
        if parts.len() == 2
            && let (Ok(y), Ok(m)) = (parts[0].parse::<i32>(), parts[1].parse::<u32>())
        {
            if end_of_day {
                let next = if m == 12 {
                    NaiveDate::from_ymd_opt(y + 1, 1, 1)
                } else {
                    NaiveDate::from_ymd_opt(y, m + 1, 1)
                };
                next?.pred_opt()?
            } else {
                NaiveDate::from_ymd_opt(y, m, 1)?
            }
        } else {
            return None;
        }
    } else {
        return None;
    };
    let dt = if end_of_day {
        date.and_hms_opt(23, 59, 59)?
    } else {
        date.and_hms_opt(0, 0, 0)?
    };
    Local
        .from_local_datetime(&dt)
        .earliest()
        .map(|d| d.timestamp())
}

fn load_imported_archives_from_disk() -> Vec<ImportedArchive> {
    let dir = FolioApp::imported_archives_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("json"))
            && let Ok(text) = std::fs::read_to_string(&path)
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(&text)
            && let Some(wxid) = val.get("wxid").and_then(|v| v.as_str())
            && let Some(name) = val.get("name").and_then(|v| v.as_str())
            && let Some(msgs_val) = val.get("messages")
            && let Ok(messages) = serde_json::from_value::<Vec<Message>>(msgs_val.clone())
        {
            out.push(ImportedArchive {
                wxid: wxid.to_string(),
                name: name.to_string(),
                source_format: val
                    .get("source_format")
                    .and_then(|v| v.as_str())
                    .unwrap_or("JSON")
                    .to_string(),
                source_path: val
                    .get("source_path")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                imported_at: val
                    .get("imported_at")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                file_path: path,
                messages,
            });
        }
    }
    out.sort_by(|a, b| b.imported_at.cmp(&a.imported_at));
    out
}

fn import_format_priority(path: &Path) -> Option<u8> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "json" => Some(5),
        "csv" => Some(4),
        "xlsx" => Some(3),
        "md" => Some(2),
        "txt" => Some(1),
        _ => None,
    }
}

fn collect_importable_files_recursive(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            let name = p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("");
            if name.starts_with('.') || name.ends_with("_media") {
                continue;
            }
            collect_importable_files_recursive(&p, out);
        } else if p.is_file() && import_format_priority(&p).is_some() {
            out.push(p);
        }
    }
}

/// Deduplicate same-session multi-format files in one import batch by lossless fidelity:
/// `JSON > CSV > XLSX > MD > TXT`.
fn dedup_import_batch(paths: Vec<PathBuf>) -> (Vec<PathBuf>, usize) {
    let mut best: HashMap<String, (u8, usize, PathBuf)> = HashMap::new();
    let mut deduped = 0usize;
    for (idx, p) in paths.into_iter().enumerate() {
        let prio = import_format_priority(&p).unwrap_or(0);
        let raw_stem = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .trim();
        let norm_stem = raw_stem
            .strip_suffix("_ai")
            .unwrap_or(raw_stem)
            .to_lowercase();
        let key = if norm_stem.is_empty() {
            p.display().to_string().to_lowercase()
        } else {
            norm_stem
        };
        match best.get(&key) {
            Some((existing_prio, _, _)) => {
                deduped += 1;
                if prio > *existing_prio {
                    best.insert(key, (prio, idx, p));
                }
            }
            None => {
                best.insert(key, (prio, idx, p));
            }
        }
    }
    let mut kept: Vec<(usize, PathBuf)> = best.into_values().map(|(_, i, p)| (i, p)).collect();
    kept.sort_by_key(|(i, _)| *i);
    (kept.into_iter().map(|(_, p)| p).collect(), deduped)
}

fn import_single_archive_file(
    src_path: &Path,
    imports_dir: &Path,
    custom_name: Option<&str>,
    seq_idx: usize,
) -> Result<ImportedArchive, String> {
    let ext = src_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let raw_stem = src_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("导入会话")
        .trim();
    let default_name = raw_stem
        .strip_suffix("_ai")
        .filter(|s| !s.is_empty())
        .unwrap_or(raw_stem)
        .to_string();

    let (source_format, mut name, mut messages) = if ext == "xlsx" {
        let msgs = parse_xlsx_messages(src_path)?;
        ("XLSX".to_string(), default_name, msgs)
    } else {
        let raw = std::fs::read_to_string(src_path).map_err(|e| format!("读取失败: {e}"))?;
        let text = raw.strip_prefix('\u{FEFF}').unwrap_or(&raw);
        if ext == "json" {
            if let Ok(msgs) = serde_json::from_str::<Vec<Message>>(text) {
                ("JSON".to_string(), default_name, msgs)
            } else if let Ok(val) = serde_json::from_str::<serde_json::Value>(text)
                && let Some(msgs_val) = val.get("messages")
                && let Ok(msgs) = serde_json::from_value::<Vec<Message>>(msgs_val.clone())
            {
                let embedded_name = val
                    .get("name")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| s.to_string())
                    .unwrap_or(default_name);
                ("JSON".to_string(), embedded_name, msgs)
            } else {
                return Err(
                    "JSON 格式不支持（仅支持 Folio/MemoTrace 导出的原始消息 JSON）".to_string(),
                );
            }
        } else if ext == "csv" {
            let msgs = parse_csv_messages(text)?;
            ("CSV".to_string(), default_name, msgs)
        } else if ext == "md" {
            let (md_name, msgs) = parse_markdown_messages(text)?;
            ("MD".to_string(), md_name.unwrap_or(default_name), msgs)
        } else if ext == "txt" {
            let msgs = parse_txt_messages(text)?;
            ("TXT".to_string(), default_name, msgs)
        } else {
            return Err("仅支持 .json / .csv / .xlsx / .md / .txt 会话归档".to_string());
        }
    };

    if let Some(ov) = custom_name
        && !ov.trim().is_empty()
    {
        name = ov.trim().to_string();
    }
    if messages.is_empty() {
        return Err("文件中没有可导入的消息记录".to_string());
    }
    messages.sort_by_key(|m| (m.timestamp, m.local_id));

    let now = Local::now();
    let imported_at = now.format("%Y-%m-%d %H:%M").to_string();
    let ts_ms = now.timestamp_millis();
    let wxid = format!("imported::{ts_ms}_{seq_idx}");
    let src_parent = src_path.parent();
    let resolve_rel = |p: &mut String| {
        if !p.is_empty()
            && !p.starts_with("http://")
            && !p.starts_with("https://")
            && !Path::new(p.as_str()).is_absolute()
            && let Some(dir) = src_parent
        {
            let cand = dir.join(p.as_str());
            if cand.exists() {
                *p = cand.display().to_string();
            }
        }
    };
    for m in &mut messages {
        m.talker_id = wxid.clone();
        match &mut m.payload {
            wx_core::MessagePayload::Image {
                path, thumb_path, ..
            } => {
                resolve_rel(path);
                resolve_rel(thumb_path);
            }
            wx_core::MessagePayload::Video {
                path, thumb_path, ..
            } => {
                resolve_rel(path);
                resolve_rel(thumb_path);
            }
            wx_core::MessagePayload::Audio { path, .. }
            | wx_core::MessagePayload::File { path, .. } => {
                resolve_rel(path);
            }
            wx_core::MessagePayload::Emoji { url, thumb_url, .. } => {
                resolve_rel(url);
                resolve_rel(thumb_url);
            }
            _ => {}
        }
    }

    let safe_stem: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '_' || c == '-' || !c.is_ascii() {
                c
            } else {
                '_'
            }
        })
        .take(32)
        .collect();
    let file_path = imports_dir.join(format!("{ts_ms}_{seq_idx}_{safe_stem}.json"));
    let envelope = serde_json::json!({
        "wxid": wxid,
        "name": name,
        "source_format": source_format,
        "source_path": src_path.display().to_string(),
        "imported_at": imported_at,
        "messages": messages,
    });
    let payload_str =
        serde_json::to_string_pretty(&envelope).map_err(|e| format!("序列化失败: {e}"))?;
    std::fs::write(&file_path, payload_str).map_err(|e| format!("写入本地归档失败: {e}"))?;

    Ok(ImportedArchive {
        wxid,
        name,
        source_format,
        source_path: src_path.display().to_string(),
        imported_at,
        file_path,
        messages,
    })
}

fn parse_csv_rows(input: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(c);
            }
        } else {
            match c {
                '"' if field.is_empty() => in_quotes = true,
                ',' => {
                    row.push(std::mem::take(&mut field));
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    row.push(std::mem::take(&mut field));
                    if !row.iter().all(|s| s.is_empty()) {
                        rows.push(std::mem::take(&mut row));
                    } else {
                        row.clear();
                    }
                }
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    if !row.iter().all(|s| s.is_empty()) {
                        rows.push(std::mem::take(&mut row));
                    } else {
                        row.clear();
                    }
                }
                _ => field.push(c),
            }
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        if !row.iter().all(|s| s.is_empty()) {
            rows.push(row);
        }
    }
    rows
}

fn parse_csv_messages(text: &str) -> Result<Vec<Message>, String> {
    let rows = parse_csv_rows(text);
    parse_tabular_rows(&rows, "CSV")
}

fn parse_tabular_rows(rows: &[Vec<String>], fmt_label: &str) -> Result<Vec<Message>, String> {
    if rows.len() < 2 {
        return Err(format!("{fmt_label} 缺少数据行"));
    }
    let header = &rows[0];
    let col_idx = |names: &[&str]| -> Option<usize> {
        header.iter().position(|h| {
            let hl = h.trim().to_ascii_lowercase();
            names.iter().any(|n| hl == *n)
        })
    };
    let idx_id = col_idx(&["local_id", "localid", "id"]);
    let idx_type = col_idx(&["msg_type", "type", "类型"]);
    let idx_sender_flag = col_idx(&["is_sender", "issender", "是否发送"]);
    let idx_ts = col_idx(&["timestamp", "createtime", "时间戳"]);
    let idx_str_time = col_idx(&["str_time", "strtime", "time", "时间"]);
    let idx_sender = col_idx(&["sender_id", "sender", "发送者id"]);
    let idx_name = col_idx(&["display_name", "displayname", "nickname", "发送者昵称", "昵称"]);
    let idx_payload = col_idx(&["payload_json", "payload", "结构化数据"]);
    let idx_content = col_idx(&["content", "内容"]).ok_or_else(|| {
        format!("{fmt_label} 缺少 content / 内容列（请使用 Folio/MemoTrace 导出的 {fmt_label}）")
    })?;

    let mut msgs = Vec::with_capacity(rows.len() - 1);
    for (i, r) in rows.iter().skip(1).enumerate() {
        let get = |o: Option<usize>| -> &str {
            o.and_then(|idx| r.get(idx))
                .map(|s| s.as_str())
                .unwrap_or("")
        };
        let parse_int = |s: &str| -> Option<i64> {
            let t = s.trim();
            t.parse::<i64>()
                .ok()
                .or_else(|| t.parse::<f64>().ok().map(|f| f.round() as i64))
        };
        let local_id = parse_int(get(idx_id)).unwrap_or((i + 1) as i64);
        let is_sender_str = get(idx_sender_flag).trim().to_ascii_lowercase();
        let is_sender = matches!(is_sender_str.as_str(), "1" | "true" | "发送" | "是");
        let str_time = get(idx_str_time).trim().to_string();
        let timestamp = parse_int(get(idx_ts))
            .or_else(|| parse_datetime_ts(&str_time))
            .unwrap_or(0);
        let formatted_time = if !str_time.is_empty() {
            str_time
        } else {
            Message::format_timestamp(timestamp)
        };
        let msg_type = MessageType::from_label(get(idx_type));
        let content = r.get(idx_content).cloned().unwrap_or_default();
        let payload_raw = get(idx_payload).trim();
        let payload = if !payload_raw.is_empty()
            && let Ok(parsed) = serde_json::from_str::<wx_core::MessagePayload>(payload_raw)
        {
            parsed
        } else if matches!(msg_type, MessageType::System | MessageType::Pat) {
            wx_core::MessagePayload::System { content }
        } else {
            wx_core::MessagePayload::Text { content }
        };
        let sender_id = get(idx_sender).trim().to_string();
        let display_name = get(idx_name).trim().to_string();

        msgs.push(Message {
            local_id,
            server_id: local_id,
            sort_seq: timestamp * 1000 + (i as i64 % 1000),
            timestamp,
            str_time: formatted_time,
            msg_type,
            talker_id: String::new(),
            is_sender,
            sender_id,
            display_name,
            avatar_src: String::new(),
            status: 0,
            payload,
            xml_content: String::new(),
        });
    }
    Ok(msgs)
}

fn parse_datetime_ts(s: &str) -> Option<i64> {
    let t = s.trim();
    for fmt in ["%Y-%m-%d %H:%M:%S", "%Y/%m/%d %H:%M:%S", "%Y-%m-%d %H:%M"] {
        if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(t, fmt)
            && let Some(loc) = Local.from_local_datetime(&dt).earliest()
        {
            return Some(loc.timestamp());
        }
    }
    None
}

fn xlsx_col_index(cell_ref: &str) -> Option<usize> {
    let mut col = 0usize;
    let mut has_letter = false;
    for b in cell_ref.bytes() {
        if b.is_ascii_alphabetic() {
            has_letter = true;
            col = col * 26 + ((b.to_ascii_uppercase() - b'A') as usize + 1);
        } else {
            break;
        }
    }
    has_letter.then(|| col - 1)
}

fn push_xml_general_ref(dst: &mut String, raw: &str) {
    match raw {
        "lt" => dst.push('<'),
        "gt" => dst.push('>'),
        "amp" => dst.push('&'),
        "quot" => dst.push('"'),
        "apos" => dst.push('\''),
        other => {
            if let Some(hex_s) = other.strip_prefix("#x")
                && let Ok(code) = u32::from_str_radix(hex_s, 16)
                && let Some(ch) = char::from_u32(code)
            {
                dst.push(ch);
            } else if let Some(dec_s) = other.strip_prefix('#')
                && let Ok(code) = dec_s.parse::<u32>()
                && let Some(ch) = char::from_u32(code)
            {
                dst.push(ch);
            }
        }
    }
}

fn parse_xlsx_shared_strings(xml: &str) -> Vec<String> {
    use quick_xml::Reader;
    use quick_xml::events::Event;

    let mut reader = Reader::from_str(xml);
    let mut out = Vec::new();
    let mut in_si = false;
    let mut in_t = false;
    let mut current = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                "si" => {
                    in_si = true;
                    current.clear();
                }
                "t" if in_si => in_t = true,
                _ => {}
            },
            Ok(Event::Text(e)) if in_si && in_t => {
                current.push_str(&e.into_inner());
            }
            Ok(Event::GeneralRef(e)) if in_si && in_t => {
                push_xml_general_ref(&mut current, &e.into_inner());
            }
            Ok(Event::CData(e)) if in_si && in_t => {
                current.push_str(&e.into_inner());
            }
            Ok(Event::End(ref e)) => match e.name().as_ref() {
                "t" => in_t = false,
                "si" => {
                    in_si = false;
                    in_t = false;
                    out.push(std::mem::take(&mut current));
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

fn parse_xlsx_sheet_rows(xml: &str, shared_strings: &[String]) -> Vec<Vec<String>> {
    use quick_xml::Reader;
    use quick_xml::events::Event;

    let mut reader = Reader::from_str(xml);
    let mut rows = Vec::new();
    let mut cur_row: Vec<String> = Vec::new();
    let mut in_row = false;
    let mut in_cell = false;
    let mut in_val = false;
    let mut in_inline_t = false;
    let mut cell_type = String::new();
    let mut cell_col: Option<usize> = None;
    let mut cell_buf = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                "row" => {
                    in_row = true;
                    cur_row.clear();
                }
                "c" if in_row => {
                    in_cell = true;
                    cell_type.clear();
                    cell_col = None;
                    cell_buf.clear();
                    for attr in e.attributes().flatten() {
                        match attr.key.as_ref() {
                            "t" => {
                                cell_type = attr.value.into_owned();
                            }
                            "r" => {
                                cell_col = xlsx_col_index(&attr.value);
                            }
                            _ => {}
                        }
                    }
                }
                "v" if in_cell => in_val = true,
                "t" if in_cell => in_inline_t = true,
                _ => {}
            },
            Ok(Event::Text(e)) if in_cell && (in_val || in_inline_t) => {
                cell_buf.push_str(&e.into_inner());
            }
            Ok(Event::GeneralRef(e)) if in_cell && (in_val || in_inline_t) => {
                push_xml_general_ref(&mut cell_buf, &e.into_inner());
            }
            Ok(Event::CData(e)) if in_cell && (in_val || in_inline_t) => {
                cell_buf.push_str(&e.into_inner());
            }
            Ok(Event::End(ref e)) => match e.name().as_ref() {
                "v" => in_val = false,
                "t" => in_inline_t = false,
                "c" if in_cell => {
                    in_cell = false;
                    in_val = false;
                    in_inline_t = false;
                    let resolved = if cell_type == "s" {
                        cell_buf
                            .trim()
                            .parse::<usize>()
                            .ok()
                            .and_then(|i| shared_strings.get(i))
                            .cloned()
                            .unwrap_or_default()
                    } else {
                        std::mem::take(&mut cell_buf)
                    };
                    if let Some(col) = cell_col {
                        if cur_row.len() <= col {
                            cur_row.resize(col + 1, String::new());
                        }
                        cur_row[col] = resolved;
                    } else {
                        cur_row.push(resolved);
                    }
                }
                "row" if in_row => {
                    in_row = false;
                    if !cur_row.iter().all(|s| s.is_empty()) {
                        rows.push(std::mem::take(&mut cur_row));
                    } else {
                        cur_row.clear();
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    rows
}

fn parse_xlsx_messages(src_path: &Path) -> Result<Vec<Message>, String> {
    use std::io::Read as _;

    let file = std::fs::File::open(src_path).map_err(|e| format!("打开 XLSX 失败: {e}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("XLSX 压缩包格式无效: {e}"))?;

    let shared_strings = if let Ok(mut ss) = archive.by_name("xl/sharedStrings.xml") {
        let mut xml = String::new();
        let _ = ss.read_to_string(&mut xml);
        parse_xlsx_shared_strings(&xml)
    } else {
        Vec::new()
    };

    let sheet_xml = {
        let mut sheet_file = archive
            .by_name("xl/worksheets/sheet1.xml")
            .map_err(|_| "XLSX 中未找到工作表 sheet1.xml".to_string())?;
        let mut xml = String::new();
        sheet_file
            .read_to_string(&mut xml)
            .map_err(|e| format!("读取 XLSX 工作表失败: {e}"))?;
        xml
    };

    let rows = parse_xlsx_sheet_rows(&sheet_xml, &shared_strings);
    parse_tabular_rows(&rows, "XLSX")
}

fn build_plain_message(
    idx: usize,
    str_time: String,
    display_name: String,
    body: String,
) -> Message {
    let timestamp = parse_datetime_ts(&str_time).unwrap_or(0);
    let is_sender = display_name == "我";
    let trimmed = body.trim();
    let (msg_type, payload) = parse_markdown_or_text_payload(trimmed, &body);
    let local_id = (idx + 1) as i64;
    Message {
        local_id,
        server_id: local_id,
        sort_seq: timestamp * 1000 + (idx as i64 % 1000),
        timestamp,
        str_time,
        msg_type,
        talker_id: String::new(),
        is_sender,
        sender_id: String::new(),
        display_name,
        avatar_src: String::new(),
        status: 0,
        payload,
        xml_content: String::new(),
    }
}

fn parse_markdown_or_text_payload(
    trimmed: &str,
    full_body: &str,
) -> (MessageType, wx_core::MessagePayload) {
    // Markdown image / emoji link: `![alt](target)`
    if let Some(rest) = trimmed.strip_prefix("![")
        && let Some((alt, after_alt)) = rest.split_once("](")
        && let Some(target) = after_alt.strip_suffix(')')
        && !target.is_empty()
    {
        let decoded = target.replace("%20", " ");
        if alt == "图片" {
            return (
                MessageType::Image,
                wx_core::MessagePayload::Image {
                    path: decoded,
                    thumb_path: String::new(),
                    md5: String::new(),
                },
            );
        }
        return (
            MessageType::Emoji,
            wx_core::MessagePayload::Emoji {
                url: decoded,
                thumb_url: String::new(),
                md5: String::new(),
                description: if alt == "表情" {
                    String::new()
                } else {
                    alt.to_string()
                },
            },
        );
    }
    // Markdown video link: `[视频](target)`
    if let Some(rest) = trimmed.strip_prefix("[视频](")
        && let Some(target) = rest.strip_suffix(')')
        && !target.is_empty()
    {
        return (
            MessageType::Video,
            wx_core::MessagePayload::Video {
                path: target.replace("%20", " "),
                thumb_path: String::new(),
                duration: 0,
                raw_md5: String::new(),
            },
        );
    }
    // Markdown audio link: `[语音](target)` or `[语音](target) transcript`
    if let Some(rest) = trimmed.strip_prefix("[语音](")
        && let Some((target, tail)) = rest.split_once(')')
        && !target.is_empty()
    {
        return (
            MessageType::Audio,
            wx_core::MessagePayload::Audio {
                path: target.replace("%20", " "),
                duration: 0,
                audio_text: tail.trim().to_string(),
            },
        );
    }
    // Markdown file link: `[文件: name](target)`
    if let Some(rest) = trimmed.strip_prefix("[文件:")
        && let Some((fname, after_name)) = rest.split_once("](")
        && let Some(target) = after_name.strip_suffix(')')
        && !target.is_empty()
    {
        return (
            MessageType::File,
            wx_core::MessagePayload::File {
                path: target.replace("%20", " "),
                file_name: fname.trim().to_string(),
                file_size: 0,
                file_type: String::new(),
                md5: String::new(),
            },
        );
    }
    (
        MessageType::Text,
        wx_core::MessagePayload::Text {
            content: full_body.trim_end().to_string(),
        },
    )
}

fn parse_markdown_messages(text: &str) -> Result<(Option<String>, Vec<Message>), String> {
    let mut title: Option<String> = None;
    let mut msgs = Vec::new();
    let mut cur_header: Option<(String, String)> = None; // (display_name, str_time)
    let mut cur_body: Vec<String> = Vec::new();

    let flush = |cur_header: &mut Option<(String, String)>,
                 cur_body: &mut Vec<String>,
                 msgs: &mut Vec<Message>| {
        if let Some((name, ts)) = cur_header.take() {
            let body = cur_body.join("\n").trim().to_string();
            cur_body.clear();
            if !body.is_empty() {
                msgs.push(build_plain_message(msgs.len(), ts, name, body));
            }
        }
    };

    for line in text.lines() {
        let trimmed = line.trim_end_matches('\r');
        if title.is_none()
            && let Some(h1) = trimmed.strip_prefix("# ")
        {
            let cleaned = h1.trim().strip_suffix("聊天记录").unwrap_or(h1.trim()).trim();
            if !cleaned.is_empty() {
                title = Some(cleaned.to_string());
            }
            continue;
        }
        // Folio Markdown message header: `- **昵称** \`YYYY-MM-DD HH:MM:SS\``
        let maybe_item = trimmed
            .strip_prefix("- **")
            .or_else(|| trimmed.strip_prefix("* **"));
        if let Some(rest) = maybe_item
            && let Some((name, after_name)) = rest.split_once("**")
        {
            let ts_part = after_name.trim();
            if let Some(ts_inner) = ts_part.strip_prefix('`').and_then(|s| s.strip_suffix('`'))
                && parse_datetime_ts(ts_inner).is_some()
            {
                flush(&mut cur_header, &mut cur_body, &mut msgs);
                cur_header = Some((name.trim().to_string(), ts_inner.trim().to_string()));
                continue;
            }
        }
        if trimmed.starts_with("## ") || trimmed.starts_with("### ") || trimmed.starts_with("#### ")
        {
            flush(&mut cur_header, &mut cur_body, &mut msgs);
            continue;
        }
        if cur_header.is_some() {
            if let Some(indented) = trimmed.strip_prefix("  ") {
                cur_body.push(indented.to_string());
            } else if !trimmed.trim().is_empty() {
                cur_body.push(trimmed.to_string());
            } else if !cur_body.is_empty() {
                cur_body.push(String::new());
            }
        }
    }
    flush(&mut cur_header, &mut cur_body, &mut msgs);

    if msgs.is_empty() {
        return Err("Markdown 中未识别到 Folio 导出的消息条目".to_string());
    }
    Ok((title, msgs))
}

fn parse_txt_header_line(line: &str) -> Option<(String, String, Option<String>)> {
    let s = line.trim();
    // Format A (AI TXT): `[YYYY-MM-DD HH:MM:SS] 昵称: 内容`
    if let Some(rest) = s.strip_prefix('[')
        && let Some((ts_str, after)) = rest.split_once(']')
        && parse_datetime_ts(ts_str).is_some()
    {
        let after = after.trim();
        if let Some((name, content)) = after
            .split_once(": ")
            .or_else(|| after.split_once("："))
            .or_else(|| after.split_once(':'))
        {
            return Some((
                ts_str.trim().to_string(),
                name.trim().to_string(),
                Some(content.trim().to_string()),
            ));
        }
        return Some((ts_str.trim().to_string(), after.to_string(), None));
    }

    // Format B (Standard TXT): `YYYY-MM-DD HH:MM:SS 昵称` or `YYYY-MM-DD HH:MM:SS 昵称: 内容`
    if s.len() >= 19 && s.is_char_boundary(19) {
        let head = &s[..19];
        if parse_datetime_ts(head).is_some() {
            let tail = s[19..].trim();
            if tail.is_empty() {
                return Some((head.to_string(), String::new(), None));
            }
            if let Some((name, content)) = tail.split_once(": ") {
                return Some((
                    head.to_string(),
                    name.trim().to_string(),
                    Some(content.trim().to_string()),
                ));
            }
            return Some((head.to_string(), tail.to_string(), None));
        }
    }
    None
}

fn parse_txt_messages(text: &str) -> Result<Vec<Message>, String> {
    let mut msgs = Vec::new();
    let mut cur_header: Option<(String, String)> = None; // (str_time, display_name)
    let mut cur_body: Vec<String> = Vec::new();

    let flush = |cur_header: &mut Option<(String, String)>,
                 cur_body: &mut Vec<String>,
                 msgs: &mut Vec<Message>| {
        if let Some((ts, name)) = cur_header.take() {
            let body = cur_body.join("\n").trim().to_string();
            cur_body.clear();
            if !body.is_empty() {
                msgs.push(build_plain_message(msgs.len(), ts, name, body));
            }
        }
    };

    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        if let Some((ts, name, inline_body)) = parse_txt_header_line(line) {
            flush(&mut cur_header, &mut cur_body, &mut msgs);
            cur_header = Some((ts, name));
            if let Some(content) = inline_body
                && !content.is_empty()
            {
                cur_body.push(content);
            }
        } else if cur_header.is_some() {
            if !line.trim().is_empty() {
                cur_body.push(line.to_string());
            } else if !cur_body.is_empty() {
                // Blank line ends standard TXT block
                flush(&mut cur_header, &mut cur_body, &mut msgs);
            }
        }
    }
    flush(&mut cur_header, &mut cur_body, &mut msgs);

    if msgs.is_empty() {
        return Err("TXT 中未识别到带时间戳的聊天记录".to_string());
    }
    Ok(msgs)
}

#[cfg(test)]
mod import_tests {
    use super::*;

    #[test]
    fn dedup_prefers_higher_fidelity_format() {
        let paths = vec![
            PathBuf::from("dir/Alice.txt"),
            PathBuf::from("dir/Alice.csv"),
            PathBuf::from("dir/Alice.json"),
            PathBuf::from("dir/Bob.md"),
            PathBuf::from("dir/Bob.xlsx"),
        ];
        let (kept, deduped) = dedup_import_batch(paths);
        assert_eq!(deduped, 3);
        assert_eq!(kept.len(), 2);
        assert!(kept.iter().any(|p| p.ends_with("Alice.json")));
        assert!(kept.iter().any(|p| p.ends_with("Bob.xlsx")));
    }

    #[test]
    fn parses_markdown_and_txt_exports() {
        let md = "# Alice 聊天记录\n\n## 2026年\n\n### 12月\n\n#### 2026-12-16\n\n- **Alice** `2026-12-16 10:00:00`\n\n  你好世界\n\n- **我** `2026-12-16 10:01:00`\n\n  ![图片](Alice_media/img_1.png)\n";
        let (title, md_msgs) = parse_markdown_messages(md).unwrap();
        assert_eq!(title.as_deref(), Some("Alice"));
        assert_eq!(md_msgs.len(), 2);
        assert_eq!(md_msgs[0].to_text(), "你好世界");
        assert!(md_msgs[1].is_sender);
        assert_eq!(md_msgs[1].msg_type, MessageType::Image);

        let txt = "2026-12-16 10:00:00 Alice\n第一行\n第二行\n\n[2026-12-16 10:05:00] 我: 收到！\n";
        let txt_msgs = parse_txt_messages(txt).unwrap();
        assert_eq!(txt_msgs.len(), 2);
        assert_eq!(txt_msgs[0].to_text(), "第一行\n第二行");
        assert!(txt_msgs[1].is_sender);
        assert_eq!(txt_msgs[1].to_text(), "收到！");
    }
}
