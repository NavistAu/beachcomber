//! Unified SQLite persistence (`PersistManager`) for `:persist` overlays,
//! `:eval:memo` entries, and source/provider history.
//!
//! All persistence is stored in SQLite databases using the unified `records`
//! table (WAL mode, `synchronous = NORMAL`, `busy_timeout = 5000`). On first
//! startup, legacy `puts.json` files and early-0.12 `persisted_puts` tables
//! are migrated automatically into `records`.

use crate::config::{MaxAge, ResolvedStoreConfig};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tracing::warn;

/// One persisted `:persist` overlay: what replays it across restarts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Persisted {
    /// The address's key, canonical: `namespace` or `namespace.node…`.
    pub key: String,
    /// The directory, as the put stored it; absent for the global entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub data: serde_json::Value,
    /// When a ttl'd put expires, in milliseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<u64>,
    /// The config schema `data` was put at ([`crate::config::migrate`]): a
    /// `:template` put's templates are migrated from it on replay. Absent is 1.
    #[serde(default = "schema_one", skip_serializing_if = "is_schema_one")]
    pub schema: i64,
}

/// One persisted `:eval:memo` entry: distinguishes a memo of absence
/// (`data = None`, stored with `deleted = 0`) from a tombstone (`deleted = 1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersistedMemo {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<u64>,
    pub recorded_at: u64,
    #[serde(default = "schema_one", skip_serializing_if = "is_schema_one")]
    pub schema: i64,
}

fn schema_one() -> i64 {
    1
}

fn is_schema_one(schema: &i64) -> bool {
    *schema == 1
}

impl Persisted {
    /// The whole seconds of ttl left at `now_ms`, rounded up: `None` for a put
    /// with no ttl, `Some(None)` for one already expired.
    pub fn remaining_secs(&self, now_ms: u64) -> Option<Option<u64>> {
        self.expires.map(|at| {
            at.checked_sub(now_ms)
                .filter(|&ms| ms > 0)
                .map(|ms| ms.div_ceil(1000))
        })
    }

    /// This entry at the current config schema: a `:template` or `:macro` put's strings
    /// through [`crate::config::migrate::template`]; any other data as it is.
    pub fn migrated(mut self) -> Self {
        let current = crate::config::migrate::current();
        if self.schema >= current {
            return self;
        }
        let head = libbeachcomber::key::head_of(&self.key);
        if matches!(
            libbeachcomber::key::parse_facet(head),
            Ok(Some(
                libbeachcomber::key::Facet::Template | libbeachcomber::key::Facet::Macro
            ))
        ) {
            migrate_strings(&mut self.data, self.schema);
        }
        self.schema = current;
        self
    }

    /// Whether this entry's address is `key` at `path`, or lies below it.
    fn at_or_below(&self, key: &str, path: Option<&str>) -> bool {
        self.path.as_deref() == path && libbeachcomber::key::within(&self.key, key)
    }
}

/// Every string in `data`, a template at schema `from`, migrated.
fn migrate_strings(data: &mut serde_json::Value, from: i64) {
    match data {
        serde_json::Value::String(s) => *s = crate::config::migrate::template(s, from),
        serde_json::Value::Array(items) => items.iter_mut().for_each(|v| migrate_strings(v, from)),
        serde_json::Value::Object(map) => map.values_mut().for_each(|v| migrate_strings(v, from)),
        _ => {}
    }
}

/// Milliseconds since the Unix epoch, now.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Per-write or per-store retention policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetentionPolicy {
    pub max_rows: u64,
    pub max_age: MaxAge,
    pub dedupe: bool,
}

/// A single record to write into a persistence store.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordWrite {
    pub key: String,
    pub path: Option<String>,
    pub layer: String,
    pub source_name: String,
    pub data: Option<serde_json::Value>,
    pub meta: Option<serde_json::Value>,
    pub expires: Option<u64>,
    pub schema: i64,
}

/// One historical sample returned by [`PersistManager::query_history`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistorySample {
    pub at: u64,
    pub value: serde_json::Value,
}

/// Parameters for querying history from a persistence store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryQuery {
    pub key: String,
    pub path: Option<String>,
    pub layer: Option<String>,
    pub source_name: Option<String>,
    pub store: Option<String>,
    pub limit: usize,
    pub since_ms: Option<u64>,
    pub until_ms: Option<u64>,
}

