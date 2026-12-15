//! WeChat PC v4 (SQLCipher 4) database decryption.
//!
//! Parameters verified from `wxManager.decrypt.decrypt_v4`:
//! - Page size: 4096 bytes
//! - KDF: PBKDF2-HMAC-SHA512, 256,000 iterations, 32-byte key
//! - MAC key: PBKDF2-HMAC-SHA512(enc_key, salt ^ 0x3a, 2 iterations, 32 bytes)
//! - Cipher: AES-256-CBC (page tail: 16B IV + 64B HMAC-SHA512 = 80B reserve)

use crate::db_v3::{
    KEY_SIZE, PAGE_SIZE, SALT_SIZE, SQLITE_HEADER, cleanup_output_wal_companions,
    clear_wal_header_flags, parse_hex_key,
};
use crate::pbkdf2::pbkdf2_hmac_sha512;
use crate::wal::{parse_committed_wal, wal_path_for};
use aes::Aes256;
use cbc::cipher::{BlockDecryptMut, KeyIvInit, block_padding::NoPadding};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha512;
use std::path::Path;
use wx_core::{Result, WxError};

type Aes256CbcDec = cbc::Decryptor<Aes256>;
type HmacSha512 = Hmac<Sha512>;

pub const ROUND_COUNT_V4: u32 = 256_000;
pub const IV_SIZE: usize = 16;
pub const HMAC_SHA512_SIZE: usize = 64;
pub const RESERVE_SIZE_V4: usize = IV_SIZE + HMAC_SHA512_SIZE; // 80 bytes

pub fn decrypt_db_bytes_v4(raw_key: &[u8; KEY_SIZE], encrypted: &[u8]) -> Result<Vec<u8>> {
    if encrypted.len() < PAGE_SIZE || encrypted.len() % PAGE_SIZE != 0 {
        return Err(WxError::DecryptionFailed(format!(
            "invalid v4 database size: {} (must be a non-zero multiple of {PAGE_SIZE})",
            encrypted.len()
        )));
    }
    if &encrypted[..16] == SQLITE_HEADER {
        return Ok(encrypted.to_vec());
    }

    let salt = &encrypted[..SALT_SIZE];
    let mut enc_key = [0u8; KEY_SIZE];
    pbkdf2_hmac_sha512(raw_key, salt, ROUND_COUNT_V4, &mut enc_key);
    decrypt_db_bytes_v4_with_enc_key(&enc_key, encrypted)
}

/// Decrypt a SQLCipher 4 database using an already-derived 32-byte `enc_key`
/// (as extracted per-DB from Weixin 4.1 / 4.2.x `com.Tencent.WCDB.Config.Cipher` objects).
pub fn decrypt_db_bytes_v4_with_enc_key(
    enc_key: &[u8; KEY_SIZE],
    encrypted: &[u8],
) -> Result<Vec<u8>> {
    if encrypted.len() < PAGE_SIZE || encrypted.len() % PAGE_SIZE != 0 {
        return Err(WxError::DecryptionFailed(format!(
            "invalid v4 database size: {} (must be a non-zero multiple of {PAGE_SIZE})",
            encrypted.len()
        )));
    }
    if &encrypted[..16] == SQLITE_HEADER {
        return Ok(encrypted.to_vec());
    }

    let salt = &encrypted[..SALT_SIZE];
    let mac_salt: [u8; SALT_SIZE] = salt
        .try_into()
        .map(|s: [u8; SALT_SIZE]| s.map(|b| b ^ 0x3a))
        .unwrap();
    let mut mac_key = [0u8; KEY_SIZE];
    pbkdf2_hmac_sha512(enc_key, &mac_salt, 2, &mut mac_key);

    let mut out = Vec::with_capacity(encrypted.len());
    for (idx, page) in encrypted.chunks_exact(PAGE_SIZE).enumerate() {
        let page_no = (idx + 1) as u32;
        if page.iter().all(|&b| b == 0) {
            // Mirrors `decrypt_v4.py`: exit early on zeroed trailing pages.
            break;
        }
        let body_start = if page_no == 1 { SALT_SIZE } else { 0 };
        let region = &page[body_start..];
        verify_page_hmac_v4(&mac_key, region, page_no)?;

        let cipher_len = region.len() - RESERVE_SIZE_V4;
        let iv = &region[cipher_len..cipher_len + IV_SIZE];
        let mut buf = region[..cipher_len].to_vec();

        Aes256CbcDec::new_from_slices(enc_key, iv)
            .map_err(|e| WxError::DecryptionFailed(e.to_string()))?
            .decrypt_padded_mut::<NoPadding>(&mut buf)
            .map_err(|e| WxError::DecryptionFailed(format!("v4 page {page_no}: {e}")))?;

        if page_no == 1 {
            out.extend_from_slice(SQLITE_HEADER);
        }
        out.extend_from_slice(&buf);
        out.extend_from_slice(&[0u8; RESERVE_SIZE_V4]);
    }
    Ok(out)
}

