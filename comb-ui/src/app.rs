//! UI application state, local 1s countdown tick, selection/filter/sort
//! preservation across snapshots and reconnects, and worker message types.

pub use crate::rows::{FacetMode, TimeMode};
use crate::rows::{
    FacetNode, LayerRecord, SortCol, address_chain, build_facet_tree, filter_rows,
    needs_expanded_value, row_base, shown_value, sort_rows,
};
use crate::theme::{Palette, TerminalCaps, ThemeMode};
use libbeachcomber::protocol::{CacheRow, DaemonHealth, HelloInfo, HistoryEntry, RowKind};
use ratatui::layout::Rect;
use std::borrow::Cow;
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

/// Optional (toggleable) table columns rendered in natural left-to-right order
/// around `KEY` and `VALUE`:
/// `KEY  [PATH]  [SOURCE]  VALUE  [CYCLE]  [AGE]  [POLL]  [TTL]  [RUN]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OptionalCol {
    Path,
    Source,
    Cycle,
    Age,
    Poll,
    Ttl,
    Run,
}

impl OptionalCol {
    pub const ALL: [OptionalCol; 7] = [
        OptionalCol::Path,
        OptionalCol::Source,
        OptionalCol::Cycle,
        OptionalCol::Age,
        OptionalCol::Poll,
        OptionalCol::Ttl,
        OptionalCol::Run,
    ];

    pub fn header(self) -> &'static str {
        match self {
            OptionalCol::Path => "PATH",
            OptionalCol::Source => "SOURCE",
            OptionalCol::Cycle => "CYCLE",
            OptionalCol::Age => "AGE",
            OptionalCol::Poll => "POLL",
            OptionalCol::Ttl => "TTL",
            OptionalCol::Run => "RUN",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            OptionalCol::Path => "PATH    (scope directory)",
            OptionalCol::Source => "SOURCE  (origin / source)",
            OptionalCol::Cycle => "CYCLE   (unified lifecycle)",
            OptionalCol::Age => "AGE     (time since refresh)",
            OptionalCol::Poll => "POLL    (next poll countdown)",
            OptionalCol::Ttl => "TTL     (legacy lifecycle)",
            OptionalCol::Run => "RUN     (last execution time)",
        }
    }

    pub fn sort_col(self) -> SortCol {
        match self {
            OptionalCol::Path => SortCol::Path,
            OptionalCol::Source => SortCol::Source,
            OptionalCol::Cycle => SortCol::Lifecycle,
            OptionalCol::Age => SortCol::Age,
            OptionalCol::Poll => SortCol::PollInterval,
            OptionalCol::Ttl => SortCol::Lifecycle,
            OptionalCol::Run => SortCol::Run,
        }
    }

    pub fn default_visible(self, wide: bool) -> bool {
        if wide {
            matches!(
                self,
                OptionalCol::Path | OptionalCol::Source | OptionalCol::Cycle
            )
        } else {
            matches!(self, OptionalCol::Cycle)
        }
    }
}

/// Navigable inline sub-row belonging to an expanded parent cache row.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SubRowId {
    Value,
    /// A node in the recursive facet tree (e.g. `"template"`, `"template/put"`, `"config/user"`, `"put#0"`).
    Facet(String),
    Stats,
    History,
    Cache,
    Warn,
    Error,
}

/// Metadata for one rendered body line in the custom table renderer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedRow {
    pub vis_idx: usize,
    pub sub: Option<SubRowId>,
    /// True for non-navigable detail lines (wrapped text, stats metrics, history entries, etc.).
    pub is_child: bool,
}

