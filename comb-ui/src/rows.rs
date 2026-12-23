//! `CacheRow` flattening, filtering, sorting, shadowing, and cell formatting.
//!
//! Mirrors `comb status`'s mental model (default filters, `key=val`/`key!=val`
//! predicates, sorting, and lifecycle/duration formatting) without depending on
//! the root `beachcomber` daemon crate.

use libbeachcomber::path::Home;
use libbeachcomber::protocol::{CacheRow, RowKind};
use libbeachcomber::{render, term};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::str::FromStr;

use unicode_width::UnicodeWidthStr;

/// One record in the layer stack returned by `Session::layers`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayerRecord {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facet: Option<String>,
    pub path: Option<String>,
    pub value: serde_json::Value,
    pub age_ms: u128,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub answered: bool,
    /// Config tier owning this record when ditties are installed
    /// (e.g. `"project"`, `"user"`, `"ditty(cove/alpha)"`, `"default"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    /// Per-layer cache metadata (`age_ms`, `source`, `executing`, `poll`,
    /// `watch`, `decay`, `hash`, etc.) when this layer carries cache state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache: Option<serde_json::Value>,
}

/// Strip ANSI escape sequences and flatten newlines/tabs/control chars without truncating.
pub fn sanitize_plain(s: &str) -> String {
    let stripped = term::strip_escapes(s);
    let mut cleaned = String::with_capacity(stripped.len());
    let mut chars = stripped.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                cleaned.push(' ');
            }
            '\n' | '\t' => cleaned.push(' '),
            c if c.is_control() => {}
            c => cleaned.push(c),
        }
    }
    cleaned
}

/// Display mode for nested facets (`:template:*`, `:config:*`, etc.).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FacetMode {
    /// Group multi-segment facets into a nested tree (e.g. `:template` -> `:put`, `:config`).
    #[default]
    Nested,
    /// Show every layer flat at Level 1 with its full colon-separated facet name.
    Flat,
}

impl FacetMode {
    pub fn toggle(self) -> Self {
        match self {
            FacetMode::Nested => FacetMode::Flat,
            FacetMode::Flat => FacetMode::Nested,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            FacetMode::Nested => "tree",
            FacetMode::Flat => "flat",
        }
    }
}

/// Canonical colon-separated facet segments for a [`LayerRecord`], e.g.:
/// - `put` -> `["put"]`
/// - `config(...)` with `tier: Some("user")` -> `["config", "user"]`
/// - `config(...)` with `tier: Some("ditty(cove/a)")` -> `["config", "ditty"]`
/// - `put` with `facet: Some("template")` -> `["template", "put"]`
/// - `memo` with `facet: Some("memo")` -> `["memo"]`
pub fn layer_facet_path(layer: &LayerRecord) -> Vec<String> {
    let mut segs = Vec::new();
    if let Some(facet) = layer.facet.as_deref() {
        for part in facet.split(':').filter(|s| !s.is_empty()) {
            segs.push(part.to_string());
        }
    }
    match layer.label.as_str() {
        "memo" => {
            if segs.first().map(String::as_str) != Some("memo") {
                segs.push("memo".to_string());
            }
        }
        "put" => segs.push("put".to_string()),
        "persist" => segs.push("persist".to_string()),
        s if s.starts_with("source(") => segs.push("source".to_string()),
        s if s.starts_with("computed(") => segs.push("eval".to_string()),
        s if s.starts_with("config(") => {
            segs.push("config".to_string());
            match layer.tier.as_deref() {
                Some("project") => segs.push("project".to_string()),
                Some("user") => segs.push("user".to_string()),
                Some("default") => segs.push("default".to_string()),
                Some(t) if t.starts_with("ditty(") => segs.push("ditty".to_string()),
                _ => {}
            }
        }
        other => {
            let clean = sanitize_plain(other);
            for part in clean.split(':').filter(|s| !s.is_empty()) {
                segs.push(part.to_string());
            }
        }
    }
    if segs.is_empty() {
        segs.push("layer".to_string());
    }
    segs
}

/// Full colon-prefixed facet name for a [`LayerRecord`] (e.g. `:template:put`, `:config:user`).
pub fn layer_facet_label(layer: &LayerRecord) -> String {
    format!(":{}", layer_facet_path(layer).join(":"))
}

/// One node in the recursive facet tree built from a key's [`LayerRecord`] stack.
#[derive(Debug, Clone)]
pub struct FacetNode<'a> {
    /// Stable node identifier within its parent row (e.g. `"template"`, `"template/put#0"`).
    pub id: String,
    /// Display label in the `KEY` column (e.g. `":template"`, `":put"`, `":config:user"`).
    pub label: String,
    /// Top-level facet name for color styling (e.g. `"template"` -> magenta).
    pub root_facet: String,
    /// Winning layer for this node (first `answered`, else first in precedence order).
    pub winner: &'a LayerRecord,
    /// Whether any layer in this node's subtree answered the query.
    pub answered: bool,
    /// Nested child facet nodes (empty for leaf layers or in [`FacetMode::Flat`]).
    pub children: Vec<FacetNode<'a>>,
    /// Present when this node is a synthetic `:cache` subfacet node carrying
    /// the owning layer's cache metadata JSON object.
    pub cache_meta: Option<&'a serde_json::Value>,
}

impl<'a> FacetNode<'a> {
    /// Whether this node can be expanded inline (it is a `:cache` node, has
    /// nested facet children, or its winning layer's `SOURCE` or `VALUE` is
    /// truncated/multiline/JSON).
    pub fn is_expandable(&self, source_w: usize, value_w: usize) -> bool {
        self.cache_meta.is_some()
            || !self.children.is_empty()
            || layer_is_expandable(self.winner, source_w, value_w)
    }
}

fn cache_child_node<'a>(
    parent_id: &str,
    root_facet: &str,
    layer: &'a LayerRecord,
) -> Option<FacetNode<'a>> {
    let cache_val = layer.cache.as_ref()?;
    Some(FacetNode {
        id: format!("{parent_id}/cache"),
        label: ":cache".to_string(),
        root_facet: root_facet.to_string(),
        winner: layer,
        answered: false,
        children: Vec::new(),
        cache_meta: Some(cache_val),
    })
}

/// Build the facet tree for `layers` in `mode` (`Nested` or `Flat`).
///
/// Works uniformly for all nested facets (`:template:*`, `:config:*`, `:memo`,
/// `:put`, `:persist`, `:source`, etc.) with zero facet-specific special cases.
/// When a layer carries per-layer `cache` metadata, attaches `:cache` as a
/// child of that layer in [`FacetMode::Nested`] or as `:<facet>:cache` in
/// [`FacetMode::Flat`].
pub fn build_facet_tree<'a>(layers: &'a [LayerRecord], mode: FacetMode) -> Vec<FacetNode<'a>> {
    if layers.is_empty() {
        return Vec::new();
    }
    let items: Vec<(Vec<String>, &'a LayerRecord)> =
        layers.iter().map(|l| (layer_facet_path(l), l)).collect();

    match mode {
        FacetMode::Flat => {
            let mut out = Vec::with_capacity(items.len());
            for (idx, (path, layer)) in items.into_iter().enumerate() {
                let root_facet = path.first().cloned().unwrap_or_default();
                let label = format!(":{}", path.join(":"));
                let id = format!("{}#{idx}", path.join("/"));
                out.push(FacetNode {
                    id: id.clone(),
                    label: label.clone(),
                    root_facet: root_facet.clone(),
                    winner: layer,
                    answered: layer.answered,
                    children: Vec::new(),
                    cache_meta: None,
                });
                if let Some(cache_val) = layer.cache.as_ref() {
                    out.push(FacetNode {
                        id: format!("{id}/cache"),
                        label: format!("{label}:cache"),
                        root_facet,
                        winner: layer,
                        answered: false,
                        children: Vec::new(),
                        cache_meta: Some(cache_val),
                    });
                }
            }
            out
        }
        FacetMode::Nested => build_nested_nodes(&items, "", None),
    }
}

type PathLayer<'a> = (Vec<String>, &'a LayerRecord);