const SCHEMA_SQL: &str = "
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA busy_timeout = 5000;
CREATE TABLE IF NOT EXISTS records (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    key TEXT NOT NULL,
    path TEXT NOT NULL DEFAULT '',
    layer TEXT NOT NULL,
    source_name TEXT NOT NULL DEFAULT '',
    data TEXT,
    meta TEXT,
    recorded_at INTEGER NOT NULL,
    expires INTEGER,
    retain_until INTEGER,
    deleted INTEGER NOT NULL DEFAULT 0,
    schema INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX IF NOT EXISTS idx_records_lookup
    ON records (layer, key, path, source_name, recorded_at DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx_records_key_path
    ON records (key, path, recorded_at DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx_records_retain
    ON records (retain_until) WHERE retain_until IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_records_expires
    ON records (expires) WHERE expires IS NOT NULL;
";

/// Returns `true` only for genuine SQLite database corruption (`SQLITE_NOTADB`
/// or `SQLITE_CORRUPT`), never for transient `SQLITE_BUSY` or permission errors.
fn is_sqlite_corruption(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error {
                code: rusqlite::ErrorCode::NotADatabase | rusqlite::ErrorCode::DatabaseCorrupt,
                ..
            },
            _
        )
    )
}

/// Remove a corrupt SQLite file and any WAL/SHM sidecars.
fn remove_corrupt_db(path: &Path) {
    let _ = std::fs::remove_file(path);
    let mut wal = path.as_os_str().to_os_string();
    wal.push("-wal");
    let _ = std::fs::remove_file(&wal);
    let mut shm = path.as_os_str().to_os_string();
    shm.push("-shm");
    let _ = std::fs::remove_file(&shm);
}

/// Walk candidate paths nearest-first, ending with `""` (global).
fn ancestor_paths(path: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(p) = path
        && !p.is_empty()
    {
        let mut cur = Path::new(p);
        loop {
            if let Some(s) = cur.to_str()
                && !s.is_empty()
            {
                out.push(s.to_string());
            }
            match cur.parent() {
                Some(parent) if parent != cur && !parent.as_os_str().is_empty() => {
                    cur = parent;
                }
                _ => break,
            }
        }
    }
    out.push(String::new());
    out
}

fn retain_until_ms(recorded_at: u64, max_age: MaxAge) -> Option<i64> {
    match max_age {
        MaxAge::Unlimited => None,
        MaxAge::Duration(d) => recorded_at
            .checked_add(d.as_millis() as u64)
            .and_then(|v| i64::try_from(v).ok()),
    }
}

fn parse_opt_json(s: Option<String>) -> Option<serde_json::Value> {
    s.and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
}

/// Raw overlay row read from a single SQLite store before cross-store merge.
struct OverlayRow {
    id: i64,
    key: String,
    path: Option<String>,
    data: Option<serde_json::Value>,
    expires: Option<u64>,
    schema: i64,
    recorded_at: u64,
    deleted: bool,
}

/// Raw memo row read from a single SQLite store before cross-store merge.
struct MemoRow {
    id: i64,
    key: String,
    path: Option<String>,
    data: Option<serde_json::Value>,
    meta: Option<serde_json::Value>,
    expires: Option<u64>,
    schema: i64,
    recorded_at: u64,
    deleted: bool,
}

/// Maximum queued background writes per SQLite store before backpressure drops.
const BG_WRITE_QUEUE_CAPACITY: usize = 1024;

enum BackgroundOp {
    Write {
        write: Box<RecordWrite>,
        policy: Option<RetentionPolicy>,
        recorded_at: u64,
    },
    Flush(std::sync::mpsc::SyncSender<()>),
}

struct BgWriter {
    tx: Option<std::sync::mpsc::SyncSender<BackgroundOp>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for BgWriter {
    fn drop(&mut self) {
        // Close the sender so the worker drains all queued writes in order and exits.
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Core state for a single named SQLite persistence store backed by the unified
/// `records` table. Held inside `Arc` so the per-store background writer thread
/// can share it without creating a reference cycle with [`BgWriter`].
struct SqliteStoreCore {
    config: ResolvedStoreConfig,
    conn: Mutex<Option<rusqlite::Connection>>,
}

/// A single named SQLite persistence store with a lazily-started bounded
/// single-writer background thread for FIFO async persistence.
struct SqliteStore {
    core: Arc<SqliteStoreCore>,
    bg: Mutex<Option<BgWriter>>,
}

impl SqliteStore {
    fn new(config: ResolvedStoreConfig) -> Self {
        Self {
            core: Arc::new(SqliteStoreCore {
                config,
                conn: Mutex::new(None),
            }),
            bg: Mutex::new(None),
        }
    }

    fn config(&self) -> &ResolvedStoreConfig {
        &self.core.config
    }

    fn default_policy(&self) -> RetentionPolicy {
        self.core.default_policy()
    }

    fn load_overlays(&self) -> Vec<OverlayRow> {
        self.core.load_overlays()
    }

    fn load_memos(&self) -> Vec<MemoRow> {
        self.core.load_memos()
    }

    fn write_record(&self, write: &RecordWrite, policy: Option<RetentionPolicy>, recorded_at: u64) {
        self.core.write_record(write, policy, recorded_at);
    }

    fn enqueue_background(
        &self,
        write: RecordWrite,
        policy: Option<RetentionPolicy>,
        recorded_at: u64,
    ) {
        let tx = {
            let mut guard = self.bg.lock().unwrap_or_else(|e| e.into_inner());
            let writer = guard.get_or_insert_with(|| {
                let (tx, rx) =
                    std::sync::mpsc::sync_channel::<BackgroundOp>(BG_WRITE_QUEUE_CAPACITY);
                let core = Arc::clone(&self.core);
                let thread_name = format!("persist-{}", core.config.name);
                let handle = std::thread::Builder::new()
                    .name(thread_name)
                    .spawn(move || {
                        while let Ok(op) = rx.recv() {
                            match op {
                                BackgroundOp::Write {
                                    write,
                                    policy,
                                    recorded_at,
                                } => core.write_record(&write, policy, recorded_at),
                                BackgroundOp::Flush(ack) => {
                                    let _ = ack.send(());
                                }
                            }
                        }
                    })
                    .ok();
                BgWriter {
                    tx: handle.as_ref().map(|_| tx),
                    handle,
                }
            });
            writer.tx.clone()
        };
        if let Some(tx) = tx {
            if let Err(err) = tx.try_send(BackgroundOp::Write {
                write: Box::new(write),
                policy,
                recorded_at,
            }) {
                warn!(
                    "dropping background persist write for store `{}`: {err}",
                    self.core.config.name
                );
            }
        } else {
            self.core.write_record(&write, policy, recorded_at);
        }
    }

    fn flush_background(&self) {
        let tx = {
            let guard = self.bg.lock().unwrap_or_else(|e| e.into_inner());
            guard.as_ref().and_then(|w| w.tx.clone())
        };
        if let Some(tx) = tx {
            let (ack_tx, ack_rx) = std::sync::mpsc::sync_channel(1);
            if tx.send(BackgroundOp::Flush(ack_tx)).is_ok() {
                let _ = ack_rx.recv();
            }
        }
    }

    fn remove_record(
        &self,
        layer: &str,
        key: &str,
        path: Option<&str>,
        include_children: bool,
        recorded_at: u64,
    ) {
        // Ensure any earlier background writes for this store have landed before
        // inserting a tombstone so removal cannot be overtaken by a queued write.
        self.flush_background();
        self.core
            .remove_record(layer, key, path, include_children, recorded_at);
    }

    fn query_latest_with_path(
        &self,
        layer: &str,
        key: &str,
        path: Option<&str>,
        now: u64,
    ) -> Option<(serde_json::Value, u64, Option<String>)> {
        self.core.query_latest_with_path(layer, key, path, now)
    }

    fn query_history(&self, q: &HistoryQuery, now: u64) -> Vec<HistorySample> {
        self.core.query_history(q, now)
    }

    fn discover_source_fields(&self, provider: &str, source_name: &str) -> Vec<String> {
        self.core.discover_source_fields(provider, source_name)
    }

    fn prune_expired(&self, now: u64) {
        self.core.prune_expired(now);
    }

    fn migrate_existing_on_open(&self) {
        self.core.migrate_existing_on_open();
    }
}

impl SqliteStoreCore {
    fn default_policy(&self) -> RetentionPolicy {
        RetentionPolicy {
            max_rows: self.config.max_rows,
            max_age: self.config.max_age,
            dedupe: self.config.dedupe,
        }
    }

    /// Ensure a connection is open inside `guard`. If `create_if_missing` is
    /// false and the DB file does not exist, returns `Ok(false)` without
    /// creating the file.
    fn ensure_conn<'a>(
        &self,
        guard: &'a mut Option<rusqlite::Connection>,
        create_if_missing: bool,
    ) -> Result<Option<&'a mut rusqlite::Connection>, rusqlite::Error> {
        let exists = self.config.path.exists();
        if !exists {
            // Drop any cached handle to an unlinked inode.
            *guard = None;
            if !create_if_missing {
                return Ok(None);
            }
        }
        if guard.is_none() {
            if create_if_missing && let Some(dir) = self.config.path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let mut conn = rusqlite::Connection::open(&self.config.path)?;
            conn.execute_batch(SCHEMA_SQL)?;
            Self::migrate_persisted_puts(&mut conn)?;
            *guard = Some(conn);
        }
        Ok(guard.as_mut())
    }

    /// Migrate early-0.12 `persisted_puts` rows into `records` and drop the
    /// legacy table.
    fn migrate_persisted_puts(conn: &mut rusqlite::Connection) -> Result<(), rusqlite::Error> {
        let has_legacy: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'persisted_puts'",
            [],
            |r| r.get(0),
        )?;
        if has_legacy == 0 {
            return Ok(());
        }
        let rows: Vec<(String, String, String, Option<i64>, i64)> = {
            let mut stmt = conn.prepare(
                "SELECT key, path, data, expires, schema FROM persisted_puts ORDER BY rowid ASC",
            )?;
            let mapped = stmt.query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })?;
            mapped.flatten().collect()
        };
        let ts = i64::try_from(now_ms()).unwrap_or(i64::MAX);
        let tx = conn.transaction()?;
        {
            let mut insert = tx.prepare(
                "INSERT INTO records
                    (key, path, layer, source_name, data, meta, recorded_at, expires, retain_until, deleted, schema)
                 VALUES (?1, ?2, 'persist', '', ?3, NULL, ?4, ?5, NULL, 0, ?6)",
            )?;
            for (key, path, data, expires, schema) in rows {
                if serde_json::from_str::<serde_json::Value>(&data).is_ok() {
                    insert.execute(rusqlite::params![key, path, data, ts, expires, schema])?;
                }
            }
        }
        tx.execute("DROP TABLE persisted_puts", [])?;
        tx.commit()?;
        Ok(())
    }

    /// Run a write closure with automatic one-shot recovery ONLY on genuine
    /// SQLite corruption (`SQLITE_NOTADB` / `SQLITE_CORRUPT`).
    fn with_write_conn<F>(&self, mut op: F) -> bool
    where
        F: FnMut(&mut rusqlite::Connection) -> Result<(), rusqlite::Error>,
    {
        let mut guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let attempt =
            |g: &mut Option<rusqlite::Connection>, f: &mut F| -> Result<(), rusqlite::Error> {
                let Some(conn) = self.ensure_conn(g, true)? else {
                    return Ok(());
                };
                f(conn)
            };
        let res = match attempt(&mut guard, &mut op) {
            Ok(()) => Ok(()),
            Err(ref e) if is_sqlite_corruption(e) && self.config.path.exists() => {
                warn!(
                    "persisted sqlite {} corrupt ({e}); recreating",
                    self.config.path.display()
                );
                *guard = None;
                remove_corrupt_db(&self.config.path);
                attempt(&mut guard, &mut op)
            }
            Err(e) => Err(e),
        };
        if let Err(e) = &res {
            warn!(
                "could not write persisted sqlite {}: {e}",
                self.config.path.display()
            );
        }
        res.is_ok()
    }

    fn load_overlays(&self) -> Vec<OverlayRow> {
        let mut guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let conn = match self.ensure_conn(&mut guard, false) {
            Ok(Some(c)) => c,
            Ok(None) => return Vec::new(),
            Err(e) => {
                warn!(
                    "persisted sqlite {} ignored: {e}",
                    self.config.path.display()
                );
                return Vec::new();
            }
        };
        let mut stmt = match conn.prepare(
            "SELECT id, key, path, data, expires, schema, recorded_at, deleted
             FROM (
                 SELECT id, key, path, data, expires, schema, recorded_at, deleted,
                        ROW_NUMBER() OVER (PARTITION BY key, path ORDER BY recorded_at DESC, id DESC) AS rn
                 FROM records
                 WHERE layer = 'persist'
             )
             WHERE rn = 1",
        ) {
            Ok(s) => s,
            Err(e) => {
                warn!(
                    "persisted sqlite {} ignored: {e}",
                    self.config.path.display()
                );
                return Vec::new();
            }
        };
        let rows = match stmt.query_map([], |row| {
            let id: i64 = row.get(0)?;
            let key: String = row.get(1)?;
            let path: String = row.get(2)?;
            let data: Option<String> = row.get(3)?;
            let expires: Option<i64> = row.get(4)?;
            let schema: i64 = row.get(5)?;
            let recorded_at: i64 = row.get(6)?;
            let deleted: i64 = row.get(7)?;
            Ok((id, key, path, data, expires, schema, recorded_at, deleted))
        }) {
            Ok(r) => r,
            Err(e) => {
                warn!(
                    "persisted sqlite {} ignored: {e}",
                    self.config.path.display()
                );
                return Vec::new();
            }
        };
        let mut out = Vec::new();
        for item in rows.flatten() {
            let (id, key, path, data, expires, schema, recorded_at, deleted) = item;
            out.push(OverlayRow {
                id,
                key,
                path: (!path.is_empty()).then_some(path),
                data: parse_opt_json(data),
                expires: expires.and_then(|v| u64::try_from(v).ok()),
                schema,
                recorded_at: u64::try_from(recorded_at).unwrap_or(0),
                deleted: deleted != 0,
            });
        }
        out
    }

    fn load_memos(&self) -> Vec<MemoRow> {
        let mut guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let conn = match self.ensure_conn(&mut guard, false) {
            Ok(Some(c)) => c,
            Ok(None) => return Vec::new(),
            Err(e) => {
                warn!(
                    "persisted sqlite {} ignored: {e}",
                    self.config.path.display()
                );
                return Vec::new();
            }
        };
        let mut stmt = match conn.prepare(
            "SELECT id, key, path, data, meta, expires, schema, recorded_at, deleted
             FROM (
                 SELECT id, key, path, data, meta, expires, schema, recorded_at, deleted,
                        ROW_NUMBER() OVER (PARTITION BY key, path ORDER BY recorded_at DESC, id DESC) AS rn
                 FROM records
                 WHERE layer = 'eval:memo'
             )
             WHERE rn = 1",
        ) {
            Ok(s) => s,
            Err(e) => {
                warn!(
                    "persisted sqlite {} ignored: {e}",
                    self.config.path.display()
                );
                return Vec::new();
            }
        };
        let rows = match stmt.query_map([], |row| {
            let id: i64 = row.get(0)?;
            let key: String = row.get(1)?;
            let path: String = row.get(2)?;
            let data: Option<String> = row.get(3)?;
            let meta: Option<String> = row.get(4)?;
            let expires: Option<i64> = row.get(5)?;
            let schema: i64 = row.get(6)?;
            let recorded_at: i64 = row.get(7)?;
            let deleted: i64 = row.get(8)?;
            Ok((
                id,
                key,
                path,
                data,
                meta,
                expires,
                schema,
                recorded_at,
                deleted,
            ))
        }) {
            Ok(r) => r,
            Err(e) => {
                warn!(
                    "persisted sqlite {} ignored: {e}",
                    self.config.path.display()
                );
                return Vec::new();
            }
        };
        let mut out = Vec::new();
        for item in rows.flatten() {
            let (id, key, path, data, meta, expires, schema, recorded_at, deleted) = item;
            out.push(MemoRow {
                id,
                key,
                path: (!path.is_empty()).then_some(path),
                data: parse_opt_json(data),
                meta: parse_opt_json(meta),
                expires: expires.and_then(|v| u64::try_from(v).ok()),
                schema,
                recorded_at: u64::try_from(recorded_at).unwrap_or(0),
                deleted: deleted != 0,
            });
        }
        out
    }

    fn write_record(&self, write: &RecordWrite, policy: Option<RetentionPolicy>, recorded_at: u64) {
        let policy = policy.unwrap_or_else(|| self.default_policy());
        self.with_write_conn(|conn| {
            let tx = conn.transaction()?;
            if Self::insert_record(&tx, write, policy, recorded_at)? {
                Self::enforce_max_rows(
                    &tx,
                    &write.layer,
                    &write.key,
                    write.path.as_deref().unwrap_or(""),
                    &write.source_name,
                    policy.max_rows,
                )?;
            }
            tx.commit()
        });
    }

    /// Write many records in one transaction, each as [`Self::write_record`]
    /// would (dedupe, keep-latest pruning), pruning each series once at the
    /// end under its last write's policy. Whether it committed.
    fn write_batch(&self, writes: &[(RecordWrite, RetentionPolicy, u64)]) -> bool {
        self.with_write_conn(|conn| {
            let tx = conn.transaction()?;
            let mut series = std::collections::HashMap::new();
            for (write, policy, recorded_at) in writes {
                if Self::insert_record(&tx, write, *policy, *recorded_at)? {
                    let path = write.path.as_deref().unwrap_or("");
                    let id = (&*write.layer, &*write.key, path, &*write.source_name);
                    series.insert(id, policy.max_rows);
                }
            }
            for ((layer, key, path, source_name), max_rows) in series {
                Self::enforce_max_rows(&tx, layer, key, path, source_name, max_rows)?;
            }
            tx.commit()
        })
    }

    /// Insert one record (and tombstone its `:persist` children), leaving
    /// keep-latest pruning to the caller. False when `dedupe` skipped it.
    fn insert_record(
        tx: &rusqlite::Transaction<'_>,
        write: &RecordWrite,
        policy: RetentionPolicy,
        recorded_at: u64,
    ) -> Result<bool, rusqlite::Error> {
        let path_str = write.path.as_deref().unwrap_or("");
        let data_json = write
            .data
            .as_ref()
            .and_then(|v| serde_json::to_string(v).ok());
        let meta_json = write
            .meta
            .as_ref()
            .and_then(|v| serde_json::to_string(v).ok());
        let expires_i64 = write.expires.and_then(|v| i64::try_from(v).ok());
        let recorded_i64 = i64::try_from(recorded_at).unwrap_or(i64::MAX);
        let retain_until = retain_until_ms(recorded_at, policy.max_age);

        // For `:persist`, writing a parent key tombstones any live child
        // keys strictly below it at the same path — even if the parent's
        // own value matches its previous row under `dedupe = true`.
        if write.layer == "persist" {
            Self::tombstone_persist_children(
                tx,
                &write.key,
                path_str,
                recorded_i64,
                retain_until,
                write.schema,
                policy.max_rows,
            )?;
        }

        if policy.dedupe {
            struct LatestRow {
                data: Option<String>,
                meta: Option<String>,
                expires: Option<i64>,
                deleted: i64,
                schema: i64,
            }
            let latest: Option<LatestRow> = tx
                .query_row(
                    "SELECT data, meta, expires, deleted, schema
                     FROM records
                     WHERE layer = ?1 AND key = ?2 AND path = ?3 AND source_name = ?4
                     ORDER BY recorded_at DESC, id DESC
                     LIMIT 1",
                    rusqlite::params![write.layer, write.key, path_str, write.source_name],
                    |row| {
                        Ok(LatestRow {
                            data: row.get(0)?,
                            meta: row.get(1)?,
                            expires: row.get(2)?,
                            deleted: row.get(3)?,
                            schema: row.get(4)?,
                        })
                    },
                )
                .ok();

            if let Some(prev) = latest
                && prev.deleted == 0
                && parse_opt_json(prev.data) == write.data
                && parse_opt_json(prev.meta) == write.meta
                && prev.expires == expires_i64
                && prev.schema == write.schema
            {
                return Ok(false);
            }
        }

        tx.execute(
            "INSERT INTO records
                (key, path, layer, source_name, data, meta, recorded_at, expires, retain_until, deleted, schema)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10)",
            rusqlite::params![
                write.key,
                path_str,
                write.layer,
                write.source_name,
                data_json,
                meta_json,
                recorded_i64,
                expires_i64,
                retain_until,
                write.schema,
            ],
        )?;
        Ok(true)
    }

    fn tombstone_persist_children(
        tx: &rusqlite::Transaction<'_>,
        parent_key: &str,
        path_str: &str,
        recorded_i64: i64,
        retain_until: Option<i64>,
        schema: i64,
        max_rows: u64,
    ) -> Result<(), rusqlite::Error> {
        let child_keys: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT key, deleted
                 FROM (
                     SELECT key, deleted,
                            ROW_NUMBER() OVER (PARTITION BY key ORDER BY recorded_at DESC, id DESC) AS rn
                     FROM records
                     WHERE layer = 'persist' AND path = ?1
                 )
                 WHERE rn = 1",
            )?;
            let rows = stmt.query_map(rusqlite::params![path_str], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?;
            rows.flatten()
                .filter(|(k, deleted)| {
                    *deleted == 0 && k != parent_key && libbeachcomber::key::within(k, parent_key)
                })
                .map(|(k, _)| k)
                .collect()
        };

        for child in child_keys {
            tx.execute(
                "INSERT INTO records
                    (key, path, layer, source_name, data, meta, recorded_at, expires, retain_until, deleted, schema)
                 VALUES (?1, ?2, 'persist', '', NULL, NULL, ?3, NULL, ?4, 1, ?5)",
                rusqlite::params![child, path_str, recorded_i64, retain_until, schema],
            )?;
            Self::enforce_max_rows(tx, "persist", &child, path_str, "", max_rows)?;
        }
        Ok(())
    }

    fn enforce_max_rows(
        tx: &rusqlite::Transaction<'_>,
        layer: &str,
        key: &str,
        path_str: &str,
        source_name: &str,
        max_rows: u64,
    ) -> Result<(), rusqlite::Error> {
        if max_rows == 0 {
            return Ok(());
        }
        let limit = i64::try_from(max_rows).unwrap_or(i64::MAX);
        tx.execute(
            "DELETE FROM records
             WHERE layer = ?1 AND key = ?2 AND path = ?3 AND source_name = ?4
               AND id NOT IN (
                   SELECT id FROM records
                   WHERE layer = ?1 AND key = ?2 AND path = ?3 AND source_name = ?4
                   ORDER BY recorded_at DESC, id DESC
                   LIMIT ?5
               )",
            rusqlite::params![layer, key, path_str, source_name, limit],
        )?;
        Ok(())
    }

    fn remove_record(
        &self,
        layer: &str,
        key: &str,
        path: Option<&str>,
        include_children: bool,
        recorded_at: u64,
    ) {
        let policy = self.default_policy();
        let path_str = path.unwrap_or("");
        let recorded_i64 = i64::try_from(recorded_at).unwrap_or(i64::MAX);
        let retain_until = retain_until_ms(recorded_at, policy.max_age);
        let schema = crate::config::migrate::current();

        self.with_write_conn(|conn| {
            let tx = conn.transaction()?;
            if include_children && layer == "persist" {
                Self::tombstone_persist_children(
                    &tx,
                    key,
                    path_str,
                    recorded_i64,
                    retain_until,
                    schema,
                    policy.max_rows,
                )?;
            }
            tx.execute(
                "INSERT INTO records
                    (key, path, layer, source_name, data, meta, recorded_at, expires, retain_until, deleted, schema)
                 VALUES (?1, ?2, ?3, '', NULL, NULL, ?4, NULL, ?5, 1, ?6)",
                rusqlite::params![key, path_str, layer, recorded_i64, retain_until, schema],
            )?;
            Self::enforce_max_rows(&tx, layer, key, path_str, "", policy.max_rows)?;
            tx.commit()?;
            Ok(())
        });
    }

    fn query_latest_with_path(
        &self,
        layer: &str,
        key: &str,
        path: Option<&str>,
        now: u64,
    ) -> Option<(serde_json::Value, u64, Option<String>)> {
        let mut guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let conn = match self.ensure_conn(&mut guard, false) {
            Ok(Some(c)) => c,
            Ok(None) => return None,
            Err(e) => {
                warn!(
                    "persisted sqlite {} ignored: {e}",
                    self.config.path.display()
                );
                return None;
            }
        };
        let now_i64 = i64::try_from(now).unwrap_or(i64::MAX);
        for cand in ancestor_paths(path) {
            let row: Option<(Option<String>, i64, Option<i64>, i64)> = conn
                .query_row(
                    "SELECT data, recorded_at, expires, deleted
                     FROM records
                     WHERE layer = ?1 AND key = ?2 AND path = ?3
                     ORDER BY recorded_at DESC, id DESC
                     LIMIT 1",
                    rusqlite::params![layer, key, cand],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .ok();
            let Some((data, recorded_at, expires, deleted)) = row else {
                continue;
            };
            if deleted != 0 {
                continue;
            }
            if let Some(exp) = expires
                && exp <= now_i64
            {
                continue;
            }
            let val = parse_opt_json(data)?;
            let at = u64::try_from(recorded_at).unwrap_or(0);
            let matched_path = (!cand.is_empty()).then_some(cand);
            return Some((val, at, matched_path));
        }
        None
    }

    fn query_history(&self, q: &HistoryQuery, now: u64) -> Vec<HistorySample> {
        if q.limit == 0 {
            return Vec::new();
        }
        let mut guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let conn = match self.ensure_conn(&mut guard, false) {
            Ok(Some(c)) => c,
            Ok(None) => return Vec::new(),
            Err(e) => {
                warn!(
                    "persisted sqlite {} ignored: {e}",
                    self.config.path.display()
                );
                return Vec::new();
            }
        };

        let now_i64 = i64::try_from(now).unwrap_or(i64::MAX);
        let limit_i64 = i64::try_from(q.limit).unwrap_or(i64::MAX);
        let since_i64 = q.since_ms.and_then(|v| i64::try_from(v).ok());
        let until_i64 = q.until_ms.and_then(|v| i64::try_from(v).ok());

        for cand in ancestor_paths(q.path.as_deref()) {
            let mut sql = String::from(
                "SELECT recorded_at, data
                 FROM records
                 WHERE key = ?1
                   AND path = ?2
                   AND deleted = 0
                   AND data IS NOT NULL
                   AND (expires IS NULL OR expires > ?3)",
            );
            let mut params: Vec<rusqlite::types::Value> = vec![
                rusqlite::types::Value::Text(q.key.clone()),
                rusqlite::types::Value::Text(cand),
                rusqlite::types::Value::Integer(now_i64),
            ];
            if let Some(layer) = &q.layer {
                params.push(rusqlite::types::Value::Text(layer.clone()));
                sql.push_str(&format!(" AND layer = ?{}", params.len()));
            }
            if let Some(source_name) = &q.source_name {
                params.push(rusqlite::types::Value::Text(source_name.clone()));
                sql.push_str(&format!(" AND source_name = ?{}", params.len()));
            }
            if let Some(since) = since_i64 {
                params.push(rusqlite::types::Value::Integer(since));
                sql.push_str(&format!(" AND recorded_at >= ?{}", params.len()));
            }
            if let Some(until) = until_i64 {
                params.push(rusqlite::types::Value::Integer(until));
                sql.push_str(&format!(" AND recorded_at <= ?{}", params.len()));
            }
            params.push(rusqlite::types::Value::Integer(limit_i64));
            sql.push_str(&format!(
                " ORDER BY recorded_at DESC, id DESC LIMIT ?{}",
                params.len()
            ));

            let mut stmt = match conn.prepare(&sql) {
                Ok(s) => s,
                Err(e) => {
                    warn!(
                        "persisted sqlite {} query failed: {e}",
                        self.config.path.display()
                    );
                    return Vec::new();
                }
            };
            let rows = match stmt.query_map(rusqlite::params_from_iter(params.iter()), |row| {
                let at: i64 = row.get(0)?;
                let data: String = row.get(1)?;
                Ok((at, data))
            }) {
                Ok(r) => r,
                Err(e) => {
                    warn!(
                        "persisted sqlite {} query failed: {e}",
                        self.config.path.display()
                    );
                    return Vec::new();
                }
            };

            let mut out = Vec::new();
            for item in rows.flatten() {
                let (at, data) = item;
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(&data) {
                    out.push(HistorySample {
                        at: u64::try_from(at).unwrap_or(0),
                        value,
                    });
                }
            }
            if !out.is_empty() {
                return out;
            }
        }
        Vec::new()
    }

    fn discover_source_fields(&self, provider: &str, source_name: &str) -> Vec<String> {
        let mut guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let conn = match self.ensure_conn(&mut guard, false) {
            Ok(Some(c)) => c,
            Ok(None) => return Vec::new(),
            Err(e) => {
                warn!(
                    "persisted sqlite {} ignored: {e}",
                    self.config.path.display()
                );
                return Vec::new();
            }
        };
        let mut stmt = match conn.prepare(
            "SELECT DISTINCT key
             FROM records
             WHERE layer = 'comb:source'
               AND source_name = ?1
               AND deleted = 0",
        ) {
            Ok(s) => s,
            Err(e) => {
                warn!(
                    "persisted sqlite {} query failed: {e}",
                    self.config.path.display()
                );
                return Vec::new();
            }
        };
        let rows = match stmt.query_map(rusqlite::params![source_name], |row| {
            row.get::<_, String>(0)
        }) {
            Ok(r) => r,
            Err(e) => {
                warn!(
                    "persisted sqlite {} query failed: {e}",
                    self.config.path.display()
                );
                return Vec::new();
            }
        };
        let mut fields = Vec::new();
        for key in rows.flatten() {
            if let Ok((head, rest)) = libbeachcomber::key::split_key(&key)
                && head == provider
                && !rest.is_empty()
            {
                fields.push(rest);
            }
        }
        fields.sort();
        fields.dedup();
        fields
    }

    fn prune_expired(&self, now: u64) {
        if !self.config.path.exists() {
            return;
        }
        let now_i64 = i64::try_from(now).unwrap_or(i64::MAX);
        self.with_write_conn(|conn| {
            let tx = conn.transaction()?;
            // 1. Explicit `--ttl` expiry removes rows unconditionally.
            tx.execute(
                "DELETE FROM records WHERE expires IS NOT NULL AND expires <= ?1",
                rusqlite::params![now_i64],
            )?;
            // 2a. `max_age` (`retain_until`) prunes old live (`deleted = 0`) rows
            //     while preserving the 1 most recent row per `(layer, key, path, source_name)`
            //     when that latest row is live (`rn = 1 AND deleted = 0`).
            tx.execute(
                "DELETE FROM records
                 WHERE deleted = 0
                   AND retain_until IS NOT NULL
                   AND retain_until < ?1
                   AND id NOT IN (
                       SELECT id FROM (
                           SELECT id, deleted,
                                  ROW_NUMBER() OVER (
                                      PARTITION BY layer, key, path, source_name
                                      ORDER BY recorded_at DESC, id DESC
                                  ) AS rn
                           FROM records
                       )
                       WHERE rn = 1 AND deleted = 0
                   )",
                rusqlite::params![now_i64],
            )?;
            // 2b. Prune expired tombstones (`deleted = 1`) only once no older live
            //     row remains for the same `(layer, key, path, source_name)`, so a
            //     shorter-retention tombstone can never be pruned while an older
            //     longer-retention live row would be resurrected beneath it.
            tx.execute(
                "DELETE FROM records
                 WHERE deleted = 1
                   AND retain_until IS NOT NULL
                   AND retain_until < ?1
                   AND NOT EXISTS (
                       SELECT 1 FROM records AS older
                       WHERE older.layer = records.layer
                         AND older.key = records.key
                         AND older.path = records.path
                         AND older.source_name = records.source_name
                         AND older.deleted = 0
                         AND (older.recorded_at < records.recorded_at
                              OR (older.recorded_at = records.recorded_at AND older.id < records.id))
                   )",
                rusqlite::params![now_i64],
            )?;
            tx.commit()?;
            Ok(())
        });
    }

    /// Touch an existing DB file on startup so any `persisted_puts` table is
    /// migrated into `records` immediately.
    fn migrate_existing_on_open(&self) {
        if !self.config.path.exists() {
            return;
        }
        let mut guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = self.ensure_conn(&mut guard, false) {
            warn!(
                "persisted sqlite {} ignored: {e}",
                self.config.path.display()
            );
        }
    }
}

