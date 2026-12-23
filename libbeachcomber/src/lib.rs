//! # libbeachcomber
//!
//! A lightweight, synchronous client for the beachcomber (`comb`) shell state daemon.
//!
//! ```rust,no_run
//! use libbeachcomber::Client;
//!
//! let client = Client::new();
//! // What `comb get git.branch` prints in that directory; `Ok(None)` is a miss.
//! match client.get("git.branch", Some("/path/to/repo")) {
//!     Ok(Some(branch)) => println!("branch: {branch}"),
//!     Ok(None) => println!("nothing there"),
//!     Err(e) => println!("error: {}", e),
//! }
//! ```

pub mod acl;
pub mod duration;
pub mod engine;
pub mod env;
pub mod eval;
pub mod fs;
pub mod io;
// `_.exec()` spawn engine, backing the `_.exec()` jinja function registered in
// `engine::engine_env`.
mod exec;
pub mod key;
mod lazy;
pub mod library;
pub mod merge;
pub mod path;
pub mod proc;
pub mod protocol;
pub mod render;
pub mod resolve;
pub mod socket;
pub mod spawn;
pub mod term;
pub mod theme;
pub mod toml_text;
pub mod validity;
pub mod virtual_fields;
pub mod watch;

/// This crate's build identity, derived by `build.rs` from `CARGO_PKG_VERSION`
/// plus git sha/dirty state. Shares its derivation with the root crate's
/// `BEACHCOMBER_VERSION` (see `build-common/version.rs`) so the two always
/// report the same string.
pub const VERSION: &str = env!("BEACHCOMBER_VERSION");

pub use protocol::{
    CacheRow, DaemonEvent, DaemonHealth, EventKind, FailureSnapshot, FieldChange, HelloInfo,
    HistoryEntry, IntrospectSubject, ReaperStatus, RowKind, Verdict, Wait,
};
use protocol::{Request, Response};

use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Connect to a Unix socket, retrying for up to [`DEFAULT_CONNECT_TIMEOUT`]
/// on the schedule [`connect_with_retry_for`] describes.
///
/// Retries on `ConnectionRefused` and `NotFound` only — other errors surface
/// immediately. Intended to cover the brief restart window when the old daemon
/// has shut down and the new one hasn't bound yet.
pub fn connect_with_retry(path: &Path) -> std::io::Result<UnixStream> {
    connect_with_retry_for(path, DEFAULT_CONNECT_TIMEOUT)
}

/// Total time [`connect_with_retry`] keeps trying before giving up.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_millis(1500);

/// Like [`connect_with_retry`], but keeps trying for up to `budget`. The
/// first retry waits 5ms and each later one doubles (5, 10, 20, 40, ... ms,
/// the last clipped to the budget), so a daemon that binds early is reached
/// within milliseconds while a restart window as long as `budget` is still
/// covered. A zero budget is a single attempt.
pub fn connect_with_retry_for(path: &Path, budget: Duration) -> std::io::Result<UnixStream> {
    let deadline = Instant::now() + budget;
    let mut delay = Duration::from_millis(5);
    loop {
        match UnixStream::connect(path) {
            Ok(s) => {
                use std::os::unix::io::AsRawFd;
                crate::socket::verify_peer_uid(s.as_raw_fd())?;
                return Ok(s);
            }
            Err(e) => {
                if !matches!(
                    e.kind(),
                    std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
                ) {
                    return Err(e);
                }
                let now = Instant::now();
                if now >= deadline {
                    return Err(e);
                }
                std::thread::sleep(delay.min(deadline - now));
                delay *= 2;
            }
        }
    }
}

/// Parsed response data from a provider.
#[derive(Debug, Clone, PartialEq)]
pub struct CombData {
    value: serde_json::Value,
}

impl CombData {
    /// Create from a raw JSON value (useful for testing).
    pub fn from_json(value: serde_json::Value) -> Self {
        Self { value }
    }

    /// Get a string field. For single-field queries (e.g., "git.branch"),
    /// this returns the value directly. For full provider queries (e.g., "git"),
    /// access fields by name.
    pub fn get_str(&self, field: &str) -> Option<&str> {
        if let Some(obj) = self.value.as_object() {
            obj.get(field).and_then(|v| v.as_str())
        } else {
            self.value.as_str()
        }
    }

    pub fn get_bool(&self, field: &str) -> Option<bool> {
        if let Some(obj) = self.value.as_object() {
            obj.get(field).and_then(|v| v.as_bool())
        } else {
            self.value.as_bool()
        }
    }

    pub fn get_i64(&self, field: &str) -> Option<i64> {
        if let Some(obj) = self.value.as_object() {
            obj.get(field).and_then(|v| v.as_i64())
        } else {
            self.value.as_i64()
        }
    }

    pub fn get_f64(&self, field: &str) -> Option<f64> {
        if let Some(obj) = self.value.as_object() {
            obj.get(field).and_then(|v| v.as_f64())
        } else {
            self.value.as_f64()
        }
    }

    /// Get the raw serde_json::Value.
    pub fn as_value(&self) -> &serde_json::Value {
        &self.value
    }

    /// Get as raw text (for single-field queries like "git.branch").
    pub fn as_text(&self) -> Option<String> {
        match &self.value {
            serde_json::Value::String(s) => Some(s.clone()),
            serde_json::Value::Number(n) => Some(n.to_string()),
            serde_json::Value::Bool(b) => Some(b.to_string()),
            serde_json::Value::Null => None,
            other => Some(other.to_string()),
        }
    }
}

/// Reported when this client's build identity differs from the daemon's,
/// discovered via `hello` on the connection's first use. Not fatal — a
/// running older daemon is a normal state mid-upgrade — but callers can
/// check for it, and it is named in any op error on that connection
/// afterward (see `CombError::ServerError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionMismatch {
    /// This client's build identity (`VERSION`).
    pub ours: String,
    /// The daemon's reported `daemon_version`.
    pub theirs: String,
}

impl std::fmt::Display for VersionMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "client is {}, daemon is {}", self.ours, self.theirs)
    }
}

/// A `MAJOR.MINOR` version's major; `None` when it is not one.
fn major(version: &str) -> Option<u32> {
    version.split('.').next()?.parse().ok()
}

/// The daemon's `protocol_version`, when its major is not
/// [`protocol::PROTOCOL_VERSION`]'s (or it is not a version): a daemon this
/// client cannot talk to. A minor difference talks.
fn incompatible(hello: &HelloInfo) -> Option<String> {
    let theirs = major(&hello.protocol_version);
    (theirs.is_none() || theirs != major(protocol::PROTOCOL_VERSION))
        .then(|| hello.protocol_version.clone())
}

/// `request` as a daemon whose `hello` reported `protocol` reads it: one
/// before 2.2 (or unknown) refuses a memo's `render_ms`, an unknown field,
/// so it goes without. Versions compare as numbers, so `2.10` is after `2.2`.
fn for_daemon<'a>(request: &'a Request, protocol: Option<&str>) -> std::borrow::Cow<'a, Request> {
    // Parsed only for a memo that carries `render_ms`, the one field it gates.
    let takes_render_ms = || {
        protocol.and_then(|v| {
            let (major, minor) = v.split_once('.')?;
            Some((major.parse::<u32>().ok()?, minor.parse::<u32>().ok()?) >= (2, 2))
        }) == Some(true)
    };
    match request {
        Request::Memo {
            render_ms: Some(_), ..
        } if !takes_render_ms() => {
            let mut older = request.clone();
            if let Request::Memo { render_ms, .. } = &mut older {
                *render_ms = None;
            }
            std::borrow::Cow::Owned(older)
        }
        _ => std::borrow::Cow::Borrowed(request),
    }
}

/// The refusal of a daemon that speaks `theirs`.
fn refusal(theirs: &str) -> CombError {
    CombError::ProtocolMismatch {
        ours: protocol::PROTOCOL_VERSION.to_string(),
        theirs: theirs.to_string(),
    }
}

/// Compare a `hello` response against this build's identity.
fn detect_skew(hello: &HelloInfo) -> Option<VersionMismatch> {
    if hello.daemon_version == VERSION {
        None
    } else {
        Some(VersionMismatch {
            ours: VERSION.to_string(),
            theirs: hello.daemon_version.clone(),
        })
    }
}

/// Introspect response. Daemon subject is typed as DaemonHealth;
/// other subjects are returned as raw JSON pending per-subject typing
/// in later phases.
#[derive(Debug, Clone)]
pub enum IntrospectResponse {
    Daemon(DaemonHealth),
    Other(serde_json::Value),
}

/// A single event emitted by the daemon on a watched key.
#[derive(Debug, Clone)]
pub struct WatchEvent {
    pub data: Option<CombData>,
    pub age_ms: u64,
}

/// Streaming iterator over watch events. Each `next_event` call blocks
/// until the daemon emits the next change (or the connection closes).
///
/// The underlying connection is held open for the lifetime of this
/// stream; drop it to disconnect. The socket is non-blocking: a read is
/// [`read_ready`](Self::read_ready)'s, made after a `poll(2)` said there is
/// something to read, and frames are taken from what it buffered.
pub struct WatchStream {
    socket: UnixStream,
    /// Bytes read and not yet taken as frames. A frame that arrived split
    /// across two reads waits here for its newline — bytes, not a `String`,
    /// since a split can fall mid-UTF-8-codepoint and only a whole line is
    /// ever decoded — and several frames read at once are taken one by one.
    buffer: Vec<u8>,
    /// The daemon closed the connection, or a read failed: nothing more will
    /// be read. Frames already buffered are still taken first.
    closed: bool,
    /// Where to ask the daemon its version when it refuses a frame, so the
    /// refusal can name the skew as an op's does. `None` for a stream no
    /// client opened.
    skew_probe: Option<SkewProbe>,
}

/// What a [`WatchStream`] needs to ask the daemon for its version after the
/// fact: the stream is its connection's only user, so the probe takes a
/// connection of its own, on the failure path only.
struct SkewProbe {
    socket: PathBuf,
    connect_timeout: Duration,
    timeout: Duration,
}

impl SkewProbe {
    /// The skew a `hello` shows; unknown (`None`) when the probe fails.
    fn skew(&self) -> Option<VersionMismatch> {
        let stream = connect_with_retry_for(&self.socket, self.connect_timeout).ok()?;
        stream.set_read_timeout(Some(self.timeout)).ok()?;
        stream.set_write_timeout(Some(self.timeout)).ok()?;
        Conn {
            reader: BufReader::new(stream),
            timeout: self.timeout,
        }
        .skew()
    }
}

