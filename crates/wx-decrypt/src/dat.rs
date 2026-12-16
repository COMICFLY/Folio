//! WeChat `.dat` image decryption for both PC v3 (single-byte XOR) and PC v4
//! (`\x07\x08V1\x08\x07` / `\x07\x08V2\x08\x07` hybrid AES-128-ECB + raw + XOR).

use aes::Aes128;
use aes::cipher::{BlockDecrypt, KeyInit, generic_array::GenericArray};
use md5::{Digest, Md5};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};
use wx_core::{Result, WxError};

pub const V4_MAGIC_V1: &[u8; 6] = b"\x07\x08V1\x08\x07";
pub const V4_MAGIC_V2: &[u8; 6] = b"\x07\x08V2\x08\x07";
pub const V4_AES_KEY_V1: &[u8; 16] = b"cfcd208495d565ef";
pub const V4_AES_KEY_V2: &[u8; 16] = b"43e7d25eb1b9bb64";
const V4_HEADER_LEN: usize = 15;

#[derive(Default)]
struct V4V2KeyCache {
    wxid: String,
    verified: Option<([u8; 16], u8)>,
    candidates: Vec<([u8; 16], u8)>,
}

fn v4_v2_cache() -> &'static RwLock<V4V2KeyCache> {
    static CACHE: OnceLock<RwLock<V4V2KeyCache>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(V4V2KeyCache::default()))
}

/// Strip `_<4hex>` or trailing `_<suffix>` from a Weixin v4 account folder/wxid.
fn clean_wxid_for_v2(wxid: &str) -> String {
    let trimmed = wxid.trim();
    if let Some((prefix, suffix)) = trimmed.rsplit_once('_')
        && suffix.len() == 4
        && suffix.chars().all(|c| c.is_ascii_hexdigit())
        && !prefix.is_empty()
    {
        return prefix.to_string();
    }
    trimmed.to_string()
}

/// Collect unique numeric `code` values from Weixin `kvcomm/key_<code>_*.statistic` files.
fn collect_kvcomm_codes() -> Vec<String> {
    let mut dirs = Vec::new();
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let base = PathBuf::from(appdata).join("Tencent");
        dirs.push(base.join("xwechat").join("net").join("kvcomm"));
        dirs.push(base.join("xwechat").join("ilink").join("kvcomm"));
        let legacy = base.join("WeChat");
        if let Ok(entries) = std::fs::read_dir(legacy) {
            for e in entries.flatten() {
                dirs.push(e.path().join("kvcomm"));
            }
        }
    }
    let mut seen = HashSet::new();
    let mut codes = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(s) = name.to_str() else { continue };
            if let Some(rest) = s.strip_prefix("key_")
                && s.ends_with(".statistic")
                && let Some((code, _)) = rest.split_once('_')
                && !code.is_empty()
                && code.chars().all(|c| c.is_ascii_digit())
                && seen.insert(code.to_string())
            {
                codes.push(code.to_string());
            }
        }
    }
    codes
}

fn md5_hex16(input: &str) -> [u8; 16] {
    let mut h = Md5::new();
    h.update(input.as_bytes());
    let hex_str = hex::encode(h.finalize());
    let mut out = [0u8; 16];
    out.copy_from_slice(&hex_str.as_bytes()[..16]);
    out
}

fn build_v2_candidates(wxid: &str) -> Vec<([u8; 16], u8)> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |key: [u8; 16], xor: u8| {
        if seen.insert((key, xor)) {
            out.push((key, xor));
        }
    };

    let codes = collect_kvcomm_codes();
    let clean = clean_wxid_for_v2(wxid);
    let mut wxid_variants = Vec::new();
    if !clean.is_empty() {
        wxid_variants.push(clean.as_str());
    }
    if !wxid.is_empty() && wxid != clean {
        wxid_variants.push(wxid);
    }

    for code in &codes {
        let xor_key = (code.parse::<u64>().unwrap_or(0) & 0xFF) as u8;
        for w in &wxid_variants {
            push(md5_hex16(&format!("{code}{w}")), xor_key);
            push(md5_hex16(&format!("{w}{code}")), xor_key);
        }
        push(md5_hex16(code), xor_key);
    }
    // Keep legacy fixed V2 key as final fallback
    push(*V4_AES_KEY_V2, 0);
    out
}

/// Pre-configure offline Weixin 4.x V2 `.dat` image decryption keys derived from
/// `%APPDATA%\Tencent\xwechat\{net,ilink}\kvcomm\key_<code>_*.statistic` and the account `wxid`.
pub fn configure_v4_image_keys(wxid: &str) {
    let candidates = build_v2_candidates(wxid);
    if let Ok(mut guard) = v4_v2_cache().write() {
        if guard.wxid != wxid || guard.candidates.is_empty() {
            guard.wxid = wxid.to_string();
            guard.verified = None;
            guard.candidates = candidates;
        }
    }
}

