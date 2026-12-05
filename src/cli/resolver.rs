//! The shared resolver: one process per user (per daemon socket) that answers
//! `comb get` and `comb eval` for shells, so a call from a shell costs a pipe
//! round trip rather than a process start. Design:
//! `docs/superpowers/specs/2026-11-15-shell-resolver-design.md`.
//!
//! A shell attaches once (`comb resolver attach --pid $$`, run by the wrapper
//! `comb init <shell>` prints) and is given three FIFOs: requests, responses,
//! and a lock holding one token byte. A call takes the token, writes a
//! request frame, reads its response frame and puts the token back, so two
//! processes of one shell (a subshell, a background job) never interleave.
//!
//! The resolver holds no caller's env. It hands each request to a worker,
//! a process it forked, which takes the request's env, directory and
//! terminals, runs the command exactly as `comb` would (the binary's own code
//! path), writes back stdout, stderr and the exit code, and puts its own env
//! and directory back for the next. A slow request holds up only its worker;
//! at most [`WORKERS`] run at once. The resolver stays single-threaded, so
//! forking it is safe. (A fork per request was tried first: 2.2 ms a call
//! against 1.2 for a warm worker, the difference copy-on-write faults and
//! cold caches in every child.)
//!
//! Frames are NUL-terminated fields. A request: `1`, id, cwd, whether stdout
//! and stderr are terminals (`0`/`1`), argc, the args, then
//! the env: `kv` and `NAME=VALUE` fields ended by an empty one, or `bash`
//! and the text of `export -p` ([`bash_exports`]). A response: id, the exit
//! code (or `fallback`: run the binary), stdout, stderr.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// What answers one request in a child: the command's exit code, or `None`
/// when the binary must run it instead (not `get`/`eval`, a usage error).
pub type Answer = fn(Vec<OsString>) -> Option<u8>;

/// The resolver exits after this long with no shell attached.
const IDLE: Duration = Duration::from_secs(600);

/// The resolver's socket, beside the daemon's.
pub fn socket_for(daemon_socket: &Path) -> PathBuf {
    daemon_socket.with_file_name("resolver.sock")
}

/// The variables every request sends: what `comb get` and `comb eval` read
/// of the process environment itself, outside any render (the config's and
/// the socket's paths, `--strict`, colour). What a render reads, the
/// template library's own reads included (`~`, `which`, `TZ`, colour depth),
/// is tracked ([`libbeachcomber::env::Track`]) and learned per request.
pub const ALWAYS: &[&str] = &[
    "HOME",
    "XDG_CONFIG_HOME",
    "BEACHCOMBER_SOCKET",
    "BEACHCOMBER_STRICT",
    "NO_COLOR",
];

/// What the template library reads of a render's env itself, which no
/// config text names: sent until a request has learned what it reads.
const LIBRARY: &[&str] = &["PATH", "TZ", "TERM", "COLORTERM"];

/// The variables a shell sends with each request: [`ALWAYS`], and every name
/// the config's text reads as `env.NAME` or `env['NAME']`. Over-reading is
/// harmless; a name missed (a template `put` later, a computed name) makes
/// the request come back for the whole environment, so never a wrong answer.
pub fn env_names(config: &crate::config::Config) -> Vec<String> {
    let mut names: std::collections::BTreeSet<String> = ALWAYS
        .iter()
        .chain(LIBRARY)
        .map(|n| n.to_string())
        .collect();
    let mut stack: Vec<&toml::Value> = config.composed_layers().iter().map(|(_, v)| v).collect();
    while let Some(v) = stack.pop() {
        match v {
            toml::Value::String(text) => scan_env_refs(text, &mut names),
            toml::Value::Array(a) => stack.extend(a),
            toml::Value::Table(t) => stack.extend(t.values()),
            _ => {}
        }
    }
    names.into_iter().collect()
}

/// Add each `env.NAME` and `env['NAME']` (or `"NAME"`) in `text` to `names`.
fn scan_env_refs(text: &str, names: &mut std::collections::BTreeSet<String>) {
    let ident = |s: &str| {
        let n = s
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
            .count();
        (n > 0 && !s.as_bytes()[0].is_ascii_digit()).then(|| s[..n].to_string())
    };
    let mut rest = text;
    while let Some(at) = rest.find("env") {
        let before = rest[..at].bytes().next_back();
        let after = rest[at + 3..].trim_start();
        rest = &rest[at + 3..];
        if before.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_') {
            continue;
        }
        let name = if let Some(a) = after.strip_prefix('.') {
            ident(a.trim_start())
        } else if let Some(a) = after.strip_prefix('[') {
            let a = a.trim_start();
            a.strip_prefix(['\'', '"']).and_then(ident)
        } else {
            None
        };
        names.extend(name);
    }
}

/// One request, parsed.
#[derive(Debug, PartialEq)]
pub struct Request {
    pub id: Vec<u8>,
    pub cwd: PathBuf,
    pub terminals: (bool, bool),
    pub args: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
    /// `Some`: `env` is only these of the caller's variables (each set, or
    /// known unset), the `part` form; `None`: the whole environment.
    pub covered: Option<Vec<String>>,
    /// The binary must answer this one (bash exported functions with it).
    pub binary: bool,
}

/// The first whole request in `buf` and the bytes it took, `None` until one
/// is all there, `Err` for a frame this resolver cannot read.
pub fn parse(buf: &[u8]) -> Result<Option<(Request, usize)>, String> {
    let mut fields = Fields { buf, at: 0 };
    let Some(version) = fields.next() else {
        return Ok(None);
    };
    if version != b"1" {
        return Err(format!(
            "unknown frame version {:?}",
            String::from_utf8_lossy(version)
        ));
    }
    let head: Option<Vec<&[u8]>> = (0..5).map(|_| fields.next()).collect();
    let Some(head) = head else { return Ok(None) };
    let argc: usize = std::str::from_utf8(head[4])
        .ok()
        .and_then(|n| n.parse().ok())
        .ok_or("argc is not a number")?;
    let mut args = Vec::with_capacity(argc);
    for _ in 0..argc {
        let Some(arg) = fields.next() else {
            return Ok(None);
        };
        args.push(OsString::from_vec(arg.to_vec()));
    }
    let mut covered = None;
    let mut binary = false;
    let Some(kind) = fields.next() else {
        return Ok(None);
    };
    let env = match kind {
        b"kv" => {
            let mut env = Vec::new();
            loop {
                let Some(entry) = fields.next() else {
                    return Ok(None);
                };
                if entry.is_empty() {
                    break;
                }
                let eq = entry
                    .iter()
                    .position(|&b| b == b'=')
                    .ok_or("env entry without =")?;
                env.push((
                    OsString::from_vec(entry[..eq].to_vec()),
                    OsString::from_vec(entry[eq + 1..].to_vec()),
                ));
            }
            env
        }
        // `export -p`, `declare -Fx` (exported functions, which only the
        // binary can hand on as bash does: any, and it answers), and `_`.
        b"bash" => {
            let (Some(text), Some(functions), Some(underscore)) =
                (fields.next(), fields.next(), fields.next())
            else {
                return Ok(None);
            };
            binary = !functions.is_empty();
            let mut env = bash_exports(text)?;
            env.push(("_".into(), OsString::from_vec(underscore.to_vec())));
            env
        }
        // The names asked for, space-separated, then `declare -p` of them.
        b"decl" => {
            let (Some(names), Some(text)) = (fields.next(), fields.next()) else {
                return Ok(None);
            };
            let names = std::str::from_utf8(names).map_err(|_| "a name is not UTF-8")?;
            covered = Some(names.split_ascii_whitespace().map(str::to_string).collect());
            bash_declared(text)?
        }
        // `NAME=VALUE` for a variable set, `NAME` for one asked for and unset.
        b"part" => {
            let mut env = Vec::new();
            let mut names = Vec::new();
            loop {
                let Some(entry) = fields.next() else {
                    return Ok(None);
                };
                if entry.is_empty() {
                    break;
                }
                let (name, value) = match entry.iter().position(|&b| b == b'=') {
                    Some(eq) => (&entry[..eq], Some(&entry[eq + 1..])),
                    None => (entry, None),
                };
                let name = String::from_utf8(name.to_vec()).map_err(|_| "a name is not UTF-8")?;
                if let Some(value) = value {
                    env.push((OsString::from(&name), OsString::from_vec(value.to_vec())));
                }
                names.push(name);
            }
            covered = Some(names);
            env
        }
        other => {
            return Err(format!(
                "unknown env form {:?}",
                String::from_utf8_lossy(other)
            ));
        }
    };
    let request = Request {
        id: head[0].to_vec(),
        cwd: PathBuf::from(OsString::from_vec(head[1].to_vec())),
        terminals: (head[2] == b"1", head[3] == b"1"),
        args,
        env,
        covered,
        binary,
    };
    Ok(Some((request, fields.at)))
}

