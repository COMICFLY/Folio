//! Non-blocking background `.dat` & image decoder + true-LRU `egui::TextureHandle` caches
//! (separate pools for contact avatars and chat images so visible textures never thrash).

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use wx_core::DataBaseBackend;

pub enum ImageStatus<'a> {
    Ready(&'a TextureHandle),
    Loading,
    Missing,
}

enum DecodeReq {
    File {
        cache_key: String,
        path: PathBuf,
        xor_hint: Option<u8>,
        max_dim: u32,
    },
    Avatar {
        cache_key: String,
        wxid: String,
        db: Arc<dyn DataBaseBackend>,
    },
}

struct DecodeResp {
    cache_key: String,
    is_avatar: bool,
    image: Option<ColorImage>,
}

struct LruPool {
    map: HashMap<String, (TextureHandle, u64)>,
    clock: u64,
    cap: usize,
}

impl LruPool {
    fn new(cap: usize) -> Self {
        Self {
            map: HashMap::new(),
            clock: 0,
            cap,
        }
    }

    fn get(&mut self, key: &str) -> Option<&TextureHandle> {
        if self.map.contains_key(key) {
            self.clock += 1;
            let entry = self.map.get_mut(key).unwrap();
            entry.1 = self.clock;
            Some(&entry.0)
        } else {
            None
        }
    }

    fn insert(&mut self, key: String, handle: TextureHandle) {
        self.clock += 1;
        if self.map.len() >= self.cap
            && !self.map.contains_key(&key)
            && let Some(oldest_key) = self
                .map
                .iter()
                .min_by_key(|(_, (_, ts))| *ts)
                .map(|(k, _)| k.clone())
        {
            self.map.remove(&oldest_key);
        }
        self.map.insert(key, (handle, self.clock));
    }
}

pub struct ImageCache {
    avatars: LruPool,
    images: LruPool,
    emojis: HashMap<String, TextureHandle>,
    emoji_index: Option<HashMap<String, PathBuf>>,
    hardlink_cache: HashMap<String, Option<PathBuf>>,
    pending: HashSet<String>,
    missing: HashSet<String>,
    req_tx: Sender<DecodeReq>,
    resp_rx: Receiver<DecodeResp>,
}

impl ImageCache {
    pub fn new() -> Self {
        let (req_tx, req_rx) = mpsc::channel::<DecodeReq>();
        let (resp_tx, resp_rx) = mpsc::channel::<DecodeResp>();

        std::thread::spawn(move || {
            while let Ok(req) = req_rx.recv() {
                let resp = match req {
                    DecodeReq::File {
                        cache_key,
                        path,
                        xor_hint,
                        max_dim,
                    } => DecodeResp {
                        cache_key,
                        is_avatar: false,
                        image: decode_image_file(&path, xor_hint, max_dim),
                    },
                    DecodeReq::Avatar {
                        cache_key,
                        wxid,
                        db,
                    } => DecodeResp {
                        cache_key,
                        is_avatar: true,
                        image: db
                            .get_avatar_buffer(&wxid)
                            .ok()
                            .flatten()
                            .and_then(|bytes| decode_raw_image(&bytes, 80)),
                    },
                };
                if resp_tx.send(resp).is_err() {
                    break;
                }
            }
        });

        Self {
            avatars: LruPool::new(512),
            images: LruPool::new(256),
            emojis: HashMap::new(),
            emoji_index: None,
            hardlink_cache: HashMap::new(),
            pending: HashSet::new(),
            missing: HashSet::new(),
            req_tx,
            resp_rx,
        }
    }

