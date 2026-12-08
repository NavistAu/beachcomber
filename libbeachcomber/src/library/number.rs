//! Numbers shown and chosen: `ramp`, `pct`, `compact`, `bytes`, `rand`, `choice`, `floor` and `ceil`.

use super::entropy::{float_in, int_in, next_u64, unit};
use super::{UNDEFINED, arguments, is_absent, number};
use crate::engine::op_error;
use minijinja::value::{Kwargs, Rest, Value as MjValue, ValueKind};
use minijinja::{Environment, Error};

pub(super) fn add_ramp(env: &mut Environment<'_>) {
    env.add_filter("ramp", ramp);
}

pub(super) fn add_pct(env: &mut Environment<'_>) {
    env.add_filter(
        "pct",
        |r: MjValue, args: Rest<MjValue>, kwargs: Kwargs| -> Result<MjValue, Error> {
            let [digits] = arguments("pct", &args, &kwargs, ["digits"])?;
            pct(r, digits)
        },
    );
}

pub(super) fn add_compact(env: &mut Environment<'_>) {
    env.add_filter("compact", compact);
}

pub(super) fn add_bytes(env: &mut Environment<'_>) {
    env.add_filter("bytes", bytes);
}

pub(super) fn add_rand(env: &mut Environment<'_>) {
    env.add_function("rand", rand);
}

pub(super) fn add_choice(env: &mut Environment<'_>) {
    env.add_filter("choice", choice);
}

pub(super) fn add_floor(env: &mut Environment<'_>) {
    env.add_filter("floor", |n: MjValue| round("floor", n, f64::floor));
}

pub(super) fn add_ceil(env: &mut Environment<'_>) {
    env.add_filter("ceil", |n: MjValue| round("ceil", n, f64::ceil));
}

/// One `rand` bound: an int (as `i64`) or a float.
enum Bound {
    Int(i64),
    Float(f64),
}

impl Bound {
    fn f64(&self) -> f64 {
        match self {
            Bound::Int(i) => *i as f64,
            Bound::Float(f) => *f,
        }
    }
}

/// A value as the error texts show it: a string in double quotes.
fn quoted(v: &MjValue) -> String {
    v.as_str()
        .map_or_else(|| format!("{v:?}"), |s| format!("{s:?}"))
}

fn bound(what: &str, v: &MjValue) -> Result<Bound, Error> {
    if v.kind() != ValueKind::Number {
        return Err(op_error(format!(
            "rand(): {what} is not a number: {}",
            quoted(v)
        )));
    }
    if v.is_integer() {
        return i64::try_from(v.clone())
            .map(Bound::Int)
            .map_err(|_| op_error(format!("rand(): {what} is out of range")));
    }
    match f64::try_from(v.clone()) {
        Ok(f) if f.is_finite() => Ok(Bound::Float(f)),
        _ => Err(op_error(format!("rand(): {what} is not finite"))),
    }
}

/// `_.rand()`: a float in `[0, 1)`. `_.rand(lo, hi)`: an int in `[lo, hi]` for
/// two ints, else a float in `[lo, hi)`.
fn rand(args: Rest<MjValue>, kwargs: Kwargs) -> Result<MjValue, Error> {
    if kwargs.args().next().is_some() {
        return Err(op_error("rand(): takes no keyword arguments"));
    }
    let (lo, hi) = match args.as_slice() {
        [] => return Ok(MjValue::from(unit(next_u64()))),
        [_] => return Err(op_error("rand(): give no bounds or both")),
        [lo, hi] => (bound("lo", lo)?, bound("hi", hi)?),
        _ => return Err(op_error("rand(): takes at most 2 arguments (lo, hi)")),
    };
    if let (Bound::Int(lo), Bound::Int(hi)) = (&lo, &hi) {
        if lo > hi {
            return Err(op_error(format!("rand(): lo {lo} is above hi {hi}")));
        }
        return Ok(MjValue::from(int_in(*lo, *hi, &mut next_u64)));
    }
    let (lo, hi) = (lo.f64(), hi.f64());
    if lo > hi {
        return Err(op_error(format!("rand(): lo {lo} is above hi {hi}")));
    }
    if lo == hi {
        return Ok(MjValue::from(lo));
    }
    Ok(MjValue::from(float_in(lo, hi, unit(next_u64()))))
}

