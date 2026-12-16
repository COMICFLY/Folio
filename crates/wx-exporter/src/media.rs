//! Media export pipeline for multimedia-capable formats (HTML, PDF, Markdown, DOCX, JSON).
//!
//! Exports selected media types (images, videos, audio, files, emojis) into a companion
//! `<session>_media/` folder, automatically decoding WeChat `.dat` / `wxgf` images and
//! SILK v3 voice messages, while replacing unselected media types with text placeholders.

use crate::{ExportOptions, sanitize_filename};
use rayon::prelude::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use wx_core::{DataBaseBackend, Message, MessagePayload};

/// Controls which media types are exported alongside multimedia-capable formats.
/// Defaults to keeping **all** media types (`true`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaExportOptions {
    pub images: bool,
    pub videos: bool,
    pub audio: bool,
    pub files: bool,
    pub emojis: bool,
    /// WeChat data directory (`wx_dir`) for resolving relative attachment paths.
    pub wx_dir: Option<PathBuf>,
    /// Optional XOR key hint for `.dat` image decoding.
    pub xor_hint: Option<u8>,
    /// Optional resources directory (for `ffmpeg.exe`).
    pub resources_dir: Option<PathBuf>,
}

impl Default for MediaExportOptions {
    fn default() -> Self {
        Self {
            images: true,
            videos: true,
            audio: true,
            files: true,
            emojis: true,
            wx_dir: None,
            xor_hint: None,
            resources_dir: None,
        }
    }
}

impl MediaExportOptions {
    pub fn set_all(&mut self, enabled: bool) {
        self.images = enabled;
        self.videos = enabled;
        self.audio = enabled;
        self.files = enabled;
        self.emojis = enabled;
    }

    pub fn is_all_enabled(&self) -> bool {
        self.images && self.videos && self.audio && self.files && self.emojis
    }

    pub fn is_none_enabled(&self) -> bool {
        !self.images && !self.videos && !self.audio && !self.files && !self.emojis
    }

    pub fn any_enabled(&self) -> bool {
        !self.is_none_enabled()
    }
}

/// Result of resolving a single message's media payload during export.
#[derive(Debug, Clone)]
pub enum ExportedMedia {
    /// Non-media message (text, link, transfer, system, etc.).
    NotMedia,
    /// Media type was unselected by the user or unavailable on disk — render placeholder text.
    Placeholder(String),
    Image {
        rel_path: String,
        abs_path: PathBuf,
        width: u32,
        height: u32,
    },
    Video {
        rel_path: String,
        abs_path: PathBuf,
        thumb_rel: Option<String>,
        duration: u32,
    },
    Audio {
        rel_path: String,
        abs_path: PathBuf,
        duration: u32,
        transcript: String,
    },
    File {
        rel_path: String,
        abs_path: PathBuf,
        file_name: String,
        file_size: u64,
    },
    Emoji {
        src: String,
        is_local: bool,
        description: String,
    },
}

/// Stateful per-conversation media exporter that deduplicates copied files and lazily creates
/// `<output_dir>/<media_folder_name>/` only when at least one file is written.
pub struct MediaExportContext {
    media_dir: PathBuf,
    media_folder_name: String,
    dir_created: bool,
    opts: MediaExportOptions,
    db: Option<Arc<dyn DataBaseBackend>>,
    is_open_im: bool,
    copied_cache: HashMap<PathBuf, (String, PathBuf)>,
    precomputed: HashMap<usize, ExportedMedia>,
    seq: usize,
}

impl MediaExportContext {
    pub fn new(
        output_dir: &Path,
        base_name: &str,
        options: &ExportOptions,
        is_open_im: bool,
    ) -> Self {
        let media_folder_name = format!("{base_name}_media");
        let media_dir = output_dir.join(&media_folder_name);
        Self {
            media_dir,
            media_folder_name,
            dir_created: false,
            opts: options.media.clone(),
            db: options.db.clone(),
            is_open_im,
            copied_cache: HashMap::new(),
            precomputed: HashMap::new(),
            seq: 0,
        }
    }

