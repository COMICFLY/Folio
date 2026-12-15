pub mod analytics;
pub mod compression;
pub mod merge;
pub mod v3;
pub mod v4;
pub mod xml_parser;

pub use analytics::{AnnualReport, ContactRank, WordFreq, generate_annual_report, top_words};
pub use merge::{merge_db_dir, merge_sqlite_file};
pub use v3::DatabaseV3;
pub use v4::DatabaseV4;

use std::path::Path;
use wx_core::{DataBaseBackend, Result, WeChatVersion};

/// Auto-detects whether `db_dir` contains WeChat v3 (`MicroMsg.db` / `Multi/MSG*.db`)
/// or WeChat v4 (`contact/contact.db` / `contact.db` / `session.db`) decrypted databases.
pub fn open_database(db_dir: impl AsRef<Path>) -> Result<Box<dyn DataBaseBackend>> {
    let dir = db_dir.as_ref();
    if detect_version(dir) == WeChatVersion::V4 {
        Ok(Box::new(DatabaseV4::open(dir)?))
    } else {
        Ok(Box::new(DatabaseV3::open(dir)?))
    }
}

pub fn detect_version(db_dir: impl AsRef<Path>) -> WeChatVersion {
    let dir = db_dir.as_ref();
    let v4_markers = [
        "contact.db",
        "contact/contact.db",
        "session.db",
        "session/session.db",
        "message/message_0.db",
        "message_0.db",
    ];
    if v4_markers.iter().any(|m| dir.join(m).exists()) {
        WeChatVersion::V4
    } else {
        WeChatVersion::V3
    }
}