impl WatchStream {
    /// A stream over `socket`, made non-blocking. Nothing may touch the
    /// socket's options once the daemon can have answered and closed it
    /// (macOS refuses a socket option on a unix socket whose peer has gone),
    /// so this comes before the request is sent.
    fn new(socket: UnixStream, skew_probe: Option<SkewProbe>) -> std::io::Result<Self> {
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket,
            buffer: Vec::new(),
            closed: false,
            skew_probe,
        })
    }

    /// Read the next watch event, blocking until one arrives. Returns
    /// `Ok(None)` once the daemon has closed the connection and every frame
    /// it sent before closing has been read.
    pub fn next_event(&mut self) -> Result<Option<WatchEvent>, CombError> {
        loop {
            if let Some(frame) = self.take_frame() {
                return Self::parse_line(&frame?).map(Some).map_err(|e| match e {
                    // A refusal names the skew as every op's does.
                    CombError::ServerError(refusal) => CombError::ServerError(with_skew(
                        refusal,
                        self.skew_probe.as_ref().and_then(SkewProbe::skew).as_ref(),
                    )),
                    other => other,
                });
            }
            if self.closed {
                return Ok(None);
            }
            watch::wait_readable(&[self.socket.as_raw_fd()], None, None)?;
            self.read_ready();
        }
    }

    /// Parse one NDJSON watch-event line into a [`WatchEvent`]: what
    /// [`Self::next_event`] answers, and what the fan-in
    /// ([`crate::watch::ResolvedWatch`]) reads a frame it took with.
    pub fn parse_line(line: &str) -> Result<WatchEvent, CombError> {
        let resp = envelope(line, None)?;
        Ok(WatchEvent {
            data: resp.data.map(CombData::from_json),
            age_ms: resp.age_ms.unwrap_or(0) as u64,
        })
    }

    /// Send the one request the connection carries.
    fn send(&self, request: &Request) -> Result<(), CombError> {
        (&self.socket).write_all(&request_line(request))?;
        Ok(())
    }

    /// The next whole frame already read, if there is one. `poll` cannot see
    /// these, so a caller takes them before it waits. A frame that is not
    /// UTF-8 is an error of kind `InvalidData`.
    pub(crate) fn take_frame(&mut self) -> Option<std::io::Result<String>> {
        let end = self.buffer.iter().position(|&b| b == b'\n')?;
        let frame: Vec<u8> = self.buffer.drain(..=end).collect();
        Some(
            String::from_utf8(frame)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
        )
    }

    /// Read everything the socket holds now, without blocking. The daemon
    /// closing the connection, or any read failing, marks the stream closed;
    /// a partial frame left at the end is no frame at all.
    pub(crate) fn read_ready(&mut self) {
        let mut chunk = [0u8; 8192];
        while !self.closed {
            match (&self.socket).read(&mut chunk) {
                Ok(0) => self.closed = true,
                Ok(n) => self.buffer.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return,
                Err(_) => self.closed = true,
            }
        }
    }

    /// Whether nothing more will be read: the daemon has closed the
    /// connection, or a read failed.
    pub(crate) fn is_closed(&self) -> bool {
        self.closed
    }
}

impl std::os::fd::AsRawFd for WatchStream {
    fn as_raw_fd(&self) -> std::os::fd::RawFd {
        self.socket.as_raw_fd()
    }
}

/// Handle that shuts down an [`EventStream`]'s underlying socket from another
/// thread, unblocking [`EventStream::next_event`] so its reader thread exits
/// promptly.
#[derive(Debug)]
pub struct EventStreamShutdown {
    socket: UnixStream,
}

impl EventStreamShutdown {
    /// Shut down both directions of the underlying socket.
    ///
    /// Safe to call more than once; peer-already-closed errors are ignored.
    pub fn shutdown(&self) {
        let _ = self.socket.shutdown(std::net::Shutdown::Both);
    }
}

/// Streaming iterator over daemon-wide passive events (`{"op":"events"}`).
/// Each `next_event` call blocks until the daemon emits the next
/// [`DaemonEvent`] (or the connection closes).
///
/// The underlying connection is held open for the lifetime of this stream;
/// drop it to disconnect.
pub struct EventStream {
    socket: UnixStream,
    buffer: Vec<u8>,
    closed: bool,
    skew_probe: Option<SkewProbe>,
}

impl EventStream {
    fn new(socket: UnixStream, skew_probe: Option<SkewProbe>) -> std::io::Result<Self> {
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket,
            buffer: Vec::new(),
            closed: false,
            skew_probe,
        })
    }

    /// Return a shutdown handle that unblocks [`Self::next_event`] from
    /// another thread.
    pub fn shutdown_handle(&self) -> std::io::Result<EventStreamShutdown> {
        Ok(EventStreamShutdown {
            socket: self.socket.try_clone()?,
        })
    }

    /// Read the next daemon event, blocking until one arrives. Returns
    /// `Ok(None)` once the daemon has closed the connection and every frame
    /// it sent before closing has been read.
    pub fn next_event(&mut self) -> Result<Option<DaemonEvent>, CombError> {
        loop {
            if let Some(frame) = self.take_frame() {
                return Self::parse_line(&frame?).map(Some).map_err(|e| match e {
                    CombError::ServerError(refusal) => CombError::ServerError(with_skew(
                        refusal,
                        self.skew_probe.as_ref().and_then(SkewProbe::skew).as_ref(),
                    )),
                    other => other,
                });
            }
            if self.closed {
                return Ok(None);
            }
            watch::wait_readable(&[self.socket.as_raw_fd()], None, None)?;
            self.read_ready();
        }
    }

    /// Parse one NDJSON events-stream line into a [`DaemonEvent`].
    pub fn parse_line(line: &str) -> Result<DaemonEvent, CombError> {
        let resp = envelope(line, None)?;
        payload(resp, "events")
    }

    fn send(&self, request: &Request) -> Result<(), CombError> {
        (&self.socket).write_all(&request_line(request))?;
        Ok(())
    }

    /// Wait until at least one complete newline-delimited frame is buffered
    /// without consuming it, or fail with [`CombError::Timeout`] / EOF.
    fn peek_first_frame(&mut self, timeout: Duration) -> Result<String, CombError> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(end) = self.buffer.iter().position(|&b| b == b'\n') {
                return std::str::from_utf8(&self.buffer[..=end])
                    .map(str::to_string)
                    .map_err(|e| {
                        CombError::IoError(std::io::Error::new(std::io::ErrorKind::InvalidData, e))
                    });
            }
            if self.closed {
                return Err(CombError::IoError(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "the daemon closed the connection before answering",
                )));
            }
            match watch::wait_readable(&[self.socket.as_raw_fd()], None, Some(deadline))? {
                watch::Ready::TimedOut => return Err(CombError::Timeout),
                _ => self.read_ready(),
            }
        }
    }

    pub(crate) fn take_frame(&mut self) -> Option<std::io::Result<String>> {
        let end = self.buffer.iter().position(|&b| b == b'\n')?;
        let frame: Vec<u8> = self.buffer.drain(..=end).collect();
        Some(
            String::from_utf8(frame)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
        )
    }

    pub(crate) fn read_ready(&mut self) {
        let mut chunk = [0u8; 8192];
        while !self.closed {
            match (&self.socket).read(&mut chunk) {
                Ok(0) => self.closed = true,
                Ok(n) => self.buffer.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return,
                Err(_) => self.closed = true,
            }
        }
    }
}

impl std::os::fd::AsRawFd for EventStream {
    fn as_raw_fd(&self) -> std::os::fd::RawFd {
        self.socket.as_raw_fd()
    }
}

/// Error type for client operations.
#[derive(Debug)]
pub enum CombError {
    /// Daemon is not running and could not be started.
    DaemonNotRunning,
    /// Socket connection failed.
    ConnectionFailed(std::io::Error),
    /// Request/response I/O failed.
    IoError(std::io::Error),
    /// Response couldn't be parsed.
    ParseError(String),
    /// Server returned an error.
    ServerError(String),
    /// Operation timed out.
    Timeout,
    /// The daemon speaks a protocol whose major is not this client's: it
    /// cannot be talked to. `theirs` is its `protocol_version`, `ours`
    /// [`protocol::PROTOCOL_VERSION`].
    ProtocolMismatch { ours: String, theirs: String },
}

impl std::fmt::Display for CombError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CombError::DaemonNotRunning => write!(f, "comb daemon is not running"),
            CombError::ConnectionFailed(e) => write!(f, "connection failed: {}", e),
            CombError::IoError(e) => write!(f, "I/O error: {}", e),
            CombError::ParseError(s) => write!(f, "parse error: {}", s),
            CombError::ServerError(s) => write!(f, "server error: {}", s),
            CombError::Timeout => write!(f, "operation timed out"),
            CombError::ProtocolMismatch { ours, theirs } => {
                let what = match (major(theirs), major(ours)) {
                    (Some(t), Some(o)) if t < o => {
                        "restart the daemon (comb kill; the next query starts this release's)"
                    }
                    (Some(_), Some(_)) => "upgrade this client to one that speaks it",
                    _ => "restart the daemon, or upgrade this client",
                };
                write!(
                    f,
                    "the daemon speaks protocol {theirs} and this client {ours}, which cannot \
                     talk: {what}"
                )
            }
        }
    }
}

impl std::error::Error for CombError {}

/// Two failures are the same when they are the same kind and say the same
/// thing; an I/O error has no equality of its own.
impl PartialEq for CombError {
    fn eq(&self, other: &Self) -> bool {
        self.kind() == other.kind() && self.to_string() == other.to_string()
    }
}

impl Eq for CombError {}

impl CombError {
    /// The stable slug naming this failure ([`kind`]): what the C ABI's
    /// `error.kind` carries, and what an SDK's error classes are named for.
    pub fn kind(&self) -> &'static str {
        match self {
            CombError::DaemonNotRunning => kind::DAEMON_NOT_RUNNING,
            CombError::ConnectionFailed(_) => kind::CONNECTION_FAILED,
            CombError::IoError(_) => kind::IO_ERROR,
            CombError::ParseError(_) => kind::PARSE_ERROR,
            CombError::ServerError(_) => kind::SERVER_ERROR,
            CombError::Timeout => kind::TIMEOUT,
            CombError::ProtocolMismatch { .. } => kind::PROTOCOL_MISMATCH,
        }
    }
}

