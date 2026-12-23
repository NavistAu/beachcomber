//! Filtering engine for `comb-tail`: `-i`/`-x`, `--logs`/`--events`, `--level`, `--since`, `-a`, `<scope>`.

use crate::cli::{Args, parse_since};
use crate::config::TailConfig;
use crate::entry::{EntryKind, LogLevel, TailEntry};
use crate::scope::{ScopeSpec, facet_matches, parse_scope};
use libbeachcomber::key::Facet;
use std::collections::HashMap;
use std::str::FromStr;

/// Supported filter keys for `-i`/`--include` and `-x`/`--exclude`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FilterKey {
    Kind,
    Level,
    Provider,
    Facet,
    Field,
    Path,
    Source,
    Target,
    Text,
}

impl FromStr for FilterKey {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "kind" => Ok(FilterKey::Kind),
            "level" => Ok(FilterKey::Level),
            "provider" | "namespace" => Ok(FilterKey::Provider),
            "facet" => Ok(FilterKey::Facet),
            "field" => Ok(FilterKey::Field),
            "path" => Ok(FilterKey::Path),
            "source" => Ok(FilterKey::Source),
            "target" => Ok(FilterKey::Target),
            "text" => Ok(FilterKey::Text),
            other => Err(format!(
                "unknown filter key `{other}`: expected kind, level, provider, facet, field, path, source, target, or text"
            )),
        }
    }
}

/// A single `-i` / `-x` filter predicate (`KEY=VALUE` or `KEY!=VALUE`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterRule {
    pub key: FilterKey,
    pub value: String,
    pub negated: bool,
}

impl FilterRule {
    /// Parse a `KEY=VALUE` or `KEY!=VALUE` predicate string.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        let (key_str, value_str, negated) = if let Some((k, v)) = trimmed.split_once("!=") {
            (k, v, true)
        } else if let Some((k, v)) = trimmed.split_once('=') {
            (k, v, false)
        } else {
            return Err(format!(
                "invalid filter `{raw}`: expected KEY=VALUE or KEY!=VALUE"
            ));
        };
        let key = FilterKey::from_str(key_str)?;
        Ok(Self {
            key,
            value: value_str.to_string(),
            negated,
        })
    }

    /// Whether the positive condition (`KEY=VALUE`) matches `entry` (ignoring `self.negated`).
    pub fn matches_positive(&self, entry: &TailEntry) -> bool {
        match self.key {
            FilterKey::Kind => {
                if !has_glob(&self.value)
                    && let Ok(expected) = EntryKind::from_str(&self.value)
                {
                    return entry.kind == expected;
                }
                glob_match_ci(&self.value, entry.kind.as_str())
            }
            FilterKey::Level => {
                let Some(lvl) = entry.level else {
                    return false;
                };
                if !has_glob(&self.value)
                    && let Ok(expected) = LogLevel::from_str(&self.value)
                {
                    return lvl == expected;
                }
                glob_match_ci(&self.value, lvl.as_str())
            }
            FilterKey::Provider => entry
                .provider
                .as_deref()
                .is_some_and(|p| glob_match(&self.value, p)),
            FilterKey::Facet => {
                if !has_glob(&self.value) {
                    let trimmed = self.value.strip_prefix(':').unwrap_or(&self.value);
                    if let Some(f) = Facet::from_name(trimmed) {
                        return facet_matches(f, entry.facet.as_deref());
                    }
                }
                entry.facet.as_deref().is_some_and(|f| {
                    glob_match(&self.value, f)
                        || glob_match(&self.value, f.strip_prefix(':').unwrap_or(f))
                })
            }
            FilterKey::Field => entry
                .field
                .as_deref()
                .is_some_and(|f| glob_match(&self.value, f)),
            FilterKey::Path => entry
                .path
                .as_deref()
                .is_some_and(|p| glob_match(&self.value, p)),
            FilterKey::Source => entry
                .source
                .as_deref()
                .is_some_and(|s| glob_match(&self.value, s)),
            FilterKey::Target => entry
                .target
                .as_deref()
                .is_some_and(|t| glob_match(&self.value, t)),
            FilterKey::Text => matches_text(&self.value, entry),
        }
    }
}

