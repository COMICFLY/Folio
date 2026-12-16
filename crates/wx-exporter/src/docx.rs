//! Pure-Rust OpenXML Word (`.docx`) exporter with inline image embedding
//! and configurable media export / placeholder fallback.

use crate::{ExportOptions, ExportedMedia, Exporter, MediaExportContext, sanitize_filename};
use std::collections::BTreeSet;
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

struct EmbeddedDocxImage {
    rel_id: String,
    zip_target: String,
    ext: String,
    bytes: Vec<u8>,
}

fn image_content_type(ext: &str) -> &'static str {
    match ext {
        "png" => "image/png",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "webp" => "image/webp",
        _ => "image/jpeg",
    }
}

fn build_document_xml(
    contact: &Contact,
    messages: &[Message],
    base_idx: usize,
    media_ctx: &mut MediaExportContext,
) -> (String, Vec<EmbeddedDocxImage>) {
    let mut body = String::with_capacity(messages.len() * 180 + 512);
    let mut embedded: Vec<EmbeddedDocxImage> = Vec::new();
    body.push_str(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture">
<w:body>"#,
    );

    // Document title
    body.push_str(&format!(
        r#"<w:p><w:r><w:rPr><w:b/><w:sz w:val="32"/></w:rPr><w:t>{} 聊天记录</w:t></w:r></w:p>"#,
        xml_escape(contact.display_name())
    ));

    for (offset, m) in messages.iter().enumerate() {
        let align = if m.is_sender { "right" } else { "left" };
        let color = if m.is_sender { "07C160" } else { "333333" };

        // Header line: Sender + Timestamp
        body.push_str(&format!(
            r#"<w:p><w:pPr><w:jc w:val="{align}"/><w:spacing w:before="120" w:after="40"/></w:pPr><w:r><w:rPr><w:b/><w:color w:val="{color}"/><w:sz w:val="18"/></w:rPr><w:t xml:space="preserve">{}  {}</w:t></w:r></w:p>"#,
            xml_escape(&m.display_name),
            xml_escape(&m.str_time)
        ));

        match media_ctx.resolve_at(base_idx + offset, m) {
            ExportedMedia::Image {
                abs_path,
                width,
                height,
                ..
            } => {
                if let Ok(bytes) = std::fs::read(&abs_path) {
                    let ext = abs_path
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|s| s.to_ascii_lowercase())
                        .filter(|e| matches!(e.as_str(), "jpg" | "jpeg" | "png" | "gif" | "bmp"))
                        .unwrap_or_else(|| "jpg".to_string());
                    let idx = embedded.len() + 1;
                    let rel_id = format!("rImg{idx}");
                    let zip_target = format!("media/image{idx}.{ext}");
                    embedded.push(EmbeddedDocxImage {
                        rel_id: rel_id.clone(),
                        zip_target,
                        ext,
                        bytes,
                    });

                    // Fit within 4.2 inches x 4.6 inches (1 inch = 914400 EMU)
                    let max_w = 3_840_480.0_f64;
                    let max_h = 4_206_240.0_f64;
                    let w_emu = (width.max(1) as f64) * 9525.0;
                    let h_emu = (height.max(1) as f64) * 9525.0;
                    let scale = (max_w / w_emu).min(max_h / h_emu).min(1.0);
                    let cx = ((w_emu * scale).round() as u64).max(914_400 / 2);
                    let cy = ((h_emu * scale).round() as u64).max(914_400 / 2);

                    body.push_str(&format!(
                        r#"<w:p><w:pPr><w:jc w:val="{align}"/><w:spacing w:after="60"/></w:pPr><w:r><w:drawing><wp:inline distT="0" distB="0" distL="0" distR="0"><wp:extent cx="{cx}" cy="{cy}"/><wp:docPr id="{idx}" name="Image {idx}"/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="{idx}" name="Image {idx}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="{rel_id}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#
                    ));
                } else {
                    append_text_lines(&mut body, align, "[图片]");
                }
            }
            ExportedMedia::Video { rel_path, .. } => {
                append_text_lines(&mut body, align, &format!("[视频] {rel_path}"));
            }
            ExportedMedia::Audio {
                rel_path,
                transcript,
                ..
            } => {
                let txt = if transcript.is_empty() {
                    format!("[语音] {rel_path}")
                } else {
                    format!("[语音] {transcript} ({rel_path})")
                };
                append_text_lines(&mut body, align, &txt);
            }
            ExportedMedia::File {
                rel_path,
                file_name,
                ..
            } => {
                append_text_lines(&mut body, align, &format!("[文件] {file_name} ({rel_path})"));
            }
            ExportedMedia::Emoji {
                src, description, ..
            } => {
                let txt = if description.is_empty() {
                    format!("[表情] {src}")
                } else {
                    format!("[表情:{description}] {src}")
                };
                append_text_lines(&mut body, align, &txt);
            }
            ExportedMedia::Placeholder(ph) => append_text_lines(&mut body, align, &ph),
            ExportedMedia::NotMedia => append_text_lines(&mut body, align, &m.to_text()),
        }
    }

    body.push_str("<w:sectPr/></w:body></w:document>");
    (body, embedded)
}