/// The variables bash's `export -p` lists, with a value: one
/// `declare -<flags> NAME="value"` per variable (`export NAME=…` in POSIX
/// mode), the value in double quotes with `\"`, `\\`, `` \` `` and `\$`
/// escaped, or in `$'…'` when it holds a control character. A name with no
/// value is exported but unset: the binary would not see it, so neither does
/// the request.
pub fn bash_exports(text: &[u8]) -> Result<Vec<(OsString, OsString)>, String> {
    Ok(bash_declarations(text)?
        .into_iter()
        .filter_map(|d| Some((OsString::from_vec(d.name), OsString::from_vec(d.value?))))
        .collect())
}

/// What bash's `declare -p NAME…` says of the variables a process it starts
/// would see: those exported (`x`) and not arrays (`a`, `A`), which bash never
/// exports, with a value.
pub fn bash_declared(text: &[u8]) -> Result<Vec<(OsString, OsString)>, String> {
    Ok(bash_declarations(text)?
        .into_iter()
        .filter(|d| d.flags.contains(&b'x') && !d.flags.iter().any(|f| matches!(f, b'a' | b'A')))
        .filter_map(|d| Some((OsString::from_vec(d.name), OsString::from_vec(d.value?))))
        .collect())
}

/// One line of `declare -p` / `export -p`.
struct Declaration {
    flags: Vec<u8>,
    name: Vec<u8>,
    /// `None`: declared with no value. An array's is `None` too.
    value: Option<Vec<u8>>,
}

fn bash_declarations(text: &[u8]) -> Result<Vec<Declaration>, String> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        let (flags, after) = if let Some(r) = rest.strip_prefix(b"declare -") {
            let space = r
                .iter()
                .position(|&b| b == b' ')
                .ok_or("declare without a name")?;
            (r[..space].to_vec(), &r[space + 1..])
        } else if let Some(r) = rest.strip_prefix(b"export ") {
            (b"x".to_vec(), r)
        } else {
            return Err("not declare -p output".into());
        };
        at = text.len() - after.len();
        let name_len = after
            .iter()
            .position(|&b| b == b'=' || b == b'\n')
            .unwrap_or(after.len());
        let name = after[..name_len].to_vec();
        at += name_len;
        if text.get(at) != Some(&b'=') {
            at += 1;
            out.push(Declaration {
                flags,
                name,
                value: None,
            });
            continue;
        }
        at += 1;
        let value = match &text[at..] {
            [b'(', ..] => {
                at += array_len(&text[at..])?;
                None
            }
            [b'"', body @ ..] => {
                let (v, used) = double_quoted(body)?;
                at += used + 1;
                Some(v)
            }
            [b'$', b'\'', body @ ..] => {
                let (v, used) = ansi_c(body)?;
                at += used + 2;
                Some(v)
            }
            _ => return Err("unquoted value".into()),
        };
        if text.get(at) == Some(&b'\n') {
            at += 1;
        }
        out.push(Declaration { flags, name, value });
    }
    Ok(out)
}

/// The length of an array's `(…)`: `[key]=value` pairs, each key bare or in
/// double quotes and each value quoted as a scalar's is, up to the `)`.
fn array_len(text: &[u8]) -> Result<usize, String> {
    let mut i = 1;
    loop {
        while text.get(i) == Some(&b' ') {
            i += 1;
        }
        match text.get(i) {
            None => return Err("unterminated array".into()),
            Some(b')') => return Ok(i + 1),
            Some(b'[') => {
                i += 1;
                if text.get(i) == Some(&b'"') {
                    i += 1 + double_quoted(&text[i + 1..])?.1;
                } else {
                    i += text[i..]
                        .iter()
                        .position(|&b| b == b']')
                        .ok_or("unterminated key")?;
                }
                if text.get(i..i + 2) != Some(b"]=") {
                    return Err("bad array key".into());
                }
                i += 2;
                i += match &text[i..] {
                    [b'"', body @ ..] => 1 + double_quoted(body)?.1,
                    [b'$', b'\'', body @ ..] => 2 + ansi_c(body)?.1,
                    _ => return Err("unquoted array value".into()),
                };
            }
            Some(_) => return Err("bad array".into()),
        }
    }
}

/// A `"…"` body up to its closing quote, unescaped, and the bytes it took.
fn double_quoted(body: &[u8]) -> Result<(Vec<u8>, usize), String> {
    let mut value = Vec::new();
    let mut i = 0;
    loop {
        match body.get(i) {
            None => return Err("unterminated \"".into()),
            Some(b'"') => return Ok((value, i + 1)),
            Some(b'\\') if matches!(body.get(i + 1), Some(b'"' | b'\\' | b'`' | b'$')) => {
                value.push(body[i + 1]);
                i += 2;
            }
            Some(&b) => {
                value.push(b);
                i += 1;
            }
        }
    }
}

/// A `$'…'` body up to its closing quote, its escapes decoded, and the bytes
/// it took.
fn ansi_c(body: &[u8]) -> Result<(Vec<u8>, usize), String> {
    let mut value = Vec::new();
    let mut i = 0;
    let digits = |from: usize, radix: u32, max: usize| {
        let n = body[from..]
            .iter()
            .take(max)
            .take_while(|b| (**b as char).is_digit(radix))
            .count();
        let v = std::str::from_utf8(&body[from..from + n])
            .ok()
            .and_then(|s| u32::from_str_radix(s, radix).ok());
        (v, n)
    };
    loop {
        match body.get(i) {
            None => return Err("unterminated $'".into()),
            Some(b'\'') => return Ok((value, i + 1)),
            Some(b'\\') => {
                let Some(&e) = body.get(i + 1) else {
                    return Err("unterminated $'".into());
                };
                i += 2;
                let simple = match e {
                    b'n' => Some(b'\n'),
                    b't' => Some(b'\t'),
                    b'r' => Some(b'\r'),
                    b'a' => Some(7),
                    b'b' => Some(8),
                    b'e' | b'E' => Some(27),
                    b'f' => Some(12),
                    b'v' => Some(11),
                    b'\\' | b'\'' | b'"' | b'?' => Some(e),
                    _ => None,
                };
                if let Some(b) = simple {
                    value.push(b);
                    continue;
                }
                let (v, n, unicode) = match e {
                    b'0'..=b'7' => {
                        let (v, n) = digits(i - 1, 8, 3);
                        (v, n - 1, false)
                    }
                    b'x' => {
                        let (v, n) = digits(i, 16, 2);
                        (v, n, false)
                    }
                    b'u' => {
                        let (v, n) = digits(i, 16, 4);
                        (v, n, true)
                    }
                    b'U' => {
                        let (v, n) = digits(i, 16, 8);
                        (v, n, true)
                    }
                    b'c' => {
                        let c = *body.get(i).ok_or("unterminated $'")?;
                        (Some(u32::from(c & 0x1f)), 1, false)
                    }
                    _ => {
                        value.extend([b'\\', e]);
                        continue;
                    }
                };
                let v = v.ok_or("bad escape")?;
                i += n;
                if unicode {
                    let c = char::from_u32(v).ok_or("bad \\u escape")?;
                    value.extend(c.to_string().bytes());
                } else {
                    value.push(v as u8);
                }
            }
            Some(&b) => {
                value.push(b);
                i += 1;
            }
        }
    }
}

struct Fields<'a> {
    buf: &'a [u8],
    at: usize,
}

