//! Interactive TUI state management for `comb tail --ui`.

use crate::entry::{EntryKind, LogLevel, TailEntry};
use crate::filter::{FilterKey, FilterRule};
use crate::theme::TailTheme;
use crate::worker::{ConnectionState, WorkerEvent};
use ratatui::layout::Rect;
use std::collections::{HashMap, VecDeque};

/// Application state for the fullscreen interactive TUI (`comb tail --ui`).
#[derive(Debug, Clone)]
pub struct AppState {
    pub entries: VecDeque<TailEntry>,
    pub visible: Vec<usize>,
    pub max_tui_entries: usize,
    pub selected: usize,
    pub scroll_offset: usize,
    pub viewport_height: usize,
    pub paused: bool,
    pub paused_new_count: usize,
    pub filter_editing: bool,
    pub filter_input: String,
    pub filter_cursor: usize,
    pub show_logs: bool,
    pub show_writes: bool,
    pub show_lifecycle: bool,
    pub show_stats: bool,
    pub show_underscore: bool,
    pub min_level: Option<LogLevel>,
    pub detail_open: bool,
    pub detail_scroll: u16,
    pub help_open: bool,
    pub connection: ConnectionState,
    pub status_detail: Option<String>,
    pub scope_label: String,
    pub theme: TailTheme,
    pub ascii: bool,
    pub home: Option<String>,
    pub filter_area: Rect,
    pub timeline_area: Rect,
    pub help_area: Option<Rect>,
    parsed_filter: ParsedInteractiveFilter,
    parsed_filter_src: String,
}

#[derive(Debug, Clone, Default)]
struct ParsedInteractiveFilter {
    text_terms: Vec<FilterRule>,
    includes: HashMap<FilterKey, Vec<FilterRule>>,
    excludes: Vec<FilterRule>,
    explicit_underscore: bool,
}

impl ParsedInteractiveFilter {
    fn parse(input: &str) -> Self {
        let mut text_terms = Vec::new();
        let mut includes: HashMap<FilterKey, Vec<FilterRule>> = HashMap::new();
        let mut excludes = Vec::new();
        let mut explicit_underscore = false;

        for tok in input.split_whitespace() {
            if tok.contains('=')
                && let Ok(rule) = FilterRule::parse(tok)
            {
                if rule.negated {
                    excludes.push(FilterRule {
                        negated: false,
                        ..rule
                    });
                } else {
                    if rule.key == FilterKey::Provider && rule.value == "_" {
                        explicit_underscore = true;
                    }
                    includes.entry(rule.key).or_default().push(rule);
                }
            } else {
                text_terms.push(FilterRule {
                    key: FilterKey::Text,
                    value: tok.to_string(),
                    negated: false,
                });
            }
        }

        Self {
            text_terms,
            includes,
            excludes,
            explicit_underscore,
        }
    }

    fn matches(&self, entry: &TailEntry) -> bool {
        for rule in &self.excludes {
            if rule.matches_positive(entry) {
                return false;
            }
        }
        for rules in self.includes.values() {
            if !rules.iter().any(|r| r.matches_positive(entry)) {
                return false;
            }
        }
        for term in &self.text_terms {
            if !term.matches_positive(entry) {
                return false;
            }
        }
        true
    }
}

impl AppState {
    pub fn new(max_tui_entries: usize, theme: TailTheme) -> Self {
        Self {
            entries: VecDeque::new(),
            visible: Vec::new(),
            max_tui_entries,
            selected: 0,
            scroll_offset: 0,
            viewport_height: 0,
            paused: false,
            paused_new_count: 0,
            filter_editing: false,
            filter_input: String::new(),
            filter_cursor: 0,
            show_logs: true,
            show_writes: true,
            show_lifecycle: true,
            show_stats: false,
            show_underscore: false,
            min_level: None,
            detail_open: false,
            detail_scroll: 0,
            help_open: false,
            connection: ConnectionState::Disconnected,
            status_detail: None,
            scope_label: "global".to_string(),
            theme,
            ascii: false,
            home: None,
            filter_area: Rect::default(),
            timeline_area: Rect::default(),
            help_area: None,
            parsed_filter: ParsedInteractiveFilter::default(),
            parsed_filter_src: String::new(),
        }
    }

    fn sync_parsed_filter(&mut self) {
        if self.parsed_filter_src != self.filter_input {
            self.parsed_filter = ParsedInteractiveFilter::parse(&self.filter_input);
            self.parsed_filter_src.clone_from(&self.filter_input);
        }
    }

