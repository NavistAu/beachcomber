//! Inline two-stage interactive trust reviewer (`comb trust`).
//!
//! No alternate screen: prints the full flagged overview directly to stdout,
//! lets the user stage `[A]pprove all` / `[D]eny all` (always jumping to a
//! final confirmation stage) or `[s]tep` through individual leaves with
//! `j`/`k`/arrow keys, `a`/`d`/`u` decisions, and `e`/`Space` 3-level expand
//! (compact → full template/definition → cascade view).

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
    /// Human target label (`provider.leaf`, or `detail`/`scope` for plugin/bin).
    pub fn display_key(&self) -> String {
        if self.provider.is_empty() || self.leaf == "*" {
            self.detail.clone().unwrap_or_else(|| self.scope.clone())
        } else {
            format!("{}.{}", self.provider, self.leaf)
        }
    }

    /// Uppercase capability badges (`EXEC`, `HTTP`, `SQL`, `SECRET`, `NET`, `PLUGIN`, `BIN`, `PERSIST`).
    pub fn badges(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        for c in &self.calls {
            let badge = match c.as_str() {
                "exec" | "execa" => "EXEC",
                "url" => "HTTP",
                "sql" => "SQL",
                "secret" => "SECRET",
                "listening" => "NET",
                "plugin" => "PLUGIN",
                "bin" => "BIN",
                "persist" => "PERSIST",
                _ => "ACT",
            };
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
}

/// Current stage of the interactive review.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Overview,
    Step,
    Confirm,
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
                        it.staged = Staged::Approve;
                    }
                    self.stage = Stage::Confirm;
                    None
                }
                TermKey::Char('D') => {
                    for it in &mut self.items {
                        it.staged = Staged::Deny;
                    }
                    self.stage = Stage::Confirm;
                    None
                }
                TermKey::Char('s' | 'S') => {
                    self.cursor = 0;
                    self.stage = Stage::Step;
                    None
                }
                TermKey::Char('v' | 'V') => {
                    self.show_read_only = !self.show_read_only;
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
                    self.advance_cursor();
                    None
                }
                TermKey::Char('d' | 'n') => {
                    if let Some(it) = self.items.get_mut(self.cursor) {
                        it.staged = Staged::Deny;
                    }
                    self.advance_cursor();
                    None
                }
                TermKey::Char('u' | 's') => {
                    if let Some(it) = self.items.get_mut(self.cursor) {
                        it.staged = Staged::Undecided;
                    }
                    self.advance_cursor();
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
                    self.stage = Stage::Confirm;
                    None
                }
                TermKey::Char('D') => {
                    for it in &mut self.items {
                        if it.staged == Staged::Undecided {
                            it.staged = Staged::Deny;
                        }
                    }
                    self.stage = Stage::Confirm;
                    None
                }
                TermKey::Enter | TermKey::Char('f' | 'F') => {
                    self.stage = Stage::Confirm;
                    None
                }
                TermKey::Char('q' | 'Q') | TermKey::Esc | TermKey::CtrlC => {
                    Some(ReviewOutcome::Cancel)
                }
                _ => None,
            },
            Stage::Confirm => match key {
                TermKey::Char('y' | 'Y') | TermKey::Enter => Some(ReviewOutcome::Apply),
                TermKey::Char('b' | 'B') => {
                    self.stage = Stage::Step;
                    None
                }
                TermKey::Char('q' | 'Q' | 'n' | 'N') | TermKey::Esc | TermKey::CtrlC => {
                    Some(ReviewOutcome::Cancel)
                }
                _ => None,
            },
        }
    }

    fn advance_cursor(&mut self) {
        if self.cursor + 1 < self.items.len() {
            self.cursor += 1;
        }
    }

    /// Render the Stage 1 overview (safe for both TTY and non-TTY inspection).
    pub fn render_overview(&self, ansi: bool, ascii: bool) -> String {
        let mut out = String::new();
        let bold = if ansi { "\x1b[1m" } else { "" };
        let dim = if ansi { "\x1b[2m" } else { "" };
        let reset = if ansi { "\x1b[0m" } else { "" };

        let _ = writeln!(
            out,
            "{bold}comb trust{reset} — {} flagged item(s)",
            self.items.len()
        );
        let _ = writeln!(out);
        for (i, item) in self.items.iter().enumerate() {
            let badges = item.badges().join(",");
            let origin = item.detail.as_deref().unwrap_or(item.kind.label());
            let preview = compact_preview(&item.text, 72);
            let changed = if item.was.is_some() { " (changed)" } else { "" };
            let _ = writeln!(
                out,
                "  {:>2}. [{}] {bold}[{badges}]{reset} {}  {dim}({}){reset}{changed}",
                i + 1,
                item.staged.glyph(ascii),
                escape_ctrl(&item.display_key()),
                escape_ctrl(origin),
            );
            let _ = writeln!(out, "        {preview}");
        }
        if !self.read_only_summary.is_empty() {
            let _ = writeln!(out);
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
        let reset = if ansi { "\x1b[0m" } else { "" };
        let badges = item.badges().join(",");
        let origin = item.detail.as_deref().unwrap_or(item.kind.label());

        let _ = writeln!(
            out,
            "{bold}[{}/{}]{reset} [{}] {bold}[{badges}]{reset} {}  {dim}({}) · view: {}{reset}",
            self.cursor + 1,
            self.items.len(),
            item.staged.glyph(ascii),
            escape_ctrl(&item.display_key()),
            escape_ctrl(origin),
            item.expand.label(),
        );
        match item.expand {
            ExpandLevel::Compact => {
                let _ = writeln!(out, "  {}", compact_preview(&item.text, 96));
                if let Some(was) = &item.was {
                    let _ = writeln!(out, "  {dim}was: {}{reset}", compact_preview(was, 90));
                }
            }
            ExpandLevel::Full => {
                let _ = writeln!(out, "  {dim}scope:{reset} {}", escape_ctrl(&item.scope));
                let _ = writeln!(out, "  {dim}sha256:{reset} {}", escape_ctrl(&item.sha256));
                if let Some(was) = &item.was {
                    let _ = writeln!(out, "  {dim}--- previous (trusted){reset}");
                    for line in was.lines() {
                        let _ = writeln!(out, "  - {}", escape_ctrl(line));
                    }
                    let _ = writeln!(out, "  {dim}+++ current{reset}");
                    for line in item.text.lines() {
                        let _ = writeln!(out, "  + {}", escape_ctrl(line));
                    }
                } else {
                    for line in item.text.lines() {
                        let _ = writeln!(out, "  | {}", escape_ctrl(line));
                    }
                }
            }
            ExpandLevel::Cascade => {
                let _ = writeln!(out, "  {dim}scope:{reset} {}", escape_ctrl(&item.scope));
                if let Some(cascade) = &item.cascade {
                    for line in cascade.lines() {
                        let _ = writeln!(out, "  {}", escape_ctrl(line));
                    }
                } else {
                    let _ = writeln!(
                        out,
                        "  {dim}(cascade view unavailable for {} item){reset}",
                        item.kind.label()
                    );
                }
            }
        }
        let (a, d, u) = self.counts();
        let _ = writeln!(
            out,
            "{dim}j/k/↑↓ move · a approve · d deny · u skip · e/Space expand · A/D rest · Enter confirm · q quit  ({a}✓ {d}✗ {u}·){reset}"
        );
        out
    }

    /// Render the Stage 3 final confirmation recap.
    pub fn render_confirm(&self, ansi: bool, ascii: bool) -> String {
        let mut out = String::new();
        let bold = if ansi { "\x1b[1m" } else { "" };
        let dim = if ansi { "\x1b[2m" } else { "" };
        let reset = if ansi { "\x1b[0m" } else { "" };
        let (a, d, u) = self.counts();
        let _ = writeln!(
            out,
            "\n{bold}Summary:{reset} {a} approve · {d} deny · {u} undecided"
        );
        for item in &self.items {
            let badges = item.badges().join(",");
            let origin = item.detail.as_deref().unwrap_or(item.kind.label());
            let note = if item.staged == Staged::Undecided {
                " (stays pending)"
            } else {
                ""
            };
            let _ = writeln!(
                out,
                "  {}  {}  {dim}({}){reset}  [{badges}]{dim}{note}{reset}",
                item.staged.glyph(ascii),
                escape_ctrl(&item.display_key()),
                escape_ctrl(origin),
            );
        }
        out
    }
}

