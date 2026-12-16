use chrono::{DateTime, Local, TimeZone};
use serde::{Deserialize, Serialize};

/// Message type identifiers unified across WeChat v3 and v4
/// (mirrors `wxManager.model.message.MessageType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(i64)]
pub enum MessageType {
    Unknown = -1,
    Text = 1,
    Image = 3,
    Audio = 34,
    BusinessCard = 42,
    Video = 43,
    Emoji = 47,
    Position = 48,
    Voip = 50,
    OpenImBCard = 66,
    System = 10000,
    // Compound appmsg (type=49 + sub_type shifted into upper 32 bits in WeChat v4)
    LinkMessage = 21474836529,   // (5 << 32) | 49
    File = 25769803825,          // (6 << 32) | 49
    MergedMessages = 81604378673, // (19 << 32) | 49
    Quote = 244813135921,        // (57 << 32) | 49
    Transfer = 8589934592049,    // (2000 << 32) | 49
    RedEnvelope = 8594229559345, // (2001 << 32) | 49
    WeChatVideo = 219043332145,  // (51 << 32) | 49
    FavNote = 103079215153,      // (24 << 32) | 49
    Pat = 266287972401,          // pat / tickle
}

impl MessageType {
    pub fn from_v3(msg_type: i64, sub_type: i64) -> Self {
        match (msg_type, sub_type) {
            (1, _) => Self::Text,
            (3, _) => Self::Image,
            (34, _) => Self::Audio,
            (42, _) => Self::BusinessCard,
            (43, _) => Self::Video,
            (47, _) => Self::Emoji,
            (48, _) => Self::Position,
            (50, _) => Self::Voip,
            (66, _) => Self::OpenImBCard,
            (10000, 4) | (10002, _) | (49, 62) => Self::Pat,
            (10000, _) | (11000, _) | (37, _) => Self::System,
            (49, 6) | (49, 74) => Self::File,
            (49, 8) | (49, 47) => Self::Emoji,
            (49, 17) => Self::Position,
            (49, 19) => Self::MergedMessages,
            (49, 24) => Self::FavNote,
            (49, 51) | (49, 63) => Self::WeChatVideo,
            (49, 57) => Self::Quote,
            (49, 53) | (49, 87) | (49, 1) => Self::Text,
            (49, 2000) => Self::Transfer,
            (49, 2001) => Self::RedEnvelope,
            // All other appmsg subtypes (3 music, 4 video, 5 link, 33/36 mini-program, 76/92 etc.) render as Link/Share cards
            (49, _) => Self::LinkMessage,
            _ => Self::Unknown,
        }
    }

    pub fn from_v4(local_type: i64) -> Self {
        let base = local_type & 0xFFFF_FFFF;
        let sub = local_type >> 32;
        Self::from_v3(base, sub)
    }

