pub mod batch;
pub mod csv;
pub mod docx;
pub mod html;
pub mod json;
pub mod markdown;
pub mod media;
pub mod pdf;
pub mod pyq;
pub mod txt;
pub mod xlsx;

pub use media::{ExportedMedia, MediaExportContext, MediaExportOptions};

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use wx_core::{Contact, DataBaseBackend, Message, MessageType, Result, TimeRange};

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

impl ExportFormat {
    /// Returns `true` for formats that can embed or link companion media files
    /// (HTML, PDF, Markdown, DOCX, JSON). Pure text/table formats always emit text placeholders.
    pub fn supports_media(self) -> bool {
        matches!(
            self,
            Self::Html | Self::Pdf | Self::Markdown | Self::Docx | Self::Json
        )
    }
}

#[derive(Debug, Clone)]
pub struct ExportProgress {
    pub current: usize,
    pub total: usize,
    pub fraction: f32,
    pub stage: String,
}

#[derive(Clone)]
pub struct ExportOptions {
    pub output_dir: PathBuf,
    pub message_types: Option<Vec<MessageType>>,
    pub time_range: Option<TimeRange>,
    pub template_html_path: Option<PathBuf>,
    pub pdf_template_html_path: Option<PathBuf>,
    pub group_members: Vec<Contact>,
    pub msg_num_per_chunk: usize,
    pub cancel_flag: Option<Arc<AtomicBool>>,
    pub media: MediaExportOptions,
    pub db: Option<Arc<dyn DataBaseBackend>>,
    pub progress: Option<Arc<dyn Fn(ExportProgress) + Send + Sync>>,
}

impl fmt::Debug for ExportOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExportOptions")
            .field("output_dir", &self.output_dir)
            .field("message_types", &self.message_types)
            .field("time_range", &self.time_range)
            .field("msg_num_per_chunk", &self.msg_num_per_chunk)
            .field("media", &self.media)
            .field("has_db", &self.db.is_some())
            .finish()
    }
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
            media: MediaExportOptions::default(),
            db: None,
            progress: None,
        }
    }
}

impl ExportOptions {
    pub fn report_progress(
        &self,
        current: usize,
        total: usize,
        fraction: f32,
        stage: impl Into<String>,
    ) {
        if let Some(cb) = &self.progress {
            cb(ExportProgress {
                current,
                total,
                fraction: fraction.clamp(0.0, 1.0),
                stage: stage.into(),
            });
        }
    }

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

#[cfg(test)]
mod tests {
    use super::*;
    use wx_core::MessagePayload;

    #[test]
    fn json_and_csv_export_preserve_types_and_payloads() {
        let dir = std::env::temp_dir().join("folio_exporter_roundtrip_test");
        let _ = std::fs::remove_dir_all(&dir);
        let contact = Contact {
            wxid: "wxid_demo".into(),
            nickname: "Demo".into(),
            ..Default::default()
        };
        let msgs = vec![
            Message {
                local_id: 1,
                server_id: 1,
                sort_seq: 1,
                timestamp: 1700000000,
                str_time: "2023-11-15 06:13:20".into(),
                msg_type: MessageType::LinkMessage,
                talker_id: "wxid_demo".into(),
                is_sender: true,
                sender_id: "me".into(),
                display_name: "Me".into(),
                avatar_src: String::new(),
                status: 0,
                payload: MessagePayload::Link {
                    title: "Example".into(),
                    description: "Desc".into(),
                    href: "https://example.com".into(),
                    app_name: "Web".into(),
                    app_id: String::new(),
                    cover_url: String::new(),
                },
                xml_content: String::new(),
            },
            Message {
                local_id: 2,
                server_id: 2,
                sort_seq: 2,
                timestamp: 1700000060,
                str_time: "2023-11-15 06:14:20".into(),
                msg_type: MessageType::Pat,
                talker_id: "wxid_demo".into(),
                is_sender: false,
                sender_id: "wxid_demo".into(),
                display_name: "Demo".into(),
                avatar_src: String::new(),
                status: 0,
                payload: MessagePayload::System {
                    content: "Demo 拍了拍 我".into(),
                },
                xml_content: String::new(),
            },
        ];
        let opts = ExportOptions {
            output_dir: dir.clone(),
            ..Default::default()
        };

        let json_path = export_messages(ExportFormat::Json, &contact, &msgs, &opts).unwrap();
        let raw_json = std::fs::read_to_string(&json_path).unwrap();
        let val: serde_json::Value = serde_json::from_str(&raw_json).unwrap();
        assert_eq!(val["schema_version"], 1);
        assert_eq!(val["name"], "Demo");
        let parsed: Vec<Message> = serde_json::from_value(val["messages"].clone()).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].msg_type, MessageType::LinkMessage);
        assert_eq!(parsed[1].msg_type, MessageType::Pat);

