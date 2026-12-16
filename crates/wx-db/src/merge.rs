//! Incremental SQLite database merger (mirrors `wxManager.merge`).
//!
//! Copies missing tables and merges rows via `INSERT OR IGNORE` in atomic transactions
//! so historical backups and newly decrypted databases combine cleanly without duplicates.

use rusqlite::Connection;
use std::path::Path;
use walkdir::WalkDir;
use wx_core::{Result, WxError};

/// Merge all user tables from `src_db` into `dst_db`, returning the number of inserted rows.
pub fn merge_sqlite_file(dst_db: impl AsRef<Path>, src_db: impl AsRef<Path>) -> Result<usize> {
    let dst_db = dst_db.as_ref();
    let src_db = src_db.as_ref();
    if !src_db.exists() {
        return Ok(0);
    }
    if !dst_db.exists() {
        if let Some(p) = dst_db.parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::copy(src_db, dst_db)?;
        return Ok(1);
    }

    let mut dst = Connection::open(dst_db).map_err(|e| WxError::Database(e.to_string()))?;
    let src_str = src_db.to_string_lossy().replace('\'', "''");
    dst.execute(&format!("ATTACH DATABASE '{src_str}' AS src_merge"), [])
        .map_err(|e| WxError::Database(format!("attach {}: {e}", src_db.display())))?;

    let tables: Vec<(String, String)> = {
        let mut stmt = dst
            .prepare(
                "SELECT name, sql FROM src_merge.sqlite_master
                 WHERE type = 'table' AND name NOT LIKE 'sqlite_%' AND sql IS NOT NULL",
            )
            .map_err(|e| WxError::Database(e.to_string()))?;
        stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| WxError::Database(e.to_string()))?
            .filter_map(|r| r.ok())
            .collect()
    };

    let mut total_inserted = 0usize;
    let tx = dst.transaction().map_err(|e| WxError::Database(e.to_string()))?;

    for (table, create_sql) in tables {
        let exists: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM main.sqlite_master WHERE type='table' AND name=?1",
                [&table],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if exists == 0 {
            let safe_sql = create_sql.replacen("CREATE TABLE ", "CREATE TABLE IF NOT EXISTS ", 1);
            let _ = tx.execute(&safe_sql, []);
        }

        // Compute intersecting column names between main and src_merge tables
        let main_cols = table_columns(&tx, "main", &table);
        let src_cols = table_columns(&tx, "src_merge", &table);
        let common: Vec<String> = main_cols
            .into_iter()
            .filter(|c| src_cols.contains(c))
            .collect();
        if common.is_empty() {
            continue;
        }
        let col_list = common
            .iter()
            .map(|c| format!("\"{}\"", c.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(", ");
        let tbl_quoted = format!("\"{}\"", table.replace('"', "\"\""));
        let sql = format!(
            "INSERT OR IGNORE INTO main.{tbl_quoted} ({col_list}) SELECT {col_list} FROM src_merge.{tbl_quoted}"
        );
        if let Ok(changed) = tx.execute(&sql, []) {
            total_inserted += changed;
        }
    }

    tx.commit().map_err(|e| WxError::Database(e.to_string()))?;
    let _ = dst.execute("DETACH DATABASE src_merge", []);
    Ok(total_inserted)
}

fn table_columns(conn: &Connection, schema: &str, table: &str) -> Vec<String> {
    let q = format!(
        "PRAGMA {schema}.table_info(\"{}\")",
        table.replace('"', "\"\"")
    );
    let Ok(mut stmt) = conn.prepare(&q) else {
        return Vec::new();
    };
    stmt.query_map([], |r| r.get::<_, String>(1))
        .map(|rows| rows.filter_map(|r| r.ok()).collect())
        .unwrap_or_default()
}

/// Merge every `.db` file in `src_dir` into the matching relative path under `dst_dir`.
pub fn merge_db_dir(dst_dir: impl AsRef<Path>, src_dir: impl AsRef<Path>) -> Result<usize> {
    let dst_dir = dst_dir.as_ref();
    let src_dir = src_dir.as_ref();
    let mut total = 0usize;
    for entry in WalkDir::new(src_dir).into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        if entry
            .path()
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("db"))
        {
            let rel = entry.path().strip_prefix(src_dir).unwrap_or(entry.path());
            let dst_file = dst_dir.join(rel);
            total += merge_sqlite_file(&dst_file, entry.path())?;
        }
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_two_sqlite_dbs_without_duplicates() {
        let dir = std::env::temp_dir().join(format!("memotrace_merge_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let dst = dir.join("dst.db");
        let src = dir.join("src.db");

        let c1 = Connection::open(&dst).unwrap();
        c1.execute_batch(
            "CREATE TABLE MSG (MsgSvrID INT PRIMARY KEY, StrContent TEXT);
             INSERT INTO MSG VALUES (1, 'old');",
        )
        .unwrap();
        drop(c1);

        let c2 = Connection::open(&src).unwrap();
        c2.execute_batch(
            "CREATE TABLE MSG (MsgSvrID INT PRIMARY KEY, StrContent TEXT);
             INSERT INTO MSG VALUES (1, 'old'), (2, 'new');",
        )
        .unwrap();
        drop(c2);

        let added = merge_sqlite_file(&dst, &src).unwrap();
        assert_eq!(added, 1);

        let c3 = Connection::open(&dst).unwrap();
        let cnt: i64 = c3
            .query_row("SELECT COUNT(*) FROM MSG", [], |r| r.get(0))
            .unwrap();
        assert_eq!(cnt, 2);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
