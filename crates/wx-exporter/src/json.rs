use crate::{ExportOptions, ExportedMedia, Exporter, MediaExportContext, sanitize_filename};
use chrono::Local;
use serde::Serialize;
use std::path::PathBuf;
use wx_core::{Contact, Message, MessagePayload, Result, WxError};

/// Standardized Folio lossless JSON archive envelope (schema v1).
#[derive(Serialize)]
struct FolioArchiveContact<'a> {
    wxid: &'a str,
    remark: &'a str,
    nickname: &'a str,
    is_chatroom: bool,
}

#[derive(Serialize)]
struct FolioArchiveEnvelope<'a> {
    schema_version: u32,
    app: &'static str,
    exported_at: String,
    name: &'a str,
    contact: FolioArchiveContact<'a>,
    messages: &'a [Message],
}

/// Mirrors `exporter.exporter_json.{JsonStrategy, JsonExporter}` for lossless Folio JSON
/// archive export and LLM fine-tuning dataset generation (ShareGPT / Alpaca chunking).
#[derive(Debug, Clone, Copy, Default)]
pub enum ChunkStrategy {
    #[default]
    Raw,
    ByIntervalSeconds(i64),
    BySlidingWindow { size: usize, step: usize },
}

#[derive(Debug, Default)]
pub struct JsonExporter {
    pub strategy: ChunkStrategy,
    pub system_prompt: String,
}

#[derive(Serialize)]
struct LlmTurn<'a> {
    role: &'static str,
    content: String,
    sender: &'a str,
}

#[derive(Serialize)]
struct LlmSample<'a> {
    system: &'a str,
    conversations: Vec<LlmTurn<'a>>,
}

impl Exporter for JsonExporter {
    fn export(
        &self,
        contact: &Contact,
        messages: &[Message],
        options: &ExportOptions,
    ) -> Result<PathBuf> {
        let base = sanitize_filename(contact.display_name());
        let out_path = options.output_dir.join(format!("{base}.json"));

        let json_str = match self.strategy {
            ChunkStrategy::Raw => {
                let mut media_ctx = MediaExportContext::new(
                    &options.output_dir,
                    &base,
                    options,
                    contact.is_open_im(),
                );
                media_ctx.prepare_all_parallel(messages, options);
                options.report_progress(messages.len(), messages.len(), 0.90, "正在生成 JSON 归档…");
                let processed: Vec<Message> = messages
                    .iter()
                    .enumerate()
                    .map(|(idx, m)| rewrite_message_media(idx, m, &mut media_ctx))
                    .collect();
                let envelope = FolioArchiveEnvelope {
                    schema_version: 1,
                    app: "Folio",
                    exported_at: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                    name: contact.display_name(),
                    contact: FolioArchiveContact {
                        wxid: &contact.wxid,
                        remark: &contact.remark,
                        nickname: &contact.nickname,
                        is_chatroom: contact.is_chatroom(),
                    },
                    messages: &processed,
                };
                serde_json::to_string_pretty(&envelope)
                    .map_err(|e| WxError::Export(e.to_string()))?
            }
            ChunkStrategy::ByIntervalSeconds(max_gap) => {
                let groups = split_by_interval(messages, max_gap);
                let samples = self.build_samples(&groups);
                serde_json::to_string_pretty(&samples)
                    .map_err(|e| WxError::Export(e.to_string()))?
            }
            ChunkStrategy::BySlidingWindow { size, step } => {
                let groups = split_by_window(messages, size.max(1), step.max(1));
                let samples = self.build_samples(&groups);
                serde_json::to_string_pretty(&samples)
                    .map_err(|e| WxError::Export(e.to_string()))?
            }
        };

        std::fs::write(&out_path, json_str)?;
        options.report_progress(messages.len(), messages.len(), 1.0, "导出完成");
        Ok(out_path)
    }
}

impl JsonExporter {
    fn build_samples<'a>(&'a self, groups: &[&'a [Message]]) -> Vec<LlmSample<'a>> {
        groups
            .iter()
            .filter(|g| !g.is_empty())
            .map(|group| LlmSample {
                system: &self.system_prompt,
                conversations: group
                    .iter()
                    .map(|m| LlmTurn {
                        role: if m.is_sender { "assistant" } else { "user" },
                        content: m.to_text(),
                        sender: &m.display_name,
                    })
                    .collect(),
            })
            .collect()
    }
}

fn split_by_interval(messages: &[Message], max_gap: i64) -> Vec<&[Message]> {
    if messages.is_empty() {
        return Vec::new();
    }
    let mut groups = Vec::new();
    let mut start = 0;
    for i in 1..messages.len() {
        if messages[i].timestamp - messages[i - 1].timestamp > max_gap {
            groups.push(&messages[start..i]);
            start = i;
        }
    }
    groups.push(&messages[start..]);
    groups
}

fn split_by_window(messages: &[Message], size: usize, step: usize) -> Vec<&[Message]> {
    let mut groups = Vec::new();
    let mut i = 0;
    while i < messages.len() {
        let end = (i + size).min(messages.len());
        groups.push(&messages[i..end]);
        if end == messages.len() {
            break;
        }
        i += step;
    }
    groups
}

fn rewrite_message_media(idx: usize, msg: &Message, media_ctx: &mut MediaExportContext) -> Message {
    let mut cloned = msg.clone();
    match media_ctx.resolve_at(idx, msg) {
        ExportedMedia::NotMedia => {}
        ExportedMedia::Image { rel_path, .. } => {
            if let MessagePayload::Image {
                path, thumb_path, ..
            } = &mut cloned.payload
            {
                *path = rel_path;
                thumb_path.clear();
            }
        }
        ExportedMedia::Video {
            rel_path,
            thumb_rel,
            ..
        } => {
            if let MessagePayload::Video {
                path, thumb_path, ..
            } = &mut cloned.payload
            {
                *path = rel_path;
                *thumb_path = thumb_rel.unwrap_or_default();
            }
        }
        ExportedMedia::Audio {
            rel_path,
            transcript,
            ..
        } => {
            if let MessagePayload::Audio {
                path, audio_text, ..
            } = &mut cloned.payload
            {
                *path = rel_path;
                if audio_text.is_empty() && !transcript.is_empty() {
                    *audio_text = transcript;
                }
            }
        }
        ExportedMedia::File { rel_path, .. } => {
            if let MessagePayload::File { path, .. } = &mut cloned.payload {
                *path = rel_path;
            }
        }
        ExportedMedia::Emoji { src, .. } => {
            if let MessagePayload::Emoji { url, thumb_url, .. } = &mut cloned.payload {
                *url = src;
                thumb_url.clear();
            }
        }
        ExportedMedia::Placeholder(_) => match &mut cloned.payload {
            MessagePayload::Image {
                path, thumb_path, ..
            } => {
                path.clear();
                thumb_path.clear();
            }
            MessagePayload::Video {
                path, thumb_path, ..
            } => {
                path.clear();
                thumb_path.clear();
            }
            MessagePayload::Audio { path, .. } => {
                path.clear();
            }
            MessagePayload::File { path, .. } => {
                path.clear();
            }
            MessagePayload::Emoji { url, thumb_url, .. } => {
                url.clear();
                thumb_url.clear();
            }
            _ => {}
        },
    }
    cloned
}