/// `seq | choice`: one member, or one character of a string. Empty is undefined.
fn choice(v: MjValue) -> Result<MjValue, Error> {
    if is_absent(&v) {
        return Ok(UNDEFINED);
    }
    let items: Vec<MjValue> = match v.kind() {
        ValueKind::String => v
            .as_str()
            .unwrap_or_default()
            .chars()
            .map(|c| MjValue::from(c.to_string()))
            .collect(),
        ValueKind::Seq | ValueKind::Iterable => v.try_iter()?.collect(),
        _ => return Err(op_error("choice(): not a list or a string")),
    };
    if items.is_empty() {
        return Ok(UNDEFINED);
    }
    let i = int_in(0, items.len() as i64 - 1, &mut next_u64);
    Ok(items[i as usize].clone())
}

/// `floor` and `ceil`: an int passes through, a float rounds to an `i64`.
fn round(name: &str, n: MjValue, f: fn(f64) -> f64) -> Result<MjValue, Error> {
    if is_absent(&n) {
        return Ok(UNDEFINED);
    }
    if n.is_integer() {
        return Ok(n);
    }
    if n.kind() != ValueKind::Number {
        return Err(op_error(format!("{name}(): not a number: {}", quoted(&n))));
    }
    let r = f(f64::try_from(n).unwrap_or(f64::NAN));
    // Exact i64 edges: -2^63 is representable, 2^63 is the first float past i64::MAX.
    if !(-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&r) {
        return Err(op_error(format!("{name}(): out of range")));
    }
    Ok(MjValue::from(r as i64))
}

/// A list argument's elements, or an error `ramp(): <what> must be a list`.
fn list(what: &str, v: &MjValue) -> Result<Vec<MjValue>, Error> {
    if v.kind() != ValueKind::Seq {
        return Err(op_error(format!("ramp(): {what} must be a list, not {v}")));
    }
    Ok(v.try_iter()?.collect())
}

/// `n | ramp(thresholds, values)`: `values[i]` for the first threshold `t`
/// with `n < t`, else the last value. `thresholds` ascend and `values` is one
/// longer. The arguments are checked first.
fn ramp(n: MjValue, thresholds: MjValue, values: MjValue) -> Result<MjValue, Error> {
    let thresholds = list("thresholds", &thresholds)?;
    let values = list("values", &values)?;
    if values.len() != thresholds.len() + 1 {
        return Err(op_error(format!(
            "ramp(): {} thresholds take {} values, not {}",
            thresholds.len(),
            thresholds.len() + 1,
            values.len()
        )));
    }
    let mut limits = Vec::with_capacity(thresholds.len());
    for t in &thresholds {
        let t = number("ramp", "threshold", t)?;
        if limits.last().is_some_and(|prev| t <= *prev) {
            return Err(op_error(format!(
                "ramp(): thresholds must ascend, but {t} follows {}",
                limits.last().copied().unwrap_or_default()
            )));
        }
        limits.push(t);
    }
    if is_absent(&n) {
        return Ok(UNDEFINED);
    }
    let x = number("ramp", "the subject", &n)?;
    let i = limits.iter().position(|t| x < *t).unwrap_or(limits.len());
    Ok(values[i].clone())
}

/// The most digits `pct` will print.
const MAX_DIGITS: usize = 20;

/// `r | pct(digits=0)`: a ratio as a percentage. It rounds as
/// `'%.Nf' | format` does, since it is that formatting.
fn pct(r: MjValue, digits: Option<MjValue>) -> Result<MjValue, Error> {
    let digits = match digits.filter(|d| !is_absent(d)) {
        None => 0,
        Some(d) => number("pct", "digits", &d)
            .ok()
            .filter(|n| n.fract() == 0.0 && (0.0..=MAX_DIGITS as f64).contains(n))
            .map(|n| n as usize)
            .ok_or_else(|| {
                op_error(format!(
                    "pct(): digits {d} is not an integer from 0 to {MAX_DIGITS}"
                ))
            })?,
    };
    if is_absent(&r) {
        return Ok(UNDEFINED);
    }
    let r = number("pct", "the subject", &r)?;
    Ok(MjValue::from(format!("{:.digits$}%", r * 100.0)))
}

