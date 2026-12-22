//! `_.exit(code)` and `<cond> | exit(code=0)`: explicit exit-code signalling
//! for `comb watch --until` templates.
//!
//! Outside `comb watch --until` (`EngineCtx::watch_exit` is `None`), both
//! forms fail with a clear error rather than silently returning `true`.

use super::{UNDEFINED, is_absent, whole};
use crate::engine::{ctx, op_error};
use minijinja::value::{Rest, Value as MjValue, ValueKind};
use minijinja::{Environment, Error};
use std::sync::{Arc, Mutex};

const ONLY_IN_WATCH_UNTIL: &str = "exit() is only available in comb watch --until";

pub(super) fn add_exit(env: &mut Environment<'_>) {
    env.add_function("exit", exit_fn);
    env.add_filter("exit", exit_filter);
}

fn watch_exit_slot() -> Result<Arc<Mutex<Option<u8>>>, Error> {
    ctx()
        .watch_exit()
        .ok_or_else(|| op_error(ONLY_IN_WATCH_UNTIL))
}

fn parse_exit_code(v: &MjValue) -> Result<u8, Error> {
    if v.kind() != ValueKind::Number {
        return Err(op_error("exit(): code must be a whole number"));
    }
    let n = whole("exit", "code", v)?;
    u8::try_from(n).map_err(|_| op_error("exit(): code must be an integer between 0 and 255"))
}

fn record_exit_code(slot: &Arc<Mutex<Option<u8>>>, code: u8) {
    let mut guard = slot.lock().unwrap_or_else(|p| p.into_inner());
    if guard.is_none() {
        *guard = Some(code);
    }
}

/// `_.exit(code)`: record `code` (0..=255) as the watch exit status and return `true`.
fn exit_fn(code: MjValue) -> Result<MjValue, Error> {
    let slot = watch_exit_slot()?;
    let code = parse_exit_code(&code)?;
    record_exit_code(&slot, code);
    Ok(MjValue::from(true))
}

/// `<cond> | exit(code=0)`: when `cond` is truthy, record `code` (0..=255) and
/// return `true`; when `cond` is absent, return `UNDEFINED` (per the library's
/// absent-in/absent-out rule); when `cond` is falsy, return `false` without
/// recording an exit code.
fn exit_filter(cond: MjValue, args: Rest<MjValue>) -> Result<MjValue, Error> {
    if is_absent(&cond) {
        return Ok(UNDEFINED);
    }
    let slot = watch_exit_slot()?;
    if !cond.is_true() {
        return Ok(MjValue::from(false));
    }
    let code = match args.as_slice() {
        [] => 0,
        [v] => parse_exit_code(v)?,
        _ => return Err(op_error("exit(): takes at most 1 argument (code)")),
    };
    record_exit_code(&slot, code);
    Ok(MjValue::from(true))
}

#[cfg(test)]
mod tests {
    use super::super::testing::eval_in;
    use super::*;
    use crate::engine::EngineCtx;

    fn eval_with_watch_exit(src: &str) -> Result<(String, Option<u8>), String> {
        let slot = Arc::new(Mutex::new(None));
        let ctx = Arc::new(EngineCtx {
            watch_exit: Mutex::new(Some(slot.clone())),
            ..Default::default()
        });
        let res = eval_in(ctx, src);
        let code = *slot.lock().unwrap();
        res.map(|v| (v, code))
    }

    #[test]
    fn exit_function_records_code() {
        let (val, code) = eval_with_watch_exit("_.exit(0)").unwrap();
        assert_eq!(val, "True");
        assert_eq!(code, Some(0));

        let (val, code) = eval_with_watch_exit("_.exit(42)").unwrap();
        assert_eq!(val, "True");
        assert_eq!(code, Some(42));
    }

    #[test]
    fn exit_filter_triggers_only_when_truthy() {
        let (val, code) = eval_with_watch_exit("true | exit(3)").unwrap();
        assert_eq!(val, "True");
        assert_eq!(code, Some(3));

        let (val, code) = eval_with_watch_exit("false | exit(3)").unwrap();
        assert_eq!(val, "False");
        assert_eq!(code, None);

        let (val, code) = eval_with_watch_exit("none | exit(3)").unwrap();
        assert_eq!(val, "");
        assert_eq!(code, None);

        let (val, code) = eval_with_watch_exit("true | exit").unwrap();
        assert_eq!(val, "True");
        assert_eq!(code, Some(0));
    }

    #[test]
    fn exit_first_call_wins() {
        let (_, code) = eval_with_watch_exit("[_.exit(1), _.exit(2)]").unwrap();
        assert_eq!(code, Some(1));
    }

    #[test]
    fn exit_rejects_invalid_codes() {
        for expr in [
            "_.exit(-1)",
            "_.exit(256)",
            "_.exit('bad')",
            "_.exit(none)",
            "_.exit(true)",
            "_.exit(false)",
            "true | exit(-1)",
            "true | exit(256)",
            "true | exit(none)",
            "true | exit(missing_var)",
            "true | exit(true)",
        ] {
            let err = eval_with_watch_exit(expr).unwrap_err();
            assert!(
                err.contains("exit():"),
                "expected exit() error for {expr}, got: {err}"
            );
        }
    }

    #[test]
    fn exit_outside_watch_until_returns_clear_error() {
        let ctx = Arc::new(EngineCtx::default());
        for expr in ["_.exit(0)", "true | exit(1)", "false | exit(1)"] {
            let err = eval_in(ctx.clone(), expr).unwrap_err();
            assert!(
                err.contains(ONLY_IN_WATCH_UNTIL),
                "expected watch-only error for {expr}, got: {err}"
            );
        }
    }
}
