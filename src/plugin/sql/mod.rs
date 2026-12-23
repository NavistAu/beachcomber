//! Built-in read-only SQL plugin (`_.sql(dsn, query, params?, opts?)`).
//!
//! Supports SQLite (`sql-sqlite`), Postgres (`sql-postgres`), and
//! MySQL/MariaDB (`sql-mysql`), all enabled by default behind Cargo features.
//!
//! Safety guarantees:
//! - Strictly read-only at the driver/transaction level:
//!   - SQLite: `SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = ON`
//!   - Postgres: `BEGIN READ ONLY` transaction
//!   - MySQL / MariaDB: `START TRANSACTION READ ONLY` transaction
//! - Native parameterized queries (`?` placeholders normalized across drivers,
//!   rewritten to `$1, $2, ...` for Postgres outside literals and comments).
//! - Short connect (`2s`) and query (`3s`, configurable up to `30s`) timeouts.
//! - Hard row cap (`500`, configurable up to `5000`) and BLOB size cap (`64 KiB`).
//! - Credentials in DSNs are redacted from every error string.

use base64::Engine as _;
use serde_json::{Map as JsonMap, Value as Json};
use std::time::Duration;

/// Default TCP/connection timeout for network SQL drivers.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// Default per-query execution timeout.
pub const DEFAULT_QUERY_TIMEOUT: Duration = Duration::from_secs(3);
/// Maximum allowed per-query timeout override.
pub const MAX_QUERY_TIMEOUT: Duration = Duration::from_secs(30);
/// Default maximum number of rows returned by a single `_.sql()` call.
pub const DEFAULT_MAX_ROWS: usize = 500;
/// Hard ceiling for `opts.max_rows`.
pub const HARD_MAX_ROWS: usize = 5_000;
/// Maximum byte length of a single binary (`BLOB` / `bytea`) cell before refusal.
pub const MAX_BLOB_BYTES: usize = 64 * 1024;
/// Idle connection eviction window for pooled connections.
#[cfg(any(feature = "sql-postgres", feature = "sql-mysql"))]
const IDLE_EVICT: Duration = Duration::from_secs(60);

/// Per-call execution options for `_.sql()`.
#[derive(Debug, Clone, Copy)]
pub struct SqlOptions {
    pub timeout: Duration,
    pub max_rows: usize,
}

impl Default for SqlOptions {
    fn default() -> Self {
        Self {
            timeout: DEFAULT_QUERY_TIMEOUT,
            max_rows: DEFAULT_MAX_ROWS,
        }
    }
}

impl SqlOptions {
    /// Clamp caller-supplied overrides to daemon safety ceilings.
    pub fn clamped(timeout: Option<Duration>, max_rows: Option<usize>) -> Self {
        let timeout = timeout
            .unwrap_or(DEFAULT_QUERY_TIMEOUT)
            .clamp(Duration::from_millis(50), MAX_QUERY_TIMEOUT);
        let max_rows = max_rows.unwrap_or(DEFAULT_MAX_ROWS).clamp(1, HARD_MAX_ROWS);
        Self { timeout, max_rows }
    }
}

/// Execute a strictly read-only parameterized SQL query against `dsn`.
pub fn execute_sql(
    dsn: &str,
    query: &str,
    params: &[Json],
    opts: SqlOptions,
    home: Option<&str>,
) -> Result<Vec<Json>, String> {
    execute_sql_with_stores(dsn, query, params, opts, home, None)
}

/// Resolver mapping a persist store name (from `store:<name>`) to its SQLite file path.
pub type StorePathResolver<'a> = &'a dyn Fn(&str) -> Option<std::path::PathBuf>;