    pub fn zh_name(self) -> &'static str {
        match self {
            Self::Unknown => "未知类型",
            Self::Text => "文本",
            Self::Image => "图片",
            Self::Video => "视频",
            Self::Audio => "语音",
            Self::Emoji => "表情包",
            Self::Voip => "音视频通话",
            Self::File => "文件",
            Self::Position => "位置分享",
            Self::LinkMessage => "分享链接",
            Self::RedEnvelope => "红包",
            Self::Transfer => "转账",
            Self::Quote => "引用消息",
            Self::MergedMessages => "合并转发的聊天记录",
            Self::BusinessCard | Self::OpenImBCard => "名片",
            Self::System => "系统消息",
            Self::WeChatVideo => "视频号",
            Self::FavNote => "笔记",
            Self::Pat => "拍一拍",
        }
    }

    /// Parse a canonical Chinese label, legacy alias, or English enum name back into `MessageType`.
    pub fn from_label(label: &str) -> Self {
        let s = label.trim();
        match s {
            "文本" => Self::Text,
            "图片" => Self::Image,
            "视频" => Self::Video,
            "语音" => Self::Audio,
            "表情包" | "表情" => Self::Emoji,
            "音视频通话" | "通话" => Self::Voip,
            "文件" => Self::File,
            "位置分享" | "位置" => Self::Position,
            "分享链接" | "链接" | "链接卡片" => Self::LinkMessage,
            "红包" => Self::RedEnvelope,
            "转账" => Self::Transfer,
            "引用消息" | "引用" => Self::Quote,
            "合并转发的聊天记录" | "合并转发" | "合并记录" => Self::MergedMessages,
            "名片" => Self::BusinessCard,
            "系统消息" | "系统" => Self::System,
            "视频号" => Self::WeChatVideo,
            "笔记" => Self::FavNote,
            "拍一拍" => Self::Pat,
            "未知类型" => Self::Unknown,
            other => match other.to_ascii_lowercase().as_str() {
                "text" => Self::Text,
                "image" => Self::Image,
                "video" => Self::Video,
                "audio" => Self::Audio,
                "emoji" => Self::Emoji,
                "voip" => Self::Voip,
                "file" => Self::File,
                "position" => Self::Position,
                "linkmessage" | "link" => Self::LinkMessage,
                "redenvelope" => Self::RedEnvelope,
                "transfer" => Self::Transfer,
                "quote" => Self::Quote,
                "mergedmessages" | "merged" => Self::MergedMessages,
                "businesscard" => Self::BusinessCard,
                "openimbcard" => Self::OpenImBCard,
                "system" => Self::System,
                "wechatvideo" => Self::WeChatVideo,
                "favnote" => Self::FavNote,
                "pat" => Self::Pat,
                _ => Self::Text,
            },
        }
    }
}

/// Strongly-typed algebraic replacement for the 18 Python `Message` subclasses.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MessagePayload {
    Text {
        content: String,
    },
    Quote {
        content: String,
        quoted_server_id: Option<i64>,
        quoted_sender: String,
        quoted_text: String,
    },
    Image {
        path: String,
        thumb_path: String,
        md5: String,
    },
    Video {
        path: String,
        thumb_path: String,
        duration: u32,
        raw_md5: String,
    },
    Audio {
        path: String,
        duration: u32,
        audio_text: String,
    },
    Emoji {
        url: String,
        thumb_url: String,
        md5: String,
        description: String,
    },
    File {
        path: String,
        file_name: String,
        file_size: u64,
        file_type: String,
        md5: String,
    },
    Link {
        title: String,
        description: String,
        href: String,
        cover_url: String,
        app_name: String,
        app_id: String,
    },
    WeChatVideo {
        url: String,
        publisher_nickname: String,
        publisher_avatar: String,
        description: String,
        cover_url: String,
        duration: u32,
    },
    Merged {
        title: String,
        description: String,
        level: u8,
        messages: Vec<Message>,
    },
    Voip {
        invite_type: i32,
        display_content: String,
        duration: u32,
    },
    Position {
        x: f64,
        y: f64,
        label: String,
        poiname: String,
        scale: i32,
    },
    BusinessCard {
        is_open_im: bool,
        username: String,
        nickname: String,
        alias: String,
        province: String,
        city: String,
        sign: String,
        sex: u8,
        open_im_desc: String,
    },
    Transfer {
        fee_desc: String,
        pay_memo: String,
        receiver_username: String,
        pay_subtype: i32,
    },
    RedEnvelope {
        title: String,
        icon_url: String,
        inner_type: i32,
    },
    FavNote {
        title: String,
        description: String,
        record_item: String,
    },
    System {
        content: String,
    },
    Pat {
        title: String,
        from_username: String,
        patted_username: String,
    },
    Unknown {
        raw_type: i64,
        raw_content: String,
    },
}