    /// Pre-decode and copy all selected media files in parallel across all CPU cores using `rayon`,
    /// reporting live progress via `options.report_progress(...)` and honoring `options.is_cancelled()`.
    pub fn prepare_all_parallel(&mut self, messages: &[Message], options: &ExportOptions) {
        if !self.opts.any_enabled() || messages.is_empty() {
            return;
        }

        enum MediaJob {
            Image {
                src: PathBuf,
                id: String,
                fallback: String,
            },
            Video {
                src: PathBuf,
                thumb: Option<PathBuf>,
                duration: u32,
                id: String,
                fallback: String,
            },
            AudioFile {
                src: PathBuf,
                duration: u32,
                transcript: String,
                id: String,
                fallback: String,
            },
            AudioDb {
                server_id: i64,
                duration: u32,
                transcript: String,
                id: String,
                fallback: String,
            },
            File {
                src: PathBuf,
                file_name: String,
                file_size: u64,
                id: String,
                fallback: String,
            },
            EmojiLocal {
                src: PathBuf,
                description: String,
                id: String,
                fallback: String,
            },
        }

        let mut jobs: Vec<(usize, MediaJob)> = Vec::new();
        for (idx, msg) in messages.iter().enumerate() {
            if options.is_cancelled() {
                break;
            }
            match &msg.payload {
                MessagePayload::Image {
                    path,
                    thumb_path,
                    md5,
                } if self.opts.images => {
                    if let Some(src) = self
                        .resolve_image_source(path, thumb_path, md5)
                        .or_else(|| self.resolve_hardlink_image(md5))
                    {
                        let id = self.next_id(msg);
                        jobs.push((
                            idx,
                            MediaJob::Image {
                                src,
                                id,
                                fallback: msg.to_text(),
                            },
                        ));
                    }
                }
                MessagePayload::Video {
                    path,
                    thumb_path,
                    duration,
                    raw_md5,
                } if self.opts.videos => {
                    if let Some(src) = self
                        .resolve_raw_path(path)
                        .or_else(|| self.resolve_hardlink_video(raw_md5))
                    {
                        let thumb = self.resolve_raw_path(thumb_path);
                        let id = self.next_id(msg);
                        jobs.push((
                            idx,
                            MediaJob::Video {
                                src,
                                thumb,
                                duration: *duration,
                                id,
                                fallback: msg.to_text(),
                            },
                        ));
                    }
                }
                MessagePayload::Audio {
                    path,
                    duration,
                    audio_text,
                } if self.opts.audio => {
                    let transcript = if !audio_text.is_empty() {
                        audio_text.clone()
                    } else if let Some(db) = &self.db {
                        db.get_audio_text(msg.server_id)
                            .ok()
                            .flatten()
                            .unwrap_or_default()
                    } else {
                        String::new()
                    };
                    let fallback = if transcript.is_empty() {
                        "[语音]".to_string()
                    } else {
                        format!("[语音] {transcript}")
                    };
                    let id = self.next_id(msg);
                    if let Some(src) = self.resolve_raw_path(path) {
                        jobs.push((
                            idx,
                            MediaJob::AudioFile {
                                src,
                                duration: *duration,
                                transcript,
                                id,
                                fallback,
                            },
                        ));
                    } else if self.db.is_some() {
                        jobs.push((
                            idx,
                            MediaJob::AudioDb {
                                server_id: msg.server_id,
                                duration: *duration,
                                transcript,
                                id,
                                fallback,
                            },
                        ));
                    }
                }
                MessagePayload::File {
                    path,
                    file_name,
                    file_size,
                    md5,
                    ..
                } if self.opts.files => {
                    if let Some(src) = self
                        .resolve_raw_path(path)
                        .or_else(|| self.resolve_hardlink_file(md5))
                    {
                        let id = self.next_id(msg);
                        jobs.push((
                            idx,
                            MediaJob::File {
                                src,
                                file_name: file_name.clone(),
                                file_size: *file_size,
                                id,
                                fallback: msg.to_text(),
                            },
                        ));
                    }
                }
                MessagePayload::Emoji {
                    url,
                    thumb_url,
                    md5,
                    description,
                } if self.opts.emojis => {
                    if let Some(local_src) = self.resolve_local_emoji_by_md5(md5) {
                        let id = self.next_id(msg);
                        jobs.push((
                            idx,
                            MediaJob::EmojiLocal {
                                src: local_src,
                                description: description.clone(),
                                id,
                                fallback: msg.to_text(),
                            },
                        ));
                    } else {
                        let raw_candidate = if !url.is_empty() {
                            url.clone()
                        } else if !thumb_url.is_empty() {
                            thumb_url.clone()
                        } else if !md5.is_empty()
                            && let Some(db) = &self.db
                        {
                            db.get_emoji_url(md5, false)
                                .ok()
                                .flatten()
                                .or_else(|| db.get_emoji_url(md5, true).ok().flatten())
                                .unwrap_or_default()
                        } else {
                            String::new()
                        };
                        let candidate = raw_candidate.replace("&amp;", "&");
                        if candidate.starts_with("http://") || candidate.starts_with("https://") {
                            self.precomputed.insert(
                                idx,
                                ExportedMedia::Emoji {
                                    src: candidate,
                                    is_local: false,
                                    description: description.clone(),
                                },
                            );
                        } else if let Some(src) = self.resolve_raw_path(&candidate) {
                            let id = self.next_id(msg);
                            jobs.push((
                                idx,
                                MediaJob::EmojiLocal {
                                    src,
                                    description: description.clone(),
                                    id,
                                    fallback: msg.to_text(),
                                },
                            ));
                        }
                    }
                }
                _ => {}
            }
        }

        if jobs.is_empty() {
            return;
        }
        if self.ensure_dir().is_err() {
            return;
        }

        let total = jobs.len();
        let step = (total / 80).max(1);
        let done_ctr = AtomicUsize::new(0);
        let media_dir = &self.media_dir;
        let media_folder = &self.media_folder_name;
        let xor_hint = self.opts.xor_hint;
        let resources_dir = self.opts.resources_dir.as_deref();
        let db = self.db.as_ref();
        let is_open_im = self.is_open_im;

        options.report_progress(0, total, 0.05, format!("正在并行处理媒体 0/{total}…"));

        let results: Vec<(usize, ExportedMedia)> = jobs
            .into_par_iter()
            .map(|(idx, job)| {
                let res = if options.is_cancelled() {
                    let fb = match job {
                        MediaJob::Image { fallback, .. }
                        | MediaJob::Video { fallback, .. }
                        | MediaJob::AudioFile { fallback, .. }
                        | MediaJob::AudioDb { fallback, .. }
                        | MediaJob::File { fallback, .. }
                        | MediaJob::EmojiLocal { fallback, .. } => fallback,
                    };
                    ExportedMedia::Placeholder(fb)
                } else {
                    match job {
                        MediaJob::Image { src, id, fallback } => {
                            if let Some((bytes, ext)) =
                                read_decoded_image_with_fallback(&src, xor_hint, resources_dir)
                            {
                                let fname = format!("img_{id}.{ext}");
                                let abs = media_dir.join(&fname);
                                if std::fs::write(&abs, &bytes).is_ok() {
                                    let (w, h) = parse_image_dimensions(&bytes).unwrap_or((800, 600));
                                    ExportedMedia::Image {
                                        rel_path: format!("{media_folder}/{fname}"),
                                        abs_path: abs,
                                        width: w,
                                        height: h,
                                    }
                                } else {
                                    ExportedMedia::Placeholder(fallback)
                                }
                            } else {
                                ExportedMedia::Placeholder(fallback)
                            }
                        }
                        MediaJob::Video {
                            src,
                            thumb,
                            duration,
                            id,
                            fallback,
                        } => {
                            let thumb_rel = thumb.and_then(|tp| {
                                let (bytes, ext) =
                                    read_decoded_image_with_fallback(&tp, xor_hint, resources_dir)?;
                                let tfname = format!("vthumb_{id}.{ext}");
                                let tabs = media_dir.join(&tfname);
                                std::fs::write(&tabs, &bytes).ok()?;
                                Some(format!("{media_folder}/{tfname}"))
                            });
                            let ext = src
                                .extension()
                                .and_then(|e| e.to_str())
                                .filter(|s| !s.is_empty())
                                .unwrap_or("mp4");
                            let fname = format!("vid_{id}.{ext}");
                            let abs = media_dir.join(&fname);
                            if std::fs::copy(&src, &abs).is_ok() {
                                ExportedMedia::Video {
                                    rel_path: format!("{media_folder}/{fname}"),
                                    abs_path: abs,
                                    thumb_rel,
                                    duration,
                                }
                            } else {
                                ExportedMedia::Placeholder(fallback)
                            }
                        }
                        MediaJob::AudioFile {
                            src,
                            duration,
                            transcript,
                            id,
                            fallback,
                        } => {
                            let ext = src
                                .extension()
                                .and_then(|e| e.to_str())
                                .filter(|s| !s.is_empty())
                                .unwrap_or("wav");
                            let fname = format!("aud_{id}.{ext}");
                            let abs = media_dir.join(&fname);
                            if std::fs::copy(&src, &abs).is_ok() {
                                ExportedMedia::Audio {
                                    rel_path: format!("{media_folder}/{fname}"),
                                    abs_path: abs,
                                    duration,
                                    transcript,
                                }
                            } else {
                                ExportedMedia::Placeholder(fallback)
                            }
                        }
                        MediaJob::AudioDb {
                            server_id,
                            duration,
                            transcript,
                            id,
                            fallback,
                        } => {
                            if let Some(backend) = db
                                && let Ok(Some(buf)) =
                                    backend.get_media_buffer(server_id, is_open_im)
                            {
                                if let Ok(wav) =
                                    wx_media::decode_voice_to_wav(&buf, resources_dir)
                                {
                                    let fname = format!("aud_{id}.wav");
                                    let abs = media_dir.join(&fname);
                                    if std::fs::write(&abs, &wav).is_ok() {
                                        ExportedMedia::Audio {
                                            rel_path: format!("{media_folder}/{fname}"),
                                            abs_path: abs,
                                            duration,
                                            transcript,
                                        }
                                    } else {
                                        ExportedMedia::Placeholder(fallback)
                                    }
                                } else if let Ok(abs) = wx_media::export_audio_buffer(
                                    &buf,
                                    media_dir,
                                    &format!("aud_{id}"),
                                    resources_dir,
                                ) && let Some(fname) =
                                    abs.file_name().and_then(|s| s.to_str())
                                {
                                    ExportedMedia::Audio {
                                        rel_path: format!("{media_folder}/{fname}"),
                                        abs_path: abs,
                                        duration,
                                        transcript,
                                    }
                                } else {
                                    ExportedMedia::Placeholder(fallback)
                                }
                            } else {
                                ExportedMedia::Placeholder(fallback)
                            }
                        }
                        MediaJob::File {
                            src,
                            file_name,
                            file_size,
                            id,
                            fallback,
                        } => {
                            let fname = if !file_name.is_empty() {
                                format!("file_{id}_{}", sanitize_filename(&file_name))
                            } else {
                                let ext = src
                                    .extension()
                                    .and_then(|e| e.to_str())
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or("bin");
                                format!("file_{id}.{ext}")
                            };
                            let abs = media_dir.join(&fname);
                            if std::fs::copy(&src, &abs).is_ok() {
                                let resolved_name = if file_name.is_empty() {
                                    fname.clone()
                                } else {
                                    file_name
                                };
                                ExportedMedia::File {
                                    rel_path: format!("{media_folder}/{fname}"),
                                    abs_path: abs,
                                    file_name: resolved_name,
                                    file_size,
                                }
                            } else {
                                ExportedMedia::Placeholder(fallback)
                            }
                        }
                        MediaJob::EmojiLocal {
                            src,
                            description,
                            id,
                            fallback,
                        } => {
                            if let Some((bytes, ext)) =
                                read_decoded_image_with_fallback(&src, xor_hint, resources_dir)
                            {
                                let fname = format!("emo_{id}.{ext}");
                                let abs = media_dir.join(&fname);
                                if std::fs::write(&abs, &bytes).is_ok() {
                                    ExportedMedia::Emoji {
                                        src: format!("{media_folder}/{fname}"),
                                        is_local: true,
                                        description,
                                    }
                                } else {
                                    ExportedMedia::Placeholder(fallback)
                                }
                            } else {
                                ExportedMedia::Placeholder(fallback)
                            }
                        }
                    }
                };

                let done = done_ctr.fetch_add(1, Ordering::Relaxed) + 1;
                if done == total || done % step == 0 {
                    let frac = 0.05 + 0.83 * (done as f32 / total as f32);
                    options.report_progress(
                        done,
                        total,
                        frac,
                        format!("正在并行处理媒体 {done}/{total}…"),
                    );
                }
                (idx, res)
            })
            .collect();

        for (idx, media) in results {
            self.precomputed.insert(idx, media);
        }
    }