fn build_nested_nodes<'a>(
    items: &[PathLayer<'a>],
    id_prefix: &str,
    root_override: Option<&str>,
) -> Vec<FacetNode<'a>> {
    // Group by first segment while preserving first-seen precedence order.
    let mut group_order: Vec<String> = Vec::new();
    let mut groups: Vec<(String, Vec<PathLayer<'a>>)> = Vec::new();

    for (path, layer) in items {
        let head = path.first().cloned().unwrap_or_else(|| "layer".to_string());
        let tail = if path.len() > 1 {
            path[1..].to_vec()
        } else {
            Vec::new()
        };
        if let Some(pos) = group_order.iter().position(|h| h == &head) {
            groups[pos].1.push((tail, *layer));
        } else {
            group_order.push(head.clone());
            groups.push((head, vec![(tail, *layer)]));
        }
    }

    let mut out = Vec::with_capacity(groups.len());
    for (head, group) in groups {
        let node_id = if id_prefix.is_empty() {
            head.clone()
        } else {
            format!("{id_prefix}/{head}")
        };
        let root_facet = root_override.unwrap_or(&head).to_string();
        let answered = group.iter().any(|(_, l)| l.answered);
        let winner = group
            .iter()
            .find(|(_, l)| l.answered)
            .map(|(_, l)| *l)
            .unwrap_or_else(|| group[0].1);

        if group.len() == 1 {
            // Single-layer group: collapse any trailing single-child path chain
            // so we don't wrap a single leaf in redundant 1-child folders,
            // while attaching its `:cache` subfacet if present.
            let children = cache_child_node(&node_id, &root_facet, winner)
                .into_iter()
                .collect();
            out.push(FacetNode {
                id: node_id,
                label: format!(":{head}"),
                root_facet,
                winner,
                answered,
                children,
                cache_meta: None,
            });
            continue;
        }

        // Multiple layers share `head`: if all tails are empty (e.g. multiple
        // paths for `:put` or multiple `:config` files with no tier), emit each
        // layer directly as a child; otherwise recurse on the remaining segments.
        let any_tail = group.iter().any(|(tail, _)| !tail.is_empty());
        let children = if any_tail {
            let normalized: Vec<(Vec<String>, &'a LayerRecord)> = group
                .into_iter()
                .map(|(tail, layer)| {
                    if tail.is_empty() {
                        (vec![head.clone()], layer)
                    } else {
                        (tail, layer)
                    }
                })
                .collect();
            build_nested_nodes(&normalized, &node_id, Some(&root_facet))
        } else {
            group
                .into_iter()
                .enumerate()
                .map(|(idx, (_, layer))| {
                    let child_id = format!("{node_id}#{idx}");
                    let children = cache_child_node(&child_id, &root_facet, layer)
                        .into_iter()
                        .collect();
                    FacetNode {
                        id: child_id,
                        label: format!(":{head}"),
                        root_facet: root_facet.clone(),
                        winner: layer,
                        answered: layer.answered,
                        children,
                        cache_meta: None,
                    }
                })
                .collect()
        };

        out.push(FacetNode {
            id: node_id,
            label: format!(":{head}"),
            root_facet,
            winner,
            answered,
            children,
            cache_meta: None,
        });
    }
    out
}

/// Whether a layer's `SOURCE` label is wider than `source_w`.
pub fn layer_source_truncated(layer: &LayerRecord, source_w: usize) -> bool {
    source_w > 0 && UnicodeWidthStr::width(sanitize_plain(&layer.label).as_str()) > source_w
}

/// Whether a layer row should be expandable (its `SOURCE` is truncated, or its
/// `VALUE` is truncated, multiline, or a non-empty JSON object/array).
pub fn layer_is_expandable(layer: &LayerRecord, source_w: usize, value_w: usize) -> bool {
    if layer_source_truncated(layer, source_w) {
        return true;
    }
    let val_raw = render::csv_cell(Some(&layer.value));
    needs_expanded_value(&layer.value, &val_raw, value_w)
}

/// Sort column for the main table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum SortCol {
    #[default]
    Default,
    Provider,
    Path,
    Field,
    Source,
    Value,
    Age,
    Lifecycle,
    #[value(name = "poll_interval")]
    PollInterval,
    Run,
}

impl SortCol {
    pub const ALL: [SortCol; 10] = [
        SortCol::Default,
        SortCol::Provider,
        SortCol::Path,
        SortCol::Field,
        SortCol::Source,
        SortCol::Value,
        SortCol::Age,
        SortCol::Lifecycle,
        SortCol::PollInterval,
        SortCol::Run,
    ];

    pub fn name(self) -> &'static str {
        match self {
            SortCol::Default => "default",
            SortCol::Provider => "provider",
            SortCol::Path => "path",
            SortCol::Field => "field",
            SortCol::Source => "source",
            SortCol::Value => "value",
            SortCol::Age => "age",
            SortCol::Lifecycle => "lifecycle",
            SortCol::PollInterval => "poll_interval",
            SortCol::Run => "run",
        }
    }

    pub fn next(self) -> SortCol {
        let idx = Self::ALL.iter().position(|&c| c == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }
}

impl FromStr for SortCol {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|c| c.name() == s)
            .ok_or_else(|| format!("invalid sort column: {s}"))
    }
}

/// A row's provider without its facet: `aws` for `aws:template`.
pub fn row_base(provider: &str) -> &str {
    provider.split_once(':').map_or(provider, |(base, _)| base)
}

/// A row's facet: `template` for `aws:template`, `None` for `aws`.
pub fn row_facet(provider: &str) -> Option<&str> {
    provider.split_once(':').map(|(_, facet)| facet)
}

/// Displayed value for a row, or `failure.last_error` for a failing Source
/// with nothing stored. `None` is absent.
pub fn shown_value(row: &CacheRow) -> Option<String> {
    if row.value.is_null() {
        return row.failure.as_ref().and_then(|f| f.last_error.clone());
    }
    Some(render::csv_cell(Some(&row.value)))
}

/// Displayed path: `~` for the global entry (`None`), home-compacted otherwise.
pub fn shown_path(path: Option<&str>, home: &Home) -> String {
    path.map_or_else(|| "~".to_string(), |p| home.compact(p))
}

/// Whether a row's value should emit an inline expanded `value` section
/// (non-empty object/array, multiline string, or string wider than `value_w`).
pub fn needs_expanded_value(value: &serde_json::Value, val_raw: &str, value_w: usize) -> bool {
    match value {
        serde_json::Value::Object(map) => !map.is_empty(),
        serde_json::Value::Array(items) => !items.is_empty(),
        _ => {
            UnicodeWidthStr::width(val_raw) > value_w
                || value.as_str().is_some_and(|s| s.contains('\n'))
        }
    }
}

/// Expand object-valued rows into one child row per key, recursively, up to
/// `depth` field-name segments (`1` = unexpanded, `0` = unlimited).
/// Arrays and empty objects are left intact.
pub fn flatten_rows(rows: Vec<CacheRow>, depth: usize) -> Vec<CacheRow> {
    if depth == 1 {
        return rows;
    }
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        push_flattened(&mut out, row, depth, 1);
    }
    out
}

fn push_flattened(out: &mut Vec<CacheRow>, row: CacheRow, depth: usize, level: usize) {
    let expandable = matches!(&row.value, serde_json::Value::Object(m) if !m.is_empty());
    if !expandable || (depth != 0 && level >= depth) {
        out.push(row);
        return;
    }
    let serde_json::Value::Object(map) = &row.value else {
        unreachable!("guarded by `expandable` above")
    };
    for (key, child_value) in map {
        let child = CacheRow {
            field: libbeachcomber::key::push(&row.field, key),
            value: child_value.clone(),
            ..row.clone()
        };
        push_flattened(out, child, depth, level + 1);
    }
}

/// Default filter predicates applied when `all` is false and the user has not
/// explicitly named that key.
const DEFAULT_FILTERS: [&str; 2] = ["facet=-", "value!=-"];

enum Matcher {
    Predicate {
        key: &'static str,
        predicate: Predicate,
        negate: bool,
    },
    Substring {
        needle_lower: String,
        negate: bool,
    },
}

enum Predicate {
    Provider(String),
    Facet(Option<String>),
    Path(String),
    Field(String),
    Source(String),
    Value(Option<String>),
    LifecycleDecay(u8),
    LifecycleOnce,
    LifecycleStatic,
    LifecycleRendered,
    LifecycleTransient,
}

fn split_filter(s: &str) -> Option<(&str, bool, &str)> {
    let eq = s.find('=')?;
    let (key, negate) = match s[..eq].strip_suffix('!') {
        Some(key) => (key, true),
        None => (&s[..eq], false),
    };
    Some((key, negate, &s[eq + 1..]))
}

fn parse_predicate(s: &str) -> Option<(&'static str, Predicate, bool)> {
    let (k, negate, v) = split_filter(s)?;
    let dash = |v: &str| (v != "-").then(|| v.to_string());
    let (key, predicate) = match k {
        "provider" => ("provider", Predicate::Provider(v.to_string())),
        "facet" => ("facet", Predicate::Facet(dash(v))),
        "path" if v == "-" => return None,
        "path" => ("path", Predicate::Path(v.to_string())),
        "field" => ("field", Predicate::Field(v.to_string())),
        "source" => ("source", Predicate::Source(v.to_string())),
        "value" => ("value", Predicate::Value(dash(v))),
        "lifecycle" => match v {
            "active" => ("lifecycle", Predicate::LifecycleDecay(0)),
            "once" => ("lifecycle", Predicate::LifecycleOnce),
            "static" => ("lifecycle", Predicate::LifecycleStatic),
            "product" | "rendered" => ("lifecycle", Predicate::LifecycleRendered),
            "transient" => ("lifecycle", Predicate::LifecycleTransient),
            other => {
                let n = other.strip_prefix("decay")?.parse::<u8>().ok()?;
                if n >= 1 {
                    ("lifecycle", Predicate::LifecycleDecay(n))
                } else {
                    return None;
                }
            }
        },
        _ => return None,
    };
    Some((key, predicate, negate))
}