/// Execute a strictly read-only parameterized SQL query against `dsn`,
/// optionally resolving `"store:<name>"` aliases via `resolve_store` to the
/// named persist store's SQLite file path.
pub fn execute_sql_with_stores(
    dsn: &str,
    query: &str,
    params: &[Json],
    opts: SqlOptions,
    home: Option<&str>,
    resolve_store: Option<StorePathResolver<'_>>,
) -> Result<Vec<Json>, String> {
    let trimmed = dsn.trim();
    if trimmed.is_empty() {
        return Err("sql(): dsn must not be empty".to_string());
    }
    if query.trim().is_empty() {
        return Err("sql(): query must not be empty".to_string());
    }

    let result = if let Some(store_name) = trimmed.strip_prefix("store:") {
        let store_name = store_name.trim();
        if store_name.is_empty() {
            Err("store: DSN must name a persist store (e.g. store:history)".to_string())
        } else if let Some(path) = resolve_store.and_then(|f| f(store_name)) {
            #[cfg(feature = "sql-sqlite")]
            {
                let path_str = path.to_string_lossy();
                run_sqlite(&path_str, query, params, opts, home)
            }
            #[cfg(not(feature = "sql-sqlite"))]
            {
                let _ = (path, home);
                Err("sqlite support is not compiled in (enable feature `sql-sqlite`)".to_string())
            }
        } else {
            Err(format!("unknown persist store '{store_name}'"))
        }
    } else if let Some(path) = strip_sqlite_scheme(trimmed) {
        #[cfg(feature = "sql-sqlite")]
        {
            run_sqlite(path, query, params, opts, home)
        }
        #[cfg(not(feature = "sql-sqlite"))]
        {
            let _ = (path, home);
            Err("sqlite support is not compiled in (enable feature `sql-sqlite`)".to_string())
        }
    } else if trimmed.starts_with("postgres://") || trimmed.starts_with("postgresql://") {
        #[cfg(feature = "sql-postgres")]
        {
            run_postgres(trimmed, query, params, opts)
        }
        #[cfg(not(feature = "sql-postgres"))]
        {
            Err("postgres support is not compiled in (enable feature `sql-postgres`)".to_string())
        }
    } else if trimmed.starts_with("mysql://") || trimmed.starts_with("mariadb://") {
        #[cfg(feature = "sql-mysql")]
        {
            run_mysql(trimmed, query, params, opts)
        }
        #[cfg(not(feature = "sql-mysql"))]
        {
            Err("mysql support is not compiled in (enable feature `sql-mysql`)".to_string())
        }
    } else {
        let scheme = trimmed.split("://").next().unwrap_or(trimmed);
        Err(format!(
            "unsupported SQL DSN scheme '{scheme}' (expected sqlite://, postgres://, or mysql://)"
        ))
    };

    result.map_err(|e| format!("sql(): {}", scrub_dsn_credentials(trimmed, &e)))
}

fn strip_sqlite_scheme(dsn: &str) -> Option<&str> {
    dsn.strip_prefix("sqlite://")
        .or_else(|| dsn.strip_prefix("sqlite:"))
}

/// Redact credentials in a DSN (`scheme://user:pass@host` -> `scheme://user:[REDACTED]@host`)
/// and scrub any password substring extracted from `dsn` out of `message`.
pub fn scrub_dsn_credentials(dsn: &str, message: &str) -> String {
    let mut out = message.to_string();
    if let Some(pw) = extract_dsn_password(dsn)
        && !pw.is_empty()
    {
        out = out.replace(&pw, "[REDACTED]");
    }
    if out.contains(dsn) {
        out = out.replace(dsn, &redact_dsn(dsn));
    }
    out
}

/// Mask the password portion of a URI DSN if present.
pub fn redact_dsn(dsn: &str) -> String {
    let Some((scheme, rest)) = dsn.split_once("://") else {
        return dsn.to_string();
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, suffix) = rest.split_at(authority_end);
    let Some((userinfo, host)) = authority.rsplit_once('@') else {
        return dsn.to_string();
    };
    let redacted_user = match userinfo.split_once(':') {
        Some((user, _)) => format!("{user}:[REDACTED]"),
        None => "[REDACTED]".to_string(),
    };
    format!("{scheme}://{redacted_user}@{host}{suffix}")
}

fn extract_dsn_password(dsn: &str) -> Option<String> {
    let (_, rest) = dsn.split_once("://")?;
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let (userinfo, _) = authority.rsplit_once('@')?;
    let (_, pass) = userinfo.split_once(':')?;
    Some(pass.to_string())
}

