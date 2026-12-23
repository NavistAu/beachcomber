//! Segment-aware resource pattern parsing and matching for `:acl` policies.
//!
//! Grammar:
//! ```text
//! [!] <provider-glob>[:<facet-glob>][.<field-pattern>][@<path-glob>]
//! ```
//!
//! - Bracket-aware `@<path>` split: splits at the last `@` outside `['...']` / `["..."]`.
//! - Brace expansion `{a,b}` capped at [`MAX_BRACE_EXPANSIONS`] (64) per pattern.
//! - Facet shorthands normalize via [`crate::key::Facet::from_name`] to canonical names.
//! - Field segments are parsed via [`crate::key::parse_key`] and matched segment-by-segment
//!   (`*` matches 1 segment, `**` matches 0+ segments, no `.field` matches bare root `""`).
//! - Gitignore-style `!` negation is evaluated in order within a single rule's `resource` list.

use crate::key::{Facet, head_of, parse_key, segments};
use std::borrow::Cow;

/// Maximum number of expanded patterns produced by brace expansion for a single resource entry.
pub const MAX_BRACE_EXPANSIONS: usize = 64;

/// Normalize a facet name (shorthand or canonical) to its canonical form when known.
pub fn normalize_facet(facet: &str) -> Cow<'_, str> {
    match Facet::from_name(facet) {
        Some(f) => Cow::Borrowed(f.canonical_name()),
        None => Cow::Borrowed(facet),
    }
}

/// One expanded, pre-compiled resource target (without `!` negation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledTarget {
    pub provider: String,
    pub facet: Option<String>,
    pub field_segments: Vec<String>,
    pub path: Option<String>,
}

/// One entry from a rule's `resource` list, pre-compiled after brace expansion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledResourcePattern {
    pub negated: bool,
    pub targets: Vec<CompiledTarget>,
}

impl CompiledResourcePattern {
    /// Parse, brace-expand (capped at [`MAX_BRACE_EXPANSIONS`]), and compile a single
    /// resource pattern string.
    pub fn compile(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("empty resource pattern".to_string());
        }
        let (negated, rest) = match trimmed.strip_prefix('!') {
            Some(r) => (true, r),
            None => (false, trimmed),
        };
        if rest.is_empty() {
            return Err("empty resource pattern after '!'".to_string());
        }

        let (key_part, path_part) = split_at_path(rest)?;
        if key_part.is_empty() {
            return Err(format!("missing key pattern before '@' in '{raw}'"));
        }

        let expanded_keys = expand_braces(key_part, MAX_BRACE_EXPANSIONS)?;
        let expanded_paths: Vec<Option<String>> = match path_part {
            None => vec![None],
            Some(p) => {
                let paths = expand_braces(p, MAX_BRACE_EXPANSIONS)?;
                paths.into_iter().map(Some).collect()
            }
        };

        let total = expanded_keys.len().saturating_mul(expanded_paths.len());
        if total > MAX_BRACE_EXPANSIONS {
            return Err(format!(
                "brace expansion cap ({MAX_BRACE_EXPANSIONS}) exceeded in resource pattern '{raw}'"
            ));
        }

        let mut targets = Vec::with_capacity(total);
        for key_pat in &expanded_keys {
            let (provider, facet, field_segments) = parse_key_pattern(key_pat)?;
            for path_pat in &expanded_paths {
                targets.push(CompiledTarget {
                    provider: provider.clone(),
                    facet: facet.clone(),
                    field_segments: field_segments.clone(),
                    path: path_pat.clone(),
                });
            }
        }

        Ok(Self { negated, targets })
    }

    /// Whether any expanded target in this pattern matches the request coordinates.
    pub fn matches(
        &self,
        provider: &str,
        canonical_facet: Option<&str>,
        field_segs: &[Cow<'_, str>],
        path: Option<&str>,
    ) -> bool {
        self.targets
            .iter()
            .any(|t| t.matches(provider, canonical_facet, field_segs, path))
    }
}

