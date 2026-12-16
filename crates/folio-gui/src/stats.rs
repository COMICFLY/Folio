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
    Quote,
    Image,
    Emoji,
    Audio,
    Video,
    File,
    Link,
    Merged,
    Pat,
    Transfer,
    Voip,
    Position,
    BusinessCard,
    System,
}

impl StatsTypeFilter {
    pub const ALL: [(Self, &'static str); 12] = [
        (Self::All, "全部类型"),
        (Self::Text, "文本"),
        (Self::Image, "图片"),
        (Self::Emoji, "表情包"),
        (Self::Audio, "语音"),
        (Self::Video, "视频"),
        (Self::File, "文件"),
        (Self::Link, "链接"),
        (Self::Merged, "合并记录"),
        (Self::Pat, "拍一拍"),
        (Self::Transfer, "转账/红包"),
        (Self::Voip, "通话"),
    ];

    pub fn matches(self, m: &Message) -> bool {
        match self {
            Self::All => true,
            Self::Text => matches!(m.msg_type, MessageType::Text | MessageType::Quote),
            Self::Quote => m.msg_type == MessageType::Quote,
            Self::Image => m.msg_type == MessageType::Image,
            Self::Emoji => m.msg_type == MessageType::Emoji,
            Self::Audio => m.msg_type == MessageType::Audio,
            Self::Video => matches!(m.msg_type, MessageType::Video | MessageType::WeChatVideo),
            Self::File => m.msg_type == MessageType::File,
            Self::Link => matches!(m.msg_type, MessageType::LinkMessage | MessageType::FavNote),
            Self::Merged => m.msg_type == MessageType::MergedMessages,
            Self::Pat => m.msg_type == MessageType::Pat,
            Self::Transfer => matches!(
                m.msg_type,
                MessageType::Transfer | MessageType::RedEnvelope
            ),
            Self::Voip => m.msg_type == MessageType::Voip,
            Self::Position => m.msg_type == MessageType::Position,
            Self::BusinessCard => matches!(
                m.msg_type,
                MessageType::BusinessCard | MessageType::OpenImBCard
            ),
            Self::System => m.msg_type == MessageType::System,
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
    /// Optional single-month drill-down (`"YYYY-MM"`) triggered by clicking a bar in the monthly chart.
    pub focus_month: Option<String>,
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

#[derive(Debug, Clone)]
pub struct TypeBreakdownStat {
    pub label: String,
    pub filter: Option<StatsTypeFilter>,
    pub count: usize,
    pub top_sender_name: String,
    pub top_sender_count: usize,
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
    pub type_counts: Vec<TypeBreakdownStat>,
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

/// Determine the effective sender `(is_me, sender_wxid, is_pat_override)` for analytics.
/// For `MessagePayload::Pat`, attributes the message to the person who initiated the pat (`from_username`).
fn effective_message_sender<'a>(
    m: &'a Message,
    chat_wxid: &'a str,
    my_wxid: &'a str,
) -> (bool, &'a str, bool) {
    if let MessagePayload::Pat {
        from_username,
        title,
        ..
    } = &m.payload
    {
        if !from_username.is_empty() {
            let is_me = !my_wxid.is_empty() && from_username == my_wxid;
            return (is_me, from_username.as_str(), true);
        }
        let trimmed = title.trim();
        if trimmed.starts_with("我拍了拍")
            || trimmed.starts_with("\"我\"拍了拍")
            || trimmed.starts_with("你拍了拍")
        {
            return (true, my_wxid, true);
        }
    }
    if m.is_sender {
        (true, my_wxid, false)
    } else {
        let sender = if !m.sender_id.is_empty() {
            m.sender_id.as_str()
        } else {
            chat_wxid
        };
        (false, sender, false)
    }
}

fn friendly_type_info(t: MessageType) -> (&'static str, Option<StatsTypeFilter>) {
    match t {
        MessageType::Text => ("文本", Some(StatsTypeFilter::Text)),
        MessageType::Quote => ("引用回复", Some(StatsTypeFilter::Quote)),
        MessageType::Image => ("图片", Some(StatsTypeFilter::Image)),
        MessageType::Audio => ("语音", Some(StatsTypeFilter::Audio)),
        MessageType::Video => ("视频", Some(StatsTypeFilter::Video)),
        MessageType::WeChatVideo => ("视频号", Some(StatsTypeFilter::Video)),
        MessageType::Emoji => ("表情包", Some(StatsTypeFilter::Emoji)),
        MessageType::File => ("文件", Some(StatsTypeFilter::File)),
        MessageType::LinkMessage | MessageType::FavNote => ("链接卡片", Some(StatsTypeFilter::Link)),
        MessageType::MergedMessages => ("合并聊天", Some(StatsTypeFilter::Merged)),
        MessageType::Transfer | MessageType::RedEnvelope => {
            ("转账/红包", Some(StatsTypeFilter::Transfer))
        }
        MessageType::Voip => ("音视频通话", Some(StatsTypeFilter::Voip)),
        MessageType::Position => ("位置", Some(StatsTypeFilter::Position)),
        MessageType::BusinessCard | MessageType::OpenImBCard => {
            ("名片", Some(StatsTypeFilter::BusinessCard))
        }
        MessageType::Pat => ("拍一拍", Some(StatsTypeFilter::Pat)),
        MessageType::System => ("系统消息", Some(StatsTypeFilter::System)),
        _ => ("其他", None),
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
    let mut type_map: HashMap<
        &'static str,
        (
            Option<StatsTypeFilter>,
            usize,
            HashMap<String, (String, usize)>,
        ),
    > = HashMap::new();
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
            let (eff_is_me, eff_sender_wxid, is_pat_override) =
                effective_message_sender(m, wxid, &query.my_wxid);

            match query.direction {
                StatsDirectionFilter::All => {}
                StatsDirectionFilter::SentOnly => {
                    if !eff_is_me {
                        continue;
                    }
                }
                StatsDirectionFilter::ReceivedOnly => {
                    if eff_is_me {
                        continue;
                    }
                }
            }
            if let Some(ref mem) = query.member_wxid {
                if mem == "me" {
                    if !eff_is_me {
                        continue;
                    }
                } else if eff_sender_wxid != mem.as_str() {
                    continue;
                }
            }

            let mut msg_date: Option<NaiveDate> = None;
            let mut msg_ym: Option<String> = None;
            let mut msg_wd_hr: Option<(usize, usize)> = None;
            if let Some(dt) = Local.timestamp_opt(m.timestamp, 0).single() {
                let d = dt.date_naive();
                let ym = format!("{:04}-{:02}", d.year(), d.month());
                msg_date = Some(d);
                // Always record base monthly & calendar heatmap counts so clicking a month or day
                // keeps the full timeline visible for smooth switching!
                *monthly_map.entry(ym.clone()).or_insert(0) += 1;
                *daily_counts.entry(d).or_insert(0) += 1;
                let month_matches = query
                    .focus_month
                    .as_deref()
                    .is_none_or(|fm| fm == ym.as_str());
                msg_ym = Some(ym);
                let wd = dt.weekday().num_days_from_monday() as usize;
                let hr = dt.hour() as usize;
                if wd < 7 && hr < 24 {
                    msg_wd_hr = Some((wd, hr));
                    if month_matches && (query.focus_date.is_none() || query.focus_date == Some(d))
                    {
                        weekday_hour[wd][hr] += 1;
                        hourly_totals[hr] += 1;
                    }
                }
            }

            // Apply month / heatmap cell drill-down filter for KPIs, type breakdown, and leaderboards
            if let Some(ref fm) = query.focus_month
                && msg_ym.as_deref() != Some(fm.as_str())
            {
                continue;
            }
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
            if eff_is_me {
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
            }

            // Speaker aggregation (Pat messages are attributed to the person who initiated the pat)
            let (spk_key, spk_name, spk_is_me) = if eff_is_me {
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
                let k = eff_sender_wxid.to_string();
                let n = if !is_pat_override && !m.display_name.is_empty() && m.display_name != k {
                    m.display_name.clone()
                } else if let Some((cn, _)) = contact_names.get(k.as_str()) {
                    (*cn).to_string()
                } else if !m.display_name.is_empty() && m.display_name != k && m.sender_id == k {
                    m.display_name.clone()
                } else if !*is_group {
                    chat_name.clone()
                } else {
                    k.clone()
                };
                (k, n, false)
            };

            // System notices (e.g. group join / revoke / red-envelope system tips) and group-level
            // messages without a real member wxid must NOT appear as a human speaker in leaderboards.
            let is_real_speaker = m.msg_type != MessageType::System
                && (spk_is_me || (!spk_key.is_empty() && !spk_key.ends_with("@chatroom")));

            let (type_label, type_filter_opt) = friendly_type_info(m.msg_type);
            let t_entry = type_map
                .entry(type_label)
                .or_insert_with(|| (type_filter_opt, 0, HashMap::new()));
            t_entry.1 += 1;
            if is_real_speaker {
                let ts_entry = t_entry
                    .2
                    .entry(spk_key.clone())
                    .or_insert_with(|| (spk_name.clone(), 0));
                ts_entry.1 += 1;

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

    let mut type_counts: Vec<TypeBreakdownStat> = type_map
        .into_iter()
        .map(|(label, (filter, count, spk_counts))| {
            let (top_sender_name, top_sender_count) = spk_counts
                .into_values()
                .max_by_key(|(_, c)| *c)
                .unwrap_or_default();
            TypeBreakdownStat {
                label: label.to_string(),
                filter,
                count,
                top_sender_name,
                top_sender_count,
            }
        })
        .collect();
    type_counts.sort_by(|a, b| b.count.cmp(&a.count));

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
    pub my_wxid: String,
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
            let (eff_is_me, eff_sender_wxid, _) =
                effective_message_sender(&m, wxid, &query.my_wxid);

            // Target-specific speaker / direction filtering
            match &query.target {
                StatsPreviewTarget::Conversation { .. } => {
                    match query.direction {
                        StatsDirectionFilter::All => {}
                        StatsDirectionFilter::SentOnly => {
                            if !eff_is_me {
                                continue;
                            }
                        }
                        StatsDirectionFilter::ReceivedOnly => {
                            if eff_is_me {
                                continue;
                            }
                        }
                    }
                    if let Some(ref mem) = query.member_filter {
                        if mem == "me" {
                            if !eff_is_me {
                                continue;
                            }
                        } else if eff_sender_wxid != mem.as_str() {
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
                        if !eff_is_me {
                            continue;
                        }
                    } else if eff_is_me || eff_sender_wxid != spk_wxid.as_str() {
                        continue;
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

#[derive(Debug, Clone)]
pub struct PersonDetailQuery {
    pub wxid: String,
    pub fallback_name: String,
    pub is_me: bool,
    pub scope_chat: Option<(String, String)>,
    pub include_services: bool,
    pub my_wxid: String,
    pub my_nickname: String,
}

#[derive(Debug, Clone)]
pub struct PersonDetailReport {
    pub wxid: String,
    pub name: String,
    pub nickname: String,
    pub remark: String,
    pub alias: String,
    pub is_me: bool,
    pub is_friend: bool,
    pub gender: String,
    pub region: String,
    pub signature: String,
    pub labels: Vec<String>,
    pub scope_chat: Option<(String, String)>,
    pub is_group_scope: bool,
    pub friend_add_time: Option<String>,
    pub private_first_time: Option<String>,
    pub group_join_time: Option<String>,
    pub first_speak_time: String,
    pub last_speak_time: String,
    pub total_messages: usize,
    pub total_chars: usize,
    pub active_days: usize,
    pub text_count: usize,
    pub image_count: usize,
    pub emoji_count: usize,
    pub audio_count: usize,
    pub video_count: usize,
    pub file_count: usize,
    pub link_count: usize,
    pub pat_count: usize,
    pub transfer_sent_count: usize,
    pub transfer_sent_amount: f64,
    pub transfer_recv_count: usize,
    pub transfer_recv_amount: f64,
    pub red_envelope_sent_count: usize,
    pub red_envelope_recv_count: usize,
    pub top_chats: Vec<(String, String, usize)>,
}

fn parse_cny_amount(fee_desc: &str) -> Option<f64> {
    let cleaned: String = fee_desc
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    if cleaned.is_empty() {
        return None;
    }
    cleaned.parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0)
}

fn is_friend_added_system_msg(content: &str) -> bool {
    content.contains("你已添加了")
        || content.contains("我通过了你的朋友验证")
        || content.contains("通过了你的朋友验证")
        || content.contains("现在可以开始聊天")
        || content.contains("以上是打招呼的内容")
}

fn joinee_segment_matches(segment: &str, candidates: &[&str], is_me: bool) -> bool {
    let seg = segment.trim();
    if seg.is_empty() {
        return false;
    }
    // Split multi-joinee lists like `"A"、"B"` or `A, B`
    let tokens: Vec<&str> = seg
        .split(['、', '，', ',', ';', '；'])
        .map(|t| {
            t.trim()
                .trim_matches(|c| matches!(c, '"' | '\'' | '“' | '”' | '「' | '」' | '《' | '》'))
                .trim()
        })
        .filter(|t| !t.is_empty())
        .collect();

    if is_me {
        return tokens.iter().any(|t| *t == "你" || *t == "我");
    }
    for cand in candidates {
        let c = cand.trim();
        if c.is_empty() {
            continue;
        }
        if tokens.iter().any(|t| *t == c) {
            return true;
        }
    }
    false
}

fn matches_group_join_msg(content: &str, candidates: &[&str], is_me: bool) -> bool {
    let join_pos = content
        .find("加入了群聊")
        .or_else(|| content.find("加入群聊"));
    let Some(join_idx) = join_pos else {
        return false;
    };
    let prefix = content[..join_idx].trim();
    if prefix.is_empty() {
        return false;
    }

    // Pattern 1: `X 邀请 Y 加入了群聊` -> joinee is AFTER `邀请`, NEVER the inviter before `邀请`
    if let Some(inv_idx) = prefix.find("邀请") {
        let after_invite = &prefix[inv_idx + "邀请".len()..];
        return joinee_segment_matches(after_invite, candidates, is_me);
    }

    // Pattern 2: `"Y"通过扫描"X"分享的二维码加入群聊` / `"Y"通过...加入群聊` -> joinee is BEFORE `通过`
    if let Some(via_idx) = prefix.find("通过") {
        let before_via = &prefix[..via_idx];
        return joinee_segment_matches(before_via, candidates, is_me);
    }

    // Pattern 3: `Y 加入了群聊`
    joinee_segment_matches(prefix, candidates, is_me)
}

/// Compute comprehensive personal detail card report (friendship, add time, group join time /
/// first & last speak time, transfer totals, red envelope counts, and speaking breakdown).
pub fn compute_person_detail(
    db: &dyn DataBaseBackend,
    contacts: &[Contact],
    query: &PersonDetailQuery,
) -> wx_core::Result<PersonDetailReport> {
    let lookup_wxid = if query.is_me && !query.my_wxid.is_empty() {
        query.my_wxid.as_str()
    } else {
        query.wxid.as_str()
    };

    let contact_opt = db
        .get_contact_by_username(lookup_wxid)
        .ok()
        .flatten()
        .or_else(|| contacts.iter().find(|c| c.wxid == lookup_wxid).cloned());

    let (name, nickname, remark, alias, is_friend, gender, region, signature, labels) =
        if let Some(ref c) = contact_opt {
            let reg_parts: Vec<&str> = [c.region.0.as_str(), c.region.1.as_str(), c.region.2.as_str()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect();
            let display = if !c.remark.is_empty() {
                c.remark.clone()
            } else if !c.nickname.is_empty() {
                c.nickname.clone()
            } else if !query.fallback_name.is_empty() {
                query.fallback_name.clone()
            } else {
                lookup_wxid.to_string()
            };
            let is_fr = if query.is_me {
                true
            } else {
                !c.is_chatroom() && !c.is_public() && (c.flag & 1) != 0
            };
            (
                display,
                c.nickname.clone(),
                c.remark.clone(),
                c.alias.clone(),
                is_fr,
                if c.gender == wx_core::Gender::Unknown {
                    String::new()
                } else {
                    c.gender.as_zh().to_string()
                },
                reg_parts.join(" · "),
                c.signature.clone(),
                c.label_list.clone(),
            )
        } else {
            let display = if query.is_me && !query.my_nickname.is_empty() {
                query.my_nickname.clone()
            } else if !query.fallback_name.is_empty() {
                query.fallback_name.clone()
            } else {
                lookup_wxid.to_string()
            };
            (
                display,
                String::new(),
                String::new(),
                String::new(),
                query.is_me,
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
        };

    let is_group_scope = query
        .scope_chat
        .as_ref()
        .is_some_and(|(w, _)| w.ends_with("@chatroom"));

    let mut friend_add_time: Option<(i64, String)> = None;
    let mut private_first_time: Option<(i64, String)> = None;
    let mut group_join_time: Option<(i64, String)> = None;

    let mut transfer_sent_count = 0usize;
    let mut transfer_sent_amount = 0.0f64;
    let mut transfer_recv_count = 0usize;
    let mut transfer_recv_amount = 0.0f64;
    let mut red_envelope_sent_count = 0usize;
    let mut red_envelope_recv_count = 0usize;

    // 1. Always inspect private chat with this person for add time, private first time, transfers & red envelopes
    let mut counted_private_chat = false;
    if !query.is_me && !lookup_wxid.is_empty() && !lookup_wxid.ends_with("@chatroom") {
        if let Ok(pmsgs) = db.get_messages(lookup_wxid, None) {
            counted_private_chat = true;
            for m in &pmsgs {
                if private_first_time
                    .as_ref()
                    .is_none_or(|(ts, _)| m.timestamp < *ts)
                {
                    private_first_time = Some((m.timestamp, m.str_time.clone()));
                }
                if m.msg_type == MessageType::System {
                    let txt = m.payload.to_text();
                    if is_friend_added_system_msg(&txt)
                        && friend_add_time
                            .as_ref()
                            .is_none_or(|(ts, _)| m.timestamp < *ts)
                    {
                        friend_add_time = Some((m.timestamp, m.str_time.clone()));
                    }
                }
                match &m.payload {
                    MessagePayload::Transfer {
                        fee_desc,
                        pay_subtype,
                        ..
                    } => {
                        // Exclude receipt confirmation (3) and refund (4) to avoid double-counting
                        if *pay_subtype != 3 && *pay_subtype != 4 {
                            let amt = parse_cny_amount(fee_desc).unwrap_or(0.0);
                            if m.is_sender {
                                transfer_sent_count += 1;
                                transfer_sent_amount += amt;
                            } else {
                                transfer_recv_count += 1;
                                transfer_recv_amount += amt;
                            }
                        }
                    }
                    MessagePayload::RedEnvelope { .. } => {
                        if m.is_sender {
                            red_envelope_sent_count += 1;
                        } else {
                            red_envelope_recv_count += 1;
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    // 2. Scan scoped chats for speaking stats (and group join time / group red envelopes)
    let target_chats: Vec<(String, String)> = match &query.scope_chat {
        Some((w, n)) => vec![(w.clone(), n.clone())],
        None => contacts
            .iter()
            .filter(|c| query.include_services || !is_service_or_system(c))
            .map(|c| (c.wxid.clone(), c.display_name().to_string()))
            .collect(),
    };

    let join_candidates: Vec<&str> = vec![
        name.as_str(),
        nickname.as_str(),
        remark.as_str(),
        query.fallback_name.as_str(),
        lookup_wxid,
    ];

    let mut first_speak: Option<(i64, String)> = None;
    let mut last_speak: Option<(i64, String)> = None;
    let mut total_messages = 0usize;
    let mut total_chars = 0usize;
    let mut days: HashSet<NaiveDate> = HashSet::new();
    let mut text_count = 0usize;
    let mut image_count = 0usize;
    let mut emoji_count = 0usize;
    let mut audio_count = 0usize;
    let mut video_count = 0usize;
    let mut file_count = 0usize;
    let mut link_count = 0usize;
    let mut pat_count = 0usize;
    let mut chat_counts: Vec<(String, String, usize)> = Vec::new();

    for (c_wxid, c_name) in &target_chats {
        let Ok(msgs) = db.get_messages(c_wxid, None) else {
            continue;
        };
        let is_this_group = c_wxid.ends_with("@chatroom");
        let mut this_chat_count = 0usize;

        for m in &msgs {
            if is_this_group
                && is_group_scope
                && m.msg_type == MessageType::System
                && matches_group_join_msg(&m.payload.to_text(), &join_candidates, query.is_me)
                && group_join_time
                    .as_ref()
                    .is_none_or(|(ts, _)| m.timestamp < *ts)
            {
                group_join_time = Some((m.timestamp, m.str_time.clone()));
            }

            let (eff_is_me, eff_sender_wxid, _) =
                effective_message_sender(m, c_wxid, &query.my_wxid);
            let belongs = if query.is_me {
                eff_is_me
            } else {
                !eff_is_me && eff_sender_wxid == lookup_wxid
            };
            if !belongs {
                continue;
            }

            total_messages += 1;
            this_chat_count += 1;
            total_chars += message_char_len(m);

            if first_speak
                .as_ref()
                .is_none_or(|(ts, _)| m.timestamp < *ts)
            {
                first_speak = Some((m.timestamp, m.str_time.clone()));
            }
            if last_speak
                .as_ref()
                .is_none_or(|(ts, _)| m.timestamp > *ts)
            {
                last_speak = Some((m.timestamp, m.str_time.clone()));
            }
            if let Some(dt) = Local.timestamp_opt(m.timestamp, 0).single() {
                days.insert(dt.date_naive());
            }

            match m.msg_type {
                MessageType::Text | MessageType::Quote => text_count += 1,
                MessageType::Image => image_count += 1,
                MessageType::Emoji => emoji_count += 1,
                MessageType::Audio => audio_count += 1,
                MessageType::Video | MessageType::WeChatVideo => video_count += 1,
                MessageType::File => file_count += 1,
                MessageType::LinkMessage | MessageType::FavNote => link_count += 1,
                MessageType::Pat => pat_count += 1,
                _ => {}
            }

            // Count red envelopes & transfers in group chats (or for `is_me` across all chats)
            if is_this_group || query.is_me || !counted_private_chat {
                match &m.payload {
                    MessagePayload::Transfer {
                        fee_desc,
                        pay_subtype,
                        ..
                    } => {
                        if *pay_subtype != 3 && *pay_subtype != 4 {
                            let amt = parse_cny_amount(fee_desc).unwrap_or(0.0);
                            if eff_is_me {
                                transfer_sent_count += 1;
                                transfer_sent_amount += amt;
                            } else {
                                transfer_recv_count += 1;
                                transfer_recv_amount += amt;
                            }
                        }
                    }
                    MessagePayload::RedEnvelope { .. } => {
                        if eff_is_me {
                            red_envelope_sent_count += 1;
                        } else {
                            red_envelope_recv_count += 1;
                        }
                    }
                    _ => {}
                }
            }
        }

        if this_chat_count > 0 {
            chat_counts.push((c_wxid.clone(), c_name.clone(), this_chat_count));
        }
    }

    chat_counts.sort_by(|a, b| b.2.cmp(&a.2));
    chat_counts.truncate(5);

    // Sanity guard: if a detected join message is strictly later than the person's earliest
    // recorded message in the group (e.g. they were already in the group before local history
    // started, or left and rejoined later), treat initial join time as unavailable so UI falls
    // back cleanly to `first_speak_time`.
    let valid_group_join_time = match (&group_join_time, &first_speak) {
        (Some((j_ts, j_str)), Some((f_ts, _))) if *j_ts <= *f_ts => Some(j_str.clone()),
        (Some((_, j_str)), None) => Some(j_str.clone()),
        _ => None,
    };

    Ok(PersonDetailReport {
        wxid: lookup_wxid.to_string(),
        name,
        nickname,
        remark,
        alias,
        is_me: query.is_me,
        is_friend,
        gender,
        region,
        signature,
        labels,
        scope_chat: query.scope_chat.clone(),
        is_group_scope,
        friend_add_time: friend_add_time.map(|(_, s)| s),
        private_first_time: private_first_time.map(|(_, s)| s),
        group_join_time: valid_group_join_time,
        first_speak_time: first_speak.map(|(_, s)| s).unwrap_or_default(),
        last_speak_time: last_speak.map(|(_, s)| s).unwrap_or_default(),
        total_messages,
        total_chars,
        active_days: days.len(),
        text_count,
        image_count,
        emoji_count,
        audio_count,
        video_count,
        file_count,
        link_count,
        pat_count,
        transfer_sent_count,
        transfer_sent_amount,
        transfer_recv_count,
        transfer_recv_amount,
        red_envelope_sent_count,
        red_envelope_recv_count,
        top_chats: chat_counts,
    })
}
