//! What comb's exit status says, the same for every command: each command
//! returns an [`Outcome`], and `main` turns it into the process's exit code.
//!
//! - `0` — done. A read that found nothing is done too, in every format: the
//!   format is applied last and never decides the code.
//! - `1` — a miss under `--strict` (`BEACHCOMBER_STRICT`), `check` found
//!   something worth a look (a `WARN`), or `watch --until` hit EOF before
//!   matching.
//! - `2` — an error.
//! - `124` — `watch --timeout` expired.
//! - `0..=255` — an explicit exit code from `watch --until` (`_.exit(n)` / `| exit(n)`).

use std::process::ExitCode;

/// How a command ended, worst last, so outcomes combine with `max`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// A read found nothing.
    Miss,
    /// `check` found something worth a look.
    Warning,
    Error,
    /// `watch --timeout` expired (exit code `124`, matching `timeout(1)`).
    Timeout,
    /// Explicit exit code (e.g. `watch --until` via `_.exit(n)` / `| exit(n)`).
    Code(u8),
}

impl Outcome {
    /// Severity rank preserving `Done < Miss < Warning < Error` while keeping
    /// `Code(0)` below `Warning` and `Error` strictly the worst.
    fn rank(self) -> (u8, u8, u8) {
        match self {
            Outcome::Done => (0, 0, 0),
            Outcome::Code(0) => (0, 1, 0),
            Outcome::Miss => (1, 0, 0),
            Outcome::Warning => (2, 0, 0),
            Outcome::Timeout => (2, 1, 124),
            Outcome::Code(n) => (2, 2, n),
            Outcome::Error => (3, 0, 2),
        }
    }
}

impl Ord for Outcome {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.rank().cmp(&other.rank())
    }
}

impl PartialOrd for Outcome {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Outcome {
    /// The exit code: a miss is `1` only when `strict`.
    pub fn code(self, strict: bool) -> ExitCode {
        ExitCode::from(self.status(strict))
    }

    /// [`Self::code`] as a number, for a resolver to send a shell.
    pub fn status(self, strict: bool) -> u8 {
        match self {
            Outcome::Done => 0,
            Outcome::Miss => u8::from(strict),
            Outcome::Warning => 1,
            Outcome::Error => 2,
            Outcome::Timeout => 124,
            Outcome::Code(code) => code,
        }
    }

    /// A `check` verdict's level: `FAIL` an error, `WARN` a warning, any
    /// other level (`PASS`, `INFO`) done.
    pub fn of_level(level: &str) -> Outcome {
        match level {
            "FAIL" => Outcome::Error,
            "WARN" => Outcome::Warning,
            _ => Outcome::Done,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Outcome;
    use std::process::ExitCode;

    #[test]
    fn a_miss_is_one_only_when_strict() {
        assert_eq!(Outcome::Miss.code(false), ExitCode::from(0));
        assert_eq!(Outcome::Miss.code(true), ExitCode::from(1));
        assert_eq!(Outcome::Done.code(true), ExitCode::from(0));
        assert_eq!(Outcome::Error.code(false), ExitCode::from(2));
    }

    #[test]
    fn the_worst_outcome_wins() {
        assert_eq!(Outcome::Done.max(Outcome::Miss), Outcome::Miss);
        assert_eq!(Outcome::Warning.max(Outcome::Error), Outcome::Error);
        assert_eq!(Outcome::of_level("WARN"), Outcome::Warning);
        assert_eq!(Outcome::of_level("INFO"), Outcome::Done);
    }

    #[test]
    fn timeout_exits_124_and_code_passes_through() {
        assert_eq!(Outcome::Timeout.status(false), 124);
        assert_eq!(Outcome::Timeout.status(true), 124);
        assert_eq!(Outcome::Code(0).status(true), 0);
        assert_eq!(Outcome::Code(1).status(false), 1);
        assert_eq!(Outcome::Code(3).status(false), 3);
        assert_eq!(Outcome::Error.max(Outcome::Code(0)), Outcome::Error);
        assert_eq!(Outcome::Error.max(Outcome::Timeout), Outcome::Error);
        assert!(Outcome::Code(0) < Outcome::Warning);
    }
}
