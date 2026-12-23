//! Bounded recursive leaf diffing for cache change events.

use crate::cache::Origin;
use crate::provider::Value;
use libbeachcomber::key::Facet;
use libbeachcomber::protocol::FieldChange;
use std::collections::{BTreeSet, HashMap};

/// Overhead reserved for a trailing truncated summary [`FieldChange`].
const SUMMARY_RESERVE_BYTES: usize = 192;

/// Budgets enforced *during* diff traversal so large writes stay bounded in
/// CPU and memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiffLimits {
    pub max_changes_per_event: usize,
    pub max_value_bytes: usize,
    pub max_event_bytes: usize,
}

impl Default for DiffLimits {
    fn default() -> Self {
        Self {
            max_changes_per_event: 32,
            max_value_bytes: 4096,
            max_event_bytes: 16384,
        }
    }
}

impl From<&crate::config::EventsConfig> for DiffLimits {
    fn from(cfg: &crate::config::EventsConfig) -> Self {
        Self {
            max_changes_per_event: cfg.max_changes_per_event,
            max_value_bytes: cfg.max_value_bytes,
            max_event_bytes: cfg.max_event_bytes,
        }
    }
}

/// Shared state for accumulating changes across one or more facets within a
/// single event's count and byte budgets.
pub(crate) struct DiffBudget {
    limits: DiffLimits,
    changes: Vec<FieldChange>,
    used_bytes: usize,
    stopped: bool,
    last_facet: Option<String>,
    last_source: Option<String>,
}

impl DiffBudget {
    pub(crate) fn new(limits: DiffLimits) -> Self {
        Self {
            limits,
            changes: Vec::new(),
            used_bytes: 0,
            stopped: false,
            last_facet: None,
            last_source: None,
        }
    }

    pub(crate) fn is_stopped(&self) -> bool {
        self.stopped
    }

    fn note_origin(&mut self, facet: &str, source: Option<&str>) {
        if !facet.is_empty() {
            self.last_facet = Some(facet.to_string());
        } else {
            self.last_facet = None;
        }
        self.last_source = source.map(str::to_string);
    }

    fn stop_with_summary(&mut self, facet: &str, source: Option<&str>) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        self.changes.push(FieldChange {
            field: "...".to_string(),
            facet: non_empty_owned(facet).or_else(|| self.last_facet.clone()),
            source: source
                .map(str::to_string)
                .or_else(|| self.last_source.clone()),
            old: None,
            new: Some(serde_json::Value::String("truncated".to_string())),
            truncated: true,
        });
    }

    /// Record one changed leaf, enforcing count and byte budgets before
    /// converting values to JSON. Returns `false` once the budget is reached
    /// and traversal must stop.
    fn push_leaf(
        &mut self,
        field: String,
        old: Option<&Value>,
        new: Option<&Value>,
        facet: &str,
        source: Option<&str>,
    ) -> bool {
        if self.stopped {
            return false;
        }
        if self.limits.max_changes_per_event == 0 {
            self.stop_with_summary(facet, source);
            return false;
        }
        if self.changes.len() >= self.limits.max_changes_per_event {
            self.stop_with_summary(facet, source);
            return false;
        }

        let overhead = 48
            + json_string_len(&field)
            + if facet.is_empty() {
                0
            } else {
                facet.len() + 12
            }
            + source.map_or(0, |s| s.len() + 12);

        let event_cap = self
            .limits
            .max_event_bytes
            .saturating_sub(SUMMARY_RESERVE_BYTES);
        if !self.changes.is_empty() && self.used_bytes + overhead > event_cap {
            self.stop_with_summary(facet, source);
            return false;
        }

        let remaining = event_cap.saturating_sub(self.used_bytes + overhead);
        let value_budget = self.limits.max_value_bytes.min(if self.changes.is_empty() {
            (remaining / 2).max(2)
        } else {
            remaining
        });

        let mut truncated = false;
        let mut total_val_bytes = 0usize;

        let old_json = if let Some(v) = old {
            let per_side = if new.is_some() {
                value_budget.min(remaining / 2).max(2)
            } else {
                value_budget
            };
            let (jv, bytes, trunc) = bounded_json(v, per_side);
            total_val_bytes += bytes;
            truncated |= trunc;
            Some(jv)
        } else {
            None
        };

        let new_json = if let Some(v) = new {
            let per_side = if old.is_some() {
                let left = remaining.saturating_sub(total_val_bytes);
                if !self.changes.is_empty() && left < 2 {
                    self.stop_with_summary(facet, source);
                    return false;
                }
                self.limits.max_value_bytes.min(left.max(2))
            } else {
                value_budget
            };
            let (jv, bytes, trunc) = bounded_json(v, per_side);
            total_val_bytes += bytes;
            truncated |= trunc;
            Some(jv)
        } else {
            None
        };

        let entry_bytes = overhead + total_val_bytes;
        if !self.changes.is_empty() && self.used_bytes + entry_bytes > event_cap {
            self.stop_with_summary(facet, source);
            return false;
        }

        self.used_bytes += entry_bytes;
        self.note_origin(facet, source);
        self.changes.push(FieldChange {
            field,
            facet: non_empty_owned(facet),
            source: source.map(str::to_string),
            old: old_json,
            new: new_json,
            truncated,
        });
        true
    }

    pub(crate) fn finish(self) -> Vec<FieldChange> {
        self.changes
    }
}

