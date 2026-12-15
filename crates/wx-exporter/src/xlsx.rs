//! Excel (`.xlsx`) exporter powered by `rust_xlsxwriter`
//! (mirrors `exporter.exporter_xlsx.ExcelExporter`).

use crate::{ExportOptions, Exporter, sanitize_filename};
use rust_xlsxwriter::{Color, Format, Workbook};
use std::path::PathBuf;
use wx_core::{Contact, Message, MessagePayload, Result, WxError};

pub struct XlsxExporter;

impl Exporter for XlsxExporter {
    fn export(
        &self,
        contact: &Contact,
        messages: &[Message],
        options: &ExportOptions,
    ) -> Result<PathBuf> {
        let base = sanitize_filename(contact.display_name());
        let out_path = options.output_dir.join(format!("{base}.xlsx"));

        let mut workbook = Workbook::new();
        let header_fmt = Format::new()
            .set_bold()
            .set_background_color(Color::RGB(0x07C160))
            .set_font_color(Color::White);
        let wrap_fmt = Format::new().set_text_wrap();

        let sheet = workbook.add_worksheet();
        sheet
            .set_name("聊天记录")
            .map_err(|e| WxError::Export(e.to_string()))?;

        let headers = [
            "localId",
            "时间",
            "类型",
            "是否发送",
            "发送者ID",
            "发送者昵称",
            "内容",
            "备注/链接",
        ];
        for (col, title) in headers.iter().enumerate() {
            sheet
                .write_string_with_format(0, col as u16, *title, &header_fmt)
                .map_err(|e| WxError::Export(e.to_string()))?;
        }
        let widths = [10.0, 20.0, 12.0, 10.0, 24.0, 18.0, 60.0, 32.0];
        for (col, w) in widths.iter().enumerate() {
            let _ = sheet.set_column_width(col as u16, *w);
        }

        for (i, m) in messages.iter().enumerate() {
            let row = (i + 1) as u32;
            let _ = sheet.write_number(row, 0, m.local_id as f64);
            let _ = sheet.write_string(row, 1, &m.str_time);
            let _ = sheet.write_string(row, 2, m.msg_type.zh_name());
            let _ = sheet.write_string(row, 3, if m.is_sender { "发送" } else { "接收" });
            let _ = sheet.write_string(row, 4, &m.sender_id);
            let _ = sheet.write_string(row, 5, &m.display_name);
            let _ = sheet.write_string_with_format(row, 6, m.to_text(), &wrap_fmt);

            let extra = match &m.payload {
                MessagePayload::Link { href, .. } => href.as_str(),
                MessagePayload::Emoji { url, .. } => url.as_str(),
                MessagePayload::File { file_name, .. } => file_name.as_str(),
                _ => "",
            };
            if !extra.is_empty() {
                let _ = sheet.write_string(row, 7, extra);
            }
        }

        // Optional second sheet for chatroom members (mirrors `add_member_info`)
        if !options.group_members.is_empty() {
            let msheet = workbook.add_worksheet();
            let _ = msheet.set_name("群成员");
            for (col, title) in ["wxid", "微信号", "昵称", "备注", "性别", "地区"].iter().enumerate() {
                let _ = msheet.write_string_with_format(0, col as u16, *title, &header_fmt);
            }
            for (i, gm) in options.group_members.iter().enumerate() {
                let row = (i + 1) as u32;
                let _ = msheet.write_string(row, 0, &gm.wxid);
                let _ = msheet.write_string(row, 1, &gm.alias);
                let _ = msheet.write_string(row, 2, &gm.nickname);
                let _ = msheet.write_string(row, 3, &gm.remark);
                let _ = msheet.write_string(row, 4, gm.gender.as_zh());
                let _ = msheet.write_string(
                    row,
                    5,
                    format!("{} {} {}", gm.region.0, gm.region.1, gm.region.2).trim(),
                );
            }
        }

        workbook
            .save(&out_path)
            .map_err(|e| WxError::Export(e.to_string()))?;
        Ok(out_path)
    }
}