    /// Return the precomputed media result for message index `idx` (O(1)), falling back to `resolve`.
    pub fn resolve_at(&mut self, idx: usize, msg: &Message) -> ExportedMedia {
        if let Some(hit) = self.precomputed.remove(&idx) {
            return hit;
        }
        self.resolve(msg)
    }

    fn ensure_dir(&mut self) -> std::io::Result<()> {
        if !self.dir_created {
            std::fs::create_dir_all(&self.media_dir)?;
            self.dir_created = true;
        }
        Ok(())
    }

    fn next_id(&mut self, msg: &Message) -> String {
        self.seq += 1;
        if msg.server_id != 0 {
            format!("{}_{}", msg.timestamp, msg.server_id)
        } else {
            format!("{}_{}_{}", msg.timestamp, msg.local_id, self.seq)
        }
    }

    /// Resolve and (if enabled) export the media attached to `msg`.
    pub fn resolve(&mut self, msg: &Message) -> ExportedMedia {
        match &msg.payload {
            MessagePayload::Image {
                path,
                thumb_path,
                md5,
            } => {
                if !self.opts.images {
                    return ExportedMedia::Placeholder(msg.to_text());
                }
                let src = self
                    .resolve_image_source(path, thumb_path, md5)
                    .or_else(|| self.resolve_hardlink_image(md5));
                let Some(src_path) = src else {
                    return ExportedMedia::Placeholder(msg.to_text());
                };
                match self.export_image_file(&src_path, msg, "img") {
                    Some((rel_path, abs_path, width, height)) => ExportedMedia::Image {
                        rel_path,
                        abs_path,
                        width,
                        height,
                    },
                    None => ExportedMedia::Placeholder(msg.to_text()),
                }
            }
            MessagePayload::Video {
                path,
                thumb_path,
                duration,
                raw_md5,
            } => {
                if !self.opts.videos {
                    return ExportedMedia::Placeholder(msg.to_text());
                }
                let src = self
                    .resolve_raw_path(path)
                    .or_else(|| self.resolve_hardlink_video(raw_md5));
                let Some(src_path) = src else {
                    return ExportedMedia::Placeholder(msg.to_text());
                };
                let thumb_rel = self
                    .resolve_raw_path(thumb_path)
                    .and_then(|tp| self.export_image_file(&tp, msg, "vthumb"))
                    .map(|(r, _, _, _)| r);
                match self.copy_plain_file(&src_path, msg, "vid", None) {
                    Some((rel_path, abs_path)) => ExportedMedia::Video {
                        rel_path,
                        abs_path,
                        thumb_rel,
                        duration: *duration,
                    },
                    None => ExportedMedia::Placeholder(msg.to_text()),
                }
            }
            MessagePayload::Audio {
                path,
                duration,
                audio_text,
            } => {
                let transcript = if !audio_text.is_empty() {
                    audio_text.clone()
                } else if let Some(db) = &self.db {
                    db.get_audio_text(msg.server_id)
                        .ok()
                        .flatten()
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                if !self.opts.audio {
                    let ph = if transcript.is_empty() {
                        "[语音]".to_string()
                    } else {
                        format!("[语音] {transcript}")
                    };
                    return ExportedMedia::Placeholder(ph);
                }
                if let Some(src_path) = self.resolve_raw_path(path)
                    && let Some((rel_path, abs_path)) =
                        self.copy_plain_file(&src_path, msg, "aud", None)
                {
                    return ExportedMedia::Audio {
                        rel_path,
                        abs_path,
                        duration: *duration,
                        transcript,
                    };
                }
                if let Some(db) = self.db.clone()
                    && let Ok(Some(buf)) = db.get_media_buffer(msg.server_id, self.is_open_im)
                    && let Some((rel_path, abs_path)) = self.export_audio_bytes(&buf, msg)
                {
                    return ExportedMedia::Audio {
                        rel_path,
                        abs_path,
                        duration: *duration,
                        transcript,
                    };
                }
                let ph = if transcript.is_empty() {
                    "[语音]".to_string()
                } else {
                    format!("[语音] {transcript}")
                };
                ExportedMedia::Placeholder(ph)
            }
            MessagePayload::File {
                path,
                file_name,
                file_size,
                md5,
                ..
            } => {
                if !self.opts.files {
                    return ExportedMedia::Placeholder(msg.to_text());
                }
                let src = self
                    .resolve_raw_path(path)
                    .or_else(|| self.resolve_hardlink_file(md5));
                let Some(src_path) = src else {
                    return ExportedMedia::Placeholder(msg.to_text());
                };
                let preferred_name = (!file_name.is_empty()).then_some(file_name.as_str());
                match self.copy_plain_file(&src_path, msg, "file", preferred_name) {
                    Some((rel_path, abs_path)) => {
                        let resolved_name = if file_name.is_empty() {
                            abs_path
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or("attachment")
                                .to_string()
                        } else {
                            file_name.clone()
                        };
                        ExportedMedia::File {
                            rel_path,
                            abs_path,
                            file_name: resolved_name,
                            file_size: *file_size,
                        }
                    }
                    None => ExportedMedia::Placeholder(msg.to_text()),
                }
            }
            MessagePayload::Emoji {
                url,
                thumb_url,
                md5,
                description,
            } => {
                if !self.opts.emojis {
                    return ExportedMedia::Placeholder(msg.to_text());
                }
                if let Some(local_src) = self.resolve_local_emoji_by_md5(md5)
                    && let Some((rel_path, _, _, _)) = self.export_image_file(&local_src, msg, "emo")
                {
                    return ExportedMedia::Emoji {
                        src: rel_path,
                        is_local: true,
                        description: description.clone(),
                    };
                }
                let raw_candidate = if !url.is_empty() {
                    url.clone()
                } else if !thumb_url.is_empty() {
                    thumb_url.clone()
                } else if !md5.is_empty()
                    && let Some(db) = &self.db
                {
                    db.get_emoji_url(md5, false)
                        .ok()
                        .flatten()
                        .or_else(|| db.get_emoji_url(md5, true).ok().flatten())
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                let candidate = raw_candidate.replace("&amp;", "&");
                if candidate.is_empty() {
                    return ExportedMedia::Placeholder(msg.to_text());
                }
                if candidate.starts_with("http://") || candidate.starts_with("https://") {
                    return ExportedMedia::Emoji {
                        src: candidate,
                        is_local: false,
                        description: description.clone(),
                    };
                }
                if let Some(src_path) = self.resolve_raw_path(&candidate)
                    && let Some((rel_path, _, _, _)) = self.export_image_file(&src_path, msg, "emo")
                {
                    return ExportedMedia::Emoji {
                        src: rel_path,
                        is_local: true,
                        description: description.clone(),
                    };
                }
                ExportedMedia::Placeholder(msg.to_text())
            }
            _ => ExportedMedia::NotMedia,
        }
    }

    fn resolve_local_emoji_by_md5(&self, md5: &str) -> Option<PathBuf> {
        let base = self.opts.wx_dir.as_ref()?;
        let md5 = md5.trim();
        if md5.len() < 4 {
            return None;
        }
        let prefix = &md5[..2];
        let mut dirs = vec![
            base.join("FileStorage").join("CustomEmotion").join(prefix),
            base.join("FileStorage").join("CustomEmotion"),
            base.join("cache").join("Emotion"),
            base.join("emoticon"),
            base.join("msg").join("emoticon"),
        ];
        // WeChat 4.x stores cached emojis under `<wx_dir>/cache/<YYYY-MM>/Emotion/`
        let cache_root = base.join("cache");
        if let Ok(entries) = std::fs::read_dir(&cache_root) {
            for ent in entries.flatten() {
                let p = ent.path();
                if p.is_dir() {
                    let emo_dir = p.join("Emotion");
                    if emo_dir.is_dir() {
                        dirs.push(emo_dir);
                    }
                }
            }
        }
        let lower = md5.to_ascii_lowercase();
        let names = [
            format!("{md5}.gif"),
            format!("{md5}.png"),
            format!("{md5}.webp"),
            format!("{md5}.jpg"),
            md5.to_string(),
            format!("{lower}.gif"),
            format!("{lower}.png"),
            lower,
        ];
        for dir in dirs {
            if !dir.is_dir() {
                continue;
            }
            for name in &names {
                let cand = dir.join(name);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
        None
    }

    fn resolve_image_source(&self, path: &str, thumb_path: &str, _md5: &str) -> Option<PathBuf> {
        self.resolve_raw_path(path)
            .map(prefer_hd_variant)
            .or_else(|| self.resolve_raw_path(thumb_path).map(prefer_hd_variant))
    }

    fn resolve_raw_path(&self, rel_path: &str) -> Option<PathBuf> {
        if rel_path.is_empty() {
            return None;
        }
        let rel = Path::new(rel_path);
        if rel.is_absolute() && rel.exists() {
            return Some(rel.to_path_buf());
        }
        if let Some(base) = &self.opts.wx_dir {
            let c1 = base.join(rel);
            if c1.exists() {
                return Some(c1);
            }
            if let Some(parent) = base.parent() {
                let c2 = parent.join(rel);
                if c2.exists() {
                    return Some(c2);
                }
            }
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            let docs = PathBuf::from(profile)
                .join("Documents")
                .join("WeChat Files")
                .join(rel);
            if docs.exists() {
                return Some(docs);
            }
        }
        None
    }

    fn resolve_hardlink_image(&self, md5: &str) -> Option<PathBuf> {
        let base = self.opts.wx_dir.as_ref()?;
        let db = self.db.as_ref()?;
        if md5.is_empty() {
            return None;
        }
        let info = db.get_hardlink_image(md5).ok().flatten()?;
        let mut candidates = Vec::new();
        if !info.dir1.is_empty() && !info.dir2.is_empty() {
            let img_dir = base
                .join("msg")
                .join("attach")
                .join(&info.dir1)
                .join(&info.dir2)
                .join("Img");
            let base_stem = info
                .file_name
                .strip_suffix("_t.dat")
                .or_else(|| info.file_name.strip_suffix("_h.dat"))
                .or_else(|| info.file_name.strip_suffix(".dat"));
            if let Some(stem) = base_stem {
                candidates.push(img_dir.join(format!("{stem}_h.dat")));
                candidates.push(img_dir.join(format!("{stem}.dat")));
                candidates.push(img_dir.join(format!("{stem}_t.dat")));
            } else {
                candidates.push(img_dir.join(&info.file_name));
            }
        }
        candidates.push(
            base.join("FileStorage")
                .join("MsgAttach")
                .join(&info.dir1)
                .join("Image")
                .join(&info.dir2)
                .join(&info.file_name),
        );
        candidates.push(
            base.join("FileStorage")
                .join("MsgAttach")
                .join(&info.dir1)
                .join("Thumb")
                .join(&info.dir2)
                .join(&info.file_name),
        );
        candidates.push(
            base.join("FileStorage")
                .join("Image")
                .join(&info.dir2)
                .join(&info.file_name),
        );
        candidates.into_iter().find(|c| c.exists())
    }

    fn resolve_hardlink_video(&self, md5: &str) -> Option<PathBuf> {
        let base = self.opts.wx_dir.as_ref()?;
        let db = self.db.as_ref()?;
        if md5.is_empty() {
            return None;
        }
        let info = db.get_hardlink_video(md5).ok().flatten()?;
        let mut candidates = Vec::new();
        if !info.dir1.is_empty() {
            candidates.push(base.join("msg").join("video").join(&info.dir1).join(&info.file_name));
        }
        if !info.dir2.is_empty() {
            candidates.push(base.join("msg").join("video").join(&info.dir2).join(&info.file_name));
        }
        candidates.push(base.join("msg").join("video").join(&info.file_name));
        if !info.dir2.is_empty() {
            candidates.push(
                base.join("FileStorage")
                    .join("Video")
                    .join(&info.dir2)
                    .join(&info.file_name),
            );
        }
        if !info.dir1.is_empty() {
            candidates.push(
                base.join("FileStorage")
                    .join("Video")
                    .join(&info.dir1)
                    .join(&info.file_name),
            );
        }
        if !info.dir1.is_empty() && !info.dir2.is_empty() {
            candidates.push(
                base.join("FileStorage")
                    .join("Video")
                    .join(&info.dir1)
                    .join(&info.dir2)
                    .join(&info.file_name),
            );
        }
        candidates.push(base.join("FileStorage").join("Video").join(&info.file_name));
        candidates.into_iter().find(|c| c.exists())
    }

    fn resolve_hardlink_file(&self, md5: &str) -> Option<PathBuf> {
        let base = self.opts.wx_dir.as_ref()?;
        let db = self.db.as_ref()?;
        if md5.is_empty() {
            return None;
        }
        let info = db.get_hardlink_file(md5).ok().flatten()?;
        let mut candidates = Vec::new();
        if !info.dir1.is_empty() {
            candidates.push(base.join("msg").join("file").join(&info.dir1).join(&info.file_name));
        }
        if !info.dir2.is_empty() {
            candidates.push(base.join("msg").join("file").join(&info.dir2).join(&info.file_name));
        }
        candidates.push(base.join("msg").join("file").join(&info.file_name));
        if !info.dir2.is_empty() {
            candidates.push(
                base.join("FileStorage")
                    .join("File")
                    .join(&info.dir2)
                    .join(&info.file_name),
            );
        }
        if !info.dir1.is_empty() {
            candidates.push(
                base.join("FileStorage")
                    .join("File")
                    .join(&info.dir1)
                    .join(&info.file_name),
            );
        }
        candidates.push(base.join("FileStorage").join("File").join(&info.file_name));
        candidates.into_iter().find(|c| c.exists())
    }

    fn export_image_file(
        &mut self,
        src_path: &Path,
        msg: &Message,
        prefix: &str,
    ) -> Option<(String, PathBuf, u32, u32)> {
        if let Some((rel, abs)) = self.copied_cache.get(src_path).cloned() {
            let (w, h) = std::fs::read(&abs)
                .ok()
                .and_then(|b| parse_image_dimensions(&b))
                .unwrap_or((800, 600));
            return Some((rel, abs, w, h));
        }

        let (bytes, ext) = read_decoded_image_with_fallback(
            src_path,
            self.opts.xor_hint,
            self.opts.resources_dir.as_deref(),
        )?;
        self.ensure_dir().ok()?;
        let id = self.next_id(msg);
        let fname = format!("{prefix}_{id}.{ext}");
        let abs = self.media_dir.join(&fname);
        std::fs::write(&abs, &bytes).ok()?;
        let rel = format!("{}/{fname}", self.media_folder_name);
        let (w, h) = parse_image_dimensions(&bytes).unwrap_or((800, 600));
        self.copied_cache
            .insert(src_path.to_path_buf(), (rel.clone(), abs.clone()));
        Some((rel, abs, w, h))
    }

    fn copy_plain_file(
        &mut self,
        src_path: &Path,
        msg: &Message,
        prefix: &str,
        preferred_name: Option<&str>,
    ) -> Option<(String, PathBuf)> {
        if let Some(hit) = self.copied_cache.get(src_path) {
            return Some(hit.clone());
        }
        self.ensure_dir().ok()?;
        let id = self.next_id(msg);
        let fname = if let Some(pref) = preferred_name {
            let safe = sanitize_filename(pref);
            format!("{prefix}_{id}_{safe}")
        } else {
            let ext = src_path
                .extension()
                .and_then(|e| e.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("bin");
            format!("{prefix}_{id}.{ext}")
        };
        let abs = self.media_dir.join(&fname);
        std::fs::copy(src_path, &abs).ok()?;
        let rel = format!("{}/{fname}", self.media_folder_name);
        self.copied_cache
            .insert(src_path.to_path_buf(), (rel.clone(), abs.clone()));
        Some((rel, abs))
    }

    fn export_audio_bytes(&mut self, buf: &[u8], msg: &Message) -> Option<(String, PathBuf)> {
        self.ensure_dir().ok()?;
        let id = self.next_id(msg);
        if let Ok(wav) = wx_media::decode_voice_to_wav(buf, self.opts.resources_dir.as_deref()) {
            let fname = format!("aud_{id}.wav");
            let abs = self.media_dir.join(&fname);
            std::fs::write(&abs, &wav).ok()?;
            let rel = format!("{}/{fname}", self.media_folder_name);
            return Some((rel, abs));
        }
        let stem = format!("aud_{id}");
        let abs =
            wx_media::export_audio_buffer(buf, &self.media_dir, &stem, self.opts.resources_dir.as_deref())
                .ok()?;
        let fname = abs.file_name()?.to_str()?;
        let rel = format!("{}/{fname}", self.media_folder_name);
        Some((rel, abs))
    }
}

fn prefer_hd_variant(path: PathBuf) -> PathBuf {
    if let (Some(parent), Some(fname)) = (path.parent(), path.file_name().and_then(|s| s.to_str())) {
        if let Some(stem) = fname
            .strip_suffix("_t.dat")
            .or_else(|| fname.strip_suffix(".dat"))
            && !fname.ends_with("_h.dat")
        {
            let hd = parent.join(format!("{stem}_h.dat"));
            if hd.exists() {
                return hd;
            }
            if fname.ends_with("_t.dat") {
                let normal = parent.join(format!("{stem}.dat"));
                if normal.exists() {
                    return normal;
                }
            }
        }
    }
    let s = path.to_string_lossy();
    if s.contains("\\Thumb\\") {
        let upgraded = PathBuf::from(s.replacen("\\Thumb\\", "\\Image\\", 1));
        if upgraded.exists() {
            return upgraded;
        }
    } else if s.contains("/Thumb/") {
        let upgraded = PathBuf::from(s.replacen("/Thumb/", "/Image/", 1));
        if upgraded.exists() {
            return upgraded;
        }
    }
    path
}

fn sibling_fallback_paths(path: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let (Some(parent), Some(fname)) = (path.parent(), path.file_name().and_then(|s| s.to_str())) {
        if let Some(stem) = fname.strip_suffix("_h.dat") {
            let n = parent.join(format!("{stem}.dat"));
            if n.exists() {
                out.push(n);
            }
            let t = parent.join(format!("{stem}_t.dat"));
            if t.exists() {
                out.push(t);
            }
        } else if let Some(stem) = fname.strip_suffix(".dat")
            && !fname.ends_with("_t.dat")
        {
            let t = parent.join(format!("{stem}_t.dat"));
            if t.exists() {
                out.push(t);
            }
        }
    }
    let s = path.to_string_lossy();
    if s.contains("\\Image\\") {
        let fb = PathBuf::from(s.replacen("\\Image\\", "\\Thumb\\", 1));
        if fb.exists() {
            out.push(fb);
        }
    } else if s.contains("/Image/") {
        let fb = PathBuf::from(s.replacen("/Image/", "/Thumb/", 1));
        if fb.exists() {
            out.push(fb);
        }
    }
    out
}

fn read_decoded_image_once(
    path: &Path,
    xor_hint: Option<u8>,
    resources_dir: Option<&Path>,
) -> Option<(Vec<u8>, &'static str)> {
    let raw = std::fs::read(path).ok()?;
    let is_dat = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("dat"));
    let (bytes, ext) = if is_dat {
        let (b, fmt) = wx_decrypt::decode_dat_bytes(&raw, xor_hint).ok()?;
        (b, fmt.extension())
    } else {
        let fmt = wx_decrypt::detect_image_format(&raw);
        let ext = if fmt == wx_decrypt::ImageFormat::Unknown {
            match path
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase())
                .as_deref()
            {
                Some("png") => "png",
                Some("gif") => "gif",
                Some("webp") => "webp",
                Some("bmp") => "bmp",
                _ => "jpg",
            }
        } else {
            fmt.extension()
        };
        (raw, ext)
    };
    if bytes.starts_with(b"wxgf") {
        return decode_wxgf_to_png(&bytes, resources_dir).map(|png| (png, "png"));
    }
    Some((bytes, ext))
}

fn read_decoded_image_with_fallback(
    path: &Path,
    xor_hint: Option<u8>,
    resources_dir: Option<&Path>,
) -> Option<(Vec<u8>, &'static str)> {
    if let Some(res) = read_decoded_image_once(path, xor_hint, resources_dir) {
        return Some(res);
    }
    for fb in sibling_fallback_paths(path) {
        if let Some(res) = read_decoded_image_once(&fb, xor_hint, resources_dir) {
            return Some(res);
        }
    }
    None
}

fn decode_wxgf_to_png(data: &[u8], resources_dir: Option<&Path>) -> Option<Vec<u8>> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let hevc = extract_wxgf_hevc(data)?;
    let ffmpeg = wx_media::find_ffmpeg(resources_dir)?;
    let mut cmd = Command::new(ffmpeg);
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "hevc",
        "-i",
        "pipe:0",
        "-frames:v",
        "1",
        "-f",
        "image2pipe",
        "-vcodec",
        "png",
        "pipe:1",
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(&hevc);
    }
    let out = child.wait_with_output().ok()?;
    if out.status.success() && out.stdout.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(out.stdout)
    } else {
        None
    }
}

