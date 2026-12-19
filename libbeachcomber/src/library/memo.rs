//! Caching a template: `watch()`, `ttl()` and `cache()`, the filters that
//! memoise a client template leaf's value in the daemon.
//!
//! A leaf piped through `| cache()` is read once per change rather than once
//! per render: `cache()` hashes what the leaf depends on, and when the memo the
//! daemon holds for the leaf has that hash and is live, the render stops there
//! and the leaf's value is the memo's. Otherwise the leaf renders on, and the
//! resolver writes its final output back as the new memo, with the triggers
//! `watch()` and `ttl()` recorded before `cache()` ran.
//!
//! The filters keep no state of their own. What they know about the leaf
//! running now is the resolver's [`Frame`], on top of the render's
//! [`MemoFrames`] ([`EngineCtx::memo`]): a stack, because a lazy `comb` can
//! render a leaf while another waits on it. A render with no frames is the
//! daemon's, and the three are refused there; a [`Frame::Format`] (`-f`,
//! `comb eval`) passes its input through and records nothing.
//!
//! A hit ends the render at once, as an error carrying the memo ([`MemoHit`]),
//! which the evaluator turns back into the leaf's value
//! ([`crate::eval::evaluate`]). So whatever follows `cache()` in the leaf — an
//! `_.exec()` above all — never runs on a hit.

use super::{arguments, is_absent, is_absent_text, whole};
use crate::engine::{EngineCtx, ctx, op_error};
use crate::protocol::Wait;
use crate::validity::{Hasher, hex};
use minijinja::value::{Kwargs, Rest, Value as MjValue, ValueKind};
use minijinja::{Environment, Error};
use serde_json::Value as JsonValue;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

pub(super) fn add_cache(env: &mut Environment<'_>) {
    env.add_filter(
        "cache",
        |piped: MjValue, args: Rest<MjValue>, kwargs: Kwargs| cache(&ctx(), piped, &args, &kwargs),
    );
}

pub(super) fn add_watch(env: &mut Environment<'_>) {
    env.add_filter("watch", |piped: MjValue, args: Rest<MjValue>| {
        watch(&ctx(), piped, &args)
    });
}

pub(super) fn add_ttl(env: &mut Environment<'_>) {
    env.add_filter("ttl", |piped: MjValue, args: Rest<MjValue>| {
        ttl(&ctx(), piped, &args)
    });
}

pub(super) fn add_persist(env: &mut Environment<'_>) {
    env.add_filter(
        "persist",
        |piped: MjValue, args: Rest<MjValue>, kwargs: Kwargs| {
            persist(&ctx(), piped, &args, &kwargs)
        },
    );
}

/// Retention and store directive recorded by `| persist(...)`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PersistDirective {
    pub store: Option<String>,
    pub max_rows: Option<u64>,
    pub max_age: Option<String>,
    pub dedupe: Option<bool>,
}

/// Parse a `max_age` value into milliseconds, or `Ok(None)` for `"unlimited"`.
/// Supports units `y`, `w`, `d`, `h`, `m`, `s`, `ms` (largest first, each at most once).
pub fn parse_max_age_ms(s: &str) -> Result<Option<u64>, String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(
            "invalid max_age ``: expected \"unlimited\" or a duration (ms, s, m, h, d, w, y)"
                .into(),
        );
    }
    if trimmed.eq_ignore_ascii_case("unlimited") {
        return Ok(None);
    }
    super::history::parse_duration_ms(trimmed)
        .map(Some)
        .map_err(|_| {
            format!(
                "invalid max_age `{trimmed}`: expected \"unlimited\" or a duration with units y, w, d, h, m, s, ms"
            )
        })
}

/// The memo the daemon holds for a leaf, as a `get`'s memo half carries it
/// (`{hash, stale, age_ms, data}`).
#[derive(Clone, Debug, PartialEq)]
pub struct Memo {
    /// The hash it was stored under, until an invalidation dropped it.
    pub hash: Option<String>,
    /// Past its `ttl`.
    pub stale: bool,
    pub age_ms: u128,
    /// The leaf's value; `None` for a memo of absence.
    pub data: Option<JsonValue>,
    /// The lines the render that stored it raised, sent only to a read that
    /// asks for its log.
    pub log: Vec<crate::protocol::LogLine>,
    /// Alternate recent hashes kept for this leaf (e.g. shells alternating
    /// `$KUBECONFIG` or `$AWS_PROFILE` in the same directory).
    pub alts: Vec<Memo>,
}

impl Memo {
    /// The memo one object of a memo half describes; `None` for anything
    /// that is not one.
    pub fn from_half(half: &JsonValue) -> Option<Memo> {
        let half = half.as_object()?;
        Some(Memo {
            hash: half.get("hash").and_then(JsonValue::as_str).map(Into::into),
            stale: half.get("stale").and_then(JsonValue::as_bool)?,
            age_ms: half.get("age_ms").and_then(JsonValue::as_u64)?.into(),
            data: half.get("data").cloned().filter(|d| !d.is_null()),
            log: half
                .get("log")
                .and_then(|l| serde_json::from_value(l.clone()).ok())
                .unwrap_or_default(),
            alts: half
                .get("lru")
                .or_else(|| half.get("alts"))
                .and_then(JsonValue::as_array)
                .map(|arr| arr.iter().filter_map(Memo::from_half).collect())
                .unwrap_or_default(),
        })
    }
}

