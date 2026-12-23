//! `comb-tail` — chronological log and state-change tailer for the beachcomber daemon.

pub mod app;
pub mod cli;
pub mod config;
pub mod entry;
pub mod filter;
pub mod log_parse;
pub mod scope;
pub mod stream;
pub mod tailer;
pub mod theme;
pub mod ui;
pub mod worker;
