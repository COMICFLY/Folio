//! Pure-Rust OpenXML Word (`.docx`) exporter
//! (mirrors `exporter.exporter_docx.DocxExporter`).

use crate::{ExportOptions, Exporter, sanitize_filename};
use std::io::Write;
use std::path::PathBuf;
use wx_core::{Contact, Message, Result, WxError, remove_illegal_characters};
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

pub struct DocxExporter;

fn xml_escape(s: &str) -> String {
    remove_illegal_characters(s)
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn build_document_xml(contact: &Contact, messages: &[Message]) -> String {
    let mut body = String::with_capacity(messages.len() * 160 + 512);
    body.push_str(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:body>"#,
    );

    // Document title
    body.push_str(&format!(
        r#"<w:p><w:r><w:rPr><w:b/><w:sz w:val="32"/></w:rPr><w:t>{} 聊天记录</w:t></w:r></w:p>"#,
        xml_escape(contact.display_name())
    ));

    for m in messages {
        let align = if m.is_sender { "right" } else { "left" };
        let color = if m.is_sender { "07C160" } else { "333333" };

        // Header line: Sender + Timestamp
        body.push_str(&format!(
            r#"<w:p><w:pPr><w:jc w:val="{align}"/><w:spacing w:before="120" w:after="40"/></w:pPr><w:r><w:rPr><w:b/><w:color w:val="{color}"/><w:sz w:val="18"/></w:rPr><w:t xml:space="preserve">{}  {}</w:t></w:r></w:p>"#,
            xml_escape(&m.display_name),
            xml_escape(&m.str_time)
        ));

        // Body text lines
        let text = m.to_text();
        for line in text.lines() {
            body.push_str(&format!(
                r#"<w:p><w:pPr><w:jc w:val="{align}"/><w:spacing w:after="60"/></w:pPr><w:r><w:rPr><w:sz w:val="22"/></w:rPr><w:t xml:space="preserve">{}</w:t></w:r></w:p>"#,
                xml_escape(line)
            ));
        }
    }

    body.push_str("<w:sectPr/></w:body></w:document>");
    body
}

fn write_docx_file(path: &PathBuf, contact: &Contact, messages: &[Message]) -> Result<()> {
    let file = std::fs::File::create(path)?;
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    const CONTENT_TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#;

    const ROOT_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;

    zip.start_file("[Content_Types].xml", opts)
        .map_err(|e| WxError::Export(e.to_string()))?;
    zip.write_all(CONTENT_TYPES.as_bytes())?;

    zip.start_file("_rels/.rels", opts)
        .map_err(|e| WxError::Export(e.to_string()))?;
    zip.write_all(ROOT_RELS.as_bytes())?;

    zip.start_file("word/document.xml", opts)
        .map_err(|e| WxError::Export(e.to_string()))?;
    zip.write_all(build_document_xml(contact, messages).as_bytes())?;

    zip.finish().map_err(|e| WxError::Export(e.to_string()))?;
    Ok(())
}

impl Exporter for DocxExporter {
    fn export(
        &self,
        contact: &Contact,
        messages: &[Message],
        options: &ExportOptions,
    ) -> Result<PathBuf> {
        let base = sanitize_filename(contact.display_name());
        let chunk_size = options.msg_num_per_chunk.max(1);
        if messages.len() <= chunk_size {
            let out_path = options.output_dir.join(format!("{base}.docx"));
            write_docx_file(&out_path, contact, messages)?;
            return Ok(out_path);
        }

        let mut first_path = None;
        for (idx, chunk) in messages.chunks(chunk_size).enumerate() {
            let p = options.output_dir.join(format!("{base}_part{}.docx", idx + 1));
            write_docx_file(&p, contact, chunk)?;
            if first_path.is_none() {
                first_path = Some(p);
            }
        }
        Ok(first_path.unwrap_or_else(|| options.output_dir.join(format!("{base}.docx"))))
    }
}
