//! Inline interactive trust reviewer (`comb trust`).
//!
//! No alternate screen: renders inline below the prompt and redraws both the
//! overview and step cards in place so nothing spams scrollback. Shows extracted
//! acting payloads (not raw template boilerplate) with coloured capability
//! badges and `comb` source labels (`config(...)`, `put(~)`, `persist(~)`,
//! `ditty(...)`). Lets the user stage `[A]pprove all` / `[D]eny all` on the
//! overview and press `Enter` to apply, or `[s]tep` through individual leaves
//! with `j`/`k`/arrow keys, `a`/`d`/`u` decisions, and `e`/`Space` 3-level
//! expand (compact payloads → full syntax-highlighted template/diff → cascade
//! view).

use super::{Decision, TermKey};
use std::fmt::Write as _;
use std::io::{self, Write};

/// Origin kind of a flagged trust item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    File,
    Ditty,
    Plugin,
    Bin,
    Put,
    Persist,
}

impl ItemKind {
    pub fn from_str_kind(s: &str) -> Self {
        match s {
            "ditty" => Self::Ditty,
            "plugin" => Self::Plugin,
            "bin" => Self::Bin,
            "put" => Self::Put,
            "persist" => Self::Persist,
            _ => Self::File,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Ditty => "ditty",
            Self::Plugin => "plugin",
            Self::Bin => "bin",
            Self::Put => "put",
            Self::Persist => "persist",
        }
    }
}

/// Staged user decision for one item during an interactive review.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Staged {
    Undecided,
    Approve,
    Deny,
}

impl Staged {
    pub fn from_decision(d: Option<Decision>) -> Self {
        match d {
            Some(Decision::Approve) => Self::Approve,
            Some(Decision::Deny) => Self::Deny,
            None => Self::Undecided,
        }
    }

    pub fn to_decision(self) -> Option<Decision> {
        match self {
            Self::Approve => Some(Decision::Approve),
            Self::Deny => Some(Decision::Deny),
            Self::Undecided => None,
        }
    }

    pub fn glyph(self, ascii: bool) -> &'static str {
        match (self, ascii) {
            (Self::Approve, false) => "✓",
            (Self::Approve, true) => "+",
            (Self::Deny, false) => "✗",
            (Self::Deny, true) => "x",
            (Self::Undecided, false) => "·",
            (Self::Undecided, true) => ".",
        }
    }

    fn styled_box(self, ansi: bool, ascii: bool) -> String {
        let g = self.glyph(ascii);
        if !ansi {
            return format!("[{g}]");
        }
        match self {
            Self::Approve => format!("\x1b[32m[{g}]\x1b[0m"),
            Self::Deny => format!("\x1b[31m[{g}]\x1b[0m"),
            Self::Undecided => format!("\x1b[2m[{g}]\x1b[0m"),
        }
    }
}

/// Progressive disclosure level for a leaf in Step Mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExpandLevel {
    #[default]
    Compact,
    Full,
    Cascade,
}

impl ExpandLevel {
    pub fn next(self) -> Self {
        match self {
            Self::Compact => Self::Full,
            Self::Full => Self::Cascade,
            Self::Cascade => Self::Compact,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Full => "full",
            Self::Cascade => "cascade",
        }
    }
}

/// One flagged item presented in the interactive review.
#[derive(Debug, Clone)]
pub struct ReviewItem {
    pub kind: ItemKind,
    pub scope: String,
    pub provider: String,
    pub leaf: String,
    pub path: Option<String>,
    pub text: String,
    pub was: Option<String>,
    pub sha256: String,
    pub calls: Vec<String>,
    pub detail: Option<String>,
    pub staged: Staged,
    pub expand: ExpandLevel,
    pub cascade: Option<String>,
}

impl ReviewItem {
    /// Construct a [`ReviewItem`] from the daemon's wire [`PendingTrustItem`].
    pub fn from_pending(p: &libbeachcomber::protocol::PendingTrustItem) -> Self {
        Self {
            kind: ItemKind::from_str_kind(&p.kind),
            scope: p.scope.clone(),
            provider: p.provider.clone(),
            leaf: p.leaf.clone(),
            path: p.path.clone(),
            text: p.text.clone(),
            was: p.was.clone(),
            sha256: p.sha256.clone(),
            calls: p.calls.clone(),
            detail: p.detail.clone(),
            staged: Staged::Undecided,
            expand: ExpandLevel::Compact,
            cascade: None,
        }
    }