impl CompiledTarget {
    pub fn matches(
        &self,
        provider: &str,
        canonical_facet: Option<&str>,
        field_segs: &[Cow<'_, str>],
        path: Option<&str>,
    ) -> bool {
        if !glob_match(&self.provider, provider) {
            return false;
        }
        if let Some(pat_facet) = &self.facet {
            match canonical_facet {
                Some(req_facet) => {
                    if !glob_match(pat_facet, req_facet) {
                        return false;
                    }
                }
                None => {
                    if !glob_match(pat_facet, "") {
                        return false;
                    }
                }
            }
        }
        if !match_segments(&self.field_segments, field_segs) {
            return false;
        }
        matches_path(self.path.as_deref(), path)
    }
}

/// Evaluate a list of compiled resource patterns in order with gitignore-style `!` negation.
pub fn matches_resource_list(
    patterns: &[CompiledResourcePattern],
    provider: &str,
    facet: Option<&str>,
    field: &str,
    path: Option<&str>,
) -> bool {
    let canonical_facet = facet.map(normalize_facet);
    let field_segs = segments(field);
    let mut matched = false;
    for pat in patterns {
        if pat.matches(provider, canonical_facet.as_deref(), &field_segs, path) {
            matched = !pat.negated;
        }
    }
    matched
}

/// Split at the last `@` that occurs outside quoted bracket segments (`['...']` / `["..."]`).
pub fn split_at_path(input: &str) -> Result<(&str, Option<&str>), String> {
    let mut chars = input.char_indices().peekable();
    let mut last_at: Option<usize> = None;

    while let Some((i, c)) = chars.next() {
        match c {
            '[' => {
                // Skip over quoted bracket segment if next char is ' or ".
                if let Some(&(_, quote)) = chars.peek()
                    && (quote == '\'' || quote == '"')
                {
                    chars.next();
                    let mut closed = false;
                    while let Some((_, qc)) = chars.next() {
                        if qc == '\\' {
                            let _ = chars.next();
                        } else if qc == quote {
                            closed = true;
                            break;
                        }
                    }
                    if !closed {
                        return Err(format!("unterminated quoted bracket in pattern '{input}'"));
                    }
                }
            }
            '@' => {
                last_at = Some(i);
            }
            _ => {}
        }
    }

    match last_at {
        None => Ok((input, None)),
        Some(idx) => {
            let path = &input[idx + 1..];
            if path.is_empty() {
                return Err(format!("empty path after '@' in pattern '{input}'"));
            }
            Ok((&input[..idx], Some(path)))
        }
    }
}

/// Expand `{a,b}` brace groups outside quoted bracket segments, enforcing `cap`.
pub fn expand_braces(input: &str, cap: usize) -> Result<Vec<String>, String> {
    let mut results = vec![String::new()];
    expand_braces_into(input, cap, &mut results)?;
    Ok(results)
}

fn expand_braces_into(input: &str, cap: usize, results: &mut Vec<String>) -> Result<(), String> {
    let bytes = input.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        // Preserve quoted bracket segments verbatim.
        if bytes[i] == b'['
            && i + 1 < bytes.len()
            && (bytes[i + 1] == b'\'' || bytes[i + 1] == b'"')
        {
            let quote = bytes[i + 1];
            let start = i;
            i += 2;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                } else if bytes[i] == quote {
                    i += 1;
                    closed = true;
                    break;
                } else {
                    i += 1;
                }
            }
            if !closed {
                return Err(format!("unterminated quoted bracket in pattern '{input}'"));
            }
            let slice = &input[start..i];
            for r in results.iter_mut() {
                r.push_str(slice);
            }
            continue;
        }

        match bytes[i] {
            b'{' => {
                // Find matching '}' at depth 0, splitting top-level alternatives by ','.
                let group_start = i + 1;
                let mut depth = 1usize;
                let mut j = group_start;
                let mut alts = Vec::new();
                let mut alt_start = group_start;

                while j < bytes.len() && depth > 0 {
                    if bytes[j] == b'['
                        && j + 1 < bytes.len()
                        && (bytes[j + 1] == b'\'' || bytes[j + 1] == b'"')
                    {
                        let quote = bytes[j + 1];
                        j += 2;
                        while j < bytes.len() {
                            if bytes[j] == b'\\' && j + 1 < bytes.len() {
                                j += 2;
                            } else if bytes[j] == quote {
                                j += 1;
                                break;
                            } else {
                                j += 1;
                            }
                        }
                        continue;
                    }
                    match bytes[j] {
                        b'{' => depth += 1,
                        b'}' => {
                            depth -= 1;
                            if depth == 0 {
                                alts.push(&input[alt_start..j]);
                            }
                        }
                        b',' if depth == 1 => {
                            alts.push(&input[alt_start..j]);
                            alt_start = j + 1;
                        }
                        _ => {}
                    }
                    j += 1;
                }

                if depth != 0 {
                    return Err(format!("unmatched '{{' in pattern '{input}'"));
                }
                if alts.len() == 1 && alts[0].is_empty() {
                    return Err(format!("empty brace group '{{}}' in pattern '{input}'"));
                }

                let mut expanded_alts = Vec::new();
                for alt in alts {
                    let sub = expand_braces(alt, cap)?;
                    if expanded_alts.len().saturating_add(sub.len()) > cap {
                        return Err(format!(
                            "brace expansion cap ({cap}) exceeded in pattern '{input}'"
                        ));
                    }
                    expanded_alts.extend(sub);
                }

                let new_len = results.len().saturating_mul(expanded_alts.len());
                if new_len > cap {
                    return Err(format!(
                        "brace expansion cap ({cap}) exceeded in pattern '{input}'"
                    ));
                }

                let mut next = Vec::with_capacity(new_len);
                for prefix in results.iter() {
                    for alt in &expanded_alts {
                        let mut s = String::with_capacity(prefix.len() + alt.len());
                        s.push_str(prefix);
                        s.push_str(alt);
                        next.push(s);
                    }
                }
                *results = next;
                i = j;
            }
            b'}' => {
                return Err(format!("unmatched '}}' in pattern '{input}'"));
            }
            _ => {
                let start = i;
                // Advance to next UTF-8 char boundary.
                let ch = input[i..].chars().next().unwrap();
                i += ch.len_utf8();
                let slice = &input[start..i];
                for r in results.iter_mut() {
                    r.push_str(slice);
                }
            }
        }
    }

    Ok(())
}

