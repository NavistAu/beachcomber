//! Command handlers extracted from `src/main.rs`.
//!
//! Each handler accepts a parsed clap subcommand value plus a `&Config`
//! and returns an [`Outcome`](crate::cli::exit::Outcome). Handlers must not
//! call `std::process::exit`; the exit code is `main`'s.

pub mod check;
pub mod daemon;
pub mod eval;
pub mod get;
pub mod history;
pub mod init;
pub mod kill;
pub mod migrate;
pub mod put;
pub mod refresh;
pub mod status;
pub mod trust;
pub mod verbose;
pub mod watch;
pub mod watch_until;