fn has_glob(pattern: &str) -> bool {
    pattern.contains(['*', '?'])
}

/// Simple glob matcher supporting `*` and `?`.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx: usize = 0;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(s) = star_idx {
            pi = s + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn glob_match_ci(pattern: &str, text: &str) -> bool {
    glob_match(&pattern.to_ascii_lowercase(), &text.to_ascii_lowercase())
}

fn matches_text(needle: &str, entry: &TailEntry) -> bool {
    let check = |hay: &str| {
        if has_glob(needle) {
            glob_match_ci(needle, hay)
        } else {
            hay.to_ascii_lowercase()
                .contains(&needle.to_ascii_lowercase())
        }
    };
    if entry.message.as_deref().is_some_and(check)
        || entry.provider.as_deref().is_some_and(check)
        || entry.field.as_deref().is_some_and(check)
        || entry.target.as_deref().is_some_and(check)
        || entry.path.as_deref().is_some_and(check)
        || entry.facet.as_deref().is_some_and(check)
        || entry.source.as_deref().is_some_and(check)
    {
        return true;
    }
    if let Some(old) = &entry.old
        && check(&old.to_string())
    {
        return true;
    }
    if let Some(new) = &entry.new
        && check(&new.to_string())
    {
        return true;
    }
    false
}

/// Complete set of filters applied to [`TailEntry`] rows.
#[derive(Debug, Clone, Default)]
pub struct FilterSet {
    pub scopes: Vec<ScopeSpec>,
    pub includes: Vec<FilterRule>,
    pub excludes: Vec<FilterRule>,
    pub logs_only: bool,
    pub events_only: bool,
    pub min_level: Option<LogLevel>,
    pub since_ms: Option<u64>,
    pub all: bool,
    pub include_global_logs: bool,
}

impl FilterSet {
    /// Build a [`FilterSet`] from parsed CLI [`Args`], resolved [`TailConfig`], and current epoch ms.
    pub fn from_args_and_config(
        args: &Args,
        cfg: &TailConfig,
        now_ms: u64,
    ) -> Result<Self, String> {
        let mut scopes = Vec::with_capacity(args.scopes.len());
        for raw in &args.scopes {
            scopes.push(parse_scope(raw)?);
        }

        let mut includes = Vec::new();
        let mut excludes = Vec::new();
        for raw in &args.include {
            let rule = FilterRule::parse(raw)?;
            if rule.negated {
                excludes.push(FilterRule {
                    negated: false,
                    ..rule
                });
            } else {
                includes.push(rule);
            }
        }
        for raw in &args.exclude {
            let rule = FilterRule::parse(raw)?;
            excludes.push(rule);
        }

        let since_ms = match &args.since {
            Some(raw) => Some(parse_since(raw, now_ms)?),
            None => None,
        };

        Ok(Self {
            scopes,
            includes,
            excludes,
            logs_only: args.logs,
            events_only: args.events,
            min_level: cfg.level,
            since_ms,
            all: args.all,
            include_global_logs: cfg.global_logs,
        })
    }

    fn explicitly_requests_underscore(&self) -> bool {
        self.scopes
            .iter()
            .any(|s| s.provider.as_deref() == Some("_"))
            || self
                .includes
                .iter()
                .any(|r| !r.negated && r.key == FilterKey::Provider && r.value == "_")
    }

    fn explicitly_requests_stats(&self) -> bool {
        self.includes.iter().any(|r| {
            !r.negated
                && r.key == FilterKey::Kind
                && EntryKind::from_str(&r.value).is_ok_and(|k| k == EntryKind::Stats)
        })
    }