    /// Push a single live entry, enforcing the bounded `max_tui_entries` ring cap
    /// and updating `self.visible` incrementally.
    pub fn push_entry(&mut self, entry: TailEntry) {
        if self.max_tui_entries == 0 {
            return;
        }
        self.sync_parsed_filter();

        let mut evicted_total = 0usize;
        while self.entries.len() >= self.max_tui_entries {
            self.entries.pop_front();
            evicted_total += 1;
        }
        if evicted_total > 0 {
            let drop_count = self.visible.partition_point(|&i| i < evicted_total);
            if drop_count > 0 {
                self.visible.drain(..drop_count);
            }
            for idx in &mut self.visible {
                *idx -= evicted_total;
            }
            if self.paused && drop_count > 0 {
                self.selected = self.selected.saturating_sub(drop_count);
                self.scroll_offset = self.scroll_offset.saturating_sub(drop_count);
            }
        }

        let new_idx = self.entries.len();
        let matched = self.entry_matches(&entry, &self.parsed_filter);
        self.entries.push_back(entry);

        if matched {
            self.visible.push(new_idx);
            if self.paused {
                self.paused_new_count = self.paused_new_count.saturating_add(1);
            }
        }

        if self.visible.is_empty() {
            self.selected = 0;
            self.scroll_offset = 0;
        } else if !self.paused {
            self.selected = self.visible.len() - 1;
        } else {
            self.selected = self.selected.min(self.visible.len() - 1);
            self.scroll_offset = self.scroll_offset.min(self.visible.len() - 1);
        }
    }

    /// Apply an initial backfill snapshot, enforcing `max_tui_entries`.
    pub fn push_snapshot(&mut self, entries: Vec<TailEntry>) {
        if self.max_tui_entries == 0 {
            return;
        }
        let skip = entries.len().saturating_sub(self.max_tui_entries);
        for entry in entries.into_iter().skip(skip) {
            while self.entries.len() >= self.max_tui_entries {
                self.entries.pop_front();
            }
            self.entries.push_back(entry);
        }
        self.rebuild_visible();
    }

    /// Process one [`WorkerEvent`] from the background worker thread.
    pub fn handle_worker_event(&mut self, event: WorkerEvent) {
        match event {
            WorkerEvent::Snapshot(entries) => self.push_snapshot(entries),
            WorkerEvent::Entry(entry) => self.push_entry(entry),
            WorkerEvent::Status { state, detail } => {
                self.connection = state;
                self.status_detail = detail;
            }
            WorkerEvent::Theme(theme) => {
                self.theme = theme;
            }
            WorkerEvent::ReplayDone => {}
        }
    }

    /// Recompute `self.visible` from `self.entries` and all active TUI filters/toggles.
    pub fn rebuild_visible(&mut self) {
        self.sync_parsed_filter();
        self.visible.clear();
        for (idx, entry) in self.entries.iter().enumerate() {
            if self.entry_matches(entry, &self.parsed_filter) {
                self.visible.push(idx);
            }
        }

        if self.visible.is_empty() {
            self.selected = 0;
            self.scroll_offset = 0;
        } else if !self.paused {
            self.selected = self.visible.len() - 1;
        } else {
            self.selected = self.selected.min(self.visible.len() - 1);
            self.scroll_offset = self.scroll_offset.min(self.visible.len() - 1);
        }
    }

    fn entry_matches(&self, entry: &TailEntry, parsed: &ParsedInteractiveFilter) -> bool {
        // Synthetic status markers stay visible unless excluded by interactive filter.
        if entry.kind == EntryKind::Status {
            return parsed.matches(entry);
        }

        let kind_ok = match entry.kind {
            EntryKind::Log => self.show_logs,
            EntryKind::Write => self.show_writes,
            EntryKind::Lifecycle | EntryKind::Reload => self.show_lifecycle,
            EntryKind::Stats => self.show_stats,
            EntryKind::Status => true,
        };
        if !kind_ok {
            return false;
        }

        if !self.show_underscore
            && !parsed.explicit_underscore
            && entry.provider.as_deref() == Some("_")
        {
            return false;
        }

        if entry.kind == EntryKind::Log
            && let Some(min) = self.min_level
            && entry.level.is_none_or(|l| l < min)
        {
            return false;
        }

        parsed.matches(entry)
    }

    pub fn select_prev(&mut self) {
        if self.visible.is_empty() {
            return;
        }
        self.paused = true;
        self.selected = self.selected.saturating_sub(1);
        self.detail_scroll = 0;
    }

    pub fn select_next(&mut self) {
        if self.visible.is_empty() {
            return;
        }
        let last = self.visible.len() - 1;
        self.selected = (self.selected + 1).min(last);
        self.detail_scroll = 0;
    }

