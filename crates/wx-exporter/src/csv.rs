use crate::{ExportOptions, Exporter, sanitize_filename};
use std::fmt::Write as _;
use std::path::PathBuf;
use wx_core::{Contact, Message, Result};

/// Mirrors `exporter.exporter_csv.CSVExporter` (UTF-8 with BOM for Excel compatibility).
pub struct CsvExporter;

fn csv_escape(field: &str) -> String {
    if field.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

impl Exporter for CsvExporter {
    fn export(
        &self,
        contact: &Contact,
        messages: &[Message],
        options: &ExportOptions,
    ) -> Result<PathBuf> {
        let base = sanitize_filename(contact.display_name());
        let out_path = options.output_dir.join(format!("{base}.csv"));

        let mut buf = String::from("\u{FEFF}localId,TalkerId,Type,IsSender,CreateTime,StrTime,Sender,DisplayName,Content\n");
        for m in messages {
            let _ = writeln!(
                buf,
                "{},{},{},{},{},{},{},{},{}",
                m.local_id,
                csv_escape(&m.talker_id),
                csv_escape(m.msg_type.zh_name()),
                if m.is_sender { 1 } else { 0 },
                m.timestamp,
                csv_escape(&m.str_time),
                csv_escape(&m.sender_id),
                csv_escape(&m.display_name),
                csv_escape(&m.to_text()),
            );
        }
        std::fs::write(&out_path, buf)?;
        Ok(out_path)
    }
}