/// Rewrite `?` positional placeholders to Postgres `$1, $2, ...` placeholders,
/// skipping single-quoted literals, double-quoted identifiers, dollar-quoted
/// literals (`$$...$$` / `$tag$...$tag$`), `--` line comments, and `/* ... */`
/// block comments (including nested block comments).
pub fn rewrite_qmark_to_dollar(sql: &str) -> String {
    let bytes = sql.as_bytes();
    let mut out = String::with_capacity(sql.len() + 16);
    let mut i = 0;
    let mut param_idx = 0usize;

    while i < bytes.len() {
        match bytes[i] {
            // Single-quoted string literal ('...' with '' escape).
            b'\'' => {
                out.push('\'');
                i += 1;
                while i < bytes.len() {
                    let ch = sql[i..].chars().next().unwrap();
                    out.push(ch);
                    i += ch.len_utf8();
                    if ch == '\'' {
                        if i < bytes.len() && bytes[i] == b'\'' {
                            out.push('\'');
                            i += 1;
                        } else {
                            break;
                        }
                    }
                }
            }
            // Double-quoted identifier ("..." with "" escape).
            b'"' => {
                out.push('"');
                i += 1;
                while i < bytes.len() {
                    let ch = sql[i..].chars().next().unwrap();
                    out.push(ch);
                    i += ch.len_utf8();
                    if ch == '"' {
                        if i < bytes.len() && bytes[i] == b'"' {
                            out.push('"');
                            i += 1;
                        } else {
                            break;
                        }
                    }
                }
            }
            // Line comment: -- ... \n
            b'-' if i + 1 < bytes.len() && bytes[i + 1] == b'-' => {
                while i < bytes.len() {
                    let ch = sql[i..].chars().next().unwrap();
                    out.push(ch);
                    i += ch.len_utf8();
                    if ch == '\n' {
                        break;
                    }
                }
            }
            // Block comment: /* ... */ (supports nesting as in Postgres).
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'*' => {
                out.push_str("/*");
                i += 2;
                let mut depth = 1usize;
                while i < bytes.len() && depth > 0 {
                    if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                        out.push_str("/*");
                        i += 2;
                        depth += 1;
                    } else if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                        out.push_str("*/");
                        i += 2;
                        depth -= 1;
                    } else {
                        let ch = sql[i..].chars().next().unwrap();
                        out.push(ch);
                        i += ch.len_utf8();
                    }
                }
            }
            // Dollar-quoted literal: $tag$...$tag$
            b'$' => {
                if let Some(tag_end) = parse_dollar_tag(&sql[i..]) {
                    let tag = &sql[i..i + tag_end];
                    out.push_str(tag);
                    i += tag_end;
                    if let Some(close_rel) = sql[i..].find(tag) {
                        out.push_str(&sql[i..i + close_rel + tag.len()]);
                        i += close_rel + tag.len();
                    } else {
                        out.push_str(&sql[i..]);
                        i = bytes.len();
                    }
                } else {
                    out.push('$');
                    i += 1;
                }
            }
            // Positional placeholder.
            b'?' => {
                param_idx += 1;
                out.push('$');
                out.push_str(&param_idx.to_string());
                i += 1;
            }
            _ => {
                let ch = sql[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }

    out
}

/// If `s` begins with a valid Postgres dollar-quote tag (`$$` or `$ident$`),
/// return its byte length including both `$` delimiters.
fn parse_dollar_tag(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.first() != Some(&b'$') {
        return None;
    }
    let mut j = 1;
    while j < bytes.len() {
        let b = bytes[j];
        if b == b'$' {
            return Some(j + 1);
        }
        if j == 1 {
            if !(b.is_ascii_alphabetic() || b == b'_') {
                return None;
            }
        } else if !(b.is_ascii_alphanumeric() || b == b'_') {
            return None;
        }
        j += 1;
    }
    None
}

fn encode_blob(bytes: &[u8]) -> Result<Json, String> {
    if bytes.len() > MAX_BLOB_BYTES {
        return Err(format!(
            "binary column exceeds {MAX_BLOB_BYTES}-byte safety limit ({} bytes)",
            bytes.len()
        ));
    }
    Ok(Json::String(
        base64::engine::general_purpose::STANDARD.encode(bytes),
    ))
}

// ── SQLite driver ───────────────────────────────────────────────────────────

#[cfg(feature = "sql-sqlite")]
fn run_sqlite(
    raw_path: &str,
    query: &str,
    params: &[Json],
    opts: SqlOptions,
    home: Option<&str>,
) -> Result<Vec<Json>, String> {
    use rusqlite::types::{Value as SqliteValue, ValueRef};
    use rusqlite::{Connection, OpenFlags};

    let path = libbeachcomber::path::expand_tilde(raw_path, home)
        .map_err(|e| format!("invalid sqlite path: {e}"))?;
    let conn = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("failed to open sqlite database: {e}"))?;

    conn.busy_timeout(opts.timeout)
        .map_err(|e| format!("failed to set sqlite busy_timeout: {e}"))?;
    conn.pragma_update(None, "query_only", "ON")
        .map_err(|e| format!("failed to enforce sqlite query_only: {e}"))?;

    let mut stmt = conn
        .prepare(query)
        .map_err(|e| format!("sqlite prepare failed: {e}"))?;
    if !stmt.readonly() {
        return Err("write or DDL statements are not permitted (read-only)".to_string());
    }

    let col_names: Vec<String> = stmt.column_names().map(|s| s.to_string()).collect();
    let bind_vals: Vec<SqliteValue> = params
        .iter()
        .map(|v| match v {
            Json::Null => SqliteValue::Null,
            Json::Bool(b) => SqliteValue::Integer(if *b { 1 } else { 0 }),
            Json::Number(n) => {
                if let Some(i) = n.as_i64() {
                    SqliteValue::Integer(i)
                } else if let Some(f) = n.as_f64() {
                    SqliteValue::Real(f)
                } else {
                    SqliteValue::Text(n.to_string())
                }
            }
            Json::String(s) => SqliteValue::Text(s.clone()),
            other => SqliteValue::Text(other.to_string()),
        })
        .collect();

    let mut rows = stmt
        .query(rusqlite::params_from_iter(bind_vals.iter()))
        .map_err(|e| format!("sqlite query failed: {e}"))?;

    let mut out = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|e| format!("sqlite row fetch failed: {e}"))?
    {
        if out.len() >= opts.max_rows {
            return Err(format!(
                "query exceeded max_rows limit of {} (override with opts.max_rows)",
                opts.max_rows
            ));
        }
        let mut obj = JsonMap::with_capacity(col_names.len());
        for (idx, name) in col_names.iter().enumerate() {
            let val = match row
                .get_ref(idx)
                .map_err(|e| format!("sqlite column '{name}': {e}"))?
            {
                ValueRef::Null => Json::Null,
                ValueRef::Integer(i) => Json::from(i),
                ValueRef::Real(f) => serde_json::Number::from_f64(f)
                    .map(Json::Number)
                    .unwrap_or(Json::Null),
                ValueRef::Text(t) => Json::String(String::from_utf8_lossy(t).into_owned()),
                ValueRef::Blob(b) => encode_blob(b)?,
            };
            obj.insert(name.clone(), val);
        }
        out.push(Json::Object(obj));
    }

    Ok(out)
}