    pub fn page_up(&mut self, page_size: usize) {
        if self.visible.is_empty() {
            return;
        }
        self.paused = true;
        self.selected = self.selected.saturating_sub(page_size.max(1));
        self.detail_scroll = 0;
    }

    pub fn page_down(&mut self, page_size: usize) {
        if self.visible.is_empty() {
            return;
        }
        let last = self.visible.len() - 1;
        self.selected = (self.selected + page_size.max(1)).min(last);
        self.detail_scroll = 0;
    }

    pub fn select_first(&mut self) {
        if self.visible.is_empty() {
            return;
        }
        self.paused = true;
        self.selected = 0;
        self.detail_scroll = 0;
    }

    pub fn select_index(&mut self, idx: usize) {
        if idx < self.visible.len() {
            self.selected = idx;
            self.detail_scroll = 0;
            if idx + 1 < self.visible.len() {
                self.paused = true;
            }
        }
    }

    /// Resume auto-follow (`G` / `End`) and pin selection to the newest visible entry.
    pub fn jump_to_bottom(&mut self) {
        self.paused = false;
        self.paused_new_count = 0;
        self.selected = self.visible.len().saturating_sub(1);
        self.detail_scroll = 0;
    }

    /// Toggle pause (`Space`); resuming clears `paused_new_count` and pins to bottom.
    pub fn toggle_pause(&mut self) {
        if self.paused {
            self.jump_to_bottom();
        } else {
            self.paused = true;
        }
    }

    pub fn set_filter_input(&mut self, input: impl Into<String>) {
        self.filter_input = input.into();
        self.filter_cursor = self.filter_input.chars().count();
        self.rebuild_visible();
    }

    pub fn filter_clear(&mut self) {
        self.filter_input.clear();
        self.filter_cursor = 0;
        self.rebuild_visible();
    }

    pub fn filter_move_left(&mut self) {
        self.filter_cursor = self.filter_cursor.saturating_sub(1);
    }

    pub fn filter_move_right(&mut self) {
        let len = self.filter_input.chars().count();
        self.filter_cursor = (self.filter_cursor + 1).min(len);
    }

    pub fn filter_move_home(&mut self) {
        self.filter_cursor = 0;
    }

    pub fn filter_move_end(&mut self) {
        self.filter_cursor = self.filter_input.chars().count();
    }

    pub fn filter_insert_char(&mut self, ch: char) {
        let byte_idx = char_to_byte_index(&self.filter_input, self.filter_cursor);
        self.filter_input.insert(byte_idx, ch);
        self.filter_cursor += 1;
        self.rebuild_visible();
    }

    pub fn filter_backspace(&mut self) {
        if self.filter_cursor == 0 {
            return;
        }
        let end = char_to_byte_index(&self.filter_input, self.filter_cursor);
        let start = char_to_byte_index(&self.filter_input, self.filter_cursor - 1);
        self.filter_input.replace_range(start..end, "");
        self.filter_cursor -= 1;
        self.rebuild_visible();
    }

    pub fn filter_delete(&mut self) {
        let len = self.filter_input.chars().count();
        if self.filter_cursor >= len {
            return;
        }
        let start = char_to_byte_index(&self.filter_input, self.filter_cursor);
        let end = char_to_byte_index(&self.filter_input, self.filter_cursor + 1);
        self.filter_input.replace_range(start..end, "");
        self.rebuild_visible();
    }

    pub fn toggle_kind(&mut self, kind: EntryKind) {
        match kind {
            EntryKind::Log => self.show_logs = !self.show_logs,
            EntryKind::Write => self.show_writes = !self.show_writes,
            EntryKind::Lifecycle | EntryKind::Reload => self.show_lifecycle = !self.show_lifecycle,
            EntryKind::Stats => self.show_stats = !self.show_stats,
            EntryKind::Status => {}
        }
        self.rebuild_visible();
    }

    pub fn is_all_enabled(&self) -> bool {
        self.show_logs
            && self.show_writes
            && self.show_lifecycle
            && self.show_stats
            && self.show_underscore
    }

    /// Toggle `a` (All): turns all kinds + `_` on, or resets to default noise filtering when already all on.
    pub fn toggle_all(&mut self) {
        if self.is_all_enabled() {
            self.show_logs = true;
            self.show_writes = true;
            self.show_lifecycle = true;
            self.show_stats = false;
            self.show_underscore = false;
        } else {
            self.show_logs = true;
            self.show_writes = true;
            self.show_lifecycle = true;
            self.show_stats = true;
            self.show_underscore = true;
        }
        self.rebuild_visible();
    }