        let csv_path = export_messages(ExportFormat::Csv, &contact, &msgs, &opts).unwrap();
        let raw_csv = std::fs::read_to_string(&csv_path).unwrap();
        assert!(raw_csv.contains("local_id,talker_id,msg_type,is_sender,timestamp,str_time,sender_id,display_name,content,payload_json"));
        assert!(raw_csv.contains("https://example.com"));
        assert_eq!(MessageType::from_label(MessageType::LinkMessage.zh_name()), MessageType::LinkMessage);
        assert_eq!(MessageType::from_label(MessageType::Pat.zh_name()), MessageType::Pat);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn media_export_respects_selection_and_placeholder_fallback() {
        let dir = std::env::temp_dir().join("folio_media_export_opt_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Minimal valid 1x1 PNG
        let png_bytes: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D,
            0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        let src_img = dir.join("sample.png");
        std::fs::write(&src_img, png_bytes).unwrap();

        let contact = Contact {
            wxid: "wxid_media".into(),
            nickname: "MediaTest".into(),
            ..Default::default()
        };
        let msgs = vec![Message {
            local_id: 1,
            server_id: 42,
            sort_seq: 1,
            timestamp: 1700000000,
            str_time: "2023-11-15 06:13:20".into(),
            msg_type: MessageType::Image,
            talker_id: "wxid_media".into(),
            is_sender: false,
            sender_id: "wxid_media".into(),
            display_name: "MediaTest".into(),
            avatar_src: String::new(),
            status: 0,
            payload: MessagePayload::Image {
                path: src_img.display().to_string(),
                thumb_path: String::new(),
                md5: String::new(),
            },
            xml_content: String::new(),
        }];

        // Case 1: Default (all media enabled) -> exports image & embeds in HTML/MD/JSON/DOCX
        let out_keep = dir.join("keep");
        let opts_keep = ExportOptions {
            output_dir: out_keep.clone(),
            ..Default::default()
        };
        let html_p = export_messages(ExportFormat::Html, &contact, &msgs, &opts_keep).unwrap();
        let html_txt = std::fs::read_to_string(&html_p).unwrap();
        assert!(html_txt.contains("<img class=\"chat-img\" src=\"MediaTest_media/img_1700000000_42.png\""));
        assert!(out_keep.join("MediaTest_media/img_1700000000_42.png").exists());

        let md_p = export_messages(ExportFormat::Markdown, &contact, &msgs, &opts_keep).unwrap();
        let md_txt = std::fs::read_to_string(&md_p).unwrap();
        assert!(md_txt.contains("![图片](MediaTest_media/img_1700000000_42.png)"));

        let json_p = export_messages(ExportFormat::Json, &contact, &msgs, &opts_keep).unwrap();
        let json_txt = std::fs::read_to_string(&json_p).unwrap();
        assert!(json_txt.contains("MediaTest_media/img_1700000000_42.png"));

        let docx_p = export_messages(ExportFormat::Docx, &contact, &msgs, &opts_keep).unwrap();
        assert!(docx_p.exists());

        // Case 2: Images disabled -> placeholder `[图片]`, no `_media` dir created
        let out_ph = dir.join("placeholder");
        let mut opts_ph = ExportOptions {
            output_dir: out_ph.clone(),
            ..Default::default()
        };
        opts_ph.media.images = false;
        let html_ph = export_messages(ExportFormat::Html, &contact, &msgs, &opts_ph).unwrap();
        let html_ph_txt = std::fs::read_to_string(&html_ph).unwrap();
        assert!(html_ph_txt.contains("[图片]"));
        assert!(!html_ph_txt.contains("<img"));
        assert!(!out_ph.join("MediaTest_media").exists());

        let json_ph = export_messages(ExportFormat::Json, &contact, &msgs, &opts_ph).unwrap();
        let json_ph_txt = std::fs::read_to_string(&json_ph).unwrap();
        assert!(!json_ph_txt.contains("sample.png"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