impl<'a> Fields<'a> {
    fn next(&mut self) -> Option<&'a [u8]> {
        let rest = &self.buf[self.at..];
        let end = rest.iter().position(|&b| b == 0)?;
        self.at += end + 1;
        Some(&rest[..end])
    }
}

/// The response asking for the request again with the whole environment: a
/// partial one lacked a variable the answer needed.
pub fn response_env(id: &[u8]) -> Vec<u8> {
    let mut out = id.to_vec();
    out.extend_from_slice(b"\0env\0\0\0\0");
    out
}

/// A response frame: id, the exit code (or `fallback`), stdout, stderr, and
/// the variables of those sent that the answer read, space-separated: what a
/// shell need send for the same request next time. Output holding a NUL
/// cannot be framed: the binary runs it.
pub fn response_used(
    id: &[u8],
    code: Option<u8>,
    stdout: &[u8],
    stderr: &[u8],
    used: &[String],
) -> Vec<u8> {
    let code = match code {
        Some(c) if !stdout.contains(&0) && !stderr.contains(&0) => c.to_string(),
        _ => return response(id, None, b"", b""),
    };
    let used = used.join(" ");
    let mut out = Vec::with_capacity(id.len() + stdout.len() + stderr.len() + used.len() + 16);
    for field in [id, code.as_bytes(), stdout, stderr, used.as_bytes()] {
        out.extend_from_slice(field);
        out.push(0);
    }
    out
}

/// [`response_used`] with no variables named.
pub fn response(id: &[u8], code: Option<u8>, stdout: &[u8], stderr: &[u8]) -> Vec<u8> {
    if code.is_some() && !stdout.contains(&0) && !stderr.contains(&0) {
        return response_used(id, code, stdout, stderr, &[]);
    }
    let mut out = id.to_vec();
    out.extend_from_slice(b"\0fallback\0\0\0\0");
    out
}

/// Print the paths for shell `pid`, one per line (the request, response and
/// lock FIFOs, the reply file, the seen file), then the resolver's pid, the env names to send by default and the
/// ones to send always ([`ALWAYS`]), the learned map's file and the
/// heartbeat file ([`ALIVE`]), starting the
/// resolver for `daemon_socket` first if none serves it.
pub fn attach(daemon_socket: &Path, pid: i32) -> Result<String, String> {
    let socket = socket_for(daemon_socket);
    let mut stream = match UnixStream::connect(&socket) {
        Ok(s) => s,
        Err(_) => start(daemon_socket, &socket)?,
    };
    writeln!(stream, "attach {pid}").map_err(|e| e.to_string())?;
    let mut reply = String::new();
    stream
        .read_to_string(&mut reply)
        .map_err(|e| e.to_string())?;
    if reply.lines().count() != 10 {
        return Err(format!("resolver refused: {reply}"));
    }
    Ok(reply)
}