    /// Cycle minimum log level (`l`): all -> error -> warn -> info -> debug -> trace -> all.
    pub fn cycle_min_level(&mut self) {
        self.min_level = match self.min_level {
            None => Some(LogLevel::Error),
            Some(LogLevel::Error) => Some(LogLevel::Warn),
            Some(LogLevel::Warn) => Some(LogLevel::Info),
            Some(LogLevel::Info) => Some(LogLevel::Debug),
            Some(LogLevel::Debug) => Some(LogLevel::Trace),
            Some(LogLevel::Trace) => None,
        };
        self.rebuild_visible();
    }

    pub fn clear_entries(&mut self) {
        self.entries.clear();
        self.visible.clear();
        self.selected = 0;
        self.scroll_offset = 0;
        self.paused_new_count = 0;
        self.detail_scroll = 0;
    }

    pub fn toggle_detail(&mut self) {
        self.detail_open = !self.detail_open;
        self.detail_scroll = 0;
    }

    pub fn scroll_detail_down(&mut self, lines: u16) {
        if self.detail_open {
            self.detail_scroll = self.detail_scroll.saturating_add(lines);
        }
    }

    pub fn scroll_detail_up(&mut self, lines: u16) {
        if self.detail_open {
            self.detail_scroll = self.detail_scroll.saturating_sub(lines);
        }
    }

    pub fn selected_entry(&self) -> Option<&TailEntry> {
        self.visible
            .get(self.selected)
            .and_then(|&idx| self.entries.get(idx))
    }
}

