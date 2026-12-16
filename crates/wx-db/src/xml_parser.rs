//! XML & rich-payload parser for all 18 WeChat message types
//! (mirrors `wxManager.parser.{wechat_v3, wechat_v4, link_parser, file_parser, emoji_parser, audio_parser}`).

use quick_xml::Reader;
use quick_xml::events::Event;
use wx_core::{Message, MessagePayload, MessageType};

pub fn extract_tag_text(xml: &str, tag_name: &str) -> Option<String> {
    let mut reader = Reader::from_str(xml);
    let mut in_target = false;
    let mut acc = String::new();
    let mut found = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => {
                if e.name().as_ref() == tag_name {
                    in_target = true;
                    found = true;
                }
            }
            Ok(Event::Text(e)) if in_target => {
                acc.push_str(&e.into_inner());
            }
            Ok(Event::GeneralRef(e)) if in_target => {
                let raw = e.into_inner();
                let decoded = match raw.as_ref() {
                    "lt" => "<",
                    "gt" => ">",
                    "amp" => "&",
                    "quot" => "\"",
                    "apos" => "'",
                    other => {
                        if let Some(hex_s) = other.strip_prefix("#x")
                            && let Ok(code) = u32::from_str_radix(hex_s, 16)
                            && let Some(ch) = char::from_u32(code)
                        {
                            acc.push(ch);
                            continue;
                        }
                        if let Some(dec_s) = other.strip_prefix('#')
                            && let Ok(code) = dec_s.parse::<u32>()
                            && let Some(ch) = char::from_u32(code)
                        {
                            acc.push(ch);
                            continue;
                        }
                        ""
                    }
                };
                acc.push_str(decoded);
            }
            Ok(Event::CData(e)) if in_target => {
                acc.push_str(&e.into_inner());
            }
            Ok(Event::End(ref e)) => {
                if e.name().as_ref() == tag_name && in_target {
                    return Some(acc.trim().to_string());
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    if found {
        Some(acc.trim().to_string())
    } else {
        None
    }
}

pub fn extract_attr(xml: &str, tag_name: &str, attr_name: &str) -> Option<String> {
    let mut reader = Reader::from_str(xml);
    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                if e.name().as_ref() == tag_name {
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref() == attr_name {
                            return Some(unescape_xml_entities(&attr.value));
                        }
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    None
}

/// Strip simple XML/HTML tags (used for system messages like `<revokemsg>` / `<_wc_custom_link_>`).
pub fn strip_xml_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.trim().to_string()
}

/// Extract raw inner content between `<tag>` and `</tag>` (preserving nested tags or CDATA).
fn extract_raw_tag_inner<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open_prefix = format!("<{tag}");
    let start_open = xml.find(&open_prefix)?;
    let after_open = &xml[start_open + open_prefix.len()..];
    let gt = after_open.find('>')?;
    let body_start = &after_open[gt + 1..];
    let close_tag = format!("</{tag}>");
    let end = body_start.rfind(&close_tag)?;
    Some(body_start[..end].trim())
}

fn unescape_xml_entities(input: &str) -> String {
    let mut s = input.trim().to_string();
    if let Some(stripped) = s.strip_prefix("<![CDATA[")
        && let Some(inner) = stripped.strip_suffix("]]>")
    {
        s = inner.to_string();
    }
    // Unescape up to 2 passes so both single- and double-escaped `&amp;lt;dataitem` decode cleanly
    for _ in 0..2 {
        if !s.contains("&lt;") && !s.contains("&amp;") && !s.contains("&quot;") {
            break;
        }
        s = s
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'");
    }
    s
}

/// Parse `<dataitem>` children inside a merged-forward `<recorditem>` XML payload.
fn parse_merged_items(xml: &str, level: u8) -> Vec<Message> {
    let raw_inner = extract_raw_tag_inner(xml, "recorditem")
        .map(|s| s.to_string())
        .or_else(|| extract_tag_text(xml, "recorditem"))
        .unwrap_or_else(|| xml.to_string());
    let unescaped = unescape_xml_entities(&raw_inner);

    let mut items = Vec::new();
    let mut cursor = unescaped.as_str();
    let mut idx = 0i64;
    while let Some(start) = cursor.find("<dataitem") {
        let rest = &cursor[start..];
        let Some(end_rel) = rest.find("</dataitem>") else {
            break;
        };
        let chunk = &rest[..end_rel + "</dataitem>".len()];
        cursor = &rest[end_rel + "</dataitem>".len()..];

        let dtype = extract_attr(chunk, "dataitem", "datatype")
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(1);
        let sender = extract_tag_text(chunk, "sourcename").unwrap_or_default();
        let time_str = extract_tag_text(chunk, "sourcetime").unwrap_or_default();
        let desc = clean_xml_field(extract_tag_text(chunk, "datadesc").unwrap_or_default());
        let title = clean_xml_field(extract_tag_text(chunk, "datatitle").unwrap_or_default());

        let (mtype, payload) = match dtype {
            1 => (MessageType::Text, MessagePayload::Text { content: desc }),
            2 => (
                MessageType::Image,
                MessagePayload::Image {
                    path: String::new(),
                    thumb_path: String::new(),
                    md5: extract_tag_text(chunk, "fullmd5").unwrap_or_default(),
                },
            ),
            3 => (
                MessageType::Audio,
                MessagePayload::Audio {
                    path: String::new(),
                    duration: extract_tag_text(chunk, "duration")
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(0),
                    audio_text: desc,
                },
            ),
            4 => (
                MessageType::Video,
                MessagePayload::Video {
                    path: String::new(),
                    thumb_path: String::new(),
                    duration: extract_tag_text(chunk, "duration")
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(0),
                    raw_md5: extract_tag_text(chunk, "fullmd5").unwrap_or_default(),
                },
            ),
            5 => (
                MessageType::LinkMessage,
                MessagePayload::Link {
                    title,
                    description: desc,
                    href: extract_tag_text(chunk, "link").unwrap_or_default(),
                    app_name: extract_tag_text(chunk, "appname").unwrap_or_default(),
                    app_id: String::new(),
                    cover_url: String::new(),
                },
            ),
            6 => (
                MessageType::Position,
                MessagePayload::Position {
                    x: 0.0,
                    y: 0.0,
                    poiname: if title.is_empty() { "位置".into() } else { title },
                    label: desc,
                    scale: 0,
                },
            ),
            8 => (
                MessageType::File,
                MessagePayload::File {
                    path: String::new(),
                    file_name: if title.is_empty() { desc } else { title },
                    file_size: extract_tag_text(chunk, "datasize")
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(0),
                    file_type: extract_tag_text(chunk, "datafmt").unwrap_or_default(),
                    md5: extract_tag_text(chunk, "fullmd5").unwrap_or_default(),
                },
            ),
            17 if level < 3 => (
                MessageType::MergedMessages,
                MessagePayload::Merged {
                    title,
                    description: desc,
                    level: level + 1,
                    messages: parse_merged_items(chunk, level + 1),
                },
            ),
            19 => (
                MessageType::LinkMessage,
                MessagePayload::Link {
                    title: if title.is_empty() { "[小程序]".into() } else { title },
                    description: desc,
                    href: String::new(),
                    app_name: "小程序".into(),
                    app_id: String::new(),
                    cover_url: String::new(),
                },
            ),
            22 => (
                MessageType::WeChatVideo,
                MessagePayload::WeChatVideo {
                    url: String::new(),
                    publisher_nickname: title,
                    publisher_avatar: String::new(),
                    description: desc,
                    cover_url: String::new(),
                    duration: 0,
                },
            ),
            _ => (
                MessageType::Text,
                MessagePayload::Text {
                    content: if !desc.is_empty() {
                        desc
                    } else if !title.is_empty() {
                        title
                    } else {
                        "[聊天记录项]".into()
                    },
                },
            ),
        };

        idx += 1;
        items.push(Message {
            local_id: idx,
            server_id: 0,
            sort_seq: idx,
            timestamp: 0,
            str_time: time_str,
            msg_type: mtype,
            talker_id: String::new(),
            is_sender: false,
            sender_id: sender.clone(),
            display_name: sender,
            avatar_src: String::new(),
            status: 0,
            payload,
            xml_content: String::new(),
        });
    }
    items
}

/// Strip leading `wxid_xxx:\n` group-chat sender prefix when followed by XML.
fn strip_sender_prefix_if_xml(s: &str) -> &str {
    let trimmed = s.trim();
    if let Some((prefix, rest)) = trimmed.split_once(":\n")
        && prefix.len() < 64
        && !prefix.contains('<')
        && !prefix.contains('\n')
    {
        let r = rest.trim_start();
        if r.starts_with('<') {
            return r;
        }
    }
    trimmed
}

/// Ensure a parsed text field never dumps raw WeChat XML tags into UI previews.
fn clean_xml_field(raw: String) -> String {
    let stripped_prefix = strip_sender_prefix_if_xml(&raw);
    if stripped_prefix.starts_with("<?xml")
        || stripped_prefix.starts_with("<msg")
        || stripped_prefix.starts_with("<appmsg")
        || stripped_prefix.contains("<appmsg")
        || stripped_prefix.contains("<_wc_")
        || stripped_prefix.contains("<revokemsg")
    {
        if let Some(t) = extract_tag_text(stripped_prefix, "title").filter(|t| !t.is_empty()) {
            return strip_xml_tags(&t);
        }
        if let Some(d) = extract_tag_text(stripped_prefix, "des").filter(|t| !t.is_empty()) {
            return strip_xml_tags(&d);
        }
        return strip_xml_tags(stripped_prefix);
    }
    raw
}

/// Summarize a quoted `<refermsg><content>` so nested XML (image/card/emoji) never dumps raw tags.
fn summarize_quoted_content(raw: &str, refer_type: i64) -> String {
    let trimmed = strip_sender_prefix_if_xml(raw);
    if trimmed.is_empty() {
        return match refer_type {
            3 => "[图片]".into(),
            34 => "[语音]".into(),
            43 => "[视频]".into(),
            47 => "[表情]".into(),
            _ => String::new(),
        };
    }
    if trimmed.starts_with('<')
        || trimmed.contains("<msg>")
        || trimmed.contains("<msg ")
        || trimmed.contains("<appmsg")
    {
        if let Some(t) = extract_tag_text(trimmed, "title")
            && !t.is_empty()
        {
            let clean = strip_xml_tags(&t);
            if !clean.is_empty() {
                return clean;
            }
        }
        return match refer_type {
            3 => "[图片]".into(),
            34 => "[语音]".into(),
            43 => "[视频]".into(),
            47 => "[表情]".into(),
            49 => "[分享卡片]".into(),
            _ => {
                let s = strip_xml_tags(trimmed);
                if s.is_empty() { "[富媒体消息]".into() } else { s }
            }
        };
    }
    trimmed.to_string()
}

/// Build strongly-typed `MessagePayload` across all 18 WeChat message categories.
pub fn build_payload(msg_type: MessageType, raw_type: i64, content: &str) -> MessagePayload {
    let content = strip_sender_prefix_if_xml(content);
    match msg_type {
        MessageType::Text => {
            // Handle Type=49 text-like cards (group notice 87, solitaire 53, note 1) and any accidental XML cleanly
            if (raw_type == 49 && content.contains("<appmsg"))
                || content.starts_with("<?xml")
                || content.starts_with("<msg>")
                || content.starts_with("<msg ")
            {
                let text = extract_tag_text(content, "textannouncement")
                    .or_else(|| extract_tag_text(content, "title"))
                    .or_else(|| extract_tag_text(content, "des"))
                    .map(|s| strip_xml_tags(&s))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| strip_xml_tags(content));
                MessagePayload::Text { content: text }
            } else {
                MessagePayload::Text {
                    content: content.to_string(),
                }
            }
        }
        MessageType::System => MessagePayload::System {
            content: if content.contains('<') {
                let extracted = extract_tag_text(content, "replacemsg")
                    .or_else(|| extract_tag_text(content, "title"))
                    .unwrap_or_else(|| strip_xml_tags(content));
                strip_xml_tags(&extracted)
            } else {
                content.to_string()
            },
        },
        MessageType::Pat => MessagePayload::Pat {
            title: {
                let raw = extract_tag_text(content, "template")
                    .or_else(|| extract_tag_text(content, "replacemsg"))
                    .unwrap_or_else(|| strip_xml_tags(content));
                strip_xml_tags(&raw)
            },
            from_username: extract_tag_text(content, "fromusername").unwrap_or_default(),
            patted_username: extract_tag_text(content, "pattedusername").unwrap_or_default(),
        },
        MessageType::Image => MessagePayload::Image {
            path: String::new(),
            thumb_path: String::new(),
            md5: extract_attr(content, "img", "md5").unwrap_or_default(),
        },
        MessageType::Video => MessagePayload::Video {
            path: String::new(),
            thumb_path: String::new(),
            duration: extract_attr(content, "videomsg", "playlength")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
            raw_md5: extract_attr(content, "videomsg", "md5").unwrap_or_default(),
        },
        MessageType::Audio => MessagePayload::Audio {
            path: String::new(),
            duration: extract_attr(content, "voicemsg", "voicelength")
                .and_then(|v| v.parse::<u32>().ok())
                .map(|ms| ms / 1000)
                .unwrap_or(0),
            audio_text: String::new(),
        },
        MessageType::Emoji => MessagePayload::Emoji {
            url: extract_attr(content, "emoji", "cdnurl")
                .filter(|s| !s.is_empty())
                .or_else(|| extract_attr(content, "emoji", "externurl"))
                .unwrap_or_default(),
            thumb_url: extract_attr(content, "emoji", "thumburl").unwrap_or_default(),
            md5: extract_attr(content, "emoji", "md5").unwrap_or_default(),
            description: extract_tag_text(content, "title").unwrap_or_default(),
        },
        MessageType::File => MessagePayload::File {
            path: String::new(),
            file_name: extract_tag_text(content, "title").unwrap_or_default(),
            file_size: extract_tag_text(content, "totallen")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0),
            file_type: extract_tag_text(content, "fileext").unwrap_or_default(),
            md5: extract_tag_text(content, "md5").unwrap_or_default(),
        },
        MessageType::LinkMessage => MessagePayload::Link {
            title: clean_xml_field(
                extract_tag_text(content, "title")
                    .filter(|s| !s.is_empty())
                    .or_else(|| extract_tag_text(content, "sourcedisplayname"))
                    .unwrap_or_else(|| "分享卡片".to_string()),
            ),
            description: clean_xml_field(extract_tag_text(content, "des").unwrap_or_default()),
            href: extract_tag_text(content, "url")
                .filter(|s| !s.is_empty())
                .or_else(|| extract_tag_text(content, "pagepath"))
                .unwrap_or_default(),
            cover_url: extract_tag_text(content, "thumburl").unwrap_or_default(),
            app_name: clean_xml_field(
                extract_tag_text(content, "sourcedisplayname")
                    .filter(|s| !s.is_empty())
                    .or_else(|| extract_tag_text(content, "appname"))
                    .unwrap_or_default(),
            ),
            app_id: extract_attr(content, "appmsg", "appid").unwrap_or_default(),
        },
        MessageType::WeChatVideo => MessagePayload::WeChatVideo {
            url: extract_tag_text(content, "url").unwrap_or_default(),
            publisher_nickname: clean_xml_field(
                extract_tag_text(content, "nickname")
                    .filter(|s| !s.is_empty())
                    .or_else(|| extract_tag_text(content, "sourcedisplayname"))
                    .unwrap_or_default(),
            ),
            publisher_avatar: extract_tag_text(content, "avatar").unwrap_or_default(),
            description: clean_xml_field(
                extract_tag_text(content, "desc")
                    .filter(|s| !s.is_empty())
                    .or_else(|| extract_tag_text(content, "title"))
                    .unwrap_or_default(),
            ),
            cover_url: extract_tag_text(content, "thumbUrl")
                .or_else(|| extract_tag_text(content, "coverUrl"))
                .unwrap_or_default(),
            duration: extract_tag_text(content, "videoPlayDuration")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0),
        },
        MessageType::MergedMessages => MessagePayload::Merged {
            title: clean_xml_field(extract_tag_text(content, "title").unwrap_or_default()),
            description: clean_xml_field(extract_tag_text(content, "des").unwrap_or_default()),
            level: 1,
            messages: parse_merged_items(content, 1),
        },
        MessageType::Quote => {
            let refer_block = content
                .find("<refermsg>")
                .and_then(|s| content[s..].find("</refermsg>").map(|e| &content[s..s + e + 11]))
                .unwrap_or(content);
            let refer_type = extract_tag_text(refer_block, "type")
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(1);
            let raw_q = extract_tag_text(refer_block, "content").unwrap_or_default();
            MessagePayload::Quote {
                content: clean_xml_field(extract_tag_text(content, "title").unwrap_or_default()),
                quoted_server_id: extract_tag_text(refer_block, "svrid")
                    .and_then(|s| s.parse().ok()),
                quoted_sender: extract_tag_text(refer_block, "displayname").unwrap_or_default(),
                quoted_text: summarize_quoted_content(&raw_q, refer_type),
            }
        }
        MessageType::Voip => MessagePayload::Voip {
            invite_type: extract_tag_text(content, "roomtype")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0),
            display_content: extract_tag_text(content, "content")
                .map(|s| strip_xml_tags(&s))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "音视频通话".into()),
            duration: extract_tag_text(content, "duration")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0),
        },
        MessageType::BusinessCard | MessageType::OpenImBCard => MessagePayload::BusinessCard {
            is_open_im: msg_type == MessageType::OpenImBCard,
            username: extract_attr(content, "msg", "username").unwrap_or_default(),
            nickname: extract_attr(content, "msg", "nickname").unwrap_or_default(),
            alias: extract_attr(content, "msg", "alias").unwrap_or_default(),
            province: extract_attr(content, "msg", "province").unwrap_or_default(),
            city: extract_attr(content, "msg", "city").unwrap_or_default(),
            sign: extract_attr(content, "msg", "sign").unwrap_or_default(),
            sex: extract_attr(content, "msg", "sex")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0),
            open_im_desc: extract_attr(content, "msg", "openimdesc").unwrap_or_default(),
        },
        MessageType::Transfer => MessagePayload::Transfer {
            fee_desc: extract_tag_text(content, "feedesc").unwrap_or_default(),
            pay_memo: extract_tag_text(content, "pay_memo").unwrap_or_default(),
            receiver_username: extract_tag_text(content, "receiver_username").unwrap_or_default(),
            pay_subtype: extract_tag_text(content, "paysubtype")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0),
        },
        MessageType::RedEnvelope => MessagePayload::RedEnvelope {
            title: extract_tag_text(content, "sendertitle")
                .or_else(|| extract_tag_text(content, "receivertitle"))
                .unwrap_or_else(|| "恭喜发财，大吉大利".to_string()),
            icon_url: extract_tag_text(content, "iconurl").unwrap_or_default(),
            inner_type: extract_tag_text(content, "innertype")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0),
        },
        MessageType::FavNote => MessagePayload::FavNote {
            title: clean_xml_field(extract_tag_text(content, "title").unwrap_or_default()),
            description: clean_xml_field(extract_tag_text(content, "des").unwrap_or_default()),
            record_item: extract_tag_text(content, "recorditem").unwrap_or_default(),
        },
        MessageType::Position => MessagePayload::Position {
            x: extract_attr(content, "location", "x")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0.0),
            y: extract_attr(content, "location", "y")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0.0),
            label: extract_attr(content, "location", "label").unwrap_or_default(),
            poiname: extract_attr(content, "location", "poiname").unwrap_or_default(),
            scale: extract_attr(content, "location", "scale")
                .and_then(|s| s.parse().ok())
                .unwrap_or(15),
        },
        MessageType::Unknown => {
            let fallback = if content.contains('<') {
                extract_tag_text(content, "title")
                    .or_else(|| extract_tag_text(content, "des"))
                    .unwrap_or_else(|| format!("[不支持的消息类型 #{raw_type}]"))
            } else if content.is_empty() {
                format!("[消息类型 #{raw_type}]")
            } else {
                content.to_string()
            };
            MessagePayload::Unknown {
                raw_type,
                raw_content: fallback,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_appmsg_title_and_merged() {
        let xml = r#"<msg><appmsg appid="wx123"><title>Rust Refactor</title><des>MemoTrace</des></appmsg></msg>"#;
        assert_eq!(extract_tag_text(xml, "title").as_deref(), Some("Rust Refactor"));
        assert_eq!(extract_attr(xml, "appmsg", "appid").as_deref(), Some("wx123"));

        let merged_xml = r#"<msg><appmsg><title>Chat History</title><recorditem>&lt;recordinfo&gt;&lt;datalist&gt;&lt;dataitem datatype="1"&gt;&lt;sourcename&gt;Alice&lt;/sourcename&gt;&lt;sourcetime&gt;12:00&lt;/sourcetime&gt;&lt;datadesc&gt;Hello&lt;/datadesc&gt;&lt;/dataitem&gt;&lt;/datalist&gt;&lt;/recordinfo&gt;</recorditem></appmsg></msg>"#;
        let payload = build_payload(MessageType::MergedMessages, 49, merged_xml);
        if let MessagePayload::Merged { messages, .. } = payload {
            assert_eq!(messages.len(), 1);
            assert_eq!(messages[0].display_name, "Alice");
            assert_eq!(messages[0].to_text(), "Hello");
        } else {
            panic!("expected merged payload");
        }
    }
}
