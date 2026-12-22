//! UI application state, local 1s countdown tick, selection/filter/sort
//! preservation across snapshots and reconnects, and worker message types.

use crate::rows::{LayerRecord, SortCol, address_chain, filter_rows, row_base, sort_rows};
use libbeachcomber::protocol::{CacheRow, DaemonHealth, HelloInfo, HistoryEntry};
use ratatui::widgets::TableState;
use std::collections::{HashMap, HashSet};

/// Duration (in milliseconds) that a value-changed cell highlights in the table.
pub const ROW_FLASH_TTL_MS: u64 = 800;

/// Stable identity of a row in the table: `(provider, path, field, source)`.
pub type RowKey = (String, Option<String>, String, String);

/// Compute the [`RowKey`] for a [`CacheRow`].
pub fn row_key(row: &CacheRow) -> RowKey {
    (
        row.provider.clone(),
        row.path.clone(),
        row.field.clone(),
        row.source.clone(),
    )
}

/// How `comb-ui` is currently connected to the daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConnectionMode {
    /// Connected to a protocol 2.3+ daemon with live push events (`{"op":"events"}`).
    Live,
    /// Connected to an older daemon (e.g. protocol 2.2) without `events`; polling `status()`.
    Polling,
    /// Not connected to any daemon; waiting and retrying every 1s.
    #[default]
    Disconnected,
}

impl ConnectionMode {
    pub fn label(self) -> &'static str {
        match self {
            ConnectionMode::Live => "live",
            ConnectionMode::Polling => "polling",
            ConnectionMode::Disconnected => "disconnected",
        }
    }
}

/// Active tab in the detail pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DetailTab {
    #[default]
    Value,
    Layers,
    Stats,
    History,
}

impl DetailTab {
    pub const ALL: [DetailTab; 4] = [
        DetailTab::Value,
        DetailTab::Layers,
        DetailTab::Stats,
        DetailTab::History,
    ];