impl MessagePayload {
    pub fn to_text(&self) -> String {
        match self {
            Self::Text { content } => content.clone(),
            Self::Quote {
                content,
                quoted_sender,
                quoted_text,
                ..
            } => format!("{content}\n引用：{quoted_sender}: {quoted_text}"),
            Self::Image { .. } => "[图片]".to_string(),
            Self::Video { .. } => "[视频]".to_string(),
            Self::Audio { audio_text, .. } => {
                if audio_text.is_empty() {
                    "[语音]".to_string()
                } else {
                    format!("[语音] {audio_text}")
                }
            }
            Self::Emoji { description, .. } => {
                if description.is_empty() {
                    "[表情]".to_string()
                } else {
                    format!("[表情:{description}]")
                }
            }
            Self::File {
                file_name,
                file_size,
                ..
            } => format!("[文件] {file_name} ({})", format_bytes(*file_size)),
            Self::Link {
                title,
                description,
                href,
                app_name,
                ..
            } => format!(
                "[分享链接]\n标题：{title}\n描述：{description}\n链接: {href}\n应用：{app_name}"
            ),
            Self::WeChatVideo {
                description,
                publisher_nickname,
                ..
            } => format!("[视频号]\n描述: {description}\n发布者: {publisher_nickname}"),
            Self::Merged {
                title,
                description,
                messages,
                level,
            } => {
                let indent = "    ".repeat((*level as usize).max(1));
                let mut out = if title.is_empty() {
                    "[聊天记录]".to_string()
                } else {
                    format!("[聊天记录] {title}")
                };
                if !messages.is_empty() {
                    out.push('\n');
                    for m in messages {
                        if m.str_time.is_empty() {
                            out.push_str(&format!(
                                "{indent}- {}: {}\n",
                                m.display_name,
                                m.to_text()
                            ));
                        } else {
                            out.push_str(&format!(
                                "{indent}- [{}] {}: {}\n",
                                m.str_time,
                                m.display_name,
                                m.to_text()
                            ));
                        }
                    }
                } else if !description.is_empty() {
                    out.push('\n');
                    out.push_str(description);
                }
                out.trim_end().to_string()
            }
            Self::Voip {
                display_content, ..
            } => format!("[音视频通话] {display_content}"),
            Self::Position {
                x,
                y,
                poiname,
                label,
                ..
            } => format!("[位置]\n坐标: ({x},{y})\n名称: {poiname}\n标签: {label}"),
            Self::BusinessCard {
                nickname, alias, ..
            } => format!("[名片] 昵称: {nickname} 微信号: {alias}"),
            Self::Transfer {
                fee_desc,
                pay_memo,
                pay_subtype,
                ..
            } => {
                let status = match pay_subtype {
                    1 => "发起转账",
                    3 => "已收款",
                    4 => "已退还",
                    8 => "发起非实时转账",
                    9 => "非实时转账收款",
                    _ => "转账",
                };
                if pay_memo.is_empty() {
                    format!("[{status}] {fee_desc}")
                } else {
                    format!("[{status}] {fee_desc}\n备注: {pay_memo}")
                }
            }
            Self::RedEnvelope { title, .. } => format!("[红包] {title}"),
            Self::FavNote {
                title, description, ..
            } => format!("[笔记] {title}\n{description}"),
            Self::System { content } => content.clone(),
            Self::Pat { title, .. } => title.clone(),
            Self::Unknown { raw_content, .. } => raw_content.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub local_id: i64,
    pub server_id: i64,
    pub sort_seq: i64,
    pub timestamp: i64,
    pub str_time: String,
    pub msg_type: MessageType,
    pub talker_id: String,
    pub is_sender: bool,
    pub sender_id: String,
    pub display_name: String,
    pub avatar_src: String,
    pub status: i32,
    pub payload: MessagePayload,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub xml_content: String,
}

impl Message {
    pub fn format_timestamp(ts: i64) -> String {
        let dt: Option<DateTime<Local>> = Local.timestamp_opt(ts, 0).single();
        match dt {
            Some(d) => d.format("%Y-%m-%d %H:%M:%S").to_string(),
            None => ts.to_string(),
        }
    }

    pub fn is_chatroom(&self) -> bool {
        self.talker_id.ends_with("@chatroom")
    }

    pub fn to_text(&self) -> String {
        self.payload.to_text()
    }
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.2} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}
