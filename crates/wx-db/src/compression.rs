//! Content decompression for WeChat v3 (`CompressContent` raw LZ4 blocks)
//! and WeChat v4 (`message_content` / `compress_content` Zstd frames).

const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

/// Decompress WeChat v4 Zstd-compressed content, falling back to UTF-8 text if uncompressed.
pub fn decompress_v4_content(raw: &[u8]) -> String {
    if raw.is_empty() {
        return String::new();
    }
    if raw.starts_with(&ZSTD_MAGIC)
        && let Ok(decoded) = zstd::stream::decode_all(raw)
    {
        return String::from_utf8_lossy(&decoded)
            .trim_end_matches('\0')
            .to_string();
    }
    String::from_utf8_lossy(raw)
        .trim_end_matches('\0')
        .to_string()
}

/// Decompress WeChat v3 `CompressContent` (raw LZ4 block without size prefix).
/// Uses `lz4_flex` first, then falls back to a permissive raw LZ4 block decoder
/// that tolerates WeChat's trailing padding bytes.
pub fn decompress_v3_lz4(raw: &[u8]) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    // Plaintext XML already?
    if raw.starts_with(b"<?xml") || raw.starts_with(b"<msg") {
        return Some(
            String::from_utf8_lossy(raw)
                .trim_end_matches('\0')
                .to_string(),
        );
    }
    for max_size in [64 * 1024, 256 * 1024, 1024 * 1024] {
        if let Ok(decoded) = lz4_flex::block::decompress(raw, max_size)
            && !decoded.is_empty()
        {
            return Some(
                String::from_utf8_lossy(&decoded)
                    .trim_end_matches('\0')
                    .to_string(),
            );
        }
    }
    // Permissive raw LZ4 block fallback for blocks with trailing padding
    let decoded = lz4_raw_decompress_permissive(raw)?;
    if decoded.is_empty() {
        None
    } else {
        Some(
            String::from_utf8_lossy(&decoded)
                .trim_end_matches('\0')
                .to_string(),
        )
    }
}

fn lz4_raw_decompress_permissive(src: &[u8]) -> Option<Vec<u8>> {
    const MAX_OUT: usize = 4 * 1024 * 1024;
    let mut out = Vec::with_capacity((src.len() * 3).min(MAX_OUT));
    let mut i = 0usize;
    let n = src.len();

    while i < n {
        let token = src[i];
        i += 1;

        let mut lit_len = (token >> 4) as usize;
        if lit_len == 15 {
            while i < n {
                let b = src[i] as usize;
                i += 1;
                lit_len += b;
                if b != 255 {
                    break;
                }
            }
        }
        let lit_end = (i + lit_len).min(n);
        out.extend_from_slice(&src[i..lit_end]);
        i = lit_end;
        if i >= n || out.len() >= MAX_OUT {
            break;
        }
        if i + 2 > n {
            break;
        }
        let offset = u16::from_le_bytes([src[i], src[i + 1]]) as usize;
        i += 2;
        if offset == 0 || offset > out.len() {
            break;
        }
        let mut match_len = (token & 0x0F) as usize + 4;
        if (token & 0x0F) == 15 {
            while i < n {
                let b = src[i] as usize;
                i += 1;
                match_len += b;
                if b != 255 {
                    break;
                }
            }
        }
        if out.len() + match_len > MAX_OUT {
            break;
        }
        for _ in 0..match_len {
            let b = out[out.len() - offset];
            out.push(b);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_zstd_and_lz4() {
        let sample = "<msg><appmsg><title>WeChat v4 Zstd</title></appmsg></msg>";
        let z = zstd::stream::encode_all(sample.as_bytes(), 3).unwrap();
        assert_eq!(decompress_v4_content(&z), sample);

        let lz = lz4_flex::block::compress(sample.as_bytes());
        assert_eq!(decompress_v3_lz4(&lz).as_deref(), Some(sample));
        assert_eq!(
            String::from_utf8(lz4_raw_decompress_permissive(&lz).unwrap()).unwrap(),
            sample
        );
    }
}
