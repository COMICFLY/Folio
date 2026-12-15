//! WeChat `.dat` image decryption for both PC v3 (single-byte XOR) and PC v4
//! (`\x07\x08V1\x08\x07` / `\x07\x08V2\x08\x07` hybrid AES-128-ECB + raw + XOR).

use aes::Aes128;
use aes::cipher::{BlockDecrypt, KeyInit, generic_array::GenericArray};
use std::path::{Path, PathBuf};
use wx_core::{Result, WxError};

pub const V4_MAGIC_V1: &[u8; 6] = b"\x07\x08V1\x08\x07";
pub const V4_MAGIC_V2: &[u8; 6] = b"\x07\x08V2\x08\x07";
pub const V4_AES_KEY_V1: &[u8; 16] = b"cfcd208495d565ef";
pub const V4_AES_KEY_V2: &[u8; 16] = b"43e7d25eb1b9bb64";
const V4_HEADER_LEN: usize = 15;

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
    if let Some(aes_key) = is_v4_dat(data) {
        return decode_dat_v4_bytes(data, aes_key, xor_key_hint.unwrap_or(0));
    }
    let (key, fmt) = match xor_key_hint {
        Some(k) => (k, ImageFormat::Unknown),
        None => detect_v3_xor_key(data).ok_or_else(|| {
            WxError::UnsupportedFormat("cannot infer v3 .dat XOR key from header".into())
        })?,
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
    // Strip PKCS7 padding if valid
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

    let rest = &body[aes_padded_len..];
    let xor_len = xor_size.min(rest.len());
    let raw_len = rest.len() - xor_len;

    let mut out = Vec::with_capacity(decrypted_head.len() + rest.len());
    out.extend_from_slice(&decrypted_head);
    out.extend_from_slice(&rest[..raw_len]);
    out.extend(rest[raw_len..].iter().map(|&b| b ^ xor_key));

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
