// ABOUTME: Pending rename previews stored in <root>/.codegraph/refactors.db.
// ABOUTME: Separate from graph.db so previews never take the indexer's write lock.

use rusqlite::{Connection, OptionalExtension, Result, params};
use std::path::{Path, PathBuf};

/// Preview persisted by `refactor(mode=rename)` and consumed by `apply_refactor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRefactor {
    pub id: String,
    /// Epoch seconds.
    pub created_at: i64,
    pub repo_root: String,
    pub old_name: String,
    pub new_name: String,
    /// JSON array with every edit (including `old`/`new` strings for exact replacement).
    pub edits: String,
}

/// Default preview lifetime, matching CRG's `REFACTOR_EXPIRY_SECONDS`.
pub const TTL_SECONDS: i64 = 600;

pub fn pending_db_path(root: &Path) -> PathBuf {
    root.join(crate::sqlite_store::DATA_DIR)
        .join("refactors.db")
}

/// Opens (creating as needed) the preview database. WAL keeps readers and writers apart; no
/// `write.lock` is taken and graph.db's `data_version` is untouched.
pub fn open_pending(root: &Path) -> Result<Connection> {
    let path = pending_db_path(root);
    let dir = path.parent().expect("pending db has a parent directory");
    std::fs::create_dir_all(dir)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let gitignore = dir.join(".gitignore");
    if !gitignore.exists() {
        let _ = std::fs::write(&gitignore, "# Auto-generated preview database.\n*\n");
    }
    let conn = Connection::open(&path)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.execute(
        "CREATE TABLE IF NOT EXISTS cg_pending_refactors (
            id TEXT PRIMARY KEY,
            created_at INTEGER NOT NULL,
            repo_root TEXT NOT NULL,
            old_name TEXT NOT NULL,
            new_name TEXT NOT NULL,
            edits TEXT NOT NULL
        )",
        [],
    )?;
    Ok(conn)
}

/// Generates a fresh 8-hex id, retrying on collision.
pub fn new_pending_id(conn: &Connection) -> Result<String> {
    for _ in 0..100 {
        let id = format!("{:08x}", fastrand::u32(..));
        if load_pending(conn, &id)?.is_none() {
            return Ok(id);
        }
    }
    Err(rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CONSTRAINT_PRIMARYKEY),
        Some("could not allocate a unique refactor_id".to_string()),
    ))
}

pub fn save_pending(conn: &Connection, p: &PendingRefactor) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO cg_pending_refactors
         (id, created_at, repo_root, old_name, new_name, edits) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            p.id,
            p.created_at,
            p.repo_root,
            p.old_name,
            p.new_name,
            p.edits
        ],
    )?;
    Ok(())
}

pub fn load_pending(conn: &Connection, id: &str) -> Result<Option<PendingRefactor>> {
    conn.query_row(
        "SELECT id, created_at, repo_root, old_name, new_name, edits
         FROM cg_pending_refactors WHERE id = ?1",
        [id],
        |r| {
            Ok(PendingRefactor {
                id: r.get(0)?,
                created_at: r.get(1)?,
                repo_root: r.get(2)?,
                old_name: r.get(3)?,
                new_name: r.get(4)?,
                edits: r.get(5)?,
            })
        },
    )
    .optional()
}

pub fn delete_pending(conn: &Connection, id: &str) -> Result<()> {
    conn.execute("DELETE FROM cg_pending_refactors WHERE id = ?1", [id])?;
    Ok(())
}

/// Removes previews strictly older than `ttl_s` seconds and returns the number removed.
pub fn cleanup_expired(conn: &Connection, now: i64, ttl_s: i64) -> Result<usize> {
    let cutoff = now - ttl_s;
    conn.execute(
        "DELETE FROM cg_pending_refactors WHERE created_at < ?1",
        [cutoff],
    )
}