/// Queued stats samples the writer holds at most; past it the oldest drop.
pub const STATS_QUEUE_CAPACITY: usize = 4096;
/// Queued samples that wake the writer before its interval.
const STATS_BATCH: usize = 256;
const STATS_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

struct StatsQueued {
    samples: std::collections::VecDeque<crate::stats::StatsSample>,
    stop: bool,
}

/// The `:stats` history queue and its writer thread, apart from the per-store
/// [`BgWriter`]: a run only takes `queued`'s lock to push; SQLite happens on
/// whoever drains.
struct StatsQueue {
    queued: Mutex<StatsQueued>,
    wake: std::sync::Condvar,
    /// The buffer a drain swaps in for the queue, so neither side allocates;
    /// its lock also serialises drains.
    spare: Mutex<std::collections::VecDeque<crate::stats::StatsSample>>,
    dropped: std::sync::atomic::AtomicU64,
    writer: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Default for StatsQueue {
    fn default() -> Self {
        let buffer = || std::collections::VecDeque::with_capacity(STATS_QUEUE_CAPACITY);
        Self {
            queued: Mutex::new(StatsQueued {
                samples: buffer(),
                stop: false,
            }),
            wake: std::sync::Condvar::new(),
            spare: Mutex::new(buffer()),
            dropped: std::sync::atomic::AtomicU64::new(0),
            writer: Mutex::new(None),
        }
    }
}

impl StatsQueue {
    fn lock(&self) -> std::sync::MutexGuard<'_, StatsQueued> {
        self.queued.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn count_dropped(&self, n: usize) {
        self.dropped
            .fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
    }

