use crate::{ExportOptions, Exporter, sanitize_filename};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;
use wx_core::{Contact, Message, MessageType, Result, WxError};

/// Mirrors `exporter.exporter_html.HtmlExporter`.
///
/// Directly compatible with `_internal/exporter/resources/template.html` when
/// `options.template_html_path` is provided, and falls back to a standalone
/// clean HTML page otherwise.
pub struct HtmlExporter;

impl Exporter for HtmlExporter {
    fn export(
        &self,
        contact: &Contact,
        messages: &[Message],
        options: &ExportOptions,
    ) -> Result<PathBuf> {
        let base = sanitize_filename(contact.display_name());
        let out_path = options.output_dir.join(format!("{base}.html"));

        let html = if let Some(tpl_path) = &options.template_html_path
            && tpl_path.exists()
        {
            render_with_memotrace_template(tpl_path, contact, messages)?
        } else {
            render_standalone_html(contact, messages)
        };

        std::fs::write(&out_path, html)?;
        Ok(out_path)
    }
}

fn render_with_memotrace_template(
    tpl_path: &PathBuf,
    contact: &Contact,
    messages: &[Message],
) -> Result<String> {
    let mut tpl = std::fs::read_to_string(tpl_path)?;

    let mut js_msgs = Vec::with_capacity(messages.len());
    let mut all_idx = Vec::with_capacity(messages.len());
    let mut img_idx = Vec::new();
    let mut file_idx = Vec::new();
    let mut link_idx = Vec::new();
    let mut transfer_idx = Vec::new();
    let mut video_num_idx = Vec::new();
    let mut date_map: BTreeMap<String, usize> = BTreeMap::new();

    for (i, m) in messages.iter().enumerate() {
        all_idx.push(i);
        match m.msg_type {
            MessageType::Image => img_idx.push(i),
            MessageType::File => file_idx.push(i),
            MessageType::LinkMessage => link_idx.push(i),
            MessageType::Transfer => transfer_idx.push(i),
            MessageType::WeChatVideo => video_num_idx.push(i),
            _ => {}
        }
        let day = m.str_time.chars().take(10).collect::<String>();
        date_map.entry(day).or_insert(i);

        js_msgs.push(json!({
            "id": m.local_id,
            "server_id": m.server_id.to_string(),
            "type": m.msg_type as i64,
            "is_send": if m.is_sender { 1 } else { 0 },
            "timestamp": m.timestamp,
            "str_time": m.str_time,
            "displayname": m.display_name,
            "text": m.to_text(),
        }));
    }

    let to_js = |v: &serde_json::Value| {
        serde_json::to_string(v).map_err(|e| WxError::Export(e.to_string()))
    };

    tpl = tpl.replace("{{wxid}}", &to_js(&json!(contact.wxid))?);
    tpl = tpl.replace("{{avatarPaths}}", "{}");
    tpl = tpl.replace("{{avatarUrls}}", "{}");
    tpl = tpl.replace("/*注意看这是分割线*/", &to_js(&json!(js_msgs))?);
    tpl = tpl.replace("{{timelineData}}", "[]");
    tpl = tpl.replace("{{PageTimeline}}", "{}");
    tpl = tpl.replace("{{server_id_Page}}", "{}");
    tpl = tpl.replace("{{server_id_Idx}}", "{}");
    tpl = tpl.replace("{{dateDataMap}}", &to_js(&json!(date_map))?);
    tpl = tpl.replace("{{AllIndex}}", &to_js(&json!(all_idx))?);
    tpl = tpl.replace("{{ImageIndex}}", &to_js(&json!(img_idx))?);
    tpl = tpl.replace("{{FileIndex}}", &to_js(&json!(file_idx))?);
    tpl = tpl.replace("{{LinkIndex}}", &to_js(&json!(link_idx))?);
    tpl = tpl.replace("{{MusicIndex}}", "[]");
    tpl = tpl.replace("{{TransferIndex}}", &to_js(&json!(transfer_idx))?);
    tpl = tpl.replace("{{MiniProgramIndex}}", "[]");
    tpl = tpl.replace("{{VideoNumberIndex}}", &to_js(&json!(video_num_idx))?);
    Ok(tpl)
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn render_standalone_html(contact: &Contact, messages: &[Message]) -> String {
    let mut out = format!(
        "<!DOCTYPE html><html lang=\"zh-CN\"><head><meta charset=\"UTF-8\">\
         <title>{}</title>\
         <style>body{{font-family:system-ui,sans-serif;background:#f5f5f5;max-width:860px;margin:0 auto;padding:24px}}\
         .msg{{margin:10px 0;padding:10px 14px;border-radius:10px;background:#fff;box-shadow:0 1px 2px rgba(0,0,0,.06)}}\
         .me{{background:#95ec69;margin-left:auto;max-width:75%}}.other{{max-width:75%}}\
         .meta{{font-size:12px;color:#666;margin-bottom:4px}}</style></head><body><h1>{}</h1>",
        escape_html(contact.display_name()),
        escape_html(contact.display_name()),
    );
    for m in messages {
        let cls = if m.is_sender { "msg me" } else { "msg other" };
        out.push_str(&format!(
            "<div class=\"{cls}\"><div class=\"meta\">{} · {}</div><div>{}</div></div>",
            escape_html(&m.display_name),
            escape_html(&m.str_time),
            escape_html(&m.to_text()).replace('\n', "<br>")
        ));
    }
    out.push_str("</body></html>");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ExportFormat, export_messages};
    use wx_core::MessagePayload;

    #[test]
    fn exports_all_text_and_html_formats() {
        let dir = std::env::temp_dir().join(format!("memotrace_exp_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let contact = Contact {
            wxid: "wxid_alice".into(),
            nickname: "Alice".into(),
            ..Contact::default()
        };
        let msgs = vec![Message {
            local_id: 1,
            server_id: 100,
            sort_seq: 1,
            timestamp: 1700000000,
            str_time: "2023-11-15 06:13:20".into(),
            msg_type: MessageType::Text,
            talker_id: "wxid_alice".into(),
            is_sender: false,
            sender_id: "wxid_alice".into(),
            display_name: "Alice".into(),
            avatar_src: String::new(),
            status: 0,
            payload: MessagePayload::Text {
                content: "Hello, Rust MemoTrace!".into(),
            },
            xml_content: String::new(),
        }];
        let opts = ExportOptions {
            output_dir: dir.clone(),
            ..ExportOptions::default()
        };

        for fmt in [
            ExportFormat::Txt,
            ExportFormat::AiTxt,
            ExportFormat::Csv,
            ExportFormat::Markdown,
            ExportFormat::Json,
            ExportFormat::Html,
            ExportFormat::Xlsx,
            ExportFormat::Docx,
        ] {
            let p = export_messages(fmt, &contact, &msgs, &opts).unwrap();
            assert!(p.exists(), "expected {} to exist", p.display());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