/// What `cache()` decided for a leaf.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cached {
    /// The memo answered: the render stopped at `cache()`.
    Hit,
    /// The leaf renders on, and its value is to be stored under this hash.
    Miss(u64),
}

/// A template leaf being rendered: what the memo filters read and record.
#[derive(Debug)]
pub struct Leaf {
    /// The leaf's address, `provider.field`: where its memo is stored.
    pub key: String,
    /// The memo the daemon holds for it, found up the chain from the
    /// resolution's directory.
    pub memo: Option<Memo>,
    /// `--force`: render past the memo.
    pub force: bool,
    /// How long the resolution waits ([`Wait`]).
    pub wait: Wait,
    /// What `watch()` recorded: absolute paths, in order, each once.
    pub paths: Vec<PathBuf>,
    /// What `ttl()` recorded.
    pub ttl: Option<Duration>,
    /// What `cache()` decided, once it has run.
    pub cached: Option<Cached>,
    /// What `persist()` recorded for this leaf, if any.
    pub persist: Option<PersistDirective>,
}

impl Leaf {
    pub fn new(key: String, memo: Option<Memo>, force: bool, wait: Wait) -> Self {
        Self {
            key,
            memo,
            force,
            wait,
            paths: Vec::new(),
            ttl: None,
            cached: None,
            persist: None,
        }
    }

    /// Whether the memo (or one of its recent alternate hashes) answers for a
    /// leaf whose inputs hash to `hash`, never with `--force`: a live memo
    /// stored under the same hash; and for a reader that waits nothing
    /// (`--wait 0`), a stale one under the same hash or one whose hash its
    /// expiry dropped, rather than a render. If an alternate hash matches, it
    /// is promoted into `self.memo` so downstream hit/log/age reporting sees it.
    fn takes(&mut self, hash: u64) -> bool {
        if self.force {
            return false;
        }
        let target = hex(hash);
        let matches = |memo: &Memo| {
            let equal = memo.hash.as_deref() == Some(target.as_str());
            if !memo.stale {
                equal
            } else {
                self.wait == Wait::For(Duration::ZERO) && (equal || memo.hash.is_none())
            }
        };
        let Some(memo) = self.memo.as_ref() else {
            return false;
        };
        if matches(memo) {
            return true;
        }
        if let Some(pos) = memo.alts.iter().position(matches) {
            let matched = self.memo.as_mut().unwrap().alts.swap_remove(pos);
            self.memo = Some(matched);
            return true;
        }
        false
    }
}

/// What the resolver knows about the render running now.
// A resolution holds a few, on a stack it pushes and pops: no gain in boxing.
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub enum Frame {
    /// A text rendered for a surface, stored nowhere: `-f`, `comb eval`, a
    /// `status -f` row. The filters pass their input through and record
    /// nothing; a field it reads caches as that field's template says.
    Format,
    /// A template leaf.
    Leaf(Leaf),
}

/// The frames of one resolution, innermost last: the resolver pushes one
/// around every render and pops it after, and the filters read the top.
#[derive(Debug, Default)]
pub struct MemoFrames(Mutex<Vec<Frame>>);

impl MemoFrames {
    fn frames(&self) -> MutexGuard<'_, Vec<Frame>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn push(&self, frame: Frame) {
        self.frames().push(frame);
    }

    pub fn pop(&self) -> Option<Frame> {
        self.frames().pop()
    }
}

/// How a hit ends the render: the error `cache()` returns, carrying the
/// memo's value (`None` for a memo of absence) as its source, which
/// [`crate::eval::evaluate`] finds and answers with.
#[derive(Debug, Clone, PartialEq)]
pub struct MemoHit(pub Option<JsonValue>);

impl std::fmt::Display for MemoHit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("memo hit")
    }
}

impl std::error::Error for MemoHit {}

/// The hit an engine error carries, anywhere down its sources: an error
/// raised inside an imported macro comes back wrapped once per import.
pub fn hit_in(e: &Error) -> Option<&MemoHit> {
    let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(c) = cause {
        if let Some(hit) = c.downcast_ref::<MemoHit>() {
            return Some(hit);
        }
        cause = c.source();
    }
    None
}

/// The refusal of a memo filter where no client renders a leaf.
fn not_here(name: &str) -> Error {
    op_error(format!(
        "{name}(): a client template's filter; a Source's records are the daemon's"
    ))
}

/// Run `then` on the leaf being rendered; `Ok(None)` for a format, which
/// records nothing. No frame at all is the daemon's render.
fn on_leaf<T>(
    ctx: &EngineCtx,
    name: &str,
    then: impl FnOnce(&mut Leaf) -> Result<T, Error>,
) -> Result<Option<T>, Error> {
    let Some(frames) = &ctx.memo else {
        return Err(not_here(name));
    };
    let mut frames = frames.frames();
    match frames.last_mut() {
        None => Err(not_here(name)),
        Some(Frame::Format) => Ok(None),
        Some(Frame::Leaf(leaf)) => then(leaf).map(Some),
    }
}

