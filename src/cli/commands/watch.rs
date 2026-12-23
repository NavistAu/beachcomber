//! Handler for the `watch` subcommand.
//!
//! `comb watch` is a client of [`libbeachcomber::watch::MultiWatch`] the way
//! `comb get` is a client of `libbeachcomber::resolve`: it names one or more
//! keys, a path, a format, and optional `--until` / `--timeout` / `-q`, makes
//! sure the daemon is running, and hands the rest to the library. Every frame
//! it prints is a snapshot of the watched values — re-resolved over every key
//! each resolution reads plus its template tree, so a template edited under
//! the watch fires it just as a changed cache record does.

use crate::cli::commands::watch_until::Until;
use crate::cli::exit::Outcome;
use crate::cli::output_format::{Format, render_template};
use libbeachcomber::render::render_frames_in;
use libbeachcomber::resolve::{Fetch, Inputs, Slot};
use libbeachcomber::watch::{MultiWatch, MultiWatchOutcome};
use serde_json::Value as JsonValue;
use std::io::Write;
use std::time::{Duration, Instant};

/// `path` is what `main.rs` already settled: `None` for `--global`, otherwise
/// `--path`, the trailing positional, or the current directory.
#[allow(clippy::too_many_arguments)]
pub fn run_watch(
    daemon: &crate::cli::connect::Daemon<'_>,
    keys: &[String],
    path: Option<&str>,
    format: Format,
    until: Option<&str>,
    timeout: Option<Duration>,
    quiet: bool,
    style: crate::cli::style::Style,
) -> Outcome {
    let socket_path = match crate::cli::connect::connect(daemon) {
        Ok(socket) => socket,
        Err(outcome) => return outcome,
    };

    let client = crate::client::build_client(&socket_path);
    let cwd = std::env::current_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let env = crate::cli::shell_env();
    let slot = match path {
        Some(p) => Slot::Path(p.to_string()),
        None => Slot::Global,
    };
    // A watch is a subscription, not a demand: it never forces an execution
    // or waits on one, it reports what the value becomes.
    let inputs = crate::cli::inputs(&cwd, &env, slot, false, libbeachcomber::Wait::Budget);
    let until = until.map(Until::parse);

    // A `-f` template or Jinja `--until` renders each frame through the
    // resolver, which reads what it names over one shared session.
    let needs_session = (!quiet && matches!(format, Format::Template(_)))
        || until.as_ref().is_some_and(Until::needs_session);
    let mut session = if needs_session {
        match crate::client::Client::new(socket_path.clone()).connect() {
            Ok(session) => Some(session),
            Err(e) => {
                crate::cli::report::daemon_unreachable(e);
                return Outcome::Error;
            }
        }
    } else {
        None
    };

    let mut watch = match MultiWatch::open(&client, keys, &inputs) {
        Ok(w) => w,
        Err(e) => {
            crate::cli::report::watch_error(&e.key, &e.error);
            return Outcome::Error;
        }
    };

    // Always fetch and evaluate the initial snapshot first so `--timeout 0s`
    // checks current state (including facet keys) before timing out.
    match watch.next(None) {
        Ok(MultiWatchOutcome::Values(values)) => {
            if let Some(outcome) = handle_frame(
                keys,
                values,
                &format,
                until.as_ref(),
                quiet,
                &inputs,
                session.as_mut(),
                style,
            ) {
                return outcome;
            }
        }
        Ok(MultiWatchOutcome::Eof) => {
            return if until.is_some() {
                Outcome::Code(1)
            } else {
                Outcome::Done
            };
        }
        Ok(MultiWatchOutcome::Timeout | MultiWatchOutcome::Cancelled) => return Outcome::Done,
        Err(e) => {
            crate::cli::report::watch_error(&e.key, &e.error);
            return Outcome::Error;
        }
    }

    if timeout == Some(Duration::ZERO) {
        return Outcome::Timeout;
    }
    let deadline = timeout.and_then(|t| Instant::now().checked_add(t));

    loop {
        let remaining = deadline.map(|d| d.saturating_duration_since(Instant::now()));
        match watch.next(remaining) {
            Ok(MultiWatchOutcome::Values(values)) => {
                if let Some(outcome) = handle_frame(
                    keys,
                    values,
                    &format,
                    until.as_ref(),
                    quiet,
                    &inputs,
                    session.as_mut(),
                    style,
                ) {
                    return outcome;
                }
            }
            Ok(MultiWatchOutcome::Timeout) => return Outcome::Timeout,
            Ok(MultiWatchOutcome::Eof) => {
                return if until.is_some() {
                    Outcome::Code(1)
                } else {
                    Outcome::Done
                };
            }
            Ok(MultiWatchOutcome::Cancelled) => return Outcome::Done,
            Err(e) => {
                crate::cli::report::watch_error(&e.key, &e.error);
                return Outcome::Error;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_frame(
    keys: &[String],
    values: Vec<Option<JsonValue>>,
    format: &Format,
    until: Option<&Until>,
    quiet: bool,
    inputs: &Inputs<'_>,
    mut session: Option<&mut libbeachcomber::Session>,
    style: crate::cli::style::Style,
) -> Option<Outcome> {
    let slots: Vec<(&str, Option<JsonValue>)> =
        keys.iter().map(String::as_str).zip(values).collect();

    if !quiet {
        let frame = match (format, session.as_deref_mut()) {
            (Format::Template(template), Some(session)) => {
                render_template(template, &slots, inputs, session, None).map(|text| text + "\n")
            }
            (Format::Preset(preset), _) => {
                let ref_slots: Vec<(&str, Option<&JsonValue>)> =
                    slots.iter().map(|(k, v)| (*k, v.as_ref())).collect();
                Ok(render_frames_in(
                    &ref_slots,
                    preset
                        .value_format()
                        .expect("watch's formats are value formats"),
                    &style.tree(),
                ))
            }
            (Format::Template(_), None) => unreachable!("a template opens its session"),
        };
        match frame {
            Ok(frame) => {
                print!("{frame}");
                let _ = std::io::stdout().flush();
            }
            Err(e) => {
                crate::cli::report::error_named(e);
                return Some(Outcome::Error);
            }
        }
    }

    if let Some(until) = until {
        let fetch = session.map(|s| s as &mut dyn Fetch);
        match until.evaluate(&slots, inputs, fetch) {
            Ok(Some(code)) => return Some(Outcome::Code(code)),
            Ok(None) => {}
            Err(e) => {
                crate::cli::report::resolve_error("--until", &e);
                return Some(Outcome::Error);
            }
        }
    }

    None
}
