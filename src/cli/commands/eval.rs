//! Handler for the `eval` subcommand.
//!
//! `eval` evaluates a value expression in either of the two forms: exactly one `{{ expr }}`
//! (which keeps the expression's natural type), or literal text and/or
//! several tags (which is string-valued — a source with no tags at all is
//! its literal text).
//!
//! `eval` is a client of [`libbeachcomber::resolve`], exactly as `comb get`
//! is: every ref inside the template resolves through the one resolver, with
//! this process's environment and directory and `_.exec()` enabled, so
//! `comb eval '{{ p.f }}'` and `comb get p.f` agree by construction. `comb`
//! always requires the daemon (design §2) — there is no daemon-skip path.
//!
//! The result prints through `libbeachcomber::render::render_value` — the
//! same renderer `comb get` uses, in the value format `-f` names (text,
//! json or sh).

use crate::cli::exit::Outcome;
use crate::cli::output_format::Format;
use libbeachcomber::resolve::Slot;

/// `path` is what `main.rs` already settled: `None` for `--global`, otherwise
/// `--path`, the trailing positional, or the current directory. A render's
/// `_.exec()`, `_.lup()` and `read` run in the directory it addresses, `$HOME` for
/// the global entry — the resolver's rule, the same for every surface.
pub fn run_eval(
    daemon: &crate::cli::connect::Daemon<'_>,
    template: &str,
    path: Option<&str>,
    format: Format,
    fresh: bool,
    style: crate::cli::style::Style,
) -> Outcome {
    // `comb` always requires the daemon (design §2, outcome 22).
    let socket_path = match crate::cli::connect::connect(daemon) {
        Ok(socket) => socket,
        Err(outcome) => return outcome,
    };
    let mut pooled = match crate::client::Client::new(socket_path).connect_pooled() {
        Ok(s) => s,
        Err(e) => {
            crate::cli::report::daemon_unreachable(e);
            return Outcome::Error;
        }
    };
    let session: &mut libbeachcomber::Session = &mut pooled;
    session.set_fresh(fresh);

    let env = crate::cli::shell_env();
    let cwd = crate::cli::current_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let slot = path.map_or(Slot::Global, |p| Slot::Path(p.to_string()));
    let inputs = crate::cli::inputs(&cwd, &env, slot, false, libbeachcomber::Wait::Budget);

    let (value, memos) = libbeachcomber::resolve::eval_held(
        template,
        "<eval>",
        &inputs,
        session,
        &serde_json::Map::new(),
    );
    let outcome = match value {
        // An absent value prints nothing, and is a miss, as for `comb get`.
        Ok(value) => {
            print!(
                "{}",
                libbeachcomber::render::render_value_in(
                    "",
                    value.as_ref(),
                    format
                        .preset()
                        .and_then(|p| p.value_format())
                        .expect("eval's formats are value formats"),
                    &style.tree()
                )
            );
            if value.is_some() {
                Outcome::Done
            } else {
                Outcome::Miss
            }
        }
        Err(e) => {
            crate::cli::report::resolve_error("<eval>", &e);
            Outcome::Error
        }
    };
    let _ = std::io::Write::flush(&mut std::io::stdout());
    if crate::cli::deliver(outcome) {
        libbeachcomber::resolve::write_back_for(&inputs, &memos, session);
    }
    outcome
}
