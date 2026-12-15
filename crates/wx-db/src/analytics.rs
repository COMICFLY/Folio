//! Chat statistics, Jieba Chinese word frequency, and annual report engine
//! (mirrors `app.analysis.analysis`).

use chrono::{Datelike, Local, TimeZone, Timelike};
use jieba_rs::Jieba;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use wx_core::{DataBaseBackend, Message, MessageType, TimeRange};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WordFreq {
    pub word: String,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContactRank {
    pub wxid: String,
    pub display_name: String,
    pub message_count: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AnnualReport {
    pub total_messages: usize,
    pub sent_messages: usize,
    pub received_messages: usize,
    pub total_chars: usize,
    pub active_days: usize,
    pub first_message_time: Option<String>,
    pub latest_message_time: Option<String>,
    pub by_month: BTreeMap<String, usize>,
    pub by_hour: [usize; 24],
    pub by_weekday: [usize; 7],
    pub by_type: BTreeMap<String, usize>,
    pub calendar_heatmap: BTreeMap<String, usize>,
    pub top_words: Vec<WordFreq>,
    pub top_senders: Vec<ContactRank>,
}

/// Compute top Chinese/English keywords using `jieba-rs` with optional stopwords & custom words files.
pub fn top_words(
    messages: &[Message],
    top_n: usize,
    stopwords_path: Option<&Path>,
    new_words_path: Option<&Path>,
) -> Vec<WordFreq> {
    let mut jieba = Jieba::new();
    if let Some(p) = new_words_path
        && let Ok(text) = std::fs::read_to_string(p)
    {
        for line in text.lines() {
            let w = line.trim();
            if !w.is_empty() {
                jieba.add_word(w, Some(1000), None);
            }
        }
    }

    let mut stopwords: HashSet<String> = [
        "的", "了", "是", "我", "你", "他", "她", "它", "在", "有", "和", "就", "不", "人", "都",
        "一", "一个", "上", "也", "很", "到", "说", "要", "去", "会", "着", "没有", "看", "好",
        "自己", "这", "那", "啊", "吧", "呢", "吗", "嗯", "哦", "哈", "哈哈", "哈哈哈", "图片",
        "语音", "视频", "表情包", "文件",
    ]
    .into_iter()
    .map(String::from)
    .collect();

    if let Some(p) = stopwords_path
        && let Ok(text) = std::fs::read_to_string(p)
    {
        for line in text.lines() {
            let w = line.trim();
            if !w.is_empty() {
                stopwords.insert(w.to_string());
            }
        }
    }

    let mut freq: HashMap<String, usize> = HashMap::new();
    for m in messages {
        if m.msg_type != MessageType::Text {
            continue;
        }
        let text = m.to_text();
        for token in jieba.cut(&text, false) {
            let t = token.trim();
            if t.chars().count() < 2 {
                continue;
            }
            if t.chars().all(|c| c.is_ascii_punctuation() || c.is_ascii_digit()) {
                continue;
            }
            if stopwords.contains(t) {
                continue;
            }
            *freq.entry(t.to_string()).or_insert(0) += 1;
        }
    }

    let mut items: Vec<WordFreq> = freq
        .into_iter()
        .map(|(word, count)| WordFreq { word, count })
        .collect();
    items.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.word.cmp(&b.word)));
    items.truncate(top_n);
    items
}