    /// Block until a batch is due (256 queued, 5 s after the first sample
    /// queued, or stop); an empty queue waits with no timeout. False once
    /// stopped with nothing left.
    fn wait_for_batch(&self) -> bool {
        let mut q = self.lock();
        while !q.stop && q.samples.is_empty() {
            q = self.wake.wait(q).unwrap_or_else(|e| e.into_inner());
        }
        let deadline = std::time::Instant::now() + STATS_INTERVAL;
        while !q.stop && q.samples.len() < STATS_BATCH {
            let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) else {
                break;
            };
            q = self
                .wake
                .wait_timeout(q, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        !(q.stop && q.samples.is_empty())
    }
}

/// One sample as the row its series keeps: `{run_ms, slow, failed}`, a memo's
/// without `failed`.
fn stats_record(sample: &crate::stats::StatsSample) -> RecordWrite {
    let id = &sample.series.id;
    let mut data = serde_json::json!({"run_ms": sample.run_ms, "slow": sample.slow});
    if id.layer != "memo:stats" {
        data["failed"] = sample.failed.into();
    }
    RecordWrite {
        key: id.key.to_string(),
        path: id.path.as_deref().map(str::to_string),
        layer: id.layer.to_string(),
        source_name: id.source_name.to_string(),
        data: Some(data),
        meta: None,
        expires: None,
        schema: 1,
    }
}

/// Unified manager over one or more named SQLite persistence stores.
pub struct PersistManager {
    stores: BTreeMap<String, SqliteStore>,
    default_store: String,
    stats: Arc<StatsQueue>,
}

impl Drop for PersistManager {
    fn drop(&mut self) {
        self.stop_stats_writer();
    }
}

impl PersistManager {
    /// Open all configured persistence stores, migrating any existing
    /// `persisted_puts` tables and (if present) a legacy `puts.json` file into
    /// the default store's `records` table.
    pub fn open(
        stores: &BTreeMap<String, ResolvedStoreConfig>,
        default_store: &str,
        legacy_puts_json: Option<&Path>,
    ) -> Self {
        let store_map: BTreeMap<String, SqliteStore> = stores
            .iter()
            .map(|(name, cfg)| (name.clone(), SqliteStore::new(cfg.clone())))
            .collect();
        for store in store_map.values() {
            store.migrate_existing_on_open();
        }
        let mgr = Self {
            stores: store_map,
            default_store: default_store.to_string(),
            stats: Arc::default(),
        };
        if let Some(json_path) = legacy_puts_json {
            mgr.migrate_legacy_puts_json(json_path);
        }
        mgr
    }

    fn migrate_legacy_puts_json(&self, json_path: &Path) {
        if !json_path.exists() {
            return;
        }
        let bytes = match std::fs::read(json_path) {
            Ok(b) => b,
            Err(e) => {
                warn!("legacy persisted puts {} ignored: {e}", json_path.display());
                return;
            }
        };
        let entries = match serde_json::from_slice::<Vec<Persisted>>(&bytes) {
            Ok(e) => e,
            Err(e) => {
                warn!("legacy persisted puts {} ignored: {e}", json_path.display());
                return;
            }
        };
        let now = now_ms();
        for entry in entries {
            if entry.remaining_secs(now) == Some(None) {
                continue;
            }
            self.write(
                None,
                RecordWrite {
                    key: entry.key,
                    path: entry.path,
                    layer: "persist".to_string(),
                    source_name: String::new(),
                    data: Some(entry.data),
                    meta: None,
                    expires: entry.expires,
                    schema: entry.schema,
                },
                None,
            );
        }
        let migrated = json_path.with_extension("json.migrated");
        if let Err(e) = std::fs::rename(json_path, &migrated) {
            warn!(
                "could not rename migrated legacy puts {}: {e}",
                json_path.display()
            );
        }
    }

    fn resolve_store(&self, store: Option<&str>) -> Option<&SqliteStore> {
        match store {
            Some(name) => {
                let resolved = self.stores.get(name);
                if resolved.is_none() {
                    warn!("unknown persistence store `{name}`");
                }
                resolved
            }
            None => self
                .stores
                .get(&self.default_store)
                .or_else(|| self.stores.values().next()),
        }
    }

    /// Replay live `:persist` overlays from all stores; on `(key, path)`
    /// conflict across stores, the latest `recorded_at` wins.
    pub fn load_all_overlays(&self) -> Vec<Persisted> {
        self.load_all_overlays_with_store()
            .into_iter()
            .map(|(_, p)| p)
            .collect()
    }

    /// Like [`Self::load_all_overlays`], also returning the originating store
    /// name for each winning overlay so replay and expiry stay scoped to the
    /// store that owns it.
    pub fn load_all_overlays_with_store(&self) -> Vec<(String, Persisted)> {
        let now = now_ms();
        let mut merged: BTreeMap<(String, Option<String>), (String, OverlayRow)> = BTreeMap::new();
        for (store_name, store) in &self.stores {
            for row in store.load_overlays() {
                let addr = (row.key.clone(), row.path.clone());
                let replace = match merged.get(&addr) {
                    None => true,
                    Some((_, existing)) => row.recorded_at >= existing.recorded_at,
                };
                if replace {
                    merged.insert(addr, (store_name.clone(), row));
                }
            }
        }
        let mut live: Vec<(u64, i64, String, Persisted)> = merged
            .into_values()
            .filter(|(_, r)| !r.deleted)
            .filter_map(|(store_name, r)| {
                let data = r.data?;
                let persisted = Persisted {
                    key: r.key,
                    path: r.path,
                    data,
                    expires: r.expires,
                    schema: r.schema,
                };
                if persisted.remaining_secs(now) == Some(None) {
                    return None;
                }
                Some((r.recorded_at, r.id, store_name, persisted.migrated()))
            })
            .collect();
        live.sort_by_key(|(ts, id, _, _)| (*ts, *id));
        live.into_iter().map(|(_, _, s, p)| (s, p)).collect()
    }

    /// Replay live `:eval:memo` entries across all stores, distinguishing a
    /// memo of absence (`data = None, deleted = 0`) from a tombstone
    /// (`deleted = 1`).
    pub fn load_all_memos(&self) -> Vec<PersistedMemo> {
        let now = now_ms();
        let mut merged: BTreeMap<(String, Option<String>), MemoRow> = BTreeMap::new();
        for store in self.stores.values() {
            for row in store.load_memos() {
                let addr = (row.key.clone(), row.path.clone());
                let replace = match merged.get(&addr) {
                    None => true,
                    Some(existing) => row.recorded_at >= existing.recorded_at,
                };
                if replace {
                    merged.insert(addr, row);
                }
            }
        }
        let mut live: Vec<(u64, i64, PersistedMemo)> = merged
            .into_values()
            .filter(|r| !r.deleted)
            .filter(|r| r.expires.is_none_or(|exp| exp > now))
            .map(|r| {
                (
                    r.recorded_at,
                    r.id,
                    PersistedMemo {
                        key: r.key,
                        path: r.path,
                        data: r.data,
                        meta: r.meta,
                        expires: r.expires,
                        recorded_at: r.recorded_at,
                        schema: r.schema,
                    },
                )
            })
            .collect();
        live.sort_by_key(|(ts, id, _)| (*ts, *id));
        live.into_iter().map(|(_, _, m)| m).collect()
    }

    /// Write a record to `store` (or the default store) using `now_ms()`.
    pub fn write(&self, store: Option<&str>, write: RecordWrite, policy: Option<RetentionPolicy>) {
        self.write_at(store, write, policy, now_ms());
    }

    /// Write a record with an explicit `recorded_at` timestamp (milliseconds
    /// since the Unix epoch).
    pub fn write_at(
        &self,
        store: Option<&str>,
        write: RecordWrite,
        policy: Option<RetentionPolicy>,
        recorded_at: u64,
    ) {
        if let Some(target) = self.resolve_store(store) {
            target.write_record(&write, policy, recorded_at);
        }
    }

    /// Stamp `recorded_at = now_ms()` on the caller thread and enqueue a write
    /// onto the target store's bounded FIFO single-writer background thread so
    /// async callers (sources, memos) never block Tokio worker threads and
    /// consecutive writes land in strict submission order.
    pub fn write_in_background(
        self: &Arc<Self>,
        store: Option<String>,
        write: RecordWrite,
        policy: Option<RetentionPolicy>,
    ) {
        let recorded_at = now_ms();
        if let Some(target) = self.resolve_store(store.as_deref()) {
            target.enqueue_background(write, policy, recorded_at);
        }
    }

    /// Block until all currently queued background writes across all stores
    /// have been committed to SQLite.
    #[cfg(test)]
    pub fn flush_background(&self) {
        for store in self.stores.values() {
            store.flush_background();
        }
    }

    /// Write a `deleted = 1` tombstone for `(layer, key, path)` (and any live
    /// `:persist` child keys when `layer == "persist"`).
    pub fn remove(&self, store: Option<&str>, layer: &str, key: &str, path: Option<&str>) {
        if let Some(target) = self.resolve_store(store) {
            target.remove_record(layer, key, path, true, now_ms());
        }
    }

    /// Write a `deleted = 1` tombstone for the exact `(layer, key, path)`
    /// without tombstoning children (used for single-key TTL expiry).
    fn remove_exact(&self, store: Option<&str>, layer: &str, key: &str, path: Option<&str>) {
        if let Some(target) = self.resolve_store(store) {
            target.remove_record(layer, key, path, false, now_ms());
        }
    }

    /// Query the latest live value, its `recorded_at` timestamp, and the
    /// matched row's path (`None` for global) for `(layer, key)` walking
    /// ancestor paths nearest-first.
    pub fn query_latest_with_path(
        &self,
        store: Option<&str>,
        layer: &str,
        key: &str,
        path: Option<&str>,
    ) -> Option<(serde_json::Value, u64, Option<String>)> {
        let target = self.resolve_store(store)?;
        target.query_latest_with_path(layer, key, path, now_ms())
    }

    /// Query the latest live value and its `recorded_at` timestamp for
    /// `(layer, key)` walking ancestor paths nearest-first.
    pub fn query_latest(
        &self,
        store: Option<&str>,
        layer: &str,
        key: &str,
        path: Option<&str>,
    ) -> Option<(serde_json::Value, u64)> {
        self.query_latest_with_path(store, layer, key, path)
            .map(|(val, at, _)| (val, at))
    }