/// Start `comb resolver serve` in a session of its own and wait for its socket.
fn start(daemon_socket: &Path, socket: &Path) -> Result<UnixStream, String> {
    let binary = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut cmd = std::process::Command::new(binary);
    cmd.args(["--socket".as_ref(), daemon_socket.as_os_str()])
        .args(["resolver", "serve"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    use std::os::unix::process::CommandExt;
    // SAFETY: `setsid` is async-signal-safe and runs between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    cmd.spawn()
        .map_err(|e| format!("could not start the resolver: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Ok(s) = UnixStream::connect(socket) {
            return Ok(s);
        }
        if Instant::now() > deadline {
            return Err("the resolver did not start".into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// One attached shell's FIFOs, and the responses waiting to be written to it.
struct Shell {
    pid: i32,
    req: std::fs::File,
    resp: std::fs::File,
    _lock: std::fs::File,
    /// Each reply, written whole at its start: the shell reads it in one go
    /// (a FIFO is read a byte at a time by `read -d ''`), when a byte on
    /// `resp` says it is there. What lies past a shorter reply is an older
    /// one's and is never read: the fields end before it.
    reply: std::fs::File,
    paths: [PathBuf; 5],
    buf: Vec<u8>,
    out: Vec<u8>,
}

impl Drop for Shell {
    fn drop(&mut self) {
        for p in &self.paths {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// A worker process: answers one request at a time, as the caller.
struct Worker {
    pid: i32,
    sock: UnixStream,
    /// The request it is on, if any: a worker answers, then finishes (memos
    /// written back) and says it is ready.
    busy: Option<Job>,
    /// The request sent it after it answered `busy` and before it said it was
    /// ready, which it reads next: a shell's next request most often comes
    /// in that gap, and a warm worker answers it sooner than a new one.
    next: Option<Job>,
    buf: Vec<u8>,
    /// Requests sent it: it is let go after [`REQUESTS`], once idle.
    served: usize,
    /// The shells (by serial) whose reply file and response FIFO it holds:
    /// it answers those itself, with no hop through the resolver.
    holds: std::collections::HashSet<u64>,
}

/// How often the resolver touches its heartbeat file, `alive`, beside its
/// socket: a shell that cannot hold a FIFO open between calls (fish) opens
/// one by path for each, which blocks for ever if no resolver reads it, so it
/// checks first that the file was touched lately.
const ALIVE: Duration = Duration::from_millis(250);

/// At most this many requests' learned variables are kept.
const LEARNED: usize = 512;

/// A worker is let go after this many requests, so what a long-lived process
/// accumulates (a leak, a cache) cannot grow without end.
const REQUESTS: usize = 50_000;

/// One request a worker has: the shell (by serial), the request id, whether
/// it has been answered, and its key in the learned map ([`learn_key`]) when
/// it sent only some variables (its answer says which it read).
struct Job {
    shell: u64,
    id: Vec<u8>,
    replied: bool,
    learning: Option<String>,
}

/// At most this many workers; a request that finds every one busy waits.
const WORKERS: usize = 8;

/// Serve shells until none has been attached for [`IDLE`]. Exits quietly if
/// another resolver already serves the socket.
pub fn serve(daemon_socket: &Path, answer: Answer) -> Result<(), String> {
    let socket = socket_for(daemon_socket);
    let dir = socket
        .parent()
        .ok_or("no directory for the resolver")?
        .to_path_buf();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    if UnixStream::connect(&socket).is_ok() {
        return Ok(());
    }
    let _ = std::fs::remove_file(&socket);
    // A write to a worker or shell that has gone is an error to handle, not
    // the end of the resolver (`main` puts SIGPIPE back to its default).
    // SAFETY: setting a signal's disposition.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN) };
    let listener = UnixListener::bind(&socket).map_err(|e| e.to_string())?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    // A resolver starting holds no shell: any shell's files here are left
    // over (a resolver killed, a shell that wrote to a FIFO already gone).
    for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with("shell-") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    // shortcut: read once, at start; a name the config gains later only makes
    // its reads come back for the whole env. Re-read on a config change if
    // that ever shows in a profile.
    let names = env_names(&crate::config::Config::load());
    // What each request read, by its arguments, from every shell: in a file
    // each shell loads at its prompt, so what one learns (a subshell's `$(…)`
    // included, which cannot tell its parent) every one sends next time.
    let learned_path = dir.join("learned");
    let mut learned: std::collections::BTreeMap<String, String> = Default::default();
    let _ = std::fs::remove_file(&learned_path);
    // The config's inputs, watched here for every worker: each request carries
    // the generation, and a worker whose config is of it uses it as it is.
    let config_path = crate::config::Config::config_path();
    let mut config_watch = crate::config::compiled::Watch::of(&config_path);
    let mut generation: u64 = 0;
    let alive = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(dir.join("alive"))
        .map_err(|e| e.to_string())?;
    let mut touched = Instant::now();
    // One read buffer for the loop, not one zeroed per read.
    let mut chunk = vec![0u8; 65536];
    let mut shells: Vec<(u64, Shell)> = Vec::new();
    let mut workers: Vec<Worker> = Vec::new();
    let mut queue: std::collections::VecDeque<(u64, Request, Vec<u8>)> = Default::default();
    let mut serial = 0u64;
    let mut idle_since = Instant::now();
    // The resolver lives no longer than its daemon: once one has served the
    // socket and none does, it goes (a shell's next call starts both anew).
    let (mut seen_daemon, mut checked) = (false, Instant::now());
    // Nor longer than its binary: after an upgrade the next call re-attaches
    // to a resolver of the new one, so a shell never gets an old comb's answer.
    let binary = std::env::current_exe().ok();
    let stamp_of = |p: &Option<PathBuf>| {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::metadata(p.as_ref()?).ok()?;
        Some((m.ino(), m.mtime(), m.mtime_nsec(), m.len()))
    };
    let built = stamp_of(&binary);
    let binary_watch = binary
        .clone()
        .and_then(|b| crate::config::compiled::Watch::paths(vec![b], false));
    loop {
        let mut fds: Vec<libc::pollfd> = Vec::new();
        let mut poll_fd = |fd, events| {
            fds.push(libc::pollfd {
                fd,
                events,
                revents: 0,
            });
        };
        poll_fd(listener.as_raw_fd(), libc::POLLIN);
        for (_, s) in &shells {
            poll_fd(s.req.as_raw_fd(), libc::POLLIN);
            poll_fd(
                s.resp.as_raw_fd(),
                if s.out.is_empty() { 0 } else { libc::POLLOUT },
            );
        }
        for w in &workers {
            poll_fd(w.sock.as_raw_fd(), libc::POLLIN);
        }
        // Last: the binary's watch, then the config's, which only this loop
        // waits on.
        if let Some(w) = &binary_watch {
            poll_fd(w.fd(), libc::POLLIN);
        }
        if let Some(w) = &config_watch {
            poll_fd(w.fd(), libc::POLLIN);
        }
        let base_watch = 1 + 2 * shells.len() + workers.len();
        let binary_at = base_watch;
        let config_at = base_watch + usize::from(binary_watch.is_some());
        // macOS announces nothing (to poll or kqueue) for a write to a FIFO
        // as big as its buffer (16 KB, a whole env) or bigger, though the bytes
        // arrive: the wrappers write less at a time, and as a safety net every
        // shell's FIFO is read on every pass, which comes at least this often.
        // While a request is half read, sooner.
        let partial = shells.iter().any(|(_, s)| !s.buf.is_empty());
        let wait = if partial { 1 } else { 250 };
        // SAFETY: `fds` is a valid array of `fds.len()` pollfds.
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, wait) };
        let ready = |i: usize, ev: i16| fds[i].revents & (ev | libc::POLLHUP | libc::POLLERR) != 0;
        // What was polled: a shell attached or a worker spawned below waits
        // for the next pass.
        let (polled_shells, polled_workers) = (shells.len(), workers.len());
        // A config input changed: a new generation, before any request below
        // is dispatched (an edit made before a call is seen by that call),
        // and a fresh watch, of what the inputs are now.
        if config_watch.is_some() && ready(config_at, libc::POLLIN) {
            generation += 1;
            config_watch = crate::config::compiled::Watch::of(&config_path);
        }

        if ready(0, libc::POLLIN) {
            while let Ok((stream, _)) = listener.accept() {
                serial += 1;
                if let Some(shell) = attach_one(stream, &dir, serial, &names) {
                    // The same process attaching again (a lost token, `exec
                    // bash`): its earlier FIFOs are done with.
                    for (_, old) in shells.iter_mut().filter(|(_, o)| o.pid == shell.pid) {
                        old.pid = 0;
                    }
                    shells.push((serial, shell));
                }
            }
        }
        for (i, (id, shell)) in shells.iter_mut().take(polled_shells).enumerate() {
            // Read whether or not poll said so (see above): a read that finds
            // nothing costs one syscall.
            match drain(shell, &mut chunk) {
                Some(requests) => {
                    for (request, frame) in requests {
                        queue.push_back((*id, request, frame));
                    }
                }
                // Out of step (a wrapper of another version, say): let it go.
                // Its FIFOs close, its read sees the end, and it runs the
                // binary and attaches afresh.
                None => shell.pid = 0,
            }
            if ready(2 + 2 * i, libc::POLLOUT) {
                flush(shell);
            }
        }
        let base = 1 + 2 * polled_shells;
        let mut dead = Vec::new();
        for (i, w) in workers.iter_mut().take(polled_workers).enumerate() {
            if !ready(base + i, libc::POLLIN) {
                continue;
            }
            let Some(frames) = collect(w, &mut chunk) else {
                dead.push(i);
                continue;
            };
            for frame in frames {
                if frame.is_empty() {
                    // Ready: on to the request sent it meanwhile, if any.
                    w.busy = w.next.take();
                    continue;
                }
                // A worker answered, so it reached (or started) the daemon.
                seen_daemon = true;
                let Some(job) = w.busy.as_mut() else {
                    continue;
                };
                job.replied = true;
                if let Some(key) = job.learning.take()
                    && let Some(used) = used_of(&frame)
                    && learned.get(&key) != Some(&used)
                {
                    // Bounded: keys carry arguments (paths, templates).
                    if learned.len() >= LEARNED && !learned.contains_key(&key) {
                        learned.clear();
                    }
                    learned.insert(key, used);
                    write_learned(&learned_path, &learned);
                }
                // The worker answered the shell itself; this copy is for the
                // job and what it learned.
            }
        }
        // A worker that died answers its request with "run the binary".
        if !dead.is_empty() {
            reap();
        }
        for i in dead.into_iter().rev() {
            let w = workers.remove(i);
            for job in [w.busy, w.next].into_iter().flatten() {
                if !job.replied
                    && let Some((_, s)) = shells.iter_mut().find(|(id, _)| *id == job.shell)
                {
                    answer_shell(s, &response(&job.id, None, b"", b""));
                }
            }
        }
        workers.retain(|w| w.busy.is_some() || w.served < REQUESTS);
        // An upgraded binary is noticed before the old one answers anything:
        // the resolver goes, the shells' reads see their FIFOs close, and the
        // binary answers. Watched where it can be; else stamped per request.
        let upgraded = !queue.is_empty()
            && match &binary_watch {
                Some(_) => ready(binary_at, libc::POLLIN),
                None => stamp_of(&binary) != built,
            };
        if upgraded {
            queue.clear();
        }
        while let Some((sid, request, frame)) = queue.pop_front() {
            if request.binary {
                if let Some((_, s)) = shells.iter_mut().find(|(id, _)| *id == sid) {
                    answer_shell(s, &response(&request.id, None, b"", b""));
                }
                continue;
            }
            let told = config_watch.as_ref().map_or(u64::MAX, |_| generation);
            let shell_fds = shells
                .iter()
                .find(|(id, _)| *id == sid)
                .map(|(_, s)| [s.reply.as_raw_fd(), s.resp.as_raw_fd()]);
            match dispatch(&mut workers, &request, &frame, sid, shell_fds, answer, told) {
                Dispatch::Sent => {}
                Dispatch::AllBusy => {
                    queue.push_front((sid, request, frame));
                    break;
                }
                Dispatch::Failed => {
                    if let Some((_, s)) = shells.iter_mut().find(|(id, _)| *id == sid) {
                        answer_shell(s, &response(&request.id, None, b"", b""));
                    }
                }
            }
        }
        // A shell dropped for a frame it garbled goes now; one whose process
        // has gone, at the once-a-second look below.
        forget_gone(&mut shells, &mut workers, |s| s.pid > 0);
        if !shells.is_empty() {
            idle_since = Instant::now();
        }
        if touched.elapsed() >= ALIVE {
            touched = Instant::now();
            let _ = alive.set_modified(std::time::SystemTime::now());
        }
        let mut go = upgraded;
        if checked.elapsed() >= Duration::from_secs(1) {
            checked = Instant::now();
            // SAFETY: signal 0 only checks that the pid exists.
            forget_gone(
                &mut shells,
                &mut workers,
                |s| unsafe { libc::kill(s.pid, 0) } == 0,
            );
            // Workers let go (recycled, or with the resolver's socket closed).
            reap();
            let serving = libbeachcomber::spawn::is_serving(daemon_socket);
            go |= seen_daemon && !serving || stamp_of(&binary) != built;
            seen_daemon |= serving;
        }
        if go || idle_since.elapsed() > IDLE {
            let _ = std::fs::remove_file(&socket);
            let _ = std::fs::remove_file(dir.join("alive"));
            for w in &workers {
                // SAFETY: a worker this process forked.
                unsafe { libc::kill(w.pid, libc::SIGTERM) };
            }
            return Ok(());
        }
    }
}

/// A request's key in the learned map: its arguments as the wrapper joins
/// them (`k$*`, space-separated).
fn learn_key(args: &[OsString]) -> String {
    let joined: Vec<String> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    format!("k{}", joined.join(" "))
}

/// The variables an answer says it read (its last field), if it is an answer
/// (not `fallback` or `env`).
fn used_of(frame: &[u8]) -> Option<String> {
    let fields: Vec<&[u8]> = frame.split(|&b| b == 0).collect();
    // id, code, stdout, stderr, used, and the empty tail.
    let [_, code, _, _, used, b""] = fields.as_slice() else {
        return None;
    };
    std::str::from_utf8(code).ok()?.parse::<u8>().ok()?;
    String::from_utf8(used.to_vec()).ok()
}

/// `learned` as the wrappers read it: key and names, each NUL-terminated,
/// written whole and renamed into place.
fn write_learned(path: &Path, learned: &std::collections::BTreeMap<String, String>) {
    let mut bytes = Vec::new();
    for (k, v) in learned {
        for f in [k.as_bytes(), v.as_bytes()] {
            bytes.extend_from_slice(f);
            bytes.push(0);
        }
    }
    let tmp = path.with_extension("tmp");
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(&bytes));
    if written.is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

enum Dispatch {
    Sent,
    AllBusy,
    Failed,
}

/// Send `frame` to an idle worker, spawning one if none is idle and there is
/// room. A worker that cannot take it is gone: it is dropped and the next tried.
fn dispatch(
    workers: &mut Vec<Worker>,
    request: &Request,
    frame: &[u8],
    shell: u64,
    shell_fds: Option<[i32; 2]>,
    answer: Answer,
    generation: u64,
) -> Dispatch {
    loop {
        // The worker finishing this shell's last request (its memos land
        // before this reads them, as the binary's would); else an idle one;
        // else one finishing another's; else a new one; else wait. A frame
        // that may not fit a socket's buffer (a whole env) goes only to a
        // worker that is reading, or the write would hold up the resolver.
        let finishing = |same: bool| {
            workers.iter().position(|w| {
                w.next.is_none()
                    && w.busy
                        .as_ref()
                        .is_some_and(|j| j.replied && (j.shell == shell) == same)
            })
        };
        let small = frame.len() <= 4096;
        let mine = finishing(true);
        let idle = workers.iter().position(|w| w.busy.is_none());
        let pick = match mine {
            Some(i) if small => Some(i),
            // Its own worker is busy with a frame too big to queue: wait for it.
            Some(_) => return Dispatch::AllBusy,
            None => idle.or_else(|| finishing(false).filter(|_| small)),
        };
        let i = match pick {
            Some(i) => i,
            None if workers.len() < WORKERS => match spawn_worker(answer) {
                Some(w) => {
                    workers.push(w);
                    workers.len() - 1
                }
                None => return Dispatch::Failed,
            },
            None => return Dispatch::AllBusy,
        };
        let w = &mut workers[i];
        // The config's generation ([`crate::config::compiled::set_generation`],
        // `u64::MAX` for none), the length, the frame.
        let head = header(generation, frame.len() as u64, shell);
        // The shell's reply file and response FIFO, with the header, the
        // first time this worker answers it.
        let fds = (!w.holds.contains(&shell)).then_some(shell_fds).flatten();
        let sent = send_fds(&w.sock, &head, fds).and_then(|()| (&w.sock).write_all(frame));
        if sent.is_ok() && fds.is_some() {
            w.holds.insert(shell);
        }
        if sent.is_ok() {
            let job = Job {
                shell,
                id: request.id.clone(),
                replied: false,
                learning: Some(learn_key(&request.args)),
            };
            if w.busy.is_none() {
                w.busy = Some(job);
            } else {
                w.next = Some(job);
            }
            w.served += 1;
            return Dispatch::Sent;
        }
        workers.remove(i);
    }
}

/// What the resolver tells a worker before a frame: the config's generation,
/// the frame's length (`u64::MAX`: no frame, forget the shell), the shell.
fn header(generation: u64, len: u64, shell: u64) -> [u8; 24] {
    let mut head = [0u8; 24];
    head[..8].copy_from_slice(&generation.to_le_bytes());
    head[8..16].copy_from_slice(&len.to_le_bytes());
    head[16..].copy_from_slice(&shell.to_le_bytes());
    head
}

/// Write `bytes` to `sock`, `fds` riding along (SCM_RIGHTS).
fn send_fds(sock: &UnixStream, bytes: &[u8], fds: Option<[i32; 2]>) -> std::io::Result<()> {
    let Some(fds) = fds else {
        return (&*sock).write_all(bytes);
    };
    let space = unsafe { libc::CMSG_SPACE(std::mem::size_of_val(&fds) as u32) } as usize;
    let mut control = vec![0u8; space];
    let mut iov = libc::iovec {
        iov_base: bytes.as_ptr() as *mut libc::c_void,
        iov_len: bytes.len(),
    };
    // SAFETY: a msghdr over one iovec and a control buffer sized by
    // CMSG_SPACE for two fds, filled in through the CMSG macros.
    let n = unsafe {
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = control.as_mut_ptr().cast();
        msg.msg_controllen = space as _;
        let cmsg = libc::CMSG_FIRSTHDR(&msg);
        (*cmsg).cmsg_level = libc::SOL_SOCKET;
        (*cmsg).cmsg_type = libc::SCM_RIGHTS;
        (*cmsg).cmsg_len = libc::CMSG_LEN(std::mem::size_of_val(&fds) as u32) as _;
        std::ptr::copy_nonoverlapping(fds.as_ptr(), libc::CMSG_DATA(cmsg).cast::<i32>(), 2);
        libc::sendmsg(sock.as_raw_fd(), &msg, 0)
    };
    match n {
        n if n < 0 => Err(std::io::Error::last_os_error()),
        n if (n as usize) < bytes.len() => (&*sock).write_all(&bytes[n as usize..]),
        _ => Ok(()),
    }
}

/// Read a 24-byte header from `sock`, and the fds that rode with it.
fn recv_header(sock: &UnixStream) -> std::io::Result<([u8; 24], Vec<std::fs::File>)> {
    use std::os::fd::FromRawFd;
    let mut head = [0u8; 24];
    let space = unsafe { libc::CMSG_SPACE((2 * std::mem::size_of::<i32>()) as u32) } as usize;
    let mut control = vec![0u8; space];
    let mut iov = libc::iovec {
        iov_base: head.as_mut_ptr().cast(),
        iov_len: head.len(),
    };
    let mut files = Vec::new();
    // SAFETY: as in `send_fds`; each fd received is owned from here on.
    let n = unsafe {
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = control.as_mut_ptr().cast();
        msg.msg_controllen = space as _;
        let n = libc::recvmsg(sock.as_raw_fd(), &mut msg, libc::MSG_WAITALL);
        if n > 0 {
            let mut cmsg = libc::CMSG_FIRSTHDR(&msg);
            while !cmsg.is_null() {
                if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                    let data = libc::CMSG_DATA(cmsg).cast::<i32>();
                    let count = ((*cmsg).cmsg_len as usize - libc::CMSG_LEN(0) as usize)
                        / std::mem::size_of::<i32>();
                    for k in 0..count {
                        files.push(std::fs::File::from_raw_fd(*data.add(k)));
                    }
                }
                cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
            }
        }
        n
    };
    match n {
        n if n < 0 => Err(std::io::Error::last_os_error()),
        24 => Ok((head, files)),
        0 => Err(std::io::ErrorKind::UnexpectedEof.into()),
        n => {
            // The rest of a header split across reads (no fds after the first).
            (&*sock).read_exact(&mut head[n as usize..])?;
            Ok((head, files))
        }
    }
}

/// Drop the shells `keep` refuses, and tell each worker that holds one of
/// them to close its fds: a shell let go (a garbled frame) waits for its
/// FIFO's end, which no worker may keep open.
fn forget_gone(
    shells: &mut Vec<(u64, Shell)>,
    workers: &mut [Worker],
    mut keep: impl FnMut(&Shell) -> bool,
) {
    let gone: Vec<u64> = shells
        .iter()
        .filter(|(_, s)| !keep(s))
        .map(|(id, _)| *id)
        .collect();
    if gone.is_empty() {
        return;
    }
    shells.retain(|(id, _)| !gone.contains(id));
    for w in workers.iter_mut() {
        for id in &gone {
            if w.holds.remove(id) {
                let _ = send_fds(&w.sock, &header(0, u64::MAX, *id), None);
            }
        }
    }
}

/// Reap every child that has exited.
fn reap() {
    // SAFETY: a null status pointer is allowed; WNOHANG never blocks.
    while unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) } > 0 {}
}

/// Answer one `attach <pid>` on `stream`: make the shell's FIFOs and say where.
fn attach_one(mut stream: UnixStream, dir: &Path, serial: u64, names: &[String]) -> Option<Shell> {
    stream.set_nonblocking(false).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(1))).ok()?;
    let mut line = String::new();
    let mut byte = [0u8; 1];
    while stream.read(&mut byte).ok()? == 1 && byte[0] != b'\n' {
        line.push(byte[0] as char);
    }
    let pid: i32 = line.strip_prefix("attach ")?.trim().parse().ok()?;
    let paths = ["req", "resp", "lock", "reply", "seen"]
        .map(|k| dir.join(format!("shell-{pid}-{serial}.{k}")));
    for p in &paths[..3] {
        let c = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).ok()?;
        // SAFETY: `c` is a valid NUL-terminated path.
        if unsafe { libc::mkfifo(c.as_ptr(), 0o600) } != 0 {
            return None;
        }
    }
    // Each opened read-write and non-blocking, so no open blocks, no reader
    // sees EOF while the resolver lives, and a shell that stops reading never
    // stalls the resolver (its responses wait in `Shell::out`).
    let open = |p: &Path| {
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(p)
    };
    let req = open(&paths[0]).ok()?;
    let resp = open(&paths[1]).ok()?;
    let mut lock = open(&paths[2]).ok()?;
    lock.write_all(b"x").ok()?;
    let file = |p: &Path| {
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(p)
    };
    let reply_file = file(&paths[3]).ok()?;
    // What the shell's prompt touches when it has read the learned map.
    file(&paths[4]).ok()?;
    // The resolver's pid last: the wrapper checks it lives before each write,
    // since a request written to a FIFO no resolver reads would fill it and
    // block the shell.
    let mut reply: String = paths.iter().map(|p| format!("{}\n", p.display())).collect();
    reply.push_str(&format!("{}\n", std::process::id()));
    reply.push_str(&names.join(" "));
    reply.push('\n');
    reply.push_str(&ALWAYS.join(" "));
    reply.push('\n');
    reply.push_str(&format!("{}\n", dir.join("learned").display()));
    reply.push_str(&format!("{}\n", dir.join("alive").display()));
    stream.write_all(reply.as_bytes()).ok()?;
    Some(Shell {
        pid,
        req,
        resp,
        _lock: lock,
        reply: reply_file,
        paths,
        buf: Vec::new(),
        out: Vec::new(),
    })
}

/// Read what `shell` has sent: each whole request, with its frame. `None`:
/// a frame this resolver cannot read, so nothing after it can be trusted.
fn drain(shell: &mut Shell, chunk: &mut [u8]) -> Option<Vec<(Request, Vec<u8>)>> {
    while let Ok(n @ 1..) = shell.req.read(chunk) {
        shell.buf.extend_from_slice(&chunk[..n]);
    }
    let mut out = Vec::new();
    loop {
        match parse(&shell.buf) {
            Ok(Some((request, used))) => {
                let frame = shell.buf.drain(..used).collect();
                out.push((request, frame));
            }
            Ok(None) => return Some(out),
            Err(_) => return None,
        }
    }
}

/// Hand `shell` the reply `frame`: written to its reply file, then a byte on
/// its response FIFO to say so.
fn answer_shell(shell: &mut Shell, frame: &[u8]) {
    use std::os::unix::fs::FileExt;
    if shell.reply.write_all_at(frame, 0).is_err() {
        // Nothing for it to read: let it go, so its read sees the end.
        shell.pid = 0;
        return;
    }
    shell.out.push(b'.');
    flush(shell);
}

/// Write as much of `shell`'s waiting responses as its FIFO takes.
fn flush(shell: &mut Shell) {
    while !shell.out.is_empty() {
        match shell.resp.write(&shell.out) {
            Ok(n @ 1..) => {
                shell.out.drain(..n);
            }
            _ => return,
        }
    }
}

/// Read what worker `w` has sent: every whole frame (an answer, or an empty
/// one, ready), `None` when the worker is gone.
fn collect(w: &mut Worker, chunk: &mut [u8]) -> Option<Vec<Vec<u8>>> {
    // SAFETY: recv into a buffer of the length given. MSG_DONTWAIT: the
    // socket blocks for writes (a request goes to an idle worker whole) but
    // a read here never waits.
    let n = unsafe {
        libc::recv(
            w.sock.as_raw_fd(),
            chunk.as_mut_ptr().cast(),
            chunk.len(),
            libc::MSG_DONTWAIT,
        )
    };
    match n {
        0 => return None,
        1.. => w.buf.extend_from_slice(&chunk[..n as usize]),
        _ if std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock => {}
        _ => return None,
    }
    let mut frames = Vec::new();
    while let Some(head) = w.buf.get(..8) {
        let len = u64::from_le_bytes(head.try_into().expect("8 bytes")) as usize;
        if w.buf.len() < 8 + len {
            break;
        }
        frames.push(w.buf[8..8 + len].to_vec());
        w.buf.drain(..8 + len);
    }
    Some(frames)
}

/// Fork a worker. The resolver is single-threaded, so the child may run
/// anything; it never returns.
fn spawn_worker(answer: Answer) -> Option<Worker> {
    let (parent, child) = UnixStream::pair().ok()?;
    // SAFETY: see above.
    match unsafe { libc::fork() } {
        0 => {
            drop(parent);
            // Only the resolver may hold a shell's FIFOs: a worker that kept
            // them would keep a shell's read from seeing the resolver go.
            let keep = child.as_raw_fd();
            let dir = if cfg!(target_os = "linux") {
                "/proc/self/fd"
            } else {
                "/dev/fd"
            };
            let open: Vec<i32> = std::fs::read_dir(dir)
                .map(|d| {
                    d.filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
                        .collect()
                })
                .unwrap_or_else(|_| (3..1024).collect());
            for fd in open {
                if fd > 2 && fd != keep {
                    // SAFETY: closing fds this child inherited and never uses
                    // (the directory's own, closed by now, fails harmlessly).
                    unsafe { libc::close(fd) };
                }
            }
            work(child, answer);
            // SAFETY: leave without running the resolver's destructors.
            unsafe { libc::_exit(0) }
        }
        -1 => None,
        pid => {
            drop(child);
            Some(Worker {
                pid,
                sock: parent,
                busy: None,
                next: None,
                buf: Vec::new(),
                served: 0,
                holds: Default::default(),
            })
        }
    }
}

/// A worker's life: read a request, answer it as the caller, finish what
/// the answer does not wait for, say it is ready, repeat, until the resolver
/// closes its socket. The worker keeps the last caller's env and directory
/// (the next request changes only what differs), its session to the daemon
/// ([`crate::client::set_pooling`]) and its output files.
fn work(mut sock: UnixStream, answer: Answer) {
    let (Some(mut out), Some(mut err)) = (scratch(), scratch()) else {
        return;
    };
    let (Ok(out2), Ok(err2), Ok(sock2)) = (out.try_clone(), err.try_clone(), sock.try_clone())
    else {
        return;
    };
    let handles = std::sync::Arc::new(std::sync::Mutex::new((out2, err2, sock2, Ends::default())));
    // SAFETY: dup2 onto stdout and stderr once: the command writes there.
    unsafe {
        libc::dup2(out.as_raw_fd(), 1);
        libc::dup2(err.as_raw_fd(), 2);
    }
    crate::client::set_pooling(true);
    // The config the resolver watches, a generation from it is about: read
    // from the env the worker was forked with, before it lets that go.
    let config_path = crate::config::Config::config_path();
    become_env(&[]);
    // The last request's directory, as sent and as the system has it.
    let mut cwd = (PathBuf::new(), PathBuf::new());
    let mut dirty = [true, true];
    loop {
        let Ok((head, mut fds)) = recv_header(&sock) else {
            return;
        };
        let word = |i: usize| u64::from_le_bytes(head[i..i + 8].try_into().expect("8 bytes"));
        let (generation, len, shell) = (word(0), word(8), word(16));
        {
            let mut h = handles
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let ends = &mut h.3;
            if len == u64::MAX {
                ends.held.remove(&shell);
                continue;
            }
            if fds.len() == 2 {
                let resp = fds.pop().expect("two");
                let reply = fds.pop().expect("two");
                ends.held.insert(shell, ShellEnd { reply, resp });
            }
            ends.now = Some(shell);
        }
        crate::config::compiled::set_generation(
            (generation != u64::MAX).then(|| (config_path.clone(), generation)),
        );
        let mut frame = vec![0u8; len as usize];
        if sock.read_exact(&mut frame).is_err() {
            return;
        }
        let Ok(Some((request, _))) = parse(&frame) else {
            return;
        };
        let reply = as_caller(
            &request, answer, &mut out, &mut err, &handles, &mut cwd, &mut dirty,
        );
        if let Some(reply) = reply
            && deliver_to(&handles, &sock, &reply).is_err()
        {
            return;
        }
        super::set_track(None);
        super::set_deliver(None);
        if send(&sock, &[]).is_err() {
            return;
        }
    }
}

/// A shell's end a worker answers it by: the reply file, the response FIFO.
struct ShellEnd {
    reply: std::fs::File,
    resp: std::fs::File,
}

/// The shells a worker answers itself, and the one it is answering now.
#[derive(Default)]
struct Ends {
    held: std::collections::HashMap<u64, ShellEnd>,
    now: Option<u64>,
}

impl Ends {
    fn current(&self) -> Option<&ShellEnd> {
        self.held.get(&self.now?)
    }
}

impl ShellEnd {
    /// The reply, written whole at the file's start, then its byte.
    fn answer(&self, frame: &[u8]) -> std::io::Result<()> {
        use std::os::unix::fs::FileExt;
        self.reply.write_all_at(frame, 0)?;
        (&self.resp).write_all(b".")
    }
}

/// What the worker shares with the command's delivery: its output files, its
/// socket to the resolver, and the end of the shell it answers.
type Handles = std::sync::Arc<std::sync::Mutex<(std::fs::File, std::fs::File, UnixStream, Ends)>>;

/// Answer: to the shell itself where the worker holds its end, then a copy
/// to the resolver (for the job, and what it learned); else to the resolver,
/// to hand on.
fn deliver_to(handles: &Handles, sock: &UnixStream, frame: &[u8]) -> std::io::Result<()> {
    let h = handles
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(end) = h.3.current() {
        let _ = end.answer(frame);
    }
    send(sock, frame)
}

/// One length-prefixed frame to the resolver.
fn send(mut sock: &UnixStream, frame: &[u8]) -> std::io::Result<()> {
    let mut bytes = Vec::with_capacity(8 + frame.len());
    bytes.extend_from_slice(&(frame.len() as u64).to_le_bytes());
    bytes.extend_from_slice(frame);
    sock.write_all(&bytes)
}

/// Make this process's environment `env`, changing only what differs.
fn become_env(env: &[(OsString, OsString)]) {
    let want: std::collections::HashMap<&OsString, &OsString> =
        env.iter().map(|(k, v)| (k, v)).collect();
    // SAFETY: called only in a single-threaded worker.
    unsafe {
        for (k, v) in std::env::vars_os() {
            match want.get(&k) {
                Some(w) if **w == v => {}
                Some(_) => {}
                None => std::env::remove_var(&k),
            }
        }
        for (k, v) in env {
            if std::env::var_os(k).as_ref() != Some(v) {
                std::env::set_var(k, v);
            }
        }
    }
}

/// `out` and `err` read back from the start.
/// What the command wrote to `out` and `err` since they were rewound: from
/// the start to where it stopped writing (the file may hold an earlier, longer
/// answer past that, never truncated: a truncate is most of a write's cost).
fn written(out: &mut std::fs::File, err: &mut std::fs::File) -> Option<(Vec<u8>, Vec<u8>)> {
    use std::io::Seek;
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    let read = |f: &mut std::fs::File| {
        let len = f.stream_position().ok()? as usize;
        let mut v = vec![0u8; len];
        f.rewind().ok()?;
        f.read_exact(&mut v).ok()?;
        Some(v)
    };
    Some((read(out)?, read(err)?))
}

/// The variables an answer says it read: their names, or `*` when it needed
/// every one (it listed `env`, or ran a command).
fn used_field(track: &libbeachcomber::env::Track) -> Vec<String> {
    if track.was_missed() {
        return vec!["*".to_string()];
    }
    track.used()
}

/// Become the caller (env, directory, terminals) and run the command with
/// stdout and stderr in `out` and `err` (fds 1 and 2). The answer goes to
/// the resolver as soon as the command says it is complete
/// ([`super::deliver`]); otherwise it is returned, to send when it is done.
/// `dirty`: whether `out` and `err` hold a previous answer's bytes.
fn as_caller(
    request: &Request,
    answer: Answer,
    out: &mut std::fs::File,
    err: &mut std::fs::File,
    handles: &Handles,
    cwd: &mut (PathBuf, PathBuf),
    dirty: &mut [bool; 2],
) -> Option<Vec<u8>> {
    use std::io::Seek;
    use std::sync::atomic::Ordering::Relaxed;
    let fallback = || Some(response(&request.id, None, b"", b""));
    become_env(&request.env);
    // The shell sends `$PWD`, its logical directory; the binary sees the
    // physical one (`getcwd`), symlinks resolved: asked once per change.
    if cwd.0 != request.cwd {
        let here = std::env::set_current_dir(&request.cwd).and_then(|()| std::env::current_dir());
        match here {
            Ok(physical) => *cwd = (request.cwd.clone(), physical),
            Err(_) => {
                *cwd = Default::default();
                return fallback();
            }
        }
    }
    super::set_cwd(Some(cwd.1.clone()));
    super::set_terminals(request.terminals.0, request.terminals.1);
    // Rewound, not truncated: [`written`] reads to where this command stops.
    for (f, d) in [&mut *out, &mut *err].into_iter().zip(dirty.iter_mut()) {
        if *d {
            if f.rewind().is_err() {
                return fallback();
            }
            *d = false;
        }
    }
    let track = std::sync::Arc::new(libbeachcomber::env::Track::new(
        request
            .covered
            .as_ref()
            .map(|c| c.iter().cloned().collect()),
    ));
    super::set_track(Some(track.clone()));
    let some_only = request.covered.is_some();
    super::take_fallback();
    let delivered = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let (id, track, delivered) = (request.id.clone(), track.clone(), delivered.clone());
        let handles = handles.clone();
        super::set_deliver(Some(Box::new(move |outcome| {
            if some_only && track.was_missed() || super::fallback_asked() {
                return false;
            }
            let mut h = handles
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let (out, err, sock, ends) = &mut *h;
            let Some((o, e)) = written(out, err) else {
                return true;
            };
            let code = outcome.status(super::strict());
            let used = used_field(&track);
            let frame = response_used(&id, Some(code), &o, &e, &used);
            if let Some(end) = ends.current() {
                let _ = end.answer(&frame);
            }
            if send(sock, &frame).is_ok() {
                delivered.store(true, Relaxed);
            }
            true
        })));
    }
    let code = std::panic::catch_unwind(|| answer(request.args.clone()))
        .ok()
        .flatten();
    *dirty = [true, true];
    super::set_cwd(None);
    if super::take_fallback() {
        return fallback();
    }
    if some_only && track.was_missed() {
        return Some(response_env(&request.id));
    }
    if delivered.load(Relaxed) {
        return None;
    }
    match written(out, err) {
        Some((o, e)) => Some(response_used(
            &request.id,
            code,
            &o,
            &e,
            &used_field(&track),
        )),
        None => fallback(),
    }
}