/// `v | cache(inputs...)`: the read. The hash of the inputs — `v` when none
/// is given — and of every file `watch()` recorded, as each is now
/// ([`memo_hash`]). A live memo stored under it ends the render with its
/// value; otherwise `v` passes on, and the leaf's value is stored under the
/// hash once it has rendered.
fn cache(
    ctx: &EngineCtx,
    piped: MjValue,
    args: &[MjValue],
    kwargs: &Kwargs,
) -> Result<MjValue, Error> {
    kwargs
        .assert_all_used()
        .map_err(|_| op_error("cache(): takes its inputs, and no keyword"))?;
    let decided = on_leaf(ctx, "cache", |leaf| {
        if leaf.cached.is_some() {
            return Err(op_error("cache(): given twice"));
        }
        let inputs = if args.is_empty() {
            std::slice::from_ref(&piped)
        } else {
            args
        };
        let hash = memo_hash(inputs, &leaf.paths).map_err(op_error)?;
        if leaf.takes(hash) {
            leaf.cached = Some(Cached::Hit);
            say_hit(leaf);
            let data = leaf.memo.as_ref().and_then(|m| m.data.clone());
            return Ok(Some(data));
        }
        say_miss(leaf, hash);
        leaf.cached = Some(Cached::Miss(hash));
        Ok(None)
    })?;
    match decided {
        Some(Some(data)) => Err(op_error("memo hit").with_source(MemoHit(data))),
        _ => Ok(piped),
    }
}

/// Where comb's own reasons about a memo come from: a read's, never stored
/// with the memo it is about.
pub const ORIGIN: &str = "memo";

/// Say why the memo answered: `debug` with its age, or `warn` when a reader
/// that waits nothing took a stale one.
fn say_hit(leaf: &Leaf) {
    use crate::library::log::{raise_at, wanted};
    use crate::protocol::Level;
    let Some(memo) = &leaf.memo else { return };
    let level = if memo.stale {
        Level::Warn
    } else {
        Level::Debug
    };
    if !wanted(level) {
        return;
    }
    let age = crate::render::duration(Duration::from_millis(memo.age_ms as u64));
    let msg = if memo.stale {
        format!("--wait 0 served a stale memo, {age} old, rather than render")
    } else {
        format!("memo hit, {age} old")
    };
    raise_at(level, Some(ORIGIN), Some(&leaf.key), &msg);
}

/// Say why the memo did not answer, at `info`.
fn say_miss(leaf: &Leaf, hash: u64) {
    use crate::library::log::{raise_at, wanted};
    use crate::protocol::Level;
    if !wanted(Level::Info) {
        return;
    }
    let why = match &leaf.memo {
        _ if leaf.force => "--force renders past the memo",
        None => "no memo",
        Some(m) if m.hash.is_none() && !m.stale => {
            "an invalidation dropped the memo's hash (a put, a refresh or a watched file)"
        }
        Some(m) if m.stale => "the memo is past its ttl",
        Some(m) if m.hash.as_deref() != Some(hex(hash).as_str()) => {
            "an input or a watched file changed since the memo (its hash differs)"
        }
        Some(_) => "the memo did not answer",
    };
    raise_at(
        Level::Info,
        Some(ORIGIN),
        Some(&leaf.key),
        &format!("memo miss: {why}; rendered"),
    );
}

/// The hash `cache()` stores a leaf's memo under: FNV-1a 64
/// ([`crate::validity`]) over one part per input — `s` and the text for a
/// string, `j` and its JSON with keys sorted for anything else, `_` alone for
/// an absent one — then, for each path `watch()` recorded, its bytes and its
/// stamp as it is now ([`crate::fs::stamp`]). A file that changed since the
/// memo was stored gives another hash.
pub fn memo_hash(inputs: &[MjValue], paths: &[PathBuf]) -> Result<u64, String> {
    use std::os::unix::ffi::OsStrExt;
    let mut h = Hasher::default();
    for input in inputs {
        let part = if is_absent(input) {
            b"_".to_vec()
        } else if let Some(text) = input.as_str() {
            [b"s".as_slice(), text.as_bytes()].concat()
        } else {
            let json = serde_json::to_value(input)
                .and_then(|v| serde_json::to_vec(&v))
                .map_err(|e| format!("cache(): an input is not data: {e}"))?;
            [b"j".as_slice(), &json].concat()
        };
        h.part(&part);
    }
    for path in paths {
        h.part(path.as_os_str().as_bytes());
        h.part(&crate::fs::stamp(path).encode());
    }
    Ok(h.finish())
}

