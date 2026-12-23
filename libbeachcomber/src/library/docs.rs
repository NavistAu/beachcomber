//! Static documentation metadata for every template library function, filter,
//! and test registered in [`super::ITEMS`].
//!
//! Kept in sync with [`super::ITEMS`] and the live MiniJinja [`Environment`]
//! by unit tests in [`super::tests`], and exported as JSON by `doc-export`.

use serde::Serialize;

/// Documentation metadata for a single template builtin (function, filter, or test).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct DocItem {
    pub name: &'static str,
    pub signature: &'static str,
    pub summary: &'static str,
}

/// Complete inventory of documented template library items.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct DocInventory {
    pub functions: &'static [DocItem],
    pub filters: &'static [DocItem],
    pub tests: &'static [DocItem],
}

/// Return the full documentation inventory for beachcomber's template library.
pub fn doc_inventory() -> DocInventory {
    DocInventory {
        functions: FUNCTIONS,
        filters: FILTERS,
        tests: TESTS,
    }
}

/// Functions and values registered under `_` (`_.name(...)` or `_.name`).
pub const FUNCTIONS: &[DocItem] = &[
    DocItem {
        name: "bar",
        signature: "_.bar(width, part, ..., empty=none, fill_fg=none, text_fg=none, label_fg=none, bold=false)",
        summary: "Render a styled progress bar row of exact terminal column width from labels and tracks.",
    },
    DocItem {
        name: "exec",
        signature: "_.exec(cmd, timeout=, stdin=, sh=)",
        summary: "Run a command and return stdout; fail the render on non-zero exit.",
    },
    DocItem {
        name: "execa",
        signature: "_.execa(cmd, ok=, timeout=, stdin=, sh=)",
        summary: "Run a command and return {stdout, stderr, exit_code, signal} without failing on non-zero exit.",
    },
    DocItem {
        name: "exit",
        signature: "_.exit(code)",
        summary: "Signal comb watch --until to exit immediately with status code (0..=255).",
    },
    DocItem {
        name: "fail",
        signature: "_.fail(msg)",
        summary: "Abort the render with msg (alias for _.log.error).",
    },
    DocItem {
        name: "file_icon",
        signature: "_.file_icon(path)",
        summary: "Return an uncoloured Nerd Fonts glyph matching path by basename or longest extension.",
    },
    DocItem {
        name: "history",
        signature: "_.history(key, limit=50, since=none, until=none, store=none, layer=none)",
        summary: "Query persisted SQLite samples for key, returning a newest-first list of {at, value} dicts.",
    },
    DocItem {
        name: "hyperlink",
        signature: "_.hyperlink(url, text)",
        summary: "Wrap text in an OSC 8 terminal hyperlink to url.",
    },
    DocItem {
        name: "icon",
        signature: "_.icon(name)",
        summary: "Return a single Nerd Fonts glyph by name without the nf- prefix.",
    },
    DocItem {
        name: "log",
        signature: "_.log.{debug,info,warn,error,fatal}(msg)",
        summary: "Emit a log line at the given level; error aborts the render and fatal halts Source retries.",
    },
    DocItem {
        name: "lup",
        signature: "_.lup(name, all=, files=, dirs=, follow=, git=, root=)",
        summary: "Walk upward from the render directory to find the nearest entry named name.",
    },
    DocItem {
        name: "merge",
        signature: "_.merge(a, ...) / _.merge(list)",
        summary: "Deep-merge objects left to right (later keys win; none removes a key).",
    },
    DocItem {
        name: "net",
        signature: "_.net",
        summary: "Local network settings (interfaces, route, route6, dns), lazily populated per field.",
    },
    DocItem {
        name: "now",
        signature: "_.now()",
        summary: "Current render clock in whole Unix epoch seconds.",
    },
    DocItem {
        name: "os",
        signature: "_.os",
        summary: "Static OS info ({name, arch, distro, version}) read once per process.",
    },
    DocItem {
        name: "plugin",
        signature: "_.plugin(name, ...)",
        summary: "Invoke a configured beachcomber plugin from within a daemon Source.",
    },
    DocItem {
        name: "rand",
        signature: "_.rand() / _.rand(lo, hi)",
        summary: "Return a non-cryptographic random float in [0, 1) or number in [lo, hi].",
    },
    DocItem {
        name: "secret",
        signature: "_.secret(name)",
        summary: "Resolve a scoped secret from [daemon.secrets] for a daemon Source (scrubbed from logs and caches).",
    },
    DocItem {
        name: "self",
        signature: "_.self()",
        summary: "Return {key, provider, facet, field, path} for the current template evaluation target.",
    },
    DocItem {
        name: "spark",
        signature: "_.spark(values, lo=none, hi=none)",
        summary: "Render a sparkline of Unicode block glyphs scaled from lo to hi.",
    },
    DocItem {
        name: "spinner",
        signature: "_.spinner(frames, step='1s')",
        summary: "Select the current frame from frames based on the render clock and step duration.",
    },
    DocItem {
        name: "sql",
        signature: "_.sql(dsn, query, params=[], opts={})",
        summary: "Run a read-only parameterised SQL query in a daemon Source and return a list of row objects.",
    },
    DocItem {
        name: "url",
        signature: "_.url(address, method='GET', headers={}, body=none, timeout='10s', strict=true, rate=none, jitter=none)",
        summary: "Perform an HTTP(S) request in a daemon Source and return the UTF-8 response body.",
    },
];