/// An anonymous file: created in the temp dir and unlinked at once.
fn scratch() -> Option<std::fs::File> {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("comb-resolver-{}-{n}", std::process::id()));
    let f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .ok()?;
    std::fs::remove_file(&path).ok()?;
    Some(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(args: &[&str], env: &[&str]) -> Vec<u8> {
        let mut f = b"1\x007\x00/tmp\x001\x000\x00".to_vec();
        f.extend(format!("{}\0", args.len()).bytes());
        for a in args.iter().chain(&["kv"]).chain(env) {
            f.extend(a.bytes());
            f.push(0);
        }
        f.push(0);
        f
    }

    #[test]
    fn a_whole_frame_parses_and_says_how_much_it_took() {
        let mut buf = frame(&["get", "", "a b"], &["HOME=/h", "MULTI=x\ny=z"]);
        let len = buf.len();
        buf.extend(b"1\x00");
        let (r, used) = parse(&buf).unwrap().unwrap();
        assert_eq!(used, len);
        assert_eq!(r.id, b"7");
        assert_eq!(r.cwd, PathBuf::from("/tmp"));
        assert_eq!(r.terminals, (true, false));
        assert_eq!(r.args, ["get", "", "a b"].map(OsString::from));
        assert_eq!(
            r.env,
            [("HOME", "/h"), ("MULTI", "x\ny=z")].map(|(k, v)| (k.into(), v.into()))
        );
    }

    #[test]
    fn a_partial_frame_waits_and_a_bad_one_is_refused() {
        let buf = frame(&["get"], &["A=1"]);
        for cut in 0..buf.len() {
            assert_eq!(parse(&buf[..cut]).unwrap(), None, "cut at {cut}");
        }
        assert!(parse(b"9\x00").is_err());
        assert!(parse(b"1\x00i\x00/\x000\x000\x00x\x00").is_err());
        assert!(parse(b"1\x00i\x00/\x000\x000\x000\x00fish\x00").is_err());
    }

    fn vars(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        pairs.iter().map(|(k, v)| (k.into(), v.into())).collect()
    }

    #[test]
    fn bash_export_p_is_read_in_both_quotings() {
        // bash 5.3's own output for these values (see the od dump in the spec).
        let text =
            b"declare -x A=$'x\\ny\\tz\"q$d\\\\b`c\\001e'\ndeclare -x B=\"\"\ndeclare -x C\n\
            declare -rx D=\"a \\\"q\\\" \\$x \\` \\\\ \\n\nline2\"\nexport E=\"posix\"\n";
        assert_eq!(
            bash_exports(text).unwrap(),
            vars(&[
                ("A", "x\ny\tz\"q$d\\b`c\u{1}e"),
                ("B", ""),
                ("D", "a \"q\" $x ` \\ \\n\nline2"),
                ("E", "posix"),
            ])
        );
        assert_eq!(
            bash_exports(b"declare -x U=$'\\u00e9\\x41\\101\\cA'\n").unwrap(),
            vars(&[("U", "\u{e9}AA\u{1}")])
        );
        assert!(bash_exports(b"garbage\n").is_err());
    }

    /// The bash on PATH reads back as it exported, if it is one the wrapper
    /// runs in (4.4 on; 3.2 doubles a \\001 in `export -p`).
    #[test]
    fn the_local_bashs_export_p_round_trips() {
        let value = "tab\there \"q\" $d `b` \\ \u{1} nl\nend \u{e9}";
        let Ok(out) = std::process::Command::new("bash")
            .args([
                "--norc",
                "--noprofile",
                "-c",
                "(( BASH_VERSINFO[0] * 100 + BASH_VERSINFO[1] >= 404 )) && export -p",
            ])
            .env_clear()
            .env("ODD", value)
            .output()
        else {
            return;
        };
        if out.stdout.is_empty() {
            return;
        }
        let env = bash_exports(&out.stdout).unwrap();
        assert!(env.contains(&("ODD".into(), value.into())), "{env:?}");
    }

    #[test]
    fn bash_declare_p_gives_what_a_child_would_see() {
        // bash 5.3's own output (declare -p A B ARR M I R X L, `L` local -x).
        let text = b"declare -x A=\"x y\"\ndeclare -x B=$'n\\nl\\001'\n\
            declare -ax ARR=([0]=\"1\" [1]=\"two words\" [2]=$'t\\tab')\n\
            declare -A M=([k]=\"v\" [\"a b\"]=\"c d\" )\ndeclare -ix I=\"5\"\n\
            declare -n R=\"A\"\ndeclare -- X=\"notexported\"\ndeclare -x L=\"loc\"\n\
            declare -x UNSET_BUT_EXPORTED\n";
        assert_eq!(
            bash_declared(text).unwrap(),
            [("A", "x y"), ("B", "n\nl\u{1}"), ("I", "5"), ("L", "loc")]
                .map(|(k, v)| (k.into(), v.into()))
        );
    }

    #[test]
    fn an_answer_says_what_it_used_and_the_map_keeps_it() {
        let used = ["A".to_string(), "B".to_string()];
        assert_eq!(
            used_of(&response_used(b"1", Some(0), b"x", b"", &used)),
            Some("A B".into())
        );
        assert_eq!(used_of(&response(b"1", None, b"", b"")), None);
        assert_eq!(used_of(&response_env(b"1")), None);
        assert_eq!(
            learn_key(&["get".into(), "a.b".into(), "c d".into()]),
            "kget a.b c d"
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("learned");
        write_learned(&path, &[("kget a".to_string(), "A B".to_string())].into());
        assert_eq!(std::fs::read(&path).unwrap(), b"kget a\0A B\0");
    }

    #[test]
    fn env_refs_are_found_however_written() {
        let mut names = std::collections::BTreeSet::new();
        scan_env_refs(
            "{{ env.A ~ env . B_2 }} {{ env['C'] }} {{ env[\"D\"] | cache(env.E) }} \
             {{ myenv.X }} {{ env[name] }} {{ env.9 }}",
            &mut names,
        );
        assert_eq!(
            names.into_iter().collect::<Vec<_>>(),
            ["A", "B_2", "C", "D", "E"]
        );
    }

    #[test]
    fn a_part_frame_names_what_it_covers() {
        let mut f =
            b"1\x007\x00/tmp\x000\x000\x001\x00get\x00part\x00A=1\x00UNSET\x00B=\x00\x00".to_vec();
        let (r, used) = parse(&f).unwrap().unwrap();
        assert_eq!(used, f.len());
        assert_eq!(
            r.env,
            [("A", "1"), ("B", "")].map(|(k, v)| (k.into(), v.into()))
        );
        assert_eq!(r.covered.unwrap(), ["A", "UNSET", "B"]);
        f.truncate(f.len() - 1);
        assert_eq!(parse(&f).unwrap(), None);
    }

    #[test]
    fn output_holding_a_nul_falls_back() {
        assert_eq!(
            response(b"3", Some(0), b"a\n", b""),
            b"3\x000\x00a\n\x00\x00\x00"
        );
        assert_eq!(
            response(b"3", Some(0), b"a\0", b"e"),
            b"3\x00fallback\x00\x00\x00\x00"
        );
        assert_eq!(
            response(b"3", None, b"a", b""),
            b"3\x00fallback\x00\x00\x00\x00"
        );
        let used = ["A".to_string(), "B".to_string()];
        assert_eq!(
            response_used(b"3", Some(1), b"", b"", &used),
            b"3\x001\x00\x00\x00A B\x00"
        );
        assert_eq!(response_env(b"3"), b"3\x00env\x00\x00\x00\x00");
    }
}