/// `v | watch(paths...)`: `v`, with each path recorded as a file whose change
/// invalidates the leaf's memo. A path is a string or a list of them; `none`
/// and `''` add nothing; with no argument the path is `v`. Each is read as
/// `read` reads one — `~` the render's `HOME`, a relative path against the
/// render's directory — then canonicalised when it is there, kept as written
/// when it is not.
fn watch(ctx: &EngineCtx, piped: MjValue, args: &[MjValue]) -> Result<MjValue, Error> {
    on_leaf(ctx, "watch", |leaf| {
        if leaf.cached.is_some() {
            return Err(op_error("watch(): comes before cache()"));
        }
        let mut named = Vec::new();
        if args.is_empty() {
            match piped.as_str() {
                Some(path) => named.push(path.to_string()),
                None if is_absent(&piped) => {}
                None => {
                    return Err(op_error(
                        "watch(): no path given, and the piped value is not one",
                    ));
                }
            }
        }
        for arg in args {
            paths_of(arg, &mut named)?;
        }
        for path in named.iter().filter(|p| !p.is_empty()) {
            let full = absolute(ctx, path)?;
            if !leaf.paths.contains(&full) {
                leaf.paths.push(full);
            }
        }
        Ok(())
    })?;
    Ok(piped)
}

/// The paths one `watch()` argument names, onto `out`: a string, or a list
/// of them however it was made (`env.KUBECONFIG | split(':')`).
fn paths_of(arg: &MjValue, out: &mut Vec<String>) -> Result<(), Error> {
    let not_a_path = || op_error("watch(): a path is a string, or a list of strings");
    if is_absent(arg) {
        return Ok(());
    }
    if let Some(path) = arg.as_str() {
        out.push(path.to_string());
        return Ok(());
    }
    // A list, or what `split` and the other lazy filters give, which the
    // engine iterates without collecting.
    if !matches!(arg.kind(), ValueKind::Seq | ValueKind::Iterable) {
        return Err(not_a_path());
    }
    for item in arg.try_iter()? {
        match item.as_str() {
            Some(path) => out.push(path.to_string()),
            None if is_absent(&item) => {}
            None => return Err(not_a_path()),
        }
    }
    Ok(())
}

/// `path` as the daemon watches it: read as the file items read a path
/// (`~` the render's `HOME`, relative against the render's directory), then
/// canonicalised when it is there.
fn absolute(ctx: &EngineCtx, path: &str) -> Result<PathBuf, Error> {
    let full = super::fs::resolve_path(ctx, path).map_err(|e| op_error(format!("watch(): {e}")))?;
    if !full.is_absolute() {
        return Err(op_error(format!(
            "watch(): {path} is relative, and the render has no directory"
        )));
    }
    Ok(std::fs::canonicalize(&full).unwrap_or(full))
}

/// `v | ttl(d)`: `v`, with `d` recorded as how long the leaf's memo is
/// valid: one duration of whole seconds, at least `1s`, as `put --ttl` takes.
/// `none` records nothing.
fn ttl(ctx: &EngineCtx, piped: MjValue, args: &[MjValue]) -> Result<MjValue, Error> {
    on_leaf(ctx, "ttl", |leaf| {
        if leaf.cached.is_some() {
            return Err(op_error("ttl(): comes before cache()"));
        }
        let [d] = args else {
            return Err(op_error("ttl(): takes one duration"));
        };
        if is_absent_text(d) {
            return Ok(());
        }
        let d = crate::duration::from_value(d).map_err(|e| op_error(format!("ttl(): {e}")))?;
        crate::duration::whole_seconds(d).map_err(|e| op_error(format!("ttl(): {e}")))?;
        if leaf.ttl.replace(d).is_some() {
            return Err(op_error("ttl(): given twice"));
        }
        Ok(())
    })?;
    Ok(piped)
}