    /// Clean target label (`provider.field` without redundant TOML table prefixes).
    pub fn display_key(&self) -> String {
        if self.provider.is_empty() || self.leaf == "*" {
            return self.detail.clone().unwrap_or_else(|| self.scope.clone());
        }
        let p = &self.provider;
        for prefix in [
            format!("client.providers.{p}.template."),
            format!("daemon.providers.{p}.template."),
        ] {
            if let Some(rest) = self.leaf.strip_prefix(&prefix) {
                return format!("{p}.{rest}");
            }
        }
        let var_prefix = format!("client.providers.{p}.var.");
        if let Some(rest) = self.leaf.strip_prefix(&var_prefix) {
            return format!("{p}.var.{rest}");
        }
        let macro_prefix = format!("client.providers.{p}.macro.");
        if let Some(rest) = self.leaf.strip_prefix(&macro_prefix) {
            return format!("{p}:macro.{rest}");
        }
        let src_prefix = format!("daemon.providers.{p}.");
        if let Some(rest) = self.leaf.strip_prefix(&src_prefix) {
            return format!("{p}.{rest}");
        }
        format!("{p}.{}", self.leaf)
    }

    /// Origin formatted in `comb`'s own source style: `config(...)`, `ditty(...)`,
    /// `put(~)`, `persist(~)`, `plugin(...)`, `bin(...)`.
    pub fn source_label(&self) -> String {
        let loc = self.path.as_deref().unwrap_or("~");
        match self.kind {
            ItemKind::File => format!("config({})", self.detail.as_deref().unwrap_or(&self.scope)),
            ItemKind::Ditty => {
                let id = self
                    .detail
                    .as_deref()
                    .and_then(|d| d.strip_prefix("ditty "))
                    .or(self.detail.as_deref())
                    .unwrap_or(&self.scope);
                format!("ditty({id})")
            }
            ItemKind::Put => format!("put({loc})"),
            ItemKind::Persist => format!("persist({loc})"),
            ItemKind::Plugin => {
                let d = self.detail.as_deref().unwrap_or(&self.scope);
                let inner = d.strip_prefix("ditty ").unwrap_or(d);
                format!("plugin({inner})")
            }
            ItemKind::Bin => {
                let d = self.detail.as_deref().unwrap_or(&self.scope);
                let inner = d.strip_prefix("ditty ").unwrap_or(d);
                format!("bin({inner})")
            }
        }
    }

    /// Uppercase capability badges (`EXEC`, `HTTP`, `SQL`, `SECRET`, `NET`, `PLUGIN`, `BIN`, `PERSIST`).
    pub fn badges(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        for c in &self.calls {
            let badge = badge_for_call(c);
            if !out.contains(&badge) {
                out.push(badge);
            }
        }
        if out.is_empty() {
            match self.kind {
                ItemKind::Plugin => out.push("PLUGIN"),
                ItemKind::Bin => out.push("BIN"),
                _ => out.push("ACT"),
            }
        }
        out
    }

    /// Extracted `(BADGE, payload)` pairs for Level 0 compact rendering.
    pub fn payloads(&self) -> Vec<(&'static str, String)> {
        if matches!(self.kind, ItemKind::Plugin | ItemKind::Bin) {
            let badge = if self.kind == ItemKind::Bin {
                "BIN"
            } else {
                "PLUGIN"
            };
            return vec![(badge, escape_ctrl(self.text.trim()))];
        }
        let extracted = extract_acting_payloads(&self.text);
        if !extracted.is_empty() {
            return extracted;
        }
        let badge = self.badges().into_iter().next().unwrap_or("ACT");
        vec![(badge, compact_preview(&self.text, 88))]
    }
}

/// Map a raw acting call name (`"exec"`, `"url"`, `"secret"`, …) to its
/// uppercase capability badge (`"EXEC"`, `"HTTP"`, `"SECRET"`, …).
pub fn badge_for_call(call: &str) -> &'static str {
    match call {
        "exec" | "execa" => "EXEC",
        "url" => "HTTP",
        "sql" => "SQL",
        "secret" => "SECRET",
        "listening" => "NET",
        "plugin" => "PLUGIN",
        "bin" => "BIN",
        "persist" => "PERSIST",
        _ => "ACT",
    }
}

fn styled_badge(badge: &str, ansi: bool) -> String {
    let padded = format!("{badge:<7}");
    if !ansi {
        return padded;
    }
    let colour = match badge {
        "EXEC" => "\x1b[1;33m",           // bold yellow
        "HTTP" | "NET" => "\x1b[1;36m",   // bold cyan
        "SECRET" => "\x1b[1;35m",         // bold magenta
        "SQL" => "\x1b[1;34m",            // bold blue
        "PLUGIN" | "BIN" => "\x1b[1;31m", // bold red
        "PERSIST" => "\x1b[1;32m",        // bold green
        _ => "\x1b[1m",
    };
    format!("{colour}{padded}\x1b[0m")
}

