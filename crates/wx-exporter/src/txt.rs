use crate::{ExportOptions, Exporter, sanitize_filename};
use std::fmt::Write as _;
use std::path::PathBuf;
use wx_core::{Contact, Message, Result};

/// Mirrors `exporter.exporter_txt.TxtExporter` and `exporter.exporter_ai_txt.AiTxtExporter`.
pub struct TxtExporter {
    pub ai_mode: bool,
}

impl Exporter for TxtExporter {
    fn export(
        &self,
        contact: &Contact,
        messages: &[Message],
        options: &ExportOptions,
    ) -> Result<PathBuf> {
        let base = sanitize_filename(contact.display_name());
        let suffix = if self.ai_mode { "_ai.txt" } else { ".txt" };
        let out_path = options.output_dir.join(format!("{base}{suffix}"));

        let mut buf = String::with_capacity(messages.len() * 64);
        for msg in messages {
            if self.ai_mode {
                let role = if msg.is_sender {
                    "我"
                } else {
                    &msg.display_name
                };
                let _ = writeln!(buf, "[{}] {}: {}", msg.str_time, role, msg.to_text());
            } else {
                let _ = writeln!(
                    buf,
                    "{} {}\n{}\n",
                    msg.str_time,
                    msg.display_name,
                    msg.to_text()
                );
            }
        }
        std::fs::write(&out_path, buf)?;
        Ok(out_path)
    }
}