    fn ensure_emoji_index(&mut self, resources_dir: &str) {
        if self.emoji_index.is_some() {
            return;
        }
        let mut map = HashMap::new();
        let mut candidates = Vec::new();
        if !resources_dir.is_empty() {
            candidates.push(PathBuf::from(resources_dir).join("emoji"));
        }
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            candidates.push(dir.join("_internal").join("exporter").join("resources").join("emoji"));
            if let Some(p) = dir.parent() {
                candidates.push(p.join("_internal").join("exporter").join("resources").join("emoji"));
            }
        }
        for dir in candidates {
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("png"))
                        && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                    {
                        map.entry(stem.to_string()).or_insert(path);
                    }
                }
                if !map.is_empty() {
                    break;
                }
            }
        }
        self.emoji_index = Some(map);
    }

    /// Check if `name` (inside `[name]`) is an official WeChat emoji and return its cached GPU texture.
    pub fn get_wechat_emoji(
        &mut self,
        ctx: &egui::Context,
        resources_dir: &str,
        name: &str,
    ) -> Option<egui::TextureId> {
        if let Some(tex) = self.emojis.get(name) {
            return Some(tex.id());
        }
        self.ensure_emoji_index(resources_dir);
        let path = self.emoji_index.as_ref()?.get(name)?.clone();
        let bytes = std::fs::read(&path).ok()?;
        let color_img = decode_raw_image(&bytes, 48)?;
        let handle = ctx.load_texture(format!("wx_emoji:{name}"), color_img, TextureOptions::LINEAR);
        let id = handle.id();
        self.emojis.insert(name.to_string(), handle);
        Some(id)
    }

    pub fn has_wechat_emoji(&mut self, resources_dir: &str, name: &str) -> bool {
        self.ensure_emoji_index(resources_dir);
        self.emoji_index
            .as_ref()
            .is_some_and(|m| m.contains_key(name))
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Poll completed background decodes and upload them as GPU textures.
    pub fn poll(&mut self, ctx: &egui::Context) -> bool {
        let mut updated = false;
        while let Ok(resp) = self.resp_rx.try_recv() {
            self.pending.remove(&resp.cache_key);
            updated = true;
            if let Some(color_img) = resp.image {
                let handle =
                    ctx.load_texture(&resp.cache_key, color_img, TextureOptions::LINEAR);
                if resp.is_avatar {
                    self.avatars.insert(resp.cache_key, handle);
                } else {
                    self.images.insert(resp.cache_key, handle);
                }
            } else {
                self.missing.insert(resp.cache_key);
            }
        }
        updated
    }

    /// Check if a file texture is already decoded without enqueueing a new background decode.
    pub fn peek_file_texture(&mut self, path: &Path, max_dim: u32) -> ImageStatus<'_> {
        let key = format!("file:{}:{}", max_dim, path.display());
        if self.images.map.contains_key(&key) {
            return ImageStatus::Ready(self.images.get(&key).unwrap());
        }
        if self.missing.contains(&key) {
            return ImageStatus::Missing;
        }
        ImageStatus::Loading
    }

    /// Request or fetch a decoded `.dat`/image file texture.
    pub fn get_file_texture(
        &mut self,
        path: &Path,
        xor_hint: Option<u8>,
        max_dim: u32,
    ) -> ImageStatus<'_> {
        let key = format!("file:{}:{}", max_dim, path.display());
        if self.images.map.contains_key(&key) {
            return ImageStatus::Ready(self.images.get(&key).unwrap());
        }
        if self.missing.contains(&key) {
            return ImageStatus::Missing;
        }
        if !self.pending.contains(&key) {
            self.pending.insert(key.clone());
            let _ = self.req_tx.send(DecodeReq::File {
                cache_key: key,
                path: path.to_path_buf(),
                xor_hint,
                max_dim,
            });
        }
        ImageStatus::Loading
    }

    /// Return an already-cached avatar without enqueueing a DB/image decode (for off-screen rows).
    pub fn peek_avatar(&mut self, wxid: &str) -> Option<&TextureHandle> {
        let key = format!("avatar:{wxid}");
        if self.avatars.map.contains_key(&key) {
            self.avatars.get(&key)
        } else {
            None
        }
    }

    /// Request or fetch a contact avatar texture (only call for VISIBLE rows!).
    pub fn get_avatar(
        &mut self,
        wxid: &str,
        db: Option<&Arc<dyn DataBaseBackend>>,
    ) -> Option<&TextureHandle> {
        let key = format!("avatar:{wxid}");
        if self.avatars.map.contains_key(&key) {
            return self.avatars.get(&key);
        }
        if self.missing.contains(&key) {
            return None;
        }
        if !self.pending.contains(&key)
            && let Some(backend) = db
        {
            self.pending.insert(key.clone());
            let _ = self.req_tx.send(DecodeReq::Avatar {
                cache_key: key,
                wxid: wxid.to_string(),
                db: backend.clone(),
            });
        }
        None
    }
    /// Cached lookup of a WeChat image or video file via `HardLinkImage.db` / `HardLinkVideo.db`
    /// when `BytesExtra` path is empty or moved.
    pub fn resolve_hardlink_media(
        &mut self,
        wx_dir: &str,
        md5: &str,
        is_video: bool,
        db: Option<&Arc<dyn DataBaseBackend>>,
    ) -> Option<PathBuf> {
        if md5.is_empty() || wx_dir.is_empty() {
            return None;
        }
        let cache_key = if is_video {
            format!("hlv:{md5}")
        } else {
            format!("hli:{md5}")
        };
        if let Some(cached) = self.hardlink_cache.get(&cache_key) {
            return cached.clone();
        }
        let mut found = None;
        if let Some(backend) = db {
            let hl = if is_video {
                backend.get_hardlink_video(md5).ok().flatten()
            } else {
                backend.get_hardlink_image(md5).ok().flatten()
            };
            if let Some(info) = hl {
                let base = Path::new(wx_dir);
                let rel_candidates: Vec<PathBuf> = if is_video {
                    let mut v = Vec::new();
                    // Weixin v4: `msg/video/<YYYY-MM>/<file_name>`
                    if !info.dir1.is_empty() {
                        v.push(base.join("msg").join("video").join(&info.dir1).join(&info.file_name));
                    }
                    if !info.dir2.is_empty() {
                        v.push(base.join("msg").join("video").join(&info.dir2).join(&info.file_name));
                    }
                    v.push(base.join("msg").join("video").join(&info.file_name));
                    // WeChat v3: `FileStorage/Video/...`
                    if !info.dir2.is_empty() {
                        v.push(
                            base.join("FileStorage")
                                .join("Video")
                                .join(&info.dir2)
                                .join(&info.file_name),
                        );
                    }
                    if !info.dir1.is_empty() {
                        v.push(
                            base.join("FileStorage")
                                .join("Video")
                                .join(&info.dir1)
                                .join(&info.file_name),
                        );
                    }
                    if !info.dir1.is_empty() && !info.dir2.is_empty() {
                        v.push(
                            base.join("FileStorage")
                                .join("Video")
                                .join(&info.dir1)
                                .join(&info.dir2)
                                .join(&info.file_name),
                        );
                    }
                    v.push(base.join("FileStorage").join("Video").join(&info.file_name));
                    v
                } else {
                    let mut v = Vec::new();
                    // Weixin v4: `msg/attach/<dir1>/<YYYY-MM>/Img/<file_name>`
                    if !info.dir1.is_empty() && !info.dir2.is_empty() {
                        v.push(
                            base.join("msg")
                                .join("attach")
                                .join(&info.dir1)
                                .join(&info.dir2)
                                .join("Img")
                                .join(&info.file_name),
                        );
                        if let Some(stem) = info.file_name.strip_suffix(".dat") {
                            v.push(
                                base.join("msg")
                                    .join("attach")
                                    .join(&info.dir1)
                                    .join(&info.dir2)
                                    .join("Img")
                                    .join(format!("{stem}_t.dat")),
                            );
                        }
                    }
                    // WeChat v3: `FileStorage/MsgAttach/...`
                    v.push(
                        base.join("FileStorage")
                            .join("MsgAttach")
                            .join(&info.dir1)
                            .join("Image")
                            .join(&info.dir2)
                            .join(&info.file_name),
                    );
                    v.push(
                        base.join("FileStorage")
                            .join("MsgAttach")
                            .join(&info.dir1)
                            .join("Thumb")
                            .join(&info.dir2)
                            .join(&info.file_name),
                    );
                    v.push(
                        base.join("FileStorage")
                            .join("Image")
                            .join(&info.dir2)
                            .join(&info.file_name),
                    );
                    v
                };
                for c in rel_candidates {
                    if c.exists() {
                        found = Some(c);
                        break;
                    }
                }
            }
        }
        self.hardlink_cache.insert(cache_key, found.clone());
        found
    }

    /// Cached lookup of a WeChat file attachment via `HardLinkFile.db` (v3) or `hardlink.db` (v4).
    pub fn resolve_hardlink_file(
        &mut self,
        wx_dir: &str,
        md5: &str,
        db: Option<&Arc<dyn DataBaseBackend>>,
    ) -> Option<PathBuf> {
        if md5.is_empty() || wx_dir.is_empty() {
            return None;
        }
        let cache_key = format!("hlf:{md5}");
        if let Some(cached) = self.hardlink_cache.get(&cache_key) {
            return cached.clone();
        }
        let mut found = None;
        if let Some(backend) = db
            && let Ok(Some(info)) = backend.get_hardlink_file(md5)
        {
            let base = Path::new(wx_dir);
            let mut candidates = Vec::new();
            // Weixin v4: `msg/file/<YYYY-MM>/<file_name>`
            if !info.dir1.is_empty() {
                candidates.push(base.join("msg").join("file").join(&info.dir1).join(&info.file_name));
            }
            if !info.dir2.is_empty() {
                candidates.push(base.join("msg").join("file").join(&info.dir2).join(&info.file_name));
            }
            candidates.push(base.join("msg").join("file").join(&info.file_name));
            // WeChat v3: `FileStorage/File/<YYYY-MM>/<file_name>`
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
            for c in candidates {
                if c.exists() {
                    found = Some(c);
                    break;
                }
            }
        }
        self.hardlink_cache.insert(cache_key, found.clone());
        found
    }
}

