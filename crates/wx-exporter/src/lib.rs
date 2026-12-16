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
}
