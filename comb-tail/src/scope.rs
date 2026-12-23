//! `<scope>` parser and matcher for `comb-tail`.

use crate::entry::{EntryKind, TailEntry};
use libbeachcomber::key::{self, Facet};
use std::path::{Component, Path, PathBuf};

/// Parsed positional `<scope>` filter (`<key>`, `<path>`, or `<key>@<path>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeSpec {
    pub raw: String,
    pub provider: Option<String>,
    pub facet: Option<Facet>,
    pub segments: Vec<String>,
    pub path: Option<String>,
}

/// Whether `entry_facet` matches `scope_facet` using canonical facet hierarchy.
///
/// For example, `:put` (`comb:put`) matches `:comb:put` and `:comb:put:persist`,
/// while `:comb:source` does not.
pub fn facet_matches(scope_facet: Facet, entry_facet: Option<&str>) -> bool {
    let Some(raw) = entry_facet else {
        return false;
    };
    let trimmed = raw.strip_prefix(':').unwrap_or(raw);
    let entry_canon = Facet::from_name(trimmed)
        .map(Facet::canonical_name)
        .unwrap_or(trimmed);
    let scope_canon = scope_facet.canonical_name();
    entry_canon == scope_canon
        || entry_canon
            .strip_prefix(scope_canon)
            .is_some_and(|rest| rest.starts_with(':'))
}

fn is_path_anchor(s: &str) -> bool {
    s == "."
        || s == ".."
        || s == "~"
        || s.starts_with('/')
        || s.starts_with("./")
        || s.starts_with("../")
        || s.starts_with("~/")
}

/// Split `<key>@<path>` only on the last `@` immediately followed by a path anchor.
fn split_key_and_path(raw: &str) -> (&str, Option<&str>) {
    for (idx, _) in raw.rmatch_indices('@') {
        let after = &raw[idx + 1..];
        if is_path_anchor(after) {
            return (&raw[..idx], Some(after));
        }
    }
    (raw, None)
}

/// Lexically normalize a path (collapsing `.` and `..`, trimming trailing `/` except root).
fn normalize_lexical(path: &Path) -> String {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    let s = out.to_string_lossy();
    if s.len() > 1 {
        s.trim_end_matches('/').to_string()
    } else if s.is_empty() {
        "/".to_string()
    } else {
        s.into_owned()
    }
}

fn resolve_scope_path(
    raw_path: &str,
    home: Option<&str>,
    cwd: Option<&Path>,
) -> Result<String, String> {
    let expanded = libbeachcomber::path::expand_tilde(raw_path, home).map_err(|e| e.to_string())?;
    let abs = if expanded.is_relative() {
        let base =
            cwd.ok_or_else(|| format!("cannot resolve relative path `{raw_path}` without cwd"))?;
        base.join(expanded)
    } else {
        expanded
    };
    Ok(normalize_lexical(&abs))
}

fn normalize_entry_path(p: &str) -> &str {
    if p.len() > 1 {
        p.trim_end_matches('/')
    } else {
        p
    }
}