    pub fn name(self) -> &'static str {
        match self {
            DetailTab::Value => "Value",
            DetailTab::Layers => "Layers",
            DetailTab::Stats => "Stats",
            DetailTab::History => "History",
        }
    }

    pub fn next(self) -> DetailTab {
        let idx = Self::ALL.iter().position(|&t| t == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }

    pub fn prev(self) -> DetailTab {
        let idx = Self::ALL.iter().position(|&t| t == self).unwrap_or(0);
        Self::ALL[(idx + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

/// Lazily fetched detail data for the selected row.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DetailData {
    pub key: RowKey,
    pub layers: Vec<LayerRecord>,
    pub stats: Option<serde_json::Value>,
    pub history: Vec<HistoryEntry>,
    pub loading: bool,
    pub error: Option<String>,
}

/// Full daemon status + health + active-chain layer snapshot delivered by the worker.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub rows: Vec<CacheRow>,
    pub layer_stacks: HashMap<RowKey, Vec<LayerRecord>>,
    pub health: Option<DaemonHealth>,
    pub config_errors: Vec<String>,
    pub now_unix_ms: u64,
}

/// Messages sent from the background daemon worker to the UI thread.
#[derive(Debug, Clone)]
pub enum WorkerMsg {
    Connected {
        mode: ConnectionMode,
        hello: Option<HelloInfo>,
        auto_templates: bool,
    },
    Disconnected {
        reason: Option<String>,
    },
    Snapshot(Snapshot),
    RenderedTemplates(Vec<CacheRow>),
    Detail(DetailData),
    StatusNotice(String),
}

/// Commands sent from the UI thread to the background daemon worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerCmd {
    /// Request an immediate status + daemon health + active-chain layers snapshot.
    ForceSnapshot,
    /// Trigger `:template` rendering (manual `R`).
    RenderTemplates,
    /// Trigger `session.refresh(key, path)` for a row.
    RefreshRow { key: String, path: Option<String> },
    /// Lazily fetch `:stats`, `history()`, and `layers()` for the selected row.
    FetchDetail {
        key: RowKey,
        provider: String,
        field: String,
        path: Option<String>,
    },
    /// Update the worker's working directory for `layers()` and `:template` rendering.
    SetCwd(Option<String>),
    /// Shut down the background worker thread cleanly.
    Shutdown,
}

/// Core UI application state.
#[derive(Debug, Clone, Default)]
pub struct AppState {
    pub connection: ConnectionMode,
    pub hello: Option<HelloInfo>,
    pub auto_templates: bool,
    pub disconnect_reason: Option<String>,
    pub health: Option<DaemonHealth>,
    pub config_errors: Vec<String>,
    pub now_unix_ms: u64,

    pub daemon_rows: Vec<CacheRow>,
    pub rendered_rows: Vec<CacheRow>,
    pub rows: Vec<CacheRow>,
    pub visible: Vec<usize>,
    pub layer_stacks: HashMap<RowKey, Vec<LayerRecord>>,

    pub filter_expr: String,
    pub filter_editing: bool,
    pub include_filters: Vec<String>,
    pub exclude_filters: Vec<String>,
    pub all: bool,
    pub sort_col: SortCol,
    pub sort_desc: bool,
    pub cwd: Option<String>,
    pub scope_to_cwd: bool,

    pub selected: usize,
    pub selected_key: Option<RowKey>,
    pub table_state: TableState,
    pub detail_open: bool,
    pub detail_focused: bool,
    pub detail_tab: DetailTab,
    pub detail: Option<DetailData>,
    pub value_tree_selected: usize,
    pub value_tree_collapsed: HashSet<String>,

    pub flash_until_ms: HashMap<RowKey, u64>,
    pub ascii: bool,
    pub color: bool,

    pub paused: bool,
    pub pending_snapshot: Option<Snapshot>,
    pub pending_rendered: Option<Vec<CacheRow>>,
    pub notice: Option<String>,
    pub help_open: bool,

    has_initial_snapshot: bool,
    poll_tick_accum_ms: u64,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            color: true,
            ..Self::default()
        }
    }

    /// Advance local countdowns (`age_ms`, `next_poll_in_secs`, `now_unix_ms`,
    /// `health.uptime_secs`) without performing any socket I/O.
    ///
    /// When `paused` is true, this is a strict no-op so paused snapshots remain
    /// completely frozen.
    pub fn tick_local(&mut self, elapsed_ms: u64) {
        if self.paused || elapsed_ms == 0 {
            return;
        }
        self.now_unix_ms = self.now_unix_ms.saturating_add(elapsed_ms);
        self.poll_tick_accum_ms = self.poll_tick_accum_ms.saturating_add(elapsed_ms);
        let whole_secs = self.poll_tick_accum_ms / 1000;
        self.poll_tick_accum_ms %= 1000;

        let tick_slice = |rows: &mut [CacheRow]| {
            for row in rows {
                if let Some(age) = row.age_ms.as_mut() {
                    *age = age.saturating_add(elapsed_ms as u128);
                }
                if whole_secs > 0
                    && let Some(next_poll) = row.next_poll_in_secs.as_mut()
                {
                    *next_poll = next_poll.saturating_sub(whole_secs);
                }
            }
        };

        tick_slice(&mut self.rows);
        tick_slice(&mut self.daemon_rows);
        tick_slice(&mut self.rendered_rows);

        if whole_secs > 0
            && self.connection != ConnectionMode::Disconnected
            && let Some(health) = self.health.as_mut()
        {
            health.uptime_secs = health.uptime_secs.saturating_add(whole_secs);
        }

        let now = self.now_unix_ms;
        self.flash_until_ms.retain(|_, until| *until > now);
    }

    /// Returns `true` if `key` was recently updated and should be highlighted.
    pub fn is_flashing(&self, key: &RowKey) -> bool {
        self.flash_until_ms
            .get(key)
            .is_some_and(|&until| until > self.now_unix_ms)
    }

    /// Apply a full daemon snapshot, preserving selection by [`RowKey`], filter,
    /// sort, `--all`, and `cwd` scope.
    ///
    /// Returns `true` if the selected visible row was updated or selection
    /// shifted to a new visible row (so an open detail pane should re-fetch).
    ///
    /// When `paused` is true, the snapshot is buffered in `pending_snapshot`
    /// and applied when unpaused.
    pub fn apply_snapshot(&mut self, snapshot: Snapshot) -> bool {
        if self.paused {
            self.pending_snapshot = Some(snapshot);
            return false;
        }
        self.poll_tick_accum_ms = 0;

        let prev_selected_row = self.selected_row().cloned();
        let prev_selected_key = prev_selected_row.as_ref().map(row_key);

        let now = if snapshot.now_unix_ms > 0 {
            snapshot.now_unix_ms
        } else {
            self.now_unix_ms
        };
        self.now_unix_ms = now;

        if self.has_initial_snapshot {
            let prev: HashMap<RowKey, &CacheRow> =
                self.daemon_rows.iter().map(|r| (row_key(r), r)).collect();
            for row in &snapshot.rows {
                let key = row_key(row);
                let changed = match prev.get(&key) {
                    None => true,
                    Some(old) => {
                        old.value != row.value || old.failure != row.failure || old.warn != row.warn
                    }
                };
                if changed {
                    self.flash_until_ms
                        .insert(key, now.saturating_add(ROW_FLASH_TTL_MS));
                }
            }
            self.flash_until_ms.retain(|_, until| *until > now);
        } else {
            self.has_initial_snapshot = true;
        }

        self.daemon_rows = snapshot.rows;
        self.layer_stacks = snapshot.layer_stacks;
        self.health = snapshot.health;
        self.config_errors = snapshot.config_errors;
        self.rebuild_view();

        let new_selected_row = self.selected_row();
        let new_selected_key = new_selected_row.map(row_key);
        if new_selected_key != prev_selected_key {
            self.reset_value_tree_cursor();
            return new_selected_key.is_some();
        }
        let Some(new_row) = new_selected_row else {
            return false;
        };
        match prev_selected_row.as_ref() {
            None => true,
            Some(old) => {
                old.value != new_row.value
                    || old.failure != new_row.failure
                    || old.warn != new_row.warn
                    || old.run_ms != new_row.run_ms
                    || old.p95_ms != new_row.p95_ms
                    || old.polls_elapsed != new_row.polls_elapsed
                    || (old.age_ms.is_some()
                        && new_row.age_ms.is_some()
                        && new_row.age_ms < old.age_ms)
                    || self.detail.is_none()
            }
        }
    }

    /// Apply passively rendered `:template` rows, preserving selection, filter,
    /// sort, `--all`, and `cwd` scope.
    ///
    /// Returns `true` if selection shifted to a new visible row.
    pub fn apply_rendered_templates(&mut self, rendered: Vec<CacheRow>) -> bool {
        if self.paused {
            self.pending_rendered = Some(rendered);
            return false;
        }
        let prev_selected_key = self.selected_row().map(row_key);
        self.rendered_rows = rendered;
        self.rebuild_view();
        let new_selected_key = self.selected_row().map(row_key);
        if new_selected_key != prev_selected_key {
            self.reset_value_tree_cursor();
            return new_selected_key.is_some();
        }
        false
    }

    /// Handle a message emitted by the background daemon worker.
    ///
    /// Returns an optional follow-up [`WorkerCmd`] (e.g. re-fetching detail
    /// when an applied snapshot updates or shifts the selected row while the
    /// detail pane is open).
    pub fn handle_worker_msg(&mut self, msg: WorkerMsg) -> Option<WorkerCmd> {
        match msg {
            WorkerMsg::Connected {
                mode,
                hello,
                auto_templates,
            } => {
                self.connection = mode;
                self.hello = hello;
                self.auto_templates = auto_templates;
                self.disconnect_reason = None;
                if !auto_templates {
                    self.rendered_rows.clear();
                    self.pending_rendered = None;
                    self.rebuild_view();
                }
                None
            }
            WorkerMsg::Disconnected { reason } => {
                self.connection = ConnectionMode::Disconnected;
                self.disconnect_reason = reason;
                None
            }
            WorkerMsg::Snapshot(snapshot) => {
                if self.apply_snapshot(snapshot) && self.detail_open {
                    self.fetch_detail_cmd_for_selected()
                } else {
                    None
                }
            }
            WorkerMsg::RenderedTemplates(rendered) => {
                if self.apply_rendered_templates(rendered) && self.detail_open {
                    self.fetch_detail_cmd_for_selected()
                } else {
                    None
                }
            }
            WorkerMsg::Detail(detail) => {
                if self.selected_row().map(row_key).as_ref() == Some(&detail.key) {
                    self.detail = Some(detail);
                }
                None
            }
            WorkerMsg::StatusNotice(notice) => {
                self.notice = Some(notice);
                None
            }
        }
    }

    /// Re-merge `daemon_rows` and `rendered_rows`, sort, filter, and restore
    /// selection by [`RowKey`].
    pub fn rebuild_view(&mut self) {
        let prev_key = self
            .selected_key
            .clone()
            .or_else(|| self.selected_row().map(row_key));

        self.rows = Vec::with_capacity(self.daemon_rows.len() + self.rendered_rows.len());
        self.rows.extend(self.daemon_rows.iter().cloned());
        self.rows.extend(self.rendered_rows.iter().cloned());

        sort_rows(&mut self.rows, self.sort_col, self.sort_desc);

        let scope_chain = if self.scope_to_cwd {
            self.cwd.as_deref().map(canonical_chain)
        } else {
            None
        };

        self.visible = filter_rows(
            &self.rows,
            &self.filter_expr,
            &self.include_filters,
            &self.exclude_filters,
            self.all,
            scope_chain.as_deref(),
        );

        if self.visible.is_empty() {
            self.selected = 0;
            self.detail = None;
            return;
        }

        if let Some(key) = prev_key
            && let Some(pos) = self
                .visible
                .iter()
                .position(|&idx| row_key(&self.rows[idx]) == key)
        {
            self.selected = pos;
            self.selected_key = Some(key);
            self.clear_stale_detail();
            return;
        }

        self.selected = self.selected.min(self.visible.len() - 1);
        self.update_selected_key();
    }

    fn clear_stale_detail(&mut self) {
        if self
            .detail
            .as_ref()
            .is_some_and(|d| self.selected_key.as_ref() != Some(&d.key))
        {
            self.detail = None;
        }
    }

    fn update_selected_key(&mut self) {
        self.selected_key = self.selected_row().map(row_key);
        self.clear_stale_detail();
    }

    /// Move selection down by one row (`j` / `Down`). Safe on empty tables.
    pub fn select_next(&mut self) {
        if self.visible.is_empty() {
            self.selected = 0;
            self.detail = None;
            return;
        }
        if self.selected + 1 < self.visible.len() {
            self.selected += 1;
        }
        self.update_selected_key();
    }

    /// Move selection up by one row (`k` / `Up`). Safe on empty tables.
    pub fn select_prev(&mut self) {
        if self.visible.is_empty() {
            self.selected = 0;
            self.detail = None;
            return;
        }
        self.selected = self.selected.saturating_sub(1);
        self.update_selected_key();
    }

    /// Jump selection to the first visible row (`g` / `Home`).
    pub fn select_first(&mut self) {
        self.selected = 0;
        self.update_selected_key();
    }

    /// Jump selection to the last visible row (`G` / `End`).
    pub fn select_last(&mut self) {
        if self.visible.is_empty() {
            self.selected = 0;
            self.detail = None;
            return;
        }
        self.selected = self.visible.len() - 1;
        self.update_selected_key();
    }

    /// Move selection down by `page_size` rows. Safe on empty tables.
    pub fn page_down(&mut self, page_size: usize) {
        if self.visible.is_empty() {
            self.selected = 0;
            self.detail = None;
            return;
        }
        self.selected = (self.selected.saturating_add(page_size)).min(self.visible.len() - 1);
        self.update_selected_key();
    }

    /// Move selection up by `page_size` rows. Safe on empty tables.
    pub fn page_up(&mut self, page_size: usize) {
        if self.visible.is_empty() {
            self.selected = 0;
            self.detail = None;
            return;
        }
        self.selected = self.selected.saturating_sub(page_size);
        self.update_selected_key();
    }

    /// Currently selected visible row, if any.
    pub fn selected_row(&self) -> Option<&CacheRow> {
        let idx = *self.visible.get(self.selected)?;
        self.rows.get(idx)
    }

    /// Layer stack for the currently selected row (from lazy detail or snapshot).
    pub fn selected_layers(&self) -> &[LayerRecord] {
        let Some(row) = self.selected_row() else {
            return &[];
        };
        let key = row_key(row);
        if let Some(detail) = self.detail.as_ref()
            && detail.key == key
            && !detail.layers.is_empty()
        {
            return &detail.layers;
        }
        self.layer_stacks.get(&key).map_or(&[], Vec::as_slice)
    }

    /// Build a [`WorkerCmd::FetchDetail`] for the currently selected row and
    /// prime `self.detail` with loading state + any cached layer stack.
    pub fn fetch_detail_cmd_for_selected(&mut self) -> Option<WorkerCmd> {
        let row = self.selected_row()?.clone();
        let key = row_key(&row);
        let cached_layers = self.layer_stacks.get(&key).cloned().unwrap_or_default();
        if let Some(detail) = self.detail.as_mut().filter(|d| d.key == key) {
            if !cached_layers.is_empty() {
                detail.layers = cached_layers;
            }
            detail.loading = true;
        } else {
            self.detail = Some(DetailData {
                key: key.clone(),
                layers: cached_layers,
                stats: None,
                history: Vec::new(),
                loading: true,
                error: None,
            });
        }
        Some(WorkerCmd::FetchDetail {
            key,
            provider: row_base(&row.provider).to_string(),
            field: row.field,
            path: row.path,
        })
    }

    /// Toggle the detail pane (`Enter`). Returns a [`WorkerCmd::FetchDetail`]
    /// when opening on a selected row, or `None` when closing or when the table
    /// is empty.
    pub fn toggle_detail(&mut self) -> Option<WorkerCmd> {
        if self.detail_open {
            self.detail_open = false;
            self.detail_focused = false;
            return None;
        }
        self.selected_row()?;
        self.detail_open = true;
        self.value_tree_selected = 0;
        self.fetch_detail_cmd_for_selected()
    }

    /// Reset value-tree cursor when selection changes to a new row.
    pub fn reset_value_tree_cursor(&mut self) {
        self.value_tree_selected = 0;
    }

    /// Build a [`WorkerCmd::RefreshRow`] for the currently selected row (`r`),
    /// or `None` when the table is empty.
    pub fn request_refresh_selected(&self) -> Option<WorkerCmd> {
        let row = self.selected_row()?;
        let base = row_base(&row.provider);
        let key = if row.field.is_empty() {
            base.to_string()
        } else {
            libbeachcomber::key::join(base, &row.field)
        };
        Some(WorkerCmd::RefreshRow {
            key,
            path: row.path.clone(),
        })
    }

    /// Toggle pause (`p` / `Space`). Unpausing immediately flushes any buffered
    /// snapshot and rendered template updates, returning `true` if the selected
    /// row was updated or shifted so an open detail pane should re-fetch.
    pub fn toggle_pause(&mut self) -> bool {
        self.paused = !self.paused;
        let mut needs_detail_refresh = false;
        if !self.paused {
            if let Some(snap) = self.pending_snapshot.take() {
                needs_detail_refresh |= self.apply_snapshot(snap);
            }
            if let Some(rendered) = self.pending_rendered.take() {
                needs_detail_refresh |= self.apply_rendered_templates(rendered);
            }
        }
        needs_detail_refresh
    }

    /// Cycle the sort column (`s`) and rebuild the visible view.
    pub fn cycle_sort(&mut self) {
        self.sort_col = self.sort_col.next();
        self.sort_desc = false;
        self.rebuild_view();
    }

    /// Flip sort direction (`S`) and rebuild the visible view.
    pub fn toggle_sort_desc(&mut self) {
        self.sort_desc = !self.sort_desc;
        self.rebuild_view();
    }

    /// Toggle `--all` (`a`) and rebuild the visible view.
    pub fn toggle_all(&mut self) {
        self.all = !self.all;
        self.rebuild_view();
    }

    /// Toggle `cwd` scoping (`i`) and rebuild the visible view.
    pub fn toggle_scope(&mut self) {
        self.scope_to_cwd = !self.scope_to_cwd;
        self.rebuild_view();
    }

    /// Toggle a quick filter for the selected row's base provider (`p` / `P`).
    pub fn filter_selected_provider(&mut self, exclude: bool) {
        let Some(row) = self.selected_row() else {
            return;
        };
        let provider = crate::rows::row_base(&row.provider).to_string();
        self.toggle_quick_filter("provider", &provider, exclude);
    }

    /// Toggle a quick filter for the selected row's path (`d` / `D`).
    pub fn filter_selected_path(&mut self, exclude: bool) {
        let Some(row) = self.selected_row() else {
            return;
        };
        let home = libbeachcomber::path::Home::from_env();
        let path = crate::rows::shown_path(row.path.as_deref(), &home);
        self.toggle_quick_filter("path", &path, exclude);
    }

    /// Clear the active filter expression (`c`).
    pub fn clear_filter(&mut self) {
        if !self.filter_expr.is_empty() {
            self.filter_expr.clear();
            self.rebuild_view();
        }
    }

    /// Toggle `key=val` (include) or `key!=val` (exclude) in `filter_expr`.
    fn toggle_quick_filter(&mut self, key: &str, value: &str, exclude: bool) {
        let op = if exclude { "!=" } else { "=" };
        let token = format!("{key}{op}{value}");
        let mut tokens: Vec<String> = self
            .filter_expr
            .split_whitespace()
            .map(String::from)
            .collect();
        if let Some(pos) = tokens.iter().position(|t| t == &token) {
            tokens.remove(pos);
        } else if exclude {
            let opposite = format!("{key}={value}");
            tokens.retain(|t| t != &opposite);
            tokens.push(token);
        } else {
            let prefix_eq = format!("{key}=");
            let opposite = format!("{key}!={value}");
            tokens.retain(|t| !t.starts_with(&prefix_eq) && t != &opposite);
            tokens.push(token);
        }
        self.filter_expr = tokens.join(" ");
        self.rebuild_view();
    }
}