/// Lazily fetched detail data for an expanded row.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DetailData {
    pub key: RowKey,
    pub layers: Vec<LayerRecord>,
    pub stats: Option<serde_json::Value>,
    pub cache: Option<serde_json::Value>,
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
    /// Character index of the caret inside `filter_expr` while `filter_editing` is true.
    pub filter_cursor: usize,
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
    pub selected_sub: Option<SubRowId>,
    pub scroll_offset: usize,
    pub viewport_height: usize,
    pub expanded: HashSet<RowKey>,
    pub expanded_meta: HashSet<(RowKey, SubRowId)>,
    pub details: HashMap<RowKey, DetailData>,

    // Last rendered screen geometry for exact mouse hit-testing.
    pub filter_area: Rect,
    pub table_area: Rect,
    pub help_area: Option<Rect>,
    pub columns_area: Option<Rect>,
    pub column_bounds: Vec<(u16, u16, SortCol)>,
    pub rendered_visual_rows: Vec<RenderedRow>,
    pub last_source_width: usize,
    pub last_value_width: usize,
    pub last_table_wide: bool,

    pub col_overrides: HashMap<OptionalCol, bool>,
    pub columns_open: bool,
    pub columns_cursor: usize,
    pub time_mode: TimeMode,
    pub facet_mode: FacetMode,

    pub flash_until_ms: HashMap<RowKey, u64>,
    pub ascii: bool,
    pub color: bool,
    pub palette: Palette,
    pub theme_caps: TerminalCaps,
    pub theme_override: Option<ThemeMode>,

    pub paused: bool,
    pub pending_snapshot: Option<Snapshot>,
    pub pending_rendered: Option<Vec<CacheRow>>,
    pub notice: Option<String>,
    pub help_open: bool,

    pub pending_scroll_to_selected: bool,
    pub pending_reveal_expanded: bool,
    has_initial_snapshot: bool,
    poll_tick_accum_ms: u64,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            color: true,
            last_source_width: 17,
            last_value_width: 24,
            last_table_wide: true,
            ..Self::default()
        }
    }

    /// Configure startup-detected terminal capabilities and optional CLI /
    /// `COMB_THEME` override, immediately resolving the initial palette.
    pub fn set_theme_config(&mut self, caps: TerminalCaps, mode_override: Option<ThemeMode>) {
        self.theme_caps = caps;
        self.theme_override = mode_override;
        self.refresh_palette();
    }

    /// Recompute `self.palette` and `self.color` from the current daemon `_`
    /// rows, cached startup [`TerminalCaps`], and CLI/`COMB_THEME` override.
    /// Never re-queries the terminal.
    pub fn refresh_palette(&mut self) {
        let palette = Palette::resolve_from_rows(
            self.theme_caps,
            self.theme_override.as_ref(),
            &self.rows,
            self.cwd.as_deref(),
        );
        self.palette = palette;
        self.color = palette.has_color();
    }

    /// Returns whether `col` is currently visible for a table of width mode `wide`.
    pub fn is_col_visible(&self, col: OptionalCol, wide: bool) -> bool {
        self.col_overrides
            .get(&col)
            .copied()
            .unwrap_or_else(|| col.default_visible(wide))
    }

    /// Toggle visibility of `col` relative to the last rendered width mode.
    pub fn toggle_col(&mut self, col: OptionalCol) {
        let currently_visible = self.is_col_visible(col, self.last_table_wide);
        self.col_overrides.insert(col, !currently_visible);
    }

    /// Toggle visibility of the column highlighted by `columns_cursor`.
    pub fn toggle_selected_col(&mut self) {
        if let Some(&col) = OptionalCol::ALL.get(self.columns_cursor) {
            self.toggle_col(col);
        }
    }

    /// Reset all column overrides back to smart width-based defaults.
    pub fn reset_cols(&mut self) {
        self.col_overrides.clear();
    }

    /// Toggle duration formatting between [`TimeMode::Smart`] and [`TimeMode::Seconds`] (`t`).
    pub fn toggle_time_mode(&mut self) {
        self.time_mode = self.time_mode.toggle();
    }

    /// Toggle facet tree display between [`FacetMode::Nested`] and [`FacetMode::Flat`] (`f`).
    pub fn toggle_facet_mode(&mut self) {
        self.facet_mode = self.facet_mode.toggle();
        self.expanded_meta
            .retain(|(_, sub)| !matches!(sub, SubRowId::Facet(_)));
        if matches!(self.selected_sub, Some(SubRowId::Facet(_))) {
            self.selected_sub = None;
        }
    }

    /// Move the column-picker cursor down (wrapping around).
    pub fn columns_move_down(&mut self) {
        self.columns_cursor = (self.columns_cursor + 1) % OptionalCol::ALL.len();
    }

    /// Move the column-picker cursor up (wrapping around).
    pub fn columns_move_up(&mut self) {
        self.columns_cursor = if self.columns_cursor == 0 {
            OptionalCol::ALL.len() - 1
        } else {
            self.columns_cursor - 1
        };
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
    /// sort, `--all`, `cwd` scope, and expanded rows.
    ///
    /// Returns [`WorkerCmd::FetchDetail`] commands for any expanded visible rows
    /// whose value/failure/warn/run_ms/age updated or that are missing details.
    ///
    /// When `paused` is true, the snapshot is buffered in `pending_snapshot`
    /// and applied when unpaused.
    pub fn apply_snapshot(&mut self, snapshot: Snapshot) -> Vec<WorkerCmd> {
        if self.paused {
            self.pending_snapshot = Some(snapshot);
            return Vec::new();
        }
        self.poll_tick_accum_ms = 0;

        let prev_expanded: HashMap<RowKey, CacheRow> = if self.expanded.is_empty() {
            HashMap::new()
        } else {
            self.rows
                .iter()
                .filter_map(|r| {
                    let k = row_key(r);
                    self.expanded.contains(&k).then(|| (k, r.clone()))
                })
                .collect()
        };

        let now = if snapshot.now_unix_ms > 0 {
            snapshot.now_unix_ms
        } else {
            self.now_unix_ms
        };
        self.now_unix_ms = now;

        let mut next_rows = snapshot.rows;
        if self.has_initial_snapshot {
            let prev: HashMap<RowKey, &CacheRow> =
                self.daemon_rows.iter().map(|r| (row_key(r), r)).collect();
            for row in &mut next_rows {
                let key = row_key(row);
                let changed = match prev.get(&key) {
                    None => true,
                    Some(old) => {
                        clamp_monotonic_timers(old, row);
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

        self.daemon_rows = next_rows;
        self.layer_stacks = snapshot.layer_stacks;
        self.health = snapshot.health;
        self.config_errors = snapshot.config_errors;
        self.rebuild_view();
        self.refresh_palette();

        self.collect_expanded_refetches(&prev_expanded)
    }

    /// Apply passively rendered `:template` rows, preserving selection, filter,
    /// sort, `--all`, `cwd` scope, and expanded rows.
    ///
    /// Returns [`WorkerCmd::FetchDetail`] commands for any expanded visible rows
    /// that updated or are missing details.
    pub fn apply_rendered_templates(&mut self, rendered: Vec<CacheRow>) -> Vec<WorkerCmd> {
        if self.paused {
            self.pending_rendered = Some(rendered);
            return Vec::new();
        }
        let prev_expanded: HashMap<RowKey, CacheRow> = if self.expanded.is_empty() {
            HashMap::new()
        } else {
            self.rows
                .iter()
                .filter_map(|r| {
                    let k = row_key(r);
                    self.expanded.contains(&k).then(|| (k, r.clone()))
                })
                .collect()
        };
        self.rendered_rows = rendered;
        self.rebuild_view();
        self.refresh_palette();
        self.collect_expanded_refetches(&prev_expanded)
    }

    fn collect_expanded_refetches(
        &mut self,
        prev_expanded: &HashMap<RowKey, CacheRow>,
    ) -> Vec<WorkerCmd> {
        if self.expanded.is_empty() {
            return Vec::new();
        }
        let to_fetch: Vec<CacheRow> = self
            .visible
            .iter()
            .filter_map(|&idx| {
                let row = self.rows.get(idx)?;
                let key = row_key(row);
                if !self.expanded.contains(&key) {
                    return None;
                }
                let needs_fetch = match prev_expanded.get(&key) {
                    None => true,
                    Some(old) => {
                        !self.details.contains_key(&key)
                            || old.value != row.value
                            || old.failure != row.failure
                            || old.warn != row.warn
                            || old.run_ms != row.run_ms
                            || old.p95_ms != row.p95_ms
                            || old.polls_elapsed != row.polls_elapsed
                            || (old.age_ms.is_some()
                                && row.age_ms.is_some()
                                && row.age_ms < old.age_ms)
                    }
                };
                needs_fetch.then(|| row.clone())
            })
            .collect();

        to_fetch
            .into_iter()
            .map(|row| self.prepare_fetch_detail(&row))
            .collect()
    }

    /// Handle a message emitted by the background daemon worker.
    ///
    /// Returns any follow-up [`WorkerCmd`]s (e.g. re-fetching detail for
    /// expanded rows whose data updated on a snapshot).
    pub fn handle_worker_msg(&mut self, msg: WorkerMsg) -> Vec<WorkerCmd> {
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
                Vec::new()
            }
            WorkerMsg::Disconnected { reason } => {
                self.connection = ConnectionMode::Disconnected;
                self.disconnect_reason = reason;
                Vec::new()
            }
            WorkerMsg::Snapshot(snapshot) => self.apply_snapshot(snapshot),
            WorkerMsg::RenderedTemplates(rendered) => self.apply_rendered_templates(rendered),
            WorkerMsg::Detail(detail) => {
                if self.expanded.contains(&detail.key) {
                    self.details.insert(detail.key.clone(), detail);
                }
                Vec::new()
            }
            WorkerMsg::StatusNotice(notice) => {
                self.notice = Some(notice);
                Vec::new()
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
        let prev_sub = self.selected_sub.clone();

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
            self.selected_sub = None;
            self.scroll_offset = 0;
            return;
        }

        if let Some(key) = prev_key
            && let Some(pos) = self
                .visible
                .iter()
                .position(|&idx| row_key(&self.rows[idx]) == key)
        {
            self.selected = pos;
            self.selected_key = Some(key.clone());
            self.selected_sub = prev_sub.filter(|sub| {
                self.expanded.contains(&key)
                    && self
                        .rows
                        .get(self.visible[pos])
                        .is_some_and(|r| self.subrows_for(r).contains(sub))
            });
            return;
        }

        self.selected = self.selected.min(self.visible.len() - 1);
        self.selected_sub = None;
        self.update_selected_key();
    }

    fn update_selected_key(&mut self) {
        self.selected_key = self.selected_row().map(row_key);
    }

    /// Look up the underlying `<provider>:template` expression for a `product`
    /// or `memo` row in `self.daemon_rows`, preferring the nearest ancestor path.
    pub fn template_expr_for(&self, row: &CacheRow) -> Option<(String, Option<String>)> {
        if !matches!(row.kind, Some(RowKind::Rendered)) {
            return None;
        }
        let tpl_provider = format!("{}:template", row_base(&row.provider));
        let chain = row.path.as_deref().map(canonical_chain);
        let target_segs: Vec<String> = libbeachcomber::key::segments(&row.field)
            .into_iter()
            .map(|s| s.into_owned())
            .collect();

        let mut best: Option<(usize, String, Option<String>)> = None;
        for cand in &self.daemon_rows {
            if cand.provider != tpl_provider {
                continue;
            }
            let rank = match &chain {
                Some(c) => match c.iter().position(|p| p == &cand.path) {
                    Some(pos) => pos,
                    None => continue,
                },
                None => {
                    if cand.path == row.path {
                        0
                    } else if cand.path.is_none() {
                        1
                    } else {
                        continue;
                    }
                }
            };

            let expr = if cand.field == row.field {
                cand.value.as_str().map(str::to_string)
            } else if cand.field.is_empty() {
                walk_json_string(&cand.value, &target_segs)
            } else {
                let cand_segs: Vec<String> = libbeachcomber::key::segments(&cand.field)
                    .into_iter()
                    .map(|s| s.into_owned())
                    .collect();
                if target_segs.starts_with(&cand_segs) {
                    walk_json_string(&cand.value, &target_segs[cand_segs.len()..])
                } else {
                    None
                }
            };

            if let Some(expr) = expr
                && best
                    .as_ref()
                    .is_none_or(|(best_rank, _, _)| rank < *best_rank)
            {
                best = Some((rank, expr, cand.path.clone()));
            }
        }

        best.map(|(_, expr, path)| (expr, path))
    }

    /// Effective layer stack for `row`, falling back to a synthetic `:template`
    /// layer from `daemon_rows` when `layers()` has not yet returned one.
    pub fn effective_layers_for<'a>(&'a self, row: &CacheRow) -> Cow<'a, [LayerRecord]> {
        if let Some(layers) = self.layers_for(row) {
            return Cow::Borrowed(layers);
        }
        if let Some((expr, tpl_path)) = self.template_expr_for(row) {
            return Cow::Owned(vec![LayerRecord {
                label: "template".to_string(),
                facet: Some("template".to_string()),
                path: tpl_path,
                value: serde_json::Value::String(expr),
                age_ms: 0,
                answered: true,
                tier: None,
                cache: None,
            }]);
        }
        Cow::Borrowed(&[])
    }

    /// Whether `row` needs a dedicated `product`/`value` sub-row (only when it
    /// has no failure, its value is truncated/multiline/JSON, AND either it is a
    /// `product` row or it has no non-template layers).
    pub fn needs_value_subrow(&self, row: &CacheRow) -> bool {
        if row.failure.is_some() {
            return false;
        }
        let val_raw = shown_value(row).unwrap_or_else(|| "-".to_string());
        if !needs_expanded_value(&row.value, &val_raw, self.last_value_width) {
            return false;
        }
        let is_rendered = matches!(row.kind, Some(RowKind::Rendered));
        let layers = self.effective_layers_for(row);
        let has_data_layers = layers
            .iter()
            .any(|l| l.facet.as_deref() != Some("template"));
        is_rendered || !has_data_layers
    }

    /// Find the facet node id that owns a template eval error for `row`:
    /// descends along expanded winning `:template` nodes so the error always
    /// renders directly under the visible line causing it.
    pub fn template_error_owner<'a>(
        &self,
        key: &RowKey,
        row: &CacheRow,
        tree: &'a [FacetNode<'a>],
    ) -> Option<&'a str> {
        if !matches!(row.kind, Some(RowKind::Rendered)) || row.failure.is_none() {
            return None;
        }
        let mut node = tree
            .iter()
            .find(|n| n.root_facet == "template" && n.answered)
            .or_else(|| tree.iter().find(|n| n.root_facet == "template"))?;
        loop {
            if !self.is_meta_expanded(key, &SubRowId::Facet(node.id.clone()))
                || node.children.is_empty()
            {
                return Some(node.id.as_str());
            }
            if let Some(child) = node
                .children
                .iter()
                .filter(|c| c.cache_meta.is_none())
                .find(|c| c.answered)
                .or_else(|| node.children.iter().find(|c| c.cache_meta.is_none()))
            {
                node = child;
            } else {
                return Some(node.id.as_str());
            }
        }
    }

    /// Whether `sub` under `row` can be expanded further inline.
    pub fn is_subrow_expandable(&self, row: &CacheRow, sub: &SubRowId) -> bool {
        match sub {
            SubRowId::Stats | SubRowId::History | SubRowId::Cache | SubRowId::Value => true,
            SubRowId::Facet(id) => {
                let layers = self.effective_layers_for(row);
                let tree = build_facet_tree(&layers, self.facet_mode);
                find_facet_node(&tree, id)
                    .is_some_and(|n| n.is_expandable(self.last_source_width, self.last_value_width))
            }
            SubRowId::Warn | SubRowId::Error => false,
        }
    }

    /// Ordered navigable sub-rows for an expanded row `row`.
    pub fn subrows_for(&self, row: &CacheRow) -> Vec<SubRowId> {
        let mut out = Vec::new();
        let key = row_key(row);
        let detail = self.details.get(&key);
        let layers = self.effective_layers_for(row);
        let tree = build_facet_tree(&layers, self.facet_mode);

        if self.needs_value_subrow(row) {
            out.push(SubRowId::Value);
        }

        collect_visible_facet_subrows(&tree, &key, &self.expanded_meta, &mut out);

        let has_layer_cache = layers.iter().any(|l| l.cache.is_some());

        out.push(SubRowId::Stats);
        if detail.is_some_and(|d| !d.history.is_empty()) {
            out.push(SubRowId::History);
        }
        if !has_layer_cache {
            out.push(SubRowId::Cache);
        }
        if row.warn.is_some() || detail.is_some_and(|d| d.error.is_some()) {
            out.push(SubRowId::Warn);
        }
        if row.failure.is_some() && self.template_error_owner(&key, row, &tree).is_none() {
            out.push(SubRowId::Error);
        }
        out
    }

    /// All navigable visual positions `(vis_idx, sub_row)` in display order.
    pub fn nav_items(&self) -> Vec<(usize, Option<SubRowId>)> {
        let mut items = Vec::with_capacity(self.visible.len());
        for (vis_idx, &row_idx) in self.visible.iter().enumerate() {
            items.push((vis_idx, None));
            let row = &self.rows[row_idx];
            if self.expanded.contains(&row_key(row)) {
                for sub in self.subrows_for(row) {
                    items.push((vis_idx, Some(sub)));
                }
            }
        }
        items
    }

    fn current_nav_pos(&self, items: &[(usize, Option<SubRowId>)]) -> usize {
        if let Some(pos) = items
            .iter()
            .position(|(vis, sub)| *vis == self.selected && *sub == self.selected_sub)
        {
            return pos;
        }
        items
            .iter()
            .position(|(vis, sub)| *vis == self.selected && sub.is_none())
            .unwrap_or(0)
    }

    /// Select a specific visual position `(vis_idx, sub)`.
    pub fn select_visual(&mut self, vis_idx: usize, sub: Option<SubRowId>) {
        if self.visible.is_empty() {
            self.selected = 0;
            self.selected_sub = None;
            return;
        }
        self.selected = vis_idx.min(self.visible.len() - 1);
        self.selected_sub = sub.filter(|s| {
            self.selected_row().is_some_and(|row| {
                self.expanded.contains(&row_key(row)) && self.subrows_for(row).contains(s)
            })
        });
        self.update_selected_key();
    }

    /// Move selection down by one navigable visual row (`j` / `Down`). Safe on empty tables.
    ///
    /// When the cursor is already on the last selectable row and non-selectable
    /// Level-2 child lines extend below the viewport (`scroll_offset < max_scroll`),
    /// scrolls the viewport down by one line so trailing children remain reachable.
    pub fn select_next(&mut self) {
        if self.visible.is_empty() {
            self.selected = 0;
            self.selected_sub = None;
            return;
        }
        self.pending_reveal_expanded = false;
        let items = self.nav_items();
        let pos = self.current_nav_pos(&items);
        if pos + 1 >= items.len() {
            let max_scroll = self.max_scroll();
            if self.scroll_offset < max_scroll {
                self.scroll_offset += 1;
                self.pending_scroll_to_selected = false;
            }
            return;
        }
        let next = pos + 1;
        self.selected = items[next].0;
        self.selected_sub = items[next].1.clone();
        self.pending_scroll_to_selected = true;
        self.update_selected_key();
    }

    /// Move selection up by one navigable visual row (`k` / `Up`). Safe on empty tables.
    pub fn select_prev(&mut self) {
        if self.visible.is_empty() {
            self.selected = 0;
            self.selected_sub = None;
            return;
        }
        self.pending_reveal_expanded = false;
        let items = self.nav_items();
        let pos = self.current_nav_pos(&items);
        let prev = pos.saturating_sub(1);
        self.selected = items[prev].0;
        self.selected_sub = items[prev].1.clone();
        self.pending_scroll_to_selected = true;
        self.update_selected_key();
    }

    /// Jump selection to the first visible row (`g` / `Home`).
    pub fn select_first(&mut self) {
        self.selected = 0;
        self.selected_sub = None;
        self.pending_scroll_to_selected = true;
        self.pending_reveal_expanded = false;
        self.update_selected_key();
    }

    /// Jump selection to the last visible navigable row (`G` / `End`).
    pub fn select_last(&mut self) {
        if self.visible.is_empty() {
            self.selected = 0;
            self.selected_sub = None;
            return;
        }
        let items = self.nav_items();
        if let Some((vis, sub)) = items.last() {
            self.selected = *vis;
            self.selected_sub = sub.clone();
        }
        self.pending_scroll_to_selected = true;
        self.pending_reveal_expanded = false;
        self.update_selected_key();
    }

    /// Move selection down by `page_size` navigable visual rows. Safe on empty tables.
    pub fn page_down(&mut self, page_size: usize) {
        if self.visible.is_empty() {
            self.selected = 0;
            self.selected_sub = None;
            return;
        }
        let items = self.nav_items();
        let pos = self.current_nav_pos(&items);
        let next = pos.saturating_add(page_size).min(items.len() - 1);
        self.selected = items[next].0;
        self.selected_sub = items[next].1.clone();
        self.pending_scroll_to_selected = true;
        self.pending_reveal_expanded = false;
        self.update_selected_key();
    }

    /// Move selection up by `page_size` navigable visual rows. Safe on empty tables.
    pub fn page_up(&mut self, page_size: usize) {
        if self.visible.is_empty() {
            self.selected = 0;
            self.selected_sub = None;
            return;
        }
        let items = self.nav_items();
        let pos = self.current_nav_pos(&items);
        let prev = pos.saturating_sub(page_size);
        self.selected = items[prev].0;
        self.selected_sub = items[prev].1.clone();
        self.pending_scroll_to_selected = true;
        self.pending_reveal_expanded = false;
        self.update_selected_key();
    }

    /// Maximum valid `scroll_offset` based on last rendered visual rows and viewport height.
    pub fn max_scroll(&self) -> usize {
        self.rendered_visual_rows
            .len()
            .saturating_sub(self.viewport_height)
    }

    /// Scroll the viewport up without changing `selected` or `selected_sub`.
    pub fn scroll_view_up(&mut self, lines: usize) {
        self.pending_scroll_to_selected = false;
        self.pending_reveal_expanded = false;
        self.scroll_offset = self.scroll_offset.saturating_sub(lines);
    }

    /// Scroll the viewport down without changing `selected` or `selected_sub`.
    pub fn scroll_view_down(&mut self, lines: usize) {
        self.pending_scroll_to_selected = false;
        self.pending_reveal_expanded = false;
        let max_scroll = self.max_scroll();
        self.scroll_offset = self.scroll_offset.saturating_add(lines).min(max_scroll);
    }

    /// Returns `true` if the sub-row `(key, sub)` is expanded inline.
    pub fn is_meta_expanded(&self, key: &RowKey, sub: &SubRowId) -> bool {
        self.expanded_meta.contains(&(key.clone(), sub.clone()))
    }

    fn remove_meta_and_descendants(&mut self, key: &RowKey, sub: &SubRowId) {
        self.expanded_meta.remove(&(key.clone(), sub.clone()));
        if let SubRowId::Facet(id) = sub {
            let prefix_slash = format!("{id}/");
            let prefix_hash = format!("{id}#");
            self.expanded_meta.retain(|(k, m)| {
                k != key
                    || !matches!(m, SubRowId::Facet(other) if other.starts_with(&prefix_slash) || other.starts_with(&prefix_hash))
            });
        }
    }

    /// Toggle inline expansion for the currently selected expandable sub-row.
    pub fn toggle_meta_selected(&mut self) -> bool {
        let (Some(row), Some(sub)) = (self.selected_row(), self.selected_sub.clone()) else {
            return false;
        };
        let key = row_key(row);
        let expandable = self.is_subrow_expandable(row, &sub);
        if self.is_meta_expanded(&key, &sub) {
            self.remove_meta_and_descendants(&key, &sub);
            self.pending_scroll_to_selected = true;
            self.pending_reveal_expanded = false;
            return true;
        }
        if !expandable {
            return false;
        }
        self.expanded_meta.insert((key, sub));
        self.pending_scroll_to_selected = true;
        self.pending_reveal_expanded = true;
        true
    }

    /// Expand inline details for the currently selected expandable sub-row.
    pub fn expand_meta_selected(&mut self) -> bool {
        let (Some(row), Some(sub)) = (self.selected_row(), self.selected_sub.clone()) else {
            return false;
        };
        if !self.is_subrow_expandable(row, &sub) {
            return false;
        }
        let key = row_key(row);
        if self.expanded_meta.insert((key, sub)) {
            self.pending_scroll_to_selected = true;
            self.pending_reveal_expanded = true;
            return true;
        }
        false
    }

    /// Currently selected visible row, if any.
    pub fn selected_row(&self) -> Option<&CacheRow> {
        let idx = *self.visible.get(self.selected)?;
        self.rows.get(idx)
    }

    /// Returns `true` if the row identified by `key` is currently expanded inline.
    pub fn is_expanded(&self, key: &RowKey) -> bool {
        self.expanded.contains(key)
    }

    /// Cached [`DetailData`] for `key`, if any.
    pub fn detail_for(&self, key: &RowKey) -> Option<&DetailData> {
        self.details.get(key)
    }

    /// Layer stack for `row` (preferring lazily fetched detail layers, falling
    /// back to active-chain snapshot layers).
    pub fn layers_for(&self, row: &CacheRow) -> Option<&[LayerRecord]> {
        let key = row_key(row);
        if let Some(detail) = self.details.get(&key)
            && !detail.layers.is_empty()
        {
            return Some(&detail.layers);
        }
        self.layer_stacks
            .get(&key)
            .filter(|layers| !layers.is_empty())
            .map(Vec::as_slice)
    }

    fn prepare_fetch_detail(&mut self, row: &CacheRow) -> WorkerCmd {
        let key = row_key(row);
        let cached_layers = self.layer_stacks.get(&key).cloned().unwrap_or_default();
        self.details
            .entry(key.clone())
            .and_modify(|detail| {
                if !cached_layers.is_empty() && detail.layers.is_empty() {
                    detail.layers = cached_layers.clone();
                }
                detail.loading = true;
            })
            .or_insert_with(|| DetailData {
                key: key.clone(),
                layers: cached_layers,
                stats: None,
                cache: None,
                history: Vec::new(),
                loading: true,
                error: None,
            });
        WorkerCmd::FetchDetail {
            key,
            provider: row_base(&row.provider).to_string(),
            field: row.field.clone(),
            path: row.path.clone(),
        }
    }

    /// Toggle inline expansion for the currently selected row (`Enter`).
    ///
    /// When expanding, inserts a loading placeholder if not cached and returns
    /// `Some(WorkerCmd::FetchDetail { .. })`. Returns `None` when collapsing or
    /// when the table is empty.
    pub fn toggle_expand_selected(&mut self) -> Option<WorkerCmd> {
        let row = self.selected_row()?.clone();
        let key = row_key(&row);
        if self.expanded.remove(&key) {
            self.expanded_meta.retain(|(k, _)| k != &key);
            self.pending_scroll_to_selected = true;
            self.pending_reveal_expanded = false;
            return None;
        }
        self.expanded.insert(key);
        self.pending_scroll_to_selected = true;
        self.pending_reveal_expanded = true;
        Some(self.prepare_fetch_detail(&row))
    }

    /// Expand the currently selected row (`l` / `Right`).
    ///
    /// Returns `Some(WorkerCmd::FetchDetail { .. })` if newly expanded, or
    /// `None` if already expanded or the table is empty.
    pub fn expand_selected(&mut self) -> Option<WorkerCmd> {
        let row = self.selected_row()?.clone();
        let key = row_key(&row);
        if !self.expanded.insert(key) {
            return None;
        }
        self.pending_scroll_to_selected = true;
        self.pending_reveal_expanded = true;
        Some(self.prepare_fetch_detail(&row))
    }

    /// Collapse an expanded sub-row when selected, otherwise collapse its
    /// parent facet node (if nested) or the parent cache row (`h` / `Left`).
    pub fn collapse_selected(&mut self) {
        if let Some(row) = self.selected_row().cloned() {
            let key = row_key(&row);
            if let Some(sub) = self.selected_sub.clone() {
                if self.is_meta_expanded(&key, &sub) {
                    self.remove_meta_and_descendants(&key, &sub);
                    self.pending_scroll_to_selected = true;
                    self.pending_reveal_expanded = false;
                    return;
                }
                if let SubRowId::Facet(ref id) = sub {
                    let layers = self.effective_layers_for(&row);
                    let tree = build_facet_tree(&layers, self.facet_mode);
                    if let Some(parent_id) = find_facet_parent_id(&tree, id) {
                        let parent_sub = SubRowId::Facet(parent_id);
                        self.remove_meta_and_descendants(&key, &parent_sub);
                        self.selected_sub = Some(parent_sub);
                        self.pending_scroll_to_selected = true;
                        self.pending_reveal_expanded = false;
                        return;
                    }
                }
            }
            self.expanded.remove(&key);
            self.expanded_meta.retain(|(k, _)| k != &key);
        }
        self.selected_sub = None;
        self.pending_scroll_to_selected = true;
        self.pending_reveal_expanded = false;
    }

    /// Collapse all expanded rows and Level-2 meta nodes (`Esc` when expanded).
    pub fn collapse_all(&mut self) {
        self.expanded.clear();
        self.expanded_meta.clear();
        self.selected_sub = None;
        self.pending_scroll_to_selected = true;
        self.pending_reveal_expanded = false;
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

    /// Toggle pause (`Space`). Unpausing immediately flushes any buffered
    /// snapshot and rendered template updates, returning [`WorkerCmd::FetchDetail`]
    /// commands for any expanded rows that updated.
    pub fn toggle_pause(&mut self) -> Vec<WorkerCmd> {
        self.paused = !self.paused;
        let mut cmds = Vec::new();
        if !self.paused {
            if let Some(snap) = self.pending_snapshot.take() {
                cmds.extend(self.apply_snapshot(snap));
            }
            if let Some(rendered) = self.pending_rendered.take() {
                for cmd in self.apply_rendered_templates(rendered) {
                    if !cmds.contains(&cmd) {
                        cmds.push(cmd);
                    }
                }
            }
        }
        cmds
    }

    /// Sort by `col`, reversing direction if it is already the active column.
    pub fn sort_by_col(&mut self, col: SortCol) {
        if self.sort_col == col {
            self.sort_desc = !self.sort_desc;
        } else {
            self.sort_col = col;
            self.sort_desc = false;
        }
        self.rebuild_view();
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
            self.filter_cursor = 0;
            self.rebuild_view();
        }
    }

    /// Byte index in `filter_expr` corresponding to char index `self.filter_cursor` (clamped).
    fn filter_cursor_byte(&self) -> usize {
        self.filter_expr
            .char_indices()
            .nth(self.filter_cursor)
            .map_or(self.filter_expr.len(), |(idx, _)| idx)
    }

    pub fn filter_move_left(&mut self) {
        self.filter_cursor = self.filter_cursor.saturating_sub(1);
    }

    pub fn filter_move_right(&mut self) {
        let len = self.filter_expr.chars().count();
        if self.filter_cursor < len {
            self.filter_cursor += 1;
        }
    }

    pub fn filter_move_home(&mut self) {
        self.filter_cursor = 0;
    }

    pub fn filter_move_end(&mut self) {
        self.filter_cursor = self.filter_expr.chars().count();
    }

    pub fn filter_insert_char(&mut self, c: char) {
        let byte_idx = self.filter_cursor_byte();
        self.filter_expr.insert(byte_idx, c);
        self.filter_cursor += 1;
        self.rebuild_view();
    }

    pub fn filter_backspace(&mut self) {
        if self.filter_cursor == 0 {
            return;
        }
        let end = self.filter_cursor_byte();
        self.filter_cursor -= 1;
        let start = self.filter_cursor_byte();
        self.filter_expr.drain(start..end);
        self.rebuild_view();
    }

    pub fn filter_delete(&mut self) {
        let len = self.filter_expr.chars().count();
        if self.filter_cursor >= len {
            return;
        }
        let start = self.filter_cursor_byte();
        let ch_len = self.filter_expr[start..]
            .chars()
            .next()
            .map_or(0, char::len_utf8);
        self.filter_expr.drain(start..start + ch_len);
        self.rebuild_view();
    }

    pub fn filter_clear_before_cursor(&mut self) {
        let end = self.filter_cursor_byte();
        if end > 0 {
            self.filter_expr.drain(..end);
            self.filter_cursor = 0;
            self.rebuild_view();
        }
    }

    pub fn filter_delete_word(&mut self) {
        if self.filter_cursor == 0 {
            return;
        }
        let chars: Vec<char> = self.filter_expr.chars().collect();
        let mut new_cur = self.filter_cursor.min(chars.len());
        while new_cur > 0 && chars[new_cur - 1].is_whitespace() {
            new_cur -= 1;
        }
        while new_cur > 0 && !chars[new_cur - 1].is_whitespace() {
            new_cur -= 1;
        }
        let end = self.filter_cursor_byte();
        self.filter_cursor = new_cur;
        let start = self.filter_cursor_byte();
        self.filter_expr.drain(start..end);
        self.rebuild_view();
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

fn collect_visible_facet_subrows(
    nodes: &[FacetNode<'_>],
    key: &RowKey,
    expanded_meta: &HashSet<(RowKey, SubRowId)>,
    out: &mut Vec<SubRowId>,
) {
    for node in nodes {
        let sub = SubRowId::Facet(node.id.clone());
        let is_open = expanded_meta.contains(&(key.clone(), sub.clone()));
        out.push(sub);
        if is_open && !node.children.is_empty() {
            collect_visible_facet_subrows(&node.children, key, expanded_meta, out);
        }
    }
}

fn find_facet_node<'a>(nodes: &'a [FacetNode<'a>], id: &str) -> Option<&'a FacetNode<'a>> {
    for node in nodes {
        if node.id == id {
            return Some(node);
        }
        if let Some(found) = find_facet_node(&node.children, id) {
            return Some(found);
        }
    }
    None
}

fn find_facet_parent_id(nodes: &[FacetNode<'_>], target_id: &str) -> Option<String> {
    for node in nodes {
        for child in &node.children {
            if child.id == target_id {
                return Some(node.id.clone());
            }
        }
        if let Some(found) = find_facet_parent_id(&node.children, target_id) {
            return Some(found);
        }
    }
    None
}

fn clamp_monotonic_timers(old: &CacheRow, new: &mut CacheRow) {
    let age_reset = match (old.age_ms, new.age_ms) {
        (Some(old_age), Some(new_age)) => new_age.saturating_add(1_500) < old_age,
        _ => false,
    };
    let refreshed = new.value != old.value
        || new.failure != old.failure
        || new.polls_elapsed != old.polls_elapsed
        || age_reset;
    if refreshed {
        return;
    }
    if let (Some(old_age), Some(new_age)) = (old.age_ms, new.age_ms.as_mut()) {
        *new_age = (*new_age).max(old_age);
    }
    if let (Some(old_poll), Some(new_poll)) =
        (old.next_poll_in_secs, new.next_poll_in_secs.as_mut())
        && *new_poll > old_poll
        && new_poll.saturating_sub(old_poll) <= 1
    {
        *new_poll = old_poll;
    }
}

fn canonical_chain(dir: &str) -> Vec<Option<String>> {
    let canonical = std::fs::canonicalize(dir)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| dir.to_string());
    address_chain(&canonical)
}

fn walk_json_string(value: &serde_json::Value, segs: &[String]) -> Option<String> {
    let mut cur = value;
    for seg in segs {
        cur = cur.get(seg.as_str())?;
    }
    cur.as_str().map(str::to_string)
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

        // j / k / g / G / PgDn / PgUp / Enter / l / h / r on 0 rows must not panic.
        app.select_next();
        app.select_prev();
        app.select_first();
        app.select_last();
        app.page_down(10);
        app.page_up(10);
        assert_eq!(app.toggle_expand_selected(), None);
        assert_eq!(app.expand_selected(), None);
        app.collapse_selected();
        app.collapse_all();
        assert!(app.expanded.is_empty());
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
    fn multi_row_expansion_caches_details_and_refetches_updated_rows_on_snapshot() {
        let mut app = AppState::new();
        let r1 = sample_row("git", Some("/repo"), "branch", 5_000, 55);
        let r2 = sample_row("aws", None, "profile", 10_000, 50);
        let k1 = row_key(&r1);
        let k2 = row_key(&r2);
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
                tier: None,
                cache: None,
            }],
        );
        app.apply_snapshot(Snapshot {
            rows: vec![r1.clone(), r2.clone()],
            layer_stacks,
            now_unix_ms: 1_000_000,
            ..Snapshot::default()
        });

        // Default sort: aws is index 0, git is index 1.
        // Expand aws (index 0) with expand_selected(), navigate past its sub-rows
        // (Stats, Cache — no redundant Value on short scalar "val") to git (index 1),
        // then expand git with toggle_expand_selected().
        let cmd2 = app.expand_selected();
        assert!(matches!(cmd2, Some(WorkerCmd::FetchDetail { ref key, .. }) if key == &k2));
        // Calling expand_selected again on an already-expanded row is a no-op.
        assert_eq!(app.expand_selected(), None);

        app.select_next();
        assert_eq!(app.selected_sub, Some(SubRowId::Stats));
        assert_eq!(app.selected_row().map(row_key), Some(k2.clone()));
        app.select_next();
        assert_eq!(app.selected_sub, Some(SubRowId::Cache));
        app.select_next();
        assert_eq!(app.selected_sub, None);
        assert_eq!(app.selected_row().map(row_key), Some(k1.clone()));
        let cmd1 = app.toggle_expand_selected();
        assert!(matches!(cmd1, Some(WorkerCmd::FetchDetail { ref key, .. }) if key == &k1));
        assert!(app.is_expanded(&k1));
        assert!(app.is_expanded(&k2));
        assert_eq!(app.layers_for(&r1).map(<[LayerRecord]>::len), Some(1));
        assert!(app.detail_for(&k1).is_some_and(|d| d.loading));

        // Deliver Detail for both expanded rows.
        app.handle_worker_msg(WorkerMsg::Detail(DetailData {
            key: k1.clone(),
            stats: Some(json!({ "run_ms": 10 })),
            loading: false,
            ..DetailData::default()
        }));
        app.handle_worker_msg(WorkerMsg::Detail(DetailData {
            key: k2.clone(),
            stats: Some(json!({ "run_ms": 20 })),
            loading: false,
            ..DetailData::default()
        }));
        assert_eq!(
            app.detail_for(&k1).and_then(|d| d.stats.as_ref()),
            Some(&json!({ "run_ms": 10 }))
        );
        assert_eq!(
            app.detail_for(&k2).and_then(|d| d.stats.as_ref()),
            Some(&json!({ "run_ms": 20 }))
        );

        // Live snapshot updates only r1's value -> only k1 should be refetched.
        let mut r1_updated = r1.clone();
        r1_updated.value = json!("new-branch");
        let cmds = app.handle_worker_msg(WorkerMsg::Snapshot(Snapshot {
            rows: vec![r1_updated, r2.clone()],
            now_unix_ms: 1_005_000,
            ..Snapshot::default()
        }));
        assert_eq!(cmds.len(), 1);
        assert!(matches!(&cmds[0], WorkerCmd::FetchDetail { key, .. } if key == &k1));

        // Collapse selected (k1) leaves k2 expanded.
        app.collapse_selected();
        assert!(!app.is_expanded(&k1));
        assert!(app.is_expanded(&k2));

        // Detail arriving for a collapsed row is ignored.
        app.handle_worker_msg(WorkerMsg::Detail(DetailData {
            key: k1.clone(),
            stats: Some(json!({ "run_ms": 999 })),
            loading: false,
            ..DetailData::default()
        }));
        assert_eq!(
            app.detail_for(&k1).and_then(|d| d.stats.as_ref()),
            Some(&json!({ "run_ms": 10 }))
        );

        // Collapse all clears remaining expanded rows.
        app.collapse_all();
        assert!(app.expanded.is_empty());
    }

    #[test]
    fn reconnect_to_protocol_2_2_clears_rendered_rows_and_pending_rendered() {
        let mut app = AppState::new();
        let rendered_row = CacheRow {
            provider: "prompt".into(),
            path: Some("/repo".into()),
            source: "product".into(),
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

    #[test]
    fn subrow_navigation_parent_actions_template_lookup_and_level2_meta_collapse_work() {
        let mut app = AppState::new();
        let tpl = CacheRow {
            provider: "showcase:template".into(),
            path: Some("/ws".into()),
            source: "config(~/c.toml)".into(),
            field: "badge".into(),
            value: json!("{{ comb.git.branch }}"),
            ..CacheRow::default()
        };
        let prod = CacheRow {
            provider: "showcase".into(),
            path: Some("/ws/app".into()),
            source: "product".into(),
            field: "badge".into(),
            value: json!("main"),
            kind: Some(RowKind::Rendered),
            ..CacheRow::default()
        };
        let other = sample_row("zed", Some("/ws/app"), "flag", 1_000, 10);
        let prod_key = row_key(&prod);

        app.daemon_rows = vec![tpl, other];
        app.rendered_rows = vec![prod.clone()];
        app.rebuild_view();

        assert_eq!(
            app.template_expr_for(&prod),
            Some(("{{ comb.git.branch }}".into(), Some("/ws".into())))
        );

        let _ = app.expand_selected();
        app.handle_worker_msg(WorkerMsg::Detail(DetailData {
            key: prod_key.clone(),
            cache: Some(json!({ "decay": 0 })),
            history: vec![HistoryEntry {
                at: 1_700_000_000_000,
                value: json!("main"),
            }],
            loading: false,
            ..DetailData::default()
        }));

        // Navigate: parent -> Facet("template") -> Stats -> History
        app.select_next();
        assert_eq!(app.selected_sub, Some(SubRowId::Facet("template".into())));
        app.select_next();
        assert_eq!(app.selected_sub, Some(SubRowId::Stats));
        app.select_next();
        assert_eq!(app.selected_sub, Some(SubRowId::History));
        // Parent actions still target parent row while cursor is on a sub-row.
        assert_eq!(
            app.request_refresh_selected(),
            Some(WorkerCmd::RefreshRow {
                key: "showcase.badge".into(),
                path: Some("/ws/app".into()),
            })
        );
        // Toggle Level-2 inline expansion for History.
        assert!(app.toggle_meta_selected());
        assert!(app.is_meta_expanded(&prod_key, &SubRowId::History));
        // First collapse_selected collapses only the Level-2 meta node.
        app.collapse_selected();
        assert!(!app.is_meta_expanded(&prod_key, &SubRowId::History));
        assert!(app.is_expanded(&prod_key));
        assert_eq!(app.selected_sub, Some(SubRowId::History));
        // Second collapse_selected collapses the parent row and moves cursor to parent.
        app.collapse_selected();
        assert!(!app.is_expanded(&prod_key));
        assert_eq!(app.selected_sub, None);
        assert_eq!(app.selected_row().map(row_key), Some(prod_key.clone()));

        // Re-expand parent + meta, then collapse_all clears both.
        app.last_value_width = 10; // make `{{ comb.git.branch }}` truncated so :template is expandable
        let _ = app.expand_selected();
        app.select_next(); // Facet("template")
        assert!(app.expand_meta_selected());
        assert!(app.is_meta_expanded(&prod_key, &SubRowId::Facet("template".into())));
        app.collapse_all();
        assert!(app.expanded.is_empty());
        assert!(app.expanded_meta.is_empty());
        assert_eq!(app.selected_sub, None);
    }

    #[test]
    fn apply_snapshot_clamps_monotonic_timers_until_real_refresh() {
        let mut app = AppState::new();
        app.apply_snapshot(Snapshot {
            rows: vec![sample_row("git", Some("/repo"), "branch", 5_000, 11)],
            now_unix_ms: 1_000_000,
            ..Snapshot::default()
        });

        // Local 1s tick advances age_ms to 6_000 and decrements next_poll_in_secs to 10.
        app.tick_local(1_000);
        assert_eq!(app.rows[0].age_ms, Some(6_000));
        assert_eq!(app.rows[0].next_poll_in_secs, Some(10));

        // Unrelated snapshot arrives with stale age_ms (5_400) and stale integer-second
        // next_poll_in_secs (11) — must NOT backtrack either field.
        app.apply_snapshot(Snapshot {
            rows: vec![sample_row("git", Some("/repo"), "branch", 5_400, 11)],
            now_unix_ms: 1_001_000,
            ..Snapshot::default()
        });
        assert_eq!(app.rows[0].age_ms, Some(6_000));
        assert_eq!(app.rows[0].next_poll_in_secs, Some(10));

        // Tick down to 0s countdown, then real poll reset (age_ms -> 0, next_poll_in_secs -> 15)
        // updates immediately.
        app.tick_local(10_000);
        assert_eq!(app.rows[0].next_poll_in_secs, Some(0));
        assert_eq!(app.rows[0].age_ms, Some(16_000));

        app.apply_snapshot(Snapshot {
            rows: vec![sample_row("git", Some("/repo"), "branch", 0, 15)],
            now_unix_ms: 1_011_000,
            ..Snapshot::default()
        });
        assert_eq!(app.rows[0].age_ms, Some(0));
        assert_eq!(app.rows[0].next_poll_in_secs, Some(15));
    }

    #[test]
    fn independent_scroll_moves_viewport_without_changing_selection() {
        let mut app = AppState::new();
        let rows: Vec<CacheRow> = (0..10)
            .map(|i| sample_row(&format!("p{i:02}"), None, "val", 1_000, 10))
            .collect();
        app.apply_snapshot(Snapshot {
            rows,
            ..Snapshot::default()
        });
        app.viewport_height = 4;
        app.rendered_visual_rows = (0..10)
            .map(|vis_idx| RenderedRow {
                vis_idx,
                sub: None,
                is_child: false,
            })
            .collect();

        assert_eq!(app.selected, 0);
        assert_eq!(app.scroll_offset, 0);

        app.scroll_view_down(2);
        assert_eq!(app.scroll_offset, 2);
        assert_eq!(app.selected, 0);
        assert!(!app.pending_scroll_to_selected);

        app.scroll_view_down(100);
        assert_eq!(app.scroll_offset, 6);
        assert_eq!(app.selected, 0);

        app.scroll_view_up(3);
        assert_eq!(app.scroll_offset, 3);
        assert_eq!(app.selected, 0);
    }

    #[test]
    fn subrows_omit_short_scalars_and_expand_sets_reveal_and_down_scrolls_trailing_children() {
        let mut app = AppState::new();
        let short = sample_row("aws", None, "profile", 1_000, 10);
        let mut null_row = sample_row("git", None, "tag", 1_000, 10);
        null_row.value = json!(null);
        let mut long_row = sample_row("zed", None, "summary", 1_000, 10);
        long_row.value = json!("this-is-a-very-long-value-that-exceeds-the-value-column");
        app.all = true;
        app.apply_snapshot(Snapshot {
            rows: vec![short.clone(), null_row.clone(), long_row.clone()],
            ..Snapshot::default()
        });

        // Short scalar and null rows omit redundant SubRowId::Value; truncated row without layers includes it.
        assert!(!app.subrows_for(&short).contains(&SubRowId::Value));
        assert!(!app.subrows_for(&null_row).contains(&SubRowId::Value));
        assert!(app.subrows_for(&long_row).contains(&SubRowId::Value));

        // Expanding a parent row sets pending_reveal_expanded.
        assert!(!app.pending_reveal_expanded);
        let _ = app.expand_selected();
        assert!(app.pending_reveal_expanded);
        app.pending_reveal_expanded = false;

        // Expanding a Level-2 meta node sets pending_reveal_expanded; collapsing clears it.
        app.select_next(); // Stats
        assert!(!app.pending_reveal_expanded);
        assert!(app.toggle_meta_selected());
        assert!(app.pending_reveal_expanded);
        assert!(app.toggle_meta_selected());
        assert!(!app.pending_reveal_expanded);
        assert!(app.expand_meta_selected());
        assert!(app.pending_reveal_expanded);

        // Select the last selectable row and simulate trailing non-selectable Level-2 children
        // extending 2 lines below the viewport.
        app.select_last();
        app.viewport_height = 4;
        app.rendered_visual_rows = (0..6)
            .map(|i| RenderedRow {
                vis_idx: 1,
                sub: (i > 0).then_some(SubRowId::Value),
                is_child: i >= 2,
            })
            .collect();
        app.scroll_offset = 0;

        app.select_next();
        assert_eq!(app.scroll_offset, 1);
        assert!(!app.pending_scroll_to_selected);
        app.select_next();
        assert_eq!(app.scroll_offset, 2);
        // Clamps at max_scroll (6 - 4 = 2).
        app.select_next();
        assert_eq!(app.scroll_offset, 2);
    }

    #[test]
    fn optional_column_defaults_toggle_and_reset_work() {
        let mut app = AppState::new();
        assert!(app.col_overrides.is_empty());
        assert_eq!(app.time_mode, TimeMode::Smart);

        // Wide defaults: PATH, SOURCE, CYCLE on; AGE, POLL, TTL, RUN off.
        assert!(app.is_col_visible(OptionalCol::Path, true));
        assert!(app.is_col_visible(OptionalCol::Source, true));
        assert!(app.is_col_visible(OptionalCol::Cycle, true));
        assert!(!app.is_col_visible(OptionalCol::Age, true));
        assert!(!app.is_col_visible(OptionalCol::Poll, true));
        assert!(!app.is_col_visible(OptionalCol::Ttl, true));
        assert!(!app.is_col_visible(OptionalCol::Run, true));

        // Narrow defaults: only CYCLE on.
        assert!(!app.is_col_visible(OptionalCol::Path, false));
        assert!(!app.is_col_visible(OptionalCol::Source, false));
        assert!(app.is_col_visible(OptionalCol::Cycle, false));
        assert!(!app.is_col_visible(OptionalCol::Run, false));

        // Toggle overrides persist across wide/narrow checks (including RUN).
        app.last_table_wide = true;
        app.toggle_col(OptionalCol::Run);
        assert!(app.is_col_visible(OptionalCol::Run, true));
        assert!(app.is_col_visible(OptionalCol::Run, false));
        app.toggle_col(OptionalCol::Age);
        assert!(app.is_col_visible(OptionalCol::Age, true));
        assert!(app.is_col_visible(OptionalCol::Age, false));
        app.toggle_col(OptionalCol::Source);
        assert!(!app.is_col_visible(OptionalCol::Source, true));

        // Cursor wraps cleanly up and down.
        app.columns_cursor = 0;
        app.columns_move_up();
        assert_eq!(app.columns_cursor, OptionalCol::ALL.len() - 1);
        app.columns_move_down();
        assert_eq!(app.columns_cursor, 0);

        // Reset restores smart defaults.
        app.reset_cols();
        assert!(app.col_overrides.is_empty());
        assert!(!app.is_col_visible(OptionalCol::Age, true));
        assert!(!app.is_col_visible(OptionalCol::Run, true));
        assert!(app.is_col_visible(OptionalCol::Source, true));

        // TimeMode toggle cycles Smart <-> Seconds.
        app.toggle_time_mode();
        assert_eq!(app.time_mode, TimeMode::Seconds);
        app.toggle_time_mode();
        assert_eq!(app.time_mode, TimeMode::Smart);
    }

    #[test]
    fn apply_snapshot_live_reskins_palette_from_self_provider_rows() {
        use crate::rows::flatten_rows;
        use crate::theme::{ColorDepth, TermBg};
        use ratatui::style::Color;

        let mut app = AppState::new();
        app.set_theme_config(
            TerminalCaps {
                depth: ColorDepth::TrueColor,
                light_bg: false,
                osc_rgb: None,
                mono: false,
            },
            None,
        );

        let raw_themes = CacheRow {
            provider: "_".into(),
            field: "themes".into(),
            value: json!({
                "monokai": {
                    "meta": { "name": "monokai", "appearance": "dark" },
                    "fg": { "accent": "#66d9ef", "active": "#a6e22e", "error": "#f92672" },
                    "surface": { "header": "#1e1f1c" }
                },
                "latte": {
                    "meta": { "name": "latte", "appearance": "light" },
                    "fg": { "accent": "#1e66f5", "active": "#40a02b", "error": "#d20f39" },
                    "surface": { "header": "#e6e9ef" }
                }
            }),
            ..CacheRow::default()
        };
        let git_row = sample_row("git", Some("/repo"), "branch", 1_000, 30);

        // Snapshot 1: flattened (depth 0, matching worker.rs) with _.theme = "monokai"
        let mut snap1_rows = flatten_rows(vec![raw_themes.clone()], 0);
        snap1_rows.push(CacheRow {
            provider: "_".into(),
            field: "theme".into(),
            value: json!("monokai"),
            ..CacheRow::default()
        });
        snap1_rows.push(git_row.clone());

        app.apply_snapshot(Snapshot {
            rows: snap1_rows,
            ..Snapshot::default()
        });
        // `_` rows are hidden from visible table by default, yet palette is live-skinned!
        assert_eq!(app.visible.len(), 1);
        assert_eq!(app.rows[app.visible[0]].provider, "git");
        assert_eq!(app.palette.bg, TermBg::Dark);
        assert_eq!(app.palette.accent().fg, Some(Color::Rgb(0x66, 0xd9, 0xef)));
        assert_eq!(app.palette.header_bg, Some(Color::Rgb(0x1e, 0x1f, 0x1c)));

        // Snapshot 2: daemon _.theme switches live to "latte"
        let mut snap2_rows = flatten_rows(vec![raw_themes], 0);
        snap2_rows.push(CacheRow {
            provider: "_".into(),
            field: "theme".into(),
            value: json!("latte"),
            ..CacheRow::default()
        });
        snap2_rows.push(git_row);

        app.apply_snapshot(Snapshot {
            rows: snap2_rows,
            ..Snapshot::default()
        });
        assert_eq!(app.palette.bg, TermBg::Light);
        assert_eq!(app.palette.accent().fg, Some(Color::Rgb(0x1e, 0x66, 0xf5)));
        assert_eq!(app.palette.header_bg, Some(Color::Rgb(0xe6, 0xe9, 0xef)));

        // Snapshot 3: explicit CLI override pins "dark" even when daemon says "latte"
        app.theme_override = Some(ThemeMode::Dark);
        app.refresh_palette();
        assert_eq!(app.palette.bg, TermBg::Dark);
        assert_eq!(app.palette.accent().fg, Some(Color::Cyan));
    }
}