fn parse_matcher(token: &str, flip_negate: bool) -> Matcher {
    if let Some((key, predicate, negate)) = parse_predicate(token) {
        Matcher::Predicate {
            key,
            predicate,
            negate: negate ^ flip_negate,
        }
    } else {
        Matcher::Substring {
            needle_lower: token.to_lowercase(),
            negate: flip_negate,
        }
    }
}

impl Matcher {
    fn key(&self) -> Option<&'static str> {
        match self {
            Matcher::Predicate { key, .. } => Some(key),
            Matcher::Substring { .. } => None,
        }
    }

    fn matches(&self, row: &CacheRow, home: &Home) -> bool {
        match self {
            Matcher::Predicate {
                predicate, negate, ..
            } => predicate.matches(row, home) != *negate,
            Matcher::Substring {
                needle_lower,
                negate,
            } => {
                let matched = substring_matches(row, needle_lower, home);
                matched != *negate
            }
        }
    }
}

fn substring_matches(row: &CacheRow, needle_lower: &str, home: &Home) -> bool {
    if row.provider.to_lowercase().contains(needle_lower)
        || row.field.to_lowercase().contains(needle_lower)
        || libbeachcomber::key::join(&row.provider, &row.field)
            .to_lowercase()
            .contains(needle_lower)
        || row.source.to_lowercase().contains(needle_lower)
    {
        return true;
    }
    if let Some(val) = shown_value(row)
        && val.to_lowercase().contains(needle_lower)
    {
        return true;
    }
    if shown_path(row.path.as_deref(), home)
        .to_lowercase()
        .contains(needle_lower)
    {
        return true;
    }
    if let Some(raw_path) = row.path.as_deref()
        && raw_path.to_lowercase().contains(needle_lower)
    {
        return true;
    }
    false
}

impl Predicate {
    fn matches(&self, r: &CacheRow, home: &Home) -> bool {
        match self {
            Predicate::Provider(pat) => simple_glob_match(pat, row_base(&r.provider)),
            Predicate::Facet(None) => row_facet(&r.provider).is_none(),
            Predicate::Facet(Some(pat)) => {
                row_facet(&r.provider).is_some_and(|f| simple_glob_match(pat, f))
            }
            Predicate::Path(pat) => {
                simple_glob_match(pat, &shown_path(r.path.as_deref(), home))
                    || r.path.as_deref().is_some_and(|p| simple_glob_match(pat, p))
            }
            Predicate::Field(pat) => simple_glob_match(pat, &r.field),
            Predicate::Source(pat) => simple_glob_match(pat, &r.source),
            Predicate::Value(None) => shown_value(r).is_none(),
            Predicate::Value(Some(pat)) => {
                shown_value(r).is_some_and(|v| simple_glob_match(pat, &v))
            }
            Predicate::LifecycleDecay(target) => matches!(
                &r.kind,
                Some(RowKind::Lifecycle { decay, .. }) if decay == target
            ),
            Predicate::LifecycleOnce => matches!(&r.kind, Some(RowKind::Once)),
            Predicate::LifecycleStatic => matches!(&r.kind, Some(RowKind::Static)),
            Predicate::LifecycleRendered => matches!(&r.kind, Some(RowKind::Rendered)),
            Predicate::LifecycleTransient => matches!(&r.kind, Some(RowKind::Transient)),
        }
    }
}

/// Anchored glob matcher supporting `*` wildcards in O(P*T) worst-case time.
fn simple_glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let (mut star_p, mut star_t) = (None, 0);

    while ti < t.len() {
        if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_p = Some(pi);
            star_t = ti;
            pi += 1;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Filter `rows` using the live filter bar expression (`expr`), CLI `include` /
/// `exclude` predicates, `all` toggle, and optional `scope_chain`.
///
/// Returns indices into `rows` that pass all active filters, preserving order.
pub fn filter_rows(
    rows: &[CacheRow],
    expr: &str,
    include: &[String],
    exclude: &[String],
    all: bool,
    scope_chain: Option<&[Option<String>]>,
) -> Vec<usize> {
    let mut matchers = Vec::new();

    for inc in include {
        let trimmed = inc.trim();
        if !trimmed.is_empty() {
            matchers.push(parse_matcher(trimmed, false));
        }
    }
    for exc in exclude {
        let trimmed = exc.trim();
        if !trimmed.is_empty() {
            matchers.push(parse_matcher(trimmed, true));
        }
    }
    for token in expr.split_whitespace() {
        matchers.push(parse_matcher(token, false));
    }

    if !all {
        for default in DEFAULT_FILTERS {
            if let Some((key, predicate, negate)) = parse_predicate(default) {
                let named = matchers.iter().any(|m| m.key() == Some(key));
                if !named {
                    matchers.push(Matcher::Predicate {
                        key,
                        predicate,
                        negate,
                    });
                }
            }
        }

        // Hide the built-in `_` self-data provider by default unless `all` is
        // enabled or an active positive filter explicitly targets `provider=_`.
        let targets_self_provider = matchers.iter().any(|m| {
            matches!(
                m,
                Matcher::Predicate {
                    predicate: Predicate::Provider(pat),
                    negate: false,
                    ..
                } if simple_glob_match(pat, "_")
            )
        });
        if !targets_self_provider {
            matchers.push(Matcher::Predicate {
                key: "provider",
                predicate: Predicate::Provider("_".to_string()),
                negate: true,
            });
        }
    }

    let home = Home::from_env();

    rows.iter()
        .enumerate()
        .filter(|(_, row)| {
            if row.shadowed {
                return false;
            }
            if let Some(chain) = scope_chain
                && !chain.iter().any(|p| p == &row.path)
            {
                return false;
            }
            matchers.iter().all(|m| m.matches(row, &home))
        })
        .map(|(i, _)| i)
        .collect()
}

fn lifecycle_rank(r: &CacheRow) -> (u8, u8) {
    match &r.kind {
        Some(RowKind::Lifecycle { decay, depth, .. }) => (0u8, depth.saturating_sub(*decay)),
        Some(RowKind::Once) => (1, 0),
        Some(RowKind::Static) => (2, 0),
        Some(RowKind::Rendered) => (3, 0),
        Some(RowKind::Transient) => (4, 0),
        None => (5, 0),
    }
}

fn cmp_opt_num<T: Ord>(a: Option<T>, b: Option<T>, desc: bool) -> Ordering {
    match (a, b) {
        (Some(x), Some(y)) => {
            if desc {
                y.cmp(&x)
            } else {
                x.cmp(&y)
            }
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// Sort `rows` in-place (stable) by `col`.
///
/// For nullable numeric columns (`age`, `poll_interval`, `run`), `None` always
/// sorts last regardless of `desc`.
pub fn sort_rows(rows: &mut [CacheRow], col: SortCol, desc: bool) {
    let maybe_rev = |ord: Ordering| if desc { ord.reverse() } else { ord };
    rows.sort_by(|a, b| match col {
        SortCol::Default => maybe_rev(
            row_base(&a.provider)
                .cmp(row_base(&b.provider))
                .then_with(|| row_facet(&a.provider).cmp(&row_facet(&b.provider)))
                .then_with(|| a.field.cmp(&b.field))
                .then_with(|| a.path.cmp(&b.path)),
        ),
        SortCol::Provider => maybe_rev(a.provider.cmp(&b.provider)),
        SortCol::Path => maybe_rev(a.path.cmp(&b.path)),
        SortCol::Field => maybe_rev(a.field.cmp(&b.field)),
        SortCol::Source => maybe_rev(a.source.cmp(&b.source)),
        SortCol::Value => maybe_rev(a.value.to_string().cmp(&b.value.to_string())),
        SortCol::Age => cmp_opt_num(a.age_ms, b.age_ms, desc),
        SortCol::Lifecycle => maybe_rev(lifecycle_rank(a).cmp(&lifecycle_rank(b))),
        SortCol::PollInterval => cmp_opt_num(a.poll_interval_secs, b.poll_interval_secs, desc),
        SortCol::Run => cmp_opt_num(a.run_ms, b.run_ms, desc),
    });
}

/// Strip ANSI escape sequences and control characters/newlines, then truncate
/// safely to at most `max_cols` terminal display columns.
pub fn sanitize_cell(s: &str, max_cols: usize, ascii: bool) -> String {
    if max_cols == 0 {
        return String::new();
    }
    let stripped = term::strip_escapes(s);
    let mut cleaned = String::with_capacity(stripped.len());
    let mut chars = stripped.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                cleaned.push(' ');
            }
            '\n' | '\t' => cleaned.push(' '),
            c if c.is_control() => {}
            c => cleaned.push(c),
        }
    }
    let ellipsis = if ascii { "..." } else { "\u{2026}" };
    term::cut(&cleaned, max_cols, ellipsis)
}

const TTL_P_MAX: u64 = 999_999;
const TTL_TOTAL_MAX_SECS: u64 = 8_639_999;
const TTL_SECONDS_MAX: u64 = 999_999;

/// How durations are formatted in the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TimeMode {
    /// Exact seconds below 600s (`0s`..`599s`), single-unit compact (`10m`, `2h`, `3d`) at/above 600s.
    #[default]
    Smart,
    /// Always raw seconds (`0s`, `90s`, `720s`, `3600s`).
    Seconds,
}