/// Extract `(BADGE, payload)` pairs for each acting call in `text`, stripping
/// `_.` and the function/filter name so the reviewer sees only the dangerous
/// moving parts (command, URL, secret name, SQL query, host:port, etc.).
pub fn extract_acting_payloads(text: &str) -> Vec<(&'static str, String)> {
    let mut found: Vec<(usize, &'static str, String)> = Vec::new();
    let bytes = text.as_bytes();
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';

    for name in [
        "execa",
        "exec",
        "url",
        "sql",
        "secret",
        "plugin",
        "persist",
        "listening",
    ] {
        for (at, _) in text.match_indices(name) {
            let end = at + name.len();
            if (at > 0 && is_word(bytes[at - 1])) || (end < bytes.len() && is_word(bytes[end])) {
                continue;
            }
            let before = text[..at].trim_end();
            let after = text[end..].trim_start();

            if let Some(before_pipe) = before.strip_suffix('|') {
                // Filter form: `<operand> | name` or `<operand> | name(args)`
                let operand = extract_pipe_operand(before_pipe);
                let args = after
                    .starts_with('(')
                    .then(|| extract_paren_inner(after))
                    .flatten();
                let payload = match (operand.is_empty(), args) {
                    (false, Some(a)) if !a.is_empty() => format!("{operand} ({a})"),
                    (false, _) => operand,
                    (true, Some(a)) if !a.is_empty() => a,
                    _ => String::new(),
                };
                if !payload.is_empty() {
                    found.push((at, badge_for_call(name), escape_ctrl(&payload)));
                }
            } else if after.starts_with('(')
                && (before.ends_with("_.") || !before.ends_with('.'))
                && let Some(inner) = extract_paren_inner(after)
            {
                // Function form: `_.name(args)` or `name(args)`
                found.push((at, badge_for_call(name), escape_ctrl(inner.trim())));
            }
        }
    }

    found.sort_by_key(|(pos, _, _)| *pos);
    found
        .into_iter()
        .map(|(_, badge, payload)| (badge, payload))
        .collect()
}

/// Extract the text inside a balanced `(...)` starting at `s[0] == '('`.
fn extract_paren_inner(s: &str) -> Option<String> {
    let mut chars = s.char_indices();
    if chars.next()?.1 != '(' {
        return None;
    }
    let mut depth = 1usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in chars {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => quote = Some(ch),
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(s[1..idx].to_string());
                }
            }
            _ => {}
        }
    }
    None
}

/// Extract the operand immediately before a `|` filter pipe.
fn extract_pipe_operand(before_pipe: &str) -> String {
    let trimmed = before_pipe.trim_end();
    // Stop at Jinja tag opener (`{{`, `{%`) or prior `|` / `=` / `,` outside quotes.
    let mut start = 0usize;
    let bytes = trimmed.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = bytes.len();
    while i > 0 {
        i -= 1;
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q && (i == 0 || bytes[i - 1] != b'\\') {
                quote = None;
            }
            continue;
        }
        match b {
            b'\'' | b'"' => quote = Some(b),
            b'{' if i > 0 && matches!(bytes[i - 1], b'{' | b'%') => {
                start = i + 1;
                break;
            }
            b'%' if i > 0 && bytes[i - 1] == b'{' => {
                start = i + 1;
                break;
            }
            b'|' | b'=' | b'\n' => {
                start = i + 1;
                break;
            }
            _ => {}
        }
    }
    trimmed[start..].trim().to_string()
}

/// Lightweight syntax highlighter for payloads and Jinja templates.
/// Expects `escaped` text (control chars already escaped via [`escape_ctrl`]).
fn highlight_expr(escaped: &str, ansi: bool) -> String {
    if !ansi {
        return escaped.to_string();
    }
    let mut out = String::with_capacity(escaped.len() + 32);
    let chars: Vec<char> = escaped.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        // Jinja delimiters `{{`, `}}`, `{%`, `%}`
        if i + 1 < chars.len()
            && matches!(
                (chars[i], chars[i + 1]),
                ('{', '{') | ('}', '}') | ('{', '%') | ('%', '}')
            )
        {
            out.push_str("\x1b[2;36m");
            out.push(chars[i]);
            out.push(chars[i + 1]);
            out.push_str("\x1b[0m");
            i += 2;
            continue;
        }
        // Quoted string literal `'...'` or `"..."`
        if matches!(chars[i], '\'' | '"') {
            let q = chars[i];
            out.push_str("\x1b[32m");
            out.push(q);
            i += 1;
            let mut esc = false;
            while i < chars.len() {
                let c = chars[i];
                out.push(c);
                i += 1;
                if esc {
                    esc = false;
                } else if c == '\\' {
                    esc = true;
                } else if c == q {
                    break;
                }
            }
            out.push_str("\x1b[0m");
            continue;
        }
        // Highlight `_.<fn>` calls in full template view
        if chars[i] == '_' && i + 1 < chars.len() && chars[i + 1] == '.' {
            let mut end = i + 2;
            while end < chars.len() && (chars[end].is_ascii_alphanumeric() || chars[end] == '_') {
                end += 1;
            }
            out.push_str("\x1b[1;33m");
            for &c in &chars[i..end] {
                out.push(c);
            }
            out.push_str("\x1b[0m");
            i = end;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Current stage of the interactive review.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Overview,
    Step,
}

/// Final outcome of an interactive review session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewOutcome {
    /// User confirmed and wants staged decisions applied.
    Apply,
    /// User cancelled (`q`, `Esc`, `Ctrl-C`, or declined confirm).
    Cancel,
}