// ── Shared lazy Tokio runtime for network SQL drivers ───────────────────────

#[cfg(any(feature = "sql-postgres", feature = "sql-mysql"))]
fn sql_runtime() -> &'static tokio::runtime::Runtime {
    static RT: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("comb-sql")
            .enable_all()
            .build()
            .expect("failed to build comb-sql runtime")
    })
}

// ── Postgres driver ─────────────────────────────────────────────────────────

#[cfg(feature = "sql-postgres")]
fn run_postgres(
    dsn: &str,
    query: &str,
    params: &[Json],
    opts: SqlOptions,
) -> Result<Vec<Json>, String> {
    let rewritten = rewrite_qmark_to_dollar(query);
    sql_runtime().block_on(run_postgres_async(dsn, &rewritten, params, opts))
}

#[cfg(feature = "sql-postgres")]
mod pg_pool {
    use super::IDLE_EVICT;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::Instant;
    use tokio::sync::Mutex as AsyncMutex;

    pub(super) struct PgEntry {
        pub(super) client: Arc<AsyncMutex<tokio_postgres::Client>>,
        pub(super) last_used: Instant,
    }

    pub(super) fn cache() -> &'static Mutex<HashMap<String, PgEntry>> {
        static POOL: OnceLock<Mutex<HashMap<String, PgEntry>>> = OnceLock::new();
        POOL.get_or_init(|| Mutex::new(HashMap::new()))
    }

    pub(super) fn get_live(dsn: &str) -> Option<Arc<AsyncMutex<tokio_postgres::Client>>> {
        let mut map = cache().lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, v| v.last_used.elapsed() < IDLE_EVICT);
        let entry = map.get_mut(dsn)?;
        entry.last_used = Instant::now();
        Some(entry.client.clone())
    }

    pub(super) fn put(dsn: &str, client: Arc<AsyncMutex<tokio_postgres::Client>>) {
        let mut map = cache().lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, v| v.last_used.elapsed() < IDLE_EVICT);
        map.insert(
            dsn.to_string(),
            PgEntry {
                client,
                last_used: Instant::now(),
            },
        );
    }

    pub(super) fn evict(dsn: &str) {
        let mut map = cache().lock().unwrap_or_else(|e| e.into_inner());
        map.remove(dsn);
    }
}

#[cfg(feature = "sql-postgres")]
async fn pg_connect(dsn: &str) -> Result<tokio_postgres::Client, String> {
    let use_no_tls = dsn.contains("sslmode=disable");
    if use_no_tls {
        let (client, conn) = tokio::time::timeout(
            DEFAULT_CONNECT_TIMEOUT,
            tokio_postgres::connect(dsn, tokio_postgres::NoTls),
        )
        .await
        .map_err(|_| "postgres connect timed out".to_string())?
        .map_err(|e| format!("postgres connect failed: {e}"))?;
        tokio::spawn(async move {
            let _ = conn.await;
        });
        Ok(client)
    } else {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        // Keep `ring` to avoid pulling in `aws-lc-rs`'s C/CMake build dependency.
        #[allow(deprecated)]
        let provider = std::sync::Arc::new(rustls::crypto::ring::default_provider());
        let tls_cfg = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("postgres tls config failed: {e}"))?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let tls = tokio_postgres_rustls::MakeRustlsConnect::new(tls_cfg);
        let (client, conn) =
            tokio::time::timeout(DEFAULT_CONNECT_TIMEOUT, tokio_postgres::connect(dsn, tls))
                .await
                .map_err(|_| "postgres connect timed out".to_string())?
                .map_err(|e| format!("postgres connect failed: {e}"))?;
        tokio::spawn(async move {
            let _ = conn.await;
        });
        Ok(client)
    }
}