    /// Whether `entry` passes all active filters.
    pub fn matches(&self, entry: &TailEntry) -> bool {
        // Synthetic status markers always pass unless excluded by `--since` or explicit `-x kind=status`.
        if let Some(since) = self.since_ms
            && entry.at_ms < since
        {
            return false;
        }

        // Synthetic status markers (`[gap: ...]`, `[reconnected]`) stay visible
        // unless filtered out by `--since` or an explicit `-x kind=status`.
        if entry.kind == EntryKind::Status {
            for rule in &self.excludes {
                let matched = rule.matches_positive(entry);
                if (!rule.negated && matched) || (rule.negated && !matched) {
                    return false;
                }
            }
            return true;
        }

        if self.logs_only && entry.kind != EntryKind::Log {
            return false;
        }
        if self.events_only && entry.kind == EntryKind::Log {
            return false;
        }

        if let Some(min_level) = self.min_level
            && entry.kind == EntryKind::Log
            && entry.level.is_none_or(|l| l < min_level)
        {
            return false;
        }

        // Default noise filters (disabled by `-a` / `--all`, or overridden by explicit scope/include).
        if !self.all {
            if entry.provider.as_deref() == Some("_") && !self.explicitly_requests_underscore() {
                return false;
            }
            if entry.kind == EntryKind::Stats && !self.explicitly_requests_stats() {
                return false;
            }
        }

        // Positional `<scope>` filters (OR-ed across multiple scopes).
        if !self.scopes.is_empty() {
            let is_global_log =
                entry.kind == EntryKind::Log && entry.provider.is_none() && entry.path.is_none();
            if is_global_log {
                if !self.include_global_logs {
                    return false;
                }
            } else if !self.scopes.iter().any(|s| s.matches(entry)) {
                return false;
            }
        }

        // Explicit `-x` / negated `-i` exclusions (any match excludes).
        for rule in &self.excludes {
            let matched = rule.matches_positive(entry);
            if (!rule.negated && matched) || (rule.negated && !matched) {
                return false;
            }
        }

        // Explicit `-i` inclusions: OR within the same key, AND across different keys.
        if !self.includes.is_empty() {
            let mut by_key: HashMap<FilterKey, Vec<&FilterRule>> = HashMap::new();
            for rule in &self.includes {
                by_key.entry(rule.key).or_default().push(rule);
            }
            for rules in by_key.values() {
                let any_ok = rules.iter().any(|r| {
                    let m = r.matches_positive(entry);
                    if r.negated { !m } else { m }
                });
                if !any_ok {
                    return false;
                }
            }
        }

        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scope::parse_scope_with;
    use serde_json::json;
    use std::path::Path;

    fn make_entry(kind: EntryKind, provider: Option<&str>) -> TailEntry {
        TailEntry {
            at_ms: 1000,
            generation: Some(1),
            kind,
            level: (kind == EntryKind::Log).then_some(LogLevel::Info),
            provider: provider.map(str::to_string),
            facet: None,
            source: None,
            field: None,
            path: None,
            target: None,
            old: None,
            new: None,
            truncated: false,
            message: Some("msg".into()),
            raw_json: None,
        }
    }

    #[test]
    fn filter_default_hides_underscore_and_stats_but_keeps_facets_and_removals() {
        let mut fs = FilterSet {
            include_global_logs: true,
            ..Default::default()
        };

        // Default hides provider=_ and kind=stats.
        assert!(!fs.matches(&make_entry(EntryKind::Write, Some("_"))));
        assert!(!fs.matches(&make_entry(EntryKind::Stats, Some("git"))));

        // Default keeps facet writes and removals.
        let mut facet_removal = make_entry(EntryKind::Write, Some("myapp"));
        facet_removal.facet = Some(":comb:put".into());
        facet_removal.field = Some("job".into());
        facet_removal.old = Some(json!(1));
        facet_removal.new = None;
        assert!(fs.matches(&facet_removal));

        // `-a` / `--all` disables default noise filters.
        fs.all = true;
        assert!(fs.matches(&make_entry(EntryKind::Write, Some("_"))));
        assert!(fs.matches(&make_entry(EntryKind::Stats, Some("git"))));

        // Explicit `<scope>` targeting `_` overrides default `_` suppression.
        let cwd = Path::new("/tmp");
        let underscore_scope = FilterSet {
            scopes: vec![parse_scope_with("_", None, Some(cwd)).unwrap()],
            include_global_logs: true,
            ..Default::default()
        };
        assert!(underscore_scope.matches(&make_entry(EntryKind::Write, Some("_"))));

        // Global logs (provider = None) are included alongside `<scope>` unless `--no-global-logs`.
        let mut scoped = FilterSet {
            scopes: vec![parse_scope_with("git", None, Some(cwd)).unwrap()],
            include_global_logs: true,
            ..Default::default()
        };
        let global_log = make_entry(EntryKind::Log, None);
        let other_log = make_entry(EntryKind::Log, Some("mise"));
        assert!(scoped.matches(&global_log));
        assert!(!scoped.matches(&other_log));

        scoped.include_global_logs = false;
        assert!(!scoped.matches(&global_log));
    }

    #[test]
    fn filter_include_exclude_level_since_and_glob() {
        let fs = FilterSet {
            includes: vec![
                FilterRule::parse("provider=git*").unwrap(),
                FilterRule::parse("provider=mise").unwrap(),
                FilterRule::parse("text=branch").unwrap(),
            ],
            excludes: vec![FilterRule::parse("kind=log").unwrap()],
            min_level: Some(LogLevel::Warn),
            since_ms: Some(500),
            include_global_logs: true,
            ..Default::default()
        };

        let mut git_write = make_entry(EntryKind::Write, Some("github"));
        git_write.field = Some("branch".into());
        assert!(fs.matches(&git_write));

        // Fails --since
        let mut old_write = git_write.clone();
        old_write.at_ms = 499;
        assert!(!fs.matches(&old_write));

        // Excluded by -x kind=log
        let mut git_log = make_entry(EntryKind::Log, Some("git"));
        git_log.message = Some("branch updated".into());
        git_log.level = Some(LogLevel::Error);
        assert!(!fs.matches(&git_log));
    }

    #[test]
    fn path_scoped_log_without_provider_does_not_bypass_path_scope() {
        let mut fs = FilterSet {
            scopes: vec![parse_scope_with("/Users/me/proj", Some("/Users/me"), None).unwrap()],
            include_global_logs: true,
            ..Default::default()
        };

        let mut unrelated_path_log = make_entry(EntryKind::Log, None);
        unrelated_path_log.path = Some("/Users/me/other".into());
        assert!(!fs.matches(&unrelated_path_log));

        let mut matching_path_log = make_entry(EntryKind::Log, None);
        matching_path_log.path = Some("/Users/me/proj/sub".into());
        assert!(fs.matches(&matching_path_log));

        let truly_global_log = make_entry(EntryKind::Log, None);
        assert!(fs.matches(&truly_global_log));

        fs.include_global_logs = false;
        assert!(!fs.matches(&truly_global_log));
        assert!(fs.matches(&matching_path_log));
    }

    #[test]
    fn negated_exclude_stays_in_excludes_for_same_key_conjunction() {
        let args = Args {
            include: vec!["provider=mise".into()],
            exclude: vec!["provider!=git".into()],
            ..Default::default()
        };
        let cfg = TailConfig {
            lines: 100,
            max_scan_bytes: 1024,
            max_tui_entries: 1000,
            level: None,
            global_logs: true,
            socket: Path::new("/tmp/unused.sock").to_path_buf(),
            log_file: Path::new("/tmp/unused.log").to_path_buf(),
        };
        let fs = FilterSet::from_args_and_config(&args, &cfg, 1000).unwrap();

        assert_eq!(fs.excludes.len(), 1);
        assert!(fs.excludes[0].negated);
        assert!(!fs.matches(&make_entry(EntryKind::Write, Some("mise"))));
        assert!(!fs.matches(&make_entry(EntryKind::Write, Some("git"))));
        assert!(!fs.matches(&make_entry(EntryKind::Write, Some("other"))));
    }
}