fn verify_page_hmac_v4(mac_key: &[u8; KEY_SIZE], region: &[u8], page_no: u32) -> Result<()> {
    let mac_input_end = region.len() - HMAC_SHA512_SIZE;
    let expected_mac = &region[mac_input_end..];
    let mut mac = <HmacSha512 as KeyInit>::new_from_slice(mac_key).unwrap();
    mac.update(&region[..mac_input_end]);
    mac.update(&page_no.to_le_bytes());
    mac.verify_slice(expected_mac)
        .map_err(|_| WxError::DecryptionFailed(format!("HMAC-SHA512 mismatch on page {page_no}")))
}

pub fn verify_db_key_v4(raw_key: &[u8; KEY_SIZE], first_page: &[u8]) -> bool {
    if first_page.len() < PAGE_SIZE {
        return false;
    }
    let salt = &first_page[..SALT_SIZE];
    let mut enc_key = [0u8; KEY_SIZE];
    pbkdf2_hmac_sha512(raw_key, salt, ROUND_COUNT_V4, &mut enc_key);
    verify_raw_enc_key_v4(&enc_key, first_page)
}

/// Fast HMAC-SHA512 verification for an already-derived 32-byte SQLCipher 4 `enc_key`
/// (only 2 PBKDF2 rounds to derive `mac_key`, used by Weixin 4.1 / 4.2.x per-DB scanning).
pub fn verify_raw_enc_key_v4(enc_key: &[u8; KEY_SIZE], first_page: &[u8]) -> bool {
    if first_page.len() < PAGE_SIZE {
        return false;
    }
    let salt = &first_page[..SALT_SIZE];
    let mac_salt: [u8; SALT_SIZE] = salt
        .try_into()
        .map(|s: [u8; SALT_SIZE]| s.map(|b| b ^ 0x3a))
        .unwrap();
    let mut mac_key = [0u8; KEY_SIZE];
    pbkdf2_hmac_sha512(enc_key, &mac_salt, 2, &mut mac_key);
    verify_page_hmac_v4(&mac_key, &first_page[SALT_SIZE..PAGE_SIZE], 1).is_ok()
}

fn decrypt_page_v4(
    enc_key: &[u8; KEY_SIZE],
    mac_key: &[u8; KEY_SIZE],
    page: &[u8; PAGE_SIZE],
    page_no: u32,
) -> Result<[u8; PAGE_SIZE]> {
    let mut out = [0u8; PAGE_SIZE];
    if page_no > 1 && page.iter().all(|&b| b == 0) {
        return Ok(out);
    }
    let body_start = if page_no == 1 { SALT_SIZE } else { 0 };
    let region = &page[body_start..];
    verify_page_hmac_v4(mac_key, region, page_no)?;

    let cipher_len = region.len() - RESERVE_SIZE_V4;
    let iv = &region[cipher_len..cipher_len + IV_SIZE];
    if page_no == 1 {
        out[..16].copy_from_slice(SQLITE_HEADER);
    }
    let dst = &mut out[body_start..body_start + cipher_len];
    dst.copy_from_slice(&region[..cipher_len]);
    Aes256CbcDec::new_from_slices(enc_key, iv)
        .map_err(|e| WxError::DecryptionFailed(e.to_string()))?
        .decrypt_padded_mut::<NoPadding>(dst)
        .map_err(|e| WxError::DecryptionFailed(format!("v4 page {page_no}: {e}")))?;
    Ok(out)
}

pub fn decrypt_db_file_v4(
    hex_key: &str,
    in_path: impl AsRef<Path>,
    out_path: impl AsRef<Path>,
) -> Result<()> {
    let in_path = in_path.as_ref();
    let out_path = out_path.as_ref();
    let key = parse_hex_key(hex_key)?;
    let encrypted = std::fs::read(in_path)?;
    if encrypted.len() >= PAGE_SIZE && &encrypted[..16] != SQLITE_HEADER {
        let salt = &encrypted[..SALT_SIZE];
        let mut enc_key = [0u8; KEY_SIZE];
        pbkdf2_hmac_sha512(&key, salt, ROUND_COUNT_V4, &mut enc_key);
        decrypt_db_file_v4_from_bytes(&enc_key, &encrypted, in_path, out_path)
    } else {
        decrypt_db_file_v4_from_bytes(&key, &encrypted, in_path, out_path)
    }
}

