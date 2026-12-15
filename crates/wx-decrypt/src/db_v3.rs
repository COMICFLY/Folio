//! WeChat PC v3 (SQLCipher 3) database decryption.
//!
//! Parameters verified from `wxManager.decrypt.decrypt_v3`:
//! - Page size: 4096 bytes
//! - KDF: PBKDF2-HMAC-SHA1, 64,000 iterations, 32-byte key
//! - MAC key: PBKDF2-HMAC-SHA1(enc_key, salt ^ 0x3a, 2 iterations, 32 bytes)
//! - Page 1 HMAC-SHA1 verified before streaming all pages through AES-256-CBC
//!   (matches `decrypt_v3.py` so large `MSG*.db` files with freelist/zeroed pages decrypt cleanly).

use crate::pbkdf2::pbkdf2_hmac_sha1;
use crate::wal::{parse_committed_wal, wal_path_for};
use aes::Aes256;
use cbc::cipher::{BlockDecryptMut, KeyIvInit, block_padding::NoPadding};
use hmac::{Hmac, KeyInit, Mac};
use sha1::Sha1;
use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;
use wx_core::{Result, WxError};

type Aes256CbcDec = cbc::Decryptor<Aes256>;
type HmacSha1 = Hmac<Sha1>;

pub const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";
pub const PAGE_SIZE: usize = 4096;
pub const SALT_SIZE: usize = 16;
pub const KEY_SIZE: usize = 32;
pub const DEFAULT_ITER: u32 = 64_000;
pub const RESERVE_SIZE: usize = 48; // 16B IV + 20B HMAC-SHA1 + 12B padding

pub fn parse_hex_key(hex_key: &str) -> Result<[u8; KEY_SIZE]> {
    let raw = hex::decode(hex_key.trim())
        .map_err(|e| WxError::InvalidKey(format!("invalid hex key: {e}")))?;
    raw.try_into()
        .map_err(|_| WxError::InvalidKey("key must be 64 hex chars (32 bytes)".into()))
}

fn derive_keys_v3(raw_key: &[u8; KEY_SIZE], salt: &[u8]) -> ([u8; KEY_SIZE], [u8; KEY_SIZE]) {
    let mut enc_key = [0u8; KEY_SIZE];
    pbkdf2_hmac_sha1(raw_key, salt, DEFAULT_ITER, &mut enc_key);

    let mut mac_salt = [0u8; SALT_SIZE];
    for (dst, &src) in mac_salt.iter_mut().zip(salt.iter()) {
        *dst = src ^ 0x3a;
    }
    let mut mac_key = [0u8; KEY_SIZE];
    pbkdf2_hmac_sha1(&enc_key, &mac_salt, 2, &mut mac_key);
    (enc_key, mac_key)
}

fn decrypt_page_v3(enc_key: &[u8; KEY_SIZE], page: &[u8; PAGE_SIZE], is_first: bool, out: &mut [u8; PAGE_SIZE]) -> Result<()> {
    if !is_first && page.iter().all(|&b| b == 0) {
        out.fill(0);
        return Ok(());
    }
    let body_start = if is_first { SALT_SIZE } else { 0 };
    let region = &page[body_start..];
    let cipher_len = region.len() - RESERVE_SIZE;
    let iv = &region[cipher_len..cipher_len + 16];

    if is_first {
        out[..16].copy_from_slice(SQLITE_HEADER);
    }
    let dst_body = &mut out[body_start..body_start + cipher_len];
    dst_body.copy_from_slice(&region[..cipher_len]);

    Aes256CbcDec::new_from_slices(enc_key, iv)
        .map_err(|e| WxError::DecryptionFailed(e.to_string()))?
        .decrypt_padded_mut::<NoPadding>(dst_body)
        .map_err(|e| WxError::DecryptionFailed(e.to_string()))?;

    out[PAGE_SIZE - RESERVE_SIZE..].copy_from_slice(&region[cipher_len..]);
    Ok(())
}

