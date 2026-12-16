//! PDF exporter mirroring `exporter.exporter_pdf.PdfExporter` + `app.output.web2pdf`.
//!
//! Renders print-ready HTML and invokes headless Microsoft Edge or Google Chrome
//! (`--headless --print-to-pdf`) when installed on the host, avoiding a 150 MB QtWebEngine runtime.

use crate::{ExportOptions, Exporter, html::HtmlExporter, sanitize_filename};
use std::path::{Path, PathBuf};
use std::process::Command;
use wx_core::{Contact, Message, Result};

pub struct PdfExporter;

/// Locate Edge or Chrome executable on Windows/macOS/Linux for headless PDF printing.
pub fn find_headless_browser() -> Option<PathBuf> {
    let candidates: &[&str] = if cfg!(windows) {
        &[
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        ]
    } else if cfg!(target_os = "macos") {
        &[
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        ]
    } else {
        &["google-chrome", "chromium", "chromium-browser", "microsoft-edge"]
    };

    for c in candidates {
        let p = PathBuf::from(c);
        if p.exists() {
            return Some(p);
        }
    }
    None
}

pub fn html_file_to_pdf(html_path: &Path, pdf_path: &Path) -> bool {
    let Some(browser) = find_headless_browser() else {
        return false;
    };
    let abs_html = std::fs::canonicalize(html_path).unwrap_or_else(|_| html_path.to_path_buf());
    let file_url = format!(
        "file:///{}",
        abs_html
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .replace('\\', "/")
    );
    let pdf_arg = format!("--print-to-pdf={}", pdf_path.display());
    let mut cmd = Command::new(browser);
    cmd.args([
        "--headless=new",
        "--disable-gpu",
        "--allow-file-access-from-files",
        "--no-pdf-header-footer",
        &pdf_arg,
        &file_url,
    ]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd.status().is_ok_and(|s| s.success()) && pdf_path.exists()
}

impl Exporter for PdfExporter {
    fn export(
        &self,
        contact: &Contact,
        messages: &[Message],
        options: &ExportOptions,
    ) -> Result<PathBuf> {
        let base = sanitize_filename(contact.display_name());
        let pdf_path = options.output_dir.join(format!("{base}.pdf"));

        let mut html_opts = options.clone();
        if options.pdf_template_html_path.is_some() {
            html_opts.template_html_path = options.pdf_template_html_path.clone();
        }
        let html_path = HtmlExporter.export(contact, messages, &html_opts)?;

        if html_file_to_pdf(&html_path, &pdf_path) {
            Ok(pdf_path)
        } else {
            // Keep print-ready HTML if headless browser is unavailable
            Ok(html_path)
        }
    }
}