    /// Query historical samples matching `q`, walking ancestor paths
    /// nearest-first, excluding `deleted = 1`, newest-first, with SQLite
    /// `LIMIT` pushdown.
    pub fn query_history(&self, q: &HistoryQuery) -> Vec<HistorySample> {
        let Some(target) = self.resolve_store(q.store.as_deref()) else {
            return Vec::new();
        };
        target.query_history(q, now_ms())
    }

    /// Prune expired rows across all stores: enforces `retain_until < now_ms`
    /// while preserving the 1 most recent non-deleted row per
    /// `(layer, key, path, source_name)`, unless expired by explicit `--ttl`
    /// (`expires <= now_ms`).
    pub fn prune_expired(&self, now_ms: u64) {
        for store in self.stores.values() {
            store.prune_expired(now_ms);
        }
    }

    /// Resolve the SQLite database path for a named store (used by
    /// `_.sql("store:<name>")`).
    pub fn store_path(&self, name: &str) -> Option<&Path> {
        self.stores.get(name).map(|s| s.config().path.as_path())
    }

    /// Discover persisted field names for `(provider, source_name)` recorded in
    /// `store` (used for `ResultSpec::Whole` sources that have no static field
    /// list).
    pub fn discover_source_fields(
        &self,
        store: Option<&str>,
        provider: &str,
        source_name: &str,
    ) -> Vec<String> {
        let Some(target) = self.resolve_store(store) else {
            return Vec::new();
        };
        target.discover_source_fields(provider, source_name)
    }

    /// Return the default retention policy for `store` (or the default store
    /// when `store` is `None`).
    pub fn store_policy(&self, store: Option<&str>) -> Option<RetentionPolicy> {
        self.resolve_store(store).map(SqliteStore::default_policy)
    }

    /// Names of all configured stores.
    pub fn store_names(&self) -> Vec<&str> {
        self.stores.keys().map(String::as_str).collect()
    }

    /// Queue one finished run's sample for the stats writer. Takes only the
    /// queue's lock; a full queue drops its oldest sample and counts it.
    pub fn push_stats(&self, sample: crate::stats::StatsSample) {
        let mut q = self.stats.lock();
        let oldest = if q.samples.len() >= STATS_QUEUE_CAPACITY {
            q.samples.pop_front()
        } else {
            None
        };
        q.samples.push_back(sample);
        // The first sample starts the writer's interval; the 256th ends it.
        let due = matches!(q.samples.len(), 1 | STATS_BATCH);
        drop(q);
        if oldest.is_some() {
            self.stats.count_dropped(1);
        }
        if due {
            self.stats.wake.notify_one();
        }
    }

    /// Samples lost: pushed onto a full queue, naming no configured store, or
    /// in a batch whose transaction failed.
    pub fn stats_dropped(&self) -> u64 {
        self.stats
            .dropped
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Start the stats writer thread (once; again after a stop). It holds the
    /// manager weakly, so dropping the last `Arc` stops it.
    pub fn start_stats_writer(self: &Arc<Self>) {
        let mut writer = self.stats.writer.lock().unwrap_or_else(|e| e.into_inner());
        if writer.is_some() {
            return;
        }
        self.stats.lock().stop = false;
        let queue = Arc::clone(&self.stats);
        let mgr = Arc::downgrade(self);
        *writer = std::thread::Builder::new()
            .name("persist-stats".into())
            .spawn(move || {
                while queue.wait_for_batch() {
                    let Some(mgr) = mgr.upgrade() else { return };
                    mgr.drain_stats();
                }
            })
            .map_err(|e| warn!("stats writer not started: {e}"))
            .ok();
    }

    /// Stop the stats writer: signal it, join it, and write what is still
    /// queued. Idempotent; also run on drop.
    pub fn stop_stats_writer(&self) {
        self.stats.lock().stop = true;
        self.stats.wake.notify_one();
        let handle = self
            .stats
            .writer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        // The writer may itself hold the last `Arc`, and so run this drop.
        if let Some(h) = handle
            && h.thread().id() != std::thread::current().id()
        {
            let _ = h.join();
        }
        self.drain_stats();
    }

    /// Write what is queued now, synchronously.
    #[cfg(any(test, feature = "test-helpers"))]
    pub fn flush_stats(&self) {
        self.drain_stats();
    }

    /// Swap the queue out and write it: one transaction per store, each
    /// sample's retention overlaid on its store's.
    fn drain_stats(&self) {
        let mut batch = self.stats.spare.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::swap(&mut *batch, &mut self.stats.lock().samples);
        if batch.is_empty() {
            return;
        }
        let mut by_store: BTreeMap<&str, Vec<(RecordWrite, RetentionPolicy, u64)>> =
            BTreeMap::new();
        let mut unknown: BTreeMap<Arc<str>, usize> = BTreeMap::new();
        // Drained before any write, so a write that panics cannot leave these
        // samples behind for the next drain to write again.
        for sample in batch.drain(..) {
            let set = &sample.settings;
            let Some(store) = self.stores.get(&*set.store) else {
                *unknown.entry(set.store.clone()).or_default() += 1;
                continue;
            };
            let def = store.default_policy();
            let policy = RetentionPolicy {
                max_rows: set.max_rows.unwrap_or(def.max_rows),
                max_age: set.max_age.unwrap_or(def.max_age),
                dedupe: set.dedupe.unwrap_or(def.dedupe),
            };
            by_store.entry(&store.config().name).or_default().push((
                stats_record(&sample),
                policy,
                sample.at_ms,
            ));
        }
        for (store, n) in unknown {
            warn!("{n} stats samples for unknown persistence store `{store}` dropped");
            self.stats.count_dropped(n);
        }
        for (name, writes) in by_store {
            if !self.stores[name].core.write_batch(&writes) {
                self.stats.count_dropped(writes.len());
            }
        }
    }

    /// Write a `deleted = 1` tombstone across every configured store for
    /// `(layer, key, path)`.
    pub fn remove_all_stores(&self, layer: &str, key: &str, path: Option<&str>) {
        let now = now_ms();
        for store in self.stores.values() {
            store.remove_record(layer, key, path, true, now);
        }
    }
}

/// An in-memory tracked `:persist` overlay along with the named store it lives in.
struct TrackedOverlay {
    store: Option<String>,
    persisted: Persisted,
}

/// Thin compatibility adapter over [`PersistManager`] for `:persist` puts.
pub struct PutStore {
    manager: Arc<PersistManager>,
    entries: Mutex<Vec<TrackedOverlay>>,
}

impl PutStore {
    /// Open a single-store SQLite persistence manager at `file` (migrating any
    /// adjacent legacy `puts.json` or `persisted_puts` table) and return the
    /// live `:persist` entries to replay.
    pub fn open_sqlite(file: PathBuf) -> (Self, Vec<Persisted>) {
        let legacy_json = file.parent().map(|dir| dir.join("puts.json"));
        let mut stores = BTreeMap::new();
        stores.insert(
            "default".to_string(),
            ResolvedStoreConfig {
                name: "default".to_string(),
                path: file,
                max_rows: 1,
                max_age: MaxAge::Unlimited,
                dedupe: false,
            },
        );
        let manager = PersistManager::open(&stores, "default", legacy_json.as_deref());
        Self::from_manager(manager)
    }

    /// Wrap an already-opened [`PersistManager`] and return its live `:persist`
    /// overlays to replay.
    pub fn from_manager(manager: PersistManager) -> (Self, Vec<Persisted>) {
        Self::from_arc(Arc::new(manager))
    }

    /// Wrap a shared [`PersistManager`] and return its live `:persist`
    /// overlays to replay.
    pub fn from_arc(manager: Arc<PersistManager>) -> (Self, Vec<Persisted>) {
        let live = manager.load_all_overlays();
        let store = Self {
            manager,
            entries: Mutex::new(Vec::new()),
        };
        (store, live)
    }

    /// Wrap a shared [`PersistManager`] and return its live `:persist`
    /// overlays together with each entry's originating store name.
    pub fn from_arc_with_stores(manager: Arc<PersistManager>) -> (Self, Vec<(String, Persisted)>) {
        let live = manager.load_all_overlays_with_store();
        let store = Self {
            manager,
            entries: Mutex::new(Vec::new()),
        };
        (store, live)
    }

    /// Record a replayed overlay in memory (with its originating store) without
    /// writing back to SQLite.
    pub fn seed_replayed(&self, store: Option<String>, persisted: Persisted) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries
            .retain(|e| !(e.persisted.key == persisted.key && e.persisted.path == persisted.path));
        entries.push(TrackedOverlay { store, persisted });
    }

    /// Access the underlying [`PersistManager`].
    pub fn manager(&self) -> &Arc<PersistManager> {
        &self.manager
    }

    /// A put to `key` at `path` landed: it replaces what stood there, so every
    /// entry at or below the address goes, and `kept` (a persisted put's
    /// entry) takes its place. Only writes to SQLite when something changed.
    /// Returns the keys of the entries that went, which `kept` does not replace.
    pub fn record(&self, key: &str, path: Option<&str>, kept: Option<Persisted>) -> Vec<String> {
        self.record_in_store(None, key, path, kept)
    }

    /// Like [`Self::record`], targeting a specific named store when `store` is
    /// `Some`. For an explicit named store, writes are always forwarded to
    /// SQLite so the store's own retention and `dedupe` policy applies.
    pub fn record_in_store(
        &self,
        store: Option<&str>,
        key: &str,
        path: Option<&str>,
        kept: Option<Persisted>,
    ) -> Vec<String> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if store.is_none()
            && let Some(k) = &kept
        {
            let at: Vec<usize> = (0..entries.len())
                .filter(|&i| entries[i].persisted.at_or_below(key, path))
                .collect();
            if let [i] = at[..]
                && entries[i].persisted.key == k.key
                && entries[i].persisted.data == k.data
                && entries[i].persisted.schema == k.schema
            {
                if entries[i].persisted.expires != k.expires {
                    entries[i].persisted.expires = k.expires;
                    let target_store = entries[i].store.clone();
                    self.write_persisted(target_store.as_deref(), k);
                }
                return Vec::new();
            }
        }
        let before = entries.len();
        let mut dropped = Vec::new();
        entries.retain(|e| {
            let goes = e.persisted.at_or_below(key, path);
            if goes && kept.as_ref().is_none_or(|k| k.key != e.persisted.key) {
                dropped.push(e.persisted.key.clone());
            }
            !goes
        });
        let changed = entries.len() != before || kept.is_some();
        if let Some(k) = kept {
            if changed || store.is_some() {
                self.write_persisted(store, &k);
            }
            entries.push(TrackedOverlay {
                store: store.map(str::to_string),
                persisted: k,
            });
        } else if changed || store.is_some() {
            match store {
                Some(name) => self.manager.remove(Some(name), "persist", key, path),
                None => self.manager.remove_all_stores("persist", key, path),
            }
        }
        dropped
    }

    /// The put at `key` at `path` expired: its entry goes, and only its own,
    /// tombstoning the originating store (rather than only the default store).
    pub fn expire(&self, key: &str, path: Option<&str>) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let mut expired_stores: Vec<Option<String>> = Vec::new();
        entries.retain(|e| {
            let matches = e.persisted.key == key && e.persisted.path.as_deref() == path;
            if matches && !expired_stores.contains(&e.store) {
                expired_stores.push(e.store.clone());
            }
            !matches
        });
        for store in expired_stores {
            self.manager
                .remove_exact(store.as_deref(), "persist", key, path);
        }
    }