/// The stable failure slugs: [`CombError::kind`],
/// [`resolve::ResolveError::kind`] and [`watch::WatchError::kind`] answer with
/// these.
pub mod kind {
    pub const DAEMON_NOT_RUNNING: &str = "daemon_not_running";
    pub const CONNECTION_FAILED: &str = "connection_failed";
    pub const IO_ERROR: &str = "io_error";
    pub const PARSE_ERROR: &str = "parse_error";
    pub const SERVER_ERROR: &str = "server_error";
    pub const TIMEOUT: &str = "timeout";
    pub const PROTOCOL_MISMATCH: &str = "protocol_mismatch";
}

/// An I/O failure on a request. A read or write that ran out the client's
/// timeout is [`CombError::Timeout`], whichever op it was and on whichever
/// connection; anything else is [`CombError::IoError`].
impl From<std::io::Error> for CombError {
    fn from(e: std::io::Error) -> Self {
        match e.kind() {
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => CombError::Timeout,
            _ => CombError::IoError(e),
        }
    }
}

/// Optional filters for [`Client::history`] and [`Session::history`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HistoryOptions<'a> {
    pub path: Option<&'a str>,
    pub layer: Option<&'a str>,
    pub store: Option<&'a str>,
    pub limit: Option<u64>,
    pub since_ms: Option<u64>,
    pub until_ms: Option<u64>,
}

/// Optional parameters for [`Client::events_with_options`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EventsOptions {
    pub detail: bool,
    pub recent: Option<usize>,
    pub since_generation: Option<u64>,
}

impl EventsOptions {
    fn is_plain(self) -> bool {
        !self.detail && self.recent.is_none() && self.since_generation.is_none()
    }

    fn to_request(self) -> Request {
        Request::Events {
            detail: self.detail,
            recent: self.recent,
            since_generation: self.since_generation,
        }
    }
}

fn is_unknown_field_error(msg: &str) -> bool {
    msg.to_ascii_lowercase().contains("unknown field")
}

/// Configuration for the client.
#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// Read/write timeout for socket operations.
    pub timeout: Duration,
    /// Whether to attempt starting the daemon if it's not running.
    pub auto_start: bool,
    /// Whether templates this client resolves may call `_.exec()`. Off by
    /// default: an embedding caller does not spawn processes on the user's
    /// behalf unless it says so.
    pub exec: bool,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            // Past git's 100 ms read budget: a reader gets the stored answer, not a timeout.
            timeout: Duration::from_millis(250),
            auto_start: true,
            exec: false,
        }
    }
}

/// A synchronous client for the beachcomber daemon.
///
/// Each method call creates a new socket connection. For multiple
/// queries in sequence, use [`Session`] instead.
pub struct Client {
    config: ClientConfig,
    socket_path_override: Option<PathBuf>,
    /// How long `connect` keeps retrying before giving up.
    connect_timeout: Duration,
    /// Version skew, if any, discovered via `hello` on this client's first
    /// connection. Checked once — later connections reuse this rather than
    /// probing again, so it is never a per-op cost.
    version_mismatch: OnceLock<Option<VersionMismatch>>,
    /// The daemon's protocol version, when that same `hello` showed it
    /// cannot be talked to ([`incompatible`]): every op is refused.
    refused: OnceLock<Option<String>>,
    /// The `protocol_version` that same `hello` reported, which decides
    /// what a request may carry ([`for_daemon`]).
    protocol: OnceLock<Option<String>>,
}

impl Client {
    /// Create a client with default configuration (250ms timeout, auto-start enabled).
    pub fn new() -> Self {
        Self {
            config: ClientConfig::default(),
            socket_path_override: None,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            version_mismatch: OnceLock::new(),
            refused: OnceLock::new(),
            protocol: OnceLock::new(),
        }
    }

    /// Create a client with custom configuration.
    pub fn with_config(config: ClientConfig) -> Self {
        Self {
            config,
            socket_path_override: None,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            version_mismatch: OnceLock::new(),
            refused: OnceLock::new(),
            protocol: OnceLock::new(),
        }
    }

    /// Version skew detected against the daemon, if any. `None` before the
    /// first connection is made, or once made, if the versions matched.
    pub fn version_mismatch(&self) -> Option<VersionMismatch> {
        self.version_mismatch.get().cloned().flatten()
    }

    /// Whether templates this client resolves may call `_.exec()`
    /// ([`ClientConfig::exec`]).
    pub fn allow_exec(&self) -> bool {
        self.config.exec
    }

    fn skew_ref(&self) -> Option<&VersionMismatch> {
        self.version_mismatch.get().and_then(|s| s.as_ref())
    }

    /// One request on a fresh connection, answered: the reply's envelope.
    /// The first call also sends a `hello`, on the same connection and before
    /// the caller's own exchange, so it is checked once per `Client`, not per
    /// op, and a daemon whose protocol major is not ours is refused before it
    /// acts on anything. A probe that fails leaves both unknown, and the op
    /// goes on a fresh connection.
    fn call(&self, request: &Request) -> Result<Response, CombError> {
        let mut conn = self.open()?;
        if self.version_mismatch.get().is_none() && !self.probe(&mut conn) {
            conn = self.open()?;
        }
        self.refuse()?;
        let protocol = self.protocol.get().and_then(Option::as_deref);
        let line = conn.exchange(&for_daemon(request, protocol))?;
        envelope(&line, self.skew_ref())
    }

    /// `hello` on `conn`, once per `Client`: what it shows is kept. Whether
    /// it answered.
    fn probe(&self, conn: &mut Conn) -> bool {
        let info = conn.hello().ok();
        self.note(info.as_ref());
        info.is_some()
    }

    fn note(&self, info: Option<&HelloInfo>) {
        let _ = self.version_mismatch.set(info.and_then(detect_skew));
        let _ = self.refused.set(info.and_then(incompatible));
        let _ = self.protocol.set(info.map(|i| i.protocol_version.clone()));
    }

    /// The refusal of a daemon this client cannot talk to, once known.
    fn refuse(&self) -> Result<(), CombError> {
        match self.refused.get() {
            Some(Some(theirs)) => Err(refusal(theirs)),
            _ => Ok(()),
        }
    }

    /// Override the socket path (bypassing auto-discovery). Primarily
    /// useful for tests that spawn a daemon on a custom socket.
    pub fn with_socket_path(mut self, path: PathBuf) -> Self {
        self.socket_path_override = Some(path);
        self
    }

    /// How long connecting keeps retrying before giving up (default
    /// [`DEFAULT_CONNECT_TIMEOUT`]). Zero means a single attempt.
    pub fn with_connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    /// The value `comb get key` prints, read from `path` (`None` is the global
    /// entry) through [`resolve::resolve`], the one function every surface
    /// shares: a template the daemon holds is rendered here, against this
    /// process's environment, and `Ok(None)` is a miss. `path` is read as every
    /// request path is ([`path::normalise_here`]).
    ///
    /// The unrendered stored value is a facet address, read through this same
    /// `get`: `client.get("git:cache.branch", path)`, `"aws:template.profile"`,
    /// `"p:put.x"`, `"p:source.x"`. For a caller's own `env`, `force` or
    /// `wait`, call [`resolve::resolve`] with an [`resolve::Inputs`] and
    /// `&mut &client` as the [`resolve::Fetch`]. For text, hand the value to
    /// [`render::render_value`].
    ///
    /// - `client.get("git.branch", Some("/path/to/repo"))` — one field
    /// - `client.get("git", Some("/path/to/repo"))` — all fields, as an object
    /// - `client.get("hostname.short", None)` — global provider
    pub fn get(
        &self,
        key: &str,
        path: Option<&str>,
    ) -> Result<Option<serde_json::Value>, resolve::ResolveError> {
        get_here(key, path, self.allow_exec(), false, &mut { self })
    }

    /// One node's two halves, as the resolver's [`Fetch`](resolve::Fetch)
    /// needs them: the cached `data` and the `template` in effect there. A
    /// miss is `Got::default()`, a rejected key `CombError::ServerError`.
    fn fetch_node(
        &self,
        key: &str,
        path: Option<&str>,
        force: bool,
        wait: Wait,
        passive: bool,
    ) -> Result<resolve::Got, CombError> {
        self.call(&get_request(
            key, path, force, wait, None, false, false, passive,
        )?)
        .map(parse_node)
    }

    /// Store data at a key, replacing whatever is stored at that address.
    /// `key` addresses any node: `namespace` or `namespace.node…`. At the root
    /// `data` must be a JSON object; below it, any JSON. `persist` asks the
    /// daemon to keep the put across a restart, best effort.
    pub fn put(
        &self,
        key: &str,
        data: serde_json::Value,
        ttl: Option<&str>,
        path: Option<&str>,
        persist: bool,
    ) -> Result<(), CombError> {
        self.put_logged(key, data, ttl, path, persist).map(|_| ())
    }

    /// [`Client::put`], with the warnings the daemon gave about it (what the
    /// put replaced, or stopped keeping across a restart).
    pub fn put_logged(
        &self,
        key: &str,
        data: serde_json::Value,
        ttl: Option<&str>,
        path: Option<&str>,
        persist: bool,
    ) -> Result<Vec<protocol::LogLine>, CombError> {
        self.put_with_store(key, data, ttl, path, persist, None)
    }

    /// [`Client::put_logged`], targeting a named persist `store` when `persist`
    /// is true.
    pub fn put_with_store(
        &self,
        key: &str,
        data: serde_json::Value,
        ttl: Option<&str>,
        path: Option<&str>,
        persist: bool,
        store: Option<&str>,
    ) -> Result<Vec<protocol::LogLine>, CombError> {
        self.call(&put_request(key, data, ttl, path, persist, store)?)
            .map(|response| response.log)
    }

    /// Query persisted historical samples for `key` (newest-first).
    pub fn history(
        &self,
        key: &str,
        options: &HistoryOptions<'_>,
    ) -> Result<Vec<HistoryEntry>, CombError> {
        parse_history(self.call(&history_request(key, options)?)?)
    }

    /// Trigger recomputation of a provider. Fire-and-forget.
    pub fn refresh(&self, key: &str, path: Option<&str>) -> Result<(), CombError> {
        self.call(&refresh_request(key, path)?).map(|_| ())
    }

    /// List all cache entries currently held by the daemon.
    pub fn status(&self) -> Result<Vec<CacheRow>, CombError> {
        parse_cache_rows(self.call(&Request::Status {})?)
    }