fn extract_wxgf_hevc(data: &[u8]) -> Option<Vec<u8>> {
    if !data.starts_with(b"wxgf") || data.len() < 24 {
        return None;
    }
    for i in 4..data.len().saturating_sub(5) {
        if data[i] == 0
            && data[i + 1] == 0
            && data[i + 2] == 0
            && data[i + 3] == 1
            && (data[i + 4] == 0x40 || data[i + 4] == 0x42)
        {
            return Some(data[i..].to_vec());
        }
    }
    for i in 8..data.len().saturating_sub(6) {
        if data[i] == 0x40 && data[i + 1] == 0x01 && i >= 4 {
            let nal_len =
                u32::from_be_bytes([data[i - 4], data[i - 3], data[i - 2], data[i - 1]]) as usize;
            if (8..=1024).contains(&nal_len) && i + nal_len <= data.len() {
                let mut out = Vec::with_capacity(data.len() - (i - 4) + 32);
                let mut pos = i - 4;
                while pos + 4 < data.len() {
                    let len = u32::from_be_bytes([
                        data[pos],
                        data[pos + 1],
                        data[pos + 2],
                        data[pos + 3],
                    ]) as usize;
                    pos += 4;
                    if len == 0 || pos + len > data.len() {
                        break;
                    }
                    out.extend_from_slice(&[0, 0, 0, 1]);
                    out.extend_from_slice(&data[pos..pos + len]);
                    pos += len;
                }
                if !out.is_empty() {
                    return Some(out);
                }
            }
        }
    }
    None
}