/// Canonical facet label for a write stored under `(namespace, origin)`.
pub(crate) fn stored_facet(namespace: &str, origin: &Origin) -> &'static str {
    match libbeachcomber::key::split_facet(namespace) {
        Ok((_, None | Some(Facet::Comb))) => match origin {
            Origin::Source(_) => Facet::Source.canonical_name(),
            Origin::Put => Facet::Put.canonical_name(),
            Origin::Persist => Facet::Persist.canonical_name(),
            Origin::Config(_) => Facet::Config.canonical_name(),
            Origin::Memo => Facet::Memo.canonical_name(),
            Origin::Computed(_) => Facet::Comb.canonical_name(),
        },
        Ok((_, Some(Facet::Final))) => match origin {
            Origin::Put => Facet::FinalPut.canonical_name(),
            Origin::Persist => Facet::FinalPersist.canonical_name(),
            _ => Facet::Final.canonical_name(),
        },
        Ok((_, Some(Facet::Template))) => match origin {
            Origin::Put => Facet::TemplatePut.canonical_name(),
            Origin::Persist => Facet::TemplatePersist.canonical_name(),
            Origin::Config(_) => Facet::TemplateConfig.canonical_name(),
            _ => Facet::Template.canonical_name(),
        },
        Ok((_, Some(facet))) => facet.canonical_name(),
        Err(_) => Facet::Comb.canonical_name(),
    }
}

/// Diff two top-level field maps into bounded canonical leaf [`FieldChange`]s.
pub fn diff_maps(
    old: &HashMap<String, Value>,
    new: &HashMap<String, Value>,
    facet: &str,
    source: Option<&str>,
    limits: &DiffLimits,
) -> Vec<FieldChange> {
    let mut budget = DiffBudget::new(*limits);
    diff_maps_into(old, new, facet, source, &mut budget);
    budget.finish()
}

/// Append bounded leaf diffs between `old` and `new` maps into `budget`.
pub(crate) fn diff_maps_into(
    old: &HashMap<String, Value>,
    new: &HashMap<String, Value>,
    facet: &str,
    source: Option<&str>,
    budget: &mut DiffBudget,
) {
    diff_objects("", old, new, facet, source, budget);
}

/// Append bounded leaf diffs between `old` and `new` values rooted at
/// canonical address `path` into `budget`.
pub(crate) fn diff_at_into(
    path: &str,
    old: Option<&Value>,
    new: Option<&Value>,
    facet: &str,
    source: Option<&str>,
    budget: &mut DiffBudget,
) {
    if budget.is_stopped() {
        return;
    }
    match (old, new) {
        (None, None) => {}
        (Some(Value::Object(o)), Some(Value::Object(n))) => {
            if o.is_empty() && n.is_empty() {
                return;
            }
            diff_objects(path, o, n, facet, source, budget);
        }
        (None, Some(Value::Object(n))) if !n.is_empty() => {
            let empty = HashMap::new();
            diff_objects(path, &empty, n, facet, source, budget);
        }
        (Some(Value::Object(o)), None) if !o.is_empty() => {
            let empty = HashMap::new();
            diff_objects(path, o, &empty, facet, source, budget);
        }
        (Some(a), Some(b)) if a == b => {}
        (a, b) => {
            budget.push_leaf(path.to_string(), a, b, facet, source);
        }
    }
}

fn diff_objects(
    prefix: &str,
    old: &HashMap<String, Value>,
    new: &HashMap<String, Value>,
    facet: &str,
    source: Option<&str>,
    budget: &mut DiffBudget,
) {
    if budget.is_stopped() {
        return;
    }
    let keys: BTreeSet<&str> = old.keys().chain(new.keys()).map(String::as_str).collect();
    for key in keys {
        if budget.is_stopped() {
            return;
        }
        let child_path = libbeachcomber::key::push(prefix, key);
        diff_at_into(
            &child_path,
            old.get(key),
            new.get(key),
            facet,
            source,
            budget,
        );
    }
}