fn v4_block_is_valid_image(block16: &[u8]) -> bool {
    detect_image_format(block16) != ImageFormat::Unknown || block16.starts_with(b"wxgf")
}

fn resolve_v4_v2_key(data: &[u8], xor_hint: Option<u8>) -> ([u8; 16], u8) {
    if data.len() < V4_HEADER_LEN + 16 {
        return (*V4_AES_KEY_V2, xor_hint.unwrap_or(0));
    }
    let first_block = &data[V4_HEADER_LEN..V4_HEADER_LEN + 16];

    // Fast path: check already-verified key
    if let Ok(guard) = v4_v2_cache().read()
        && let Some((k, x)) = guard.verified
    {
        let mut blk = [0u8; 16];
        blk.copy_from_slice(first_block);
        Aes128::new(GenericArray::from_slice(&k))
            .decrypt_block(GenericArray::from_mut_slice(&mut blk));
        if v4_block_is_valid_image(&blk) {
            return (k, x);
        }
    }

    // Build/fetch candidate list
    let candidates = {
        let read_cands = v4_v2_cache()
            .read()
            .ok()
            .map(|g| g.candidates.clone())
            .unwrap_or_default();
        if read_cands.is_empty() {
            build_v2_candidates("")
        } else {
            read_cands
        }
    };

    for &(k, x) in &candidates {
        let mut blk = [0u8; 16];
        blk.copy_from_slice(first_block);
        Aes128::new(GenericArray::from_slice(&k))
            .decrypt_block(GenericArray::from_mut_slice(&mut blk));
        if v4_block_is_valid_image(&blk) {
            if let Ok(mut guard) = v4_v2_cache().write() {
                guard.verified = Some((k, x));
            }
            return (k, x);
        }
    }

    (*V4_AES_KEY_V2, xor_hint.unwrap_or(0))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Jpg,
    Png,
    Gif,
    Bmp,
    Tiff,
    Webp,
    Unknown,
}

impl ImageFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Jpg => "jpg",
            Self::Png => "png",
            Self::Gif => "gif",
            Self::Bmp => "bmp",
            Self::Tiff => "tiff",
            Self::Webp => "webp",
            Self::Unknown => "bin",
        }
    }
}

pub fn detect_image_format(data: &[u8]) -> ImageFormat {
    if data.starts_with(b"\xFF\xD8\xFF") {
        ImageFormat::Jpg
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        ImageFormat::Png
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        ImageFormat::Gif
    } else if data.starts_with(b"BM") {
        ImageFormat::Bmp
    } else if data.starts_with(b"II*\x00") || data.starts_with(b"MM\x00*") {
        ImageFormat::Tiff
    } else if data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        ImageFormat::Webp
    } else {
        ImageFormat::Unknown
    }
}

fn is_v4_dat(data: &[u8]) -> Option<&'static [u8; 16]> {
    if data.len() < V4_HEADER_LEN {
        return None;
    }
    match &data[0..6] {
        m if m == V4_MAGIC_V1 => Some(V4_AES_KEY_V1),
        m if m == V4_MAGIC_V2 => Some(V4_AES_KEY_V2),
        _ => None,
    }
}

/// Auto-detect single-byte XOR key from WeChat v3 `.dat` first two bytes.
pub fn detect_v3_xor_key(data: &[u8]) -> Option<(u8, ImageFormat)> {
    if data.len() < 2 {
        return None;
    }
    const MAGICS: [([u8; 2], ImageFormat); 5] = [
        ([0xFF, 0xD8], ImageFormat::Jpg),
        ([0x89, 0x50], ImageFormat::Png),
        ([0x47, 0x49], ImageFormat::Gif),
        ([0x42, 0x4D], ImageFormat::Bmp),
        ([0x52, 0x49], ImageFormat::Webp),
    ];
    for ([m0, m1], fmt) in MAGICS {
        let k0 = data[0] ^ m0;
        let k1 = data[1] ^ m1;
        if k0 == k1 {
            return Some((k0, fmt));
        }
    }
    None
}