fn canonical_chain(dir: &str) -> Vec<Option<String>> {
    let canonical = std::fs::canonicalize(dir)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| dir.to_string());
    address_chain(&canonical)
}

#[cfg(test)]
mod tests {
    use super::*;
    use libbeachcomber::protocol::RowKind;
    use serde_json::json;

    fn sample_row(
        provider: &str,
        path: Option<&str>,
        field: &str,
        age_ms: u128,
        poll_in: u64,
    ) -> CacheRow {
        CacheRow {
            provider: provider.to_string(),
            path: path.map(str::to_string),
            source: "source(main)".to_string(),
            field: field.to_string(),
            value: json!("val"),
            age_ms: Some(age_ms),
            kind: Some(RowKind::Lifecycle {
                decay: 0,
                depth: 4,
                watches_files: false,
            }),
            poll_interval_secs: Some(60),
            poll_count: Some(5),
            polls_elapsed: Some(1),
            next_poll_in_secs: Some(poll_in),
            ..CacheRow::default()
        }
    }

    #[test]
    fn tick_local_advances_age_and_decrements_poll_clamping_at_zero_and_respects_pause() {
        let mut app = AppState::new();
        app.apply_snapshot(Snapshot {
            rows: vec![
                sample_row("git", Some("/repo"), "branch", 5_000, 2),
                sample_row("aws", None, "profile", 10_000, 0),
            ],
            now_unix_ms: 1_000_000,
            ..Snapshot::default()
        });

        // 1 second tick advances age_ms by 1000 and decrements next_poll_in_secs by 1 (clamping at 0).
        app.tick_local(1_000);
        let git = app.rows.iter().find(|r| r.provider == "git").unwrap();
        let aws = app.rows.iter().find(|r| r.provider == "aws").unwrap();
        assert_eq!(git.age_ms, Some(6_000));
        assert_eq!(git.next_poll_in_secs, Some(1));
        assert_eq!(aws.age_ms, Some(11_000));
        assert_eq!(aws.next_poll_in_secs, Some(0));

        // Another 3 seconds clamps git's next_poll_in_secs at 0.
        app.tick_local(3_000);
        let git = app.rows.iter().find(|r| r.provider == "git").unwrap();
        assert_eq!(git.age_ms, Some(9_000));
        assert_eq!(git.next_poll_in_secs, Some(0));

        // When paused, tick_local must NOT mutate the paused snapshot.
        app.toggle_pause();
        assert!(app.paused);
        app.tick_local(5_000);
        let git = app.rows.iter().find(|r| r.provider == "git").unwrap();
        assert_eq!(git.age_ms, Some(9_000));
        assert_eq!(git.next_poll_in_secs, Some(0));

        // Snapshots arriving while paused are deferred until unpaused.
        app.apply_snapshot(Snapshot {
            rows: vec![sample_row("git", Some("/repo"), "branch", 1_000, 59)],
            now_unix_ms: 1_010_000,
            ..Snapshot::default()
        });
        assert_eq!(app.rows.len(), 2);
        app.toggle_pause();
        assert!(!app.paused);
        assert_eq!(app.rows.len(), 1);
        assert_eq!(app.rows[0].age_ms, Some(1_000));
        assert_eq!(app.rows[0].next_poll_in_secs, Some(59));
    }