fn non_empty_owned(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_string())
}

/// JSON-encoded byte length of a single character inside quotes.
fn json_char_len(c: char) -> usize {
    match c {
        '"' | '\\' | '\x08' | '\x0c' | '\n' | '\r' | '\t' => 2,
        c if (c as u32) < 0x20 => 6,
        c => c.len_utf8(),
    }
}

fn json_string_len(s: &str) -> usize {
    2 + s.chars().map(json_char_len).sum::<usize>()
}

/// Convert `value` into `serde_json::Value` while enforcing `max_bytes` during
/// traversal so oversized strings, arrays, and objects are never fully
/// serialized first. Returns `(json_value, encoded_bytes, truncated)`.
fn bounded_json(value: &Value, max_bytes: usize) -> (serde_json::Value, usize, bool) {
    match value {
        Value::Bool(b) => (serde_json::Value::Bool(*b), if *b { 4 } else { 5 }, false),
        Value::Int(n) => {
            let len = n.to_string().len();
            (serde_json::json!(*n), len, false)
        }
        Value::Float(f) => {
            if let Some(num) = serde_json::Number::from_f64(*f) {
                let len = num.to_string().len();
                (serde_json::Value::Number(num), len, false)
            } else {
                let s = f.to_string();
                let len = json_string_len(&s);
                (serde_json::Value::String(s), len, false)
            }
        }
        Value::String(s) => bounded_string(s, max_bytes),
        Value::Array(items) => {
            if max_bytes < 2 {
                return (serde_json::Value::Array(Vec::new()), 2, true);
            }
            let mut out = Vec::new();
            let mut used = 2usize; // '[' and ']'
            let mut truncated = false;
            for (i, item) in items.iter().enumerate() {
                let comma = usize::from(i > 0);
                if used + comma >= max_bytes {
                    truncated = true;
                    break;
                }
                let avail = max_bytes - used - comma;
                if avail < 2 {
                    truncated = true;
                    break;
                }
                let (elem_json, elem_bytes, elem_trunc) = bounded_json(item, avail);
                if used + comma + elem_bytes > max_bytes {
                    truncated = true;
                    break;
                }
                used += comma + elem_bytes;
                out.push(elem_json);
                if elem_trunc {
                    truncated = true;
                    break;
                }
            }
            (serde_json::Value::Array(out), used, truncated)
        }
        Value::Object(map) => {
            if max_bytes < 2 {
                return (serde_json::Value::Object(serde_json::Map::new()), 2, true);
            }
            let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
            keys.sort_unstable();
            let mut out = serde_json::Map::new();
            let mut used = 2usize; // '{' and '}'
            let mut truncated = false;
            for (i, key) in keys.into_iter().enumerate() {
                let comma = usize::from(i > 0);
                let key_overhead = comma + json_string_len(key) + 1; // ':'
                if used + key_overhead >= max_bytes {
                    truncated = true;
                    break;
                }
                let avail = max_bytes - used - key_overhead;
                if avail < 2 {
                    truncated = true;
                    break;
                }
                let (val_json, val_bytes, val_trunc) = bounded_json(&map[key], avail);
                if used + key_overhead + val_bytes > max_bytes {
                    truncated = true;
                    break;
                }
                used += key_overhead + val_bytes;
                out.insert(key.to_string(), val_json);
                if val_trunc {
                    truncated = true;
                    break;
                }
            }
            (serde_json::Value::Object(out), used, truncated)
        }
    }
}