    fn write_persisted(&self, store: Option<&str>, p: &Persisted) {
        self.manager.write(
            store,
            RecordWrite {
                key: p.key.clone(),
                path: p.path.clone(),
                layer: "persist".to_string(),
                source_name: String::new(),
                data: Some(p.data.clone()),
                meta: None,
                expires: p.expires,
                schema: p.schema,
            },
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(key: &str, path: Option<&str>) -> Persisted {
        Persisted {
            key: key.into(),
            path: path.map(str::to_string),
            data: serde_json::json!(1),
            expires: None,
            schema: crate::config::migrate::current(),
        }
    }

    fn test_store_cfg(
        name: &str,
        path: PathBuf,
        max_rows: u64,
        max_age: MaxAge,
        dedupe: bool,
    ) -> ResolvedStoreConfig {
        ResolvedStoreConfig {
            name: name.to_string(),
            path,
            max_rows,
            max_age,
            dedupe,
        }
    }

    fn stores_map(items: Vec<ResolvedStoreConfig>) -> BTreeMap<String, ResolvedStoreConfig> {
        items.into_iter().map(|c| (c.name.clone(), c)).collect()
    }

    #[test]
    fn a_put_replaces_the_entries_at_and_below_its_address_only() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = dir.path().join("k/beachcomber/persist.db");
        let (store, _) = PutStore::open_sqlite(db.clone());
        for (key, path) in [
            ("ns.a.b", None),
            ("ns.ab", None),
            ("ns.a", Some("/r")),
            ("ns", None),
        ] {
            store.record(key, path, Some(entry(key, path)));
        }
        // `ns` replaced `ns.a.b` and `ns.ab`, but not `ns.a` at another directory.
        assert_eq!(
            store.manager().load_all_overlays(),
            vec![entry("ns.a", Some("/r")), entry("ns", None)]
        );
        store.record("ns.a", Some("/r"), None);
        store.expire("ns.x", None);
        assert_eq!(store.manager().load_all_overlays(), vec![entry("ns", None)]);
        store.expire("ns", None);
        assert_eq!(store.manager().load_all_overlays(), Vec::<Persisted>::new());
    }

    /// A template or macro put stored at schema 1 is read at the current
    /// schema, its calls through `_`; any other put's data is as it was.
    #[test]
    fn a_stored_template_put_is_migrated_on_load() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = dir.path().join("persist.db");
        let legacy_json = dir.path().join("puts.json");
        let old = |key: &str, data: serde_json::Value| Persisted {
            data,
            schema: 1,
            ..entry(key, None)
        };
        let stored = [
            old("p:template", serde_json::json!({"f": "{{ now() }}"})),
            old(
                "p:macro.m",
                serde_json::json!("{% macro m() %}{{ lup('x') }}{% endmacro %}"),
            ),
            old("p", serde_json::json!({"f": "{{ now() }}"})),
        ];
        std::fs::write(&legacy_json, serde_json::to_vec(&stored).unwrap()).unwrap();
        let (_, entries) = PutStore::open_sqlite(db);
        let data: Vec<_> = entries
            .iter()
            .map(|e| (e.key.as_str(), e.schema, e.data.clone()))
            .collect();
        assert!(data.contains(&("p:template", 2, serde_json::json!({"f": "{{ _.now() }}"}))));
        assert!(data.contains(&(
            "p:macro.m",
            2,
            serde_json::json!("{% macro m() %}{{ _.lup('x') }}{% endmacro %}")
        )));
        assert!(data.contains(&("p", 2, serde_json::json!({"f": "{{ now() }}"}))));
    }

    #[test]
    fn open_drops_expired_entries_and_ignores_an_invalid_file() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = dir.path().join("persist.db");
        let now = now_ms();
        let live = Persisted {
            expires: Some(now + 90_500),
            ..entry("ns.live", None)
        };
        let dead = Persisted {
            expires: Some(now - 1),
            ..entry("ns.dead", None)
        };
        {
            let (store, _) = PutStore::open_sqlite(db.clone());
            store.record("ns.live", None, Some(live.clone()));
            store.record("ns.dead", None, Some(dead));
        }
        let (_, entries) = PutStore::open_sqlite(db.clone());
        assert_eq!(entries, vec![live.clone()]);
        assert_eq!(live.remaining_secs(now), Some(Some(91)));