pub fn decrypt_db_bytes_v3(raw_key: &[u8; KEY_SIZE], encrypted: &[u8]) -> Result<Vec<u8>> {
    if encrypted.len() < PAGE_SIZE || encrypted.len() % PAGE_SIZE != 0 {
        return Err(WxError::DecryptionFailed(format!(
            "invalid v3 database size: {} (must be a non-zero multiple of {PAGE_SIZE})",
            encrypted.len()
        )));
    }
    if &encrypted[..16] == SQLITE_HEADER {
        return Ok(encrypted.to_vec());
    }

    let salt = &encrypted[..SALT_SIZE];
    let (enc_key, mac_key) = derive_keys_v3(raw_key, salt);

    // Verify page 1 HMAC before decrypting
    verify_page_hmac(&mac_key, &encrypted[SALT_SIZE..PAGE_SIZE], 1)?;

    let mut out = Vec::with_capacity(encrypted.len());
    let mut page_out = [0u8; PAGE_SIZE];
    for (idx, chunk) in encrypted.chunks_exact(PAGE_SIZE).enumerate() {
        let page: &[u8; PAGE_SIZE] = chunk.try_into().unwrap();
        decrypt_page_v3(&enc_key, page, idx == 0, &mut page_out)?;
        out.extend_from_slice(&page_out);
    }
    Ok(out)
}

fn verify_page_hmac(mac_key: &[u8; KEY_SIZE], region: &[u8], page_no: u32) -> Result<()> {
    let mac_input_end = region.len() - 32; // ciphertext + 16B IV
    let expected_mac = &region[mac_input_end..mac_input_end + 20];
    let mut mac = <HmacSha1 as KeyInit>::new_from_slice(mac_key).unwrap();
    mac.update(&region[..mac_input_end]);
    mac.update(&page_no.to_le_bytes());
    mac.verify_slice(expected_mac)
        .map_err(|_| WxError::DecryptionFailed(format!("HMAC-SHA1 mismatch on page {page_no}")))
}

pub fn verify_db_key_v3(raw_key: &[u8; KEY_SIZE], first_page: &[u8]) -> bool {
    if first_page.len() < PAGE_SIZE {
        return false;
    }
    let (_, mac_key) = derive_keys_v3(raw_key, &first_page[..SALT_SIZE]);
    verify_page_hmac(&mac_key, &first_page[SALT_SIZE..PAGE_SIZE], 1).is_ok()
}

/// Clear SQLite WAL version bytes `(2, 2) -> (1, 1)` on page 1 so a standalone decrypted
/// database opens cleanly in read-only mode without needing `-wal` / `-shm` companion files.
pub(crate) fn clear_wal_header_flags(page1: &mut [u8]) {
    if page1.len() >= 20 && &page1[..16] == SQLITE_HEADER && page1[18] == 2 && page1[19] == 2 {
        page1[18] = 1;
        page1[19] = 1;
    }
}

/// Remove any stale `-wal` / `-shm` files next to the decrypted output `.db`.
pub(crate) fn cleanup_output_wal_companions(out_path: &Path) {
    let wal = wal_path_for(out_path);
    let _ = std::fs::remove_file(wal);
    let mut shm_os = out_path.as_os_str().to_os_string();
    shm_os.push("-shm");
    let _ = std::fs::remove_file(std::path::PathBuf::from(shm_os));
}