/// Pure, testable state machine for the inline `comb trust` reviewer.
#[derive(Debug, Clone)]
pub struct ReviewSession {
    pub items: Vec<ReviewItem>,
    pub read_only_summary: Vec<String>,
    pub show_read_only: bool,
    pub stage: Stage,
    pub cursor: usize,
}

impl ReviewSession {
    pub fn new(items: Vec<ReviewItem>, read_only_summary: Vec<String>) -> Self {
        Self {
            items,
            read_only_summary,
            show_read_only: false,
            stage: Stage::Overview,
            cursor: 0,
        }
    }

    pub fn counts(&self) -> (usize, usize, usize) {
        let mut approve = 0;
        let mut deny = 0;
        let mut undecided = 0;
        for it in &self.items {
            match it.staged {
                Staged::Approve => approve += 1,
                Staged::Deny => deny += 1,
                Staged::Undecided => undecided += 1,
            }
        }
        (approve, deny, undecided)
    }

    /// Process one keypress. Returns `Some(ReviewOutcome)` when the session ends.
    pub fn handle_key(&mut self, key: TermKey) -> Option<ReviewOutcome> {
        match self.stage {
            Stage::Overview => match key {
                TermKey::Char('A') => {
                    for it in &mut self.items {
                        if it.staged == Staged::Undecided {
                            it.staged = Staged::Approve;
                        }
                    }
                    None
                }
                TermKey::Char('D') => {
                    for it in &mut self.items {
                        if it.staged == Staged::Undecided {
                            it.staged = Staged::Deny;
                        }
                    }
                    None
                }
                TermKey::Enter => {
                    let (a, d, _) = self.counts();
                    if a + d > 0 {
                        Some(ReviewOutcome::Apply)
                    } else {
                        None
                    }
                }
                TermKey::Char('s' | 'S') => {
                    // Start at the first undecided item if any, else 0.
                    self.cursor = self
                        .items
                        .iter()
                        .position(|it| it.staged == Staged::Undecided)
                        .unwrap_or(0);
                    self.stage = Stage::Step;
                    None
                }
                TermKey::Char('v' | 'V') => {
                    if !self.read_only_summary.is_empty() {
                        self.show_read_only = !self.show_read_only;
                    }
                    None
                }
                TermKey::Char('q' | 'Q') | TermKey::Esc | TermKey::CtrlC => {
                    Some(ReviewOutcome::Cancel)
                }
                _ => None,
            },
            Stage::Step => match key {
                TermKey::Char('j') | TermKey::Down => {
                    if !self.items.is_empty() {
                        self.cursor = (self.cursor + 1).min(self.items.len() - 1);
                    }
                    None
                }
                TermKey::Char('k') | TermKey::Up => {
                    self.cursor = self.cursor.saturating_sub(1);
                    None
                }
                TermKey::Char('a' | 'y') => {
                    if let Some(it) = self.items.get_mut(self.cursor) {
                        it.staged = Staged::Approve;
                    }
                    self.advance_or_overview();
                    None
                }
                TermKey::Char('d' | 'n') => {
                    if let Some(it) = self.items.get_mut(self.cursor) {
                        it.staged = Staged::Deny;
                    }
                    self.advance_or_overview();
                    None
                }
                TermKey::Char('u' | 's') => {
                    if let Some(it) = self.items.get_mut(self.cursor) {
                        it.staged = Staged::Undecided;
                    }
                    self.advance_or_overview();
                    None
                }
                TermKey::Char('e' | 'E' | ' ') => {
                    if let Some(it) = self.items.get_mut(self.cursor) {
                        it.expand = it.expand.next();
                    }
                    None
                }
                TermKey::Char('A') => {
                    for it in &mut self.items {
                        if it.staged == Staged::Undecided {
                            it.staged = Staged::Approve;
                        }
                    }
                    self.stage = Stage::Overview;
                    None
                }
                TermKey::Char('D') => {
                    for it in &mut self.items {
                        if it.staged == Staged::Undecided {
                            it.staged = Staged::Deny;
                        }
                    }
                    self.stage = Stage::Overview;
                    None
                }
                TermKey::Esc
                | TermKey::Enter
                | TermKey::Char('o' | 'O' | 'b' | 'B' | 'f' | 'F') => {
                    self.stage = Stage::Overview;
                    None
                }
                TermKey::Char('q' | 'Q') | TermKey::CtrlC => Some(ReviewOutcome::Cancel),
                _ => None,
            },
        }
    }