    /// Run an introspect query. `duration_secs` is only consulted by the
    /// `procs` subject; ignored by others.
    pub fn introspect(
        &self,
        subject: IntrospectSubject,
        duration_secs: Option<u64>,
    ) -> Result<IntrospectResponse, CombError> {
        parse_introspect(
            subject,
            self.call(&introspect_request(subject, duration_secs))?,
        )
    }

    /// Subscribe to changes on a key. Returns a stream that blocks on
    /// `next_event` until the daemon emits a change (or the connection
    /// closes). The first event is always the current value.
    ///
    /// Watch is NOT available on Session because the daemon puts the
    /// connection into streaming mode once a watch is issued — no other
    /// ops can share that connection afterward.
    pub fn watch(&self, key: &str, path: Option<&str>) -> Result<WatchStream, CombError> {
        let socket = self.find_or_start_socket()?;
        let probe = SkewProbe {
            socket,
            connect_timeout: self.connect_timeout,
            timeout: self.config.timeout,
        };
        let mut conn = self.open()?;
        if self.version_mismatch.get().is_none() && !self.probe(&mut conn) {
            conn = self.open()?;
        }
        self.refuse()?;
        let stream = WatchStream::new(conn.reader.into_inner(), Some(probe))?;
        stream.send(&watch_request(key, path)?)?;
        Ok(stream)
    }

    /// Subscribe to the daemon's passive event stream (`{"op":"events"}`).
    /// Returns a stream that blocks on [`EventStream::next_event`] until the
    /// daemon emits the next [`DaemonEvent`] (or closes the connection).
    ///
    /// Not available on [`Session`] because the daemon puts the connection
    /// into streaming mode once `events` is issued.
    pub fn events(&self) -> Result<EventStream, CombError> {
        self.events_with_options(EventsOptions::default())
    }

    /// Subscribe to the daemon's passive event stream with opt-in `detail`,
    /// `recent`, and `since_generation` options.
    ///
    /// When optional fields are set and an older daemon rejects the request
    /// with an `unknown field` error, transparently opens a fresh stream and
    /// retries plain `{"op":"events"}`.
    pub fn events_with_options(&self, opts: EventsOptions) -> Result<EventStream, CombError> {
        let open_stream = |request: &Request| -> Result<EventStream, CombError> {
            let socket = self.find_or_start_socket()?;
            let probe = SkewProbe {
                socket,
                connect_timeout: self.connect_timeout,
                timeout: self.config.timeout,
            };
            let mut conn = self.open()?;
            if self.version_mismatch.get().is_none() && !self.probe(&mut conn) {
                conn = self.open()?;
            }
            self.refuse()?;
            let stream = EventStream::new(conn.reader.into_inner(), Some(probe))?;
            stream.send(request)?;
            Ok(stream)
        };

        if opts.is_plain() {
            return open_stream(&opts.to_request());
        }

        let mut stream = open_stream(&opts.to_request())?;
        let first_line = stream.peek_first_frame(self.config.timeout)?;
        match envelope(&first_line, self.skew_ref()) {
            Ok(_) => Ok(stream),
            Err(CombError::ServerError(msg)) if is_unknown_field_error(&msg) => {
                drop(stream);
                open_stream(&EventsOptions::default().to_request())
            }
            Err(e) => Err(e),
        }
    }

    /// Subscribe to changes in the *value* of `key` — what [`resolve`] makes
    /// of it, not one address's raw contents. See [`watch::ResolvedWatch`],
    /// which this opens.
    pub fn watch_resolved<'a>(
        &'a self,
        key: &str,
        inputs: &resolve::Inputs<'_>,
    ) -> Result<watch::ResolvedWatch<'a>, watch::WatchError> {
        watch::ResolvedWatch::open(self, key, inputs)
    }

    /// Ask the daemon for its protocol and build versions.
    /// It answers whatever the daemon speaks: the refusal is every other
    /// op's.
    pub fn hello(&self) -> Result<HelloInfo, CombError> {
        let info = self.open()?.hello()?;
        self.note(Some(&info));
        Ok(info)
    }

    /// Open a persistent session for multiple queries on one connection.
    pub fn session(&self) -> Result<Session, CombError> {
        Ok(Session::new(self.open()?, self.allow_exec()))
    }

    fn find_or_start_socket(&self) -> Result<PathBuf, CombError> {
        if let Some(p) = &self.socket_path_override {
            return Ok(p.clone());
        }

        let (path, source) = socket::resolve(None, None);
        if spawn::is_serving(&path) {
            return Ok(path);
        }
        if !self.config.auto_start {
            return Err(CombError::DaemonNotRunning);
        }
        // The same spawn the CLI makes: the first `comb` on PATH, its stderr
        // in the daemon's log, waited for until it says it serves.
        let comb = spawn::find_comb().ok_or(CombError::DaemonNotRunning)?;
        let log = spawn::log_path();
        let how = spawn::Spawn {
            binary: &comb,
            no_reap: source.no_reap(),
            log: &log,
        };
        match spawn::ensure(&path, &how) {
            Ok(()) => Ok(path),
            // A daemon that exited first or never came up is not running;
            // what it said is in its log.
            Err(spawn::Error::Exited { .. } | spawn::Error::TimedOut(_)) => {
                Err(CombError::DaemonNotRunning)
            }
            Err(spawn::Error::Socket(why)) => Err(CombError::ConnectionFailed(
                std::io::Error::new(std::io::ErrorKind::InvalidInput, why),
            )),
            Err(spawn::Error::Io(e)) => Err(CombError::ConnectionFailed(e)),
        }
    }

    /// A connection to the daemon, with this client's timeout on every read
    /// and write.
    fn open(&self) -> Result<Conn, CombError> {
        let socket = self.find_or_start_socket()?;
        let stream = connect_with_retry_for(&socket, self.connect_timeout)
            .map_err(CombError::ConnectionFailed)?;
        stream.set_read_timeout(Some(self.config.timeout))?;
        stream.set_write_timeout(Some(self.config.timeout))?;
        Ok(Conn {
            reader: BufReader::new(stream),
            timeout: self.config.timeout,
        })
    }
}

impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}

/// [`resolve::Fetch`] over a [`Client`]: one daemon `get` per node, each on
/// its own connection.
impl resolve::Fetch for &Client {
    fn get(
        &mut self,
        key: &str,
        path: Option<&str>,
        force: bool,
        wait: Wait,
    ) -> Result<Option<resolve::Got>, resolve::FetchError> {
        fetched(self.fetch_node(key, path, force, wait, false))
    }

    fn get_passive(
        &mut self,
        key: &str,
        path: Option<&str>,
        force: bool,
        wait: Wait,
    ) -> Result<Option<resolve::Got>, resolve::FetchError> {
        fetched(self.fetch_node(key, path, force, wait, true))
    }

    fn memo(&mut self, write: &resolve::MemoWrite) -> Result<(), resolve::FetchError> {
        stored(memo_request(write).and_then(|request| self.call(&request)))
    }

    fn history(
        &mut self,
        query: &library::host::HistoryQuery,
    ) -> Result<Vec<HistoryEntry>, resolve::FetchError> {
        let opts = HistoryOptions {
            path: query.path.as_deref(),
            layer: query.layer.as_deref(),
            store: query.store.as_deref(),
            limit: query.limit,
            since_ms: query.since_ms,
            until_ms: query.until_ms,
        };
        history_result(Client::history(self, &query.key, &opts))
    }
}

/// [`resolve::Fetch`] over a [`Session`]: one daemon `get` per node on its
/// connection. The path is the resolver's — `None` is the global entry — and
/// never the session's own directory.
impl resolve::Fetch for Session {
    fn get(
        &mut self,
        key: &str,
        path: Option<&str>,
        force: bool,
        wait: Wait,
    ) -> Result<Option<resolve::Got>, resolve::FetchError> {
        fetched(
            get_request(
                key,
                path,
                force,
                wait,
                self.log,
                self.physical,
                self.fresh,
                self.passive,
            )
            .and_then(|request| self.call(&request))
            .map(parse_node),
        )
    }

    fn get_passive(
        &mut self,
        key: &str,
        path: Option<&str>,
        force: bool,
        wait: Wait,
    ) -> Result<Option<resolve::Got>, resolve::FetchError> {
        fetched(
            get_request(
                key,
                path,
                force,
                wait,
                self.log,
                self.physical,
                self.fresh,
                true,
            )
            .and_then(|request| self.call(&request))
            .map(parse_node),
        )
    }

    fn memo(&mut self, write: &resolve::MemoWrite) -> Result<(), resolve::FetchError> {
        if self.passive {
            return Ok(());
        }
        stored(memo_request(write).and_then(|request| self.call(&request)))
    }

    fn history(
        &mut self,
        query: &library::host::HistoryQuery,
    ) -> Result<Vec<HistoryEntry>, resolve::FetchError> {
        let opts = HistoryOptions {
            path: query.path.as_deref(),
            layer: query.layer.as_deref(),
            store: query.store.as_deref(),
            limit: query.limit,
            since_ms: query.since_ms,
            until_ms: query.until_ms,
        };
        history_result(Session::history(self, &query.key, &opts))
    }
}

/// A node as [`resolve`] reads it. Nothing in it — no `data`, no `template` —
/// is a miss. A key the daemon rejected (`ok: false`: an invalid facet) is
/// [`Rejected`](resolve::FetchError::Rejected) in the daemon's own words; any
/// other failure is the transport's, the [`CombError`] kept as it was.
fn fetched(
    node: Result<resolve::Got, CombError>,
) -> Result<Option<resolve::Got>, resolve::FetchError> {
    match node {
        Ok(got) => Ok((got != resolve::Got::default()).then_some(got)),
        Err(CombError::ServerError(msg)) => Err(resolve::FetchError::Rejected(msg)),
        Err(e) => Err(resolve::FetchError::Transport(e)),
    }
}

/// A write's answer as [`resolve`] reads it: a refusal in the daemon's own
/// words, or the transport's failure, as [`fetched`] reads a node's.
fn stored(answer: Result<Response, CombError>) -> Result<(), resolve::FetchError> {
    match answer {
        Ok(_) => Ok(()),
        Err(CombError::ServerError(msg)) => Err(resolve::FetchError::Rejected(msg)),
        Err(e) => Err(resolve::FetchError::Transport(e)),
    }
}

