use beachcomber::trust;
use clap::{Parser, Subcommand};
use comb_ditty::commands::{self, Env};
use comb_ditty::fetch::HttpTransport;
use comb_ditty::registry::{DittyStore, current_host_target};
use std::ffi::OsString;
use std::io::{self, IsTerminal};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "comb-ditty",
    version,
    about = "Extension manager for beachcomber (comb ditty)"
)]
struct Cli {
    /// Use ASCII characters in review trees
    #[arg(long, global = true, env = "BEACHCOMBER_ASCII")]
    ascii: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Install a ditty from the community repo, GitHub, HTTPS URL, or local path
    Add {
        spec: String,
        /// Allow installing non-official executables ([[bins]])
        #[arg(long)]
        allow_bin: bool,
        /// Reinstall the same ditty (never bypasses trust or --allow-bin)
        #[arg(long)]
        force: bool,
    },
    /// Remove an installed ditty
    Rm { name: String },
    /// List installed ditties
    List,
    /// Update one or all installed ditties
    Update {
        name: Option<String>,
        /// Allow installing or updating non-official executables ([[bins]])
        #[arg(long)]
        allow_bin: bool,
    },
    /// Search the community ditty index
    Search { query: Option<String> },
    /// Verify and execute a specific ditty's managed binary (<repo>/<ditty>/<cmd> or <ditty>/<cmd>)
    Run {
        target: String,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
}

fn color_enabled() -> bool {
    if std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        return false;
    }
    if std::env::var_os("CLICOLOR_FORCE").is_some_and(|v| !v.is_empty() && v != "0") {
        return true;
    }
    io::stdout().is_terminal()
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let store = DittyStore::from_xdg();
    let repo_override = match store.effective_repo() {
        Ok(repo) => repo,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let transport = HttpTransport::new();
    let env = Env {
        store,
        trust_path: trust::registry_path(),
        transport: &transport,
        host_target: current_host_target().to_string(),
        is_terminal: trust::is_terminal(),
        repo_override,
        ascii: cli.ascii,
        color: color_enabled(),
        confirm: &trust::confirm,
    };

    let mut out = io::stdout().lock();
    let mut err = io::stderr().lock();
    let result = match cli.command {
        Command::Add {
            spec,
            allow_bin,
            force,
        } => commands::cmd_add(&env, &spec, allow_bin, force, &mut out, &mut err),
        Command::Rm { name } => commands::cmd_rm(&env, &name, &mut out, &mut err),
        Command::List => commands::cmd_list(&env, &mut out),
        Command::Update { name, allow_bin } => {
            commands::cmd_update(&env, name.as_deref(), allow_bin, &mut out, &mut err)
        }
        Command::Search { query } => commands::cmd_search(&env, query.as_deref(), &mut out),
        Command::Run { target, args } => commands::cmd_run(&env, &target, &args),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
