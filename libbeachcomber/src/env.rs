//! The process environment, read at an edge.
//!
//! The resolver reads no ambient state: it renders with the `env` it is
//! given. An edge that has no caller-supplied map (the `comb` CLI, and the C
//! ABI when a call passes none) makes one here, so every surface that means
//! "the calling process's environment" means this function.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

/// An environment as `resolve::Inputs` reads it: a map, read only when a
/// resolution needs it. A plain cached value never does, so an edge that
/// would read the process environment for every call pays nothing.
pub trait Vars: Sync {
    /// The variables, by name.
    fn vars(&self) -> &HashMap<String, String>;

    /// `Some` when these are only some of the caller's variables
    /// ([`Partial`]): a resolution that needs another says so through it.
    fn partial(&self) -> Option<&Partial> {
        None
    }
}

/// What a resolution read of a caller's environment that was only partly
/// sent, or watched ([`Partial`]): shared by the resolution, its `env`, and
/// the engine's own reads (`~`'s `HOME`, `which`'s `PATH`, `TZ`, colour).
///
/// With `covered`, the variables are only some of the caller's: the ones
/// asked for, each set or known unset. A resolution that reads one outside
/// `covered`, lists `env`, or runs a command (whose child would see only
/// these) cannot be answered from them: it marks `missed`, and its answer is
/// not to be used; the caller asks again with the whole environment. With
/// `covered` `None` they are all of them: the resolution runs as with any
/// env, and `missed` records only that it listed `env` or ran a command,
/// which needs every variable. Either way `used` names what it read, so a
/// caller can send only those next time.
#[derive(Debug, Default)]
pub struct Track {
    pub covered: Option<HashSet<String>>,
    missed: AtomicBool,
    used: std::sync::Mutex<std::collections::BTreeSet<String>>,
}

impl Track {
    pub fn new(covered: Option<HashSet<String>>) -> Track {
        Track {
            covered,
            ..Default::default()
        }
    }

    /// Whether `name` was asked for: noted as used if so; if not, its
    /// absence is no answer, and the resolution is marked.
    pub fn covers(&self, name: &str) -> bool {
        let covered = self.covered.as_ref().is_none_or(|c| c.contains(name));
        if covered {
            self.used
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(name.to_string());
        } else {
            self.miss();
        }
        covered
    }

    /// Whether these are only some of the caller's variables.
    pub fn is_some_only(&self) -> bool {
        self.covered.is_some()
    }

    /// Mark the resolution: it needs the whole environment.
    pub fn miss(&self) {
        self.missed.store(true, Ordering::Relaxed);
    }

    /// Whether the resolution was marked.
    pub fn was_missed(&self) -> bool {
        self.missed.load(Ordering::Relaxed)
    }

    /// The names read, in order.
    pub fn used(&self) -> Vec<String> {
        self.used
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }
}

/// A caller's environment, partly sent or watched: its variables, and what
/// a resolution read of them ([`Track`]).
#[derive(Debug, Default)]
pub struct Partial {
    pub vars: HashMap<String, String>,
    pub track: Arc<Track>,
}

impl Partial {
    pub fn covers(&self, name: &str) -> bool {
        self.track.covers(name)
    }

    pub fn is_some_only(&self) -> bool {
        self.track.is_some_only()
    }

    pub fn was_missed(&self) -> bool {
        self.track.was_missed()
    }
}

impl Vars for Partial {
    fn vars(&self) -> &HashMap<String, String> {
        &self.vars
    }

    fn partial(&self) -> Option<&Partial> {
        Some(self)
    }
}

impl Vars for HashMap<String, String> {
    fn vars(&self) -> &HashMap<String, String> {
        self
    }
}

/// The calling process's environment ([`process`]), read on first use and
/// kept for the rest of the value's life: make one per call, so each call
/// sees the environment as it is when that call runs.
#[derive(Default)]
pub struct Lazy(OnceLock<HashMap<String, String>>);

impl Vars for Lazy {
    fn vars(&self) -> &HashMap<String, String> {
        self.0.get_or_init(process)
    }
}

/// The calling process's environment, as `resolve::Inputs` takes it.
///
/// Read lossily: a value that is not UTF-8 is converted with replacement
/// characters rather than aborting the call (`std::env::vars` panics on
/// one), and an entry whose *name* is not UTF-8 is skipped: no `env.X` can
/// spell it, so nothing could ever ask for it.
pub fn process() -> HashMap<String, String> {
    std::env::vars_os()
        .filter_map(|(k, v)| {
            let key = k.into_string().ok()?;
            Some((key, v.to_string_lossy().into_owned()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{Lazy, Vars, process};

    #[test]
    fn the_map_holds_the_process_variables() {
        let map = process();
        assert_eq!(
            map.get("PATH").map(String::as_str),
            std::env::var("PATH").ok().as_deref()
        );
    }

    #[test]
    fn a_partial_env_marks_a_read_of_a_variable_it_was_not_given() {
        let p = super::Partial {
            vars: [("A".to_string(), "1".to_string())].into(),
            track: std::sync::Arc::new(super::Track::new(Some(
                ["A".to_string(), "UNSET".to_string()].into(),
            ))),
        };
        assert!(p.covers("A") && p.covers("UNSET"));
        assert!(
            !p.was_missed(),
            "an unset variable it was told of is an answer"
        );
        assert!(!p.covers("OTHER"));
        assert!(p.was_missed());
    }

    #[test]
    fn a_lazy_env_reads_the_process_variables() {
        assert_eq!(Lazy::default().vars(), &process());
    }
}