#[cfg(feature = "sql-postgres")]
async fn run_postgres_async(
    dsn: &str,
    query: &str,
    params: &[Json],
    opts: SqlOptions,
) -> Result<Vec<Json>, String> {
    use tokio::sync::Mutex as AsyncMutex;

    let client_arc = match pg_pool::get_live(dsn) {
        Some(c) => c,
        None => {
            let client = pg_connect(dsn).await?;
            let arc = std::sync::Arc::new(AsyncMutex::new(client));
            pg_pool::put(dsn, arc.clone());
            arc
        }
    };

    let client = client_arc.lock().await;
    if client.is_closed() {
        drop(client);
        pg_pool::evict(dsn);
        let fresh = pg_connect(dsn).await?;
        let arc = std::sync::Arc::new(AsyncMutex::new(fresh));
        pg_pool::put(dsn, arc.clone());
        return run_postgres_on_client(arc, query, params, opts).await;
    }
    drop(client);
    let res = run_postgres_on_client(client_arc, query, params, opts).await;
    if res.is_err() {
        // Evict potentially broken connection on transport error.
        let still_closed = pg_pool::get_live(dsn)
            .map(|c| c.try_lock().map(|g| g.is_closed()).unwrap_or(false))
            .unwrap_or(false);
        if still_closed {
            pg_pool::evict(dsn);
        }
    }
    res
}

#[cfg(feature = "sql-postgres")]
async fn run_postgres_on_client(
    client_arc: std::sync::Arc<tokio::sync::Mutex<tokio_postgres::Client>>,
    query: &str,
    params: &[Json],
    opts: SqlOptions,
) -> Result<Vec<Json>, String> {
    use tokio_postgres::types::ToSql;

    let mut client = client_arc.lock().await;
    let fut = async {
        let tx = client
            .build_transaction()
            .read_only(true)
            .start()
            .await
            .map_err(|e| format!("postgres BEGIN READ ONLY failed: {e}"))?;

        enum PgParam {
            Null,
            Bool(bool),
            Int(i64),
            Float(f64),
            Text(String),
        }
        let owned: Vec<PgParam> = params
            .iter()
            .map(|v| match v {
                Json::Null => PgParam::Null,
                Json::Bool(b) => PgParam::Bool(*b),
                Json::Number(n) => {
                    if let Some(i) = n.as_i64() {
                        PgParam::Int(i)
                    } else if let Some(f) = n.as_f64() {
                        PgParam::Float(f)
                    } else {
                        PgParam::Text(n.to_string())
                    }
                }
                Json::String(s) => PgParam::Text(s.clone()),
                other => PgParam::Text(other.to_string()),
            })
            .collect();

        let null_opt: Option<String> = None;
        let param_refs: Vec<&(dyn ToSql + Sync)> = owned
            .iter()
            .map(|p| -> &(dyn ToSql + Sync) {
                match p {
                    PgParam::Null => &null_opt,
                    PgParam::Bool(b) => b,
                    PgParam::Int(i) => i,
                    PgParam::Float(f) => f,
                    PgParam::Text(s) => s,
                }
            })
            .collect();

        let rows = tx
            .query(query, &param_refs)
            .await
            .map_err(|e| format!("postgres query failed: {e}"))?;

        if rows.len() > opts.max_rows {
            let _ = tx.rollback().await;
            return Err(format!(
                "query exceeded max_rows limit of {} (override with opts.max_rows)",
                opts.max_rows
            ));
        }

        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            let mut obj = JsonMap::with_capacity(row.len());
            for (idx, col) in row.columns().iter().enumerate() {
                let val = pg_cell_to_json(row, idx, col.type_())?;
                obj.insert(col.name().to_string(), val);
            }
            out.push(Json::Object(obj));
        }
        let _ = tx.rollback().await;
        Ok(out)
    };

    tokio::time::timeout(opts.timeout, fut)
        .await
        .map_err(|_| format!("postgres query timed out after {:?}", opts.timeout))?
}