impl TimeMode {
    pub fn toggle(self) -> Self {
        match self {
            TimeMode::Smart => TimeMode::Seconds,
            TimeMode::Seconds => TimeMode::Smart,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            TimeMode::Smart => "smart",
            TimeMode::Seconds => "sec",
        }
    }
}

/// Per-frame maximum sub-field widths across all visible rows for tabular
/// alignment inside the `CYCLE` column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CycleWidths {
    /// Max digit count of `next` (left of `/`) across visible lifecycle rows.
    pub rem_digits: usize,
    /// Max digit count of `poll` (right of `/`) across visible lifecycle rows.
    pub int_digits: usize,
    /// Max digit count of remaining rounds (`curr`) across visible lifecycle rows.
    pub rounds_rem_digits: usize,
    /// Max digit count of total rounds (`total`) across visible lifecycle rows.
    pub rounds_tot_digits: usize,
    /// True iff ANY visible lifecycle row has a different unit on `next` vs `poll` (e.g. `45s/10m`).
    pub show_left_unit: bool,
}

impl CycleWidths {
    /// Compute per-frame maximum sub-field widths and shared-unit rule across
    /// all visible rows.
    pub fn from_rows<'a>(rows: impl IntoIterator<Item = &'a CacheRow>, mode: TimeMode) -> Self {
        let mut widths = Self::default();
        for row in rows {
            if row.failure.is_some() {
                continue;
            }
            if matches!(row.kind, Some(RowKind::Lifecycle { .. }))
                && let Some(interval) = row.poll_interval_secs
            {
                let rem_secs = row.next_poll_in_secs.unwrap_or(0).min(TTL_SECONDS_MAX);
                let (rem_num, rem_unit) = split_duration(rem_secs, mode);
                let (int_num, int_unit) = split_duration(interval.min(TTL_P_MAX), mode);
                let rem_len = rem_num.to_string().len();
                let int_len = int_num.to_string().len();
                widths.rem_digits = widths.rem_digits.max(rem_len).max(2);
                widths.int_digits = widths.int_digits.max(int_len).max(2);
                if rem_unit != int_unit {
                    widths.show_left_unit = true;
                }
                if let Some(total) = row.poll_count {
                    let tot = total.min(99);
                    let rem = total.saturating_sub(row.polls_elapsed.unwrap_or(0)).min(99);
                    let tot_len = tot.to_string().len();
                    let rem_len = rem.to_string().len();
                    widths.rounds_tot_digits = widths.rounds_tot_digits.max(tot_len).max(2);
                    widths.rounds_rem_digits =
                        widths.rounds_rem_digits.max(rem_len).max(tot_len).max(2);
                }
            }
        }
        widths
    }
}

/// Split a duration in seconds into `(number, unit_char)` according to `mode`.
pub fn split_duration(secs: u64, mode: TimeMode) -> (u64, char) {
    match mode {
        TimeMode::Seconds => (secs, 's'),
        TimeMode::Smart => {
            if secs < 600 {
                (secs, 's')
            } else if secs < 3_600 {
                (secs / 60, 'm')
            } else if secs < 86_400 {
                (secs / 3_600, 'h')
            } else {
                (secs / 86_400, 'd')
            }
        }
    }
}

/// Format a duration in seconds according to `mode`:
/// - `TimeMode::Smart`: `< 600s` -> exact seconds (`0s`, `2s`, `90s`, `599s`);
///   `>= 600s` -> single-unit compact (`10m`, `45m`, `2h`, `3d`).
/// - `TimeMode::Seconds`: always raw seconds (`0s`, `90s`, `720s`, `3600s`).
pub fn format_duration(secs: u64, mode: TimeMode) -> String {
    let (num, unit) = split_duration(secs, mode);
    format!("{num}{unit}")
}

/// Format an age in milliseconds according to `mode`.
pub fn format_age(ms: u128, mode: TimeMode) -> String {
    let secs = u64::try_from(ms / 1000).unwrap_or(u64::MAX);
    format_duration(secs, mode)
}

/// Format an AGE cell with optional poll-elapsed suffix (`4s×2` / `4sx2`),
/// or `-` when `age_ms` is `None`.
pub fn format_age_with_polls(
    age_ms: Option<u128>,
    polls_elapsed: Option<u32>,
    mode: TimeMode,
    ascii: bool,
) -> String {
    let Some(ms) = age_ms else {
        return "-".to_string();
    };
    let base = format_age(ms, mode);
    let times = if ascii { "x" } else { "\u{00d7}" };
    match polls_elapsed {
        Some(n) => format!("{base}{times}{n}"),
        None => base,
    }
}

fn push_zero_padded_segment(out: &mut Vec<(String, bool)>, value: u64, width: usize) {
    let sig = value.to_string();
    let pad = width.saturating_sub(sig.len());
    if pad > 0 {
        out.push(("0".repeat(pad), true));
    }
    out.push((sig, false));
}

/// Format the unified `CYCLE` cell as `(text, is_dim)` segments so leading
/// zero-padding digits can be rendered with `Modifier::DIM` while significant
/// digits remain at normal brightness.
///
/// Layout:
/// - Active/decaying polled lifecycle row:
///   `<next>[<u1>]/<poll><u2>  <curr>/<total>/<decay>[ <dot>]`
///   (left unit omitted when `widths.show_left_unit == false`, shown on every
///   row when `true` so `/` and units align vertically).
/// - Failing/stopped rows: `⚠ err`, `⚠ stop`, `⚠ #09 → 02s`.
/// - Non-lifecycle rows: `once <age>` or `--- <age>`.
pub fn format_cycle_segments(
    row: &CacheRow,
    now_unix_ms: u64,
    mode: TimeMode,
    widths: CycleWidths,
    ascii: bool,
) -> Vec<(String, bool)> {
    let (star, warn, arrow, dot) = if ascii {
        ("*", "!", "->", "-")
    } else {
        ("\u{2605}", "\u{26a0}", "\u{2192}", "\u{2219}")
    };

    let mut out = Vec::new();

    if let Some(f) = &row.failure {
        if matches!(row.kind, Some(RowKind::Rendered)) {
            out.push((format!("{warn} err"), false));
            return out;
        }
        if f.stopped {
            out.push((format!("{warn} stop"), false));
            return out;
        }
        let count = u64::from(f.consecutive_failures.min(99));
        let retry_secs = match f.suppressed_until_unix_ms {
            Some(until) => until.saturating_sub(now_unix_ms) / 1000,
            None => row.next_poll_in_secs.unwrap_or(0),
        }
        .min(TTL_SECONDS_MAX);
        let (retry_num, retry_unit) = split_duration(retry_secs, mode);
        out.push((format!("{warn} #"), false));
        push_zero_padded_segment(&mut out, count, 2);
        out.push((format!(" {arrow} "), false));
        push_zero_padded_segment(&mut out, retry_num, 2);
        out.push((retry_unit.to_string(), false));
        return out;
    }

    match &row.kind {
        Some(RowKind::Lifecycle {
            decay,
            depth,
            watches_files,
        }) => {
            let decay_ind = if *decay == 0 {
                star.to_string()
            } else {
                depth.saturating_sub(*decay).to_string()
            };
            let watch_ind = if *watches_files && *decay == 0 {
                format!(" {dot}")
            } else {
                String::new()
            };
            if let Some(interval) = row.poll_interval_secs {
                let rem_secs = row.next_poll_in_secs.unwrap_or(0).min(TTL_SECONDS_MAX);
                let (rem_num, rem_unit) = split_duration(rem_secs, mode);
                let (int_num, int_unit) = split_duration(interval.min(TTL_P_MAX), mode);
                let rem_w = widths.rem_digits.max(2).max(rem_num.to_string().len());
                let int_w = widths.int_digits.max(2).max(int_num.to_string().len());
                let show_left = widths.show_left_unit || rem_unit != int_unit;

                push_zero_padded_segment(&mut out, rem_num, rem_w);
                if show_left {
                    out.push((format!("{rem_unit}/"), false));
                } else {
                    out.push(("/".to_string(), false));
                }
                push_zero_padded_segment(&mut out, int_num, int_w);
                out.push((int_unit.to_string(), false));

                out.push(("  ".to_string(), false));
                if let Some(total) = row.poll_count {
                    let tot = u64::from(total.min(99));
                    let rem =
                        u64::from(total.saturating_sub(row.polls_elapsed.unwrap_or(0)).min(99));
                    let rrw = widths.rounds_rem_digits.max(2).max(rem.to_string().len());
                    let rtw = widths.rounds_tot_digits.max(2).max(tot.to_string().len());
                    push_zero_padded_segment(&mut out, rem, rrw);
                    out.push(("/".to_string(), false));
                    push_zero_padded_segment(&mut out, tot, rtw);
                    out.push((format!("/{decay_ind}{watch_ind}"), false));
                } else {
                    out.push((format!("{decay_ind}{watch_ind}"), false));
                }
            } else {
                let age = row
                    .age_ms
                    .map(|ms| format_age(ms, mode))
                    .unwrap_or_else(|| "-".to_string());
                out.push((format!("{age}  {decay_ind}{watch_ind}"), false));
            }
            out
        }
        Some(RowKind::Once) => {
            let age = row
                .age_ms
                .map(|ms| format_age(ms, mode))
                .unwrap_or_else(|| "-".to_string());
            out.push((format!("once {age}"), false));
            out
        }
        Some(RowKind::Static) | Some(RowKind::Rendered) | Some(RowKind::Transient) | None => {
            let age = row
                .age_ms
                .map(|ms| format_age(ms, mode))
                .unwrap_or_else(|| "-".to_string());
            out.push((format!("--- {age}"), false));
            out
        }
    }
}

