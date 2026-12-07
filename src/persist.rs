//! Puts kept across a daemon restart, best effort (`comb put --persist`).
//!
//! The daemon keeps one entry per put address (its key and directory) in
//! `puts.json` in its cache directory ([`crate::config::Config::puts_path`]),
//! with the value as put and, for a put with a ttl, the wall-clock time it
//! expires. The file is rewritten whole, through a temporary file and a
//! rename, after each change. On start the daemon replays the live entries as
//! the puts they were ([`PutStore::open`]); a missing file is nothing to
//! replay, and an unreadable or invalid one is a warning and is replaced on
//! the next write. The cache directory may be cleared at any time, so this is
//! a convenience, never a guarantee.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use tracing::warn;

/// One persisted put: what replays it.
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

/// Internal persistence backend boundary (`json` file or `sqlite` DB).
pub trait PersistStore: Send + Sync {
    fn load_all(&self) -> Vec<Persisted>;
    fn save_all(&self, entries: &[Persisted]);
}

/// JSON file persistence backend (default: `~/.cache/beachcomber/puts.json`).
pub struct JsonPersistStore {
    file: PathBuf,
}

impl JsonPersistStore {
    pub fn new(file: PathBuf) -> Self {
        Self { file }
    }
}

impl PersistStore for JsonPersistStore {
    fn load_all(&self) -> Vec<Persisted> {
        match std::fs::read(&self.file) {
            Ok(bytes) => match serde_json::from_slice::<Vec<Persisted>>(&bytes) {
                Ok(entries) => entries,
                Err(e) => {
                    warn!("persisted puts {} ignored: {e}", self.file.display());
                    Vec::new()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => {
                warn!("persisted puts {} ignored: {e}", self.file.display());
                Vec::new()
            }
        }
    }

    fn save_all(&self, entries: &[Persisted]) {
        let tmp = self
            .file
            .with_extension(format!("json.{}.tmp", std::process::id()));
        let written = (|| {
            if let Some(dir) = self.file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&tmp, serde_json::to_vec(entries)?)?;
            std::fs::rename(&tmp, &self.file)
        })();
        if let Err(e) = written {
            let _ = std::fs::remove_file(&tmp);
            warn!(
                "could not write persisted puts {}: {e}",
                self.file.display()
            );
        }
    }
}

/// SQLite persistence backend (`~/.cache/beachcomber/persist.db`).
pub struct SqlitePersistStore {
    file: PathBuf,
}

impl SqlitePersistStore {
    pub fn new(file: PathBuf) -> Self {
        Self { file }
    }

    fn open_conn(&self) -> Result<rusqlite::Connection, rusqlite::Error> {
        if let Some(dir) = self.file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let conn = rusqlite::Connection::open(&self.file)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS persisted_puts (
                 key TEXT NOT NULL,
                 path TEXT NOT NULL,
                 data TEXT NOT NULL,
                 expires INTEGER,
                 schema INTEGER NOT NULL,
                 PRIMARY KEY (key, path)
             );",
        )?;
        Ok(conn)
    }
}

impl PersistStore for SqlitePersistStore {
    fn load_all(&self) -> Vec<Persisted> {
        if !self.file.exists() {
            return Vec::new();
        }
        let conn = match self.open_conn() {
            Ok(c) => c,
            Err(e) => {
                warn!("persisted sqlite {} ignored: {e}", self.file.display());
                return Vec::new();
            }
        };
        let mut stmt = match conn.prepare(
            "SELECT key, path, data, expires, schema FROM persisted_puts ORDER BY rowid ASC",
        ) {
            Ok(s) => s,
            Err(e) => {
                warn!("persisted sqlite {} ignored: {e}", self.file.display());
                return Vec::new();
            }
        };
        let rows = match stmt.query_map([], |row| {
            let key: String = row.get(0)?;
            let path: String = row.get(1)?;
            let data_str: String = row.get(2)?;
            let expires: Option<i64> = row.get(3)?;
            let schema: i64 = row.get(4)?;
            Ok((key, path, data_str, expires, schema))
        }) {
            Ok(r) => r,
            Err(e) => {
                warn!("persisted sqlite {} ignored: {e}", self.file.display());
                return Vec::new();
            }
        };
        let mut out = Vec::new();
        for item in rows.flatten() {
            let (key, path, data_str, expires, schema) = item;
            if let Ok(data) = serde_json::from_str::<serde_json::Value>(&data_str) {
                out.push(Persisted {
                    key,
                    path: (!path.is_empty()).then_some(path),
                    data,
                    expires: expires.and_then(|v| u64::try_from(v).ok()),
                    schema,
                });
            }
        }
        out
    }

