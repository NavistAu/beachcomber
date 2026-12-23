use beachcomber::trust;
use clap::{Parser, Subcommand};
use comb_ditty::commands::{self, Env};
use comb_ditty::fetch::HttpTransport;
use comb_ditty::registry::{DittyStore, current_host_target};
use std::ffi::OsString;
use std::io::{self, IsTerminal};
use std::path::PathBuf;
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
    Search {
        query: Option<String>,
        /// Include archived and moved ditties
        #[arg(short, long)]
        all: bool,
    },
    /// Verify and execute a specific ditty's managed binary (<repo>/<subpath...>/<cmd> or <name>/<cmd>)
    Run {
        target: String,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    /// Scaffold a new ditty directory with ditty.toml and a starter provider config
    Init {
        name: String,
        /// Parent directory in which to create <NAME> (defaults to current directory)
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Author name for ditty.toml
        #[arg(long)]
        author: Option<String>,
        /// Short description for ditty.toml
        #[arg(long)]
        description: Option<String>,
    },
    /// Validate a ditty directory or a multi-ditty repository
    Check {
        /// Path to a ditty directory or repository root (defaults to '.')
        path: Option<PathBuf>,
        /// Validate as official NavistAu/beachcomber-cove ditties
        #[arg(long)]
        official: bool,
    },
    /// Generate or verify index.toml and index.json for a ditty repository
    Index {
        /// Repository root directory to scan (defaults to '.')
        dir: Option<PathBuf>,
        /// Verify existing index.toml and index.json match generated output without writing
        #[arg(long)]
        check: bool,
    },
    /// Trust a ditty author (optionally scoped to a repo and/or subpath) or list trusted authors
    Trust {
        /// Canonical HTTPS profile/org URL of the author (e.g. https://github.com/alice), or 'list'
        author: Option<String>,
        /// Scope trust to a specific repository (e.g. owner/repo or NavistAu/beachcomber-cove)
        #[arg(long)]
        repo: Option<String>,
        /// Scope trust to a relative subpath prefix (e.g. themes or comb/ui)
        #[arg(long)]
        path: Option<String>,
        /// List all trusted ditty authors
        #[arg(short, long)]
        list: bool,
    },
    /// Revoke trust for a ditty author matching the given --repo / --path scope
    Untrust {
        /// Canonical HTTPS profile/org URL of the author
        author: String,
        /// Repository scope to untrust
        #[arg(long)]
        repo: Option<String>,
        /// Relative subpath scope to untrust
        #[arg(long)]
        path: Option<String>,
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
    let mut out = io::stdout().lock();
    let mut err = io::stderr().lock();

    let result = match cli.command {
        Command::Init {
            name,
            dir,
            author,
            description,
        } => commands::cmd_init(
            &name,
            dir.as_deref(),
            author.as_deref(),
            description.as_deref(),
            &mut out,
        ),
        Command::Check { path, official } => {
            commands::cmd_check(path.as_deref(), official, &mut out, &mut err)
        }
        Command::Index { dir, check } => {
            commands::cmd_index(dir.as_deref(), check, &mut out, &mut err)
        }
        other => {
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
            match other {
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
                Command::Search { query, all } => {
                    commands::cmd_search(&env, query.as_deref(), all, &mut out)
                }
                Command::Run { target, args } => commands::cmd_run(&env, &target, &args),
                Command::Trust {
                    author,
                    repo,
                    path,
                    list,
                } => commands::cmd_trust(
                    &env,
                    author.as_deref(),
                    repo.as_deref(),
                    path.as_deref(),
                    list,
                    &mut out,
                ),
                Command::Untrust { author, repo, path } => {
                    commands::cmd_untrust(&env, &author, repo.as_deref(), path.as_deref(), &mut out)
                }
                Command::Init { .. } | Command::Check { .. } | Command::Index { .. } => {
                    unreachable!()
                }
            }
        }
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
