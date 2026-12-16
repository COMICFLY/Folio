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

enum RemoteReq {
    Sticker {
        cache_key: String,
        md5: String,
        url: String,
        thumb_url: String,
        wx_dir: String,
        db: Option<Arc<dyn DataBaseBackend>>,
    },
    AvatarUrl {
        cache_key: String,
        wxid: String,
        urls: Vec<String>,
    },
}

struct DecodeResp {
    cache_key: String,
    is_avatar: bool,
    image: Option<ColorImage>,
    sticker_frames: Option<Vec<(ColorImage, f32)>>,
}

struct StickerEntry {
    frames: Vec<(TextureHandle, f32)>,
    total_duration: f32,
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
    stickers: HashMap<String, (StickerEntry, u64)>,
    sticker_clock: u64,
    emojis: HashMap<String, TextureHandle>,
    emoji_index: Option<HashMap<String, PathBuf>>,
    hardlink_cache: HashMap<String, Option<PathBuf>>,
    pending: HashSet<String>,
    missing: HashSet<String>,
    req_tx: Sender<DecodeReq>,
    remote_tx: Sender<RemoteReq>,
    resp_rx: Receiver<DecodeResp>,
}

impl ImageCache {
    pub fn new() -> Self {
        let (req_tx, req_rx) = mpsc::channel::<DecodeReq>();
        let (remote_tx, remote_rx) = mpsc::channel::<RemoteReq>();
        let (resp_tx, resp_rx) = mpsc::channel::<DecodeResp>();
        let remote_resp_tx = resp_tx.clone();
        let local_to_remote_tx = remote_tx.clone();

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
                        sticker_frames: None,
                    },
                    DecodeReq::Avatar {
                        cache_key,
                        wxid,
                        db,
                    } => {
                        let local_img = db
                            .get_avatar_buffer(&wxid)
                            .ok()
                            .flatten()
                            .and_then(|bytes| decode_raw_image(&bytes, 80))
                            .or_else(|| {
                                let cp = avatar_disk_cache_path(&wxid)?;
                                let bytes = std::fs::read(cp).ok()?;
                                decode_raw_image(&bytes, 80)
                            });
                        if local_img.is_none()
                            && let Ok(Some(contact)) = db.get_contact_by_username(&wxid)
                        {
                            let mut urls = Vec::new();
                            for raw in [&contact.small_head_img_url, &contact.big_head_img_url] {
                                let u = raw.trim().replace("&amp;", "&");
                                if (u.starts_with("http://") || u.starts_with("https://"))
                                    && !urls.contains(&u)
                                {
                                    urls.push(u);
                                }
                            }
                            if !urls.is_empty()
                                && local_to_remote_tx
                                    .send(RemoteReq::AvatarUrl {
                                        cache_key: cache_key.clone(),
                                        wxid,
                                        urls,
                                    })
                                    .is_ok()
                            {
                                continue;
                            }
                        }
                        DecodeResp {
                            cache_key,
                            is_avatar: true,
                            image: local_img,
                            sticker_frames: None,
                        }
                    }
                };
                if resp_tx.send(resp).is_err() {
                    break;
                }
            }
        });

        // Dedicated remote worker so CDN fetches (stickers & avatar URLs) never block local images.
        std::thread::spawn(move || {
            while let Ok(req) = remote_rx.recv() {
                let resp = match req {
                    RemoteReq::Sticker {
                        cache_key,
                        md5,
                        url,
                        thumb_url,
                        wx_dir,
                        db,
                    } => DecodeResp {
                        cache_key,
                        is_avatar: false,
                        image: None,
                        sticker_frames: load_sticker_frames(
                            &wx_dir,
                            &md5,
                            &url,
                            &thumb_url,
                            db.as_ref(),
                        ),
                    },
                    RemoteReq::AvatarUrl {
                        cache_key,
                        wxid,
                        urls,
                    } => {
                        let mut decoded = None;
                        let cache_path = avatar_disk_cache_path(&wxid);
                        for u in urls {
                            if let Some(bytes) = fetch_remote_bytes(&u)
                                && let Some(img) = decode_raw_image(&bytes, 80)
                            {
                                if let Some(ref cp) = cache_path {
                                    if let Some(parent) = cp.parent() {
                                        let _ = std::fs::create_dir_all(parent);
                                    }
                                    let _ = std::fs::write(cp, &bytes);
                                }
                                decoded = Some(img);
                                break;
                            }
                        }
                        DecodeResp {
                            cache_key,
                            is_avatar: true,
                            image: decoded,
                            sticker_frames: None,
                        }
                    }
                };
                if remote_resp_tx.send(resp).is_err() {
                    break;
                }
            }
        });

        Self {
            avatars: LruPool::new(512),
            images: LruPool::new(256),
            stickers: HashMap::new(),
            sticker_clock: 0,
            emojis: HashMap::new(),
            emoji_index: None,
            hardlink_cache: HashMap::new(),
            pending: HashSet::new(),
            missing: HashSet::new(),
            req_tx,
            remote_tx,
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
            if let Some(frames) = resp.sticker_frames {
                if frames.is_empty() {
                    self.missing.insert(resp.cache_key);
                } else {
                    let mut tex_frames = Vec::with_capacity(frames.len());
                    let mut total_dur = 0.0_f32;
                    for (fi, (color_img, delay)) in frames.into_iter().enumerate() {
                        let name = format!("{}#f{fi}", resp.cache_key);
                        let handle = ctx.load_texture(name, color_img, TextureOptions::LINEAR);
                        total_dur += delay;
                        tex_frames.push((handle, delay));
                    }
                    self.sticker_clock += 1;
                    if self.stickers.len() >= 96
                        && !self.stickers.contains_key(&resp.cache_key)
                        && let Some(oldest) = self
                            .stickers
                            .iter()
                            .min_by_key(|(_, (_, ts))| *ts)
                            .map(|(k, _)| k.clone())
                    {
                        self.stickers.remove(&oldest);
                    }
                    self.stickers.insert(
                        resp.cache_key,
                        (
                            StickerEntry {
                                frames: tex_frames,
                                total_duration: total_dur,
                            },
                            self.sticker_clock,
                        ),
                    );
                }
            } else if let Some(color_img) = resp.image {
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

    /// Fetch or enqueue a sticker / animated emoji (supports local cache, disk cache, remote CDN,
    /// and multi-frame GIF playback).
    #[allow(clippy::too_many_arguments)]
    pub fn get_sticker(
        &mut self,
        ctx: &egui::Context,
        wx_dir: &str,
        md5: &str,
        url: &str,
        thumb_url: &str,
        db: Option<&Arc<dyn DataBaseBackend>>,
        near_view: bool,
    ) -> ImageStatus<'_> {
        let key = if !md5.is_empty() {
            format!("sticker:{md5}")
        } else if !url.is_empty() {
            format!("sticker_u:{url}")
        } else if !thumb_url.is_empty() {
            format!("sticker_t:{thumb_url}")
        } else {
            return ImageStatus::Missing;
        };

        if self.stickers.contains_key(&key) {
            self.sticker_clock += 1;
            let clock = self.sticker_clock;
            let entry = self.stickers.get_mut(&key).unwrap();
            entry.1 = clock;
            let st = &entry.0;
            if st.frames.len() <= 1 || st.total_duration <= 0.0 {
                return ImageStatus::Ready(&st.frames[0].0);
            }
            let now = ctx.input(|i| i.time);
            let t = (now % st.total_duration as f64) as f32;
            let mut acc = 0.0_f32;
            let mut chosen = 0usize;
            let mut next_wait = 0.08_f32;
            for (idx, (_, dur)) in st.frames.iter().enumerate() {
                acc += *dur;
                if t < acc {
                    chosen = idx;
                    next_wait = (acc - t).clamp(0.02, 0.5);
                    break;
                }
            }
            ctx.request_repaint_after(std::time::Duration::from_secs_f32(next_wait));
            return ImageStatus::Ready(&st.frames[chosen].0);
        }

        if self.missing.contains(&key) {
            return ImageStatus::Missing;
        }
        if near_view && !self.pending.contains(&key) {
            self.pending.insert(key.clone());
            let _ = self.remote_tx.send(RemoteReq::Sticker {
                cache_key: key,
                md5: md5.to_string(),
                url: url.to_string(),
                thumb_url: thumb_url.to_string(),
                wx_dir: wx_dir.to_string(),
                db: db.cloned(),
            });
        }
        ImageStatus::Loading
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
                    // Weixin v4: prefer HD (`_h.dat`) -> normal (`.dat`) -> thumbnail (`_t.dat`)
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
                            v.push(img_dir.join(format!("{stem}_h.dat")));
                            v.push(img_dir.join(format!("{stem}.dat")));
                            v.push(img_dir.join(format!("{stem}_t.dat")));
                        } else {
                            v.push(img_dir.join(&info.file_name));
                        }
                    }
                    // WeChat v3: `FileStorage/MsgAttach/...` (prefer `Image` over `Thumb`)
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