fn append_text_lines(body: &mut String, align: &str, text: &str) {
    for line in text.lines() {
        body.push_str(&format!(
            r#"<w:p><w:pPr><w:jc w:val="{align}"/><w:spacing w:after="60"/></w:pPr><w:r><w:rPr><w:sz w:val="22"/></w:rPr><w:t xml:space="preserve">{}</w:t></w:r></w:p>"#,
            xml_escape(line)
        ));
    }
}

fn write_docx_file(
    path: &PathBuf,
    contact: &Contact,
    messages: &[Message],
    base_idx: usize,
    media_ctx: &mut MediaExportContext,
) -> Result<()> {
    let file = std::fs::File::create(path)?;
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    let (doc_xml, embedded) = build_document_xml(contact, messages, base_idx, media_ctx);

    let mut exts: BTreeSet<String> = BTreeSet::new();
    for img in &embedded {
        exts.insert(img.ext.clone());
    }
    let mut content_types = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>"#,
    );
    for ext in &exts {
        content_types.push_str(&format!(
            "\n  <Default Extension=\"{ext}\" ContentType=\"{}\"/>",
            image_content_type(ext)
        ));
    }
    content_types.push_str(
        "\n  <Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/>\n</Types>",
    );

    const ROOT_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;

    zip.start_file("[Content_Types].xml", opts)
        .map_err(|e| WxError::Export(e.to_string()))?;
    zip.write_all(content_types.as_bytes())?;

    zip.start_file("_rels/.rels", opts)
        .map_err(|e| WxError::Export(e.to_string()))?;
    zip.write_all(ROOT_RELS.as_bytes())?;

    if !embedded.is_empty() {
        let mut doc_rels = String::from(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
        );
        for img in &embedded {
            doc_rels.push_str(&format!(
                "\n  <Relationship Id=\"{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"{}\"/>",
                img.rel_id, img.zip_target
            ));
        }
        doc_rels.push_str("\n</Relationships>");

        zip.start_file("word/_rels/document.xml.rels", opts)
            .map_err(|e| WxError::Export(e.to_string()))?;
        zip.write_all(doc_rels.as_bytes())?;

        for img in &embedded {
            zip.start_file(format!("word/{}", img.zip_target), opts)
                .map_err(|e| WxError::Export(e.to_string()))?;
            zip.write_all(&img.bytes)?;
        }
    }

    zip.start_file("word/document.xml", opts)
        .map_err(|e| WxError::Export(e.to_string()))?;
    zip.write_all(doc_xml.as_bytes())?;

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
        let mut media_ctx =
            MediaExportContext::new(&options.output_dir, &base, options, contact.is_open_im());
        media_ctx.prepare_all_parallel(messages, options);
        options.report_progress(messages.len(), messages.len(), 0.90, "正在打包 Word 文档…");
        let chunk_size = options.msg_num_per_chunk.max(1);
        if messages.len() <= chunk_size {
            let out_path = options.output_dir.join(format!("{base}.docx"));
            write_docx_file(&out_path, contact, messages, 0, &mut media_ctx)?;
            options.report_progress(messages.len(), messages.len(), 1.0, "导出完成");
            return Ok(out_path);
        }

        let mut first_path = None;
        for (idx, chunk) in messages.chunks(chunk_size).enumerate() {
            let p = options.output_dir.join(format!("{base}_part{}.docx", idx + 1));
            write_docx_file(&p, contact, chunk, idx * chunk_size, &mut media_ctx)?;
            if first_path.is_none() {
                first_path = Some(p);
            }
        }
        options.report_progress(messages.len(), messages.len(), 1.0, "导出完成");
        Ok(first_path.unwrap_or_else(|| options.output_dir.join(format!("{base}.docx"))))
    }
}