    fn advance_or_overview(&mut self) {
        if self.cursor + 1 < self.items.len() {
            self.cursor += 1;
        } else {
            self.stage = Stage::Overview;
        }
    }

    /// Context-sensitive prompt for Stage 1 (Overview), reducing available actions
    /// as items are staged.
    pub fn overview_prompt(&self, ascii: bool) -> String {
        let (a, d, u) = self.counts();
        let mut parts: Vec<String> = Vec::new();
        if a + d > 0 {
            let mut tally = Vec::new();
            if a > 0 {
                tally.push(format!("{a}{}", Staged::Approve.glyph(ascii)));
            }
            if d > 0 {
                tally.push(format!("{d}{}", Staged::Deny.glyph(ascii)));
            }
            parts.push(format!("[Enter] apply ({})", tally.join(" ")));
        }
        if u > 0 {
            if a + d == 0 {
                parts.push("[A]pprove all".into());
                parts.push("[D]eny all".into());
            } else {
                parts.push("[A]pprove rest".into());
                parts.push("[D]eny rest".into());
            }
            parts.push("[s]tep".into());
        } else {
            parts.push("[s]tep to edit".into());
        }
        if !self.read_only_summary.is_empty() {
            if self.show_read_only {
                parts.push("[v]hide read-only".into());
            } else {
                parts.push("[v]iew read-only".into());
            }
        }
        parts.push("[q]uit".into());
        format!("{} > ", parts.join("  "))
    }

    /// Render the Stage 1 overview (safe for both TTY and non-TTY inspection).
    pub fn render_overview(&self, ansi: bool, ascii: bool) -> String {
        let mut out = String::new();
        let bold = if ansi { "\x1b[1m" } else { "" };
        let dim = if ansi { "\x1b[2m" } else { "" };
        let yellow = if ansi { "\x1b[33m" } else { "" };
        let reset = if ansi { "\x1b[0m" } else { "" };

        let noun = if self.items.len() == 1 {
            "item"
        } else {
            "items"
        };
        let _ = writeln!(
            out,
            "{bold}comb trust{reset} — {} flagged {noun}",
            self.items.len()
        );
        let _ = writeln!(out);
        for item in &self.items {
            let status = item.staged.styled_box(ansi, ascii);
            let src = item.source_label();
            let changed = if item.was.is_some() {
                format!(" {yellow}(changed){reset}")
            } else {
                String::new()
            };
            let _ = writeln!(
                out,
                "  {status} {bold}{}{reset}  {dim}{}{reset}{changed}",
                escape_ctrl(&item.display_key()),
                escape_ctrl(&src),
            );
            for (badge, payload) in item.payloads() {
                let _ = writeln!(
                    out,
                    "      {} {}",
                    styled_badge(badge, ansi),
                    highlight_expr(&payload, ansi),
                );
            }
            let _ = writeln!(out);
        }
        if !self.read_only_summary.is_empty() {
            if self.show_read_only {
                let _ = writeln!(
                    out,
                    "  {dim}Read-only leaves ({}):{reset}",
                    self.read_only_summary.len()
                );
                for line in &self.read_only_summary {
                    let _ = writeln!(out, "    {dim}{}{reset}", escape_ctrl(line));
                }
            } else {
                let _ = writeln!(
                    out,
                    "  {dim}+ {} read-only leaf/leaves hidden (press v to view){reset}",
                    self.read_only_summary.len()
                );
            }
            let _ = writeln!(out);
        }
        out
    }

