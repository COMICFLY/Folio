use crate::{ExportOptions, ExportedMedia, Exporter, MediaExportContext, sanitize_filename};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;
use wx_core::{Contact, Message, MessageType, Result, WxError};

/// Mirrors `exporter.exporter_html.HtmlExporter`.
///
/// Directly compatible with `_internal/exporter/resources/template.html` when
/// `options.template_html_path` is provided, and falls back to a standalone
/// clean HTML page with embedded media otherwise.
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
        let mut media_ctx =
            MediaExportContext::new(&options.output_dir, &base, options, contact.is_open_im());
        media_ctx.prepare_all_parallel(messages, options);
        options.report_progress(messages.len(), messages.len(), 0.90, "正在生成 HTML 文档…");

        let html = if let Some(tpl_path) = &options.template_html_path
            && tpl_path.exists()
        {
            render_with_memotrace_template(tpl_path, contact, messages, &mut media_ctx)?
        } else {
            render_standalone_html(contact, messages, &mut media_ctx)
        };

        std::fs::write(&out_path, html)?;
        options.report_progress(messages.len(), messages.len(), 1.0, "导出完成");
        Ok(out_path)
    }
}

fn render_with_memotrace_template(
    tpl_path: &PathBuf,
    contact: &Contact,
    messages: &[Message],
    media_ctx: &mut MediaExportContext,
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

        let resolved = media_ctx.resolve_at(i, m);
        let (text, src) = match resolved {
            ExportedMedia::NotMedia => (m.to_text(), String::new()),
            ExportedMedia::Placeholder(ph) => (ph, String::new()),
            ExportedMedia::Image { rel_path, .. } => ("[图片]".to_string(), rel_path),
            ExportedMedia::Video { rel_path, .. } => ("[视频]".to_string(), rel_path),
            ExportedMedia::Audio {
                rel_path,
                transcript,
                ..
            } => {
                let txt = if transcript.is_empty() {
                    "[语音]".to_string()
                } else {
                    format!("[语音] {transcript}")
                };
                (txt, rel_path)
            }
            ExportedMedia::File {
                rel_path,
                file_name,
                ..
            } => (format!("[文件] {file_name}"), rel_path),
            ExportedMedia::Emoji {
                src, description, ..
            } => {
                let txt = if description.is_empty() {
                    "[表情]".to_string()
                } else {
                    format!("[表情:{description}]")
                };
                (txt, src)
            }
        };

        js_msgs.push(json!({
            "id": m.local_id,
            "server_id": m.server_id.to_string(),
            "type": m.msg_type as i64,
            "is_send": if m.is_sender { 1 } else { 0 },
            "timestamp": m.timestamp,
            "str_time": m.str_time,
            "displayname": m.display_name,
            "text": text,
            "src": src,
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

fn render_standalone_html(
    contact: &Contact,
    messages: &[Message],
    media_ctx: &mut MediaExportContext,
) -> String {
    let title = escape_html(contact.display_name());
    let first_day = messages
        .first()
        .map(|m| m.str_time.chars().take(10).collect::<String>())
        .unwrap_or_default();
    let last_day = messages
        .last()
        .map(|m| m.str_time.chars().take(10).collect::<String>())
        .unwrap_or_default();
    let date_span = if first_day.is_empty() {
        String::new()
    } else if first_day == last_day {
        format!(" · {first_day}")
    } else {
        format!(" · {first_day} ~ {last_day}")
    };

    let mut out = format!(
        "<!DOCTYPE html><html lang=\"zh-CN\"><head><meta charset=\"UTF-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>{title}</title>\
         <style>\
         *{{box-sizing:border-box}}\
         body{{font-family:-apple-system,BlinkMacSystemFont,\"Segoe UI\",\"PingFang SC\",\"Microsoft YaHei\",sans-serif;background:#f2f3f5;color:#1f2328;margin:0;padding:0;line-height:1.5}}\
         .page{{max-width:820px;margin:0 auto;padding:24px 18px 48px}}\
         .header{{position:sticky;top:0;z-index:10;background:rgba(242,243,245,.92);backdrop-filter:blur(8px);padding:14px 4px 12px;margin-bottom:16px;border-bottom:1px solid rgba(0,0,0,.07);display:flex;align-items:baseline;justify-content:space-between;gap:12px;flex-wrap:wrap}}\
         .header h1{{margin:0;font-size:20px;font-weight:600;color:#111}}\
         .header .sub{{font-size:12.5px;color:#6e7781}}\
         .chat{{display:flex;flex-direction:column;gap:12px}}\
         .date-sep{{text-align:center;margin:10px 0 4px}}\
         .date-sep span{{display:inline-block;padding:2px 10px;border-radius:999px;background:rgba(0,0,0,.06);color:#666;font-size:12px}}\
         .sys-msg{{text-align:center;margin:4px 0}}\
         .sys-msg span{{display:inline-block;max-width:80%;padding:3px 10px;border-radius:6px;background:rgba(0,0,0,.045);color:#78808a;font-size:12px;word-break:break-word}}\
         .row{{display:flex;width:100%;break-inside:avoid}}\
         .row.me{{justify-content:flex-end}}\
         .row.other{{justify-content:flex-start}}\
         .col{{display:flex;flex-direction:column;max-width:72%;min-width:0}}\
         .row.me .col{{align-items:flex-end}}\
         .row.other .col{{align-items:flex-start}}\
         .meta{{font-size:11.5px;color:#8c959f;margin:0 4px 4px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;max-width:100%}}\
         .bubble{{display:inline-block;width:fit-content;max-width:100%;padding:9px 13px;border-radius:12px;font-size:14.5px;line-height:1.55;word-break:break-word;overflow-wrap:anywhere}}\
         .row.me .bubble{{background:#95ec69;color:#111;border-top-right-radius:4px;box-shadow:0 1px 2px rgba(0,0,0,.05)}}\
         .row.other .bubble{{background:#fff;color:#1f2328;border:1px solid rgba(0,0,0,.06);border-top-left-radius:4px;box-shadow:0 1px 2px rgba(0,0,0,.04)}}\
         .bubble-media{{display:inline-block;max-width:100%;padding:0;background:transparent;border:none;box-shadow:none}}\
         .chat-img{{display:block;max-width:320px;max-height:400px;width:auto;height:auto;border-radius:10px;box-shadow:0 1px 4px rgba(0,0,0,.1);background:#fff}}\
         .chat-emoji{{display:block;max-width:136px;max-height:136px;width:auto;height:auto;border-radius:6px}}\
         .emoji-fallback{{display:inline-block;padding:6px 10px;border-radius:8px;background:rgba(0,0,0,.06);color:#57606a;font-size:13px}}\
         .chat-video{{display:block;max-width:340px;max-height:360px;border-radius:10px;background:#000;box-shadow:0 1px 4px rgba(0,0,0,.12)}}\
         .chat-audio{{display:block;width:260px;max-width:100%;height:34px}}\
         .chat-file{{display:inline-flex;align-items:center;gap:6px;padding:6px 10px;border-radius:8px;background:rgba(0,0,0,.05);color:#0969da;text-decoration:none;font-size:13.5px}}\
         .chat-file:hover{{text-decoration:underline}}\
         .transcript{{font-size:12.5px;color:#444;margin-top:6px;padding-top:5px;border-top:1px solid rgba(0,0,0,.08)}}\
         </style></head><body><div class=\"page\">\
         <div class=\"header\"><h1>{title}</h1><div class=\"sub\">共 {} 条消息{date_span}</div></div>\
         <div class=\"chat\">",
        messages.len(),
    );

    let mut last_rendered_day = String::new();
    for (idx, m) in messages.iter().enumerate() {
        let day: String = m.str_time.chars().take(10).collect();
        if !day.is_empty() && day != last_rendered_day {
            out.push_str(&format!(
                "<div class=\"date-sep\"><span>{}</span></div>",
                escape_html(&day)
            ));
            last_rendered_day = day;
        }

        if matches!(m.msg_type, MessageType::System | MessageType::Pat) {
            let txt = escape_html(&m.to_text());
            if !txt.is_empty() {
                out.push_str(&format!("<div class=\"sys-msg\"><span>{txt}</span></div>"));
            }
            continue;
        }

        let row_cls = if m.is_sender { "row me" } else { "row other" };
        let short_time = m
            .str_time
            .split_once(' ')
            .map(|(_, t)| t)
            .unwrap_or(&m.str_time);
        let (is_frameless_media, body_html) = match media_ctx.resolve_at(idx, m) {
            ExportedMedia::NotMedia => (false, escape_html(&m.to_text()).replace('\n', "<br>")),
            ExportedMedia::Placeholder(ph) => (false, escape_html(&ph).replace('\n', "<br>")),
            ExportedMedia::Image { rel_path, .. } => {
                let esc = escape_html(&rel_path);
                (
                    true,
                    format!(
                        "<a href=\"{esc}\" target=\"_blank\"><img class=\"chat-img\" src=\"{esc}\" loading=\"lazy\" alt=\"[图片]\"></a>"
                    ),
                )
            }
            ExportedMedia::Video {
                rel_path,
                thumb_rel,
                ..
            } => {
                let esc = escape_html(&rel_path);
                let poster = thumb_rel
                    .map(|t| format!(" poster=\"{}\"", escape_html(&t)))
                    .unwrap_or_default();
                (
                    true,
                    format!(
                        "<video class=\"chat-video\" controls preload=\"metadata\"{poster}><source src=\"{esc}\"></video>"
                    ),
                )
            }
            ExportedMedia::Audio {
                rel_path,
                transcript,
                ..
            } => {
                let esc = escape_html(&rel_path);
                let mut h = format!(
                    "<audio class=\"chat-audio\" controls preload=\"none\" src=\"{esc}\"></audio>"
                );
                if !transcript.is_empty() {
                    h.push_str(&format!(
                        "<div class=\"transcript\">{}</div>",
                        escape_html(&transcript)
                    ));
                }
                (false, h)
            }
            ExportedMedia::File {
                rel_path,
                file_name,
                file_size,
                ..
            } => {
                let esc = escape_html(&rel_path);
                (
                    false,
                    format!(
                        "<a class=\"chat-file\" href=\"{esc}\" download>📎 {} ({})</a>",
                        escape_html(&file_name),
                        format_bytes(file_size)
                    ),
                )
            }
            ExportedMedia::Emoji {
                src, description, ..
            } => {
                let esc = escape_html(&src);
                let alt = if description.is_empty() {
                    "[表情]".to_string()
                } else {
                    format!("[表情:{}]", escape_html(&description))
                };
                (
                    true,
                    format!(
                        "<img class=\"chat-emoji\" src=\"{esc}\" referrerpolicy=\"no-referrer\" loading=\"lazy\" alt=\"{alt}\" onerror=\"var s=document.createElement('span');s.className='emoji-fallback';s.textContent=this.alt;this.replaceWith(s);\">"
                    ),
                )
            }
        };
        let bubble_cls = if is_frameless_media {
            "bubble-media"
        } else {
            "bubble"
        };
        let meta_html = if m.display_name.is_empty() {
            escape_html(short_time)
        } else if m.is_sender {
            format!(
                "{} · {}",
                escape_html(short_time),
                escape_html(&m.display_name)
            )
        } else {
            format!(
                "{} · {}",
                escape_html(&m.display_name),
                escape_html(short_time)
            )
        };
        out.push_str(&format!(
            "<div class=\"{row_cls}\"><div class=\"col\"><div class=\"meta\">{meta_html}</div><div class=\"{bubble_cls}\">{body_html}</div></div></div>",
        ));
    }
    out.push_str("</div></div></body></html>");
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