/// `v | persist(store?, max_rows?, max_age?, dedupe?)`: records a
/// [`PersistDirective`] on the current leaf (requiring `| cache()` in client
/// templates) and on [`EngineCtx`], and passes `v` through unchanged.
/// In daemon Source `result.*` expressions (`ctx.memo` is `None`), works
/// without `| cache()`.
fn persist(
    ctx: &EngineCtx,
    piped: MjValue,
    args: &[MjValue],
    kwargs: &Kwargs,
) -> Result<MjValue, Error> {
    if let Some(frames) = &ctx.memo
        && matches!(frames.frames().last(), Some(Frame::Format))
    {
        return Ok(piped);
    }

    if let Some(refused) = ctx.untrusted_refusal("persist") {
        return Err(op_error(refused));
    }

    let [store, max_rows, max_age, dedupe] = arguments(
        "persist",
        args,
        kwargs,
        ["store", "max_rows", "max_age", "dedupe"],
    )?;

    let store = match store.filter(|v| !is_absent(v)) {
        None => None,
        Some(v) => {
            let s = v
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| op_error("persist(): store must be a non-empty string"))?;
            Some(s.to_string())
        }
    };

    let max_rows = match max_rows.filter(|v| !is_absent(v)) {
        None => None,
        Some(v) => {
            let n = whole("persist", "max_rows", &v)?;
            let n = u64::try_from(n)
                .map_err(|_| op_error("persist(): max_rows must be a non-negative integer"))?;
            Some(n)
        }
    };

    let max_age = match max_age.filter(|v| !is_absent(v)) {
        None => None,
        Some(v) => {
            let s = v.as_str().ok_or_else(|| {
                op_error("persist(): max_age must be a duration string or 'unlimited'")
            })?;
            parse_max_age_ms(s).map_err(|e| op_error(format!("persist(): {e}")))?;
            Some(s.trim().to_string())
        }
    };

    let dedupe = match dedupe.filter(|v| !is_absent(v)) {
        None => None,
        Some(v) => {
            if v.kind() != ValueKind::Bool {
                return Err(op_error("persist(): dedupe must be a boolean"));
            }
            Some(v.is_true())
        }
    };

    let directive = PersistDirective {
        store,
        max_rows,
        max_age,
        dedupe,
    };

    if let Some(frames) = &ctx.memo {
        let mut frames = frames.frames();
        match frames.last_mut() {
            Some(Frame::Format) => return Ok(piped),
            Some(Frame::Leaf(leaf)) => {
                if leaf.cached.is_none() {
                    return Err(op_error("persist(): persist() requires cache()"));
                }
                if leaf.persist.is_some() {
                    return Err(op_error("persist(): given twice"));
                }
                leaf.persist = Some(directive.clone());
                ctx.set_persist(directive);
            }
            None => {
                ctx.set_persist(directive);
            }
        }
    } else {
        ctx.set_persist(directive);
    }

    Ok(piped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{engine_env, with_ctx};
    use crate::library::testing::ctx_with;
    use serde_json::json;
    use std::sync::Arc;

    /// A render of `expr` as the leaf `p.f`, with `memo` the daemon's: the
    /// expression's value, or its error's text, and the frame it left.
    fn leaf_render(
        ctx: Arc<EngineCtx>,
        memo: Option<Memo>,
        force: bool,
        expr: &str,
    ) -> (Result<String, String>, Leaf) {
        let frames = ctx.memo.clone().expect("a client ctx");
        frames.push(Frame::Leaf(Leaf::new(
            "p.f".into(),
            memo,
            force,
            Wait::Budget,
        )));
        let out = with_ctx(ctx, || {
            engine_env()
                .compile_expression(expr)
                .and_then(|e| e.eval(()))
                .map(|v| v.to_string())
        });
        let out = match out {
            Ok(v) => Ok(v),
            Err(e) => match hit_in(&e) {
                Some(MemoHit(data)) => Ok(format!("hit {data:?}")),
                None => Err(e.to_string()),
            },
        };
        let Some(Frame::Leaf(leaf)) = frames.pop() else {
            panic!("the leaf's frame");
        };
        (out, leaf)
    }

    /// A client ctx: an environment, a directory, and a stack of frames.
    fn client(env: &[(&str, &str)], cwd: Option<&std::path::Path>) -> Arc<EngineCtx> {
        let mut ctx = ctx_with(env, cwd);
        Arc::get_mut(&mut ctx).unwrap().memo = Some(Arc::default());
        ctx
    }

    fn render(expr: &str) -> (Result<String, String>, Leaf) {
        leaf_render(client(&[], None), None, false, expr)
    }

    fn live(hash: u64, data: Option<JsonValue>) -> Memo {
        Memo {
            hash: Some(hex(hash)),
            stale: false,
            age_ms: 7,
            data,
            log: Vec::new(),
            alts: Vec::new(),
        }
    }

    fn hash_of(inputs: &[MjValue]) -> u64 {
        memo_hash(inputs, &[]).unwrap()
    }

    /// A hit serves the stored draw; a stale or dropped memo draws again.
    #[test]
    fn a_choice_under_cache_is_drawn_once_per_miss() {
        let expr = "['a', 'b', 'c'] | ttl('1h') | cache() | choice";
        let hash = hash_of(&[MjValue::from(vec!["a", "b", "c"])]);
        let (out, leaf) = leaf_render(
            client(&[], None),
            Some(live(hash, Some(json!("z")))),
            false,
            expr,
        );
        assert_eq!(out.unwrap(), "hit Some(String(\"z\"))");
        assert_eq!(leaf.cached, Some(Cached::Hit));
        for memo in [
            Memo {
                stale: true,
                ..live(hash, Some(json!("z")))
            },
            Memo {
                hash: None,
                ..live(hash, Some(json!("z")))
            },
        ] {
            let (out, leaf) = leaf_render(client(&[], None), Some(memo), false, expr);
            let out = out.unwrap();
            assert!(["a", "b", "c"].contains(&out.as_str()), "{out}");
            assert_eq!(leaf.cached, Some(Cached::Miss(hash)));
        }
    }

    #[test]
    fn watch_records_each_path_once_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        std::fs::write(real.join("a"), "").unwrap();
        let ctx = client(&[("HOME", real.to_str().unwrap())], Some(&real));
        let (out, leaf) = leaf_render(
            ctx,
            None,
            false,
            &format!(
                "'v' | watch('a', ['~/b', none, ''], none, 'a') | watch('{}/a')",
                real.display()
            ),
        );
        assert_eq!(out.unwrap(), "v");
        assert_eq!(leaf.paths, [real.join("a"), real.join("b")]);
    }

    /// A colon list split by the template, as `KUBECONFIG` is, names each of
    /// its paths: `split` gives a lazy sequence, not a list.
    #[test]
    fn watch_takes_a_split_list() {
        let (out, leaf) = render("'v' | watch('/a:/b::/c' | split(':'))");
        assert_eq!(out.unwrap(), "v");
        assert_eq!(
            leaf.paths,
            [
                PathBuf::from("/a"),
                PathBuf::from("/b"),
                PathBuf::from("/c")
            ]
        );
    }

    /// A path that is there is canonicalised; one that is not is kept as it
    /// was read.
    #[test]
    fn watch_canonicalises_a_path_that_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        std::fs::write(real.join("target"), "").unwrap();
        std::os::unix::fs::symlink(real.join("target"), real.join("link")).unwrap();
        let ctx = client(&[], Some(&real));
        let (_, leaf) = leaf_render(ctx, None, false, "1 | watch('link', 'nope/x', './target')");
        assert_eq!(
            leaf.paths,
            [real.join("target"), real.join("nope/x")],
            "the link and ./target are one file"
        );
    }

    #[test]
    fn watch_with_no_argument_watches_the_piped_path() {
        let ctx = client(&[], Some(std::path::Path::new("/r")));
        let (out, leaf) = leaf_render(ctx.clone(), None, false, "'x/y' | watch()");
        assert_eq!(out.unwrap(), "x/y");
        assert_eq!(leaf.paths, [PathBuf::from("/r/x/y")]);
        let (out, leaf) = leaf_render(ctx.clone(), None, false, "none | watch()");
        assert_eq!((out.unwrap(), leaf.paths), ("None".into(), vec![]));
        let (out, _) = leaf_render(ctx, None, false, "1 | watch()");
        assert!(
            out.unwrap_err()
                .contains("watch(): no path given, and the piped value is not one")
        );
    }

    #[test]
    fn watch_refuses_what_is_not_a_path() {
        for bad in ["'x' | watch(1)", "'x' | watch(['a', 2])", "'x' | watch({})"] {
            let (out, _) = render(bad);
            assert!(
                out.as_ref()
                    .unwrap_err()
                    .contains("watch(): a path is a string, or a list of strings"),
                "{bad}: {out:?}"
            );
        }
        let (out, _) = render("'x' | watch('rel')");
        assert!(
            out.as_ref()
                .unwrap_err()
                .contains("watch(): rel is relative, and the render has no directory"),
            "{out:?}"
        );
        let (out, _) = render("'x' | watch('~bob/x')");
        assert!(out.unwrap_err().contains("watch(): ~bob/x: only ~"));
    }

    #[test]
    fn ttl_records_whole_seconds_once() {
        let (out, leaf) = render("'v' | ttl('10m')");
        assert_eq!(out.unwrap(), "v");
        assert_eq!(leaf.ttl, Some(Duration::from_secs(600)));
        assert_eq!(render("'v' | ttl(90)").1.ttl, Some(Duration::from_secs(90)));
        assert_eq!(render("'v' | ttl(none)").1.ttl, None);
        for (bad, why) in [
            (
                "'v' | ttl('500ms')",
                "ttl(): must be a whole number of seconds",
            ),
            ("'v' | ttl('0s')", "ttl(): must be at least 1s"),
            ("'v' | ttl('soon')", "ttl(): invalid duration `soon`"),
            ("'v' | ttl()", "ttl(): takes one duration"),
            ("'v' | ttl('1s', '2s')", "ttl(): takes one duration"),
            ("'v' | ttl('1s') | ttl('2s')", "ttl(): given twice"),
        ] {
            let (out, _) = render(bad);
            assert!(out.as_ref().unwrap_err().contains(why), "{bad}: {out:?}");
        }
    }

    /// The triggers are recorded before the read: after `cache()` they would
    /// not be in the hash, so they are an error there.
    #[test]
    fn the_triggers_come_before_cache() {
        let ctx = client(&[], Some(std::path::Path::new("/r")));
        for (bad, why) in [
            (
                "'v' | cache() | watch('a')",
                "watch(): comes before cache()",
            ),
            ("'v' | cache() | ttl('1m')", "ttl(): comes before cache()"),
            ("'v' | cache() | cache()", "cache(): given twice"),
        ] {
            let (out, _) = leaf_render(ctx.clone(), None, false, bad);
            assert!(out.as_ref().unwrap_err().contains(why), "{bad}: {out:?}");
        }
    }

    /// The daemon renders with no frames: the three are refused, by name.
    #[test]
    fn with_no_frame_the_filters_are_refused() {
        let env = engine_env();
        for name in ["cache", "watch", "ttl"] {
            let err = with_ctx(ctx_with(&[], None), || {
                env.compile_expression(&format!("'v' | {name}('1s')"))
                    .unwrap()
                    .eval(())
                    .unwrap_err()
            })
            .to_string();
            assert!(
                err.contains(&format!(
                    "{name}(): a client template's filter; a Source's records are the daemon's"
                )),
                "{err}"
            );
        }
    }

    /// A format records nothing and passes its input through: `-f` and
    /// `comb eval` render a cached pipeline as if it were not.
    #[test]
    fn a_format_frame_passes_through() {
        let ctx = client(&[], None);
        let frames = ctx.memo.clone().unwrap();
        frames.push(Frame::Format);
        let out = with_ctx(ctx, || {
            engine_env()
                .compile_expression("'v' | watch('/a') | ttl('500ms') | cache() | upper")
                .unwrap()
                .eval(())
                .unwrap()
        });
        assert_eq!(out.as_str(), Some("V"));
        assert!(matches!(frames.pop(), Some(Frame::Format)));
    }

    /// A miss records the hash; a live memo under it is a hit carrying its
    /// value, one of absence included.
    #[test]
    fn cache_misses_then_hits_on_its_hash() {
        let (out, leaf) = render("'cmd' | cache() | upper");
        assert_eq!(out.unwrap(), "CMD");
        let hash = hash_of(&[MjValue::from("cmd")]);
        assert_eq!(leaf.cached, Some(Cached::Miss(hash)));

        let hit = |memo| {
            leaf_render(
                client(&[], None),
                Some(memo),
                false,
                "'cmd' | cache() | upper",
            )
        };
        let (out, leaf) = hit(live(hash, Some(json!("prod"))));
        assert_eq!(out.unwrap(), "hit Some(String(\"prod\"))");
        assert_eq!(leaf.cached, Some(Cached::Hit));
        assert_eq!(hit(live(hash, None)).0.unwrap(), "hit None");

        for memo in [
            live(hash ^ 1, Some(json!("prod"))),
            Memo {
                stale: true,
                ..live(hash, Some(json!("prod")))
            },
            Memo {
                hash: None,
                ..live(hash, Some(json!("prod")))
            },
        ] {
            let (out, leaf) = hit(memo.clone());
            assert_eq!(out.unwrap(), "CMD", "{memo:?}");
            assert_eq!(leaf.cached, Some(Cached::Miss(hash)));
        }
        let (out, _) = leaf_render(
            client(&[], None),
            Some(live(hash, Some(json!("prod")))),
            true,
            "'cmd' | cache() | upper",
        );
        assert_eq!(out.unwrap(), "CMD", "--force renders past the memo");
    }

    /// The hit table. A live memo answers under its own hash alone; a stale
    /// one answers only a reader that waits nothing, under its hash or with
    /// the hash its expiry dropped. A live memo whose hash was dropped was
    /// invalidated: a miss for every reader. `--force` takes nothing.
    #[test]
    fn the_hit_table() {
        let memo = |stale: bool, hash: Option<u64>| {
            Some(Memo {
                hash: hash.map(hex),
                stale,
                age_ms: 1,
                data: None,
                log: Vec::new(),
                alts: Vec::new(),
            })
        };
        let takes =
            |memo: Option<Memo>, force, wait| Leaf::new("p.f".into(), memo, force, wait).takes(7);
        let zero = Wait::For(Duration::ZERO);
        let waits = Wait::For(Duration::from_millis(50));
        for (memo, others, waits_nothing) in [
            (memo(false, Some(7)), true, true),
            (memo(false, Some(8)), false, false),
            (memo(false, None), false, false),
            (memo(true, Some(7)), false, true),
            (memo(true, Some(8)), false, false),
            (memo(true, None), false, true),
            (None, false, false),
        ] {
            for wait in [Wait::Budget, waits, Wait::Forever] {
                assert_eq!(
                    takes(memo.clone(), false, wait),
                    others,
                    "{memo:?} {wait:?}"
                );
            }
            assert_eq!(takes(memo.clone(), false, zero), waits_nothing, "{memo:?}");
            assert!(!takes(memo, true, zero), "--force");
        }
    }

    /// Bare `cache()` hashes the piped value; arguments replace it. An absent
    /// argument is not `''`, and a map hashes as its data, however built.
    #[test]
    fn what_the_hash_covers() {
        let (_, bare) = render("'a' | cache()");
        let (_, argued) = render("'b' | cache('a')");
        assert_eq!(bare.cached, argued.cached, "the argument replaces the pipe");
        let (_, none) = render("'b' | cache(none)");
        let (_, empty) = render("'b' | cache('')");
        assert_ne!(none.cached, empty.cached, "absent is not ''");
        let (_, undefined) = render("'b' | cache(nope)");
        assert_eq!(
            none.cached, undefined.cached,
            "none and undefined are absent"
        );
        let (_, one) = render("'x' | cache({'a': 1, 'b': [2]})");
        let (_, two) = render("'x' | cache(dict(b=[2], a=1))");
        assert_eq!(one.cached, two.cached, "a map is its data");
        let (_, text) = render("'x' | cache('1')");
        let (_, number) = render("'x' | cache(1)");
        assert_ne!(text.cached, number.cached, "a string is not its JSON");
        let (_, pair) = render("'x' | cache('a', 'b')");
        let (_, joined) = render("'x' | cache('ab')");
        assert_ne!(pair.cached, joined.cached);
    }

    /// A watched file is in the hash: touching it changes the hash, and a
    /// file appearing does too.
    #[test]
    fn a_watched_file_is_in_the_hash() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        let ctx = client(&[], Some(&real));
        let hashed = || {
            leaf_render(ctx.clone(), None, false, "'cmd' | watch('state') | cache()")
                .1
                .cached
        };
        let absent = hashed();
        std::fs::write(real.join("state"), "1").unwrap();
        let present = hashed();
        assert_ne!(absent, present, "its creation is a change");
        assert_eq!(present, hashed(), "nothing changed");
        std::fs::write(real.join("state"), "22").unwrap();
        assert_ne!(present, hashed(), "a rewrite is a change");
    }

    /// The golden vectors: hashes are stored, so these never change. Each is
    /// the validity hash over the parts the docs list.
    #[test]
    fn the_golden_vectors() {
        let bare = hash_of(&[MjValue::from("kubectl x")]);
        assert_eq!(bare, crate::validity::hash([b"skubectl x".as_slice()]));
        assert_eq!(hex(bare), "21730e37bbe8aa76");
        let absent = std::path::Path::new("/nonexistent-comb/kubeconfig");
        let full = memo_hash(
            &[
                MjValue::from("kubectl x"),
                MjValue::from(()),
                MjValue::from(minijinja::value::Serde(json!({"b": 1, "a": [true]}))),
            ],
            &[absent.to_path_buf()],
        )
        .unwrap();
        let parts: [&[u8]; 5] = [
            b"skubectl x",
            b"_",
            br#"j{"a":[true],"b":1}"#,
            b"/nonexistent-comb/kubeconfig",
            &[0],
        ];
        assert_eq!(full, crate::validity::hash(parts));
        assert_eq!(hex(full), "b4c32a85c10d28fc");
    }

    #[test]
    fn a_memo_half_reads_as_a_memo() {
        assert_eq!(
            Memo::from_half(
                &json!({"hash": "9c6001d328a94690", "stale": false, "age_ms": 4, "data": "prod"})
            ),
            Some(Memo {
                hash: Some("9c6001d328a94690".into()),
                stale: false,
                age_ms: 4,
                data: Some(json!("prod")),
                log: Vec::new(),
                alts: Vec::new(),
            })
        );
        assert_eq!(
            Memo::from_half(&json!({"stale": true, "age_ms": 4})),
            Some(Memo {
                hash: None,
                stale: true,
                age_ms: 4,
                data: None,
                log: Vec::new(),
                alts: Vec::new(),
            })
        );
        assert_eq!(Memo::from_half(&json!("x")), None);
    }

    #[test]
    fn persist_filter_records_store_and_retention_kwargs() {
        // Client template with cache()
        let ctx = client(&[], None);
        let (out, leaf) = leaf_render(
            ctx.clone(),
            None,
            false,
            "'val' | cache() | persist('history', max_rows=500, max_age='7d', dedupe=true)",
        );
        assert_eq!(out.unwrap(), "val");
        let want = PersistDirective {
            store: Some("history".into()),
            max_rows: Some(500),
            max_age: Some("7d".into()),
            dedupe: Some(true),
        };
        assert_eq!(leaf.persist, Some(want.clone()));
        assert_eq!(ctx.take_persist(), Some(want));

        // Daemon Source render (no memo frames) works without cache()
        let daemon_ctx = ctx_with(&[], None);
        let out = with_ctx(daemon_ctx.clone(), || {
            engine_env()
                .compile_expression(
                    "42 | persist(store='metrics', max_age='unlimited', dedupe=false)",
                )
                .unwrap()
                .eval(())
                .unwrap()
                .to_string()
        });
        assert_eq!(out, "42");
        assert_eq!(
            daemon_ctx.take_persist(),
            Some(PersistDirective {
                store: Some("metrics".into()),
                max_rows: None,
                max_age: Some("unlimited".into()),
                dedupe: Some(false),
            })
        );
    }

    #[test]
    fn persist_filter_without_cache_in_client_template_errors() {
        let (out, leaf) = render("'val' | persist('history')");
        let err = out.unwrap_err();
        assert!(
            err.contains("persist() requires cache()"),
            "unexpected error: {err}"
        );
        assert!(leaf.persist.is_none());
    }

    #[test]
    fn persist_filter_refuses_untrusted_project_file() {
        // Client leaf from an untrusted project file
        let ctx = client(&[], None);
        ctx.set_untrusted(Some("/repo/.comb.toml".into()));
        let (out, leaf) = leaf_render(ctx.clone(), None, false, "'val' | cache() | persist()");
        let err = out.unwrap_err();
        assert!(
            err.contains("persist() is off: /repo/.comb.toml is not trusted"),
            "unexpected error: {err}"
        );
        assert!(leaf.persist.is_none());
        assert!(ctx.take_persist().is_none());

        // Daemon Source render from an untrusted project file
        let daemon_ctx = ctx_with(&[], None);
        daemon_ctx.set_untrusted(Some("/repo/.comb.toml".into()));
        let err = with_ctx(daemon_ctx.clone(), || {
            engine_env()
                .compile_expression("42 | persist('history')")
                .unwrap()
                .eval(())
                .unwrap_err()
                .to_string()
        });
        assert!(
            err.contains("persist() is off: /repo/.comb.toml is not trusted"),
            "unexpected error: {err}"
        );
        assert!(daemon_ctx.take_persist().is_none());
    }
}
