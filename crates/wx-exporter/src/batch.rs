//! Batch exporters mirroring `ContactExporter`, `GroupContactExporter`, `CsvAllExporter`,
//! and `AudioExporter` in `exporter.exporter`.

use crate::{ExportFormat, ExportOptions, export_messages, sanitize_filename};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use wx_core::{Contact, DataBaseBackend, MessageType, Result};

fn csv_esc(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// Export all contacts to a UTF-8 BOM CSV file (`ContactExporter`).
pub fn export_contacts_csv(contacts: &[Contact], output_path: impl AsRef<Path>) -> Result<PathBuf> {
    let out = output_path.as_ref().to_path_buf();
    if let Some(p) = out.parent() {
        std::fs::create_dir_all(p)?;
    }
    let mut buf = String::from("\u{FEFF}wxid,微信号,昵称,备注,性别,标签,地区,签名\n");
    for c in contacts {
        let region = format!("{} {} {}", c.region.0, c.region.1, c.region.2);
        let _ = writeln!(
            buf,
            "{},{},{},{},{},{},{},{}",
            csv_esc(&c.wxid),
            csv_esc(&c.alias),
            csv_esc(&c.nickname),
            csv_esc(&c.remark),
            c.gender.as_zh(),
            csv_esc(&c.label_name()),
            csv_esc(region.trim()),
            csv_esc(&c.signature),
        );
    }
    std::fs::write(&out, buf)?;
    Ok(out)
}

/// Export chatroom members to CSV (`GroupContactExporter`).
pub fn export_group_members_csv(
    db: &dyn DataBaseBackend,
    chatroom: &Contact,
    output_dir: impl AsRef<Path>,
) -> Result<PathBuf> {
    let members = db.get_chatroom_members(&chatroom.wxid)?;
    let path = output_dir
        .as_ref()
        .join(format!("{}_群成员.csv", sanitize_filename(chatroom.display_name())));
    export_contacts_csv(&members, path)
}

/// Export all contacts' messages into `output_dir` in the chosen format (`CsvAllExporter`).
pub fn export_all_contacts(
    db: &dyn DataBaseBackend,
    format: ExportFormat,
    options: &ExportOptions,
) -> Result<Vec<PathBuf>> {
    let contacts = db.get_contacts()?;
    let total = contacts.len().max(1);
    let mut outputs = Vec::new();
    for (idx, c) in contacts.into_iter().enumerate() {
        if options.is_cancelled() {
            break;
        }
        let cname = c.display_name().to_string();
        options.report_progress(
            idx,
            total,
            idx as f32 / total as f32,
            format!("正在读取 [{}/{}] {cname}…", idx + 1, total),
        );
        let msgs = db.get_messages(&c.wxid, options.time_range)?;
        if msgs.is_empty() {
            continue;
        }
        let mut sub_opts = options.clone();
        sub_opts.output_dir = options
            .output_dir
            .join(sanitize_filename(&cname));
        if c.is_chatroom() {
            sub_opts.group_members = db.get_chatroom_members(&c.wxid).unwrap_or_default();
        }
        if let Some(parent_cb) = options.progress.clone() {
            let cname_cb = cname.clone();
            sub_opts.progress = Some(std::sync::Arc::new(move |sub| {
                let overall = ((idx as f32) + sub.fraction.clamp(0.0, 1.0)) / (total as f32);
                parent_cb(crate::ExportProgress {
                    current: idx + 1,
                    total,
                    fraction: overall.clamp(0.0, 1.0),
                    stage: format!("正在备份 [{}/{}] {cname_cb} · {}", idx + 1, total, sub.stage),
                });
            }));
        }
        if let Ok(p) = export_messages(format, &c, &msgs, &sub_opts) {
            outputs.push(p);
        }
    }
    options.report_progress(total, total, 1.0, "全部联系人备份完成");
    Ok(outputs)
}

/// Export all audio voice messages for a contact (`AudioExporter`).
pub fn export_contact_audios(
    db: &dyn DataBaseBackend,
    contact: &Contact,
    output_dir: impl AsRef<Path>,
    resources_dir: Option<&Path>,
) -> Result<usize> {
    let msgs = db.get_messages_by_type(&contact.wxid, MessageType::Audio, None)?;
    let out_dir = output_dir
        .as_ref()
        .join(sanitize_filename(contact.display_name()))
        .join("voice");
    let mut count = 0usize;
    for m in msgs {
        if let Ok(Some(buf)) = db.get_media_buffer(m.server_id, contact.is_open_im()) {
            let stem = format!("{}_{}", m.timestamp, m.server_id);
            if wx_media::export_audio_buffer(&buf, &out_dir, &stem, resources_dir).is_ok() {
                count += 1;
            }
        }
    }
    Ok(count)
}