/// Format the unified `CYCLE` cell as a plain string.
pub fn format_cycle(
    row: &CacheRow,
    now_unix_ms: u64,
    mode: TimeMode,
    widths: CycleWidths,
    ascii: bool,
) -> String {
    format_cycle_segments(row, now_unix_ms, mode, widths, ascii)
        .into_iter()
        .map(|(s, _)| s)
        .collect()
}

/// Format a row's TTL / lifecycle cell using `comb status` glyphs.
pub fn format_ttl(row: &CacheRow, mode: TimeMode, ascii: bool) -> String {
    let (star, warn, times, dot) = if ascii {
        ("*", "!", "x", "-")
    } else {
        ("\u{2605}", "\u{26a0}", "\u{00d7}", "\u{2219}")
    };

    match &row.kind {
        None
        | Some(RowKind::Once)
        | Some(RowKind::Static)
        | Some(RowKind::Transient)
        | Some(RowKind::Rendered) => "---".to_string(),
        Some(RowKind::Lifecycle {
            decay,
            depth,
            watches_files,
        }) => {
            let ind = if *watches_files {
                format!(" {dot}")
            } else {
                String::new()
            };
            if let Some(f) = &row.failure {
                let attempt = f.consecutive_failures.min(99);
                return if f.stopped {
                    format!("{warn} stop{ind}")
                } else {
                    format!("{warn} #{attempt}{ind}")
                };
            }
            let left = depth.saturating_sub(*decay);
            let lead = if *decay == 0 {
                star.to_string()
            } else {
                left.to_string()
            };
            match (row.poll_interval_secs, row.poll_count) {
                (Some(p), Some(k)) => {
                    let total_secs = p.saturating_mul(k as u64).min(TTL_TOTAL_MAX_SECS);
                    let total = format_duration(total_secs, mode);
                    format!(
                        "{lead} {}s{times}{} ({total}){ind}",
                        p.min(TTL_P_MAX),
                        k.min(99)
                    )
                }
                _ => format!("{lead}{ind}"),
            }
        }
    }
}

/// Format a row's POLL countdown cell (`-` for non-polling or stopped rows).
pub fn format_poll(row: &CacheRow, now_unix_ms: u64, mode: TimeMode) -> String {
    if !matches!(row.kind, Some(RowKind::Lifecycle { .. })) {
        return "-".to_string();
    }
    if let Some(f) = &row.failure {
        if f.stopped {
            return "-".to_string();
        }
        let retry = match f.suppressed_until_unix_ms {
            Some(until) => until.saturating_sub(now_unix_ms) / 1000,
            None => row.next_poll_in_secs.unwrap_or(0),
        }
        .min(TTL_SECONDS_MAX);
        return format_duration(retry, mode);
    }
    match row.next_poll_in_secs {
        Some(n) => format_duration(n.min(TTL_SECONDS_MAX), mode),
        None => "-".to_string(),
    }
}

/// Format a row's RUN timing cell (`0ms`, `4ms`, `12ms`, `-`).
pub fn format_run(row: &CacheRow) -> String {
    match row.run_ms {
        Some(ms) => format!("{ms}ms"),
        None => "-".to_string(),
    }
}

/// Build the ancestor directory chain `[Some(dir), ..., Some("/"), None]` for a
/// canonical directory path, matching `comb status` / `comb inspect`.
pub fn address_chain(canonical_dir: &str) -> Vec<Option<String>> {
    let mut chain = Vec::new();
    let mut cur = std::path::Path::new(canonical_dir);
    loop {
        chain.push(Some(cur.to_string_lossy().into_owned()));
        match cur.parent() {
            Some(parent) if parent != cur => cur = parent,
            _ => break,
        }
    }
    chain.push(None);
    chain
}

/// Extract a leaf's [`LayerRecord`] stack from a `layers()` JSON tree.
pub fn extract_layer_stack(
    tree: Option<&serde_json::Value>,
    field: &str,
) -> Option<Vec<LayerRecord>> {
    let mut node = tree;
    for segment in libbeachcomber::key::segments(field) {
        node = node.and_then(|n| n.get(segment.as_ref()));
    }
    match node {
        Some(list @ serde_json::Value::Array(_)) => {
            Some(serde_json::from_value(list.clone()).unwrap_or_default())
        }
        _ => None,
    }
}