#[cfg(feature = "sql-postgres")]
fn pg_cell_to_json(
    row: &tokio_postgres::Row,
    idx: usize,
    ty: &tokio_postgres::types::Type,
) -> Result<Json, String> {
    use tokio_postgres::types::Type;

    Ok(match *ty {
        Type::BOOL => match row.try_get::<_, Option<bool>>(idx) {
            Ok(Some(v)) => Json::Bool(v),
            Ok(None) => Json::Null,
            Err(e) => return Err(format!("postgres column decode: {e}")),
        },
        Type::INT2 => match row.try_get::<_, Option<i16>>(idx) {
            Ok(Some(v)) => Json::from(v),
            Ok(None) => Json::Null,
            Err(e) => return Err(format!("postgres column decode: {e}")),
        },
        Type::INT4 => match row.try_get::<_, Option<i32>>(idx) {
            Ok(Some(v)) => Json::from(v),
            Ok(None) => Json::Null,
            Err(e) => return Err(format!("postgres column decode: {e}")),
        },
        Type::INT8 => match row.try_get::<_, Option<i64>>(idx) {
            Ok(Some(v)) => Json::from(v),
            Ok(None) => Json::Null,
            Err(e) => return Err(format!("postgres column decode: {e}")),
        },
        Type::FLOAT4 => match row.try_get::<_, Option<f32>>(idx) {
            Ok(Some(v)) => serde_json::Number::from_f64(f64::from(v))
                .map(Json::Number)
                .unwrap_or(Json::Null),
            Ok(None) => Json::Null,
            Err(e) => return Err(format!("postgres column decode: {e}")),
        },
        Type::FLOAT8 => match row.try_get::<_, Option<f64>>(idx) {
            Ok(Some(v)) => serde_json::Number::from_f64(v)
                .map(Json::Number)
                .unwrap_or(Json::Null),
            Ok(None) => Json::Null,
            Err(e) => return Err(format!("postgres column decode: {e}")),
        },
        Type::BYTEA => match row.try_get::<_, Option<Vec<u8>>>(idx) {
            Ok(Some(b)) => encode_blob(&b)?,
            Ok(None) => Json::Null,
            Err(e) => return Err(format!("postgres column decode: {e}")),
        },
        _ => match row.try_get::<_, Option<String>>(idx) {
            Ok(Some(s)) => {
                if *ty == Type::JSON || *ty == Type::JSONB {
                    serde_json::from_str(&s).unwrap_or(Json::String(s))
                } else {
                    Json::String(s)
                }
            }
            Ok(None) => Json::Null,
            Err(_) => Json::Null,
        },
    })
}

// ── MySQL / MariaDB driver ──────────────────────────────────────────────────

#[cfg(feature = "sql-mysql")]
fn run_mysql(
    dsn: &str,
    query: &str,
    params: &[Json],
    opts: SqlOptions,
) -> Result<Vec<Json>, String> {
    let normalized = if let Some(rest) = dsn.strip_prefix("mariadb://") {
        format!("mysql://{rest}")
    } else {
        dsn.to_string()
    };
    sql_runtime().block_on(run_mysql_async(&normalized, query, params, opts))
}

#[cfg(feature = "sql-mysql")]
mod mysql_pool {
    use super::IDLE_EVICT;
    use mysql_async::{Opts, OptsBuilder, Pool, PoolConstraints, PoolOpts};
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    use std::time::Instant;

    fn cache() -> &'static Mutex<HashMap<String, (Pool, Instant)>> {
        static POOL: OnceLock<Mutex<HashMap<String, (Pool, Instant)>>> = OnceLock::new();
        POOL.get_or_init(|| Mutex::new(HashMap::new()))
    }

    pub(super) fn get_or_create(dsn: &str) -> Result<Pool, String> {
        let mut map = cache().lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, (_, last)| last.elapsed() < IDLE_EVICT);
        if let Some((pool, last)) = map.get_mut(dsn) {
            *last = Instant::now();
            return Ok(pool.clone());
        }
        let base = Opts::from_url(dsn).map_err(|e| format!("invalid mysql DSN: {e}"))?;
        let pool_opts = PoolOpts::new()
            .with_constraints(PoolConstraints::new(0, 2).expect("valid constraints"))
            .with_inactive_connection_ttl(IDLE_EVICT);
        let builder = OptsBuilder::from_opts(base).pool_opts(pool_opts);
        let pool = Pool::new(builder);
        map.insert(dsn.to_string(), (pool.clone(), Instant::now()));
        Ok(pool)
    }
}

