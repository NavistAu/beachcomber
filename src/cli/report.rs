//! What comb tells the user when something goes wrong: one form for every
//! command, on stderr, the form clap's own usage errors take.
//!
//! - `error: <who>: <why>` — `who` names what the error is about: a key,
//!   `daemon`, a flag, the current directory.
//! - `error: <why>` — for a message that already names its subject, as a
//!   resolver error does (`git.bad: template compile error: …`).
//! - `warning: <why>` — a diagnostic that does not fail the command.

use libbeachcomber::CombError;
use libbeachcomber::resolve::ResolveError;
use libbeachcomber::watch::WatchError;
use std::fmt::Display;

/// `error: <who>: <why>`.
pub fn error(who: &str, why: impl Display) {
    eprintln!("error: {who}: {why}");
}

/// `error: <message>`, for a message that names its own subject.
pub fn error_named(message: impl Display) {
    eprintln!("error: {message}");
}

/// `warning: <why>`.
pub fn warning(why: impl Display) {
    eprintln!("warning: {why}");
}

/// The daemon could not be started.
pub fn daemon_start(e: impl Display) {
    error("daemon", format_args!("could not start: {e}"));
}

/// The daemon could not be reached once started.
pub fn daemon_unreachable(e: impl Display) {
    error("daemon", e);
}

/// A resolution of `key` failed. A failure to reach the daemon, or the
/// daemon's refusal of the key, is about `key`; any other failure already
/// names the field it is about. Said as a person reads it ([`humane`]).
pub fn resolve_error(key: &str, e: &ResolveError) {
    eprint!("{}", resolve_text(key, e, None));
}

/// [`resolve_error`] for `comb get`: a failure of the value's own lines also points at
/// `comb get <key> -v`, unless the read was verbose already.
pub fn get_error(key: &str, e: &ResolveError, verbose: bool) {
    let again = match e {
        ResolveError::Fetch(_) => None,
        _ if verbose => None,
        _ => Some(format!("comb get {key} -v")),
    };
    eprint!("{}", resolve_text(key, e, again));
}

fn resolve_text(key: &str, e: &ResolveError, again: Option<String>) -> String {
    let message = match e {
        ResolveError::Fetch(fetch) => format!("{key}: {fetch}"),
        named => named.to_string(),
    };
    let color = std::io::IsTerminal::is_terminal(&std::io::stderr())
        && !crate::cli::style::no_color(std::env::var_os("NO_COLOR").as_deref());
    humane(&message, again, color)
}

/// An error as a person reads it: `error: <message>` with the engine's phase labels
/// (`expression eval error:`, `template render error:`) left out, then, indented, each
/// command that helps beside what it does: `comb trust <file>` for a file that is not
/// trusted, and `again` (a verbose read) when given. Commands are bold on a terminal.
pub fn humane(message: &str, again: Option<String>, color: bool) -> String {
    let mut text = message.to_string();
    for (label, said) in [
        ("expression eval error: ", ""),
        ("template render error: ", ""),
        ("expression compile error: ", "does not compile: "),
        ("template compile error: ", "does not compile: "),
    ] {
        text = text.replace(label, said);
    }
    let mut hints: Vec<(String, &str)> = Vec::new();
    if let Some(file) = untrusted_file(&text) {
        hints.push((format!("comb trust {file}"), "review and approve it"));
    }
    if let Some(again) = again {
        hints.push((again, "see how this value was read"));
    }
    let mut out = format!("error: {text}\n");
    let width = hints
        .iter()
        .map(|(c, _)| libbeachcomber::term::width(c))
        .max()
        .unwrap_or(0);
    for (command, what) in hints {
        let pad = " ".repeat(width - libbeachcomber::term::width(&command));
        let command = crate::cli::status_format::ansi::wrap(
            &command,
            crate::cli::status_format::ansi::Color::Bold,
            color,
        );
        out.push_str(&format!("  {command}{pad}    {what}\n"));
    }
    out
}

/// The file in `<…>: <file> is not trusted`, the refusal of an acting call.
fn untrusted_file(text: &str) -> Option<&str> {
    let end = text.find(" is not trusted")?;
    let head = &text[..end];
    let start = head.rfind(": ").map_or(0, |at| at + 2);
    Some(&head[start..]).filter(|f| !f.is_empty() && !f.contains(' '))
}

/// A watch on `key` failed: a resolution as [`resolve_error`] reports one,
/// the daemon's refusal of `key` in its words alone, as a `get`'s is, and
/// anything else about `key`.
pub fn watch_error(key: &str, e: &WatchError) {
    match e {
        WatchError::Resolve(resolve) => resolve_error(key, resolve),
        WatchError::Transport(CombError::ServerError(refusal)) => error(key, refusal),
        other => error(key, other),
    }
}

/// `comb: <what>` — something comb did on its own that the user should know
/// of, as restarting an older daemon.
pub fn note(what: impl Display) {
    eprintln!("comb: {what}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_untrusted_refusal_reads_as_a_person_reads_it() {
        let got = humane(
            "prompt.version: expression eval error: exec() is off: ~/ws/shop/.comb.toml is not \
             trusted",
            Some("comb get prompt.version -v".into()),
            false,
        );
        assert_eq!(
            got,
            "error: prompt.version: exec() is off: ~/ws/shop/.comb.toml is not trusted\n\
             \x20 comb trust ~/ws/shop/.comb.toml    review and approve it\n\
             \x20 comb get prompt.version -v         see how this value was read\n"
        );
    }

    #[test]
    fn a_compile_error_says_so_without_the_engine_label() {
        let got = humane("p.f: template compile error: unexpected end", None, false);
        assert_eq!(got, "error: p.f: does not compile: unexpected end\n");
    }
}