/// Run the interactive inline review loop on a TTY.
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
    let mut drawn_lines: usize = 0;

    let clear_drawn = |out: &mut io::Stdout, lines: &mut usize| -> io::Result<()> {
        if *lines > 0 && ansi {
            write!(out, "\r\x1b[{}A\x1b[J", *lines)?;
            *lines = 0;
        }
        Ok(())
    };

    loop {
        match session.stage {
            Stage::Overview => {
                clear_drawn(&mut stdout, &mut drawn_lines)?;
                print!("{}", session.render_overview(ansi, ascii));
                print!("[A]pprove all  [D]eny all  [s]tep  [v]iew read-only  [q]uit > ");
                stdout.flush()?;
                let Some(key) = super::read_term_key()? else {
                    println!();
                    return Ok(ReviewOutcome::Cancel);
                };
                println!();
                if let Some(outcome) = session.handle_key(key) {
                    return Ok(outcome);
                }
            }
            Stage::Step => {
                if let Some(item) = session.items.get_mut(session.cursor)
                    && item.expand == ExpandLevel::Cascade
                    && item.cascade.is_none()
                {
                    item.cascade = load_cascade(item);
                }
                clear_drawn(&mut stdout, &mut drawn_lines)?;
                let card = session.render_step_card(ansi, ascii);
                let cols = terminal_size::terminal_size()
                    .map(|(w, _)| usize::from(w.0).max(20))
                    .unwrap_or(80);
                drawn_lines = card
                    .lines()
                    .map(|line| {
                        let w = libbeachcomber::term::width(line);
                        w.max(1).div_ceil(cols)
                    })
                    .sum();
                print!("{card}");
                stdout.flush()?;
                let Some(key) = super::read_term_key()? else {
                    return Ok(ReviewOutcome::Cancel);
                };
                if let Some(outcome) = session.handle_key(key) {
                    return Ok(outcome);
                }
            }
            Stage::Confirm => {
                clear_drawn(&mut stdout, &mut drawn_lines)?;
                print!("{}", session.render_confirm(ansi, ascii));
                let (a, d, _) = session.counts();
                if a == 0 && d == 0 {
                    println!("No changes to apply.");
                    return Ok(ReviewOutcome::Cancel);
                }
                print!("\nApply these decisions? [y/Enter] apply  [b]ack  [q]uit > ");
                stdout.flush()?;
                let Some(key) = super::read_term_key()? else {
                    println!();
                    return Ok(ReviewOutcome::Cancel);
                };
                println!();
                if let Some(outcome) = session.handle_key(key) {
                    return Ok(outcome);
                }
            }
        }
    }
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
    fn two_stage_approve_all_and_deny_all_require_confirm() {
        let mut s = ReviewSession::new(
            vec![
                sample_item("a", "{{ _.exec('a') }}", "exec"),
                sample_item("b", "{{ _.url('https://x') }}", "url"),
            ],
            vec![],
        );
        assert_eq!(s.stage, Stage::Overview);
        // Pressing 'A' moves to Confirm (does NOT immediately return Apply).
        assert_eq!(s.handle_key(TermKey::Char('A')), None);
        assert_eq!(s.stage, Stage::Confirm);
        assert_eq!(s.counts(), (2, 0, 0));
        // 'b' returns to Step Mode with staged decisions preserved.
        assert_eq!(s.handle_key(TermKey::Char('b')), None);
        assert_eq!(s.stage, Stage::Step);
        assert_eq!(s.counts(), (2, 0, 0));
        // Enter -> Confirm, then 'y' -> Apply.
        assert_eq!(s.handle_key(TermKey::Enter), None);
        assert_eq!(s.stage, Stage::Confirm);
        assert_eq!(s.handle_key(TermKey::Char('y')), Some(ReviewOutcome::Apply));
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

        // Expand cycles Compact -> Full -> Cascade -> Compact.
        assert_eq!(s.items[0].expand, ExpandLevel::Compact);
        s.handle_key(TermKey::Char('e'));
        assert_eq!(s.items[0].expand, ExpandLevel::Full);
        s.handle_key(TermKey::Char(' '));
        assert_eq!(s.items[0].expand, ExpandLevel::Cascade);
        s.handle_key(TermKey::Char('e'));
        assert_eq!(s.items[0].expand, ExpandLevel::Compact);

        // Approve item 0 -> auto-advances to item 1; deny item 1.
        s.handle_key(TermKey::Char('a'));
        assert_eq!(s.items[0].staged, Staged::Approve);
        assert_eq!(s.cursor, 1);
        s.handle_key(TermKey::Char('d'));
        assert_eq!(s.items[1].staged, Staged::Deny);

        // Arrow Up / k moves back to item 0; Arrow Down / j moves to item 1.
        s.handle_key(TermKey::Up);
        assert_eq!(s.cursor, 0);
        s.handle_key(TermKey::Down);
        assert_eq!(s.cursor, 1);
        s.handle_key(TermKey::Char('k'));
        assert_eq!(s.cursor, 0);
        s.handle_key(TermKey::Char('j'));
        assert_eq!(s.cursor, 1);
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
