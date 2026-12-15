//! Comprehensive global & per-conversation message analytics engine for Folio (拾笺).
//!
//! Computes:
//! - Message counts, sent/received breakdown, active days, total characters
//! - Daily calendar heatmap (`BTreeMap<NaiveDate, usize>`)
//! - 7×24 Weekday × Hour activity heatmap (`[[usize; 24]; 7]`)
//! - Monthly trends & message type breakdown
//! - Detailed per-speaker statistics (total, chars, images, voice, video, files, active days)
//! - Global top conversations ranking (click-through to per-conversation stats)

use crate::state::is_service_or_system;
use chrono::{Datelike, Duration, Local, NaiveDate, TimeZone, Timelike};
use std::collections::{BTreeMap, HashMap, HashSet};
use wx_core::{Contact, DataBaseBackend, Message, MessagePayload, MessageType, TimeRange};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatsScope {
    Global,
    Conversation { wxid: String, name: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatsDatePreset {
    All,
    Last7Days,
    Last30Days,
    Last90Days,
    ThisYear,
    LastYear,
    Custom,
}

impl StatsDatePreset {
    pub const ALL: [(Self, &'static str); 7] = [
        (Self::All, "全部日期"),
        (Self::Last7Days, "近7天"),
        (Self::Last30Days, "近30天"),
        (Self::Last90Days, "近90天"),
        (Self::ThisYear, "今年"),
        (Self::LastYear, "去年"),
        (Self::Custom, "自定义"),
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatsTypeFilter {
    All,
    Text,
    Image,
    Audio,
    Video,
    File,
    Link,
    Merged,
}

impl StatsTypeFilter {
    pub const ALL: [(Self, &'static str); 8] = [
        (Self::All, "全部类型"),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatsDirectionFilter {
    All,
    SentOnly,
    ReceivedOnly,
}

impl StatsDirectionFilter {
    pub const ALL: [(Self, &'static str); 3] = [
        (Self::All, "全部发言"),
        (Self::SentOnly, "仅我发出"),
        (Self::ReceivedOnly, "仅他人发出"),
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeakerSort {
    Total,
    Chars,
    Images,
    Audio,
    ActiveDays,
}

impl SpeakerSort {
    pub const ALL: [(Self, &'static str); 5] = [
        (Self::Total, "按条数"),
        (Self::Chars, "按字数"),
        (Self::Images, "按图片"),
        (Self::Audio, "按语音"),
        (Self::ActiveDays, "按活跃天数"),
    ];
}

#[derive(Debug, Clone)]
pub struct StatsQuery {
    pub scope: StatsScope,
    pub time_range: Option<TimeRange>,
    pub type_filter: StatsTypeFilter,
    pub direction: StatsDirectionFilter,
    pub member_wxid: Option<String>,
    pub include_services: bool,
    pub my_wxid: String,
    pub my_nickname: String,
    /// Optional single-day drill-down triggered by clicking a day cell on the calendar heatmap.
    pub focus_date: Option<NaiveDate>,
    /// Optional `(weekday 0=Mon..6=Sun, hour 0..23)` drill-down triggered by clicking the 7×24 heatmap.
    pub focus_weekday_hour: Option<(usize, usize)>,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct SpeakerStat {
    pub wxid: String,
    pub name: String,
    pub is_me: bool,
    pub total: usize,
    pub total_chars: usize,
    pub text_count: usize,
    pub image_count: usize,
    pub audio_count: usize,
    pub video_count: usize,
    pub file_count: usize,
    pub link_count: usize,
    pub emoji_count: usize,
    pub active_days: usize,
    pub last_timestamp: i64,
    pub last_time: String,
    /// Most active conversation for this speaker (used to jump directly to their filtered messages).
    pub primary_chat_wxid: String,
    pub primary_chat_name: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct ChatRankStat {
    pub wxid: String,
    pub name: String,
    pub is_group: bool,
    pub total: usize,
    pub sent: usize,
    pub received: usize,
    pub active_days: usize,
    pub last_time: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct MessageStatsReport {
    pub scope: StatsScope,
    pub total_messages: usize,
    pub sent_messages: usize,
    pub received_messages: usize,
    pub active_days: usize,
    pub active_conversations: usize,
    pub total_chars: usize,
    pub first_time: String,
    pub last_time: String,
    pub daily_counts: BTreeMap<NaiveDate, usize>,
    /// `[weekday 0=Mon..6=Sun][hour 0..23]`
    pub weekday_hour: [[usize; 24]; 7],
    pub hourly_totals: [usize; 24],
    pub monthly_counts: Vec<(String, usize)>,
    pub type_counts: Vec<(String, usize)>,
    pub speakers: Vec<SpeakerStat>,
    pub top_chats: Vec<ChatRankStat>,
    pub peak_day: Option<(String, usize)>,
    pub peak_hour: (usize, usize),
    pub peak_weekday: (usize, usize),
    pub focus_date: Option<NaiveDate>,
    pub focus_weekday_hour: Option<(usize, usize)>,
}

pub fn time_range_for_stats_preset(
    preset: StatsDatePreset,
    start_str: &str,
    end_str: &str,
) -> Option<TimeRange> {
    let now = Local::now();
    match preset {
        StatsDatePreset::All => None,
        StatsDatePreset::Last7Days => Some(TimeRange {
            start: Some((now - Duration::days(7)).timestamp()),
            end: None,
        }),
        StatsDatePreset::Last30Days => Some(TimeRange {
            start: Some((now - Duration::days(30)).timestamp()),
            end: None,
        }),
        StatsDatePreset::Last90Days => Some(TimeRange {
            start: Some((now - Duration::days(90)).timestamp()),
            end: None,
        }),
        StatsDatePreset::ThisYear => {
            let start = NaiveDate::from_ymd_opt(now.year(), 1, 1)
                .and_then(|d| d.and_hms_opt(0, 0, 0))
                .and_then(|dt| Local.from_local_datetime(&dt).single())
                .map(|dt| dt.timestamp());
            Some(TimeRange { start, end: None })
        }
        StatsDatePreset::LastYear => {
            let y = now.year() - 1;
            let start = NaiveDate::from_ymd_opt(y, 1, 1)
                .and_then(|d| d.and_hms_opt(0, 0, 0))
                .and_then(|dt| Local.from_local_datetime(&dt).single())
                .map(|dt| dt.timestamp());
            let end = NaiveDate::from_ymd_opt(y, 12, 31)
                .and_then(|d| d.and_hms_opt(23, 59, 59))
                .and_then(|dt| Local.from_local_datetime(&dt).single())
                .map(|dt| dt.timestamp());
            Some(TimeRange { start, end })
        }
        StatsDatePreset::Custom => {
            let start = parse_date_bound(start_str, false);
            let end = parse_date_bound(end_str, true);
            if start.is_none() && end.is_none() {
                None
            } else {
                Some(TimeRange { start, end })
            }
        }
    }
}

fn parse_date_bound(raw: &str, end_of_day: bool) -> Option<i64> {
    let s = raw.trim().replace(['/', '.'], "-");
    if s.is_empty() {
        return None;
    }
    let date = if let Ok(d) = NaiveDate::parse_from_str(&s, "%Y-%m-%d") {
        d
    } else if s.len() == 7 {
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

struct SpeakerAcc {
    wxid: String,
    name: String,
    is_me: bool,
    total: usize,
    total_chars: usize,
    text_count: usize,
    image_count: usize,
    audio_count: usize,
    video_count: usize,
    file_count: usize,
    link_count: usize,
    emoji_count: usize,
    days: HashSet<NaiveDate>,
    last_ts: i64,
    last_time: String,
    chat_counts: HashMap<String, (usize, String)>,
}

fn message_char_len(m: &Message) -> usize {
    match &m.payload {
        MessagePayload::Text { content } => content.chars().count(),
        MessagePayload::Quote { content, .. } => content.chars().count(),
        MessagePayload::Audio { audio_text, .. } => audio_text.chars().count(),
        _ => 0,
    }
}

fn friendly_type_label(t: MessageType) -> &'static str {
    match t {
        MessageType::Text => "文本",
        MessageType::Quote => "引用回复",
        MessageType::Image => "图片",
        MessageType::Audio => "语音",
        MessageType::Video => "视频",
        MessageType::WeChatVideo => "视频号",
        MessageType::Emoji => "表情包",
        MessageType::File => "文件",
        MessageType::LinkMessage | MessageType::FavNote => "链接卡片",
        MessageType::MergedMessages => "合并聊天",
        MessageType::Transfer | MessageType::RedEnvelope => "转账/红包",
        MessageType::Voip => "音视频通话",
        MessageType::Position => "位置",
        MessageType::BusinessCard | MessageType::OpenImBCard => "名片",
        MessageType::System | MessageType::Pat => "系统/拍一拍",
        _ => "其他",
    }
}

/// Compute comprehensive message statistics for either the entire database (`Global`)
/// or a single conversation (`Conversation`), honoring all active filters.
pub fn compute_message_stats(
    db: &dyn DataBaseBackend,
    contacts: &[Contact],
    query: &StatsQuery,
) -> wx_core::Result<MessageStatsReport> {
    let contact_names: HashMap<&str, (&str, bool)> = contacts
        .iter()
        .map(|c| (c.wxid.as_str(), (c.display_name(), c.is_chatroom())))
        .collect();

    let target_chats: Vec<(String, String, bool)> = match &query.scope {
        StatsScope::Conversation { wxid, name } => {
            vec![(wxid.clone(), name.clone(), wxid.ends_with("@chatroom"))]
        }
        StatsScope::Global => contacts
            .iter()
            .filter(|c| query.include_services || !is_service_or_system(c))
            .map(|c| {
                (
                    c.wxid.clone(),
                    c.display_name().to_string(),
                    c.is_chatroom(),
                )
            })
            .collect(),
    };

    let mut total_messages = 0usize;
    let mut sent_messages = 0usize;
    let mut received_messages = 0usize;
    let mut total_chars = 0usize;
    let mut active_conversations = 0usize;
    let mut first_ts: Option<(i64, String)> = None;
    let mut last_ts: Option<(i64, String)> = None;

    let mut daily_counts: BTreeMap<NaiveDate, usize> = BTreeMap::new();
    let mut weekday_hour = [[0usize; 24]; 7];
    let mut hourly_totals = [0usize; 24];
    let mut monthly_map: BTreeMap<String, usize> = BTreeMap::new();
    let mut type_map: HashMap<&'static str, usize> = HashMap::new();
    let mut speaker_map: HashMap<String, SpeakerAcc> = HashMap::new();
    let mut top_chats: Vec<ChatRankStat> = Vec::new();

    for (wxid, chat_name, is_group) in &target_chats {
        let Ok(msgs) = db.get_messages(wxid, query.time_range) else {
            continue;
        };
        let mut chat_total = 0usize;
        let mut chat_sent = 0usize;
        let mut chat_recv = 0usize;
        let mut chat_days: HashSet<NaiveDate> = HashSet::new();
        let mut chat_last_ts = 0i64;
        let mut chat_last_time = String::new();

        for m in &msgs {
            if !query.type_filter.matches(m) {
                continue;
            }
            match query.direction {
                StatsDirectionFilter::All => {}
                StatsDirectionFilter::SentOnly => {
                    if !m.is_sender {
                        continue;
                    }
                }
                StatsDirectionFilter::ReceivedOnly => {
                    if m.is_sender {
                        continue;
                    }
                }
            }
            if let Some(ref mem) = query.member_wxid {
                if mem == "me" {
                    if !m.is_sender {
                        continue;
                    }
                } else if m.sender_id != *mem {
                    continue;
                }
            }

            let mut msg_date: Option<NaiveDate> = None;
            let mut msg_wd_hr: Option<(usize, usize)> = None;
            if let Some(dt) = Local.timestamp_opt(m.timestamp, 0).single() {
                let d = dt.date_naive();
                msg_date = Some(d);
                // Always record base calendar heatmap counts so clicking a day keeps the full year map visible!
                *daily_counts.entry(d).or_insert(0) += 1;
                let wd = dt.weekday().num_days_from_monday() as usize;
                let hr = dt.hour() as usize;
                if wd < 7 && hr < 24 {
                    msg_wd_hr = Some((wd, hr));
                    // Always record base 7×24 heatmap counts when drilling down into a weekday×hour slot,
                    // or when no date drill-down is active.
                    if query.focus_date.is_none() || query.focus_date == Some(d) {
                        weekday_hour[wd][hr] += 1;
                        hourly_totals[hr] += 1;
                    }
                }
            }

            // Apply heatmap cell drill-down filter for KPIs, monthly/type breakdown, and leaderboards
            if let Some(fd) = query.focus_date
                && msg_date != Some(fd)
            {
                continue;
            }
            if let Some(fwh) = query.focus_weekday_hour
                && msg_wd_hr != Some(fwh)
            {
                continue;
            }

            total_messages += 1;
            chat_total += 1;
            if m.is_sender {
                sent_messages += 1;
                chat_sent += 1;
            } else {
                received_messages += 1;
                chat_recv += 1;
            }

            let chars = message_char_len(m);
            total_chars += chars;

            if first_ts.as_ref().is_none_or(|(ts, _)| m.timestamp < *ts) {
                first_ts = Some((m.timestamp, m.str_time.clone()));
            }
            if last_ts.as_ref().is_none_or(|(ts, _)| m.timestamp > *ts) {
                last_ts = Some((m.timestamp, m.str_time.clone()));
            }
            if m.timestamp >= chat_last_ts {
                chat_last_ts = m.timestamp;
                chat_last_time = m.str_time.clone();
            }

            if let Some(d) = msg_date {
                chat_days.insert(d);
                let ym = format!("{:04}-{:02}", d.year(), d.month());
                *monthly_map.entry(ym).or_insert(0) += 1;
            }

            *type_map.entry(friendly_type_label(m.msg_type)).or_insert(0) += 1;

            // Speaker aggregation
            let (spk_key, spk_name, spk_is_me) = if m.is_sender {
                let k = if query.my_wxid.is_empty() {
                    "__me__".to_string()
                } else {
                    query.my_wxid.clone()
                };
                let n = if !query.my_nickname.is_empty() {
                    query.my_nickname.clone()
                } else {
                    "我".to_string()
                };
                (k, n, true)
            } else {
                let k = if !m.sender_id.is_empty() {
                    m.sender_id.clone()
                } else {
                    wxid.clone()
                };
                let n = if !m.display_name.is_empty() && m.display_name != k {
                    m.display_name.clone()
                } else if let Some((cn, _)) = contact_names.get(k.as_str()) {
                    (*cn).to_string()
                } else if !*is_group {
                    chat_name.clone()
                } else {
                    k.clone()
                };
                (k, n, false)
            };

            let acc = speaker_map.entry(spk_key.clone()).or_insert_with(|| SpeakerAcc {
                wxid: spk_key,
                name: spk_name,
                is_me: spk_is_me,
                total: 0,
                total_chars: 0,
                text_count: 0,
                image_count: 0,
                audio_count: 0,
                video_count: 0,
                file_count: 0,
                link_count: 0,
                emoji_count: 0,
                days: HashSet::new(),
                last_ts: 0,
                last_time: String::new(),
                chat_counts: HashMap::new(),
            });
            acc.total += 1;
            acc.total_chars += chars;
            let c_entry = acc
                .chat_counts
                .entry(wxid.clone())
                .or_insert_with(|| (0, chat_name.clone()));
            c_entry.0 += 1;
            match m.msg_type {
                MessageType::Text | MessageType::Quote => acc.text_count += 1,
                MessageType::Image => acc.image_count += 1,
                MessageType::Audio => acc.audio_count += 1,
                MessageType::Video | MessageType::WeChatVideo => acc.video_count += 1,
                MessageType::File => acc.file_count += 1,
                MessageType::LinkMessage | MessageType::FavNote => acc.link_count += 1,
                MessageType::Emoji => acc.emoji_count += 1,
                _ => {}
            }
            if let Some(d) = msg_date {
                acc.days.insert(d);
            }
            if m.timestamp >= acc.last_ts {
                acc.last_ts = m.timestamp;
                acc.last_time = m.str_time.clone();
            }
        }

        if chat_total > 0 {
            active_conversations += 1;
            if matches!(query.scope, StatsScope::Global) {
                top_chats.push(ChatRankStat {
                    wxid: wxid.clone(),
                    name: chat_name.clone(),
                    is_group: *is_group,
                    total: chat_total,
                    sent: chat_sent,
                    received: chat_recv,
                    active_days: chat_days.len(),
                    last_time: chat_last_time,
                });
            }
        }
    }

    let peak_day = daily_counts
        .iter()
        .max_by_key(|(_, c)| *c)
        .map(|(d, c)| (d.format("%Y-%m-%d").to_string(), *c));

    let peak_hour = hourly_totals
        .iter()
        .enumerate()
        .max_by_key(|(_, c)| *c)
        .map(|(h, c)| (h, *c))
        .unwrap_or((0, 0));

    let mut weekday_totals = [0usize; 7];
    for (wd, row) in weekday_hour.iter().enumerate() {
        weekday_totals[wd] = row.iter().sum();
    }
    let peak_weekday = weekday_totals
        .iter()
        .enumerate()
        .max_by_key(|(_, c)| *c)
        .map(|(w, c)| (w, *c))
        .unwrap_or((0, 0));

    let mut type_counts: Vec<(String, usize)> = type_map
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
    type_counts.sort_by(|a, b| b.1.cmp(&a.1));

    let mut speakers: Vec<SpeakerStat> = speaker_map
        .into_values()
        .map(|a| {
            let (primary_chat_wxid, primary_chat_name) = a
                .chat_counts
                .into_iter()
                .max_by_key(|(_, (cnt, _))| *cnt)
                .map(|(w, (_, n))| (w, n))
                .unwrap_or_default();
            SpeakerStat {
                wxid: a.wxid,
                name: a.name,
                is_me: a.is_me,
                total: a.total,
                total_chars: a.total_chars,
                text_count: a.text_count,
                image_count: a.image_count,
                audio_count: a.audio_count,
                video_count: a.video_count,
                file_count: a.file_count,
                link_count: a.link_count,
                emoji_count: a.emoji_count,
                active_days: a.days.len(),
                last_timestamp: a.last_ts,
                last_time: a.last_time,
                primary_chat_wxid,
                primary_chat_name,
            }
        })
        .collect();
    speakers.sort_by(|a, b| b.total.cmp(&a.total));

    top_chats.sort_by(|a, b| b.total.cmp(&a.total));

    let filtered_active_days = if let Some(fd) = query.focus_date {
        if total_messages > 0 && daily_counts.get(&fd).copied().unwrap_or(0) > 0 {
            1
        } else {
            0
        }
    } else {
        daily_counts.len()
    };

    Ok(MessageStatsReport {
        scope: query.scope.clone(),
        total_messages,
        sent_messages,
        received_messages,
        active_days: filtered_active_days,
        active_conversations,
        total_chars,
        first_time: first_ts.map(|(_, s)| s).unwrap_or_default(),
        last_time: last_ts.map(|(_, s)| s).unwrap_or_default(),
        daily_counts,
        weekday_hour,
        hourly_totals,
        monthly_counts: monthly_map.into_iter().collect(),
        type_counts,
        speakers,
        top_chats,
        peak_day,
        peak_hour,
        peak_weekday,
        focus_date: query.focus_date,
        focus_weekday_hour: query.focus_weekday_hour,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatsPreviewTarget {
    Conversation {
        wxid: String,
        name: String,
        is_group: bool,
    },
    Speaker {
        wxid: String,
        name: String,
        is_me: bool,
        /// `Some((chat_wxid, chat_name))` when scoped to a single conversation,
        /// or `None` when opened from global stats (aggregates across all chats).
        scope_chat: Option<(String, String)>,
    },
}

#[derive(Debug, Clone)]
pub struct StatsPreviewQuery {
    pub target: StatsPreviewTarget,
    pub time_range: Option<TimeRange>,
    pub type_filter: StatsTypeFilter,
    pub direction: StatsDirectionFilter,
    pub keyword: String,
    /// Optional chat wxid sub-filter (for Global Speaker preview).
    pub chat_filter: Option<String>,
    /// Optional member wxid filter (for Conversation preview).
    pub member_filter: Option<String>,
    pub include_services: bool,
    pub focus_date: Option<NaiveDate>,
    pub focus_weekday_hour: Option<(usize, usize)>,
    pub limit: usize,
}

#[derive(Debug, Clone)]
pub struct StatsPreviewItem {
    pub chat_wxid: String,
    pub chat_name: String,
    pub is_group: bool,
    pub message: Message,
}

#[derive(Debug, Clone, Default)]
pub struct StatsPreviewResult {
    pub items: Vec<StatsPreviewItem>,
    pub total_matched: usize,
    /// Distinct conversations matching before `chat_filter`, sorted by count desc:
    /// `(chat_wxid, chat_name, is_group, count)`
    pub chat_facets: Vec<(String, String, bool, usize)>,
}

fn message_matches_preview_keyword(m: &Message, kw_lower: &str) -> bool {
    if kw_lower.is_empty() {
        return true;
    }
    if m.display_name.to_lowercase().contains(kw_lower)
        || m.payload.to_text().to_lowercase().contains(kw_lower)
    {
        return true;
    }
    match &m.payload {
        MessagePayload::Link {
            title,
            description,
            href,
            ..
        } => {
            title.to_lowercase().contains(kw_lower)
                || description.to_lowercase().contains(kw_lower)
                || href.to_lowercase().contains(kw_lower)
        }
        MessagePayload::Merged {
            title,
            description,
            messages,
            ..
        } => {
            title.to_lowercase().contains(kw_lower)
                || description.to_lowercase().contains(kw_lower)
                || messages
                    .iter()
                    .any(|sub| sub.payload.to_text().to_lowercase().contains(kw_lower))
        }
        _ => false,
    }
}

/// Query messages for the standalone Stats Filter & Previewer modal,
/// matching the exact filtering semantics of `compute_message_stats`.
pub fn query_stats_preview_messages(
    db: &dyn DataBaseBackend,
    contacts: &[Contact],
    query: &StatsPreviewQuery,
) -> wx_core::Result<StatsPreviewResult> {
    let target_chats: Vec<(String, String, bool)> = match &query.target {
        StatsPreviewTarget::Conversation {
            wxid,
            name,
            is_group,
        } => vec![(wxid.clone(), name.clone(), *is_group)],
        StatsPreviewTarget::Speaker {
            scope_chat: Some((wxid, name)),
            ..
        } => vec![(wxid.clone(), name.clone(), wxid.ends_with("@chatroom"))],
        StatsPreviewTarget::Speaker {
            scope_chat: None, ..
        } => contacts
            .iter()
            .filter(|c| query.include_services || !is_service_or_system(c))
            .map(|c| {
                (
                    c.wxid.clone(),
                    c.display_name().to_string(),
                    c.is_chatroom(),
                )
            })
            .collect(),
    };

    let kw_lower = query.keyword.trim().to_lowercase();
    let mut facet_map: HashMap<String, (String, bool, usize)> = HashMap::new();
    let mut matched: Vec<StatsPreviewItem> = Vec::new();

    for (wxid, chat_name, is_group) in &target_chats {
        let Ok(msgs) = db.get_messages(wxid, query.time_range) else {
            continue;
        };

        for m in msgs {
            if !query.type_filter.matches(&m) {
                continue;
            }

            // Target-specific speaker / direction filtering
            match &query.target {
                StatsPreviewTarget::Conversation { .. } => {
                    match query.direction {
                        StatsDirectionFilter::All => {}
                        StatsDirectionFilter::SentOnly => {
                            if !m.is_sender {
                                continue;
                            }
                        }
                        StatsDirectionFilter::ReceivedOnly => {
                            if m.is_sender {
                                continue;
                            }
                        }
                    }
                    if let Some(ref mem) = query.member_filter {
                        if mem == "me" {
                            if !m.is_sender {
                                continue;
                            }
                        } else if m.sender_id != *mem {
                            continue;
                        }
                    }
                }
                StatsPreviewTarget::Speaker {
                    wxid: spk_wxid,
                    is_me,
                    ..
                } => {
                    if *is_me {
                        if !m.is_sender {
                            continue;
                        }
                    } else {
                        if m.is_sender {
                            continue;
                        }
                        let actual_spk = if !m.sender_id.is_empty() {
                            m.sender_id.as_str()
                        } else {
                            wxid.as_str()
                        };
                        if actual_spk != spk_wxid.as_str() {
                            continue;
                        }
                    }
                }
            }

            // Date / Weekday×Hour heatmap drill-down filter
            if query.focus_date.is_some() || query.focus_weekday_hour.is_some() {
                let Some(dt) = Local.timestamp_opt(m.timestamp, 0).single() else {
                    continue;
                };
                if let Some(fd) = query.focus_date
                    && dt.date_naive() != fd
                {
                    continue;
                }
                if let Some((fwd, fhr)) = query.focus_weekday_hour {
                    let wd = dt.weekday().num_days_from_monday() as usize;
                    let hr = dt.hour() as usize;
                    if wd != fwd || hr != fhr {
                        continue;
                    }
                }
            }

            if !message_matches_preview_keyword(&m, &kw_lower) {
                continue;
            }

            // Record chat facet before applying chat_filter
            let entry = facet_map
                .entry(wxid.clone())
                .or_insert_with(|| (chat_name.clone(), *is_group, 0));
            entry.2 += 1;

            if let Some(ref cf) = query.chat_filter
                && cf != wxid
            {
                continue;
            }

            matched.push(StatsPreviewItem {
                chat_wxid: wxid.clone(),
                chat_name: chat_name.clone(),
                is_group: *is_group,
                message: m,
            });
        }
    }

    // Sort newest first by default
    matched.sort_by(|a, b| {
        b.message
            .timestamp
            .cmp(&a.message.timestamp)
            .then_with(|| b.message.local_id.cmp(&a.message.local_id))
    });
    let total_matched = matched.len();
    if query.limit > 0 && matched.len() > query.limit {
        matched.truncate(query.limit);
    }

    let mut chat_facets: Vec<(String, String, bool, usize)> = facet_map
        .into_iter()
        .map(|(w, (n, g, c))| (w, n, g, c))
        .collect();
    chat_facets.sort_by(|a, b| b.3.cmp(&a.3));

    Ok(StatsPreviewResult {
        items: matched,
        total_matched,
        chat_facets,
    })
}