fn history_result(
    answer: Result<Vec<HistoryEntry>, CombError>,
) -> Result<Vec<HistoryEntry>, resolve::FetchError> {
    match answer {
        Ok(entries) => Ok(entries),
        Err(CombError::ServerError(msg)) => Err(resolve::FetchError::Rejected(msg)),
        Err(e) => Err(resolve::FetchError::Transport(e)),
    }
}

/// One connection to the daemon: a request line out, its response line back.
/// Every op on a [`Client`] or a [`Session`] is one [`Conn::exchange`].
struct Conn {
    reader: BufReader<UnixStream>,
    /// The client's timeout, on every read and write unless a request's own
    /// wait lengthens its read ([`Request::beyond_timeout`]).
    timeout: Duration,
}

/// A request as it goes on the wire: one JSON line.
fn request_line(request: &Request) -> Vec<u8> {
    let mut line = serde_json::to_vec(request).expect("a request serialises");
    line.push(b'\n');
    line
}

impl Conn {
    /// Write one request line.
    fn send(&mut self, request: &Request) -> Result<(), CombError> {
        self.reader.get_mut().write_all(&request_line(request))?;
        Ok(())
    }

    /// Send one request and read its one response line. The read may take
    /// the client's timeout plus whatever the request waits for (a `get`'s
    /// wait; `forever` has no deadline), and the connection's reads go back
    /// to the timeout after it.
    fn exchange(&mut self, request: &Request) -> Result<String, CombError> {
        let read_timeout = request
            .beyond_timeout()
            .map(|beyond| self.timeout.saturating_add(beyond));
        let lengthened = read_timeout != Some(self.timeout);
        if lengthened {
            self.reader.get_ref().set_read_timeout(read_timeout)?;
        }
        let answered = self.send(request).and_then(|()| {
            let mut line = String::new();
            if self.reader.read_line(&mut line)? == 0 {
                return Err(CombError::IoError(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "the daemon closed the connection before answering",
                )));
            }
            Ok(line)
        });
        if lengthened {
            // A connection that cannot take the option back has failed, and
            // its next exchange says so: this one's answer stands.
            let _ = self.reader.get_ref().set_read_timeout(Some(self.timeout));
        }
        answered
    }

    /// The daemon's `hello`.
    fn hello(&mut self) -> Result<HelloInfo, CombError> {
        parse_hello(envelope(&self.exchange(&Request::Hello {})?, None)?)
    }

    /// The version skew a `hello` on this connection shows, if any; unknown
    /// (`None`) when the probe itself fails.
    fn skew(&mut self) -> Option<VersionMismatch> {
        self.hello().ok().and_then(|info| detect_skew(&info))
    }
}

/// A persistent connection for multiple queries.
///
/// More efficient than individual `Client::get` calls when querying
/// multiple values in sequence (one connection vs. N connections).
pub struct Session {
    conn: Conn,
    /// Whether a version-skew probe has run yet on this connection.
    skew_checked: bool,
    /// Version skew, if any, discovered via a trailing `hello` exchange
    /// after this session's first op. Checked once per connection, not
    /// per op.
    version_mismatch: Option<VersionMismatch>,
    /// The daemon's protocol version, when the probe showed this client
    /// cannot talk to it: every op is refused.
    refused: Option<String>,
    /// The `protocol_version` that probe reported ([`for_daemon`]).
    protocol: Option<String>,
    /// The directory [`Session::set_context`] set, sent with every request
    /// that names no path.
    context: Option<String>,
    /// Whether templates this session resolves may call `_.exec()`.
    allow_exec: bool,
    /// The least level of log line each `get` asks for ([`Session::set_log`]).
    log: Option<protocol::Level>,
    /// Whether `path` on later `get` requests is already a physical path
    /// (e.g. from `getcwd`), letting the daemon skip `realpath`.
    physical: bool,
    /// Whether later `get` requests synchronously validate inputs/roots/barriers
    /// (`--fresh`) instead of serving warm memory directly.
    fresh: bool,
    /// Whether later `get` requests are passive (read-only cache lookup, never
    /// warming cold Sources or signalling scheduler demand).
    passive: bool,
    /// An exchange failed (a timeout, a hang-up): whatever answer may still
    /// come is not the next request's, so the session is not to be kept.
    broken: bool,
}

impl Session {
    fn new(conn: Conn, allow_exec: bool) -> Self {
        Self {
            conn,
            allow_exec,
            skew_checked: false,
            version_mismatch: None,
            refused: None,
            protocol: None,
            context: None,
            log: None,
            physical: false,
            fresh: false,
            passive: false,
            broken: false,
        }
    }

    /// Ask every later `get` on this session for the log lines behind its
    /// answer, at `level` and above ([`resolve::Got::log`]); `None`, the
    /// default, asks for none.
    pub fn set_log(&mut self, level: Option<protocol::Level>) {
        self.log = level;
    }

    /// Mark later `get` paths on this session as already physical (from
    /// `getcwd`), allowing the daemon to skip `realpath`.
    pub fn set_physical(&mut self, physical: bool) {
        self.physical = physical;
    }

    /// Enable or disable synchronous input/root/barrier validation (`--fresh`)
    /// on later `get` requests for this session.
    pub fn set_fresh(&mut self, fresh: bool) {
        self.fresh = fresh;
    }

    /// Enable or disable passive mode on later `get` requests for this session
    /// (read-only cache lookup: never warms cold Sources or signals demand).
    pub fn set_passive(&mut self, passive: bool) {
        self.passive = passive;
    }

    /// Whether the connection is still open and in step: nothing waiting to
    /// be read (a daemon never writes unasked, so anything there is a hang-up
    /// or an answer left over) and no hang-up. For a caller that keeps a
    /// session between requests and must not send one down a dead socket.
    pub fn is_open(&self) -> bool {
        use std::os::fd::AsRawFd;
        if self.broken || !self.conn.reader.buffer().is_empty() {
            return false;
        }
        // A peek that does not wait: nothing there (EAGAIN) is open and in
        // step; a byte is an answer left over, and 0 a hang-up. Cheaper than a
        // zero-timeout poll on macOS by an order of magnitude.
        let mut byte = 0u8;
        // SAFETY: a one-byte buffer, peeked, never blocking.
        let n = unsafe {
            libc::recv(
                self.conn.reader.get_ref().as_raw_fd(),
                (&raw mut byte).cast(),
                1,
                libc::MSG_PEEK | libc::MSG_DONTWAIT,
            )
        };
        n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock
    }

    /// Version skew detected against the daemon on this session's
    /// connection, if any. `None` before the first op, or once probed, if
    /// the versions matched.
    pub fn version_mismatch(&self) -> Option<&VersionMismatch> {
        self.version_mismatch.as_ref()
    }

    /// One request on this connection, answered: the reply's envelope. The
    /// first call sends a `hello` before it, as [`Client`]'s does, once per
    /// connection: a daemon whose protocol major is not ours is refused.
    fn call(&mut self, request: &Request) -> Result<Response, CombError> {
        if !self.skew_checked {
            self.skew_checked = true;
            let info = self.conn.hello().ok();
            self.version_mismatch = info.as_ref().and_then(detect_skew);
            self.refused = info.as_ref().and_then(incompatible);
            self.protocol = info.map(|i| i.protocol_version);
        }
        if let Some(theirs) = &self.refused {
            return Err(refusal(theirs));
        }
        let line = self
            .conn
            .exchange(&for_daemon(request, self.protocol.as_deref()))
            .inspect_err(|_| self.broken = true)?;
        envelope(&line, self.version_mismatch.as_ref())
    }

    /// [`Client::get`] on this persistent connection: the value `comb get key`
    /// prints, `Ok(None)` a miss. A `path` of `None` addresses the session's
    /// directory ([`set_context`](Self::set_context)), else the global entry.
    pub fn get(
        &mut self,
        key: &str,
        path: Option<&str>,
    ) -> Result<Option<serde_json::Value>, resolve::ResolveError> {
        let path = self.path_or_context(path).map(str::to_string);
        let allow_exec = self.allow_exec;
        let passive = self.passive;
        get_here(key, path.as_deref(), allow_exec, passive, self)
    }

    /// Set this session's directory: every later request that names no path
    /// — `get`, `put`, `refresh`, `layers` alike — addresses it. Read as
    /// every path is ([`path::normalise_here`]); kept by the session and sent
    /// with each request, never set on the daemon's side of the connection.
    pub fn set_context(&mut self, path: &str) -> Result<(), CombError> {
        self.context = wire_path(Some(path))?;
        Ok(())
    }

    /// The directory [`set_context`](Self::set_context) set, if any.
    pub fn context(&self) -> Option<&str> {
        self.context.as_deref()
    }

    /// The path a request on this session carries: its own, else the
    /// session's directory, else none (the global entry).
    fn path_or_context<'a>(&'a self, path: Option<&'a str>) -> Option<&'a str> {
        path.or(self.context.as_deref())
    }

    /// Store data at a key, replacing whatever is stored at that address,
    /// as [`Client::put`].
    pub fn put(
        &mut self,
        key: &str,
        data: serde_json::Value,
        ttl: Option<&str>,
        path: Option<&str>,
        persist: bool,
    ) -> Result<(), CombError> {
        self.put_with_store(key, data, ttl, path, persist, None)
    }

    /// Store data at a key, targeting a named persist `store` when `persist`
    /// is true.
    pub fn put_with_store(
        &mut self,
        key: &str,
        data: serde_json::Value,
        ttl: Option<&str>,
        path: Option<&str>,
        persist: bool,
        store: Option<&str>,
    ) -> Result<(), CombError> {
        let request = put_request(key, data, ttl, self.path_or_context(path), persist, store)?;
        self.call(&request).map(|_| ())
    }

    /// Query persisted historical samples for `key` (newest-first). A `path` of
    /// `None` in `options` addresses the session's directory
    /// ([`set_context`](Self::set_context)), else the global entry.
    pub fn history(
        &mut self,
        key: &str,
        options: &HistoryOptions<'_>,
    ) -> Result<Vec<HistoryEntry>, CombError> {
        let resolved = HistoryOptions {
            path: self.path_or_context(options.path),
            ..*options
        };
        let request = history_request(key, &resolved)?;
        parse_history(self.call(&request)?)
    }

    /// Trigger recomputation.
    pub fn refresh(&mut self, key: &str, path: Option<&str>) -> Result<(), CombError> {
        let request = refresh_request(key, self.path_or_context(path))?;
        self.call(&request).map(|_| ())
    }

    /// List all cache entries currently held by the daemon.
    pub fn status(&mut self) -> Result<Vec<CacheRow>, CombError> {
        parse_cache_rows(self.call(&Request::Status {})?)
    }