    fn save_all(&self, entries: &[Persisted]) {
        let write_once = || -> Result<(), Box<dyn std::error::Error>> {
            let mut conn = self.open_conn()?;
            let tx = conn.transaction()?;
            tx.execute("DELETE FROM persisted_puts", [])?;
            {
                let mut stmt = tx.prepare(
                    "INSERT INTO persisted_puts (key, path, data, expires, schema) VALUES (?1, ?2, ?3, ?4, ?5)",
                )?;
                for e in entries {
                    let path = e.path.as_deref().unwrap_or("");
                    let data = serde_json::to_string(&e.data)?;
                    let expires = e.expires.and_then(|v| i64::try_from(v).ok());
                    stmt.execute(rusqlite::params![e.key, path, data, expires, e.schema])?;
                }
            }
            tx.commit()?;
            Ok(())
        };
        let res = match write_once() {
            Ok(()) => Ok(()),
            Err(_) if self.file.exists() => {
                // If an existing file was corrupt, replace it with a fresh database.
                let _ = std::fs::remove_file(&self.file);
                write_once()
            }
            Err(e) => Err(e),
        };
        if let Err(e) = res {
            warn!(
                "could not write persisted sqlite {}: {e}",
                self.file.display()
            );
        }
    }
}

/// The daemon's persisted puts and the backend they live in.
pub struct PutStore {
    backend: Box<dyn PersistStore>,
    entries: Mutex<Vec<Persisted>>,
}