/// Decrypt a v4 database file (plus its committed `-wal` frames) using an already-derived
/// 32-byte `enc_key` (Weixin 4.1 / 4.2.x per-DB key mode).
pub fn decrypt_db_file_v4_with_enc_key(
    enc_key: &[u8; KEY_SIZE],
    in_path: impl AsRef<Path>,
    out_path: impl AsRef<Path>,
) -> Result<()> {
    let in_path = in_path.as_ref();
    let out_path = out_path.as_ref();
    let encrypted = std::fs::read(in_path)?;
    decrypt_db_file_v4_from_bytes(enc_key, &encrypted, in_path, out_path)
}

fn decrypt_db_file_v4_from_bytes(
    enc_key: &[u8; KEY_SIZE],
    encrypted: &[u8],
    in_path: &Path,
    out_path: &Path,
) -> Result<()> {
    let mut decrypted = decrypt_db_bytes_v4_with_enc_key(enc_key, encrypted)?;
    clear_wal_header_flags(&mut decrypted);

    // Fold committed SQLCipher 4 WAL frames (`*.db-wal`) so live incremental messages are included
    let wal_path = wal_path_for(in_path);
    if encrypted.len() >= PAGE_SIZE
        && &encrypted[..16] != SQLITE_HEADER
        && let Ok(wal_bytes) = std::fs::read(&wal_path)
        && let Some(committed) = parse_committed_wal(&wal_bytes, PAGE_SIZE)
    {
        let salt = &encrypted[..SALT_SIZE];
        let mac_salt: [u8; SALT_SIZE] = salt
            .try_into()
            .map(|s: [u8; SALT_SIZE]| s.map(|b| b ^ 0x3a))
            .unwrap();
        let mut mac_key = [0u8; KEY_SIZE];
        pbkdf2_hmac_sha512(enc_key, &mac_salt, 2, &mut mac_key);

        let mut overlay: Vec<(u32, [u8; PAGE_SIZE])> = Vec::with_capacity(committed.pages.len());
        let mut all_valid = true;
        for (&pgno, enc_vec) in &committed.pages {
            let Ok(enc_page): std::result::Result<&[u8; PAGE_SIZE], _> =
                enc_vec.as_slice().try_into()
            else {
                all_valid = false;
                break;
            };
            match decrypt_page_v4(enc_key, &mac_key, enc_page, pgno) {
                Ok(mut dec) => {
                    if pgno == 1 {
                        clear_wal_header_flags(&mut dec);
                    }
                    overlay.push((pgno, dec));
                }
                Err(_) => {
                    all_valid = false;
                    break;
                }
            }
        }
        if all_valid && !overlay.is_empty() {
            if committed.db_size_pages > 0 {
                decrypted.resize(committed.db_size_pages as usize * PAGE_SIZE, 0);
            }
            for (pgno, dec) in overlay {
                let start = (pgno as usize - 1) * PAGE_SIZE;
                if start + PAGE_SIZE <= decrypted.len() {
                    decrypted[start..start + PAGE_SIZE].copy_from_slice(&dec);
                }
            }
        }
    }

    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut tmp_os = out_path.as_os_str().to_os_string();
    tmp_os.push(".tmp");
    let tmp_path = std::path::PathBuf::from(tmp_os);
    std::fs::write(&tmp_path, decrypted)?;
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
    fn round_trip_v4_page_decryption() {
        let raw_key = [0x99u8; KEY_SIZE];
        let salt = [0x33u8; SALT_SIZE];
        let iv = [0x44u8; IV_SIZE];

        let mut enc_key = [0u8; KEY_SIZE];
        pbkdf2_hmac_sha512(&raw_key, &salt, ROUND_COUNT_V4, &mut enc_key);
        let mac_salt = salt.map(|b| b ^ 0x3a);
        let mut mac_key = [0u8; KEY_SIZE];
        pbkdf2_hmac_sha512(&enc_key, &mac_salt, 2, &mut mac_key);

        let mut plaintext = vec![0x5Au8; PAGE_SIZE - SALT_SIZE - RESERVE_SIZE_V4];
        let original = plaintext.clone();
        Aes256CbcEnc::new_from_slices(&enc_key, &iv)
            .unwrap()
            .encrypt_padded_mut::<NoPadding>(&mut plaintext, original.len())
            .unwrap();

        let mut page = Vec::with_capacity(PAGE_SIZE);
        page.extend_from_slice(&salt);
        page.extend_from_slice(&plaintext);
        page.extend_from_slice(&iv);
        let mut mac = <HmacSha512 as KeyInit>::new_from_slice(&mac_key).unwrap();
        mac.update(&plaintext);
        mac.update(&iv);
        mac.update(&1u32.to_le_bytes());
        page.extend_from_slice(&mac.finalize().into_bytes());
        assert_eq!(page.len(), PAGE_SIZE);

        let dec = decrypt_db_bytes_v4(&raw_key, &page).unwrap();
        assert_eq!(&dec[..16], SQLITE_HEADER);
        assert_eq!(&dec[16..16 + original.len()], &original[..]);
    }
}