fn path_matches(scope_path: &str, entry_path: Option<&str>) -> bool {
    let Some(ep) = entry_path else {
        return false;
    };
    let ep = normalize_entry_path(ep);
    if scope_path == "/" {
        return ep.starts_with('/');
    }
    ep == scope_path
        || ep
            .strip_prefix(scope_path)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn is_array_index_segment(seg: &str) -> bool {
    // Positive indices (`0`, `12`) return Some(idx) for any len; negative indices (`-1`)
    // return Some(_) when len is large enough.
    key::array_index(seg, usize::MAX).is_some()
}

impl ScopeSpec {
    /// Whether `entry` matches this scope.
    pub fn matches(&self, entry: &TailEntry) -> bool {
        if let Some(scope_path) = &self.path
            && !path_matches(scope_path, entry.path.as_deref())
        {
            return false;
        }

        if let Some(scope_provider) = &self.provider
            && entry.provider.as_deref() != Some(scope_provider.as_str())
        {
            return false;
        }

        if let Some(scope_facet) = self.facet
            && !facet_matches(scope_facet, entry.facet.as_deref())
        {
            return false;
        }

        if !self.segments.is_empty() {
            match entry.field.as_deref() {
                None => {
                    // Provider-scoped logs and coarse older-daemon writes have no field.
                    // Allow them when no facet was requested; reject other fieldless events.
                    if !matches!(entry.kind, EntryKind::Log | EntryKind::Write) {
                        return false;
                    }
                }
                Some("*") => {
                    // Bulk-removal / truncation wildcard matches any descendant scope.
                }
                Some(ef) => {
                    let entry_segs: Vec<String> =
                        key::segments(ef).into_iter().map(String::from).collect();

                    // 1. Exact or descendant match: entry is at or below scope.
                    if entry_segs.len() >= self.segments.len()
                        && entry_segs[..self.segments.len()] == self.segments[..]
                    {
                        return true;
                    }

                    // 2. Entry is an ancestor of scope:
                    if self.segments.len() > entry_segs.len()
                        && self.segments[..entry_segs.len()] == entry_segs[..]
                    {
                        // 2a. Array index scope (e.g. `myapp.items[0]`) matches whole-array write `myapp.items`.
                        if is_array_index_segment(&self.segments[entry_segs.len()]) {
                            return true;
                        }
                        // 2b. Bulk-removal or truncated parent summary matches descendant scope.
                        if entry.truncated || (entry.old.is_some() && entry.new.is_none()) {
                            return true;
                        }
                    }

                    return false;
                }
            }
        }

        true
    }
}

/// Parse a `<scope>` argument using the process's `$HOME` and current directory.
pub fn parse_scope(raw: &str) -> Result<ScopeSpec, String> {
    let home = std::env::var("HOME").ok();
    let cwd = std::env::current_dir().ok();
    parse_scope_with(raw, home.as_deref(), cwd.as_deref())
}

/// Parse a `<scope>` argument with explicit `home` and `cwd` (deterministic for tests).
pub fn parse_scope_with(
    raw: &str,
    home: Option<&str>,
    cwd: Option<&Path>,
) -> Result<ScopeSpec, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("scope cannot be empty".to_string());
    }

    // Path-only scope.
    if is_path_anchor(trimmed) {
        let path = resolve_scope_path(trimmed, home, cwd)?;
        return Ok(ScopeSpec {
            raw: trimmed.to_string(),
            provider: None,
            facet: None,
            segments: Vec::new(),
            path: Some(path),
        });
    }

    let (key_part, path_part) = split_key_and_path(trimmed);
    if key_part.is_empty() {
        return Err(format!("invalid scope `{trimmed}`: missing key before `@`"));
    }

    let (head, segments) = key::parse_key(key_part)?;
    let (base, facet) = key::split_facet(head)?;
    let path = match path_part {
        Some(p) => Some(resolve_scope_path(p, home, cwd)?),
        None => None,
    };

    Ok(ScopeSpec {
        raw: trimmed.to_string(),
        provider: Some(base.to_string()),
        facet,
        segments,
        path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn write_entry(
        provider: &str,
        facet: Option<&str>,
        field: Option<&str>,
        path: Option<&str>,
    ) -> TailEntry {
        TailEntry {
            at_ms: 1000,
            generation: Some(1),
            kind: EntryKind::Write,
            level: None,
            provider: Some(provider.into()),
            facet: facet.map(str::to_string),
            source: None,
            field: field.map(str::to_string),
            path: path.map(str::to_string),
            target: None,
            old: None,
            new: Some(json!("v")),
            truncated: false,
            message: None,
            raw_json: None,
        }
    }

    #[test]
    fn scope_parses_at_in_key_vs_path_anchor() {
        let cwd = Path::new("/Users/me/work");
        let home = Some("/Users/me");

        // `@` inside a valid bare key segment stays key-only.
        let key_only = parse_scope_with("mise.npm:@scope/pkg", home, Some(cwd)).unwrap();
        assert_eq!(key_only.provider.as_deref(), Some("mise"));
        assert_eq!(key_only.segments, vec!["npm:@scope/pkg"]);
        assert_eq!(key_only.path, None);

        // `@` followed by a path anchor (`~/proj`) splits into key + path.
        let key_and_path = parse_scope_with("mise.npm:@scope/pkg@~/proj", home, Some(cwd)).unwrap();
        assert_eq!(key_and_path.provider.as_deref(), Some("mise"));
        assert_eq!(key_and_path.segments, vec!["npm:@scope/pkg"]);
        assert_eq!(key_and_path.path.as_deref(), Some("/Users/me/proj"));

        // `.` parses as path-only cwd.
        let dot = parse_scope_with(".", home, Some(cwd)).unwrap();
        assert_eq!(dot.provider, None);
        assert!(dot.segments.is_empty());
        assert_eq!(dot.path.as_deref(), Some("/Users/me/work"));
    }

    #[test]
    fn scope_handles_quoted_keys_facet_aliases_arrays_and_bulk_removals() {
        let cwd = Path::new("/Users/me/work");
        let home = Some("/Users/me");

        // Quoted key with dot inside segment.
        let quoted = parse_scope_with("myapp['a.b']", home, Some(cwd)).unwrap();
        assert_eq!(quoted.provider.as_deref(), Some("myapp"));
        assert_eq!(quoted.segments, vec!["a.b"]);
        assert!(quoted.matches(&write_entry("myapp", None, Some("['a.b']"), None)));
        assert!(!quoted.matches(&write_entry("myapp", None, Some("a.b"), None)));

        // Facet alias `:put` matches `:comb:put` and `:comb:put:persist`, not `:comb:source`.
        let facet_scope = parse_scope_with("myapp:put", home, Some(cwd)).unwrap();
        assert!(facet_scope.matches(&write_entry("myapp", Some(":comb:put"), Some("x"), None)));
        assert!(facet_scope.matches(&write_entry(
            "myapp",
            Some(":comb:put:persist"),
            Some("x"),
            None
        )));
        assert!(!facet_scope.matches(&write_entry("myapp", Some(":comb:source"), Some("x"), None)));

        // Array index scope `myapp.items[0]` matches whole-array mutation at `myapp.items`.
        let arr_scope = parse_scope_with("myapp.items[0]", home, Some(cwd)).unwrap();
        assert!(arr_scope.matches(&write_entry("myapp", None, Some("items"), None)));
        assert!(!arr_scope.matches(&write_entry("myapp", None, Some("other"), None)));

        // Bulk-removal summary at `myapp.sub` or `*` matches descendant scope `myapp.sub.leaf`.
        let leaf_scope = parse_scope_with("myapp.sub.leaf", home, Some(cwd)).unwrap();
        let mut parent_removal = write_entry("myapp", None, Some("sub"), None);
        parent_removal.old = Some(json!({"leaf": 1}));
        parent_removal.new = None;
        parent_removal.truncated = true;
        assert!(leaf_scope.matches(&parent_removal));

        let mut wildcard_summary = write_entry("myapp", None, Some("*"), None);
        wildcard_summary.truncated = true;
        assert!(leaf_scope.matches(&wildcard_summary));
    }

    #[test]
    fn scope_path_matching_respects_directory_boundaries() {
        let scope = parse_scope_with("/Users/me/proj", Some("/Users/me"), None).unwrap();
        assert!(scope.matches(&write_entry(
            "git",
            None,
            Some("branch"),
            Some("/Users/me/proj")
        )));
        assert!(scope.matches(&write_entry(
            "git",
            None,
            Some("branch"),
            Some("/Users/me/proj/sub")
        )));
        assert!(!scope.matches(&write_entry(
            "git",
            None,
            Some("branch"),
            Some("/Users/me/proj2")
        )));
        assert!(!scope.matches(&write_entry("git", None, Some("branch"), None)));
    }
}