#[cfg(feature = "sql-mysql")]
async fn run_mysql_async(
    dsn: &str,
    query: &str,
    params: &[Json],
    opts: SqlOptions,
) -> Result<Vec<Json>, String> {
    use mysql_async::prelude::Queryable;
    use mysql_async::{Params, Row, Value as MyVal};

    let pool = mysql_pool::get_or_create(dsn)?;
    let mut conn = tokio::time::timeout(DEFAULT_CONNECT_TIMEOUT, pool.get_conn())
        .await
        .map_err(|_| "mysql connect timed out".to_string())?
        .map_err(|e| format!("mysql connect failed: {e}"))?;

    let bind_vals: Vec<MyVal> = params
        .iter()
        .map(|v| match v {
            Json::Null => MyVal::NULL,
            Json::Bool(b) => MyVal::Int(if *b { 1 } else { 0 }),
            Json::Number(n) => {
                if let Some(i) = n.as_i64() {
                    MyVal::Int(i)
                } else if let Some(u) = n.as_u64() {
                    MyVal::UInt(u)
                } else if let Some(f) = n.as_f64() {
                    MyVal::Double(f)
                } else {
                    MyVal::Bytes(n.to_string().into_bytes())
                }
            }
            Json::String(s) => MyVal::Bytes(s.as_bytes().to_vec()),
            other => MyVal::Bytes(other.to_string().into_bytes()),
        })
        .collect();

    let fut = async {
        conn.query_drop("START TRANSACTION READ ONLY")
            .await
            .map_err(|e| format!("mysql START TRANSACTION READ ONLY failed: {e}"))?;

        let rows: Vec<Row> = match conn.exec(query, Params::Positional(bind_vals)).await {
            Ok(rows) => rows,
            Err(e) => {
                let _ = conn.query_drop("ROLLBACK").await;
                return Err(format!("mysql query failed: {e}"));
            }
        };

        if rows.len() > opts.max_rows {
            let _ = conn.query_drop("ROLLBACK").await;
            return Err(format!(
                "query exceeded max_rows limit of {} (override with opts.max_rows)",
                opts.max_rows
            ));
        }

        let mut out = Vec::with_capacity(rows.len());
        for mut row in rows {
            let cols = row.columns_ref().to_vec();
            let mut obj = JsonMap::with_capacity(cols.len());
            for (idx, col) in cols.iter().enumerate() {
                let val = match row.take::<MyVal, _>(idx).unwrap_or(MyVal::NULL) {
                    MyVal::NULL => Json::Null,
                    MyVal::Int(i) => Json::from(i),
                    MyVal::UInt(u) => Json::from(u),
                    MyVal::Float(f) => serde_json::Number::from_f64(f64::from(f))
                        .map(Json::Number)
                        .unwrap_or(Json::Null),
                    MyVal::Double(d) => serde_json::Number::from_f64(d)
                        .map(Json::Number)
                        .unwrap_or(Json::Null),
                    MyVal::Bytes(b) => match String::from_utf8(b) {
                        Ok(s) => Json::String(s),
                        Err(e) => encode_blob(&e.into_bytes())?,
                    },
                    MyVal::Date(y, m, d, h, min, s, us) => {
                        if h == 0 && min == 0 && s == 0 && us == 0 {
                            Json::String(format!("{y:04}-{m:02}-{d:02}"))
                        } else {
                            Json::String(format!("{y:04}-{m:02}-{d:02}T{h:02}:{min:02}:{s:02}"))
                        }
                    }
                    MyVal::Time(neg, days, h, min, s, _) => {
                        let sign = if neg { "-" } else { "" };
                        let total_h = u64::from(days) * 24 + u64::from(h);
                        Json::String(format!("{sign}{total_h:02}:{min:02}:{s:02}"))
                    }
                };
                obj.insert(col.name_str().into_owned(), val);
            }
            out.push(Json::Object(obj));
        }
        let _ = conn.query_drop("ROLLBACK").await;
        Ok(out)
    };

    tokio::time::timeout(opts.timeout, fut)
        .await
        .map_err(|_| format!("mysql query timed out after {:?}", opts.timeout))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_qmark_placeholders_skipping_literals_and_comments() {
        let sql = "SELECT 'what?', \"col?\", $$a?b$$, $tag$c?d$tag$ -- ?\n/* ? /* ? */ */ FROM t WHERE a = ? AND b = ?";
        let got = rewrite_qmark_to_dollar(sql);
        assert_eq!(
            got,
            "SELECT 'what?', \"col?\", $$a?b$$, $tag$c?d$tag$ -- ?\n/* ? /* ? */ */ FROM t WHERE a = $1 AND b = $2"
        );
    }

    #[test]
    fn redacts_dsn_credentials_from_errors() {
        let dsn = "postgres://alice:s3cr3t_pw!@db.internal:5432/prod?sslmode=require";
        assert_eq!(
            redact_dsn(dsn),
            "postgres://alice:[REDACTED]@db.internal:5432/prod?sslmode=require"
        );
        let msg = format!("connect failed for {dsn}: bad password s3cr3t_pw!");
        let scrubbed = scrub_dsn_credentials(dsn, &msg);
        assert!(!scrubbed.contains("s3cr3t_pw!"), "{scrubbed}");
        assert!(scrubbed.contains("[REDACTED]"), "{scrubbed}");
    }

    #[cfg(feature = "sql-sqlite")]
    #[test]
    fn sqlite_runs_parameterized_readonly_queries_and_blocks_mutations() {
        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("jobs.db");
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE jobs (id INTEGER PRIMARY KEY, env TEXT, state TEXT, payload BLOB);
                 INSERT INTO jobs (env, state, payload) VALUES ('prod', 'pending', X'DEADBEEF');
                 INSERT INTO jobs (env, state, payload) VALUES ('prod', 'pending', NULL);
                 INSERT INTO jobs (env, state, payload) VALUES ('dev', 'failed', NULL);",
            )
            .unwrap();
        }
        let dsn = format!("sqlite://{}", db_path.display());

        // Parameterized SELECT works.
        let rows = execute_sql(
            &dsn,
            "SELECT state, count(*) AS n FROM jobs WHERE env = ? GROUP BY state",
            &[Json::String("prod".to_string())],
            SqlOptions::default(),
            None,
        )
        .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["state"], Json::String("pending".to_string()));
        assert_eq!(rows[0]["n"], Json::from(2));

        // BLOB column is base64-encoded.
        let blob_rows = execute_sql(
            &dsn,
            "SELECT payload FROM jobs WHERE payload IS NOT NULL",
            &[],
            SqlOptions::default(),
            None,
        )
        .unwrap();
        assert_eq!(
            blob_rows[0]["payload"],
            Json::String("3q2+7w==".to_string())
        );

        // Mutations are refused at the driver level.
        let err = execute_sql(
            &dsn,
            "DELETE FROM jobs WHERE env = ?",
            &[Json::String("prod".to_string())],
            SqlOptions::default(),
            None,
        )
        .unwrap_err();
        assert!(err.contains("read-only"), "{err}");

        // Row cap is enforced.
        let cap_err = execute_sql(
            &dsn,
            "SELECT id FROM jobs",
            &[],
            SqlOptions::clamped(None, Some(2)),
            None,
        )
        .unwrap_err();
        assert!(cap_err.contains("max_rows"), "{cap_err}");
    }

    #[cfg(feature = "sql-sqlite")]
    #[test]
    fn source_calls_sql_with_scoped_secret_dsn() {
        use crate::config::Config;
        use crate::provider::registry::ProviderRegistry;
        use std::collections::HashMap;

        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("metrics.db");
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE jobs (env TEXT, state TEXT);
                 INSERT INTO jobs VALUES ('prod', 'pending'), ('prod', 'pending'), ('dev', 'done');",
            )
            .unwrap();
        }
        let toml = r#"