/// Decodes either a WeChat v3 or v4 `.dat` image buffer in memory.
pub fn decode_dat_bytes(data: &[u8], xor_key_hint: Option<u8>) -> Result<(Vec<u8>, ImageFormat)> {
    if data.len() >= V4_HEADER_LEN {
        if &data[0..6] == V4_MAGIC_V1 {
            return decode_dat_v4_bytes(data, V4_AES_KEY_V1, xor_key_hint.unwrap_or(0));
        }
        if &data[0..6] == V4_MAGIC_V2 {
            let (aes_key, derived_xor) = resolve_v4_v2_key(data, xor_key_hint);
            // Prefer the derived kvcomm XOR key (`code & 0xFF`) when non-zero; fall back to hint
            let effective_xor = if derived_xor != 0 {
                derived_xor
            } else {
                xor_key_hint.unwrap_or(0)
            };
            return decode_dat_v4_bytes(data, &aes_key, effective_xor);
        }
    }
    // Fast path: already plain unencrypted image (common in Weixin v4 `.dat` files)
    let plain_fmt = detect_image_format(data);
    if plain_fmt != ImageFormat::Unknown {
        return Ok((data.to_vec(), plain_fmt));
    }
    // Always prefer header-detected XOR key (handles any single-byte XOR key even if
    // `xor_key_hint` is stale or `Some(0)` on Weixin v4).
    let (key, fmt) = match detect_v3_xor_key(data) {
        Some(pair) => pair,
        None => match xor_key_hint {
            Some(k) => (k, ImageFormat::Unknown),
            None => {
                return Err(WxError::UnsupportedFormat(
                    "cannot infer v3 .dat XOR key from header".into(),
                ));
            }
        },
    };
    let decoded: Vec<u8> = data.iter().map(|&b| b ^ key).collect();
    let detected = detect_image_format(&decoded);
    let final_fmt = if detected != ImageFormat::Unknown {
        detected
    } else {
        fmt
    };
    Ok((decoded, final_fmt))
}

fn decode_dat_v4_bytes(
    data: &[u8],
    aes_key: &[u8; 16],
    xor_key: u8,
) -> Result<(Vec<u8>, ImageFormat)> {
    let aes_size = u32::from_le_bytes(data[6..10].try_into().unwrap()) as usize;
    let xor_size = u32::from_le_bytes(data[10..14].try_into().unwrap()) as usize;

    let body = &data[V4_HEADER_LEN..];
    // AES-128-ECB padded region size is rounded up to a 16-byte block boundary (with PKCS7 padding)
    let aes_padded_len = if aes_size == 0 {
        0
    } else {
        aes_size + (16 - (aes_size % 16))
    };
    if aes_padded_len > body.len() {
        return Err(WxError::DecryptionFailed(
            "v4 .dat AES region exceeds file length".into(),
        ));
    }

    let cipher = Aes128::new(GenericArray::from_slice(aes_key));
    let mut decrypted_head = body[..aes_padded_len].to_vec();
    for block in decrypted_head.chunks_exact_mut(16) {
        cipher.decrypt_block(GenericArray::from_mut_slice(block));
    }
    // Strip PKCS7 padding if valid, and clamp to `aes_size` (Weixin 4.1/4.2 V2 places a
    // 16-byte device-dependent trailer right after the `aes_size` ciphertext block).
    if let Some(&pad) = decrypted_head.last() {
        let p = pad as usize;
        if p >= 1
            && p <= 16
            && p <= decrypted_head.len()
            && decrypted_head[decrypted_head.len() - p..]
                .iter()
                .all(|&b| b == pad)
        {
            decrypted_head.truncate(decrypted_head.len() - p);
        }
    }
    if decrypted_head.len() > aes_size {
        decrypted_head.truncate(aes_size);
    }

    let rest = &body[aes_padded_len..];
    let xor_len = xor_size.min(rest.len());
    let raw_len = rest.len() - xor_len;
    let tail = &rest[raw_len..];

    // Auto-verify / infer the exact tail XOR key from standard image trailers (JPEG EOI / PNG IEND)
    // so mismatched hints or multi-key histories never corrupt PNG CRCs or JPEG tails.
    let head_fmt = detect_image_format(&decrypted_head);
    let effective_tail_xor = if xor_len >= 2 && head_fmt == ImageFormat::Jpg {
        let k0 = tail[tail.len() - 2] ^ 0xFF;
        let k1 = tail[tail.len() - 1] ^ 0xD9;
        if k0 == k1 { k0 } else { xor_key }
    } else if xor_len >= 8 && head_fmt == ImageFormat::Png {
        const PNG_IEND: [u8; 8] = [0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82];
        let k0 = tail[tail.len() - 8] ^ PNG_IEND[0];
        if (1..8).all(|i| (tail[tail.len() - 8 + i] ^ PNG_IEND[i]) == k0) {
            k0
        } else {
            xor_key
        }
    } else {
        xor_key
    };

    let mut out = Vec::with_capacity(decrypted_head.len() + rest.len());
    out.extend_from_slice(&decrypted_head);
    out.extend_from_slice(&rest[..raw_len]);
    out.extend(tail.iter().map(|&b| b ^ effective_tail_xor));

    let fmt = detect_image_format(&out);
    Ok((out, fmt))
}