/// Lightweight pure-Rust header parser for PNG, GIF, JPEG, and WebP dimensions.
pub fn parse_image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    // PNG
    if bytes.len() >= 24 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        if w > 0 && h > 0 {
            return Some((w, h));
        }
    }
    // GIF
    if bytes.len() >= 10 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        let w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
        if w > 0 && h > 0 {
            return Some((w, h));
        }
    }
    // JPEG
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let mut i = 2usize;
        while i + 9 < bytes.len() {
            if bytes[i] != 0xFF {
                i += 1;
                continue;
            }
            while i < bytes.len() && bytes[i] == 0xFF {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            let marker = bytes[i];
            i += 1;
            if matches!(marker, 0xD8 | 0xD9 | 0x01) || (0xD0..=0xD7).contains(&marker) {
                continue;
            }
            if i + 2 > bytes.len() {
                break;
            }
            let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
            if seg_len < 2 || i + seg_len > bytes.len() {
                break;
            }
            if matches!(
                marker,
                0xC0 | 0xC1 | 0xC2 | 0xC3 | 0xC5 | 0xC6 | 0xC7 | 0xC9 | 0xCA | 0xCB | 0xCD | 0xCE | 0xCF
            ) && seg_len >= 7
            {
                let h = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
                let w = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
                if w > 0 && h > 0 {
                    return Some((w, h));
                }
            }
            i += seg_len;
        }
    }
    // WebP (VP8X / VP8 / VP8L)
    if bytes.len() >= 30 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        if &bytes[12..16] == b"VP8X" {
            let w = 1 + (bytes[24] as u32 | ((bytes[25] as u32) << 8) | ((bytes[26] as u32) << 16));
            let h = 1 + (bytes[27] as u32 | ((bytes[28] as u32) << 8) | ((bytes[29] as u32) << 16));
            return Some((w, h));
        } else if &bytes[12..16] == b"VP8 " && bytes[23] == 0x9D && bytes[24] == 0x01 && bytes[25] == 0x2A {
            let w = (u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF) as u32;
            let h = (u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF) as u32;
            if w > 0 && h > 0 {
                return Some((w, h));
            }
        } else if &bytes[12..16] == b"VP8L" && bytes[20] == 0x2F {
            let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
            let w = (bits & 0x3FFF) + 1;
            let h = ((bits >> 14) & 0x3FFF) + 1;
            return Some((w, h));
        }
    }
    None
}