/// Resolve a WeChat `BytesExtra` relative path against `wx_dir` and its parent (`WeChat Files`).
pub fn resolve_media_path(wx_dir: &str, rel_path: &str) -> Option<PathBuf> {
    if rel_path.is_empty() {
        return None;
    }
    let rel = Path::new(rel_path);
    if rel.is_absolute() && rel.exists() {
        return Some(rel.to_path_buf());
    }
    if !wx_dir.is_empty() {
        let base = Path::new(wx_dir);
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

pub fn read_decoded_image_bytes(path: &Path, xor_hint: Option<u8>) -> Option<(Vec<u8>, &'static str)> {
    let raw = std::fs::read(path).ok()?;
    let is_dat = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("dat"));
    if is_dat {
        let (bytes, fmt) = wx_decrypt::decode_dat_bytes(&raw, xor_hint).ok()?;
        Some((bytes, fmt.extension()))
    } else {
        let fmt = wx_decrypt::detect_image_format(&raw);
        Some((raw, fmt.extension()))
    }
}

fn decode_image_file(path: &Path, xor_hint: Option<u8>, max_dim: u32) -> Option<ColorImage> {
    let (bytes, _) = read_decoded_image_bytes(path, xor_hint)?;
    decode_raw_image(&bytes, max_dim)
}

fn decode_raw_image(bytes: &[u8], max_dim: u32) -> Option<ColorImage> {
    let img = image::load_from_memory(bytes).ok()?;
    let resized = if max_dim > 0 && (img.width() > max_dim || img.height() > max_dim) {
        img.resize(max_dim, max_dim, image::imageops::FilterType::Lanczos3)
    } else {
        img
    };
    let rgba = resized.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}
