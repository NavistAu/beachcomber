//! `--until` condition parsing and evaluation for `comb watch`.
//!
//! Parse order:
//! 1. Try JSON (`serde_json::from_str`): valid Jinja tags (`{{` / `{%`) are
//!    never valid JSON, so JSON-quoted strings (`"false"`, `"0"`, `"{{ x }}"`)
//!    unambiguously parse as `Target::String` while `false`, `0`, `null` parse
//!    as typed scalars.
//! 2. Otherwise, if the expression contains `{{` or `{%`, treat it as a Jinja
//!    template evaluated with `libbeachcomber::resolve::eval_until`.
//! 3. Otherwise, treat it as a bare `Target::String`.

use crate::cli::output_format::{is_template, template_locals};
use libbeachcomber::resolve::{Fetch, Inputs, ResolveError, eval_until};
use serde_json::{Number, Value as JsonValue};

/// A scalar target parsed from `--until <EXPR>`.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Bool(bool),
    Number(Number),
    String(String),
    Null,
    Exact(JsonValue),
}

/// A parsed `--until` condition.
#[derive(Clone, Debug, PartialEq)]
pub enum Until {
    Scalar(Target),
    Template(String),
}

impl Until {
    /// Parse `--until <EXPR>`: JSON first, then Jinja template, then bare string.
    pub fn parse(expr: &str) -> Self {
        if let Ok(json) = serde_json::from_str::<JsonValue>(expr) {
            let target = match json {
                JsonValue::Bool(b) => Target::Bool(b),
                JsonValue::Number(n) => Target::Number(n),
                JsonValue::String(s) => Target::String(s),
                JsonValue::Null => Target::Null,
                other => Target::Exact(other),
            };
            return Until::Scalar(target);
        }
        if is_template(expr) {
            return Until::Template(expr.to_string());
        }
        Until::Scalar(Target::String(expr.to_string()))
    }

    /// Whether evaluating this condition requires a daemon `Session`.
    pub fn needs_session(&self) -> bool {
        matches!(self, Until::Template(_))
    }

    /// Evaluate the condition against the current watched frame `slots`.
    ///
    /// Returns:
    /// - `Ok(Some(code))` — condition matched; exit with `code`.
    /// - `Ok(None)` — condition not yet matched; keep waiting.
    /// - `Err(msg)` — template evaluation failed; report error and exit `2`.
    pub fn evaluate(
        &self,
        slots: &[(&str, Option<JsonValue>)],
        inputs: &Inputs<'_>,
        fetch: Option<&mut dyn Fetch>,
    ) -> Result<Option<u8>, ResolveError> {
        match self {
            Until::Scalar(target) => {
                if slots.iter().all(|(_, v)| target.matches(v.as_ref())) {
                    Ok(Some(0))
                } else {
                    Ok(None)
                }
            }
            Until::Template(template) => {
                let fetch = fetch.expect("a template --until opens a session");
                let locals = template_locals(slots);
                let (value, exit_code) = eval_until(template, "--until", inputs, fetch, &locals)?;
                if let Some(code) = exit_code {
                    return Ok(Some(code));
                }
                let matched = match value.as_ref() {
                    Some(JsonValue::String(s)) => !s.trim().is_empty(),
                    other => is_json_truthy(other),
                };
                Ok(matched.then_some(0))
            }
        }
    }
}

impl Target {
    fn matches(&self, value: Option<&JsonValue>) -> bool {
        match self {
            Target::Bool(expected) => is_json_truthy(value) == *expected,
            Target::Number(expected) => cast_number(value).is_some_and(|n| num_eq(&n, expected)),
            Target::String(expected) => cast_string(value).is_some_and(|s| s == *expected),
            Target::Null => matches!(value, None | Some(JsonValue::Null)),
            Target::Exact(expected) => value.is_some_and(|v| v == expected),
        }
    }
}

fn is_json_truthy(value: Option<&JsonValue>) -> bool {
    match value {
        None | Some(JsonValue::Null) | Some(JsonValue::Bool(false)) => false,
        Some(JsonValue::Bool(true)) => true,
        Some(JsonValue::Number(n)) => {
            if let Some(i) = n.as_i64() {
                i != 0
            } else if let Some(u) = n.as_u64() {
                u != 0
            } else {
                n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan())
            }
        }
        Some(JsonValue::String(s)) => !s.is_empty(),
        Some(JsonValue::Array(a)) => !a.is_empty(),
        Some(JsonValue::Object(o)) => !o.is_empty(),
    }
}

