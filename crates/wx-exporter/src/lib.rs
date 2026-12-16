pub mod batch;
pub mod csv;
pub mod docx;
pub mod html;
pub mod json;
pub mod markdown;
pub mod pdf;
pub mod pyq;
pub mod txt;
pub mod xlsx;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use wx_core::{Contact, Message, MessageType, Result, TimeRange};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Txt,
    AiTxt,
    Csv,
    Markdown,
    Json,
    Html,
    Xlsx,
    Docx,
    Pdf,
}

#[derive(Debug, Clone)]
pub struct ExportOptions {
    pub output_dir: PathBuf,
    pub message_types: Option<Vec<MessageType>>,
    pub time_range: Option<TimeRange>,
    pub template_html_path: Option<PathBuf>,
    pub pdf_template_html_path: Option<PathBuf>,
    pub group_members: Vec<Contact>,
    pub msg_num_per_chunk: usize,
    pub cancel_flag: Option<Arc<AtomicBool>>,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            output_dir: PathBuf::from("./export"),
            message_types: None,
            time_range: None,
            template_html_path: None,
            pdf_template_html_path: None,
            group_members: Vec::new(),
            msg_num_per_chunk: 5000,
            cancel_flag: None,
        }
    }
}

impl ExportOptions {
    pub fn should_include(&self, msg: &Message) -> bool {
        if let Some(tr) = self.time_range
            && !tr.contains(msg.timestamp)
        {
            return false;
        }
        if let Some(types) = &self.message_types
            && !types.contains(&msg.msg_type)
        {
            return false;
        }
        true
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel_flag
            .as_ref()
            .is_some_and(|f| f.load(Ordering::Relaxed))
    }
}

pub trait Exporter {
    fn export(
        &self,
        contact: &Contact,
        messages: &[Message],
        options: &ExportOptions,
    ) -> Result<PathBuf>;
}

pub fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            _ if c.is_control() => '_',
            _ => c,
        })
        .collect();
    if cleaned.trim().is_empty() {
        "chat".to_string()
    } else {
        cleaned.trim().to_string()
    }
}

pub fn export_messages(
    format: ExportFormat,
    contact: &Contact,
    messages: &[Message],
    options: &ExportOptions,
) -> Result<PathBuf> {
    std::fs::create_dir_all(&options.output_dir)?;
    let filtered: Vec<Message> = messages
        .iter()
        .filter(|m| options.should_include(m))
        .cloned()
        .collect();

    match format {
        ExportFormat::Txt => txt::TxtExporter { ai_mode: false }.export(contact, &filtered, options),
        ExportFormat::AiTxt => txt::TxtExporter { ai_mode: true }.export(contact, &filtered, options),
        ExportFormat::Csv => csv::CsvExporter.export(contact, &filtered, options),
        ExportFormat::Markdown => markdown::MarkdownExporter.export(contact, &filtered, options),
        ExportFormat::Json => json::JsonExporter::default().export(contact, &filtered, options),
        ExportFormat::Html => html::HtmlExporter.export(contact, &filtered, options),
        ExportFormat::Xlsx => xlsx::XlsxExporter.export(contact, &filtered, options),
        ExportFormat::Docx => docx::DocxExporter.export(contact, &filtered, options),
        ExportFormat::Pdf => pdf::PdfExporter.export(contact, &filtered, options),
    }
}

pub fn ensure_parent(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    Ok(())
}