/// `n` shown in `base` steps of `units`: the unit is chosen after rounding
/// (`999950` is `1.0M`, not `1000k`), one decimal below 10 and none from 10 up,
/// and a plain count below the first step has none.
fn scaled(n: f64, base: f64, units: &[&str]) -> String {
    let sign = if n < 0.0 { "-" } else { "" };
    let mut value = n.abs();
    let mut unit = 0;
    while value >= base && unit + 1 < units.len() {
        value /= base;
        unit += 1;
    }
    loop {
        // Halves round up: `9.95` is the float just under, and shows as `10`.
        let tenths = (value * 10.0).round();
        let (shown, text) = if unit > 0 && tenths < 100.0 {
            (tenths / 10.0, format!("{:.1}", tenths / 10.0))
        } else {
            (value.round(), format!("{:.0}", value.round()))
        };
        if shown >= base && unit + 1 < units.len() {
            value /= base;
            unit += 1;
            continue;
        }
        return format!("{sign}{text}{}", units[unit]);
    }
}

/// `n | compact`: `1234` is `1.2k`, `56789` is `57k`.
fn compact(n: MjValue) -> Result<MjValue, Error> {
    if is_absent(&n) {
        return Ok(UNDEFINED);
    }
    let x = number("compact", "the subject", &n)?;
    Ok(MjValue::from(scaled(
        x,
        1000.0,
        &["", "k", "M", "G", "T", "P"],
    )))
}

/// `n | bytes`: a size in 1024 steps, `1288490188` is `1.2G`.
fn bytes(n: MjValue) -> Result<MjValue, Error> {
    if is_absent(&n) {
        return Ok(UNDEFINED);
    }
    let x = number("bytes", "the subject", &n)?;
    if x < 0.0 {
        return Err(op_error(format!("bytes(): the subject {n} is negative")));
    }
    Ok(MjValue::from(scaled(
        x,
        1024.0,
        &["B", "K", "M", "G", "T", "P"],
    )))
}

#[cfg(test)]
mod tests {
    use crate::library::testing::eval;

    fn ok(expr: &str) -> String {
        eval(expr).unwrap_or_else(|e| panic!("{expr}: {e}"))
    }

    fn err(expr: &str) -> String {
        eval(expr).unwrap_err()
    }

    #[test]
    fn ramp_picks_the_first_band_the_value_is_under() {
        let r = |n: &str| ok(&format!("{n} | ramp([50, 80], ['green', 'orange', 'red'])"));
        assert_eq!(r("0"), "green");
        assert_eq!(r("49.9"), "green");
        assert_eq!(r("50"), "orange", "n < t picks values[i]; equal moves on");
        assert_eq!(r("79"), "orange");
        assert_eq!(r("80"), "red");
        assert_eq!(r("1000"), "red");
        assert_eq!(r("-5"), "green");
        assert_eq!(ok("7 | ramp([], ['only'])"), "only");
    }

    #[test]
    fn ramp_values_may_be_any_type() {
        assert_eq!(ok("1 | ramp([2], [10, 20]) + 1"), "11");
        assert_eq!(ok("5 | ramp([2], [10, 20]) + 1"), "21");
    }

    #[test]
    fn ramp_of_nothing_is_undefined_after_its_arguments_are_checked() {
        assert_eq!(ok("(none | ramp([1], ['a', 'b'])) is undefined"), "True");
        assert_eq!(ok("(nope | ramp([1], ['a', 'b'])) is undefined"), "True");
        let e = err("none | ramp([2, 1], [1, 2, 3])");
        assert!(e.contains("ramp(): thresholds must ascend"), "{e}");
    }