    /// Render the currently focused item in Stage 2 (Step Mode).
    pub fn render_step_card(&self, ansi: bool, ascii: bool) -> String {
        let mut out = String::new();
        let Some(item) = self.items.get(self.cursor) else {
            return out;
        };
        let bold = if ansi { "\x1b[1m" } else { "" };
        let dim = if ansi { "\x1b[2m" } else { "" };
        let red = if ansi { "\x1b[31m" } else { "" };
        let green = if ansi { "\x1b[32m" } else { "" };
        let reset = if ansi { "\x1b[0m" } else { "" };
        let status = item.staged.styled_box(ansi, ascii);
        let src = item.source_label();

        let _ = writeln!(
            out,
            "  {dim}[{}/{}]{reset} {status} {bold}{}{reset}  {dim}{} · view: {}{reset}",
            self.cursor + 1,
            self.items.len(),
            escape_ctrl(&item.display_key()),
            escape_ctrl(&src),
            item.expand.label(),
        );
        match item.expand {
            ExpandLevel::Compact => {
                for (badge, payload) in item.payloads() {
                    let _ = writeln!(
                        out,
                        "        {} {}",
                        styled_badge(badge, ansi),
                        highlight_expr(&payload, ansi),
                    );
                }
                if let Some(was) = &item.was {
                    let _ = writeln!(out, "        {dim}was: {}{reset}", compact_preview(was, 84));
                }
            }
            ExpandLevel::Full => {
                let _ = writeln!(
                    out,
                    "        {dim}scope:{reset}  {}",
                    escape_ctrl(&item.scope)
                );
                let _ = writeln!(
                    out,
                    "        {dim}sha256:{reset} {}",
                    escape_ctrl(&item.sha256)
                );
                if let Some(was) = &item.was {
                    let _ = writeln!(out, "        {dim}--- previous (trusted){reset}");
                    for line in was.lines() {
                        let _ = writeln!(out, "        {red}- {}{reset}", escape_ctrl(line));
                    }
                    let _ = writeln!(out, "        {dim}+++ current{reset}");
                    for line in item.text.lines() {
                        let _ = writeln!(out, "        {green}+ {}{reset}", escape_ctrl(line));
                    }
                } else {
                    for line in item.text.lines() {
                        let _ = writeln!(
                            out,
                            "        {dim}|{reset} {}",
                            highlight_expr(&escape_ctrl(line), ansi)
                        );
                    }
                }
            }
            ExpandLevel::Cascade => {
                let _ = writeln!(
                    out,
                    "        {dim}scope:{reset} {}",
                    escape_ctrl(&item.scope)
                );
                if let Some(cascade) = &item.cascade {
                    for line in cascade.lines() {
                        let _ = writeln!(out, "        {}", escape_ctrl(line));
                    }
                } else {
                    let _ = writeln!(
                        out,
                        "        {dim}(cascade view unavailable for {} item){reset}",
                        item.kind.label()
                    );
                }
            }
        }
        let (a, d, u) = self.counts();
        let _ = writeln!(
            out,
            "  {dim}j/k/↑↓ move · a approve · d deny · u skip · e/Space expand · Esc/Enter overview · q quit  ({a}✓ {d}✗ {u}·){reset}"
        );
        out
    }
}

/// Number of terminal rows the cursor sits below the first line of `frame`
/// after printing `frame` to a terminal of width `cols`.
fn cursor_rows_below_top(frame: &str, cols: usize) -> usize {
    let cols = cols.max(1);
    let mut parts = frame.split('\n').peekable();
    let mut rows = 0usize;
    while let Some(line) = parts.next() {
        let is_last = parts.peek().is_none();
        let line_rows = libbeachcomber::term::width(line).max(1).div_ceil(cols);
        if is_last {
            rows += line_rows.saturating_sub(1);
        } else {
            rows += line_rows;
        }
    }
    rows
}

/// Run the interactive inline replace-in-place review loop on a TTY.
pub fn run_interactive<F>(
    session: &mut ReviewSession,
    mut load_cascade: F,
    ansi: bool,
    ascii: bool,
) -> io::Result<ReviewOutcome>
where
    F: FnMut(&ReviewItem) -> Option<String>,
{
    let mut stdout = io::stdout();
    let can_redraw = std::env::var_os("TERM").is_none_or(|t| t != "dumb");
    let mut drawn_rows: Option<usize> = None;

    let clear_drawn = |out: &mut io::Stdout, rows: &mut Option<usize>| -> io::Result<()> {
        if let Some(n) = rows.take()
            && can_redraw
        {
            if n > 0 {
                write!(out, "\r\x1b[{n}A\x1b[J")?;
            } else {
                write!(out, "\r\x1b[J")?;
            }
        }
        Ok(())
    };

    loop {
        if session.stage == Stage::Step
            && let Some(item) = session.items.get_mut(session.cursor)
            && item.expand == ExpandLevel::Cascade
            && item.cascade.is_none()
        {
            item.cascade = load_cascade(item);
        }

        clear_drawn(&mut stdout, &mut drawn_rows)?;
        let frame = match session.stage {
            Stage::Overview => format!(
                "{}{}",
                session.render_overview(ansi, ascii),
                session.overview_prompt(ascii)
            ),
            Stage::Step => session.render_step_card(ansi, ascii),
        };
        let cols = terminal_size::terminal_size()
            .map(|(w, _)| usize::from(w.0).max(20))
            .unwrap_or(80);
        drawn_rows = Some(cursor_rows_below_top(&frame, cols));
        write!(stdout, "{frame}")?;
        stdout.flush()?;

        let Some(key) = super::read_term_key()? else {
            if !frame.ends_with('\n') {
                writeln!(stdout)?;
            }
            return Ok(ReviewOutcome::Cancel);
        };
        if let Some(outcome) = session.handle_key(key) {
            if !frame.ends_with('\n') {
                writeln!(stdout)?;
            }
            return Ok(outcome);
        }
    }
}