fn bounded_string(s: &str, max_bytes: usize) -> (serde_json::Value, usize, bool) {
    if max_bytes < 2 {
        return (serde_json::Value::String(String::new()), 2, true);
    }
    let mut used = 2usize; // opening and closing quotes
    let mut end = 0usize;
    let mut truncated = false;
    for (idx, c) in s.char_indices() {
        let clen = json_char_len(c);
        if used + clen > max_bytes {
            truncated = true;
            break;
        }
        used += clen;
        end = idx + c.len_utf8();
    }
    if !truncated {
        (serde_json::Value::String(s.to_string()), used, false)
    } else {
        (serde_json::Value::String(s[..end].to_string()), used, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(pairs: Vec<(&str, Value)>) -> Value {
        Value::Object(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }

    #[test]
    fn diff_maps_recursively_flattens_nested_objects_and_quotes_dotted_keys() {
        let old = HashMap::from([
            (
                "a".to_string(),
                obj(vec![("b", Value::Int(1)), ("same", Value::Bool(true))]),
            ),
            ("a.b".to_string(), Value::String("old-dotted".into())),
            (
                "list".to_string(),
                Value::Array(vec![Value::Int(1), Value::Int(2)]),
            ),
        ]);
        let new = HashMap::from([
            (
                "a".to_string(),
                obj(vec![("b", Value::Int(2)), ("same", Value::Bool(true))]),
            ),
            ("a.b".to_string(), Value::String("new-dotted".into())),
            (
                "list".to_string(),
                Value::Array(vec![Value::Int(1), Value::Int(3), Value::Int(4)]),
            ),
        ]);

        let changes = diff_maps(
            &old,
            &new,
            "comb:source",
            Some("source(head)"),
            &DiffLimits::default(),
        );
        assert_eq!(changes.len(), 3, "got {changes:?}");

        let by_field: HashMap<&str, &FieldChange> =
            changes.iter().map(|c| (c.field.as_str(), c)).collect();

        let nested = by_field["a.b"];
        assert_eq!(nested.facet.as_deref(), Some("comb:source"));
        assert_eq!(nested.source.as_deref(), Some("source(head)"));
        assert_eq!(nested.old, Some(serde_json::json!(1)));
        assert_eq!(nested.new, Some(serde_json::json!(2)));
        assert!(!nested.truncated);

        let quoted = by_field["['a.b']"];
        assert_eq!(quoted.old, Some(serde_json::json!("old-dotted")));
        assert_eq!(quoted.new, Some(serde_json::json!("new-dotted")));
        assert!(!quoted.truncated);

        let list = by_field["list"];
        assert_eq!(list.old, Some(serde_json::json!([1, 2])));
        assert_eq!(list.new, Some(serde_json::json!([1, 3, 4])));
        assert!(!list.truncated);
    }

    #[test]
    fn diff_maps_enforces_change_count_and_byte_budgets_during_traversal() {
        let old = HashMap::new();
        let new_100: HashMap<String, Value> = (0..100)
            .map(|i| (format!("f{i:03}"), Value::Int(i)))
            .collect();

        let limits = DiffLimits::default();
        let changes = diff_maps(&old, &new_100, "comb:put", Some("put"), &limits);
        assert_eq!(
            changes.len(),
            33,
            "expected 32 changes + 1 truncated summary, got {}: {changes:?}",
            changes.len()
        );
        assert!(changes[..32].iter().all(|c| !c.truncated));
        assert!(changes[32].truncated);

        // 10 KiB string value truncates to <= 4096 bytes with truncated: true.
        let huge = "x".repeat(10 * 1024);
        let new_huge = HashMap::from([("blob".to_string(), Value::String(huge))]);
        let changes = diff_maps(&old, &new_huge, "comb:put", Some("put"), &limits);
        assert_eq!(changes.len(), 1, "got {changes:?}");
        assert!(changes[0].truncated);
        let new_val = changes[0].new.as_ref().expect("new value");
        let encoded_len = serde_json::to_vec(new_val).unwrap().len();
        assert!(
            encoded_len <= limits.max_value_bytes,
            "encoded length {encoded_len} exceeded {}",
            limits.max_value_bytes
        );
        let raw_len = new_val.as_str().expect("string").len();
        assert!(
            raw_len <= limits.max_value_bytes,
            "raw length {raw_len} exceeded {}",
            limits.max_value_bytes
        );

        // Event byte budget stops traversal early and appends a truncated summary.
        let many_big: HashMap<String, Value> = (0..20)
            .map(|i| (format!("k{i:02}"), Value::String("y".repeat(3000))))
            .collect();
        let changes = diff_maps(&old, &many_big, "comb:put", Some("put"), &limits);
        assert!(changes.last().unwrap().truncated);
        let serialized_len = serde_json::to_vec(&changes).unwrap().len();
        assert!(
            serialized_len <= limits.max_event_bytes,
            "event bytes {serialized_len} exceeded {}",
            limits.max_event_bytes
        );
    }

    #[test]
    fn bounded_string_respects_utf8_and_json_escape_lengths() {
        let s = "é\n\"\\".repeat(50);
        let (val, bytes, trunc) = bounded_string(&s, 20);
        assert!(trunc);
        let encoded = serde_json::to_vec(&val).unwrap().len();
        assert_eq!(encoded, bytes);
        assert!(encoded <= 20);
    }
}