    #[test]
    fn ramp_rejects_bad_arguments() {
        let e = err("1 | ramp([50, 80], ['a', 'b'])");
        assert!(
            e.contains("ramp(): 2 thresholds take 3 values, not 2"),
            "{e}"
        );
        let e = err("1 | ramp([50, 50], ['a', 'b', 'c'])");
        assert!(e.contains("ramp(): thresholds must ascend"), "{e}");
        let e = err("1 | ramp(5, ['a', 'b'])");
        assert!(e.contains("ramp(): thresholds must be a list"), "{e}");
        let e = err("1 | ramp([5], 'ab')");
        assert!(e.contains("ramp(): values must be a list"), "{e}");
        let e = err("1 | ramp(['x'], ['a', 'b'])");
        assert!(e.contains("ramp(): threshold x is not a number"), "{e}");
        let e = err("'1' | ramp([5], ['a', 'b'])");
        assert!(e.contains("ramp(): the subject 1 is not a number"), "{e}");
    }

    #[test]
    fn pct_is_a_ratio_as_a_percentage() {
        assert_eq!(ok("0.423 | pct"), "42%");
        assert_eq!(ok("0.4236 | pct(1)"), "42.4%");
        assert_eq!(ok("1 | pct"), "100%");
        assert_eq!(ok("0 | pct(2)"), "0.00%");
        assert_eq!(ok("1.5 | pct"), "150%");
        assert_eq!(ok("0.423 | pct(none)"), "42%", "none digits is not given");
    }

    #[test]
    fn pct_takes_digits_by_keyword() {
        assert_eq!(ok("0.4236 | pct(digits=2)"), "42.36%");
        let e = err("0.5 | pct(1, digits=1)");
        assert!(e.contains("pct(): digits given twice"), "{e}");
        let e = err("0.5 | pct(1, 2)");
        assert!(e.contains("pct(): takes at most 1 argument"), "{e}");
    }

    #[test]
    fn pct_rounds_as_format_does() {
        for r in [
            0.005,
            0.015,
            0.025,
            0.125,
            0.425,
            0.4235,
            0.995,
            0.0049,
            0.5,
            0.505,
            0.285,
            0.1 + 0.2,
        ] {
            for digits in 0..=3 {
                let want = ok(&format!("('%.{digits}f' | format({r} * 100)) ~ '%'"));
                assert_eq!(ok(&format!("{r} | pct({digits})")), want, "{r} at {digits}");
            }
        }
    }

    #[test]
    fn pct_rejects_bad_input() {
        let e = err("'x' | pct");
        assert!(e.contains("pct(): the subject x is not a number"), "{e}");
        for bad in ["-1", "1.5", "'a'", "21"] {
            let e = err(&format!("0.5 | pct({bad})"));
            assert!(e.contains("pct(): digits"), "{bad}: {e}");
        }
        assert_eq!(ok("(none | pct) is undefined"), "True");
        let e = err("none | pct(-1)");
        assert!(e.contains("pct(): digits"), "arguments first: {e}");
    }

    #[test]
    fn compact_abbreviates_by_thousands() {
        for (n, want) in [
            ("0", "0"),
            ("7", "7"),
            ("999", "999"),
            ("1000", "1.0k"),
            ("1234", "1.2k"),
            ("9949", "9.9k"),
            ("9950", "10k"),
            ("56789", "57k"),
            ("999499", "999k"),
            ("999950", "1.0M"),
            ("1500000", "1.5M"),
            ("2500000000", "2.5G"),
            ("-1234", "-1.2k"),
            ("1234.5", "1.2k"),
            ("12.4", "12"),
        ] {
            assert_eq!(ok(&format!("{n} | compact")), want, "{n}");
        }
    }

    #[test]
    fn compact_rejects_bad_input() {
        let e = err("'x' | compact");
        assert!(
            e.contains("compact(): the subject x is not a number"),
            "{e}"
        );
        assert_eq!(ok("(none | compact) is undefined"), "True");
    }

    #[test]
    fn bytes_is_a_size_in_1024_steps() {
        for (n, want) in [
            ("0", "0B"),
            ("512", "512B"),
            ("1023", "1023B"),
            ("1024", "1.0K"),
            ("1536", "1.5K"),
            ("1288490188", "1.2G"),
            ("10485760", "10M"),
            ("1048524", "1.0M"),
            ("1099511627776", "1.0T"),
            ("1536.0", "1.5K"),
        ] {
            assert_eq!(ok(&format!("{n} | bytes")), want, "{n}");
        }
    }