/// Mark `row.shadowed` on rows in `chain` whose layer stack is answered by
/// another layer (matching `comb status`).
pub fn mark_shadowed(
    rows: &mut [CacheRow],
    stacks: &[Option<Vec<LayerRecord>>],
    chain: &[Option<String>],
) {
    for (row, stack) in rows.iter_mut().zip(stacks) {
        let Some(stack) = stack else { continue };
        if matches!(row.kind, Some(RowKind::Rendered)) || !chain.contains(&row.path) {
            continue;
        }
        row.shadowed = !stack.iter().any(|l| {
            l.answered && l.facet.is_none() && l.path == row.path && l.label == row.source
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libbeachcomber::protocol::FailureSnapshot;
    use serde_json::json;
    use unicode_width::UnicodeWidthStr;

    fn make_row(
        provider: &str,
        path: Option<&str>,
        field: &str,
        value: serde_json::Value,
    ) -> CacheRow {
        CacheRow {
            provider: provider.to_string(),
            path: path.map(str::to_string),
            source: "source(main)".to_string(),
            field: field.to_string(),
            value,
            age_ms: Some(5_000),
            kind: Some(RowKind::Lifecycle {
                decay: 0,
                depth: 4,
                watches_files: false,
            }),
            poll_interval_secs: Some(60),
            poll_count: Some(12),
            polls_elapsed: Some(1),
            next_poll_in_secs: Some(55),
            ..CacheRow::default()
        }
    }

    #[test]
    fn default_filter_hides_facets_shadowed_and_nulls_while_all_shows_all() {
        let normal = make_row("git", Some("/repo"), "branch", json!("main"));
        let facet = make_row(
            "git:template",
            Some("/repo"),
            "status",
            json!("{{ branch }}"),
        );
        let mut shadowed = make_row("git", Some("/"), "branch", json!("old"));
        shadowed.shadowed = true;
        let null_row = make_row("git", Some("/repo"), "tag", json!(null));
        let mut failed_null = make_row("git", Some("/repo"), "err", json!(null));
        failed_null.failure = Some(FailureSnapshot {
            consecutive_failures: 2,
            suppressed_until_unix_ms: None,
            stopped: false,
            last_error: Some("boom".into()),
        });

        let rows = vec![normal, facet, shadowed, null_row, failed_null];

        // Default (all = false) keeps normal + failed_null (error counts as shown value),
        // hides facet, shadowed, and plain null.
        let default_idx = filter_rows(&rows, "", &[], &[], false, None);
        assert_eq!(default_idx, vec![0, 4]);

        // all = true unhides facet and plain null rows, but never duplicates shadowed rows.
        let all_idx = filter_rows(&rows, "", &[], &[], true, None);
        assert_eq!(all_idx, vec![0, 1, 3, 4]);

        // Explicitly naming facet=* overrides the default facet=- filter.
        let facet_idx = filter_rows(&rows, "facet=*", &[], &[], false, None);
        assert_eq!(facet_idx, vec![1]);
    }

    #[test]
    fn filter_supports_predicates_include_exclude_substrings_and_scope_chain() {
        let mut r_git = make_row("git", Some("/ws/app"), "branch", json!("feature/ui"));
        r_git.source = "source(head)".into();
        r_git.kind = Some(RowKind::Lifecycle {
            decay: 0,
            depth: 4,
            watches_files: true,
        });

        let mut r_host = make_row("hostname", None, "short", json!("macbook"));
        r_host.source = "source(sys)".into();
        r_host.kind = Some(RowKind::Static);

        let mut r_aws = make_row("aws", Some("/ws/other"), "profile", json!("prod"));
        r_aws.source = "put".into();
        r_aws.kind = Some(RowKind::Lifecycle {
            decay: 2,
            depth: 4,
            watches_files: false,
        });

        let rows = vec![r_git, r_host, r_aws];

        // Structured predicates in live filter bar
        assert_eq!(
            filter_rows(&rows, "provider=git", &[], &[], false, None),
            vec![0]
        );
        assert_eq!(
            filter_rows(&rows, "lifecycle!=static", &[], &[], false, None),
            vec![0, 2]
        );
        assert_eq!(
            filter_rows(&rows, "lifecycle=decay2", &[], &[], false, None),
            vec![2]
        );
        assert_eq!(
            filter_rows(&rows, "source=put", &[], &[], false, None),
            vec![2]
        );
        assert_eq!(
            filter_rows(&rows, "git.branch", &[], &[], false, None),
            vec![0]
        );

        let mut r_prod = make_row("prompt", Some("/ws/app"), "line", json!("hi"));
        r_prod.source = "product".into();
        r_prod.kind = Some(RowKind::Rendered);
        let with_prod = vec![r_prod];
        assert_eq!(
            filter_rows(&with_prod, "lifecycle=product", &[], &[], false, None),
            vec![0]
        );
        assert_eq!(
            filter_rows(&with_prod, "lifecycle=rendered", &[], &[], false, None),
            vec![0]
        );

        // Plain substring matching across provider/field/source/value/path (case-insensitive)
        assert_eq!(
            filter_rows(&rows, "FEATURE", &[], &[], false, None),
            vec![0]
        );
        assert_eq!(filter_rows(&rows, "short", &[], &[], false, None), vec![1]);
        assert_eq!(filter_rows(&rows, "head", &[], &[], false, None), vec![0]);
        assert_eq!(
            filter_rows(&rows, "/ws/other", &[], &[], false, None),
            vec![2]
        );

        // Combined predicate + substring (AND semantics)
        assert_eq!(
            filter_rows(&rows, "lifecycle!=static prod", &[], &[], false, None),
            vec![2]
        );

        // CLI include & exclude
        assert_eq!(
            filter_rows(
                &rows,
                "",
                &["lifecycle!=static".into()],
                &["provider=aws".into()],
                false,
                None
            ),
            vec![0]
        );

        // Scope chain restricts to matching paths (including global None)
        let chain = vec![Some("/ws/app".to_string()), Some("/ws".to_string()), None];
        assert_eq!(
            filter_rows(&rows, "", &[], &[], false, Some(&chain)),
            vec![0, 1]
        );
    }

    #[test]
    fn sort_rows_all_columns_ascending_and_descending() {
        let mut r1 = make_row("git", Some("/b"), "dirty", json!("true"));
        r1.age_ms = Some(30_000);
        r1.kind = Some(RowKind::Lifecycle {
            decay: 3,
            depth: 4,
            watches_files: false,
        }); // 1 step left
        r1.poll_interval_secs = Some(120);
        r1.run_ms = Some(45);

        let mut r2 = make_row("aws", None, "account", json!("123"));
        r2.age_ms = Some(5_000);
        r2.kind = Some(RowKind::Static);
        r2.poll_interval_secs = None;
        r2.run_ms = Some(5);

        let mut r3 = make_row("kube", Some("/a"), "context", json!("prod"));
        r3.age_ms = Some(10_000);
        r3.kind = Some(RowKind::Lifecycle {
            decay: 0,
            depth: 4,
            watches_files: true,
        }); // 4 steps left
        r3.poll_interval_secs = Some(15);
        r3.run_ms = None;

        let base = vec![r1, r2, r3];
        let names = |col: SortCol, desc: bool| -> Vec<String> {
            let mut v = base.clone();
            sort_rows(&mut v, col, desc);
            v.into_iter().map(|r| r.provider).collect()
        };

        assert_eq!(names(SortCol::Provider, false), vec!["aws", "git", "kube"]);
        assert_eq!(names(SortCol::Provider, true), vec!["kube", "git", "aws"]);

        assert_eq!(names(SortCol::Path, false), vec!["aws", "kube", "git"]);
        assert_eq!(names(SortCol::Path, true), vec!["git", "kube", "aws"]);

        assert_eq!(names(SortCol::Field, false), vec!["aws", "kube", "git"]);
        assert_eq!(names(SortCol::Field, true), vec!["git", "kube", "aws"]);

        assert_eq!(names(SortCol::Value, false), vec!["aws", "kube", "git"]);
        assert_eq!(names(SortCol::Value, true), vec!["git", "kube", "aws"]);

        assert_eq!(names(SortCol::Age, false), vec!["aws", "kube", "git"]);
        assert_eq!(names(SortCol::Age, true), vec!["git", "kube", "aws"]);

        // Lifecycle: closest to eviction first (git: 1 left), then active (kube: 4 left), then Static (aws)
        assert_eq!(names(SortCol::Lifecycle, false), vec!["git", "kube", "aws"]);
        assert_eq!(names(SortCol::Lifecycle, true), vec!["aws", "kube", "git"]);

        // PollInterval: None always last; ascending = 15, 120, None; descending = 120, 15, None
        assert_eq!(
            names(SortCol::PollInterval, false),
            vec!["kube", "git", "aws"]
        );
        assert_eq!(
            names(SortCol::PollInterval, true),
            vec!["git", "kube", "aws"]
        );

        // Run: None always last; ascending = 5, 45, None; descending = 45, 5, None
        assert_eq!(names(SortCol::Run, false), vec!["aws", "git", "kube"]);
        assert_eq!(names(SortCol::Run, true), vec!["git", "aws", "kube"]);
    }

    #[test]
    fn sanitize_cell_strips_ansi_newlines_and_truncates_wide_unicode() {
        // ANSI SGR and OSC 8 hyperlinks stripped
        let styled = "\x1b[31mhello\x1b[0m \x1b]8;;https://example.com\x1b\\world\x1b]8;;\x1b\\";
        assert_eq!(sanitize_cell(styled, 20, false), "hello world");

        // Newlines, CR, tabs flattened to spaces and control chars removed
        let multiline = "line1\r\nline2\nline3\t\x07end";
        let clean = sanitize_cell(multiline, 40, false);
        assert!(!clean.contains('\n'));
        assert!(!clean.contains('\r'));
        assert!(!clean.contains('\x07'));
        assert_eq!(clean, "line1 line2 line3 end");

        // Wide Unicode (CJK = 2 cols each) truncates safely within max_cols
        let cjk = "日本語テスト"; // 12 columns
        let trunc_uni = sanitize_cell(cjk, 5, false);
        assert!(
            trunc_uni.width() <= 5,
            "width was {}: {:?}",
            trunc_uni.width(),
            trunc_uni
        );
        assert_eq!(trunc_uni, "日本…");

        // Straddling wide char dropped whole (budget 4 -> 3 for text + 1 for '…' -> only 1 CJK char = 2 cols + '…' = 3)
        let trunc_even = sanitize_cell(cjk, 4, false);
        assert!(trunc_even.width() <= 4);
        assert_eq!(trunc_even, "日…");

        // ASCII ellipsis mode
        let trunc_ascii = sanitize_cell("abcdefghij", 6, true);
        assert_eq!(trunc_ascii, "abc...");
        assert!(trunc_ascii.width() <= 6);

        // Zero max_cols never panics
        assert_eq!(sanitize_cell("hello", 0, false), "");
    }

    #[test]
    fn flatten_rows_expands_objects_to_depth_and_leaves_arrays_intact() {
        let row = make_row(
            "git",
            Some("/repo"),
            "meta",
            json!({
                "nested": {"a": 1, "b": 2},
                "tags": ["x", "y"],
                "empty": {}
            }),
        );

        // depth 1: untouched
        let d1 = flatten_rows(vec![row.clone()], 1);
        assert_eq!(d1.len(), 1);
        assert_eq!(d1[0].field, "meta");

        // depth 2: one level down
        let d2 = flatten_rows(vec![row.clone()], 2);
        let d2_fields: Vec<&str> = d2.iter().map(|r| r.field.as_str()).collect();
        assert_eq!(d2_fields, vec!["meta.empty", "meta.nested", "meta.tags"]);

        // depth 0: unlimited
        let d0 = flatten_rows(vec![row], 0);
        let d0_fields: Vec<&str> = d0.iter().map(|r| r.field.as_str()).collect();
        assert_eq!(
            d0_fields,
            vec!["meta.empty", "meta.nested.a", "meta.nested.b", "meta.tags"]
        );
    }

    #[test]
    fn format_age_and_format_ttl_match_status_conventions() {
        // Smart mode: < 600s exact seconds, >= 600s single-unit compact (never compound)
        assert_eq!(format_age(0, TimeMode::Smart), "0s");
        assert_eq!(format_age(1_000, TimeMode::Smart), "1s");
        assert_eq!(format_age(9_000, TimeMode::Smart), "9s");
        assert_eq!(format_age(14_500, TimeMode::Smart), "14s");
        assert_eq!(format_age(90_000, TimeMode::Smart), "90s");
        assert_eq!(format_age(599_000, TimeMode::Smart), "599s");
        assert_eq!(format_age(600_000, TimeMode::Smart), "10m");
        assert_eq!(format_age(2_700_000, TimeMode::Smart), "45m");
        assert_eq!(format_age(3_599_000, TimeMode::Smart), "59m");
        assert_eq!(format_age(3_600_000, TimeMode::Smart), "1h");
        assert_eq!(format_age(8_040_000, TimeMode::Smart), "2h");
        assert_eq!(format_age(259_200_000, TimeMode::Smart), "3d");

        // Seconds mode: always raw seconds
        assert_eq!(format_age(0, TimeMode::Seconds), "0s");
        assert_eq!(format_age(90_000, TimeMode::Seconds), "90s");
        assert_eq!(format_age(720_000, TimeMode::Seconds), "720s");
        assert_eq!(format_age(3_600_000, TimeMode::Seconds), "3600s");

        assert_eq!(
            format_age_with_polls(Some(4_000), Some(2), TimeMode::Smart, false),
            "4s×2"
        );
        assert_eq!(
            format_age_with_polls(Some(4_000), Some(2), TimeMode::Smart, true),
            "4sx2"
        );
        assert_eq!(
            format_age_with_polls(None, None, TimeMode::Smart, false),
            "-"
        );

        let mut active = make_row("git", Some("/repo"), "branch", json!("main"));
        active.run_ms = Some(4);
        assert_eq!(format_run(&active), "4ms");
        active.run_ms = Some(0);
        assert_eq!(format_run(&active), "0ms");
        active.run_ms = Some(125);
        assert_eq!(format_run(&active), "125ms");
        active.run_ms = None;
        assert_eq!(format_run(&active), "-");

        let mut short_poll = active.clone();
        short_poll.poll_interval_secs = Some(5);
        short_poll.next_poll_in_secs = Some(3);
        assert_eq!(format_poll(&short_poll, 0, TimeMode::Smart), "3s");
        assert_eq!(
            format_ttl(&short_poll, TimeMode::Smart, false),
            "★ 5s×12 (60s)"
        );

        let ttl_uni = format_ttl(&active, TimeMode::Smart, false);
        assert!(ttl_uni.starts_with('★'), "got {ttl_uni:?}");
        assert!(ttl_uni.contains("60s×12 (12m)"), "got {ttl_uni:?}");

        let ttl_sec = format_ttl(&active, TimeMode::Seconds, false);
        assert!(ttl_sec.contains("60s×12 (720s)"), "got {ttl_sec:?}");

        let ttl_ascii = format_ttl(&active, TimeMode::Smart, true);
        assert!(ttl_ascii.starts_with('*'), "got {ttl_ascii:?}");
        assert!(ttl_ascii.contains("60sx12 (12m)"), "got {ttl_ascii:?}");

        let mut static_row = active.clone();
        static_row.kind = Some(RowKind::Static);
        assert_eq!(format_ttl(&static_row, TimeMode::Smart, false), "---");

        let mut failed = active.clone();
        failed.failure = Some(FailureSnapshot {
            consecutive_failures: 3,
            suppressed_until_unix_ms: None,
            stopped: false,
            last_error: Some("err".into()),
        });
        assert!(format_ttl(&failed, TimeMode::Smart, false).contains("#3"));
        assert!(!format_ttl(&failed, TimeMode::Smart, false).contains("#03"));
    }

    #[test]
    fn format_cycle_covers_all_six_cases_and_tabular_alignment() {
        let default_w = CycleWidths::default();

        // 1. Polled active with file watch (decay at end, shared-unit omitted, dimmed leading zeros)
        let mut polled_active = make_row("git", Some("/repo"), "branch", json!("main"));
        polled_active.kind = Some(RowKind::Lifecycle {
            decay: 0,
            depth: 4,
            watches_files: true,
        });
        polled_active.poll_interval_secs = Some(15);
        polled_active.next_poll_in_secs = Some(9);
        polled_active.poll_count = Some(8);
        polled_active.polls_elapsed = Some(1);
        let w_active = CycleWidths::from_rows([&polled_active], TimeMode::Smart);
        assert!(!w_active.show_left_unit);
        assert_eq!(
            format_cycle(&polled_active, 0, TimeMode::Smart, w_active, false),
            "09/15s  07/08/★ ∙"
        );
        assert_eq!(
            format_cycle(&polled_active, 0, TimeMode::Smart, w_active, true),
            "09/15s  07/08/* -"
        );
        let segs = format_cycle_segments(&polled_active, 0, TimeMode::Smart, w_active, false);
        assert_eq!(
            segs,
            vec![
                ("0".into(), true),
                ("9".into(), false),
                ("/".into(), false),
                ("15".into(), false),
                ("s".into(), false),
                ("  ".into(), false),
                ("0".into(), true),
                ("7".into(), false),
                ("/".into(), false),
                ("0".into(), true),
                ("8".into(), false),
                ("/★ ∙".into(), false),
            ]
        );

        // 2. Polled decaying (watch dot hidden when decay > 0, decay count at end)
        let mut polled_decay = polled_active.clone();
        polled_decay.kind = Some(RowKind::Lifecycle {
            decay: 1,
            depth: 4,
            watches_files: true,
        });
        polled_decay.poll_interval_secs = Some(8);
        polled_decay.next_poll_in_secs = Some(2);
        polled_decay.poll_count = Some(2);
        polled_decay.polls_elapsed = Some(1);
        let w_decay = CycleWidths::from_rows([&polled_decay], TimeMode::Smart);
        assert!(!w_decay.show_left_unit);
        assert_eq!(
            format_cycle(&polled_decay, 0, TimeMode::Smart, w_decay, false),
            "02/08s  01/02/3"
        );

        // 3. Pure watch (active with dot, decaying without dot, decay at end)
        let mut pure_watch = make_row("fs", Some("/repo"), "changed", json!("yes"));
        pure_watch.kind = Some(RowKind::Lifecycle {
            decay: 0,
            depth: 4,
            watches_files: true,
        });
        pure_watch.poll_interval_secs = None;
        pure_watch.poll_count = None;
        pure_watch.age_ms = Some(240_000);
        assert_eq!(
            format_cycle(&pure_watch, 0, TimeMode::Smart, default_w, false),
            "240s  ★ ∙"
        );
        assert_eq!(
            format_cycle(&pure_watch, 0, TimeMode::Smart, default_w, true),
            "240s  * -"
        );

        pure_watch.age_ms = Some(600_000);
        assert_eq!(
            format_cycle(&pure_watch, 0, TimeMode::Smart, default_w, false),
            "10m  ★ ∙"
        );
        assert_eq!(
            format_cycle(&pure_watch, 0, TimeMode::Seconds, default_w, false),
            "600s  ★ ∙"
        );

        pure_watch.kind = Some(RowKind::Lifecycle {
            decay: 2,
            depth: 4,
            watches_files: true,
        });
        assert_eq!(
            format_cycle(&pure_watch, 0, TimeMode::Smart, default_w, false),
            "10m  2"
        );

        // 4. Failing (retry backoff with dimmed leading zeros & fatal/stopped)
        let mut failing = polled_active.clone();
        failing.failure = Some(FailureSnapshot {
            consecutive_failures: 9,
            suppressed_until_unix_ms: Some(1_002_000),
            stopped: false,
            last_error: Some("timeout".into()),
        });
        assert_eq!(
            format_cycle(&failing, 1_000_000, TimeMode::Smart, default_w, false),
            "⚠ #09 → 02s"
        );
        assert_eq!(
            format_cycle(&failing, 1_000_000, TimeMode::Smart, default_w, true),
            "! #09 -> 02s"
        );

        failing.failure.as_mut().unwrap().stopped = true;
        assert_eq!(
            format_cycle(&failing, 1_000_000, TimeMode::Smart, default_w, false),
            "⚠ stop"
        );
        assert_eq!(
            format_cycle(&failing, 1_000_000, TimeMode::Smart, default_w, true),
            "! stop"
        );

        // 5. Once row
        let mut once_row = make_row("host", None, "name", json!("mac"));
        once_row.kind = Some(RowKind::Once);
        once_row.age_ms = Some(9_000);
        assert_eq!(
            format_cycle(&once_row, 0, TimeMode::Smart, default_w, false),
            "once 9s"
        );

        // 6. Static / Rendered / Transient (including age_ms == None)
        let mut static_row = make_row("env", None, "user", json!("jh"));
        static_row.kind = Some(RowKind::Static);
        static_row.age_ms = Some(120_000);
        assert_eq!(
            format_cycle(&static_row, 0, TimeMode::Smart, default_w, false),
            "--- 120s"
        );

        static_row.age_ms = Some(600_000);
        assert_eq!(
            format_cycle(&static_row, 0, TimeMode::Smart, default_w, false),
            "--- 10m"
        );
        assert_eq!(
            format_cycle(&static_row, 0, TimeMode::Seconds, default_w, false),
            "--- 600s"
        );

        static_row.kind = Some(RowKind::Rendered);
        static_row.age_ms = None;
        assert_eq!(
            format_cycle(&static_row, 0, TimeMode::Smart, default_w, false),
            "--- -"
        );

        static_row.kind = Some(RowKind::Transient);
        static_row.age_ms = Some(0);
        assert_eq!(
            format_cycle(&static_row, 0, TimeMode::Smart, default_w, false),
            "--- 0s"
        );

        // 7. Shared-unit snapshot: left unit omitted when all rows share left/right units
        let mut r_a = make_row("a", None, "k", json!("1"));
        r_a.poll_interval_secs = Some(15);
        r_a.next_poll_in_secs = Some(11);
        r_a.poll_count = Some(8);
        r_a.polls_elapsed = Some(1);

        let mut r_b = make_row("b", None, "k", json!("2"));
        r_b.poll_interval_secs = Some(8);
        r_b.next_poll_in_secs = Some(2);
        r_b.poll_count = Some(2);
        r_b.polls_elapsed = Some(1);
        r_b.kind = Some(RowKind::Lifecycle {
            decay: 1,
            depth: 4,
            watches_files: false,
        });

        let w_shared = CycleWidths::from_rows([&r_a, &r_b], TimeMode::Smart);
        assert_eq!(
            w_shared,
            CycleWidths {
                rem_digits: 2,
                int_digits: 2,
                rounds_rem_digits: 2,
                rounds_tot_digits: 2,
                show_left_unit: false,
            }
        );
        let c_a = format_cycle(&r_a, 0, TimeMode::Smart, w_shared, false);
        let c_b = format_cycle(&r_b, 0, TimeMode::Smart, w_shared, false);
        assert_eq!(c_a, "11/15s  07/08/★");
        assert_eq!(c_b, "02/08s  01/02/3");

        let slash_cols = |s: &str| -> Vec<usize> {
            let mut cols = Vec::new();
            let mut col = 0;
            for ch in s.chars() {
                if ch == '/' {
                    cols.push(col);
                }
                col += unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
            }
            cols
        };
        assert_eq!(slash_cols(&c_a), slash_cols(&c_b));

        // 8. Mixed-unit snapshot: left unit rendered on EVERY row so '/' and units align vertically
        let mut r_mixed = make_row("c", None, "k", json!("3"));
        r_mixed.poll_interval_secs = Some(600); // 10m
        r_mixed.next_poll_in_secs = Some(45); // 45s
        r_mixed.poll_count = Some(8);
        r_mixed.polls_elapsed = Some(1);

        let w_mixed = CycleWidths::from_rows([&r_a, &r_b, &r_mixed], TimeMode::Smart);
        assert!(w_mixed.show_left_unit);
        let cm_a = format_cycle(&r_a, 0, TimeMode::Smart, w_mixed, false);
        let cm_b = format_cycle(&r_b, 0, TimeMode::Smart, w_mixed, false);
        let cm_c = format_cycle(&r_mixed, 0, TimeMode::Smart, w_mixed, false);
        assert_eq!(cm_a, "11s/15s  07/08/★");
        assert_eq!(cm_b, "02s/08s  01/02/3");
        assert_eq!(cm_c, "45s/10m  07/08/★");
        assert_eq!(slash_cols(&cm_a), slash_cols(&cm_b));
        assert_eq!(slash_cols(&cm_b), slash_cols(&cm_c));
    }

    #[test]
    fn address_chain_and_mark_shadowed_work_for_nested_dirs() {
        let chain = address_chain("/a/b");
        assert_eq!(
            chain,
            vec![
                Some("/a/b".to_string()),
                Some("/a".to_string()),
                Some("/".to_string()),
                None
            ]
        );

        let mut rows = vec![
            make_row("git", Some("/a/b"), "branch", json!("feat")),
            make_row("git", Some("/a"), "branch", json!("main")),
        ];
        let stack = vec![
            LayerRecord {
                label: "source(main)".into(),
                facet: None,
                path: Some("/a/b".into()),
                value: json!("feat"),
                age_ms: 10,
                answered: true,
                tier: None,
                cache: None,
            },
            LayerRecord {
                label: "source(main)".into(),
                facet: None,
                path: Some("/a".into()),
                value: json!("main"),
                age_ms: 20,
                answered: false,
                tier: None,
                cache: None,
            },
        ];
        mark_shadowed(&mut rows, &[Some(stack.clone()), Some(stack)], &chain);
        assert!(!rows[0].shadowed);
        assert!(rows[1].shadowed);
    }

    #[test]
    fn build_facet_tree_attaches_cache_under_owning_facets_in_nested_and_flat_modes() {
        let layers = vec![
            LayerRecord {
                label: "memo".into(),
                facet: Some("memo".into()),
                path: Some("/ws/app".into()),
                value: json!("rendered"),
                age_ms: 100,
                answered: true,
                tier: None,
                cache: Some(json!({"source": "memo", "hash": "abcdef1234", "decay": 1})),
            },
            LayerRecord {
                label: "put".into(),
                facet: Some("template".into()),
                path: Some("/ws/app".into()),
                value: json!("{{ comb.git.branch }}"),
                age_ms: 200,
                answered: false,
                tier: None,
                cache: Some(json!({"source": "put", "decay": 1})),
            },
            LayerRecord {
                label: "config(~/c.toml)".into(),
                facet: Some("template".into()),
                path: None,
                value: json!("{{ default }}"),
                age_ms: 300,
                answered: false,
                tier: Some("user".into()),
                cache: None,
            },
            LayerRecord {
                label: "source(head)".into(),
                facet: None,
                path: Some("/ws/app".into()),
                value: json!("main"),
                age_ms: 400,
                answered: false,
                tier: None,
                cache: Some(json!({"source": "source(head)", "executing": false, "decay": 4})),
            },
        ];

        // Nested mode: `:cache` attaches as child of `:memo`, `:template` -> `:put`, and `:source`.
        let nested = build_facet_tree(&layers, FacetMode::Nested);
        assert_eq!(nested.len(), 3);
        assert_eq!(nested[0].label, ":memo");
        assert_eq!(nested[0].children.len(), 1);
        assert_eq!(nested[0].children[0].id, "memo/cache");
        assert_eq!(nested[0].children[0].label, ":cache");
        assert_eq!(
            nested[0].children[0].cache_meta.unwrap()["hash"],
            json!("abcdef1234")
        );

        assert_eq!(nested[1].label, ":template");
        assert_eq!(nested[1].children.len(), 2);
        assert_eq!(nested[1].children[0].label, ":put");
        assert_eq!(nested[1].children[0].children.len(), 1);
        assert_eq!(nested[1].children[0].children[0].id, "template/put/cache");
        assert_eq!(nested[1].children[0].children[0].label, ":cache");
        assert_eq!(nested[1].children[1].label, ":config");
        assert!(nested[1].children[1].children.is_empty());

        assert_eq!(nested[2].label, ":source");
        assert_eq!(nested[2].children.len(), 1);
        assert_eq!(nested[2].children[0].id, "source/cache");
        assert_eq!(nested[2].children[0].label, ":cache");
        assert_eq!(
            nested[2].children[0].cache_meta.unwrap()["source"],
            json!("source(head)")
        );

        // Flat mode: `:cache` renders with the full flattened facet path.
        let flat = build_facet_tree(&layers, FacetMode::Flat);
        let flat_labels: Vec<(&str, bool)> = flat
            .iter()
            .map(|n| (n.label.as_str(), n.cache_meta.is_some()))
            .collect();
        assert_eq!(
            flat_labels,
            vec![
                (":memo", false),
                (":memo:cache", true),
                (":template:put", false),
                (":template:put:cache", true),
                (":template:config:user", false),
                (":source", false),
                (":source:cache", true),
            ]
        );
    }

    #[test]
    fn default_filter_hides_self_provider_unless_all_or_explicit_provider_filter() {
        let git_row = make_row("git", Some("/repo"), "branch", json!("main"));
        let self_theme = make_row("_", None, "theme", json!("monokai"));
        let self_ver = make_row("_", None, "version", json!("0.15.0"));
        let self_facet = make_row("_:template", None, "theme", json!("{{ 'monokai' }}"));
        let rows = vec![git_row, self_theme, self_ver, self_facet];

        // Default (all = false, no filter): `_` rows are hidden.
        assert_eq!(filter_rows(&rows, "", &[], &[], false, None), vec![0]);

        // Negative provider filter (`provider!=aws`) must NOT accidentally unhide `_`.
        assert_eq!(
            filter_rows(&rows, "provider!=aws", &[], &[], false, None),
            vec![0]
        );

        // `all = true` (`a` toggle) shows `_` rows (including facets).
        assert_eq!(
            filter_rows(&rows, "", &[], &[], true, None),
            vec![0, 1, 2, 3]
        );

        // Explicit `provider=_` in live filter bar shows non-facet `_` rows.
        assert_eq!(
            filter_rows(&rows, "provider=_", &[], &[], false, None),
            vec![1, 2]
        );

        // Explicit `-i provider=_` include filter also shows `_` rows.
        assert_eq!(
            filter_rows(&rows, "", &["provider=_".into()], &[], false, None),
            vec![1, 2]
        );
    }
}
