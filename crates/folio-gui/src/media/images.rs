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