/// Apply staged `Approve` / `Deny` decisions from `items` to `registry`,
/// pinned to each item's exact `sha256`:
/// - Approved `Plugin` / `Bin` items write a normal `Closure` approval (and
///   clear any `"*"` denial).
/// - All other decisions write per-leaf entries atomically via
///   [`super::Registry::apply_leaf_decisions`].
///
/// Returns `(approved_count, denied_count)`.
pub fn apply_review_decisions(
    registry: &mut super::Registry,
    items: &[ReviewItem],
    how: super::How,
) -> io::Result<(usize, usize)> {
    let mut approved_count = 0usize;
    let mut denied_count = 0usize;
    let mut leaf_updates: Vec<(String, String, String, Option<Decision>)> = Vec::new();
    let mut binary_approvals: Vec<super::Closure> = Vec::new();

    for item in items {
        let Some(dec) = item.staged.to_decision() else {
            continue;
        };
        match dec {
            Decision::Approve => approved_count += 1,
            Decision::Deny => denied_count += 1,
        }
        if matches!(item.kind, ItemKind::Plugin | ItemKind::Bin) && dec == Decision::Approve {
            let closure = registry.closure(&item.scope)?;
            binary_approvals.push(closure);
        } else {
            leaf_updates.push((
                item.scope.clone(),
                item.leaf.clone(),
                item.sha256.clone(),
                Some(dec),
            ));
        }
    }

    if !binary_approvals.is_empty() {
        let pairs: Vec<(&super::Closure, super::How)> = binary_approvals
            .iter()
            .map(|c| (c, how.clone()))
            .collect();
        registry.approve_all(pairs, true)?;
    }
    if !leaf_updates.is_empty() {
        registry.apply_leaf_decisions(&leaf_updates, how)?;
    }

    Ok((approved_count, denied_count))
}