/// Filters registered on the MiniJinja environment (`value | name(...)`).
pub const FILTERS: &[DocItem] = &[
    DocItem {
        name: "ago",
        signature: "t | ago(parts=2, floor='s')",
        summary: "Format the relative time between epoch timestamp t and _.now().",
    },
    DocItem {
        name: "avg",
        signature: "series | avg",
        summary: "Arithmetic mean of numeric values in a list or _.history() series.",
    },
    DocItem {
        name: "b64decode",
        signature: "s | b64decode",
        summary: "Decode standard base64 (padding optional) to UTF-8 text.",
    },
    DocItem {
        name: "b64encode",
        signature: "s | b64encode",
        summary: "Encode text as standard base64 with padding.",
    },
    DocItem {
        name: "basename",
        signature: "p | basename",
        summary: "Return the last path component (POSIX basename).",
    },
    DocItem {
        name: "bg",
        signature: "s | bg(colour)",
        summary: "Wrap s in an ANSI background colour sequence.",
    },
    DocItem {
        name: "bold",
        signature: "s | bold",
        summary: "Wrap s in ANSI bold (SGR 1).",
    },
    DocItem {
        name: "bytes",
        signature: "n | bytes",
        summary: "Format a byte count in 1024-based units (B, K, M, G, T, P).",
    },
    DocItem {
        name: "cache",
        signature: "v | cache(input, ...)",
        summary: "Memoisation checkpoint for a client template leaf, keyed by its inputs and watch() stamps.",
    },
    DocItem {
        name: "ceil",
        signature: "n | ceil",
        summary: "Least integer greater than or equal to n.",
    },
    DocItem {
        name: "choice",
        signature: "seq | choice",
        summary: "Pick one element uniformly at random from a list or one character from a string.",
    },
    DocItem {
        name: "clamp",
        signature: "n | clamp(lo, hi)",
        summary: "Clamp n to lo..=hi (either bound may be none for an open bound).",
    },
    DocItem {
        name: "compact",
        signature: "n | compact",
        summary: "Format a number with compact SI suffixes (k, M, G, T, P).",
    },
    DocItem {
        name: "delta",
        signature: "series | delta",
        summary: "Difference (newest - oldest) across a numeric list or _.history() series.",
    },
    DocItem {
        name: "dim",
        signature: "s | dim",
        summary: "Wrap s in ANSI dim/faint (SGR 2).",
    },
    DocItem {
        name: "dirname",
        signature: "p | dirname",
        summary: "Return the parent directory (POSIX dirname).",
    },
    DocItem {
        name: "duration",
        signature: "n | duration(parts=2, floor='ms')",
        summary: "Format seconds as a compact duration with up to parts consecutive units.",
    },
    DocItem {
        name: "exec",
        signature: "cmd | exec(timeout=, stdin=, sh=)",
        summary: "Run cmd and return stdout; fail the render on non-zero exit.",
    },
    DocItem {
        name: "execa",
        signature: "cmd | execa(ok=, timeout=, stdin=, sh=)",
        summary: "Run cmd and return {stdout, stderr, exit_code, signal} without failing on non-zero exit.",
    },
    DocItem {
        name: "exit",
        signature: "cond | exit(code=0)",
        summary: "When cond is truthy in comb watch --until, exit with status code (0..=255); otherwise return false.",
    },
    DocItem {
        name: "expanduser",
        signature: "p | expanduser",
        summary: "Expand a leading ~ using HOME from the render environment.",
    },
    DocItem {
        name: "ext",
        signature: "p | ext",
        summary: "Return the file extension without the leading dot.",
    },
    DocItem {
        name: "fg",
        signature: "s | fg(colour)",
        summary: "Wrap s in an ANSI foreground colour sequence.",
    },
    DocItem {
        name: "floor",
        signature: "n | floor",
        summary: "Greatest integer less than or equal to n.",
    },
    DocItem {
        name: "fmt",
        signature: "v | fmt(template)",
        summary: "Format a truthy value into template (replacing {}), or return undefined when falsy/absent.",
    },
    DocItem {
        name: "fromini",
        signature: "s | fromini",
        summary: "Parse INI text into nested objects.",
    },
    DocItem {
        name: "fromiso",
        signature: "s | fromiso",
        summary: "Parse an ISO 8601 / RFC 3339 date-time string into Unix epoch seconds.",
    },
    DocItem {
        name: "fromjson",
        signature: "s | fromjson(strict=true)",
        summary: "Parse JSON text into data (with strict=false, invalid JSON returns undefined and warns).",
    },
    DocItem {
        name: "fromtoml",
        signature: "s | fromtoml",
        summary: "Parse a TOML document into a map.",
    },
    DocItem {
        name: "fromyaml",
        signature: "s | fromyaml",
        summary: "Parse a single YAML document into data.",
    },
    DocItem {
        name: "glob",
        signature: "pattern | glob",
        summary: "Expand a shell-style glob to a sorted list of matching paths.",
    },
    DocItem {
        name: "hash",
        signature: "v | hash(alg)",
        summary: "Compute a lowercase hex digest using md5, sha1, sha256, or crc32.",
    },
    DocItem {
        name: "invert",
        signature: "s | invert",
        summary: "Wrap s in ANSI reverse video (SGR 7).",
    },
    DocItem {
        name: "italic",
        signature: "s | italic",
        summary: "Wrap s in ANSI italic (SGR 3).",
    },
    DocItem {
        name: "listening",
        signature: "target | listening",
        summary: "Return true if a Unix socket, loopback port, or host:port accepts a connection within 200ms.",
    },
    DocItem {
        name: "map",
        signature: "obj | map('filter', arg...)",
        summary: "Apply a filter to every value of an object preserving keys, or behave as standard map on lists.",
    },
    DocItem {
        name: "merge",
        signature: "a | merge(b, ...)",
        summary: "Deep-merge objects left to right (later keys win; none removes a key).",
    },
    DocItem {
        name: "omit",
        signature: "obj | omit(key, ...)",
        summary: "Return a copy of obj without the named keys.",
    },
    DocItem {
        name: "pad",
        signature: "s | pad(n, align='left')",
        summary: "Pad s with spaces to n terminal columns (left, right, or center).",
    },
    DocItem {
        name: "pct",
        signature: "r | pct(digits=0)",
        summary: "Format a ratio as a percentage string rounded to digits decimal places.",
    },
    DocItem {
        name: "persist",
        signature: "v | persist(store=, max_rows=, max_age=, dedupe=)",
        summary: "Persist values to a named SQLite store (requires cache() in client templates).",
    },
    DocItem {
        name: "pgrep",
        signature: "pattern | pgrep(regex=false, full=false)",
        summary: "Return a sorted list of PIDs matching pattern (glob by default, or regex).",
    },
    DocItem {
        name: "pick",
        signature: "obj | pick(key, ...)",
        summary: "Return a copy of obj containing only the named keys.",
    },
    DocItem {
        name: "pluck",
        signature: "v | pluck(path)",
        summary: "Deep lookup using key-path grammar (e.g. a.b[0], [-1], ['k.y']).",
    },
    DocItem {
        name: "ramp",
        signature: "n | ramp(thresholds, values)",
        summary: "Select values[i] for the first threshold where n < threshold, else the last value.",
    },
    DocItem {
        name: "rate",
        signature: "series | rate(per='1h')",
        summary: "Linear slope (newest - oldest) per unit of elapsed time over {at, value} history samples.",
    },
    DocItem {
        name: "read",
        signature: "p | read",
        summary: "Read a file as UTF-8 text (relative to render directory; ~ expands HOME).",
    },
    DocItem {
        name: "realpath",
        signature: "p | realpath",
        summary: "Resolve p to a canonical absolute path with symlinks expanded.",
    },
    DocItem {
        name: "regex_replace",
        signature: "s | regex_replace(pattern, repl, count=0)",
        summary: "Replace regex matches in s with repl (all matches when count=0, else first count).",
    },
    DocItem {
        name: "regex_search",
        signature: "s | regex_search(pattern)",
        summary: "Return the first regex match as a list ([0] full match, [1..] capture groups).",
    },
    DocItem {
        name: "relpath",
        signature: "p | relpath(base)",
        summary: "Compute the lexical relative path from base to p without following symlinks.",
    },
    DocItem {
        name: "seconds",
        signature: "d | seconds",
        summary: "Convert a duration string (e.g. '1h30m', '250ms') to seconds.",
    },
    DocItem {
        name: "shorten_path",
        signature: "p | shorten_path(n=1)",
        summary: "Replace HOME with ~ and shorten every path component except the last n.",
    },
    DocItem {
        name: "stat",
        signature: "p | stat",
        summary: "Return {size, mtime, kind, mode} for p without following a final symlink.",
    },
    DocItem {
        name: "strftime",
        signature: "t | strftime(fmt, tz=none)",
        summary: "Format Unix epoch timestamp t using strftime directives in tz or the render time zone.",
    },
    DocItem {
        name: "truncate",
        signature: "s | truncate(n, end='…', middle=false)",
        summary: "Truncate s to n terminal columns, preserving ANSI/OSC escapes and wide characters.",
    },
    DocItem {
        name: "truthy",
        signature: "v | truthy",
        summary: "Coerce bool-like text (true/false/yes/no/on/off/1/0) or numbers to a boolean.",
    },
    DocItem {
        name: "ttl",
        signature: "v | ttl(d)",
        summary: "Set the memo validity duration d (whole seconds, >= 1s) for a client template leaf.",
    },
    DocItem {
        name: "underline",
        signature: "s | underline",
        summary: "Wrap s in ANSI underline (SGR 4).",
    },
    DocItem {
        name: "values",
        signature: "series | values",
        summary: "Extract [r.value for r in series] from _.history() records (or pass numeric lists through).",
    },
    DocItem {
        name: "watch",
        signature: "v | watch(path, ...)",
        summary: "Register file paths whose modification invalidates a client template leaf's memo.",
    },
    DocItem {
        name: "which",
        signature: "name | which",
        summary: "Return the full path of the first executable named name on PATH.",
    },
    DocItem {
        name: "width",
        signature: "s | width",
        summary: "Display width of s in terminal columns (ignoring ANSI/OSC escapes).",
    },
];

/// Custom MiniJinja tests (`value is name`) registered by beachcomber.
/// (Standard MiniJinja built-in tests are documented separately.)
pub const TESTS: &[DocItem] = &[];
