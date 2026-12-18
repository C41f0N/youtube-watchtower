use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::storage::now_ts;

#[derive(Clone)]
pub struct Database {
    pub path: String,
    conn: Arc<Mutex<Connection>>,
}

pub const MIGRATION_001: &str = include_str!("../../../../sql/sqlite/001_init.sql");
pub const MIGRATION_002: &str = include_str!("../../../../sql/sqlite/002_seed_channel_only.sql");
pub const MIGRATION_003: &str = include_str!("../../../../sql/sqlite/003_auto_crawl_state.sql");
pub const MIGRATION_004: &str = include_str!("../../../../sql/sqlite/004_pending_seed_options.sql");

impl Database {
    pub async fn connect(path: &str, busy_timeout_ms: u64) -> Result<Self> {
        if path != ":memory:" {
            if let Some(parent) = Path::new(path).parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)?;
                }
            }
        }
        let conn = Connection::open(path).with_context(|| format!("open sqlite {path}"))?;
        conn.busy_timeout(std::time::Duration::from_millis(busy_timeout_ms))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        conn.pragma_update(None, "cache_size", -64000)?;
        conn.pragma_update(None, "mmap_size", 268435456i64)?;
        Ok(Self {
            path: path.to_string(),
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub async fn user_version(&self) -> Result<i64> {
        Ok(self.lock().query_row("PRAGMA user_version", [], |row| row.get(0))?)
    }

    pub async fn migrate(&self) -> Result<Vec<i64>> {
        let conn = self.lock();
        let mut current: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        let migrations = [(1, MIGRATION_001), (2, MIGRATION_002), (3, MIGRATION_003), (4, MIGRATION_004)];
        let mut applied = Vec::new();
        for (version, sql) in migrations {
            if version <= current {
                continue;
            }
            conn.execute_batch(sql)
                .with_context(|| format!("apply migration {version}"))?;
            conn.execute_batch(&format!("PRAGMA user_version = {version};"))?;
            current = version;
            applied.push(version);
        }
        Ok(applied)
    }

    pub fn apply_schema(&self, sql: &str) -> Result<()> {
        self.lock().execute_batch(sql)?;
        Ok(())
    }

    pub fn execute(&self, sql: &str, params: impl rusqlite::Params) -> Result<usize> {
        Ok(self.lock().execute(sql, params)?)
    }

    pub fn execute_batch(&self, sql: &str) -> Result<()> {
        self.lock().execute_batch(sql)?;
        Ok(())
    }

    pub fn query_one<T, F>(&self, sql: &str, params: impl rusqlite::Params, mut f: F) -> Result<Option<T>>
    where
        F: FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    {
        let conn = self.lock();
        let mut stmt = conn.prepare(sql)?;
        let mut rows = stmt.query(params)?;
        if let Some(row) = rows.next()? {
            Ok(Some(f(row)?))
        } else {
            Ok(None)
        }
    }

    pub fn query_all<T, F>(&self, sql: &str, params: impl rusqlite::Params, mut f: F) -> Result<Vec<T>>
    where
        F: FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    {
        let conn = self.lock();
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map(params, |row| f(row))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn fetchval_i64(&self, sql: &str, params: impl rusqlite::Params) -> Result<i64> {
        let conn = self.lock();
        let mut stmt = conn.prepare(sql)?;
        let mut rows = stmt.query(params)?;
        if let Some(row) = rows.next()? {
            let v: Option<i64> = row.get(0)?;
            Ok(v.unwrap_or(0))
        } else {
            Ok(0)
        }
    }

    pub fn fetchval_f64(&self, sql: &str, params: impl rusqlite::Params) -> Result<Option<f64>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(sql)?;
        let mut rows = stmt.query(params)?;
        if let Some(row) = rows.next()? {
            Ok(row.get(0)?)
        } else {
            Ok(None)
        }
    }

    pub fn fetchval_string(&self, sql: &str, params: impl rusqlite::Params) -> Result<Option<String>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(sql)?;
        let mut rows = stmt.query(params)?;
        if let Some(row) = rows.next()? {
            Ok(row.get(0)?)
        } else {
            Ok(None)
        }
    }

    /// Serialized write transaction. BEGIN IMMEDIATE so concurrent processes
    /// (e.g. the legacy Python CLI) do not interleave reads/writes.
    pub fn transaction<T, F>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&Connection) -> Result<T>,
    {
        let conn = self.lock();
        conn.execute_batch("BEGIN IMMEDIATE")?;
        match f(&conn) {
            Ok(value) => {
                conn.execute_batch("COMMIT")?;
                Ok(value)
            }
            Err(err) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(err)
            }
        }
    }

    pub async fn health(&self) -> Value {
        let conn = self.lock();
        let version: String = conn
            .query_row("SELECT sqlite_version()", [], |row| row.get(0))
            .unwrap_or_default();
        let now: String = conn
            .query_row("SELECT strftime('%Y-%m-%dT%H:%M:%SZ','now')", [], |row| row.get(0))
            .unwrap_or_default();
        json!({"ok": true, "engine": "sqlite", "version": version, "now": now, "path": self.path})
    }
}

pub async fn table_exists(db: &Database, table: &str) -> Result<bool> {
    let row = db
        .query_one(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?",
            params![table],
            |row| row.get::<_, i64>(0),
        )?;
    Ok(row.is_some())
}

pub async fn set_user_version_unchecked(db: &Database, version: i64) -> Result<()> {
    db.execute_batch(&format!("PRAGMA user_version = {version};"))
}

pub fn _unused_optional(conn: &Connection) -> Result<Option<i64>> {
    Ok(conn.query_row("SELECT 1", [], |row| row.get(0)).optional()?)
}

pub fn _now_ts() -> i64 {
    now_ts()
}