/// Escape ASCII control characters (including ESC `\x1b` and `\r`) so untrusted
/// file or `comb put` content cannot inject terminal escape sequences.
pub fn escape_ctrl(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch.is_control() {
            for esc in ch.escape_default() {
                out.push(esc);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn compact_preview(text: &str, max_chars: usize) -> String {
    let single = escape_ctrl(text.trim());
    let count = single.chars().count();
    if count <= max_chars {
        single
    } else {
        let truncated: String = single.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{truncated}…")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_item(leaf: &str, text: &str, call: &str) -> ReviewItem {
        ReviewItem {
            kind: ItemKind::File,
            scope: "/proj/.comb.toml".into(),
            provider: "git".into(),
            leaf: leaf.into(),
            path: Some("/proj".into()),
            text: text.into(),
            was: None,
            sha256: "abc123".into(),
            calls: vec![call.into()],
            detail: Some("~/proj/.comb.toml".into()),
            staged: Staged::Undecided,
            expand: ExpandLevel::Compact,
            cascade: Some("git:template:config:project.status  ◀ pending".into()),
        }
    }

    #[test]
    fn extracts_acting_payloads_without_boilerplate() {
        assert_eq!(
            extract_acting_payloads("{{ _.exec('whoami') | trim }}"),
            vec![("EXEC", "'whoami'".into())]
        );
        assert_eq!(
            extract_acting_payloads("{{ _.url('https://httpbin.org/status/200', strict=false) }}"),
            vec![(
                "HTTP",
                "'https://httpbin.org/status/200', strict=false".into()
            )]
        );
        assert_eq!(
            extract_acting_payloads("{{ _.secret('demo_token') }}"),
            vec![("SECRET", "'demo_token'".into())]
        );
        assert_eq!(
            extract_acting_payloads("{{ '10.0.0.1:443' | listening }}"),
            vec![("NET", "'10.0.0.1:443'".into())]
        );
        assert_eq!(
            extract_acting_payloads("{{ 'echo hi' | exec }}"),
            vec![("EXEC", "'echo hi'".into())]
        );
    }

    #[test]
    fn display_key_and_source_label_are_concise() {
        let item = sample_item(
            "client.providers.git.template.whoami",
            "{{ _.exec('whoami') }}",
            "exec",
        );
        assert_eq!(item.display_key(), "git.whoami");
        assert_eq!(item.source_label(), "config(~/proj/.comb.toml)");

        let mut put_item = sample_item("greeting", "{{ _.exec('hi') }}", "exec");
        put_item.kind = ItemKind::Put;
        put_item.path = None;
        assert_eq!(put_item.source_label(), "put(~)");
    }

    #[test]
    fn two_stage_approve_all_stages_on_overview_then_enter_applies() {
        let mut s = ReviewSession::new(
            vec![
                sample_item("a", "{{ _.exec('a') }}", "exec"),
                sample_item("b", "{{ _.url('https://x') }}", "url"),
            ],
            vec![],
        );
        assert_eq!(s.stage, Stage::Overview);
        // Enter before any decisions does nothing.
        assert_eq!(s.handle_key(TermKey::Enter), None);
        // 'A' stages all items and stays on Overview with reduced actions.
        assert_eq!(s.handle_key(TermKey::Char('A')), None);
        assert_eq!(s.stage, Stage::Overview);
        assert_eq!(s.counts(), (2, 0, 0));
        let prompt = s.overview_prompt(false);
        assert!(prompt.contains("[Enter] apply (2✓)"), "{prompt}");
        assert!(prompt.contains("[s]tep to edit"), "{prompt}");
        assert!(!prompt.contains("[A]pprove"), "{prompt}");
        // Enter on Overview applies immediately (no second confirm dialog).
        assert_eq!(s.handle_key(TermKey::Enter), Some(ReviewOutcome::Apply));
    }

    #[test]
    fn step_mode_navigation_decisions_and_expand_cycling() {
        let mut s = ReviewSession::new(
            vec![
                sample_item("a", "{{ _.exec('a') }}", "exec"),
                sample_item("b", "{{ _.url('https://x') }}", "url"),
            ],
            vec![],
        );
        assert_eq!(s.handle_key(TermKey::Char('s')), None);
        assert_eq!(s.stage, Stage::Step);
        assert_eq!(s.cursor, 0);

        // Esc in Step Mode returns to Overview instead of cancelling.
        assert_eq!(s.handle_key(TermKey::Esc), None);
        assert_eq!(s.stage, Stage::Overview);
        assert_eq!(s.handle_key(TermKey::Char('s')), None);
        assert_eq!(s.stage, Stage::Step);

        assert_eq!(s.items[0].expand, ExpandLevel::Compact);
        s.handle_key(TermKey::Char('e'));
        assert_eq!(s.items[0].expand, ExpandLevel::Full);
        s.handle_key(TermKey::Char(' '));
        assert_eq!(s.items[0].expand, ExpandLevel::Cascade);
        s.handle_key(TermKey::Char('e'));
        assert_eq!(s.items[0].expand, ExpandLevel::Compact);

        s.handle_key(TermKey::Down);
        assert_eq!(s.cursor, 1);
        s.handle_key(TermKey::Up);
        assert_eq!(s.cursor, 0);
        s.handle_key(TermKey::Char('j'));
        assert_eq!(s.cursor, 1);
        s.handle_key(TermKey::Char('k'));
        assert_eq!(s.cursor, 0);

        // Approving item 0 advances to item 1; denying last item returns to Overview.
        s.handle_key(TermKey::Char('a'));
        assert_eq!(s.items[0].staged, Staged::Approve);
        assert_eq!(s.stage, Stage::Step);
        assert_eq!(s.cursor, 1);
        s.handle_key(TermKey::Char('d'));
        assert_eq!(s.items[1].staged, Staged::Deny);
        assert_eq!(s.stage, Stage::Overview);
        let prompt = s.overview_prompt(false);
        assert!(prompt.contains("[Enter] apply (1✓ 1✗)"), "{prompt}");
        assert!(!prompt.contains("[A]pprove"), "{prompt}");
        assert_eq!(s.handle_key(TermKey::Enter), Some(ReviewOutcome::Apply));
    }

    #[test]
    fn cursor_rows_below_top_handles_trailing_newline_and_wrapping() {
        assert_eq!(cursor_rows_below_top("a\nb\n", 80), 2);
        assert_eq!(cursor_rows_below_top("a\nb\nprompt > ", 80), 2);
        assert_eq!(cursor_rows_below_top("single", 80), 0);
        // 90-char prompt wraps onto 2 rows at width 80 -> 1 extra row below top.
        let wide = format!("a\n{}", "x".repeat(90));
        assert_eq!(cursor_rows_below_top(&wide, 80), 2);
    }

    #[test]
    fn escape_control_chars_at_all_expand_levels() {
        let mut item = sample_item("evil", "{{ _.exec('\x1b[2J\rhi') }}", "exec");
        item.cascade = Some("layer \x1b[31minjected".into());
        let mut s = ReviewSession::new(vec![item], vec![]);
        let overview = s.render_overview(false, false);
        assert!(!overview.contains('\x1b'), "{overview:?}");
        assert!(!overview.contains('\r'), "{overview:?}");

        s.stage = Stage::Step;
        for level in [
            ExpandLevel::Compact,
            ExpandLevel::Full,
            ExpandLevel::Cascade,
        ] {
            s.items[0].expand = level;
            let card = s.render_step_card(false, false);
            assert!(!card.contains('\x1b'), "{level:?}: {card:?}");
            assert!(!card.contains('\r'), "{level:?}: {card:?}");
        }
    }
}