/// Generate a complete chat analytics report for a list of messages.
pub fn generate_annual_report(
    messages: &[Message],
    stopwords_path: Option<&Path>,
    new_words_path: Option<&Path>,
) -> AnnualReport {
    let mut report = AnnualReport {
        total_messages: messages.len(),
        ..AnnualReport::default()
    };

    let mut sender_counts: HashMap<String, (String, usize)> = HashMap::new();

    for m in messages {
        if m.is_sender {
            report.sent_messages += 1;
        } else {
            report.received_messages += 1;
        }
        if m.msg_type == MessageType::Text {
            report.total_chars += m.to_text().chars().count();
        }

        *report
            .by_type
            .entry(m.msg_type.zh_name().to_string())
            .or_insert(0) += 1;

        let entry = sender_counts
            .entry(m.sender_id.clone())
            .or_insert_with(|| (m.display_name.clone(), 0));
        entry.1 += 1;

        if let Some(dt) = Local.timestamp_opt(m.timestamp, 0).single() {
            let month_key = format!("{:04}-{:02}", dt.year(), dt.month());
            *report.by_month.entry(month_key).or_insert(0) += 1;

            let day_key = format!("{:04}-{:02}-{:02}", dt.year(), dt.month(), dt.day());
            *report.calendar_heatmap.entry(day_key).or_insert(0) += 1;

            report.by_hour[dt.hour() as usize] += 1;
            report.by_weekday[dt.weekday().num_days_from_monday() as usize] += 1;
        }
    }

    report.active_days = report.calendar_heatmap.len();
    report.first_message_time = messages.first().map(|m| m.str_time.clone());
    report.latest_message_time = messages.last().map(|m| m.str_time.clone());
    report.top_words = top_words(messages, 50, stopwords_path, new_words_path);

    let mut senders: Vec<ContactRank> = sender_counts
        .into_iter()
        .map(|(wxid, (display_name, message_count))| ContactRank {
            wxid,
            display_name,
            message_count,
        })
        .collect();
    senders.sort_by(|a, b| b.message_count.cmp(&a.message_count));
    senders.truncate(20);
    report.top_senders = senders;

    report
}

/// Rank top chatted contacts across the database.
pub fn top_chatted_contacts(
    db: &dyn DataBaseBackend,
    time_range: Option<TimeRange>,
    include_chatrooms: bool,
    top_n: usize,
) -> Vec<ContactRank> {
    let contacts = db.get_contacts().unwrap_or_default();
    let mut ranks = Vec::new();
    for c in contacts {
        if !include_chatrooms && c.is_chatroom() {
            continue;
        }
        if let Ok(msgs) = db.get_messages(&c.wxid, time_range)
            && !msgs.is_empty()
        {
            ranks.push(ContactRank {
                wxid: c.wxid.clone(),
                display_name: c.display_name().to_string(),
                message_count: msgs.len(),
            });
        }
    }
    ranks.sort_by(|a, b| b.message_count.cmp(&a.message_count));
    ranks.truncate(top_n);
    ranks
}

#[cfg(test)]
mod tests {
    use super::*;
    use wx_core::MessagePayload;

    #[test]
    fn generates_report_and_word_freq() {
        let msgs = vec![
            Message {
                local_id: 1,
                server_id: 1,
                sort_seq: 1,
                timestamp: 1700000000,
                str_time: "2023-11-15 06:13:20".into(),
                msg_type: MessageType::Text,
                talker_id: "wxid_a".into(),
                is_sender: true,
                sender_id: "me".into(),
                display_name: "我".into(),
                avatar_src: String::new(),
                status: 0,
                payload: MessagePayload::Text {
                    content: "今天使用Rust重构微信聊天记录导出工具".into(),
                },
                xml_content: String::new(),
            },
            Message {
                local_id: 2,
                server_id: 2,
                sort_seq: 2,
                timestamp: 1700003600,
                str_time: "2023-11-15 07:13:20".into(),
                msg_type: MessageType::Text,
                talker_id: "wxid_a".into(),
                is_sender: false,
                sender_id: "wxid_a".into(),
                display_name: "Alice".into(),
                avatar_src: String::new(),
                status: 0,
                payload: MessagePayload::Text {
                    content: "微信聊天记录导出速度很快".into(),
                },
                xml_content: String::new(),
            },
        ];
        let report = generate_annual_report(&msgs, None, None);
        assert_eq!(report.total_messages, 2);
        assert_eq!(report.sent_messages, 1);
        assert_eq!(report.received_messages, 1);
        assert_eq!(report.active_days, 1);
        assert!(!report.top_words.is_empty());
    }
}