    /// The layers a read of `key` from `path` consults, per leaf: a tree
    /// shaped like the value with an ordered array of
    /// `{label, facet?, path, value, age_ms, answered?}` at each leaf
    /// (a leaf key answers with its array). `None` is a miss. Warms nothing.
    /// A diagnostic for `comb status --tree`; no SDK binds it.
    pub fn layers(
        &mut self,
        key: &str,
        path: Option<&str>,
    ) -> Result<Option<serde_json::Value>, CombError> {
        let request = layers_request(key, self.path_or_context(path))?;
        self.call(&request).map(parse_layers)
    }

    /// [`Client::introspect`] on this session's connection.
    pub fn introspect(
        &mut self,
        subject: IntrospectSubject,
        duration_secs: Option<u64>,
    ) -> Result<IntrospectResponse, CombError> {
        parse_introspect(
            subject,
            self.call(&introspect_request(subject, duration_secs))?,
        )
    }

    /// Ask the daemon for its protocol and build versions.
    pub fn hello(&mut self) -> Result<HelloInfo, CombError> {
        let info = self.conn.hello()?;
        if !self.skew_checked {
            self.skew_checked = true;
            self.version_mismatch = detect_skew(&info);
            self.refused = incompatible(&info);
            self.protocol = Some(info.protocol_version.clone());
        }
        Ok(info)
    }
}

// --- Internal helpers ---

/// The `get` request every query sends, whichever [`resolve::Fetch`] builds
/// it, on either transport.
#[allow(clippy::too_many_arguments)]
fn get_request(
    key: &str,
    path: Option<&str>,
    force: bool,
    wait: Wait,
    log: Option<protocol::Level>,
    physical: bool,
    fresh: bool,
    passive: bool,
) -> Result<Request, CombError> {
    Ok(Request::Get {
        key: key.to_string(),
        path: wire_path(path)?,
        force,
        wait,
        log,
        physical,
        fresh,
        passive,
    })
}

fn put_request(
    key: &str,
    data: serde_json::Value,
    ttl: Option<&str>,
    path: Option<&str>,
    persist: bool,
    store: Option<&str>,
) -> Result<Request, CombError> {
    Ok(Request::Put {
        key: key.to_string(),
        data,
        ttl: ttl.map(str::to_string),
        path: wire_path(path)?,
        persist,
        store: store.map(str::to_string),
    })
}

/// The `memo` op a cached leaf's write-back sends: its path read as every
/// request's is, its hash as sixteen hex digits, its ttl in whole seconds.
fn memo_request(write: &resolve::MemoWrite) -> Result<Request, CombError> {
    let (persist_store, max_rows, max_age_ms, max_age_unlimited, dedupe) =
        if let Some(p) = &write.persist {
            let (max_age_ms, max_age_unlimited) = match p.max_age.as_deref() {
                None => (None, false),
                Some(s) => match library::memo::parse_max_age_ms(s) {
                    Ok(Some(ms)) => (Some(ms), false),
                    Ok(None) => (None, true),
                    Err(e) => return Err(CombError::ParseError(e)),
                },
            };
            (
                Some(p.store.clone().unwrap_or_default()),
                p.max_rows,
                max_age_ms,
                max_age_unlimited,
                p.dedupe,
            )
        } else {
            (None, None, None, false, None)
        };
    Ok(Request::Memo {
        key: write.key.clone(),
        path: wire_path(write.path.as_deref())?,
        hash: validity::hex(write.hash),
        data: write.data.clone(),
        watch: write
            .watch
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect(),
        ttl: write.ttl.map(|d| format!("{}s", d.as_secs())),
        log: write.log.clone(),
        persist_store,
        max_rows,
        max_age_ms,
        max_age_unlimited,
        dedupe,
        render_ms: write.render_ms,
    })
}

fn history_request(key: &str, options: &HistoryOptions<'_>) -> Result<Request, CombError> {
    Ok(Request::History {
        key: key.to_string(),
        path: wire_path(options.path)?,
        layer: options.layer.map(str::to_string),
        store: options.store.map(str::to_string),
        limit: options.limit,
        since_ms: options.since_ms,
        until_ms: options.until_ms,
    })
}

fn refresh_request(key: &str, path: Option<&str>) -> Result<Request, CombError> {
    Ok(Request::Refresh {
        key: key.to_string(),
        path: wire_path(path)?,
    })
}

fn watch_request(key: &str, path: Option<&str>) -> Result<Request, CombError> {
    Ok(Request::Watch {
        key: key.to_string(),
        path: wire_path(path)?,
    })
}

fn layers_request(key: &str, path: Option<&str>) -> Result<Request, CombError> {
    Ok(Request::Layers {
        key: key.to_string(),
        path: wire_path(path)?,
    })
}

fn introspect_request(subject: IntrospectSubject, duration_secs: Option<u64>) -> Request {
    Request::Introspect {
        subject,
        duration_secs,
    }
}

/// The value `comb get key` prints at `path` (`None` is the global entry),
/// read from this process: its environment and directory conventions.
fn get_here(
    key: &str,
    path: Option<&str>,
    allow_exec: bool,
    passive: bool,
    fetch: &mut dyn resolve::Fetch,
) -> Result<Option<serde_json::Value>, resolve::ResolveError> {
    let transport = |e| resolve::ResolveError::Fetch(resolve::FetchError::Transport(e));
    let dir = wire_path(path).map_err(transport)?;
    // Read per call, and only if a render needs it: a long-lived Session sees
    // the environment as it is at each call, as it always has.
    let env = crate::env::Lazy::default();
    let inputs = resolve::Inputs {
        cwd: dir.as_deref().unwrap_or(""),
        env: &env,
        slot: dir
            .clone()
            .map_or(resolve::Slot::Global, resolve::Slot::Path),
        force: false,
        wait: Wait::Budget,
        allow_exec,
        now: crate::engine::clock_now(),
        passive,
    };
    resolve::resolve(key, &inputs, fetch)
}

/// The `path` a request carries: [`path::normalise_here`], so `~` and a
/// relative directory mean what they mean to this process, and the daemon
/// only ever receives an absolute path. `None` is the global entry.
fn wire_path(path: Option<&str>) -> Result<Option<String>, CombError> {
    path.map(|p| path::normalise_here(Some(p)).map_err(|e| CombError::ParseError(e.to_string())))
        .transpose()
}

/// The one reading of a response line, for every op and every watch frame:
/// the [`Response`] on success. On `ok:false`, `ServerError` with the
/// daemon's message — appended with `skew`, if known, so a failure on a
/// connection with detected version skew names both versions.
fn envelope(line: &str, skew: Option<&VersionMismatch>) -> Result<Response, CombError> {
    let resp: Response =
        serde_json::from_str(line.trim()).map_err(|e| CombError::ParseError(e.to_string()))?;
    if !resp.ok {
        let error = resp.error.unwrap_or_else(|| "unknown error".to_string());
        return Err(CombError::ServerError(with_skew(error, skew)));
    }
    Ok(resp)
}

/// A daemon's `error`, with the version skew named after it when there is
/// one: the one place that note is written, for every op and every watch
/// frame.
pub(crate) fn with_skew(error: String, skew: Option<&VersionMismatch>) -> String {
    match skew {
        Some(s) => format!("{error} ({s})"),
        None => error,
    }
}

/// A `get` response's halves, each `None` when absent, so a miss is
/// `Got::default()`.
fn parse_node(resp: Response) -> resolve::Got {
    resolve::Got {
        data: resp.data,
        template: resp.template,
        rest: resp.rest,
        memo: resp.memo,
        age_ms: resp.age_ms,
        var: resp.var,
        var_memo: resp.var_memo,
        log: resp.log,
    }
}

fn parse_layers(resp: Response) -> Option<serde_json::Value> {
    resp.data
}

/// A response's `data` as the payload type its op answers with.
fn payload<T: serde::de::DeserializeOwned>(resp: Response, op: &str) -> Result<T, CombError> {
    let data = resp
        .data
        .ok_or_else(|| CombError::ParseError(format!("{op} response has no data")))?;
    serde_json::from_value(data).map_err(|e| CombError::ParseError(format!("{op} response: {e}")))
}

fn parse_cache_rows(resp: Response) -> Result<Vec<CacheRow>, CombError> {
    payload(resp, "status")
}

fn parse_history(resp: Response) -> Result<Vec<HistoryEntry>, CombError> {
    payload(resp, "history")
}

fn parse_hello(resp: Response) -> Result<HelloInfo, CombError> {
    payload(resp, "hello")
}