        std::fs::write(&db, b"{not sqlite").unwrap();
        let (store, entries) = PutStore::open_sqlite(db);
        assert!(entries.is_empty());
        store.record("ns", None, Some(entry("ns", None)));
        assert_eq!(store.manager().load_all_overlays(), vec![entry("ns", None)]);
    }

    /// An equal persisted put does not rewrite the file; one whose expiry
    /// moved does, so a restart replays the right ttl.
    #[test]
    fn an_equal_record_rewrites_only_a_moved_expiry() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = dir.path().join("persist.db");
        let (store, _) = PutStore::open_sqlite(db.clone());
        store.record("ns.a", None, Some(entry("ns.a", None)));
        remove_corrupt_db(&db);
        store.record("ns.a", None, Some(entry("ns.a", None)));
        assert!(!db.exists(), "nothing changed, nothing written");
        let moved = Persisted {
            expires: Some(now_ms() + 5000),
            ..entry("ns.a", None)
        };
        store.record("ns.a", None, Some(moved.clone()));
        assert_eq!(store.manager().load_all_overlays(), vec![moved]);
        let other = Persisted {
            data: serde_json::json!(2),
            ..entry("ns.a", None)
        };
        store.record("ns.a", None, Some(other.clone()));
        assert_eq!(store.manager().load_all_overlays(), vec![other]);
    }

    #[test]
    fn sqlite_persist_store_round_trips_drops_expired_and_expires_by_key() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = dir.path().join("beachcomber/persist.db");
        let now = now_ms();
        let live = Persisted {
            expires: Some(now + 120_000),
            ..entry("ns.live", Some("/proj"))
        };
        let dead = Persisted {
            expires: Some(now - 10),
            ..entry("ns.dead", None)
        };
        let (store, initial) = PutStore::open_sqlite(db.clone());
        assert!(initial.is_empty());
        store.record("ns.live", Some("/proj"), Some(live.clone()));
        store.record("ns.dead", None, Some(dead));

        // Reopen: expired entry is filtered out, live entry survives.
        let (store2, loaded) = PutStore::open_sqlite(db.clone());
        assert_eq!(loaded, vec![live.clone()]);
        store2.record("ns.live", Some("/proj"), Some(live));
        store2.expire("ns.live", Some("/proj"));

        let (_, after) = PutStore::open_sqlite(db);
        assert!(after.is_empty());
    }

    #[test]
    fn migrates_legacy_puts_json_and_persisted_puts_into_records() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = dir.path().join("persist.db");
        let legacy_json = dir.path().join("puts.json");

        // 1. Seed early-0.12 `persisted_puts` table directly in SQLite.
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute_batch(
                "CREATE TABLE persisted_puts (
                    key TEXT NOT NULL,
                    path TEXT NOT NULL,
                    data TEXT NOT NULL,
                    expires INTEGER,
                    schema INTEGER NOT NULL,
                    PRIMARY KEY (key, path)
                );
                INSERT INTO persisted_puts (key, path, data, expires, schema)
                VALUES ('from_v12.k', '/proj', '\"v12\"', NULL, 2);",
            )
            .unwrap();
        }

        // 2. Seed legacy `puts.json` alongside it.
        let json_entries = vec![Persisted {
            key: "from_json.k".into(),
            path: None,
            data: serde_json::json!("json_val"),
            expires: None,
            schema: 2,
        }];
        std::fs::write(&legacy_json, serde_json::to_vec(&json_entries).unwrap()).unwrap();

        let stores = stores_map(vec![test_store_cfg(
            "default",
            db.clone(),
            1,
            MaxAge::Unlimited,
            false,
        )]);
        let mgr = PersistManager::open(&stores, "default", Some(&legacy_json));
        let overlays = mgr.load_all_overlays();

        assert!(overlays.iter().any(|e| e.key == "from_v12.k"
            && e.path.as_deref() == Some("/proj")
            && e.data == serde_json::json!("v12")));
        assert!(overlays.iter().any(|e| e.key == "from_json.k"
            && e.path.is_none()
            && e.data == serde_json::json!("json_val")));

        // Legacy `persisted_puts` table should be dropped and `puts.json` moved aside.
        let conn = rusqlite::Connection::open(&db).unwrap();
        let has_old: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'persisted_puts'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            has_old, 0,
            "persisted_puts table should be dropped after migration"
        );
        assert!(
            !legacy_json.exists(),
            "puts.json should be renamed after migration"
        );
    }

    #[test]
    fn dedupe_skips_identical_consecutive_values_and_inserts_changes() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = dir.path().join("history.db");
        let stores = stores_map(vec![test_store_cfg(
            "history",
            db,
            100,
            MaxAge::Unlimited,
            true,
        )]);
        let mgr = PersistManager::open(&stores, "history", None);
        let write = |val: i64| RecordWrite {
            key: "cpu.load".into(),
            path: None,
            layer: "comb".into(),
            source_name: "sys".into(),
            data: Some(serde_json::json!(val)),
            meta: None,
            expires: None,
            schema: 2,
        };

        mgr.write(None, write(10), None);
        mgr.write(None, write(10), None); // duplicate -> skipped
        mgr.write(None, write(20), None); // changed -> inserted
        mgr.write(None, write(20), None); // duplicate -> skipped
        mgr.write(None, write(10), None); // changed back -> inserted

        let history = mgr.query_history(&HistoryQuery {
            key: "cpu.load".into(),
            path: None,
            layer: Some("comb".into()),
            source_name: Some("sys".into()),
            store: Some("history".into()),
            limit: 10,
            since_ms: None,
            until_ms: None,
        });
        let vals: Vec<_> = history.into_iter().map(|s| s.value).collect();
        assert_eq!(
            vals,
            vec![
                serde_json::json!(10),
                serde_json::json!(20),
                serde_json::json!(10),
            ]
        );
    }

    #[test]
    fn max_rows_one_behaves_as_kv_and_prunes_older_rows() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = dir.path().join("kv.db");
        let stores = stores_map(vec![test_store_cfg(
            "default",
            db.clone(),
            1,
            MaxAge::Unlimited,
            false,
        )]);
        let mgr = PersistManager::open(&stores, "default", None);
        for v in 1..=5 {
            mgr.write(
                None,
                RecordWrite {
                    key: "kv.item".into(),
                    path: None,
                    layer: "persist".into(),
                    source_name: String::new(),
                    data: Some(serde_json::json!(v)),
                    meta: None,
                    expires: None,
                    schema: 2,
                },
                None,
            );
        }

        let latest = mgr.query_latest(None, "persist", "kv.item", None);
        assert_eq!(latest.map(|(v, _)| v), Some(serde_json::json!(5)));

        let history = mgr.query_history(&HistoryQuery {
            key: "kv.item".into(),
            path: None,
            layer: Some("persist".into()),
            source_name: None,
            store: None,
            limit: 10,
            since_ms: None,
            until_ms: None,
        });
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].value, serde_json::json!(5));

        let conn = rusqlite::Connection::open(&db).unwrap();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM records WHERE key = 'kv.item'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn prune_expired_keeps_at_least_one_latest_row_past_max_age() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = dir.path().join("history.db");
        let stores = stores_map(vec![test_store_cfg(
            "history",
            db,
            100,
            MaxAge::Duration(std::time::Duration::from_millis(1_000)),
            false,
        )]);
        let mgr = PersistManager::open(&stores, "history", None);

        // Write 3 rows at t=1000, 2000, 3000 with max_age = 1000ms (retain_until = 2000, 3000, 4000).
        for (i, ts) in [(1, 1_000u64), (2, 2_000), (3, 3_000)] {
            mgr.write_at(
                Some("history"),
                RecordWrite {
                    key: "metric.a".into(),
                    path: None,
                    layer: "comb".into(),
                    source_name: "src".into(),
                    data: Some(serde_json::json!(i)),
                    meta: None,
                    expires: None,
                    schema: 2,
                },
                None,
                ts,
            );
        }

        // Also write a row with explicit `--ttl` `expires = 5_000`.
        mgr.write_at(
            Some("history"),
            RecordWrite {
                key: "metric.ttl".into(),
                path: None,
                layer: "persist".into(),
                source_name: String::new(),
                data: Some(serde_json::json!("ephemeral")),
                meta: None,
                expires: Some(5_000),
                schema: 2,
            },
            None,
            1_000,
        );

        // Prune at t = 10_000: all retain_until < 10_000 and metric.ttl expires <= 10_000.
        mgr.prune_expired(10_000);

        // metric.a must still have its single most recent row (value 3)!
        let history = mgr.query_history(&HistoryQuery {
            key: "metric.a".into(),
            path: None,
            layer: Some("comb".into()),
            source_name: Some("src".into()),
            store: Some("history".into()),
            limit: 10,
            since_ms: None,
            until_ms: None,
        });
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].value, serde_json::json!(3));
        assert_eq!(history[0].at, 3_000);

        // metric.ttl expired by explicit `--ttl`, so it must be pruned completely.
        assert_eq!(
            mgr.query_latest(Some("history"), "persist", "metric.ttl", None),
            None
        );
    }

    #[test]
    fn memo_of_absence_survives_restart_distinct_from_tombstone() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = dir.path().join("persist.db");
        let stores = stores_map(vec![test_store_cfg(
            "default",
            db,
            1,
            MaxAge::Unlimited,
            false,
        )]);

        {
            let mgr = PersistManager::open(&stores, "default", None);
            // 1. Memo of absence: data = None, deleted = 0
            mgr.write(
                None,
                RecordWrite {
                    key: "tpl.absent".into(),
                    path: Some("/repo".into()),
                    layer: "eval:memo".into(),
                    source_name: String::new(),
                    data: None,
                    meta: Some(serde_json::json!({"hash": "abc"})),
                    expires: None,
                    schema: 2,
                },
                None,
            );
            // 2. Live memo that is then removed (tombstoned: deleted = 1)
            mgr.write(
                None,
                RecordWrite {
                    key: "tpl.removed".into(),
                    path: Some("/repo".into()),
                    layer: "eval:memo".into(),
                    source_name: String::new(),
                    data: Some(serde_json::json!("hello")),
                    meta: None,
                    expires: None,
                    schema: 2,
                },
                None,
            );
            mgr.remove(None, "eval:memo", "tpl.removed", Some("/repo"));
        }

        // Reopen (simulate daemon restart)
        let mgr2 = PersistManager::open(&stores, "default", None);
        let memos = mgr2.load_all_memos();
        assert_eq!(memos.len(), 1);
        assert_eq!(memos[0].key, "tpl.absent");
        assert_eq!(memos[0].path.as_deref(), Some("/repo"));
        assert_eq!(memos[0].data, None);
        assert_eq!(memos[0].meta, Some(serde_json::json!({"hash": "abc"})));
    }

    #[test]
    fn multi_store_overlay_replay_picks_latest_recorded_at() {
        let dir = tempfile::TempDir::new().unwrap();
        let stores = stores_map(vec![
            test_store_cfg(
                "default",
                dir.path().join("default.db"),
                1,
                MaxAge::Unlimited,
                false,
            ),
            test_store_cfg(
                "extra",
                dir.path().join("extra.db"),
                1,
                MaxAge::Unlimited,
                false,
            ),
        ]);
        let mgr = PersistManager::open(&stores, "default", None);

        // Older write in "default", newer write in "extra"
        mgr.write_at(
            Some("default"),
            RecordWrite {
                key: "shared.k".into(),
                path: None,
                layer: "persist".into(),
                source_name: String::new(),
                data: Some(serde_json::json!("old_from_default")),
                meta: None,
                expires: None,
                schema: 2,
            },
            None,
            1_000,
        );
        mgr.write_at(
            Some("extra"),
            RecordWrite {
                key: "shared.k".into(),
                path: None,
                layer: "persist".into(),
                source_name: String::new(),
                data: Some(serde_json::json!("new_from_extra")),
                meta: None,
                expires: None,
                schema: 2,
            },
            None,
            2_000,
        );
        // Newer write in "default", older write in "extra"
        mgr.write_at(
            Some("extra"),
            RecordWrite {
                key: "other.k".into(),
                path: None,
                layer: "persist".into(),
                source_name: String::new(),
                data: Some(serde_json::json!("old_from_extra")),
                meta: None,
                expires: None,
                schema: 2,
            },
            None,
            1_500,
        );
        mgr.write_at(
            Some("default"),
            RecordWrite {
                key: "other.k".into(),
                path: None,
                layer: "persist".into(),
                source_name: String::new(),
                data: Some(serde_json::json!("new_from_default")),
                meta: None,
                expires: None,
                schema: 2,
            },
            None,
            2_500,
        );

        let overlays = mgr.load_all_overlays();
        assert_eq!(overlays.len(), 2);
        let shared = overlays.iter().find(|e| e.key == "shared.k").unwrap();
        assert_eq!(shared.data, serde_json::json!("new_from_extra"));
        let other = overlays.iter().find(|e| e.key == "other.k").unwrap();
        assert_eq!(other.data, serde_json::json!("new_from_default"));
    }

    #[test]
    fn comb_rm_tombstone_is_excluded_from_history_and_hides_latest() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = dir.path().join("history.db");
        let stores = stores_map(vec![test_store_cfg(
            "history",
            db,
            100,
            MaxAge::Unlimited,
            false,
        )]);
        let mgr = PersistManager::open(&stores, "history", None);

        mgr.write_at(
            Some("history"),
            RecordWrite {
                key: "note.msg".into(),
                path: None,
                layer: "persist".into(),
                source_name: String::new(),
                data: Some(serde_json::json!("first")),
                meta: None,
                expires: None,
                schema: 2,
            },
            None,
            1_000,
        );
        mgr.write_at(
            Some("history"),
            RecordWrite {
                key: "note.msg".into(),
                path: None,
                layer: "persist".into(),
                source_name: String::new(),
                data: Some(serde_json::json!("second")),
                meta: None,
                expires: None,
                schema: 2,
            },
            None,
            2_000,
        );
        mgr.remove(Some("history"), "persist", "note.msg", None);

        // Latest is hidden by the tombstone.
        assert_eq!(
            mgr.query_latest(Some("history"), "persist", "note.msg", None),
            None
        );
        // Overlay replay also excludes it.
        assert!(mgr.load_all_overlays().is_empty());
        // History excludes the deleted=1 tombstone row and keeps prior live samples newest-first.
        let history = mgr.query_history(&HistoryQuery {
            key: "note.msg".into(),
            path: None,
            layer: Some("persist".into()),
            source_name: None,
            store: Some("history".into()),
            limit: 10,
            since_ms: None,
            until_ms: None,
        });
        let vals: Vec<_> = history.into_iter().map(|s| s.value).collect();
        assert_eq!(
            vals,
            vec![serde_json::json!("second"), serde_json::json!("first")]
        );
    }

    #[test]
    fn ancestor_walk_and_store_path_work_nearest_first() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = dir.path().join("history.db");
        let stores = stores_map(vec![test_store_cfg(
            "history",
            db.clone(),
            100,
            MaxAge::Unlimited,
            false,
        )]);
        let mgr = PersistManager::open(&stores, "history", None);
        assert_eq!(mgr.store_path("history"), Some(db.as_path()));
        assert_eq!(mgr.store_path("missing"), None);

        mgr.write_at(
            Some("history"),
            RecordWrite {
                key: "git.branch".into(),
                path: Some("/repo".into()),
                layer: "comb".into(),
                source_name: "git".into(),
                data: Some(serde_json::json!("main")),
                meta: None,
                expires: None,
                schema: 2,
            },
            None,
            1_000,
        );

        let latest = mgr.query_latest(Some("history"), "comb", "git.branch", Some("/repo/src/sub"));
        assert_eq!(latest, Some((serde_json::json!("main"), 1_000)));

        let history = mgr.query_history(&HistoryQuery {
            key: "git.branch".into(),
            path: Some("/repo/src/sub".into()),
            layer: Some("comb".into()),
            source_name: Some("git".into()),
            store: Some("history".into()),
            limit: 5,
            since_ms: None,
            until_ms: None,
        });
        assert_eq!(
            history,
            vec![HistorySample {
                at: 1_000,
                value: serde_json::json!("main"),
            }]
        );
    }

    #[test]
    fn query_latest_falls_back_to_ancestor_after_child_tombstone() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = dir.path().join("persist.db");
        let stores = stores_map(vec![test_store_cfg(
            "default",
            db,
            10,
            MaxAge::Unlimited,
            false,
        )]);
        let mgr = PersistManager::open(&stores, "default", None);

        mgr.write_at(
            None,
            RecordWrite {
                key: "note.msg".into(),
                path: Some("/repo".into()),
                layer: "persist".into(),
                source_name: String::new(),
                data: Some(serde_json::json!("ancestor")),
                meta: None,
                expires: None,
                schema: 2,
            },
            None,
            1_000,
        );
        mgr.write_at(
            None,
            RecordWrite {
                key: "note.msg".into(),
                path: Some("/repo/sub".into()),
                layer: "persist".into(),
                source_name: String::new(),
                data: Some(serde_json::json!("child")),
                meta: None,
                expires: None,
                schema: 2,
            },
            None,
            2_000,
        );
        assert_eq!(
            mgr.query_latest(None, "persist", "note.msg", Some("/repo/sub")),
            Some((serde_json::json!("child"), 2_000))
        );

        // Removing the child override should fall back to the live ancestor.
        mgr.remove(None, "persist", "note.msg", Some("/repo/sub"));
        assert_eq!(
            mgr.query_latest(None, "persist", "note.msg", Some("/repo/sub")),
            Some((serde_json::json!("ancestor"), 1_000))
        );

        // Removing the ancestor too leaves no live value along the walk.
        mgr.remove(None, "persist", "note.msg", Some("/repo"));
        assert_eq!(
            mgr.query_latest(None, "persist", "note.msg", Some("/repo/sub")),
            None
        );
    }

    #[test]
    fn dedupe_still_tombstones_persist_children_when_parent_value_unchanged() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = dir.path().join("persist.db");
        let stores = stores_map(vec![test_store_cfg(
            "default",
            db,
            10,
            MaxAge::Unlimited,
            true,
        )]);
        let mgr = PersistManager::open(&stores, "default", None);

        let parent = RecordWrite {
            key: "ns".into(),
            path: None,
            layer: "persist".into(),
            source_name: String::new(),
            data: Some(serde_json::json!({"a": 1})),
            meta: None,
            expires: None,
            schema: 2,
        };
        mgr.write_at(None, parent.clone(), None, 1_000);
        mgr.write_at(
            None,
            RecordWrite {
                key: "ns.a".into(),
                path: None,
                layer: "persist".into(),
                source_name: String::new(),
                data: Some(serde_json::json!(99)),
                meta: None,
                expires: None,
                schema: 2,
            },
            None,
            2_000,
        );

        // Re-writing parent `ns` with the exact same value under `dedupe = true`
        // must still tombstone the child `ns.a`.
        mgr.write_at(None, parent, None, 3_000);

        assert_eq!(mgr.query_latest(None, "persist", "ns.a", None), None);
        let overlays = mgr.load_all_overlays();
        assert_eq!(overlays.len(), 1);
        assert_eq!(overlays[0].key, "ns");
        assert_eq!(overlays[0].data, serde_json::json!({"a": 1}));
    }

    #[test]
    fn put_store_expire_tombstones_originating_named_store() {
        let dir = tempfile::tempdir().unwrap();
        let default_db = dir.path().join("persist.db");
        let history_db = dir.path().join("history.db");

        let mut stores = BTreeMap::new();
        stores.insert(
            "default".to_string(),
            ResolvedStoreConfig {
                name: "default".to_string(),
                path: default_db.clone(),
                max_rows: 1,
                max_age: MaxAge::Unlimited,
                dedupe: false,
            },
        );
        stores.insert(
            "history".to_string(),
            ResolvedStoreConfig {
                name: "history".to_string(),
                path: history_db.clone(),
                max_rows: 100,
                max_age: MaxAge::Unlimited,
                dedupe: true,
            },
        );

        let mgr = Arc::new(PersistManager::open(&stores, "default", None));
        let (put_store, _) = PutStore::from_arc_with_stores(Arc::clone(&mgr));

        let entry = Persisted {
            key: "ephem.val".to_string(),
            path: None,
            data: serde_json::json!("temp"),
            expires: Some(now_ms() + 60_000),
            schema: crate::config::migrate::current(),
        };
        put_store.record_in_store(Some("history"), "ephem.val", None, Some(entry));
        assert!(!default_db.exists(), "default store must not be touched");
        assert_eq!(mgr.load_all_overlays().len(), 1);

        // Simulate daemon restart: replay into a fresh PutStore via seed_replayed.
        let (replayed_store, loaded) = PutStore::from_arc_with_stores(Arc::clone(&mgr));
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].0, "history");
        for (origin, item) in loaded {
            replayed_store.seed_replayed(Some(origin), item);
        }
        assert!(
            !default_db.exists(),
            "replaying history overlay must not write to default store"
        );

        // Expiring the replayed entry must tombstone the originating `history` store.
        replayed_store.expire("ephem.val", None);
        assert!(
            mgr.load_all_overlays().is_empty(),
            "expired named-store overlay must be tombstoned"
        );
        assert!(
            !default_db.exists(),
            "expiring history overlay must not create/touch default store"
        );
    }

    #[test]
    fn prune_expired_preserves_tombstone_while_older_live_row_remains() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = dir.path().join("history.db");
        let stores = stores_map(vec![test_store_cfg(
            "history",
            db.clone(),
            100,
            MaxAge::Duration(std::time::Duration::from_secs(60)),
            false,
        )]);
        let mgr = PersistManager::open(&stores, "history", None);
        let t0 = now_ms();

        // 1. Live row with unlimited retention (retain_until = NULL), followed by a
        //    tombstone stamped with the store's finite 60s default max_age.
        mgr.write_at(
            Some("history"),
            RecordWrite {
                key: "svc.unlimited".into(),
                path: None,
                layer: "persist".into(),
                source_name: String::new(),
                data: Some(serde_json::json!("old-live")),
                meta: None,
                expires: None,
                schema: 1,
            },
            Some(RetentionPolicy {
                max_rows: 100,
                max_age: MaxAge::Unlimited,
                dedupe: false,
            }),
            t0,
        );
        mgr.resolve_store(Some("history")).unwrap().remove_record(
            "persist",
            "svc.unlimited",
            None,
            true,
            t0 + 1_000,
        );

        // 2. Live row with finite 30s retention, followed by a tombstone with 60s retention.
        mgr.write_at(
            Some("history"),
            RecordWrite {
                key: "svc.finite".into(),
                path: None,
                layer: "persist".into(),
                source_name: String::new(),
                data: Some(serde_json::json!("short-live")),
                meta: None,
                expires: None,
                schema: 1,
            },
            Some(RetentionPolicy {
                max_rows: 100,
                max_age: MaxAge::Duration(std::time::Duration::from_secs(30)),
                dedupe: false,
            }),
            t0,
        );
        mgr.resolve_store(Some("history")).unwrap().remove_record(
            "persist",
            "svc.finite",
            None,
            true,
            t0 + 1_000,
        );

        // Advance past both tombstones' retain_until (t0 + 61s) and prune.
        mgr.prune_expired(t0 + 120_000);

        // Unlimited-retention key must remain deleted (tombstone NOT pruned).
        assert_eq!(
            mgr.query_latest(Some("history"), "persist", "svc.unlimited", None),
            None,
            "tombstone must not be pruned while an older live row remains"
        );
        assert!(
            mgr.load_all_overlays().is_empty(),
            "deleted overlay must not resurrect after prune_expired"
        );

        // Finite-retention key had its older live row pruned first, so its expired
        // tombstone was also cleanly removed in the same pass.
        let conn = rusqlite::Connection::open(&db).unwrap();
        let finite_rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM records WHERE key = 'svc.finite'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            finite_rows, 0,
            "expired tombstone with no remaining older live rows should be pruned"
        );
    }

    #[test]
    fn write_in_background_preserves_fifo_order() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = dir.path().join("history.db");
        let stores = stores_map(vec![test_store_cfg(
            "history",
            db,
            100,
            MaxAge::Unlimited,
            false,
        )]);
        let mgr = Arc::new(PersistManager::open(&stores, "history", None));

        for i in 0..25 {
            mgr.write_in_background(
                Some("history".to_string()),
                RecordWrite {
                    key: "seq.n".into(),
                    path: None,
                    layer: "comb:source".into(),
                    source_name: "s".into(),
                    data: Some(serde_json::json!(i)),
                    meta: None,
                    expires: None,
                    schema: 1,
                },
                None,
            );
        }
        mgr.flush_background();

        let rows = mgr.query_history(&HistoryQuery {
            key: "seq.n".into(),
            path: None,
            layer: Some("comb:source".into()),
            source_name: None,
            store: Some("history".into()),
            limit: 50,
            since_ms: None,
            until_ms: None,
        });
        assert_eq!(rows.len(), 25);
        let values: Vec<i64> = rows.iter().map(|r| r.value.as_i64().unwrap()).collect();
        let expected: Vec<i64> = (0..25).rev().collect();
        assert_eq!(
            values, expected,
            "background writes must land in strict FIFO order"
        );
    }

    #[test]
    fn discover_source_fields_scopes_to_provider_and_source() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = dir.path().join("history.db");
        let stores = stores_map(vec![test_store_cfg(
            "history",
            db,
            100,
            MaxAge::Unlimited,
            false,
        )]);
        let mgr = PersistManager::open(&stores, "history", None);

        for (key, source_name) in [
            ("alpha.cpu", "whole"),
            ("alpha.mem", "whole"),
            ("alpha.other", "different"),
            ("beta.cpu", "whole"),
        ] {
            mgr.write(
                Some("history"),
                RecordWrite {
                    key: key.into(),
                    path: None,
                    layer: "comb:source".into(),
                    source_name: source_name.into(),
                    data: Some(serde_json::json!(1)),
                    meta: None,
                    expires: None,
                    schema: 1,
                },
                None,
            );
        }

        let fields = mgr.discover_source_fields(Some("history"), "alpha", "whole");
        assert_eq!(fields, vec!["cpu".to_string(), "mem".to_string()]);
    }

    fn stats_mgr(dir: &tempfile::TempDir) -> Arc<PersistManager> {
        let stores = stores_map(vec![test_store_cfg(
            "stats",
            dir.path().join("stats.db"),
            2000,
            MaxAge::Unlimited,
            false,
        )]);
        Arc::new(PersistManager::open(&stores, "stats", None))
    }

    fn source_series() -> Arc<crate::stats::Series> {
        Arc::new(crate::stats::Series {
            id: crate::stats::SeriesId {
                layer: "stats",
                key: "p.s".into(),
                path: Some("/r".into()),
                source_name: "s".into(),
            },
            stats: crate::stats::Stats::new(),
        })
    }

    fn stats_sample(
        series: &Arc<crate::stats::Series>,
        settings: &Arc<crate::stats::StatsSettings>,
        n: u32,
    ) -> crate::stats::StatsSample {
        crate::stats::StatsSample {
            at_ms: 1_000 + u64::from(n),
            series: Arc::clone(series),
            run_ms: n,
            slow: n % 2 == 1,
            failed: n.is_multiple_of(3),
            settings: Arc::clone(settings),
        }
    }

    fn stats_rows(mgr: &PersistManager, layer: &str, key: &str) -> Vec<HistorySample> {
        mgr.query_history(&HistoryQuery {
            key: key.into(),
            path: Some("/r".into()),
            layer: Some(layer.into()),
            source_name: None,
            store: Some("stats".into()),
            limit: 10_000,
            since_ms: None,
            until_ms: None,
        })
    }

    #[test]
    fn stats_samples_reach_their_store_in_one_batch() {
        let dir = tempfile::TempDir::new().unwrap();
        let mgr = stats_mgr(&dir);
        let (series, settings) = (source_series(), Arc::default());
        for n in 1..=3 {
            mgr.push_stats(stats_sample(&series, &settings, n));
        }
        mgr.flush_stats();
        let rows = stats_rows(&mgr, "stats", "p.s");
        assert_eq!(
            rows,
            (1..=3u32)
                .rev()
                .map(|n| HistorySample {
                    at: 1_000 + u64::from(n),
                    value: serde_json::json!({"run_ms": n, "slow": n % 2 == 1, "failed": n.is_multiple_of(3)}),
                })
                .collect::<Vec<_>>()
        );
        assert_eq!(mgr.stats_dropped(), 0);
    }

    #[test]
    fn a_memo_sample_has_no_failed() {
        let dir = tempfile::TempDir::new().unwrap();
        let mgr = stats_mgr(&dir);
        let series = Arc::new(crate::stats::Series {
            id: crate::stats::SeriesId {
                layer: "memo:stats",
                key: "p.f".into(),
                path: Some("/r".into()),
                source_name: "".into(),
            },
            stats: crate::stats::Stats::new(),
        });
        mgr.push_stats(stats_sample(&series, &Arc::default(), 7));
        mgr.flush_stats();
        let rows = stats_rows(&mgr, "memo:stats", "p.f");
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].value,
            serde_json::json!({"run_ms": 7, "slow": true})
        );
    }

    #[test]
    fn a_full_queue_drops_the_oldest_and_counts() {
        let dir = tempfile::TempDir::new().unwrap();
        let mgr = stats_mgr(&dir);
        let series = source_series();
        let settings = Arc::new(crate::stats::StatsSettings {
            max_rows: Some(10_000),
            ..Default::default()
        });
        let total = u32::try_from(STATS_QUEUE_CAPACITY).unwrap() + 5;
        for n in 1..=total {
            mgr.push_stats(stats_sample(&series, &settings, n));
        }
        assert_eq!(mgr.stats_dropped(), 5);
        mgr.flush_stats();
        let rows = stats_rows(&mgr, "stats", "p.s");
        assert_eq!(rows.len(), STATS_QUEUE_CAPACITY);
        assert_eq!(rows[0].value["run_ms"], total);
        assert_eq!(
            rows[STATS_QUEUE_CAPACITY - 1].value["run_ms"],
            6,
            "1..=5 dropped"
        );
        assert_eq!(mgr.stats_dropped(), 5);
    }

    #[test]
    fn stats_a_store_that_is_not_configured_counts_as_dropped() {
        let dir = tempfile::TempDir::new().unwrap();
        let mgr = stats_mgr(&dir);
        let settings = Arc::new(crate::stats::StatsSettings {
            store: "nope".into(),
            ..Default::default()
        });
        mgr.push_stats(stats_sample(&source_series(), &settings, 1));
        mgr.push_stats(stats_sample(&source_series(), &settings, 3));
        mgr.push_stats(stats_sample(&source_series(), &Arc::default(), 2));
        mgr.flush_stats();
        assert_eq!(mgr.stats_dropped(), 2);
        assert!(
            mgr.stats.spare.lock().unwrap().is_empty(),
            "the batch is spent"
        );
        assert_eq!(stats_rows(&mgr, "stats", "p.s").len(), 1);
    }

    #[test]
    fn stop_drains_what_is_queued() {
        let dir = tempfile::TempDir::new().unwrap();
        let mgr = stats_mgr(&dir);
        mgr.start_stats_writer();
        let (series, settings) = (source_series(), Arc::default());
        for n in 1..=10 {
            mgr.push_stats(stats_sample(&series, &settings, n));
        }
        mgr.stop_stats_writer();
        mgr.stop_stats_writer();
        assert_eq!(stats_rows(&mgr, "stats", "p.s").len(), 10);
        assert!(mgr.stats.writer.lock().unwrap().is_none(), "joined");
    }

    #[test]
    fn stats_dropping_the_manager_drains_and_joins() {
        let dir = tempfile::TempDir::new().unwrap();
        let mgr = stats_mgr(&dir);
        mgr.start_stats_writer();
        let (series, settings) = (source_series(), Arc::default());
        for n in 1..=4 {
            mgr.push_stats(stats_sample(&series, &settings, n));
        }
        drop(mgr);
        assert_eq!(stats_rows(&stats_mgr(&dir), "stats", "p.s").len(), 4);
    }

    #[test]
    fn the_sample_retention_overrides_the_store_default() {
        let dir = tempfile::TempDir::new().unwrap();
        let mgr = stats_mgr(&dir);
        let settings = Arc::new(crate::stats::StatsSettings {
            max_rows: Some(2),
            ..Default::default()
        });
        let series = source_series();
        for n in 1..=5 {
            mgr.push_stats(stats_sample(&series, &settings, n));
        }
        mgr.flush_stats();
        let runs: Vec<_> = stats_rows(&mgr, "stats", "p.s")
            .iter()
            .map(|r| r.value["run_ms"].clone())
            .collect();
        assert_eq!(runs, vec![serde_json::json!(5), serde_json::json!(4)]);
    }

    #[test]
    fn push_does_not_wait_for_a_held_writer() {
        let dir = tempfile::TempDir::new().unwrap();
        let mgr = stats_mgr(&dir);
        mgr.start_stats_writer();
        let held = mgr.stores["stats"].core.conn.lock().unwrap();
        let pusher = {
            let mgr = Arc::clone(&mgr);
            std::thread::spawn(move || {
                let (series, settings) = (source_series(), Arc::default());
                let start = std::time::Instant::now();
                for n in 1..=300 {
                    mgr.push_stats(stats_sample(&series, &settings, n));
                }
                start.elapsed()
            })
        };
        let took = pusher.join().unwrap();
        drop(held);
        assert!(took < std::time::Duration::from_millis(1000), "{took:?}");
        mgr.stop_stats_writer();
        assert_eq!(stats_rows(&mgr, "stats", "p.s").len(), 300);
    }
}
