//! Built-in WeChat voice message decoder + native Windows WAV player (`winmm.dll` MCI).
//!
//! Fetches raw SILK v3 / AMR / WAV buffers from `MediaMSG*.db` on a background thread,
//! decodes SILK v3 to 24kHz PCM WAV in pure Rust (`wx_media::decode_voice_to_wav`),
//! caches decoded WAVs in `%TEMP%/folio_voice_cache`, and plays them directly inside Folio
//! with live progress tracking and play/stop controls.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use wx_core::DataBaseBackend;

#[derive(Debug, Clone)]
pub enum VoicePlayState {
    Idle,
    Loading,
    Playing { pos_ms: u64, total_ms: u64 },
    Error(String),
}

struct VoiceDecodeDone {
    server_id: i64,
    result: Result<PathBuf, String>,
}

pub struct VoicePlayer {
    active_server_id: Option<i64>,
    loading_server_id: Option<i64>,
    is_playing: bool,
    pos_ms: u64,
    total_ms: u64,
    error_state: Option<(i64, String)>,
    tx: Sender<VoiceDecodeDone>,
    rx: Receiver<VoiceDecodeDone>,
}

impl VoicePlayer {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            active_server_id: None,
            loading_server_id: None,
            is_playing: false,
            pos_ms: 0,
            total_ms: 0,
            error_state: None,
            tx,
            rx,
        }
    }

    pub fn is_active(&self) -> bool {
        self.is_playing || self.loading_server_id.is_some()
    }

    pub fn state_for(&self, server_id: i64) -> VoicePlayState {
        if self.loading_server_id == Some(server_id) {
            return VoicePlayState::Loading;
        }
        if self.is_playing && self.active_server_id == Some(server_id) {
            return VoicePlayState::Playing {
                pos_ms: self.pos_ms,
                total_ms: self.total_ms,
            };
        }
        if let Some((err_id, ref msg)) = self.error_state
            && err_id == server_id
        {
            return VoicePlayState::Error(msg.clone());
        }
        VoicePlayState::Idle
    }

    /// Click handler: stops if this message is currently playing, otherwise decodes & plays it.
    pub fn toggle(
        &mut self,
        server_id: i64,
        is_open_im: bool,
        db: Option<&Arc<dyn DataBaseBackend>>,
        resources_dir: &str,
    ) {
        if self.active_server_id == Some(server_id) && self.is_playing {
            self.stop();
            return;
        }
        self.stop();
        self.error_state = None;

        if server_id == 0 {
            self.error_state = Some((server_id, "无语音索引 ID".into()));
            return;
        }
        let Some(db) = db.cloned() else {
            self.error_state = Some((server_id, "数据库未加载".into()));
            return;
        };

        // Fast path: already decoded & cached on disk
        let cache_dir = std::env::temp_dir().join("folio_voice_cache");
        let cached_wav = cache_dir.join(format!("voice_{server_id}.wav"));
        if cached_wav.exists() && cached_wav.metadata().is_ok_and(|m| m.len() > 44) {
            self.start_playback(server_id, &cached_wav);
            return;
        }

        self.loading_server_id = Some(server_id);
        let tx = self.tx.clone();
        let res_dir = if resources_dir.is_empty() {
            None
        } else {
            Some(PathBuf::from(resources_dir))
        };

        std::thread::spawn(move || {
            let res = (|| -> Result<PathBuf, String> {
                let buf = db
                    .get_media_buffer(server_id, is_open_im)
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| "本地未缓存该条语音".to_string())?;
                let wav = wx_media::decode_voice_to_wav(&buf, res_dir.as_deref())
                    .map_err(|e| e.to_string())?;
                std::fs::create_dir_all(&cache_dir).map_err(|e| e.to_string())?;
                std::fs::write(&cached_wav, wav).map_err(|e| e.to_string())?;
                Ok(cached_wav)
            })();
            let _ = tx.send(VoiceDecodeDone {
                server_id,
                result: res,
            });
        });
    }

    pub fn stop(&mut self) {
        #[cfg(windows)]
        win_mci::stop_and_close();
        self.active_server_id = None;
        self.loading_server_id = None;
        self.is_playing = false;
        self.pos_ms = 0;
        self.total_ms = 0;
    }

    fn start_playback(&mut self, server_id: i64, wav_path: &std::path::Path) {
        #[cfg(windows)]
        {
            match win_mci::play_wav(wav_path) {
                Ok(len_ms) => {
                    self.active_server_id = Some(server_id);
                    self.is_playing = true;
                    self.pos_ms = 0;
                    self.total_ms = len_ms.max(1);
                    self.error_state = None;
                }
                Err(e) => {
                    self.is_playing = false;
                    self.active_server_id = None;
                    self.error_state = Some((server_id, e));
                }
            }
        }
        #[cfg(not(windows))]
        {
            let _ = wav_path;
            self.error_state = Some((server_id, "当前平台不支持内置播放".into()));
        }
    }

    /// Poll decode completions & live playback progress; returns `true` when UI should repaint.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(done) = self.rx.try_recv() {
            if self.loading_server_id == Some(done.server_id) {
                self.loading_server_id = None;
                changed = true;
                match done.result {
                    Ok(wav_path) => self.start_playback(done.server_id, &wav_path),
                    Err(e) => {
                        self.error_state = Some((done.server_id, e));
                    }
                }
            }
        }

        #[cfg(windows)]
        if self.is_playing {
            match win_mci::query_status() {
                Some((playing, pos, len)) => {
                    if len > 0 {
                        self.total_ms = len;
                    }
                    self.pos_ms = pos.min(self.total_ms);
                    if !playing {
                        win_mci::stop_and_close();
                        self.is_playing = false;
                        self.active_server_id = None;
                        self.pos_ms = 0;
                    }
                    changed = true;
                }
                None => {
                    self.is_playing = false;
                    self.active_server_id = None;
                    changed = true;
                }
            }
        }

        changed
    }
}

impl Drop for VoicePlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(windows)]
mod win_mci {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    #[link(name = "winmm")]
    unsafe extern "system" {
        fn mciSendStringW(
            lpsz_command: *const u16,
            lpsz_return_string: *mut u16,
            cch_return: u32,
            hwnd_callback: isize,
        ) -> u32;
    }

    fn send_cmd(cmd: &str) -> Result<String, u32> {
        let wide: Vec<u16> = OsStr::new(cmd)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut buf = [0u16; 256];
        let err = unsafe { mciSendStringW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32, 0) };
        if err != 0 {
            return Err(err);
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Ok(String::from_utf16_lossy(&buf[..end]))
    }

    pub fn stop_and_close() {
        let _ = send_cmd("stop folio_voice");
        let _ = send_cmd("close folio_voice");
    }

    pub fn play_wav(path: &Path) -> Result<u64, String> {
        stop_and_close();
        let p_str = path.to_string_lossy();
        let open_cmd = format!("open \"{p_str}\" type waveaudio alias folio_voice");
        send_cmd(&open_cmd).map_err(|e| format!("打开音频失败 ({e})"))?;
        let _ = send_cmd("set folio_voice time format milliseconds");
        let len_ms = send_cmd("status folio_voice length")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        send_cmd("play folio_voice").map_err(|e| format!("播放失败 ({e})"))?;
        Ok(len_ms)
    }

    pub fn query_status() -> Option<(bool, u64, u64)> {
        let mode = send_cmd("status folio_voice mode").ok()?;
        let playing = mode.trim().eq_ignore_ascii_case("playing");
        let pos = send_cmd("status folio_voice position")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let len = send_cmd("status folio_voice length")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        Some((playing, pos, len))
    }
}
