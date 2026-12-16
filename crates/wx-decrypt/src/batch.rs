//! Parallel batch directory decryption powered by `rayon`,
//! using streaming file I/O so multi-gigabyte `MSG*.db` collections decrypt fast with minimal RAM.

use crate::dat::decode_dat_file;
use crate::db_v3::{SQLITE_HEADER, decrypt_db_file_v3};
use crate::db_v4::{decrypt_db_file_v4, decrypt_db_file_v4_with_enc_key};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use walkdir::WalkDir;
use wx_core::{Result, WxError};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BatchReport {
    pub total: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub errors: Vec<String>,
}

fn collect_ext_files(src_dir: &Path, ext: &str, skip_fts_caches: bool) -> Result<Vec<PathBuf>> {
    if !src_dir.exists() {
        return Err(WxError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("source directory does not exist: {}", src_dir.display()),
        )));
    }
    let files: Vec<PathBuf> = WalkDir::new(src_dir)
        .into_iter()
        .flatten()
        .filter(|e| {
            if !e.file_type().is_file() {
                return false;
            }
            let ok_ext = e
                .path()
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.eq_ignore_ascii_case(ext));
            if !ok_ext {
                return false;
            }
            if skip_fts_caches {
                let fname = e.file_name().to_string_lossy();
                if fname.starts_with("FTS") || fname.starts_with("MultiSearch") {
                    return false;
                }
            }
            true
        })
        .map(|e| e.into_path())
        .collect();
    Ok(files)
}

pub fn decrypt_db_dir_v3(
    hex_key: &str,
    src_dir: impl AsRef<Path>,
    dest_dir: impl AsRef<Path>,
) -> Result<BatchReport> {
    decrypt_db_dir_with_progress(hex_key, src_dir.as_ref(), dest_dir.as_ref(), false, false, |_, _| {})
}

pub fn decrypt_db_dir_v4(
    hex_key: &str,
    src_dir: impl AsRef<Path>,
    dest_dir: impl AsRef<Path>,
) -> Result<BatchReport> {
    decrypt_db_dir_with_progress(hex_key, src_dir.as_ref(), dest_dir.as_ref(), true, false, |_, _| {})
}

pub fn decrypt_db_dir_with_progress(
    hex_key: &str,
    src_dir: &Path,
    dest_dir: &Path,
    is_v4: bool,
    skip_fts_caches: bool,
    on_done: impl Fn(usize, usize) + Sync,
) -> Result<BatchReport> {
    let files = collect_ext_files(src_dir, "db", skip_fts_caches)?;
    let total = files.len();
    std::fs::create_dir_all(dest_dir)?;

    let report = Mutex::new(BatchReport {
        total,
        ..BatchReport::default()
    });
    let completed = AtomicUsize::new(0);

    files.par_iter().for_each(|path| {
        let rel = path.strip_prefix(src_dir).unwrap_or(path);
        let out_path = dest_dir.join(rel);
        let res = if is_v4 {
            decrypt_db_file_v4(hex_key, path, &out_path)
        } else {
            decrypt_db_file_v3(hex_key, path, &out_path)
        };

        let mut guard = report.lock().unwrap();
        match res {
            Ok(()) => guard.succeeded += 1,
            Err(e) => {
                guard.failed += 1;
                guard.errors.push(format!("{}: {e}", rel.display()));
            }
        }
        drop(guard);
        let done = completed.fetch_add(1, Ordering::Relaxed) + 1;
        on_done(done, total);
    });

    Ok(report.into_inner().unwrap())
}

/// Parallel batch decryption for Weixin 4.1 / 4.2.x where each database has its own
/// derived 32-byte `enc_key`, keyed by its 16-byte page-1 salt.
pub fn decrypt_db_dir_v4_per_db(
    key_map: &HashMap<[u8; 16], [u8; 32]>,
    src_dir: &Path,
    dest_dir: &Path,
    skip_fts_caches: bool,
    on_done: impl Fn(usize, usize) + Sync,
) -> Result<BatchReport> {
    use std::io::Read;

    let files = collect_ext_files(src_dir, "db", skip_fts_caches)?;
    let total = files.len();
    std::fs::create_dir_all(dest_dir)?;

    let report = Mutex::new(BatchReport {
        total,
        ..BatchReport::default()
    });
    let completed = AtomicUsize::new(0);

    files.par_iter().for_each(|path| {
        let rel = path.strip_prefix(src_dir).unwrap_or(path);
        let out_path = dest_dir.join(rel);

        let res: Result<()> = (|| {
            let meta = std::fs::metadata(path)?;
            if meta.len() < 4096 {
                if let Some(parent) = out_path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::copy(path, &out_path)?;
                return Ok(());
            }
            let mut hdr = [0u8; 16];
            {
                let mut f = std::fs::File::open(path)?;
                f.read_exact(&mut hdr)?;
            }
            if &hdr == SQLITE_HEADER {
                if let Some(parent) = out_path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::copy(path, &out_path)?;
                return Ok(());
            }
            let Some(enc_key) = key_map.get(&hdr) else {
                return Err(WxError::InvalidKey(format!(
                    "no matching per-DB key for salt {}",
                    hex::encode(hdr)
                )));
            };
            decrypt_db_file_v4_with_enc_key(enc_key, path, &out_path)
        })();

        let mut guard = report.lock().unwrap();
        match res {
            Ok(()) => guard.succeeded += 1,
            Err(e) => {
                guard.failed += 1;
                guard.errors.push(format!("{}: {e}", rel.display()));
            }
        }
        drop(guard);
        let done = completed.fetch_add(1, Ordering::Relaxed) + 1;
        on_done(done, total);
    });

    Ok(report.into_inner().unwrap())
}

pub fn batch_decode_dat_dir(
    src_dir: impl AsRef<Path>,
    dest_dir: impl AsRef<Path>,
    xor_key_hint: Option<u8>,
) -> Result<BatchReport> {
    let src_dir = src_dir.as_ref();
    let dest_dir = dest_dir.as_ref();
    let files = collect_ext_files(src_dir, "dat", false)?;
    std::fs::create_dir_all(dest_dir)?;

    let report = Mutex::new(BatchReport {
        total: files.len(),
        ..BatchReport::default()
    });

    files.par_iter().for_each(|path| {
        let rel_dir = path
            .parent()
            .and_then(|p| p.strip_prefix(src_dir).ok())
            .unwrap_or(Path::new(""));
        let target_dir = dest_dir.join(rel_dir);
        let res = decode_dat_file(path, &target_dir, xor_key_hint);
        let mut guard = report.lock().unwrap();
        match res {
            Ok(_) => guard.succeeded += 1,
            Err(e) => {
                guard.failed += 1;
                guard.errors.push(format!("{}: {e}", path.display()));
            }
        }
    });

    Ok(report.into_inner().unwrap())
}
