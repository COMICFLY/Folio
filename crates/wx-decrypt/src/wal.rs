//! SQLite / SQLCipher WAL (`*.db-wal`) parser & transactional frame extractor.
//!
//! While WeChat PC (3.x / 4.x) is running, newly sent and received messages live inside
//! `MSG*.db-wal` and `MicroMsg.db-wal` until SQLite checkpoints them into the main `.db` file.
//! In SQLCipher, the 32-byte WAL header and each 24-byte frame header are plaintext, while
//! each 4096-byte frame page payload is encrypted using the same key/salt as the main `.db`.
//!
//! This module validates the WAL header checksum, salt generation, and cumulative frame
//! checksums, and returns ONLY committed pages (respecting transaction atomicity via
//! `db_size_after_commit > 0`) so live decryption while WeChat is running is always consistent.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const WAL_HEADER_SIZE: usize = 32;
pub const WAL_FRAME_HEADER_SIZE: usize = 24;
const WAL_MAGIC_LE: u32 = 0x377f_0682;
const WAL_MAGIC_BE: u32 = 0x377f_0683;

/// Committed WAL snapshot ready to overlay onto the decrypted main `.db` file.
#[derive(Debug, Default)]
pub struct CommittedWal {
    /// Latest committed encrypted page bytes per 1-based SQLite page number.
    pub pages: HashMap<u32, Vec<u8>>,
    /// Database size in pages after the last committed transaction (`0` if no committed tx).
    pub db_size_pages: u32,
    /// Total valid committed frames applied.
    pub committed_frames: usize,
}

/// Companion `-wal` path for a given `.db` file (e.g. `MSG5.db` -> `MSG5.db-wal`).
pub fn wal_path_for(db_path: &Path) -> PathBuf {
    let mut os = db_path.as_os_str().to_os_string();
    os.push("-wal");
    PathBuf::from(os)
}

/// Official SQLite WAL checksum algorithm (cumulative 32-bit word mixing).
pub fn wal_checksum(data: &[u8], init: (u32, u32), big_endian: bool) -> (u32, u32) {
    let (mut s0, mut s1) = init;
    for chunk in data.chunks_exact(8) {
        let (x0, x1) = if big_endian {
            (
                u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]),
                u32::from_be_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]),
            )
        } else {
            (
                u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]),
                u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]),
            )
        };
        s0 = s0.wrapping_add(x0).wrapping_add(s1);
        s1 = s1.wrapping_add(x1).wrapping_add(s0);
    }
    (s0, s1)
}