/// Parse an expanded key pattern (no `!`, no `@path`, no `{}`) into
/// `(provider_glob, canonical_facet_glob, field_segments)`.
fn parse_key_pattern(pattern: &str) -> Result<(String, Option<String>, Vec<String>), String> {
    let head = head_of(pattern);
    if head.is_empty() {
        return Err(format!("empty head in resource pattern '{pattern}'"));
    }
    let tail = &pattern[head.len()..];

    let (provider, facet) = match head.split_once(':') {
        Some((p, f)) => {
            if p.is_empty() || f.is_empty() {
                return Err(format!(
                    "invalid head '{head}' in resource pattern '{pattern}'"
                ));
            }
            let norm = if f.contains(['*', '?']) {
                f.to_string()
            } else {
                normalize_facet(f).into_owned()
            };
            (p.to_string(), Some(norm))
        }
        None => (head.to_string(), None),
    };

    let field_segments = if tail.is_empty() {
        Vec::new()
    } else {
        // Reuse key::parse_key with a safe dummy head so all quoting/escaping rules match comb keys.
        let synthetic = format!("x{tail}");
        let (_, segs) = parse_key(&synthetic)
            .map_err(|_| format!("invalid field pattern in resource '{pattern}'"))?;
        segs
    };

    Ok((provider, facet, field_segments))
}

/// Segment-aware matching: `*` matches 1 segment (or wildcard within a segment),
/// `**` matches 0 or more segments.
pub fn match_segments(pattern: &[String], target: &[Cow<'_, str>]) -> bool {
    let m = pattern.len();
    let n = target.len();
    let mut dp = vec![vec![false; n + 1]; m + 1];
    dp[m][n] = true;

    for pi in (0..m).rev() {
        if pattern[pi] == "**" {
            // `**` matches 0 segments or consumes 1+ segments.
            for ri in (0..=n).rev() {
                dp[pi][ri] = dp[pi + 1][ri] || (ri < n && dp[pi][ri + 1]);
            }
        } else {
            for ri in 0..n {
                if glob_match(&pattern[pi], &target[ri]) {
                    dp[pi][ri] = dp[pi + 1][ri + 1];
                }
            }
        }
    }

    dp[0][0]
}

/// Match a path against a cascading `@<path>` pattern.
///
/// - `None` or `Some("~")` cascades to every path.
/// - `Some("~/ws/prod")` matches `~/ws/prod` and any child beneath it.
/// - Patterns containing `*` or `?` match the path or any ancestor directory prefix.
pub fn matches_path(pattern: Option<&str>, req_path: Option<&str>) -> bool {
    let Some(raw_pat) = pattern else {
        return true;
    };
    let pat = trim_trailing_slash(raw_pat);
    if pat == "~" {
        return true;
    }

    let Some(raw_req) = req_path else {
        // Global request (`~`): only matches `~` (handled above) or wildcard matching `~`.
        return glob_match(pat, "~");
    };

    let compacted_req: Cow<'_, str> = if pat.starts_with('~') && !raw_req.starts_with('~') {
        Cow::Owned(crate::path::Home::from_env().compact(raw_req))
    } else {
        Cow::Borrowed(raw_req)
    };
    let req = trim_trailing_slash(&compacted_req);

    if pat == "/" {
        return req.starts_with('/');
    }

    if pat.contains(['*', '?']) {
        if glob_match(pat, req) {
            return true;
        }
        // Cascade: check whether any ancestor directory prefix of `req` matches `pat`.
        let mut cursor = req;
        while let Some(slash) = cursor.rfind('/') {
            let parent = if slash == 0 { "/" } else { &cursor[..slash] };
            if glob_match(pat, parent) {
                return true;
            }
            if slash == 0 {
                break;
            }
            cursor = parent;
        }
        false
    } else {
        req == pat || req.strip_prefix(pat).is_some_and(|r| r.starts_with('/'))
    }
}

fn trim_trailing_slash(p: &str) -> &str {
    if p == "/" {
        "/"
    } else {
        p.trim_end_matches('/')
    }
}

/// Simple O(N*M) wildcard matcher supporting `*` (0+ chars) and `?` (1 char).
pub fn glob_match(pattern: &str, text: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti: usize = 0;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }

    pi == p.len()
}