/// Milliseconds since the Unix epoch, now.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl PutStore {
    /// A store writing to `file`, empty, and the entries `file` holds that
    /// have not expired, in the order they were put, each at the current
    /// config schema ([`Persisted::migrated`]). The caller replays them
    /// through the put path, which records each again.
    pub fn open(file: PathBuf) -> (Self, Vec<Persisted>) {
        Self::open_backend(Box::new(JsonPersistStore::new(file)))
    }

    /// Open a SQLite persistence store at `file`.
    pub fn open_sqlite(file: PathBuf) -> (Self, Vec<Persisted>) {
        Self::open_backend(Box::new(SqlitePersistStore::new(file)))
    }

    fn open_backend(backend: Box<dyn PersistStore>) -> (Self, Vec<Persisted>) {
        let entries = backend.load_all();
        let now = now_ms();
        let live = entries
            .into_iter()
            .filter(|e| e.remaining_secs(now) != Some(None))
            .map(Persisted::migrated)
            .collect();
        let store = Self {
            backend,
            entries: Mutex::new(Vec::new()),
        };
        (store, live)
    }

    /// A put to `key` at `path` landed: it replaces what stood there, so every
    /// entry at or below the address goes, and `kept` (a persisted put's
    /// entry) takes its place. The file is written when anything changed.
    /// The keys of the entries that went, which `kept` does not replace.
    pub fn record(&self, key: &str, path: Option<&str>, kept: Option<Persisted>) -> Vec<String> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        // An equal put renews: the one entry at the address says what `kept`
        // says. Only an expiry that moved is written, since a restart
        // replays the ttl left from it.
        if let Some(k) = &kept {
            let at: Vec<usize> = (0..entries.len())
                .filter(|&i| entries[i].at_or_below(key, path))
                .collect();
            if let [i] = at[..]
                && entries[i].key == k.key
                && entries[i].data == k.data
                && entries[i].schema == k.schema
            {
                if entries[i].expires != k.expires {
                    entries[i].expires = k.expires;
                    self.write(&entries);
                }
                return Vec::new();
            }
        }
        let before = entries.len();
        let mut dropped = Vec::new();
        entries.retain(|e| {
            let goes = e.at_or_below(key, path);
            if goes && kept.as_ref().is_none_or(|k| k.key != e.key) {
                dropped.push(e.key.clone());
            }
            !goes
        });
        let changed = entries.len() != before || kept.is_some();
        entries.extend(kept);
        if changed {
            self.write(&entries);
        }
        dropped
    }

    /// The put at `key` at `path` expired: its entry goes, and only its own.
    pub fn expire(&self, key: &str, path: Option<&str>) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let before = entries.len();
        entries.retain(|e| !(e.key == key && e.path.as_deref() == path));
        if entries.len() != before {
            self.write(&entries);
        }
    }

    /// Write `entries` to the file through a temporary beside it and a rename,
    /// so a reader never sees half a file. A failure is logged: the puts stand
    /// in the cache either way.
    fn write(&self, entries: &[Persisted]) {
        self.backend.save_all(entries);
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

    fn read(file: &std::path::Path) -> Vec<Persisted> {
        serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
    }

    #[test]
    fn a_put_replaces_the_entries_at_and_below_its_address_only() {
        let dir = tempfile::TempDir::new().unwrap();
        let file = dir.path().join("k/beachcomber/puts.json");
        let (store, _) = PutStore::open(file.clone());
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
            read(&file),
            vec![entry("ns.a", Some("/r")), entry("ns", None)]
        );
        store.record("ns.a", Some("/r"), None);
        store.expire("ns.x", None);
        assert_eq!(read(&file), vec![entry("ns", None)]);
        store.expire("ns", None);
        assert_eq!(read(&file), Vec::<Persisted>::new());
    }

    /// A template or macro put stored at schema 1 is read at the current
    /// schema, its calls through `_`; any other put's data is as it was.
    #[test]
    fn a_stored_template_put_is_migrated_on_load() {
        let dir = tempfile::TempDir::new().unwrap();
        let file = dir.path().join("puts.json");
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
        std::fs::write(&file, serde_json::to_vec(&stored).unwrap()).unwrap();
        let (_, entries) = PutStore::open(file);
        let data: Vec<_> = entries.iter().map(|e| (e.schema, e.data.clone())).collect();
        assert_eq!(
            data,
            [
                (2, serde_json::json!({"f": "{{ _.now() }}"})),
                (
                    2,
                    serde_json::json!("{% macro m() %}{{ _.lup('x') }}{% endmacro %}")
                ),
                (2, serde_json::json!({"f": "{{ now() }}"})),
            ]
        );
    }

    #[test]
    fn open_drops_expired_entries_and_ignores_an_invalid_file() {
        let dir = tempfile::TempDir::new().unwrap();
        let file = dir.path().join("puts.json");
        let now = now_ms();
        let live = Persisted {
            expires: Some(now + 90_500),
            ..entry("ns.live", None)
        };
        let dead = Persisted {
            expires: Some(now - 1),
            ..entry("ns.dead", None)
        };
        std::fs::write(&file, serde_json::to_vec(&[&live, &dead]).unwrap()).unwrap();
        let (_, entries) = PutStore::open(file.clone());
        assert_eq!(entries, vec![live.clone()]);
        assert_eq!(live.remaining_secs(now), Some(Some(91)));

        std::fs::write(&file, b"{not json").unwrap();
        let (store, entries) = PutStore::open(file.clone());
        assert!(entries.is_empty());
        store.record("ns", None, Some(entry("ns", None)));
        assert_eq!(read(&file), vec![entry("ns", None)]);
    }
    /// An equal persisted put does not rewrite the file; one whose expiry
    /// moved does, so a restart replays the right ttl.
    #[test]
    fn an_equal_record_rewrites_only_a_moved_expiry() {
        let dir = tempfile::TempDir::new().unwrap();
        let file = dir.path().join("puts.json");
        let (store, _) = PutStore::open(file.clone());
        store.record("ns.a", None, Some(entry("ns.a", None)));
        std::fs::remove_file(&file).unwrap();
        store.record("ns.a", None, Some(entry("ns.a", None)));
        assert!(!file.exists(), "nothing changed, nothing written");
        let moved = Persisted {
            expires: Some(now_ms() + 5000),
            ..entry("ns.a", None)
        };
        store.record("ns.a", None, Some(moved.clone()));
        assert_eq!(read(&file), vec![moved]);
        let other = Persisted {
            data: serde_json::json!(2),
            ..entry("ns.a", None)
        };
        store.record("ns.a", None, Some(other.clone()));
        assert_eq!(read(&file), vec![other]);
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
}
