use crate::{ExportOptions, Exporter, sanitize_filename};
use serde::Serialize;
use std::path::PathBuf;
use wx_core::{Contact, Message, Result, WxError};

/// Mirrors `exporter.exporter_json.{JsonStrategy, JsonExporter}` for raw JSON and
/// LLM fine-tuning dataset generation (ShareGPT / Alpaca conversation chunking).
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
            ChunkStrategy::Raw => serde_json::to_string_pretty(messages)
                .map_err(|e| WxError::Export(e.to_string()))?,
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