fn char_to_byte_index(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map_or(s.len(), |(byte_idx, _)| byte_idx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::TerminalCaps;
    use serde_json::json;

    fn make_entry(at_ms: u64, kind: EntryKind, provider: Option<&str>, msg: &str) -> TailEntry {
        TailEntry {
            at_ms,
            generation: Some(at_ms),
            kind,
            level: (kind == EntryKind::Log).then_some(LogLevel::Info),
            provider: provider.map(str::to_string),
            facet: None,
            source: None,
            field: (kind == EntryKind::Write).then(|| "val".to_string()),
            path: None,
            target: (kind == EntryKind::Log).then(|| "daemon::test".to_string()),
            old: None,
            new: (kind == EntryKind::Write).then(|| json!(msg)),
            truncated: false,
            message: (kind != EntryKind::Write).then(|| msg.to_string()),
            raw_json: None,
        }
    }

    #[test]
    fn app_enforces_max_tui_entries_ring_cap() {
        let cap = 20;
        let mut app = AppState::new(cap, TailTheme::default());
        for i in 0..(cap + 50) {
            app.push_entry(make_entry(
                i as u64,
                EntryKind::Write,
                Some("myapp"),
                &format!("v{i}"),
            ));
        }

        assert_eq!(app.entries.len(), cap);
        assert_eq!(app.visible.len(), cap);
        assert!(app.selected < app.visible.len());
        assert_eq!(app.entries.front().unwrap().at_ms, 50);
        assert_eq!(app.entries.back().unwrap().at_ms, (cap + 49) as u64);
        assert_eq!(app.selected_entry().unwrap().at_ms, (cap + 49) as u64);
    }

    #[test]
    fn app_scroll_up_pauses_and_counts_new_entries_until_resume() {
        let mut app = AppState::new(100, TailTheme::default());
        for i in 0..5 {
            app.push_entry(make_entry(
                i,
                EntryKind::Log,
                Some("git"),
                &format!("log {i}"),
            ));
        }
        assert!(!app.paused);
        assert_eq!(app.selected, 4);

        app.select_prev();
        assert!(app.paused);
        assert_eq!(app.selected, 3);
        assert_eq!(app.paused_new_count, 0);

        app.push_entry(make_entry(5, EntryKind::Log, Some("git"), "log 5"));
        app.push_entry(make_entry(6, EntryKind::Log, Some("git"), "log 6"));
        assert!(app.paused);
        assert_eq!(app.paused_new_count, 2);
        assert_eq!(app.selected, 3);

        // G resumes and pins to bottom.
        app.jump_to_bottom();
        assert!(!app.paused);
        assert_eq!(app.paused_new_count, 0);
        assert_eq!(app.selected, 6);

        // Space toggles pause on and off.
        app.toggle_pause();
        assert!(app.paused);
        app.push_entry(make_entry(7, EntryKind::Log, Some("git"), "log 7"));
        assert_eq!(app.paused_new_count, 1);

        app.toggle_pause();
        assert!(!app.paused);
        assert_eq!(app.paused_new_count, 0);
        assert_eq!(app.selected, 7);
    }

    #[test]
    fn app_interactive_filter_and_kind_toggles_update_visible_rows() {
        let mut app = AppState::new(100, TailTheme::default());
        app.push_entry(make_entry(1, EntryKind::Log, Some("myapp"), "started"));
        app.push_entry(make_entry(2, EntryKind::Write, Some("myapp"), "running"));
        app.push_entry(make_entry(3, EntryKind::Write, Some("other"), "idle"));
        app.push_entry(make_entry(4, EntryKind::Stats, Some("myapp"), "10ms"));

        // Default hides stats, keeps logs + writes.
        assert_eq!(app.visible.len(), 3);

        // Typing `/myapp` filters live.
        app.set_filter_input("myapp");
        assert_eq!(app.visible.len(), 2);

        // Toggling `1` (logs off) leaves only myapp write.
        app.toggle_kind(EntryKind::Log);
        assert!(!app.show_logs);
        assert_eq!(app.visible.len(), 1);
        assert_eq!(app.selected_entry().unwrap().kind, EntryKind::Write);

        // Toggling `4` (stats on) shows myapp write + myapp stats.
        app.toggle_kind(EntryKind::Stats);
        assert!(app.show_stats);
        assert_eq!(app.visible.len(), 2);

        // Key=value filter works too.
        app.set_filter_input("kind=stats");
        assert_eq!(app.visible.len(), 1);
        assert_eq!(app.selected_entry().unwrap().kind, EntryKind::Stats);

        // Negated key!=value filter works too.
        app.set_filter_input("provider!=other");
        assert_eq!(app.visible.len(), 2);
    }

    #[test]
    fn app_live_theme_update_replaces_active_theme() {
        let mut app = AppState::new(100, TailTheme::default());
        let custom = TailTheme::resolve_from_self_value(
            TerminalCaps::default(),
            None,
            Some(&json!({
                "theme_overrides": {
                    "fg": { "accent": "#ff00aa" }
                }
            })),
        );
        assert_ne!(app.theme, custom);

        app.handle_worker_event(WorkerEvent::Theme(custom.clone()));
        assert_eq!(app.theme, custom);
    }

    #[test]
    fn app_paused_new_count_ignores_hidden_entries_and_eviction_keeps_visible_exact() {
        let mut app = AppState::new(5, TailTheme::default());
        app.min_level = Some(LogLevel::Warn);

        // Seed 3 visible entries (at_ms 1, 2, 3).
        for i in 1..=3 {
            app.push_entry(make_entry(
                i,
                EntryKind::Write,
                Some("myapp"),
                &format!("w{i}"),
            ));
        }
        // Scroll up to select at_ms=2 and pause.
        app.select_prev();
        assert!(app.paused);
        assert_eq!(app.selected_entry().unwrap().at_ms, 2);
        assert_eq!(app.paused_new_count, 0);

        // Push hidden entries: Stats, `_` provider write, and sub-min_level Info log.
        app.push_entry(make_entry(4, EntryKind::Stats, Some("myapp"), "10ms"));
        app.push_entry(make_entry(5, EntryKind::Write, Some("_"), "theme"));
        assert_eq!(
            app.paused_new_count, 0,
            "hidden stats and `_` entries must not increment paused_new_count"
        );
        // Buffer is now full (5 entries: [1, 2, 3, 4(hidden), 5(hidden)]).
        // Next hidden Info log evicts visible entry at_ms=1 from the front.
        app.push_entry(make_entry(6, EntryKind::Log, Some("myapp"), "info msg"));
        assert_eq!(
            app.paused_new_count, 0,
            "sub-min_level log must not increment paused_new_count"
        );
        assert_eq!(app.entries.len(), 5);
        // Visible entries are now [at_ms=2 (idx 0), at_ms=3 (idx 1)]; selection stays on at_ms=2.
        assert_eq!(app.visible, vec![0, 1]);
        assert_eq!(app.selected_entry().unwrap().at_ms, 2);

        // Push a matching visible entry: evicts at_ms=2 (selected), increments paused_new_count.
        app.push_entry(make_entry(7, EntryKind::Write, Some("myapp"), "w7"));
        assert_eq!(app.paused_new_count, 1);
        assert_eq!(app.entries.len(), 5);
        // Buffer: [3(vis), 4(hid), 5(hid), 6(hid), 7(vis)] -> visible indices [0, 4].
        assert_eq!(app.visible, vec![0, 4]);
        assert_eq!(app.selected_entry().unwrap().at_ms, 3);
    }
}