fn parse_introspect(
    subject: IntrospectSubject,
    resp: Response,
) -> Result<IntrospectResponse, CombError> {
    match subject {
        IntrospectSubject::Daemon => Ok(IntrospectResponse::Daemon(payload(resp, "introspect")?)),
        _ => Ok(IntrospectResponse::Other(
            resp.data.unwrap_or(serde_json::Value::Null),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The env is read per call, never cached across calls: a long-lived
    /// session sees a variable set after it opened.
    #[test]
    fn each_read_sees_the_environment_as_it_is_then() {
        struct NoDaemon;
        impl resolve::Fetch for NoDaemon {
            fn get(
                &mut self,
                _: &str,
                _: Option<&str>,
                _: bool,
                _: Wait,
            ) -> Result<Option<resolve::Got>, resolve::FetchError> {
                unreachable!("env.* is never fetched")
            }
            fn memo(&mut self, _: &resolve::MemoWrite) -> Result<(), resolve::FetchError> {
                unreachable!()
            }
        }
        let read = || get_here("env.BC_LAZY_ENV_PROBE", None, false, false, &mut NoDaemon).unwrap();
        assert_eq!(read(), None);
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("BC_LAZY_ENV_PROBE", "later") };
        assert_eq!(read(), Some(serde_json::json!("later")));
    }

    /// The `memo` request a session sends, against a fake daemon whose
    /// `hello` reports `protocol`: what went on the wire.
    fn memo_sent_to(protocol: &str) -> serde_json::Value {
        let (ours, daemon) = UnixStream::pair().expect("a pair");
        let protocol = protocol.to_string();
        let fake = std::thread::spawn(move || {
            let mut reader = BufReader::new(daemon);
            let mut hello = String::new();
            reader.read_line(&mut hello).unwrap();
            assert!(hello.contains(r#""op":"hello""#), "{hello}");
            let answer = serde_json::json!({"ok": true, "data":
                {"protocol_version": protocol, "daemon_version": VERSION}});
            writeln!(reader.get_mut(), "{answer}").unwrap();
            let mut memo = String::new();
            reader.read_line(&mut memo).unwrap();
            writeln!(reader.get_mut(), r#"{{"ok":true}}"#).unwrap();
            serde_json::from_str::<serde_json::Value>(&memo).unwrap()
        });
        let mut session = Session::new(
            Conn {
                reader: BufReader::new(ours),
                timeout: Duration::from_secs(5),
            },
            false,
        );
        let write = resolve::MemoWrite {
            key: "p.f".into(),
            path: None,
            hash: 1,
            data: Some(serde_json::json!("v")),
            watch: Vec::new(),
            ttl: None,
            log: Vec::new(),
            persist: None,
            render_ms: Some(12),
        };
        resolve::Fetch::memo(&mut session, &write).unwrap();
        fake.join().unwrap()
    }

    /// A daemon before `2.2` refuses a field it does not know, so the
    /// client leaves `render_ms` off; `2.2` and later (compared as numbers,
    /// so `2.10` is later) take it.
    #[test]
    fn an_old_daemon_hello_makes_the_client_omit_render_ms() {
        let sent = memo_sent_to("2.1");
        assert_eq!(sent["op"], serde_json::json!("memo"), "{sent}");
        assert!(sent.get("render_ms").is_none(), "{sent}");
        for newer in ["2.2", "2.10"] {
            let sent = memo_sent_to(newer);
            assert_eq!(sent["render_ms"], serde_json::json!(12), "{newer}: {sent}");
        }
    }

    /// A `get` response line read as a client reads it.
    fn node_of(line: &str) -> Result<resolve::Got, CombError> {
        envelope(line, None).map(parse_node)
    }

    /// Every failure has its slug, and a read or write that ran out its
    /// timeout is a timeout, not an I/O error.
    #[test]
    fn every_failure_has_its_kind() {
        let io = |k| std::io::Error::new(k, "x");
        for (e, slug) in [
            (CombError::DaemonNotRunning, "daemon_not_running"),
            (
                CombError::ConnectionFailed(io(std::io::ErrorKind::ConnectionRefused)),
                "connection_failed",
            ),
            (
                CombError::IoError(io(std::io::ErrorKind::BrokenPipe)),
                "io_error",
            ),
            (CombError::ParseError("x".into()), "parse_error"),
            (CombError::ServerError("x".into()), "server_error"),
            (CombError::Timeout, "timeout"),
            (
                CombError::from(io(std::io::ErrorKind::WouldBlock)),
                "timeout",
            ),
            (CombError::from(io(std::io::ErrorKind::TimedOut)), "timeout"),
            (
                CombError::from(io(std::io::ErrorKind::BrokenPipe)),
                "io_error",
            ),
        ] {
            assert_eq!(e.kind(), slug, "{e:?}");
        }
    }

    /// A `get` response read as a `Got` keeps every half: the eight response shapes of the
    /// one-tree design §3.4 — a template leaf, a template group, data plus a
    /// tree, data plus a template, data alone, a template plus `rest`, a
    /// miss, and a rejected key — and a template with its memo half.
    #[test]
    fn parse_node_reads_every_response_shape() {
        use resolve::Got;
        use serde_json::json;

        let node = |line: &str| node_of(line).expect("an ok response parses");

        assert_eq!(
            node(r#"{"ok":true,"template":"{{ env.SCANLINE_FOO }}"}"#),
            Got {
                template: Some(json!("{{ env.SCANLINE_FOO }}")),
                ..Got::default()
            }
        );
        assert_eq!(
            node(r#"{"ok":true,"template":{"foo":"{{ a }}","bar":"{{ b }}"}}"#),
            Got {
                template: Some(json!({"foo": "{{ a }}", "bar": "{{ b }}"})),
                ..Got::default()
            }
        );
        assert_eq!(
            node(
                r#"{"ok":true,"data":{"lit":1},"age_ms":30,"template":{"theme":"t","widgets":{"foo":"f"}}}"#
            ),
            Got {
                data: Some(json!({"lit": 1})),
                template: Some(json!({"theme": "t", "widgets": {"foo": "f"}})),
                rest: None,
                memo: None,
                age_ms: Some(30),
                ..Got::default()
            }
        );
        assert_eq!(
            node(
                r#"{"ok":true,"data":"default","age_ms":812,"template":"{{ env.TF_WORKSPACE or comb.terraform.workspace }}"}"#
            ),
            Got {
                data: Some(json!("default")),
                template: Some(json!("{{ env.TF_WORKSPACE or comb.terraform.workspace }}")),
                rest: None,
                memo: None,
                age_ms: Some(812),
                ..Got::default()
            }
        );
        assert_eq!(
            node(r#"{"ok":true,"data":"feature/x","age_ms":812}"#),
            Got {
                data: Some(json!("feature/x")),
                template: None,
                rest: None,
                memo: None,
                age_ms: Some(812),
                ..Got::default()
            }
        );
        assert_eq!(
            node(r#"{"ok":true,"template":"{{ {'cpu': 40, 'mem': 12} }}","rest":"cpu"}"#),
            Got {
                template: Some(json!("{{ {'cpu': 40, 'mem': 12} }}")),
                rest: Some("cpu".to_string()),
                ..Got::default()
            }
        );
        assert_eq!(
            node(
                r#"{"ok":true,"template":{"a":"{{ x }}","b":"{{ y }}"},"memo":{"a":{"hash":"9c6001d328a94690","stale":false,"age_ms":4,"data":"prod"}}}"#
            ),
            Got {
                template: Some(json!({"a": "{{ x }}", "b": "{{ y }}"})),
                memo: Some(
                    json!({"a": {"hash": "9c6001d328a94690", "stale": false, "age_ms": 4, "data": "prod"}})
                ),
                ..Got::default()
            }
        );
        assert_eq!(node(r#"{"ok":true}"#), Got::default());
        match node_of(r#"{"ok":false,"error":"invalid key"}"#) {
            Err(CombError::ServerError(m)) => assert_eq!(m, "invalid key"),
            other => panic!("a rejected key must be a server error, got {other:?}"),
        }
    }

    /// A watch stream over one end of a pair; the other end is the daemon's.
    fn watch_pair() -> (WatchStream, UnixStream) {
        let (ours, daemon) = UnixStream::pair().expect("a pair");
        (
            WatchStream::new(ours, None).expect("a watch stream"),
            daemon,
        )
    }

    /// Wait for `stream` to be readable, then read it, as the fan-in does.
    fn read_when_ready(stream: &mut WatchStream) {
        let deadline = Instant::now() + Duration::from_secs(5);
        watch::wait_readable(&[stream.as_raw_fd()], None, Some(deadline)).expect("wait");
        stream.read_ready();
    }

    fn frame(stream: &mut WatchStream) -> String {
        stream
            .take_frame()
            .expect("a whole frame")
            .expect("a UTF-8 frame")
    }

    /// Two frames in one write are two frames from one read: the second is
    /// already buffered, so it needs no second wait.
    #[test]
    fn two_frames_in_one_write_are_two_frames_from_one_read() {
        let (mut stream, daemon) = watch_pair();
        (&daemon)
            .write_all(b"{\"ok\":true,\"data\":1}\n{\"ok\":true,\"data\":2}\n")
            .expect("write");

        read_when_ready(&mut stream);
        assert_eq!(frame(&mut stream), "{\"ok\":true,\"data\":1}\n");
        assert_eq!(frame(&mut stream), "{\"ok\":true,\"data\":2}\n");
        assert!(stream.take_frame().is_none());
        assert!(!stream.is_closed());
    }

    /// A frame split mid-codepoint across two writes is no frame until its
    /// second half lands, and then it is whole.
    #[test]
    fn a_frame_split_mid_codepoint_resumes() {
        let (mut stream, daemon) = watch_pair();
        let whole = "{\"ok\":true,\"data\":\"é\"}\n".as_bytes();
        let split = whole.iter().position(|&b| b == 0xC3).expect("é") + 1;

        (&daemon).write_all(&whole[..split]).expect("write");
        read_when_ready(&mut stream);
        assert!(stream.take_frame().is_none(), "half a frame is no frame");

        (&daemon).write_all(&whole[split..]).expect("write");
        read_when_ready(&mut stream);
        let event = WatchStream::parse_line(&frame(&mut stream)).expect("an event");
        assert_eq!(
            event.data.expect("data").as_value(),
            &serde_json::json!("é")
        );
    }

    /// A frame the daemon sent before it closed the connection is read before
    /// the end of the stream: the refusal is the answer, not end-of-stream.
    #[test]
    fn a_frame_sent_before_the_daemon_closed_comes_before_the_end() {
        let (mut stream, daemon) = watch_pair();
        (&daemon)
            .write_all(b"{\"ok\":false,\"error\":\"invalid facet key: a:b:c\"}\n")
            .expect("write");
        drop(daemon);

        match stream.next_event() {
            Err(CombError::ServerError(m)) => assert!(m.contains("invalid facet key"), "{m}"),
            other => panic!("the refusal comes first, got {other:?}"),
        }
        assert!(matches!(stream.next_event(), Ok(None)), "then the end");
    }

    #[test]
    fn event_stream_reads_daemon_events_and_eof() {
        let (ours, daemon) = UnixStream::pair().expect("a pair");
        let mut stream = EventStream::new(ours, None).expect("event stream");
        (&daemon)
            .write_all(
                concat!(
                    r#"{"ok":true,"data":{"generation":1,"kind":"connected"},"age_ms":0}"#,
                    "\n",
                    r#"{"ok":true,"data":{"generation":2,"kind":"write","provider":"git","path":"/repo"},"age_ms":0}"#,
                    "\n",
                )
                .as_bytes(),
            )
            .expect("write");
        drop(daemon);

        assert_eq!(
            stream.next_event().unwrap(),
            Some(DaemonEvent {
                generation: 1,
                kind: EventKind::Connected,
                provider: None,
                path: None,
                at_ms: None,
                daemon_id: None,
                watermark: None,
                oldest_retained_gen: None,
                changes: None,
                summary: None,
            })
        );
        assert_eq!(
            stream.next_event().unwrap(),
            Some(DaemonEvent {
                generation: 2,
                kind: EventKind::Write,
                provider: Some("git".into()),
                path: Some("/repo".into()),
                at_ms: None,
                daemon_id: None,
                watermark: None,
                oldest_retained_gen: None,
                changes: None,
                summary: None,
            })
        );
        assert_eq!(stream.next_event().unwrap(), None);
    }

    #[test]
    fn events_with_options_preserves_connected_and_subsequent_buffered_frames() {
        use std::os::unix::net::UnixListener;
        use std::time::{SystemTime, UNIX_EPOCH};

        let sock_path = std::env::temp_dir().join(format!(
            "comb-events-detail-{}-{}.sock",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path).expect("bind mock socket");

        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 0 {
                let val: serde_json::Value = serde_json::from_str(&line).unwrap();
                match val["op"].as_str().unwrap_or("") {
                    "hello" => {
                        let answer = serde_json::json!({
                            "ok": true,
                            "data": {
                                "protocol_version": protocol::PROTOCOL_VERSION,
                                "daemon_version": VERSION
                            }
                        });
                        writeln!(reader.get_mut(), "{answer}").unwrap();
                    }
                    "events" => {
                        reader
                            .get_mut()
                            .write_all(
                                concat!(
                                    r#"{"ok":true,"data":{"generation":5,"kind":"connected","daemon_id":"d1"},"age_ms":0}"#,
                                    "\n",
                                    r#"{"ok":true,"data":{"generation":5,"kind":"replay_done","daemon_id":"d1","watermark":5,"oldest_retained_gen":1},"age_ms":0}"#,
                                    "\n",
                                )
                                .as_bytes(),
                            )
                            .unwrap();
                        break;
                    }
                    _ => {}
                }
                line.clear();
            }
        });

        let client = Client::with_config(ClientConfig {
            timeout: Duration::from_secs(5),
            auto_start: false,
            exec: false,
        })
        .with_socket_path(sock_path.clone());

        let mut stream = client
            .events_with_options(EventsOptions {
                detail: true,
                recent: Some(10),
                since_generation: Some(1),
            })
            .expect("detailed events should succeed");

        let first = stream.next_event().unwrap().unwrap();
        assert_eq!(first.kind, EventKind::Connected);
        assert_eq!(first.daemon_id.as_deref(), Some("d1"));

        let second = stream.next_event().unwrap().unwrap();
        assert_eq!(second.kind, EventKind::ReplayDone);
        assert_eq!(second.watermark, Some(5));
        assert_eq!(second.oldest_retained_gen, Some(1));

        assert_eq!(stream.next_event().unwrap(), None);
        server.join().unwrap();
        let _ = std::fs::remove_file(&sock_path);
    }

    #[test]
    fn events_with_options_falls_back_on_unknown_field_error() {
        use std::os::unix::net::UnixListener;
        use std::time::{SystemTime, UNIX_EPOCH};

        let sock_path = std::env::temp_dir().join(format!(
            "comb-events-fallback-{}-{}.sock",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path).expect("bind mock socket");

        let server = std::thread::spawn(move || {
            let mut seen_requests = Vec::new();
            for _ in 0..2 {
                let (stream, _) = listener.accept().expect("accept");
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap() > 0 {
                    let val: serde_json::Value = serde_json::from_str(&line).unwrap();
                    let op = val["op"].as_str().unwrap_or("");
                    if op == "hello" {
                        let answer = serde_json::json!({
                            "ok": true,
                            "data": {
                                "protocol_version": "2.3",
                                "daemon_version": VERSION
                            }
                        });
                        writeln!(reader.get_mut(), "{answer}").unwrap();
                    } else if op == "events" {
                        seen_requests.push(val.clone());
                        if val.get("detail").is_some()
                            || val.get("recent").is_some()
                            || val.get("since_generation").is_some()
                        {
                            writeln!(
                                reader.get_mut(),
                                r#"{{"ok":false,"error":"invalid request: unknown field `detail`, expected `op`"}}"#
                            )
                            .unwrap();
                            break;
                        } else {
                            writeln!(
                                reader.get_mut(),
                                r#"{{"ok":true,"data":{{"generation":9,"kind":"connected"}},"age_ms":0}}"#
                            )
                            .unwrap();
                            break;
                        }
                    }
                    line.clear();
                }
            }
            seen_requests
        });

        let client = Client::with_config(ClientConfig {
            timeout: Duration::from_secs(5),
            auto_start: false,
            exec: false,
        })
        .with_socket_path(sock_path.clone());

        let mut stream = client
            .events_with_options(EventsOptions {
                detail: true,
                recent: Some(50),
                since_generation: None,
            })
            .expect("fallback to plain events should succeed");

        let first = stream
            .next_event()
            .expect("read connected")
            .expect("connected event");
        assert_eq!(first.kind, EventKind::Connected);
        assert_eq!(first.generation, 9);
        assert_eq!(stream.next_event().unwrap(), None);

        let seen = server.join().unwrap();
        let _ = std::fs::remove_file(&sock_path);
        assert_eq!(seen.len(), 2);
        assert_eq!(
            seen[0],
            serde_json::json!({"op": "events", "detail": true, "recent": 50})
        );
        assert_eq!(seen[1], serde_json::json!({"op": "events"}));
    }

    #[test]
    fn session_set_passive_and_inputs_passive_send_passive_flag() {
        let (ours, daemon) = UnixStream::pair().expect("a pair");
        let fake = std::thread::spawn(move || {
            let mut reader = BufReader::new(daemon);
            let mut seen = Vec::new();
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 0 {
                let val: serde_json::Value = serde_json::from_str(&line).unwrap();
                let op = val["op"].as_str().unwrap_or("").to_string();
                if op == "hello" {
                    let answer = serde_json::json!({
                        "ok": true,
                        "data": {
                            "protocol_version": protocol::PROTOCOL_VERSION,
                            "daemon_version": VERSION
                        }
                    });
                    writeln!(reader.get_mut(), "{answer}").unwrap();
                } else {
                    seen.push(val);
                    writeln!(
                        reader.get_mut(),
                        r#"{{"ok":true,"data":"main","age_ms":1}}"#
                    )
                    .unwrap();
                }
                line.clear();
            }
            seen
        });

        let mut session = Session::new(
            Conn {
                reader: BufReader::new(ours),
                timeout: Duration::from_secs(5),
            },
            false,
        );
        session.set_passive(true);
        assert_eq!(
            session.get("git.branch", None).unwrap(),
            Some(serde_json::json!("main"))
        );

        session.set_passive(false);
        let env = std::collections::HashMap::new();
        let passive_inputs = resolve::Inputs {
            cwd: "/",
            env: &env,
            slot: resolve::Slot::Global,
            force: false,
            wait: Wait::Budget,
            allow_exec: false,
            now: crate::engine::clock_now(),
            passive: true,
        };
        assert_eq!(
            resolve::resolve("git.branch", &passive_inputs, &mut session).unwrap(),
            Some(serde_json::json!("main"))
        );
        drop(session);

        let seen = fake.join().unwrap();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0]["passive"], serde_json::json!(true));
        assert_eq!(seen[1]["passive"], serde_json::json!(true));
    }

    #[test]
    fn passive_mode_suppresses_memo_write_back() {
        let (ours, daemon) = UnixStream::pair().expect("a pair");
        let fake = std::thread::spawn(move || {
            let mut reader = BufReader::new(daemon);
            let mut ops = Vec::new();
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 0 {
                let val: serde_json::Value = serde_json::from_str(&line).unwrap();
                let op = val["op"].as_str().unwrap_or("").to_string();
                if op == "hello" {
                    let answer = serde_json::json!({
                        "ok": true,
                        "data": {
                            "protocol_version": protocol::PROTOCOL_VERSION,
                            "daemon_version": VERSION
                        }
                    });
                    writeln!(reader.get_mut(), "{answer}").unwrap();
                } else if op == "get" {
                    ops.push(op);
                    let answer = serde_json::json!({
                        "ok": true,
                        "template": "{{ 'cached' | cache() }}"
                    });
                    writeln!(reader.get_mut(), "{answer}").unwrap();
                } else {
                    ops.push(op);
                    writeln!(reader.get_mut(), r#"{{"ok":true}}"#).unwrap();
                }
                line.clear();
            }
            ops
        });

        let mut session = Session::new(
            Conn {
                reader: BufReader::new(ours),
                timeout: Duration::from_secs(5),
            },
            false,
        );

        // 1. Passive Session::get suppresses Request::Memo.
        session.set_passive(true);
        assert_eq!(
            session.get("p.cached", None).unwrap(),
            Some(serde_json::json!("cached"))
        );

        // 2. Direct Fetch::memo on a passive Session is a no-op (defense-in-depth).
        let write = resolve::MemoWrite {
            key: "p.cached".into(),
            path: None,
            hash: 1,
            data: Some(serde_json::json!("cached")),
            watch: Vec::new(),
            ttl: None,
            log: Vec::new(),
            persist: None,
            render_ms: None,
        };
        resolve::Fetch::memo(&mut session, &write).unwrap();

        // 3. Inputs { passive: true } suppresses Request::Memo even when Session::passive is false.
        session.set_passive(false);
        let env = std::collections::HashMap::new();
        let passive_inputs = resolve::Inputs {
            cwd: "/",
            env: &env,
            slot: resolve::Slot::Global,
            force: false,
            wait: Wait::Budget,
            allow_exec: false,
            now: crate::engine::clock_now(),
            passive: true,
        };
        assert_eq!(
            resolve::resolve("p.cached", &passive_inputs, &mut session).unwrap(),
            Some(serde_json::json!("cached"))
        );

        // 4. Control: non-passive Session::get emits Request::Memo.
        assert_eq!(
            session.get("p.cached", None).unwrap(),
            Some(serde_json::json!("cached"))
        );
        drop(session);

        let ops = fake.join().unwrap();
        assert_eq!(ops, vec!["get", "get", "get", "memo"]);
    }

    #[test]
    fn event_stream_shutdown_handle_unblocks_next_event() {
        let (ours, _daemon) = UnixStream::pair().expect("a pair");
        let mut stream = EventStream::new(ours, None).expect("event stream");
        let shutdown = stream.shutdown_handle().expect("shutdown handle");
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();

        let reader = std::thread::spawn(move || {
            let _ = started_tx.send(());
            let res = stream.next_event();
            let _ = done_tx.send(res);
        });

        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(
            matches!(
                done_rx.recv_timeout(Duration::from_millis(25)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ),
            "next_event must block while the stream is open"
        );
        shutdown.shutdown();

        let res = done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("shutdown must unblock EventStream::next_event");
        assert_eq!(res.unwrap(), None);
        reader.join().unwrap();
    }
}
