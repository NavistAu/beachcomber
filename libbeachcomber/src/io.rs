//! `comb io`: put what arrived on stdin, then read a render of current state,
//! on one connection. The put half lives here, beside [`crate::Session::get`],
//! so a surface is a thin layer: it reads its input and then resolves with
//! [`crate::resolve::resolve_logged_with`], binding the input as `input`.

use crate::Session;
use serde_json::Value;

/// The input as a put takes it: JSON, and an object (the input is about a
/// session or a host, a namespace root).
pub fn parse(text: &str) -> Result<Value, String> {
    match serde_json::from_str::<Value>(text) {
        Ok(v @ Value::Object(_)) => Ok(v),
        Ok(_) => Err("input is not a JSON object".to_string()),
        Err(e) => Err(format!("input is not valid JSON: {e}")),
    }
}

/// `template` with each `{field}` replaced by the input's top-level `field`.
/// A field that is missing, or neither a string nor a number, is an error
/// (as is any placeholder when there is no input).
pub fn fill(template: &str, input: Option<&Value>) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        let name = after
            .find('}')
            .map(|end| &after[..end])
            .filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
        let Some(name) = name else {
            // Not a placeholder: a brace is literal.
            out.push_str(&rest[..=open]);
            rest = after;
            continue;
        };
        out.push_str(&rest[..open]);
        match input.and_then(|i| i.get(name)) {
            Some(Value::String(s)) => out.push_str(s),
            Some(Value::Number(n)) => out.push_str(&n.to_string()),
            Some(_) => {
                return Err(format!(
                    "{template}: input field {name} is not a string or number"
                ));
            }
            None if input.is_none() => {
                return Err(format!(
                    "{template}: {{{name}}} needs input, and there is none"
                ));
            }
            None => return Err(format!("{template}: input has no field {name}")),
        }
        rest = &after[name.len() + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// How the put half of `io` is made: `comb put`'s `--ttl` and `--persist`
/// and the directory it addresses.
#[derive(Clone, Copy, Default)]
pub struct Put<'a> {
    pub ttl: Option<&'a str>,
    pub persist: bool,
    pub path: Option<&'a str>,
}

/// Everything `io` does before the read: fill `put_key` and `get_keys` from
/// the input, then put the input at `put_key`; returns the filled `get_keys`.
/// Nothing is stored when any placeholder fails. `input` of `None` (it did
/// not parse) stores nothing and fills the get keys without it.
pub fn prepare(
    session: &mut Session,
    put_key: &str,
    get_keys: &[String],
    input: Option<&Value>,
    put: Put<'_>,
) -> Result<Vec<String>, String> {
    let put_key = input.map(|i| fill(put_key, Some(i))).transpose()?;
    let get_keys = get_keys
        .iter()
        .map(|k| fill(k, input))
        .collect::<Result<Vec<_>, _>>()?;
    if let (Some(key), Some(input)) = (put_key, input) {
        session
            .put(&key, input.clone(), put.ttl, put.path, put.persist)
            .map_err(|e| format!("{key}: {e}"))?;
    }
    Ok(get_keys)
}

/// A failed [`io`]: the placeholders or the put (nothing is read), or the read.
#[derive(Debug)]
pub enum IoError {
    Prepare(String),
    Resolve(crate::resolve::ResolveError),
}

/// `comb io` for one key, in a library: put `text` at `put_key` and read
/// `get_key` with the input bound as `input`, on `session`'s connection.
/// `text` that is not a JSON object stores nothing and the read still goes on;
/// a placeholder it lacks is an error. `None` is a miss.
pub fn io(
    session: &mut Session,
    text: &str,
    put_key: &str,
    get_key: &str,
    put: Put<'_>,
    inputs: &crate::resolve::Inputs<'_>,
) -> Result<Option<Value>, IoError> {
    let input = parse(text).ok();
    let keys = prepare(
        session,
        put_key,
        &[get_key.to_string()],
        input.as_ref(),
        put,
    )
    .map_err(IoError::Prepare)?;
    let traced =
        crate::resolve::resolve_logged_with(&keys[0], inputs, session, None, input.as_ref())
            .map_err(IoError::Resolve)?;
    crate::resolve::write_back(&traced.memos, session);
    Ok(traced.value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_wants_a_json_object() {
        assert!(parse(r#"{"a":1}"#).is_ok());
        assert!(parse("[1]").unwrap_err().contains("not a JSON object"));
        assert!(parse("nope").unwrap_err().contains("not valid JSON"));
    }

    #[test]
    fn fill_takes_strings_and_numbers_and_leaves_other_braces() {
        let i = json!({"session_id": "abc-1", "n": 7, "o": {}, "b": true});
        assert_eq!(fill("cs.{session_id}", Some(&i)).unwrap(), "cs.abc-1");
        assert_eq!(fill("x.{n}.{n}", Some(&i)).unwrap(), "x.7.7");
        assert_eq!(fill("no.placeholder", None).unwrap(), "no.placeholder");
        assert_eq!(fill("a{ b}c{", Some(&i)).unwrap(), "a{ b}c{");
        assert!(
            fill("{o}", Some(&i))
                .unwrap_err()
                .contains("not a string or number")
        );
        assert!(fill("{b}", Some(&i)).is_err());
        assert!(
            fill("{gone}", Some(&i))
                .unwrap_err()
                .contains("no field gone")
        );
        assert!(fill("{gone}", None).unwrap_err().contains("needs input"));
    }
}