    #[test]
    fn bytes_rejects_negative_and_non_numbers() {
        let e = err("-1 | bytes");
        assert!(e.contains("bytes(): the subject -1 is negative"), "{e}");
        let e = err("'x' | bytes");
        assert!(e.contains("bytes(): the subject x is not a number"), "{e}");
        assert_eq!(ok("(none | bytes) is undefined"), "True");
    }

    #[test]
    fn rand_draws_within_its_bounds() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..2000 {
            let n: i64 = ok("_.rand(1, 6)").parse().unwrap();
            assert!((1..=6).contains(&n));
            seen.insert(n);
        }
        assert_eq!(seen.len(), 6);
        for _ in 0..200 {
            let f: f64 = ok("_.rand()").parse().unwrap();
            assert!((0.0..1.0).contains(&f), "{f}");
            let n: i64 = ok("_.rand(-3, -1)").parse().unwrap();
            assert!((-3..=-1).contains(&n));
        }
        assert_eq!(ok("(_.rand(1, 2.5)) is float"), "True");
        assert_eq!(ok("_.rand(3, 3)"), "3");
        assert_eq!(ok("_.rand(2.5, 2.5)"), "2.5");
    }

    #[test]
    fn rand_rejects_bad_input() {
        for (expr, want) in [
            ("_.rand(5, 1)", "rand(): lo 5 is above hi 1"),
            ("_.rand(1)", "rand(): give no bounds or both"),
            ("_.rand('x', 1)", "rand(): lo is not a number: \"x\""),
            ("_.rand(none, 3)", "rand(): lo is not a number"),
            ("_.rand(1, 'y')", "rand(): hi is not a number: \"y\""),
            ("_.rand(1, 1e308 * 10)", "rand(): hi is not finite"),
            (
                "_.rand(0, 18446744073709551615)",
                "rand(): hi is out of range",
            ),
            ("_.rand(lo=1, hi=2)", "rand(): takes no keyword arguments"),
            ("_.rand(1, 2, 3)", "rand(): takes at most 2 arguments"),
        ] {
            let e = err(expr);
            assert!(e.contains(want), "{expr}: {e}");
        }
    }

    #[test]
    fn choice_picks_a_member_or_a_character() {
        for _ in 0..50 {
            assert!(["1", "2", "3"].contains(&ok("[1, 2, 3] | choice").as_str()));
            assert!(["0", "1", "2"].contains(&ok("range(3) | choice").as_str()));
        }
        assert_eq!(ok("'é' | choice"), "é");
        assert_eq!(ok("([] | choice) is undefined"), "True");
        assert_eq!(ok("('' | choice) is undefined"), "True");
        assert_eq!(ok("(none | choice) is undefined"), "True");
        for bad in ["{'a': 1}", "5"] {
            let e = err(&format!("{bad} | choice"));
            assert!(e.contains("choice(): not a list or a string"), "{e}");
        }
    }

    #[test]
    fn floor_and_ceil_give_ints() {
        for (expr, want) in [
            ("3.7 | floor", "3"),
            ("3.2 | ceil", "4"),
            ("-0.5 | floor", "-1"),
            ("-0.5 | ceil", "0"),
            ("7 | floor", "7"),
            ("(3.7 | floor) is integer", "True"),
            ("9223372036854775807 | floor", "9223372036854775807"),
            ("-9223372036854775808.0 | floor", "-9223372036854775808"),
            ("(none | floor) is undefined", "True"),
        ] {
            assert_eq!(ok(expr), want, "{expr}");
        }
    }

    #[test]
    fn floor_and_ceil_reject_the_unrepresentable() {
        for (expr, want) in [
            ("9223372036854775808.0 | floor", "floor(): out of range"),
            ("(1e308*10 - 1e308*10) | ceil", "ceil(): out of range"),
            ("(1e308*10) | ceil", "ceil(): out of range"),
            ("'x' | floor", "floor(): not a number: \"x\""),
        ] {
            let e = err(expr);
            assert!(e.contains(want), "{expr}: {e}");
        }
    }
}