/// Parse a raw WAL byte buffer and return all cryptographically checksum-verified,
/// transactionally committed page frames matching the current WAL salt generation.
pub fn parse_committed_wal(wal_bytes: &[u8], expected_page_size: usize) -> Option<CommittedWal> {
    if wal_bytes.len() < WAL_HEADER_SIZE + WAL_FRAME_HEADER_SIZE + expected_page_size {
        return None;
    }

    let hdr = &wal_bytes[..WAL_HEADER_SIZE];
    let magic = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    let big_endian = match magic {
        WAL_MAGIC_LE => false,
        WAL_MAGIC_BE => true,
        _ => return None,
    };

    let page_size = u32::from_be_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]) as usize;
    if page_size != expected_page_size {
        return None;
    }

    let salt1 = u32::from_be_bytes([hdr[16], hdr[17], hdr[18], hdr[19]]);
    let salt2 = u32::from_be_bytes([hdr[20], hdr[21], hdr[22], hdr[23]]);
    let hdr_cksum1 = u32::from_be_bytes([hdr[24], hdr[25], hdr[26], hdr[27]]);
    let hdr_cksum2 = u32::from_be_bytes([hdr[28], hdr[29], hdr[30], hdr[31]]);

    let computed_hdr = wal_checksum(&hdr[..24], (0, 0), big_endian);
    if computed_hdr != (hdr_cksum1, hdr_cksum2) {
        return None;
    }

    let frame_stride = WAL_FRAME_HEADER_SIZE + page_size;
    let mut running_cksum = computed_hdr;
    let mut pending_tx: Vec<(u32, &[u8])> = Vec::new();
    let mut committed = CommittedWal::default();

    let mut offset = WAL_HEADER_SIZE;
    while offset + frame_stride <= wal_bytes.len() {
        let fhdr = &wal_bytes[offset..offset + WAL_FRAME_HEADER_SIZE];
        let page = &wal_bytes[offset + WAL_FRAME_HEADER_SIZE..offset + frame_stride];
        offset += frame_stride;

        let pgno = u32::from_be_bytes([fhdr[0], fhdr[1], fhdr[2], fhdr[3]]);
        let db_size = u32::from_be_bytes([fhdr[4], fhdr[5], fhdr[6], fhdr[7]]);
        let fsalt1 = u32::from_be_bytes([fhdr[8], fhdr[9], fhdr[10], fhdr[11]]);
        let fsalt2 = u32::from_be_bytes([fhdr[12], fhdr[13], fhdr[14], fhdr[15]]);
        let fcksum1 = u32::from_be_bytes([fhdr[16], fhdr[17], fhdr[18], fhdr[19]]);
        let fcksum2 = u32::from_be_bytes([fhdr[20], fhdr[21], fhdr[22], fhdr[23]]);

        if pgno == 0 || fsalt1 != salt1 || fsalt2 != salt2 {
            break;
        }

        let c = wal_checksum(&fhdr[..8], running_cksum, big_endian);
        let c = wal_checksum(page, c, big_endian);
        if c != (fcksum1, fcksum2) {
            break;
        }
        running_cksum = c;

        pending_tx.push((pgno, page));

        if db_size > 0 {
            // Commit this transaction atomically
            for (pno, pbytes) in pending_tx.drain(..) {
                committed.pages.insert(pno, pbytes.to_vec());
                committed.committed_frames += 1;
            }
            committed.db_size_pages = db_size;
        }
    }

    if committed.committed_frames == 0 {
        return None;
    }
    // Drop any pages beyond the final committed DB size (e.g. after vacuum/shrink)
    if committed.db_size_pages > 0 {
        let max_pg = committed.db_size_pages;
        committed.pages.retain(|&pno, _| pno >= 1 && pno <= max_pg);
    }
    Some(committed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_committed_and_ignores_uncommitted_wal_frames() {
        let page_size = 4096usize;
        let salt1: u32 = 0x1122_3344;
        let salt2: u32 = 0x5566_7788;
        let mut buf = Vec::new();

        // Build valid LE WAL header
        let mut hdr = [0u8; 32];
        hdr[0..4].copy_from_slice(&WAL_MAGIC_LE.to_be_bytes());
        hdr[4..8].copy_from_slice(&3007000u32.to_be_bytes());
        hdr[8..12].copy_from_slice(&(page_size as u32).to_be_bytes());
        hdr[16..20].copy_from_slice(&salt1.to_be_bytes());
        hdr[20..24].copy_from_slice(&salt2.to_be_bytes());
        let mut cksum = wal_checksum(&hdr[..24], (0, 0), false);
        hdr[24..28].copy_from_slice(&cksum.0.to_be_bytes());
        hdr[28..32].copy_from_slice(&cksum.1.to_be_bytes());
        buf.extend_from_slice(&hdr);

        let mut push_frame = |pgno: u32, db_size: u32, fill: u8| {
            let page = vec![fill; page_size];
            let mut fhdr = [0u8; 24];
            fhdr[0..4].copy_from_slice(&pgno.to_be_bytes());
            fhdr[4..8].copy_from_slice(&db_size.to_be_bytes());
            fhdr[8..12].copy_from_slice(&salt1.to_be_bytes());
            fhdr[12..16].copy_from_slice(&salt2.to_be_bytes());
            cksum = wal_checksum(&fhdr[..8], cksum, false);
            cksum = wal_checksum(&page, cksum, false);
            fhdr[16..20].copy_from_slice(&cksum.0.to_be_bytes());
            fhdr[20..24].copy_from_slice(&cksum.1.to_be_bytes());
            buf.extend_from_slice(&fhdr);
            buf.extend_from_slice(&page);
        };

        // Tx 1 (committed): page 2 + page 3, db_size = 5
        push_frame(2, 0, 0xAA);
        push_frame(3, 5, 0xBB);
        // Tx 2 (uncommitted trailing frame): page 2 overwritten with 0xCC, db_size = 0
        push_frame(2, 0, 0xCC);

        let parsed = parse_committed_wal(&buf, page_size).expect("valid wal");
        assert_eq!(parsed.db_size_pages, 5);
        assert_eq!(parsed.committed_frames, 2);
        assert_eq!(parsed.pages.get(&2).unwrap()[0], 0xAA);
        assert_eq!(parsed.pages.get(&3).unwrap()[0], 0xBB);
    }
}