    #[test]
    fn empty_cache_handles_navigation_detail_and_refresh_without_panicking() {
        let mut app = AppState::new();
        app.apply_snapshot(Snapshot::default());

        assert!(app.visible.is_empty());
        assert!(app.selected_row().is_none());

        // j / k / g / G / PgDn / PgUp / Enter / r on 0 rows must not panic.
        app.select_next();
        app.select_prev();
        app.select_first();
        app.select_last();
        app.page_down(10);
        app.page_up(10);
        assert_eq!(app.toggle_detail(), None);
        assert!(!app.detail_open);
        assert_eq!(app.request_refresh_selected(), None);
        assert_eq!(app.selected, 0);
        assert!(app.selected_row().is_none());
    }

    #[test]
    fn disconnect_and_reconnect_preserve_filter_sort_all_scope_and_selection() {
        let mut app = AppState::new();
        app.filter_expr = "provider=git".to_string();
        app.include_filters = vec!["lifecycle!=static".to_string()];
        app.exclude_filters = vec!["field=ignored".to_string()];
        app.all = true;
        app.sort_col = SortCol::Age;
        app.sort_desc = true;
        app.cwd = Some("/ws/app".to_string());
        app.scope_to_cwd = true;

        let r1 = sample_row("git", Some("/ws/app"), "branch", 1_000, 10);
        let r2 = sample_row("git", Some("/ws/app"), "dirty", 5_000, 20);
        app.apply_snapshot(Snapshot {
            rows: vec![r1.clone(), r2.clone()],
            ..Snapshot::default()
        });
        // Sorted by Age desc: r2 (5000ms) is index 0, r1 (1000ms) is index 1.
        app.select_next();
        assert_eq!(app.selected_row().map(|r| r.field.as_str()), Some("branch"));

        // Disconnect.
        app.handle_worker_msg(WorkerMsg::Disconnected {
            reason: Some("daemon stopped".into()),
        });
        assert_eq!(app.connection, ConnectionMode::Disconnected);

        // Reconnect.
        app.handle_worker_msg(WorkerMsg::Connected {
            mode: ConnectionMode::Live,
            hello: None,
            auto_templates: true,
        });
        assert_eq!(app.connection, ConnectionMode::Live);

        // New snapshot arrives with reversed ages so "branch" moves to index 0.
        let r1_newer = sample_row("git", Some("/ws/app"), "branch", 9_000, 5);
        let r2_older = sample_row("git", Some("/ws/app"), "dirty", 2_000, 15);
        let r_other = sample_row("git", Some("/other/dir"), "branch", 99_000, 1);
        app.handle_worker_msg(WorkerMsg::Snapshot(Snapshot {
            rows: vec![r1_newer, r2_older, r_other],
            ..Snapshot::default()
        }));

        // Filter, sort, --all, cwd scope, and selection by RowKey all preserved.
        assert_eq!(app.filter_expr, "provider=git");
        assert_eq!(app.include_filters, vec!["lifecycle!=static".to_string()]);
        assert_eq!(app.exclude_filters, vec!["field=ignored".to_string()]);
        assert!(app.all);
        assert_eq!(app.sort_col, SortCol::Age);
        assert!(app.sort_desc);
        assert_eq!(app.cwd.as_deref(), Some("/ws/app"));
        assert!(app.scope_to_cwd);
        // r_other was filtered out by cwd scope; selection tracked "branch" to index 0.
        assert_eq!(app.visible.len(), 2);
        assert_eq!(app.selected, 0);
        assert_eq!(app.selected_row().map(|r| r.field.as_str()), Some("branch"));
    }