[daemon.providers.jobs.sources.queue]
data = "{{ _.sql(_.secret('dsn'), 'SELECT count(*) AS n FROM jobs WHERE env = ?', ['prod'], {'max_rows': 10, 'timeout': '2s'}) }}"
result.pending = "{{ data[0].n }}"
"#;
        let config = Config::from_toml(toml);
        let vars = HashMap::from([
            ("HOME".to_string(), "/tmp".to_string()),
            (
                "COMB_SECRET_JOBS_DSN".to_string(),
                format!("sqlite://{}", db_path.display()),
            ),
        ]);
        let load = ProviderRegistry::load(&config, &vars);
        assert!(
            load.config.excised().is_empty(),
            "excised: {:?}",
            load.config.excised()
        );
        let src = load.registry.source("jobs", "queue").unwrap();
        let res = src.execute(None).unwrap();
        assert_eq!(
            res.fields.get("pending"),
            Some(&crate::provider::Value::Int(2))
        );
    }

    #[test]
    fn options_clamping_blob_limit_and_dsn_edge_cases() {
        let clamped_low = SqlOptions::clamped(Some(Duration::from_millis(1)), Some(0));
        assert_eq!(clamped_low.timeout, Duration::from_millis(50));
        assert_eq!(clamped_low.max_rows, 1);

        let clamped_high = SqlOptions::clamped(Some(Duration::from_secs(999)), Some(999_999));
        assert_eq!(clamped_high.timeout, MAX_QUERY_TIMEOUT);
        assert_eq!(clamped_high.max_rows, HARD_MAX_ROWS);

        assert_eq!(
            redact_dsn("postgres://host:5432/db"),
            "postgres://host:5432/db"
        );
        assert_eq!(
            redact_dsn("postgres://tokenonly@host:5432/db"),
            "postgres://[REDACTED]@host:5432/db"
        );

        let big = vec![0u8; MAX_BLOB_BYTES + 1];
        assert!(encode_blob(&big).unwrap_err().contains("safety limit"));

        assert_eq!(
            rewrite_qmark_to_dollar("SELECT 'it''s ?' AS \"a\"\"?\" WHERE x = ?"),
            "SELECT 'it''s ?' AS \"a\"\"?\" WHERE x = $1"
        );
        assert!(
            execute_sql(
                "oracle://host/db",
                "SELECT 1",
                &[],
                SqlOptions::default(),
                None
            )
            .unwrap_err()
            .contains("unsupported SQL DSN scheme")
        );
    }
}
