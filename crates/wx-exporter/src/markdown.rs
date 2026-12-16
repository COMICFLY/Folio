use crate::{ExportOptions, ExportedMedia, Exporter, MediaExportContext, sanitize_filename};
use std::fmt::Write as _;
use std::path::PathBuf;
use wx_core::{Contact, Message, Result};

/// Mirrors `exporter.exporter_markdown.MarkdownExporter` with Year / Month / Day headings
/// and optional companion media linking.
pub struct MarkdownExporter;

fn md_link_path(path: &str) -> String {
    path.replace(' ', "%20")
}

impl Exporter for MarkdownExporter {
    fn export(
        &self,
        contact: &Contact,
        messages: &[Message],
        options: &ExportOptions,
    ) -> Result<PathBuf> {
        let base = sanitize_filename(contact.display_name());
        let out_path = options.output_dir.join(format!("{base}.md"));
        let mut media_ctx =
            MediaExportContext::new(&options.output_dir, &base, options, contact.is_open_im());
        media_ctx.prepare_all_parallel(messages, options);
        options.report_progress(messages.len(), messages.len(), 0.90, "正在生成 Markdown 文档…");

        let mut buf = format!("# {} 聊天记录\n\n", contact.display_name());
        let mut last_y = String::new();
        let mut last_m = String::new();
        let mut last_d = String::new();

        for (idx, m) in messages.iter().enumerate() {
            let date_part = m.str_time.split(' ').next().unwrap_or("");
            let mut parts = date_part.split('-');
            let y = parts.next().unwrap_or("");
            let mo = parts.next().unwrap_or("");
            let d = parts.next().unwrap_or("");

            if !y.is_empty() && y != last_y {
                let _ = writeln!(buf, "## {y}年\n");
                last_y = y.to_string();
                last_m.clear();
                last_d.clear();
            }
            if !mo.is_empty() && mo != last_m {
                let _ = writeln!(buf, "### {mo}月\n");
                last_m = mo.to_string();
                last_d.clear();
            }
            if !d.is_empty() && d != last_d {
                let _ = writeln!(buf, "#### {y}-{mo}-{d}\n");
                last_d = d.to_string();
            }

            let body = match media_ctx.resolve_at(idx, m) {
                ExportedMedia::NotMedia => m.to_text(),
                ExportedMedia::Placeholder(ph) => ph,
                ExportedMedia::Image { rel_path, .. } => {
                    format!("![图片]({})", md_link_path(&rel_path))
                }
                ExportedMedia::Video { rel_path, .. } => {
                    format!("[视频]({})", md_link_path(&rel_path))
                }
                ExportedMedia::Audio {
                    rel_path,
                    transcript,
                    ..
                } => {
                    let link = format!("[语音]({})", md_link_path(&rel_path));
                    if transcript.is_empty() {
                        link
                    } else {
                        format!("{link} {transcript}")
                    }
                }
                ExportedMedia::File {
                    rel_path,
                    file_name,
                    ..
                } => {
                    format!("[文件: {file_name}]({})", md_link_path(&rel_path))
                }
                ExportedMedia::Emoji {
                    src, description, ..
                } => {
                    let alt = if description.is_empty() {
                        "表情"
                    } else {
                        description.as_str()
                    };
                    format!("![{alt}]({})", md_link_path(&src))
                }
            };

            let _ = writeln!(
                buf,
                "- **{}** `{}`\n\n  {}\n",
                m.display_name,
                m.str_time,
                body.replace('\n', "\n  ")
            );
        }

        std::fs::write(&out_path, buf)?;
        options.report_progress(messages.len(), messages.len(), 1.0, "导出完成");
        Ok(out_path)
    }
}