    #[test]
    fn detail_clears_on_empty_or_selection_change_and_refetches_on_live_snapshot_update() {
        let mut app = AppState::new();
        let r1 = sample_row("git", Some("/repo"), "branch", 5_000, 55);
        let r2 = sample_row("aws", None, "profile", 10_000, 50);
        let k1 = row_key(&r1);
        let mut layer_stacks = HashMap::new();
        layer_stacks.insert(
            k1.clone(),
            vec![LayerRecord {
                label: "source(main)".into(),
                facet: None,
                path: Some("/repo".into()),
                value: json!("val"),
                age_ms: 5_000,
                answered: true,
            }],
        );
        app.apply_snapshot(Snapshot {
            rows: vec![r1.clone(), r2.clone()],
            layer_stacks,
            now_unix_ms: 1_000_000,
            ..Snapshot::default()
        });

        // Open detail on r1 (sorted default: aws is index 0, git is index 1).
        app.select_next();
        assert_eq!(app.selected_row().map(row_key), Some(k1.clone()));
        assert!(app.toggle_detail().is_some());
        app.handle_worker_msg(WorkerMsg::Detail(DetailData {
            key: k1.clone(),
            stats: Some(json!({ "run_ms": 10 })),
            ..DetailData::default()
        }));
        assert!(app.detail.is_some());
        assert_eq!(app.selected_layers().len(), 1);

        // Live snapshot updates r1's value -> handle_worker_msg must emit FetchDetail.
        let mut r1_updated = r1.clone();
        r1_updated.value = json!("new-branch");
        let cmd = app.handle_worker_msg(WorkerMsg::Snapshot(Snapshot {
            rows: vec![r1_updated, r2.clone()],
            now_unix_ms: 1_005_000,
            ..Snapshot::default()
        }));
        assert!(
            matches!(cmd, Some(WorkerCmd::FetchDetail { ref key, .. }) if key == &k1),
            "expected FetchDetail on live update to selected row, got {cmd:?}"
        );

        // Filter hides all rows -> detail is cleared and selected_layers() is empty.
        app.filter_expr = "nonexistent".into();
        app.rebuild_view();
        assert!(app.visible.is_empty());
        assert!(app.detail.is_none());
        assert!(app.selected_layers().is_empty());

        // Clear filter and move selection -> stale detail cleared.
        app.filter_expr.clear();
        app.rebuild_view();
        app.detail = Some(DetailData {
            key: k1.clone(),
            stats: Some(json!({ "run_ms": 10 })),
            ..DetailData::default()
        });
        app.select_prev();
        assert_ne!(app.selected_key.as_ref(), Some(&k1));
        assert!(app.detail.is_none());
    }