pub fn decode_dat_file(
    in_path: impl AsRef<Path>,
    out_dir: impl AsRef<Path>,
    xor_key_hint: Option<u8>,
) -> Result<PathBuf> {
    let data = std::fs::read(in_path.as_ref())?;
    let (decoded, fmt) = decode_dat_bytes(&data, xor_key_hint)?;
    std::fs::create_dir_all(out_dir.as_ref())?;
    let stem = in_path
        .as_ref()
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("image");
    let out_path = out_dir
        .as_ref()
        .join(format!("{stem}.{}", fmt.extension()));
    std::fs::write(&out_path, decoded)?;
    Ok(out_path)
}

/// Auto-discover WeChat v4 single-byte XOR key from thumbnail `*_t.dat` files
/// by comparing the last 2 bytes against JPEG EOI (`0xFF, 0xD9`), mirroring `get_decode_code_v4`.
/// Strictly bounded so large media directories never stall.
pub fn detect_v4_xor_key_from_dir(wx_dir: impl AsRef<Path>) -> Option<u8> {
    let mut votes = [0usize; 256];
    let mut found = 0usize;
    let mut visited = 0usize;
    const MAX_VISITED: usize = 2000;

    // Only scan v4 cache/msg subdirectories if present
    let roots: Vec<PathBuf> = ["cache", "msg", "temp"]
        .iter()
        .map(|s| wx_dir.as_ref().join(s))
        .filter(|p| p.exists())
        .collect();
    if roots.is_empty() {
        return None;
    }

    for root in roots {
        for entry in walkdir::WalkDir::new(root)
            .max_depth(5)
            .into_iter()
            .flatten()
        {
            visited += 1;
            if visited > MAX_VISITED {
                break;
            }
            if !entry.file_type().is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy();
            if !name.ends_with("_t.dat") {
                continue;
            }
            let Ok(bytes) = std::fs::read(entry.path()) else {
                continue;
            };
            if bytes.len() < V4_HEADER_LEN + 2 || is_v4_dat(&bytes).is_none() {
                continue;
            }
            let k0 = bytes[bytes.len() - 2] ^ 0xFF;
            let k1 = bytes[bytes.len() - 1] ^ 0xD9;
            if k0 == k1 {
                votes[k0 as usize] += 1;
                found += 1;
                if found >= 4 {
                    break;
                }
            }
        }
        if found >= 4 || visited > MAX_VISITED {
            break;
        }
    }
    votes
        .iter()
        .enumerate()
        .filter(|&(_, &c)| c > 0)
        .max_by_key(|&(_, &c)| c)
        .map(|(k, _)| k as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::BlockEncrypt;

    #[test]
    fn decodes_v3_xor_jpg() {
        let fake_jpg = b"\xFF\xD8\xFF\xE0hello_jpeg_payload\xFF\xD9";
        let xor_key = 0x5Au8;
        let encoded: Vec<u8> = fake_jpg.iter().map(|&b| b ^ xor_key).collect();
        let (dec, fmt) = decode_dat_bytes(&encoded, None).unwrap();
        assert_eq!(fmt, ImageFormat::Jpg);
        assert_eq!(dec, fake_jpg);
    }

    #[test]
    fn decodes_v4_aes_ecb_and_xor_tail() {
        let mut head = b"\x89PNG\r\n\x1a\n01234567".to_vec(); // 16 bytes
        let aes_size = head.len() as u32;
        // PKCS7 pad with 16 bytes of 0x10
        head.extend_from_slice(&[16u8; 16]);
        let cipher = Aes128::new(GenericArray::from_slice(V4_AES_KEY_V1));
        for block in head.chunks_exact_mut(16) {
            cipher.encrypt_block(GenericArray::from_mut_slice(block));
        }

        let middle = b"RAW_MIDDLE_CHUNK";
        let tail_plain = b"XOR_TAIL";
        let xor_key = 0x33u8;
        let tail_enc: Vec<u8> = tail_plain.iter().map(|&b| b ^ xor_key).collect();

        let mut dat = Vec::new();
        dat.extend_from_slice(V4_MAGIC_V1);
        dat.extend_from_slice(&aes_size.to_le_bytes());
        dat.extend_from_slice(&(tail_plain.len() as u32).to_le_bytes());
        dat.push(0); // 15th header byte
        dat.extend_from_slice(&head);
        dat.extend_from_slice(middle);
        dat.extend_from_slice(&tail_enc);

        let (dec, fmt) = decode_dat_bytes(&dat, Some(xor_key)).unwrap();
        assert_eq!(fmt, ImageFormat::Png);
        let mut expected = b"\x89PNG\r\n\x1a\n01234567".to_vec();
        expected.extend_from_slice(middle);
        expected.extend_from_slice(tail_plain);
        assert_eq!(dec, expected);
    }
}