/// When a higher-resolution sibling exists on disk (Weixin v4 `_h.dat` / `.dat`, or WeChat v3
/// `Image/` alongside `Thumb/`), prefer it automatically so previews and lightbox stay sharp.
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
    // WeChat v3: if path points inside `...\Thumb\...`, upgrade to sibling `...\Image\...` if present
    let s = path.to_string_lossy();
    if s.contains("\\Thumb\\") || s.contains("/Thumb/") {
        let upgraded = if s.contains("\\Thumb\\") {
            PathBuf::from(s.replacen("\\Thumb\\", "\\Image\\", 1))
        } else {
            PathBuf::from(s.replacen("/Thumb/", "/Image/", 1))
        };
        if upgraded.exists() {
            return upgraded;
        }
    }
    path
}

/// Resolve a WeChat `BytesExtra` relative path against `wx_dir` and its parent (`WeChat Files`).
pub fn resolve_media_path(wx_dir: &str, rel_path: &str) -> Option<PathBuf> {
    if rel_path.is_empty() {
        return None;
    }
    let rel = Path::new(rel_path);
    if rel.is_absolute() && rel.exists() {
        return Some(prefer_hd_variant(rel.to_path_buf()));
    }
    if !wx_dir.is_empty() {
        let base = Path::new(wx_dir);
        let c1 = base.join(rel);
        if c1.exists() {
            return Some(prefer_hd_variant(c1));
        }
        if let Some(parent) = base.parent() {
            let c2 = parent.join(rel);
            if c2.exists() {
                return Some(prefer_hd_variant(c2));
            }
        }
    }
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let docs = PathBuf::from(profile)
            .join("Documents")
            .join("WeChat Files")
            .join(rel);
        if docs.exists() {
            return Some(prefer_hd_variant(docs));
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
    let (bytes, ext) = if is_dat {
        let (b, fmt) = wx_decrypt::decode_dat_bytes(&raw, xor_hint).ok()?;
        (b, fmt.extension())
    } else {
        let fmt = wx_decrypt::detect_image_format(&raw);
        (raw, fmt.extension())
    };
    if bytes.starts_with(b"wxgf")
        && let Some(png) = decode_wxgf_to_png(&bytes)
    {
        return Some((png, "png"));
    }
    Some((bytes, ext))
}

/// Extract an Annex-B HEVC bitstream from a WeChat `wxgf` container and decode its first frame
/// via `ffmpeg` (when available on PATH, with `CREATE_NO_WINDOW` on Windows).
fn decode_wxgf_to_png(data: &[u8]) -> Option<Vec<u8>> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let hevc = extract_wxgf_hevc(data)?;
    let mut cmd = Command::new("ffmpeg");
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
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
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
    // 1. Direct Annex-B start code followed by HEVC VPS (0x40) or SPS (0x42)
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
    // 2. Length-prefixed HVCC NAL units (4-byte big-endian length + 0x40 0x01 VPS)
    for i in 8..data.len().saturating_sub(6) {
        if data[i] == 0x40 && data[i + 1] == 0x01 && i >= 4 {
            let nal_len =
                u32::from_be_bytes([data[i - 4], data[i - 3], data[i - 2], data[i - 1]]) as usize;
            if nal_len >= 8 && nal_len <= 1024 && i + nal_len <= data.len() {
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

/// Ordered fallback siblings when a primary `.dat` (e.g. `wxgf` without ffmpeg) cannot be decoded.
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

fn decode_image_file(path: &Path, xor_hint: Option<u8>, max_dim: u32) -> Option<ColorImage> {
    if let Some((bytes, _)) = read_decoded_image_bytes(path, xor_hint)
        && let Some(img) = decode_raw_image(&bytes, max_dim)
    {
        return Some(img);
    }
    for fb in sibling_fallback_paths(path) {
        if let Some((bytes, _)) = read_decoded_image_bytes(&fb, xor_hint)
            && let Some(img) = decode_raw_image(&bytes, max_dim)
        {
            return Some(img);
        }
    }
    None
}

fn decode_raw_image(bytes: &[u8], max_dim: u32) -> Option<ColorImage> {
    let img = image::load_from_memory(bytes).ok()?;
    let (w, h) = (img.width(), img.height());
    let resized = if max_dim > 0 && (w > max_dim || h > max_dim) {
        // For tall/wide screenshots, keep the short side crisp (up to 512px) while
        // respecting the 4096px GPU texture limit so narrow text isn't crushed.
        let long = w.max(h) as f32;
        let short = w.min(h) as f32;
        let eff_max = if short > 0.0 && (long / short) > 2.2 {
            let target_short = short.min(512.0);
            let needed_long = (target_short * (long / short)).ceil() as u32;
            needed_long.max(max_dim).min(4096)
        } else {
            max_dim
        };
        if w > eff_max || h > eff_max {
            img.resize(eff_max, eff_max, image::imageops::FilterType::Lanczos3)
        } else {
            img
        }
    } else {
        img
    };
    let rgba = resized.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}

fn load_sticker_frames(
    wx_dir: &str,
    md5: &str,
    url: &str,
    thumb_url: &str,
    db: Option<&Arc<dyn DataBaseBackend>>,
) -> Option<Vec<(ColorImage, f32)>> {
    // 1. Local WeChat emoji cache by md5
    if let Some(local_path) = resolve_local_emoji_by_md5(wx_dir, md5)
        && let Some((bytes, _)) = read_decoded_image_bytes(&local_path, None)
        && let Some(frames) = decode_sticker_frames(&bytes, 180)
    {
        return Some(frames);
    }

    // 2. Local file path in `url` / `thumb_url` (e.g. re-imported archive)
    for cand in [url, thumb_url] {
        if !cand.is_empty() && !cand.starts_with("http://") && !cand.starts_with("https://") {
            let p = Path::new(cand);
            if p.is_file()
                && let Some((bytes, _)) = read_decoded_image_bytes(p, None)
                && let Some(frames) = decode_sticker_frames(&bytes, 180)
            {
                return Some(frames);
            }
        }
    }

    // 3. Folio persistent disk cache so remote stickers download at most once
    let cache_path = sticker_disk_cache_path(md5, url);
    if let Some(ref cp) = cache_path
        && cp.is_file()
        && let Ok(bytes) = std::fs::read(cp)
        && let Some(frames) = decode_sticker_frames(&bytes, 180)
    {
        return Some(frames);
    }

    // 4. Remote CDN fetch (silent, no console window)
    let mut urls: Vec<String> = Vec::new();
    for raw in [url, thumb_url] {
        let u = raw.replace("&amp;", "&");
        if (u.starts_with("http://") || u.starts_with("https://")) && !urls.contains(&u) {
            urls.push(u);
        }
    }
    if !md5.is_empty()
        && let Some(backend) = db
    {
        for thumb in [false, true] {
            if let Ok(Some(raw)) = backend.get_emoji_url(md5, thumb) {
                let u = raw.replace("&amp;", "&");
                if (u.starts_with("http://") || u.starts_with("https://")) && !urls.contains(&u) {
                    urls.push(u);
                }
            }
        }
    }

    for remote in urls {
        if let Some(bytes) = fetch_remote_bytes(&remote)
            && let Some(frames) = decode_sticker_frames(&bytes, 180)
        {
            if let Some(ref cp) = cache_path {
                if let Some(parent) = cp.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(cp, &bytes);
            }
            return Some(frames);
        }
    }
    None
}

fn resolve_local_emoji_by_md5(wx_dir: &str, md5: &str) -> Option<PathBuf> {
    if wx_dir.is_empty() {
        return None;
    }
    let md5 = md5.trim();
    if md5.len() < 4 {
        return None;
    }
    let base = Path::new(wx_dir);
    let prefix = &md5[..2];
    let mut dirs = vec![
        base.join("FileStorage").join("CustomEmotion").join(prefix),
        base.join("FileStorage").join("CustomEmotion"),
        base.join("cache").join("Emotion"),
        base.join("emoticon"),
        base.join("msg").join("emoticon"),
    ];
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

fn avatar_disk_cache_path(wxid: &str) -> Option<PathBuf> {
    let clean: String = wxid
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '@' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if clean.is_empty() {
        return None;
    }
    let root = std::env::var_os("LOCALAPPDATA")
        .map(|p| PathBuf::from(p).join("Folio").join("avatar_cache"))
        .unwrap_or_else(|| std::env::temp_dir().join("folio_avatar_cache"));
    Some(root.join(clean))
}

fn sticker_disk_cache_path(md5: &str, url: &str) -> Option<PathBuf> {
    let key: String = if !md5.trim().is_empty() {
        md5.trim()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect()
    } else if !url.is_empty() {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        url.hash(&mut h);
        format!("u_{:016x}", h.finish())
    } else {
        return None;
    };
    if key.is_empty() {
        return None;
    }
    let root = std::env::var_os("LOCALAPPDATA")
        .map(|p| PathBuf::from(p).join("Folio").join("emoji_cache"))
        .unwrap_or_else(|| std::env::temp_dir().join("folio_emoji_cache"));
    Some(root.join(key))
}

fn fetch_remote_bytes(url: &str) -> Option<Vec<u8>> {
    let mut cmd = std::process::Command::new("curl.exe");
    cmd.args([
        "-fsSL",
        "--max-time",
        "8",
        "--retry",
        "0",
        "--user-agent",
        "Mozilla/5.0",
        url,
    ]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let output = cmd.output().ok()?;
    if output.status.success() && output.stdout.len() >= 16 && output.stdout.len() <= 12 * 1024 * 1024
    {
        Some(output.stdout)
    } else {
        None
    }
}

fn decode_sticker_frames(bytes: &[u8], max_dim: u32) -> Option<Vec<(ColorImage, f32)>> {
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        use image::AnimationDecoder;
        if let Ok(decoder) = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(bytes)) {
            let mut frames = Vec::new();
            for frame_res in decoder.into_frames().take(60) {
                let Ok(frame) = frame_res else {
                    break;
                };
                let (num, den) = frame.delay().numer_denom_ms();
                let delay_ms = if den == 0 {
                    100.0
                } else {
                    (num as f32) / (den as f32)
                };
                let delay_sec = (delay_ms / 1000.0).clamp(0.03, 1.0);
                let dyn_img = image::DynamicImage::ImageRgba8(frame.into_buffer());
                let (w, h) = (dyn_img.width(), dyn_img.height());
                let resized = if max_dim > 0 && (w > max_dim || h > max_dim) {
                    dyn_img.resize(max_dim, max_dim, image::imageops::FilterType::Triangle)
                } else {
                    dyn_img
                };
                let rgba = resized.to_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                frames.push((
                    ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()),
                    delay_sec,
                ));
            }
            if !frames.is_empty() {
                return Some(frames);
            }
        }
    }
    let single = decode_raw_image(bytes, max_dim)?;
    Some(vec![(single, 0.0)])
}