    #[test]
    fn reconnect_to_protocol_2_2_clears_rendered_rows_and_pending_rendered() {
        let mut app = AppState::new();
        let rendered_row = CacheRow {
            provider: "prompt".into(),
            path: Some("/repo".into()),
            source: "rendered".into(),
            field: "line".into(),
            value: json!("hello"),
            kind: Some(RowKind::Rendered),
            ..CacheRow::default()
        };
        app.handle_worker_msg(WorkerMsg::Connected {
            mode: ConnectionMode::Live,
            hello: None,
            auto_templates: true,
        });
        app.handle_worker_msg(WorkerMsg::RenderedTemplates(vec![rendered_row.clone()]));
        assert_eq!(app.rendered_rows.len(), 1);
        assert_eq!(app.rows.len(), 1);

        // Pause and buffer another rendered update.
        app.paused = true;
        app.handle_worker_msg(WorkerMsg::RenderedTemplates(vec![rendered_row]));
        assert!(app.pending_rendered.is_some());

        // Reconnect to a 2.2 daemon (auto_templates: false).
        app.handle_worker_msg(WorkerMsg::Connected {
            mode: ConnectionMode::Polling,
            hello: None,
            auto_templates: false,
        });
        assert!(app.rendered_rows.is_empty());
        assert!(app.pending_rendered.is_none());
        assert!(app.rows.is_empty());
    }
}