fn cast_number(value: Option<&JsonValue>) -> Option<Number> {
    match value {
        Some(JsonValue::Number(n)) => Some(n.clone()),
        Some(JsonValue::Bool(b)) => Some(Number::from(u8::from(*b))),
        Some(JsonValue::String(s)) => {
            let trimmed = s.trim();
            if let Ok(i) = trimmed.parse::<i64>() {
                Some(Number::from(i))
            } else if let Ok(u) = trimmed.parse::<u64>() {
                Some(Number::from(u))
            } else if let Ok(f) = trimmed.parse::<f64>() {
                Number::from_f64(f)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn num_eq(a: &Number, b: &Number) -> bool {
    if let (Some(x), Some(y)) = (a.as_i64(), b.as_i64()) {
        return x == y;
    }
    if let (Some(x), Some(y)) = (a.as_u64(), b.as_u64()) {
        return x == y;
    }
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

fn cast_string(value: Option<&JsonValue>) -> Option<String> {
    match value {
        Some(JsonValue::String(s)) => Some(s.clone()),
        Some(JsonValue::Bool(b)) => Some(if *b { "true" } else { "false" }.to_string()),
        Some(JsonValue::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libbeachcomber::Wait;
    use libbeachcomber::resolve::{FetchError, Got, MemoWrite, Slot};
    use serde_json::json;
    use std::collections::HashMap;

    struct NoopFetch;
    impl Fetch for NoopFetch {
        fn get(
            &mut self,
            _key: &str,
            _path: Option<&str>,
            _force: bool,
            _wait: Wait,
        ) -> Result<Option<Got>, FetchError> {
            Ok(None)
        }
        fn memo(&mut self, _write: &MemoWrite) -> Result<(), FetchError> {
            Ok(())
        }
        fn history(
            &mut self,
            _query: &libbeachcomber::library::host::HistoryQuery,
        ) -> Result<Vec<libbeachcomber::HistoryEntry>, FetchError> {
            Ok(Vec::new())
        }
    }

    fn test_inputs<'a>(env: &'a HashMap<String, String>) -> Inputs<'a> {
        Inputs {
            cwd: "/",
            env,
            slot: Slot::Global,
            force: false,
            wait: Wait::Budget,
            allow_exec: false,
            passive: false,
            now: std::time::UNIX_EPOCH,
        }
    }

    #[test]
    fn parse_order_json_before_template_before_bare_string() {
        assert_eq!(Until::parse("false"), Until::Scalar(Target::Bool(false)));
        assert_eq!(Until::parse("true"), Until::Scalar(Target::Bool(true)));
        assert_eq!(
            Until::parse("0"),
            Until::Scalar(Target::Number(Number::from(0)))
        );
        assert_eq!(Until::parse("null"), Until::Scalar(Target::Null));
        assert_eq!(
            Until::parse(r#""false""#),
            Until::Scalar(Target::String("false".into()))
        );
        assert_eq!(
            Until::parse(r#""{{ literal }}""#),
            Until::Scalar(Target::String("{{ literal }}".into()))
        );
        assert_eq!(
            Until::parse("{{ not dirty }}"),
            Until::Template("{{ not dirty }}".into())
        );
        assert_eq!(
            Until::parse("{% if ok %}yes{% endif %}"),
            Until::Template("{% if ok %}yes{% endif %}".into())
        );
        assert_eq!(
            Until::parse("main"),
            Until::Scalar(Target::String("main".into()))
        );
    }

    #[test]
    fn scalar_bool_casts_truthiness_across_all_keys() {
        let env = HashMap::new();
        let inputs = test_inputs(&env);
        let until_false = Until::parse("false");
        assert_eq!(
            until_false.evaluate(&[("a", Some(json!(false)))], &inputs, None),
            Ok(Some(0))
        );
        assert_eq!(
            until_false.evaluate(&[("a", None)], &inputs, None),
            Ok(Some(0))
        );
        assert_eq!(
            until_false.evaluate(
                &[("dirty", Some(json!(false))), ("ahead", Some(json!(0)))],
                &inputs,
                None
            ),
            Ok(Some(0))
        );
        assert_eq!(
            until_false.evaluate(
                &[("a", Some(json!(""))), ("b", Some(json!([])))],
                &inputs,
                None
            ),
            Ok(Some(0))
        );
        assert_eq!(
            until_false.evaluate(
                &[("dirty", Some(json!(false))), ("ahead", Some(json!(1)))],
                &inputs,
                None
            ),
            Ok(None)
        );

        let until_true = Until::parse("true");
        assert_eq!(
            until_true.evaluate(
                &[("a", Some(json!(true))), ("b", Some(json!("ok")))],
                &inputs,
                None
            ),
            Ok(Some(0))
        );
        assert_eq!(
            until_true.evaluate(
                &[("a", Some(json!(true))), ("b", Some(json!(0)))],
                &inputs,
                None
            ),
            Ok(None)
        );
    }

    #[test]
    fn scalar_number_casts_numbers_strings_and_bools() {
        let env = HashMap::new();
        let inputs = test_inputs(&env);
        let until_zero = Until::parse("0");
        assert_eq!(
            until_zero.evaluate(&[("a", Some(json!(0)))], &inputs, None),
            Ok(Some(0))
        );
        assert_eq!(
            until_zero.evaluate(&[("a", Some(json!(0.0)))], &inputs, None),
            Ok(Some(0))
        );
        assert_eq!(
            until_zero.evaluate(&[("a", Some(json!("0")))], &inputs, None),
            Ok(Some(0))
        );
        assert_eq!(
            until_zero.evaluate(&[("a", Some(json!(false)))], &inputs, None),
            Ok(Some(0))
        );
        assert_eq!(
            until_zero.evaluate(
                &[("a", Some(json!(0))), ("b", Some(json!("0")))],
                &inputs,
                None
            ),
            Ok(Some(0))
        );
        assert_eq!(
            until_zero.evaluate(&[("a", Some(json!(1)))], &inputs, None),
            Ok(None)
        );
        assert_eq!(until_zero.evaluate(&[("a", None)], &inputs, None), Ok(None));
        assert_eq!(
            until_zero.evaluate(&[("a", Some(json!("abc")))], &inputs, None),
            Ok(None)
        );
    }

    #[test]
    fn scalar_string_casts_scalars_across_all_keys() {
        let env = HashMap::new();
        let inputs = test_inputs(&env);
        let until_main = Until::parse("main");
        assert_eq!(
            until_main.evaluate(&[("a", Some(json!("main")))], &inputs, None),
            Ok(Some(0))
        );
        assert_eq!(
            until_main.evaluate(
                &[("a", Some(json!("main"))), ("b", Some(json!("main")))],
                &inputs,
                None
            ),
            Ok(Some(0))
        );
        assert_eq!(
            until_main.evaluate(&[("a", Some(json!("main"))), ("b", None)], &inputs, None),
            Ok(None)
        );

        let until_false_str = Until::parse(r#""false""#);
        assert_eq!(
            until_false_str.evaluate(&[("a", Some(json!(false)))], &inputs, None),
            Ok(Some(0))
        );
        assert_eq!(
            until_false_str.evaluate(&[("a", Some(json!("false")))], &inputs, None),
            Ok(Some(0))
        );
    }

    #[test]
    fn scalar_null_matches_all_absent() {
        let env = HashMap::new();
        let inputs = test_inputs(&env);
        let until_null = Until::parse("null");
        assert_eq!(
            until_null.evaluate(&[("a", None), ("b", Some(JsonValue::Null))], &inputs, None),
            Ok(Some(0))
        );
        assert_eq!(
            until_null.evaluate(&[("a", None), ("b", Some(json!(false)))], &inputs, None),
            Ok(None)
        );
    }

    #[test]
    fn template_truthiness_and_zero_not_exiting() {
        let env = HashMap::new();
        let inputs = test_inputs(&env);
        let mut fetch = NoopFetch;
        let until_ahead = Until::parse("{{ ahead }}");
        assert_eq!(
            until_ahead.evaluate(
                &[("git", Some(json!({"ahead": 0})))],
                &inputs,
                Some(&mut fetch)
            ),
            Ok(None)
        );
        assert_eq!(
            until_ahead.evaluate(
                &[("git", Some(json!({"ahead": 2})))],
                &inputs,
                Some(&mut fetch)
            ),
            Ok(Some(0))
        );

        let until_block = Until::parse("{% if ok %} yes {% endif %}");
        assert_eq!(
            until_block.evaluate(
                &[("s", Some(json!({"ok": false})))],
                &inputs,
                Some(&mut fetch)
            ),
            Ok(None)
        );
        assert_eq!(
            until_block.evaluate(
                &[("s", Some(json!({"ok": true})))],
                &inputs,
                Some(&mut fetch)
            ),
            Ok(Some(0))
        );
    }

    #[test]
    fn template_exit_function_and_filter() {
        let env = HashMap::new();
        let inputs = test_inputs(&env);
        let mut fetch = NoopFetch;

        let fn_until = Until::parse("{{ _.exit(value) if value > 0 }}");
        assert_eq!(
            fn_until.evaluate(&[("git.ahead", Some(json!(0)))], &inputs, Some(&mut fetch)),
            Ok(None)
        );
        assert_eq!(
            fn_until.evaluate(&[("git.ahead", Some(json!(5)))], &inputs, Some(&mut fetch)),
            Ok(Some(5))
        );

        let filter_until = Until::parse("{{ (value > 0) | exit(value) }}");
        assert_eq!(
            filter_until.evaluate(&[("git.ahead", Some(json!(0)))], &inputs, Some(&mut fetch)),
            Ok(None)
        );
        assert_eq!(
            filter_until.evaluate(&[("git.ahead", Some(json!(3)))], &inputs, Some(&mut fetch)),
            Ok(Some(3))
        );

        let multi_state = Until::parse(
            r#"{% if value == "pass" %}{{ _.exit(0) }}{% elif value == "fail" %}{{ _.exit(1) }}{% endif %}"#,
        );
        assert_eq!(
            multi_state.evaluate(
                &[("ci.status", Some(json!("running")))],
                &inputs,
                Some(&mut fetch)
            ),
            Ok(None)
        );
        assert_eq!(
            multi_state.evaluate(
                &[("ci.status", Some(json!("pass")))],
                &inputs,
                Some(&mut fetch)
            ),
            Ok(Some(0))
        );
        assert_eq!(
            multi_state.evaluate(
                &[("ci.status", Some(json!("fail")))],
                &inputs,
                Some(&mut fetch)
            ),
            Ok(Some(1))
        );
    }
}
