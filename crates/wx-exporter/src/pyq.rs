//! WeChat Moments (朋友圈 / PYQ) exporter (mirrors `exporter.exporter_pyq.PYQExporter`).

use crate::pdf::html_file_to_pdf;
use std::path::{Path, PathBuf};
use wx_core::{MomentFeed, Result, WxError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PyqFormat {
    Json,
    Html,
    Pdf,
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn export_moments(
    feeds: &[MomentFeed],
    output_dir: impl AsRef<Path>,
    format: PyqFormat,
) -> Result<PathBuf> {
    let output_dir = output_dir.as_ref();
    std::fs::create_dir_all(output_dir)?;

    match format {
        PyqFormat::Json => {
            let p = output_dir.join("moments.json");
            let json = serde_json::to_string_pretty(feeds)
                .map_err(|e| WxError::Export(e.to_string()))?;
            std::fs::write(&p, json)?;
            Ok(p)
        }
        PyqFormat::Html | PyqFormat::Pdf => {
            let html_path = output_dir.join("moments.html");
            let mut out = String::from(
                "<!DOCTYPE html><html lang=\"zh-CN\"><head><meta charset=\"UTF-8\">\
                 <title>朋友圈导出</title><style>\
                 body{font-family:system-ui,sans-serif;background:#f4f5f7;max-width:720px;margin:0 auto;padding:24px}\
                 .card{background:#fff;border-radius:12px;padding:16px 20px;margin-bottom:16px;box-shadow:0 1px 4px rgba(0,0,0,.06)}\
                 .author{font-weight:600;color:#576b95;margin-bottom:6px}\
                 .time{font-size:12px;color:#888;margin-top:8px}\
                 .grid{display:grid;grid-template-columns:repeat(3,1fr);gap:8px;margin-top:10px}\
                 .grid img{width:100%;border-radius:6px;object-fit:cover;aspect-ratio:1/1}\
                 </style></head><body><h1>朋友圈记录</h1>",
            );
            for f in feeds {
                out.push_str("<div class=\"card\">");
                out.push_str(&format!("<div class=\"author\">{}</div>", escape_html(&f.nickname)));
                if !f.content.is_empty() {
                    out.push_str(&format!(
                        "<div>{}</div>",
                        escape_html(&f.content).replace('\n', "<br>")
                    ));
                }
                if !f.media_urls.is_empty() {
                    out.push_str("<div class=\"grid\">");
                    for url in &f.media_urls {
                        out.push_str(&format!("<img src=\"{}\" loading=\"lazy\"/>", escape_html(url)));
                    }
                    out.push_str("</div>");
                }
                if let (Some(t), Some(u)) = (&f.link_title, &f.link_url) {
                    out.push_str(&format!(
                        "<p><a href=\"{}\" target=\"_blank\">{}</a></p>",
                        escape_html(u),
                        escape_html(t)
                    ));
                }
                out.push_str(&format!(
                    "<div class=\"time\">{}{}</div></div>",
                    escape_html(&f.str_time),
                    f.location
                        .as_deref()
                        .map(|l| format!(" · {}", escape_html(l)))
                        .unwrap_or_default()
                ));
            }
            out.push_str("</body></html>");
            std::fs::write(&html_path, out)?;

            if format == PyqFormat::Pdf {
                let pdf_path = output_dir.join("moments.pdf");
                if html_file_to_pdf(&html_path, &pdf_path) {
                    return Ok(pdf_path);
                }
            }
            Ok(html_path)
        }
    }
}
