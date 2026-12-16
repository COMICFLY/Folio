//! Media handling for WeChat audio (SILK v3 / AMR / MP3), avatars, and parallel file copying
//! (mirrors `exporter.exporter.{decode_audio_to_mp3, decode_audios, copy_files}`).

use rayon::prelude::*;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use wx_core::{Result, WxError};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Decode a WeChat voice buffer (`SILK v3`, `WAV`, `AMR`, `MP3`) into PCM 16-bit WAV bytes.
/// SILK v3 (used by 99%+ of WeChat PC voices) is decoded 100% in pure Rust with zero external tools.
pub fn decode_voice_to_wav(buf: &[u8], resources_dir: Option<&Path>) -> Result<Vec<u8>> {
    if buf.is_empty() {
        return Err(WxError::Parse("语音数据为空".into()));
    }
    let fmt = detect_audio_format(buf);
    match fmt {
        AudioFormat::Wav => Ok(buf.to_vec()),
        AudioFormat::SilkV3 => {
            let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let tmp_silk = std::env::temp_dir()
                .join(format!("folio_silk_{}_{}.silk", std::process::id(), seq));
            std::fs::write(&tmp_silk, buf)?;
            let wav_res = silk_decoder_rs::silk_to_wav(24_000, &tmp_silk.to_string_lossy());
            let _ = std::fs::remove_file(&tmp_silk);
            wav_res.map_err(|e| WxError::Parse(format!("SILK 语音解码失败: {e}")))
        }
        AudioFormat::Amr | AudioFormat::Mp3 => {
            let Some(ffmpeg) = find_ffmpeg(resources_dir) else {
                return Err(WxError::Parse(
                    "该语音为 AMR/MP3 格式，需要 ffmpeg.exe 转换".into(),
                ));
            };
            let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let ext = if fmt == AudioFormat::Amr { "amr" } else { "mp3" };
            let tmp_in = std::env::temp_dir()
                .join(format!("folio_aud_{}_{}.{ext}", std::process::id(), seq));
            let tmp_out = std::env::temp_dir()
                .join(format!("folio_aud_{}_{}.wav", std::process::id(), seq));
            std::fs::write(&tmp_in, buf)?;
            let mut cmd = Command::new(ffmpeg);
            cmd.args([
                "-y",
                "-loglevel",
                "error",
                "-i",
                &tmp_in.to_string_lossy(),
                "-ar",
                "24000",
                "-ac",
                "1",
                &tmp_out.to_string_lossy(),
            ]);
            #[cfg(windows)]
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            let ok = cmd.status().is_ok_and(|s| s.success()) && tmp_out.exists();
            let _ = std::fs::remove_file(&tmp_in);
            if ok {
                let wav = std::fs::read(&tmp_out)?;
                let _ = std::fs::remove_file(&tmp_out);
                Ok(wav)
            } else {
                let _ = std::fs::remove_file(&tmp_out);
                Err(WxError::Parse("ffmpeg 转换语音失败".into()))
            }
        }
        AudioFormat::Unknown => Err(WxError::Parse("未知语音编码格式".into())),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioFormat {
    SilkV3,
    Amr,
    Mp3,
    Wav,
    Unknown,
}

pub fn detect_audio_format(buf: &[u8]) -> AudioFormat {
    if buf.starts_with(b"\x02#!SILK_V3") || buf.starts_with(b"#!SILK_V3") {
        AudioFormat::SilkV3
    } else if buf.starts_with(b"#!AMR") {
        AudioFormat::Amr
    } else if buf.starts_with(b"ID3") || (buf.len() >= 2 && buf[0] == 0xFF && (buf[1] & 0xE0) == 0xE0)
    {
        AudioFormat::Mp3
    } else if buf.len() >= 12 && &buf[0..4] == b"RIFF" && &buf[8..12] == b"WAVE" {
        AudioFormat::Wav
    } else {
        AudioFormat::Unknown
    }
}

/// Locate `ffmpeg` executable, checking `resources_dir`, MemoTrace `_internal/exporter/resources`, and `PATH`.
/// Result for `PATH` probing is cached in-process and runs with `CREATE_NO_WINDOW` on Windows.
pub fn find_ffmpeg(resources_dir: Option<&Path>) -> Option<PathBuf> {
    use std::sync::OnceLock;
    static PATH_FFMPEG: OnceLock<Option<PathBuf>> = OnceLock::new();

    let exe = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    if let Some(dir) = resources_dir {
        let candidate = dir.join(exe);
        if candidate.exists() {
            return Some(candidate);
        }
    }
    for rel in [
        "_internal/exporter/resources/ffmpeg.exe",
        "../_internal/exporter/resources/ffmpeg.exe",
    ] {
        let p = PathBuf::from(rel);
        if p.exists() {
            return Some(p);
        }
    }
    PATH_FFMPEG
        .get_or_init(|| {
            let mut cmd = Command::new(exe);
            cmd.arg("-version");
            #[cfg(windows)]
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            cmd.output()
                .ok()
                .filter(|o| o.status.success())
                .map(|_| PathBuf::from(exe))
        })
        .clone()
}

/// Save a WeChat voice buffer, converting to MP3 via `ffmpeg` when supported
/// (or preserving `.silk` when SILK-v3 external decoder is not attached).
pub fn export_audio_buffer(
    buf: &[u8],
    output_dir: impl AsRef<Path>,
    stem: &str,
    resources_dir: Option<&Path>,
) -> Result<PathBuf> {
    let output_dir = output_dir.as_ref();
    std::fs::create_dir_all(output_dir)?;

    let fmt = detect_audio_format(buf);
    if fmt == AudioFormat::Mp3 {
        let out = output_dir.join(format!("{stem}.mp3"));
        std::fs::write(&out, buf)?;
        return Ok(out);
    }

    let raw_ext = match fmt {
        AudioFormat::SilkV3 => "silk",
        AudioFormat::Amr => "amr",
        AudioFormat::Wav => "wav",
        _ => "bin",
    };
    let raw_path = output_dir.join(format!("{stem}.{raw_ext}"));
    std::fs::write(&raw_path, buf)?;

    if matches!(fmt, AudioFormat::Amr | AudioFormat::Wav)
        && let Some(ffmpeg) = find_ffmpeg(resources_dir)
    {
        let mp3_path = output_dir.join(format!("{stem}.mp3"));
        let mut cmd = Command::new(ffmpeg);
        cmd.args([
            "-y",
            "-loglevel",
            "error",
            "-i",
            &raw_path.to_string_lossy(),
            &mp3_path.to_string_lossy(),
        ]);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let status = cmd.status();
        if status.is_ok_and(|s| s.success()) && mp3_path.exists() {
            let _ = std::fs::remove_file(&raw_path);
            return Ok(mp3_path);
        }
    }

    Ok(raw_path)
}

/// Copy a list of `(source, destination)` media files in parallel using `rayon`.
pub fn copy_files_parallel(tasks: &[(PathBuf, PathBuf)]) -> Result<usize> {
    let count: usize = tasks
        .par_iter()
        .map(|(src, dst)| {
            if !src.exists() {
                return 0;
            }
            if let Some(parent) = dst.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if src
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("dat"))
            {
                if let Some(parent) = dst.parent()
                    && wx_decrypt::decode_dat_file(src, parent, None).is_ok()
                {
                    return 1;
                }
            }
            if std::fs::copy(src, dst).is_ok() { 1 } else { 0 }
        })
        .sum();
    Ok(count)
}

/// Save a contact avatar image buffer to disk with extension detection.
pub fn save_avatar_bytes(buf: &[u8], out_dir: impl AsRef<Path>, wxid: &str) -> Result<PathBuf> {
    if buf.is_empty() {
        return Err(WxError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "empty avatar buffer",
        )));
    }
    let fmt = wx_decrypt::detect_image_format(buf);
    let ext = if fmt == wx_decrypt::ImageFormat::Unknown {
        "jpg"
    } else {
        fmt.extension()
    };
    let safe_id: String = wxid
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect();
    std::fs::create_dir_all(out_dir.as_ref())?;
    let path = out_dir.as_ref().join(format!("{safe_id}.{ext}"));
    std::fs::write(&path, buf)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_silk_and_amr_headers() {
        assert_eq!(detect_audio_format(b"\x02#!SILK_V3rest"), AudioFormat::SilkV3);
        assert_eq!(detect_audio_format(b"#!AMR\nrest"), AudioFormat::Amr);
        assert_eq!(detect_audio_format(b"ID3\x03\x00"), AudioFormat::Mp3);
    }
}