/// Streaming page-by-page WeChat v3 decryption (handles 500MB+ `MSG*.db` with constant ~128KB RAM),
/// automatically decrypting and folding any committed transactions from the live companion `*.db-wal`
/// file so incremental messages written while WeChat is running are always included.
pub fn decrypt_db_file_v3(
    hex_key: &str,
    in_path: impl AsRef<Path>,
    out_path: impl AsRef<Path>,
) -> Result<()> {
    let in_path = in_path.as_ref();
    let out_path = out_path.as_ref();
    let key = parse_hex_key(hex_key)?;
    let in_file = File::open(in_path)?;
    let file_len = in_file.metadata()?.len() as usize;
    if file_len < PAGE_SIZE {
        return Err(WxError::DecryptionFailed(format!(
            "v3 db too small: {file_len} bytes"
        )));
    }

    let mut reader = BufReader::with_capacity(64 * 1024, in_file);
    let mut first_page = [0u8; PAGE_SIZE];
    reader.read_exact(&mut first_page)?;

    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    // Already plaintext SQLite
    if &first_page[..16] == SQLITE_HEADER {
        std::fs::copy(in_path, out_path)?;
        let wal_path = wal_path_for(in_path);
        if let Ok(wal_bytes) = std::fs::read(&wal_path)
            && let Some(committed) = parse_committed_wal(&wal_bytes, PAGE_SIZE)
        {
            let mut out_rw = OpenOptions::new().read(true).write(true).open(out_path)?;
            if committed.db_size_pages > 0 {
                out_rw.set_len(committed.db_size_pages as u64 * PAGE_SIZE as u64)?;
            }
            for (pgno, mut page_bytes) in committed.pages {
                if pgno == 1 {
                    clear_wal_header_flags(&mut page_bytes);
                }
                out_rw.seek(SeekFrom::Start((pgno as u64 - 1) * PAGE_SIZE as u64))?;
                out_rw.write_all(&page_bytes)?;
            }
            out_rw.flush()?;
        }
        cleanup_output_wal_companions(out_path);
        return Ok(());
    }

    let (enc_key, mac_key) = derive_keys_v3(&key, &first_page[..SALT_SIZE]);
    verify_page_hmac(&mac_key, &first_page[SALT_SIZE..PAGE_SIZE], 1)?;

    // Write to a temporary sibling file first, then swap cleanly so a live reader never sees half-written bytes.
    let mut tmp_os = out_path.as_os_str().to_os_string();
    tmp_os.push(".tmp");
    let tmp_path = std::path::PathBuf::from(tmp_os);

    {
        let out_file = File::create(&tmp_path)?;
        let mut writer = BufWriter::with_capacity(64 * 1024, out_file);
        let mut page_out = [0u8; PAGE_SIZE];

        decrypt_page_v3(&enc_key, &first_page, true, &mut page_out)?;
        clear_wal_header_flags(&mut page_out);
        writer.write_all(&page_out)?;

        let mut page_in = [0u8; PAGE_SIZE];
        loop {
            match reader.read_exact(&mut page_in) {
                Ok(()) => {
                    decrypt_page_v3(&enc_key, &page_in, false, &mut page_out)?;
                    writer.write_all(&page_out)?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp_path);
                    return Err(WxError::Io(e));
                }
            }
        }
        writer.flush()?;
    }

    // Overlay all committed SQLCipher WAL frames (`MSGx.db-wal`, `MicroMsg.db-wal`, etc.)
    // so incremental messages not yet checkpointed by WeChat are folded directly into the DB!
    let wal_path = wal_path_for(in_path);
    if let Ok(wal_bytes) = std::fs::read(&wal_path)
        && let Some(committed) = parse_committed_wal(&wal_bytes, PAGE_SIZE)
    {
        let mut out_rw = OpenOptions::new().read(true).write(true).open(&tmp_path)?;
        let mut decrypted_pages: Vec<(u32, [u8; PAGE_SIZE])> =
            Vec::with_capacity(committed.pages.len());
        let mut all_valid = true;

        for (&pgno, enc_page_vec) in &committed.pages {
            let Ok(enc_page): std::result::Result<&[u8; PAGE_SIZE], _> =
                enc_page_vec.as_slice().try_into()
            else {
                all_valid = false;
                break;
            };
            let mut dec = [0u8; PAGE_SIZE];
            if pgno == 1 {
                if &enc_page[..16] == SQLITE_HEADER {
                    dec.copy_from_slice(enc_page);
                } else if verify_page_hmac(&mac_key, &enc_page[SALT_SIZE..PAGE_SIZE], 1).is_ok()
                    && decrypt_page_v3(&enc_key, enc_page, true, &mut dec).is_ok()
                {
                    // valid encrypted page 1
                } else {
                    all_valid = false;
                    break;
                }
                clear_wal_header_flags(&mut dec);
            } else if enc_page.iter().all(|&b| b == 0) {
                dec.fill(0);
            } else if verify_page_hmac(&mac_key, &enc_page[..PAGE_SIZE], pgno).is_ok()
                && decrypt_page_v3(&enc_key, enc_page, false, &mut dec).is_ok()
            {
                // valid encrypted page >= 2
            } else {
                all_valid = false;
                break;
            }
            decrypted_pages.push((pgno, dec));
        }

        if all_valid && !decrypted_pages.is_empty() {
            if committed.db_size_pages > 0 {
                out_rw.set_len(committed.db_size_pages as u64 * PAGE_SIZE as u64)?;
            }
            for (pgno, dec) in decrypted_pages {
                out_rw.seek(SeekFrom::Start((pgno as u64 - 1) * PAGE_SIZE as u64))?;
                out_rw.write_all(&dec)?;
            }
            out_rw.flush()?;
        }
    }

    // Atomically replace destination file on Windows
    if out_path.exists() {
        let _ = std::fs::remove_file(out_path);
    }
    if std::fs::rename(&tmp_path, out_path).is_err() {
        std::fs::copy(&tmp_path, out_path)?;
        let _ = std::fs::remove_file(&tmp_path);
    }
    cleanup_output_wal_companions(out_path);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cbc::cipher::BlockEncryptMut;
    type Aes256CbcEnc = cbc::Encryptor<Aes256>;

    #[test]
    fn round_trip_v3_page_decryption() {
        let raw_key = [0x42u8; KEY_SIZE];
        let salt = [0x11u8; SALT_SIZE];
        let iv = [0x22u8; 16];

        let (enc_key, mac_key) = derive_keys_v3(&raw_key, &salt);

        let mut plaintext = vec![0xABu8; PAGE_SIZE - SALT_SIZE - RESERVE_SIZE];
        let original = plaintext.clone();
        Aes256CbcEnc::new_from_slices(&enc_key, &iv)
            .unwrap()
            .encrypt_padded_mut::<NoPadding>(&mut plaintext, original.len())
            .unwrap();

        let mut page = Vec::with_capacity(PAGE_SIZE);
        page.extend_from_slice(&salt);
        page.extend_from_slice(&plaintext);
        page.extend_from_slice(&iv);
        let mut mac = <HmacSha1 as KeyInit>::new_from_slice(&mac_key).unwrap();
        mac.update(&plaintext);
        mac.update(&iv);
        mac.update(&1u32.to_le_bytes());
        page.extend_from_slice(&mac.finalize().into_bytes());
        page.extend_from_slice(&[0u8; 12]);
        assert_eq!(page.len(), PAGE_SIZE);

        let dec = decrypt_db_bytes_v3(&raw_key, &page).unwrap();
        assert_eq!(&dec[..16], SQLITE_HEADER);
        assert_eq!(&dec[16..16 + original.len()], &original[..]);
    }

    #[test]
    fn round_trip_v3_file_with_wal_overlay() {
        use crate::wal::wal_checksum;

        let raw_key = [0x42u8; KEY_SIZE];
        let hex_key = hex::encode(raw_key);
        let salt = [0x11u8; SALT_SIZE];
        let (enc_key, mac_key) = derive_keys_v3(&raw_key, &salt);

        let encrypt_page = |pgno: u32, plain_body: &[u8], iv_byte: u8| -> [u8; PAGE_SIZE] {
            let iv = [iv_byte; 16];
            let mut cipher = plain_body.to_vec();
            Aes256CbcEnc::new_from_slices(&enc_key, &iv)
                .unwrap()
                .encrypt_padded_mut::<NoPadding>(&mut cipher, plain_body.len())
                .unwrap();
            let mut mac = <HmacSha1 as KeyInit>::new_from_slice(&mac_key).unwrap();
            mac.update(&cipher);
            mac.update(&iv);
            mac.update(&pgno.to_le_bytes());

            let mut out = [0u8; PAGE_SIZE];
            let start = if pgno == 1 {
                out[..SALT_SIZE].copy_from_slice(&salt);
                SALT_SIZE
            } else {
                0
            };
            out[start..start + cipher.len()].copy_from_slice(&cipher);
            out[start + cipher.len()..start + cipher.len() + 16].copy_from_slice(&iv);
            out[start + cipher.len() + 16..start + cipher.len() + 36]
                .copy_from_slice(&mac.finalize().into_bytes());
            out
        };

        // Main DB: page 1 (with WAL header bytes [2, 2] at offsets 18..20) + page 2
        let mut p1_plain = vec![0x10u8; PAGE_SIZE - SALT_SIZE - RESERVE_SIZE];
        p1_plain[2] = 2; // byte 18 in full page
        p1_plain[3] = 2; // byte 19 in full page
        let p2_plain = vec![0x20u8; PAGE_SIZE - RESERVE_SIZE];
        let mut db_bytes = Vec::new();
        db_bytes.extend_from_slice(&encrypt_page(1, &p1_plain, 0x21));
        db_bytes.extend_from_slice(&encrypt_page(2, &p2_plain, 0x22));

        // WAL: committed tx updating page 1 + adding page 3 (db_size = 3)
        let mut p1_new = vec![0x91u8; PAGE_SIZE - SALT_SIZE - RESERVE_SIZE];
        p1_new[2] = 2;
        p1_new[3] = 2;
        let p3_new = vec![0x93u8; PAGE_SIZE - RESERVE_SIZE];
        let enc_p1_new = encrypt_page(1, &p1_new, 0x31);
        let enc_p3_new = encrypt_page(3, &p3_new, 0x33);

        let salt1: u32 = 0xAABB_CCDD;
        let salt2: u32 = 0x1234_5678;
        let mut wal_bytes = Vec::new();
        let mut hdr = [0u8; 32];
        hdr[0..4].copy_from_slice(&0x377f_0682u32.to_be_bytes());
        hdr[4..8].copy_from_slice(&3007000u32.to_be_bytes());
        hdr[8..12].copy_from_slice(&(PAGE_SIZE as u32).to_be_bytes());
        hdr[16..20].copy_from_slice(&salt1.to_be_bytes());
        hdr[20..24].copy_from_slice(&salt2.to_be_bytes());
        let mut ck = wal_checksum(&hdr[..24], (0, 0), false);
        hdr[24..28].copy_from_slice(&ck.0.to_be_bytes());
        hdr[28..32].copy_from_slice(&ck.1.to_be_bytes());
        wal_bytes.extend_from_slice(&hdr);

        for (pgno, db_size, page) in [(1u32, 0u32, &enc_p1_new), (3u32, 3u32, &enc_p3_new)] {
            let mut fhdr = [0u8; 24];
            fhdr[0..4].copy_from_slice(&pgno.to_be_bytes());
            fhdr[4..8].copy_from_slice(&db_size.to_be_bytes());
            fhdr[8..12].copy_from_slice(&salt1.to_be_bytes());
            fhdr[12..16].copy_from_slice(&salt2.to_be_bytes());
            ck = wal_checksum(&fhdr[..8], ck, false);
            ck = wal_checksum(page, ck, false);
            fhdr[16..20].copy_from_slice(&ck.0.to_be_bytes());
            fhdr[20..24].copy_from_slice(&ck.1.to_be_bytes());
            wal_bytes.extend_from_slice(&fhdr);
            wal_bytes.extend_from_slice(page);
        }

        let tmp_dir = std::env::temp_dir().join("folio_wal_test_v3");
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let src_db = tmp_dir.join("test.db");
        let src_wal = tmp_dir.join("test.db-wal");
        let dst_db = tmp_dir.join("out.db");
        std::fs::write(&src_db, &db_bytes).unwrap();
        std::fs::write(&src_wal, &wal_bytes).unwrap();

        decrypt_db_file_v3(&hex_key, &src_db, &dst_db).unwrap();
        let out = std::fs::read(&dst_db).unwrap();
        assert_eq!(out.len(), 3 * PAGE_SIZE);
        assert_eq!(&out[..16], SQLITE_HEADER);
        assert_eq!(&out[18..20], &[1, 1]); // WAL flags cleared to standalone rollback mode
        assert_eq!(out[20], 0x91); // page 1 updated from WAL
        assert_eq!(out[PAGE_SIZE], 0x20); // page 2 preserved from main DB
        assert_eq!(out[2 * PAGE_SIZE], 0x93); // page 3 appended from WAL

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
