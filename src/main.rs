use beachcomber::cli::args::{Cli, Commands, PathArgs, PutOpts, ResolverCommand};
use beachcomber::cli::commands::check::run_check;
use beachcomber::cli::commands::daemon::run_daemon;
use beachcomber::cli::commands::get::{expand_brace_keys, run_get, split_keys_and_path};
use beachcomber::cli::commands::history::{HistoryArgs, run_history};
use beachcomber::cli::commands::init::run_init;
use beachcomber::cli::commands::kill::run_kill;
use beachcomber::cli::commands::put::{run_put, run_rm};
use beachcomber::cli::commands::refresh::run_refresh;
use beachcomber::cli::commands::watch::run_watch;
use beachcomber::cli::connect::Daemon;
use beachcomber::cli::exit::Outcome;
use beachcomber::cli::output_format::{Format, rewrite_suffix};
use beachcomber::cli::style::{ColorChoice, Style};
use beachcomber::config::Config;
use clap::Parser;
use std::process::ExitCode;

/// The path a `get`, `put`, `refresh`, `watch` or `eval` addresses: `Ok(None)` for `--global` (the
/// daemon's global entry, which is `$HOME`), otherwise the requested path made
/// absolute, otherwise the current working directory.
///
/// A relative path is the caller's, not the daemon's: the daemon canonicalises
/// what it receives against *its own* working directory, so `comb g git.branch .`
/// would otherwise answer for wherever the daemon happened to be started. The
/// cwd is read only when it is needed — an absolute path must keep working from
/// a directory that no longer exists — and when it is needed and unreadable the
/// answer is an error, never a silent read of the global entry.
fn cli_path(global: bool, requested: Option<String>) -> Result<Option<String>, Outcome> {
    if global {
        return Ok(None);
    }
    // A `~` the shell left alone (it was quoted) means what it would have
    // expanded to; a relative path is the caller's.
    libbeachcomber::path::normalise(
        requested.as_deref(),
        std::env::var("HOME").ok().as_deref(),
        beachcomber::cli::current_dir,
    )
    .map(Some)
    .map_err(|e| {
        beachcomber::cli::report::error_named(e);
        Outcome::Error
    })
}

fn main() -> ExitCode {
    // Rust's runtime ignores SIGPIPE, which turns `comb status | head` into
    // a broken-pipe panic on the first write after the reader exits. Restore
    // the default disposition so the process dies silently like any CLI.
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }

    let args = match rewrite_suffix(std::env::args().collect()) {
        Ok(args) => args,
        Err(e) => {
            beachcomber::cli::report::error_named(e);
            return Outcome::Error.code(false);
        }
    };
    let cli = Cli::parse_from(args);
    cli.color.apply_to_env();
    beachcomber::cli::report::init(cli.color, cli.theme.as_deref());
    beachcomber::cli::set_no_exec(cli.no_exec);
    beachcomber::cli::set_no_autostart(cli.no_autostart);
    let strict = cli.strict;
    run(cli).code(strict)
}

/// What the resolver runs for a shell's `comb <args>`: `main`, for `get` and
/// `eval` only. `None` hands it back to the binary: another command, an
/// argument that is not UTF-8 (`main` would refuse it), a usage error (the
/// binary prints it exactly), or `-v`.
fn answer(args: Vec<std::ffi::OsString>) -> Option<u8> {
    let args: Vec<String> = std::iter::once(Some("comb".to_string()))
        .chain(args.into_iter().map(|a| a.into_string().ok()))
        .collect::<Option<_>>()?;
    let cli = parsed(args)?;
    // `-v` installs a process-wide tracing filter the first time, which a
    // worker would keep for every later request.
    if !matches!(
        cli.command,
        Commands::Get { stdin: None, .. } | Commands::Eval { .. }
    ) || cli.verbose > 0
    {
        return None;
    }
    cli.color.apply_to_env();
    beachcomber::cli::report::init(cli.color, cli.theme.as_deref());
    beachcomber::cli::set_no_exec(cli.no_exec);
    beachcomber::cli::set_no_autostart(cli.no_autostart);
    let strict = cli.strict;
    beachcomber::cli::set_strict(strict);
    Some(run(cli).status(strict))
}

/// `args` parsed, as `main` parses them, remembered: a prompt asks the same
/// few things every time. Parsing reads no file and one variable,
/// `BEACHCOMBER_STRICT` (`--strict`'s), so those are the key. `None`: a
/// usage error, or a suffix `main` refuses.
fn parsed(args: Vec<String>) -> Option<Cli> {
    type Key = (Vec<String>, Option<std::ffi::OsString>);
    static SEEN: std::sync::Mutex<Option<std::collections::HashMap<Key, Cli>>> =
        std::sync::Mutex::new(None);
    let key = (args, std::env::var_os("BEACHCOMBER_STRICT"));
    let mut seen = SEEN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let seen = seen.get_or_insert_with(Default::default);
    if let Some(cli) = seen.get(&key) {
        return Some(cli.clone());
    }
    let cli = Cli::try_parse_from(rewrite_suffix(key.0.clone()).ok()?).ok()?;
    if seen.len() >= 256 {
        seen.clear();
    }
    seen.insert(key, cli.clone());
    Some(cli)
}

/// Run the command `cli` names.
fn run(cli: Cli) -> Outcome {
    let style = Style::detect(cli.color, cli.ascii);
    // Only the daemon writes the managed defaults, and it does so before
    // `Config::load()` reads the directory, so the defaults it seeds are this
    // binary's. A directory it cannot write is a refusal to start (spec §3.3).
    if matches!(cli.command, Commands::Daemon { .. }) {
        let dir = Config::defaults_dir_for(&Config::config_path());
        if let Err(e) =
            beachcomber::daemon::defaults::write_managed_defaults(&dir, env!("BEACHCOMBER_VERSION"))
        {
            beachcomber::cli::report::error(
                "daemon",
                format_args!("could not write managed defaults to {}: {e}", dir.display()),
            );
            return Outcome::Error;
        }
    }
    // `migrate` reads no config: it is what migrates it.
    if let Commands::Migrate { files, dry_run } = &cli.command {
        return beachcomber::cli::commands::migrate::run_migrate(files, *dry_run);
    }
    // External subcommands (`comb <name>`) dispatch without loading config.
    if let Commands::External(args) = &cli.command {
        return beachcomber::cli::external::dispatch(&cli, args);
    }
    // A command that only talks to a running daemon needs the socket from
    // the configuration, and the rest only when it must start or restart one
    // ([`Daemon`]); only `daemon` and `check` load it whole. Loading does not
    // write: only the daemon migrates config files (and `comb migrate`).
    let mut loaded = std::cell::OnceCell::new();
    let socket_flag = cli.socket.clone();
    let cli_theme = cli.theme.clone();
    let (cli_verbose, cli_color, cli_ascii) = (cli.verbose, cli.color, cli.ascii);
    let migrates = matches!(cli.command, Commands::Daemon { .. });
    let load = || {
        loaded.get_or_init(|| {
            let mut config = if migrates {
                Config::load_for_daemon()
            } else {
                Config::load()
            };
            config.set_socket_flag(socket_flag.clone());
            config
        })
    };
    let daemon = || Daemon {
        socket: Config::socket_only(socket_flag.as_deref()),
        config: &load,
    };

    match cli.command {
        Commands::Daemon {
            exit_with_parent,
            // Read by the reaping canonical daemon from our argv, not by us.
            no_reap: _,
            ready_fd,
        } => {
            let socket_path = load().resolve_socket_path();
            let config = loaded.take().expect("loaded above");
            run_daemon(socket_path, config, exit_with_parent, ready_fd)
        }
        Commands::Get {
            keys,
            path,
            format,
            force,
            fresh,
            freshness,
            wait,
            stdin,
            opts,
        } => {
            let force = force || freshness >= 2;
            let fresh = fresh || freshness == 1;
            read(
                &daemon(),
                stdin.as_deref(),
                opts,
                keys,
                path,
                format,
                force,
                fresh,
                wait,
                style,
                cli_verbose,
                cli_color,
                cli_ascii,
            )
        }
        Commands::Io {
            put_key,
            key,
            path,
            format,
            force,
            fresh,
            freshness,
            wait,
            opts,
        } => {
            let force = force || freshness >= 2;
            let fresh = fresh || freshness == 1;
            read(
                &daemon(),
                Some(&put_key),
                opts,
                vec![key],
                path,
                format,
                force,
                fresh,
                wait,
                style,
                cli_verbose,
                cli_color,
                cli_ascii,
            )
        }
        Commands::Status {
            format,
            include,
            exclude,
            all,
            sort,
            no_trunc,
            max_width,
            depth,
            tree,
        } => {
            let filters = merge_include_exclude(include, exclude);
            beachcomber::cli::commands::status::run_status(
                &daemon(),
                &format,
                &filters,
                all,
                &sort,
                no_trunc,
                max_width.as_deref(),
                style,
                cli_theme.as_deref(),
                depth,
                tree,
            )
        }
        Commands::Inspect {
            path,
            format,
            include,
            exclude,
            all,
            no_trunc,
            max_width,
        } => {
            let resolved = match path {
                Some(p) => match cli_path(false, Some(p)) {
                    Ok(p) => p,
                    Err(code) => return code,
                },
                None => None,
            };
            let filters = merge_include_exclude(include, exclude);
            beachcomber::cli::commands::status::run_inspect(
                &daemon(),
                resolved.as_deref(),
                &format,
                &filters,
                all,
                no_trunc,
                max_width.as_deref(),
                style,
                cli_theme.as_deref(),
            )
        }
        Commands::Put {
            key,
            data,
            at,
            ttl,
            path: PathArgs { path, global },
        } => {
            let effective_path = match cli_path(global, path.or(at)) {
                Ok(p) => p,
                Err(code) => return code,
            };
            run_put(
                &daemon(),
                &key,
                &data,
                ttl,
                false,
                None,
                effective_path.as_deref(),
                cli_verbose > 0,
            )
        }
        Commands::Persist {
            key,
            data,
            at,
            ttl,
            store,
            path: PathArgs { path, global },
        } => {
            let effective_path = match cli_path(global, path.or(at)) {
                Ok(p) => p,
                Err(code) => return code,
            };
            run_put(
                &daemon(),
                &key,
                &data,
                ttl,
                true,
                store.as_deref(),
                effective_path.as_deref(),
                cli_verbose > 0,
            )
        }
        Commands::Rm {
            key,
            at,
            store,
            path: PathArgs { path, global },
        } => {
            let effective_path = match cli_path(global, path.or(at)) {
                Ok(p) => p,
                Err(code) => return code,
            };
            run_rm(&daemon(), &key, store.as_deref(), effective_path.as_deref())
        }
        Commands::History {
            key,
            at,
            max,
            since,
            until,
            store,
            layer,
            path: PathArgs { path, global },
            format,
        } => {
            let effective_path = match cli_path(global, path.or(at)) {
                Ok(p) => p,
                Err(code) => return code,
            };
            run_history(
                &daemon(),
                &HistoryArgs {
                    key: &key,
                    path: effective_path.as_deref(),
                    layer: layer.as_deref(),
                    store: store.as_deref(),
                    limit: max,
                    since: since.as_deref(),
                    until: until.as_deref(),
                    format: &format,
                    style,
                },
            )
        }
        Commands::Refresh {
            key,
            at,
            path: PathArgs { path, global },
        } => {
            let effective_path = match cli_path(global, path.or(at)) {
                Ok(p) => p,
                Err(code) => return code,
            };
            run_refresh(&daemon(), &key, effective_path.as_deref())
        }
        Commands::Watch {
            keys,
            path: PathArgs { path, global },
            format,
            until,
            timeout,
            quiet,
        } => {
            let (keys, resolved_path) = split_keys_and_path(keys, path);
            let keys = expand_brace_keys(keys);
            if global && resolved_path.is_some() {
                beachcomber::cli::report::error("--global", "cannot be combined with a path");
                return Outcome::Error;
            }
            let effective_path = match cli_path(global, resolved_path) {
                Ok(p) => p,
                Err(code) => return code,
            };
            run_watch(
                &daemon(),
                &keys,
                effective_path.as_deref(),
                format,
                until.as_deref(),
                timeout,
                quiet,
                style,
            )
        }
        Commands::Eval {
            template,
            at,
            path: PathArgs { path, global },
            format,
            fresh,
        } => {
            // `eval` is a query like `get`, so it addresses the same path: the
            // one given, the global entry, else the caller's directory.
            let path = match cli_path(global, path.or(at)) {
                Ok(p) => p,
                Err(code) => return code,
            };
            beachcomber::cli::commands::eval::run_eval(
                &daemon(),
                &template,
                path.as_deref(),
                format,
                fresh,
                style,
            )
        }
        Commands::Init { shell: None } => run_init(),
        Commands::Init { shell: Some(shell) } => {
            print!("{}", beachcomber::cli::commands::init::wrapper(&shell));
            Outcome::Done
        }
        Commands::Resolver { command } => {
            let socket = daemon().socket.0;
            let done = match command {
                ResolverCommand::Serve => beachcomber::cli::resolver::serve(&socket, answer),
                ResolverCommand::Attach { pid } => {
                    beachcomber::cli::resolver::attach(&socket, pid).map(|paths| print!("{paths}"))
                }
            };
            match done {
                Ok(()) => Outcome::Done,
                Err(e) => {
                    beachcomber::cli::report::error("resolver", e);
                    Outcome::Error
                }
            }
        }
        Commands::Check {
            connect_timeout,
            check_cmd,
        } => run_check(load(), check_cmd, connect_timeout, style),
        Commands::Kill { timeout } => run_kill(&daemon().socket.0, timeout),
        Commands::Trust {
            path,
            all,
            author,
            repo,
            no_trunc,
        } => {
            if let Some(author) = author {
                beachcomber::cli::commands::trust::run_trust_author(&author, repo.as_deref())
            } else {
                beachcomber::cli::commands::trust::run_trust(
                    &daemon(),
                    path,
                    all,
                    no_trunc,
                    load(),
                    style,
                )
            }
        }
        Commands::Let { .. } => {
            beachcomber::cli::report::error(
                "let",
                "requires the shell wrapper — source \"${XDG_CACHE_HOME:-$HOME/.cache}/beachcomber/init.zsh\" (or init.bash)",
            );
            Outcome::Error
        }
        Commands::Untrust { path, author, repo } => {
            if let Some(author) = author {
                beachcomber::cli::commands::trust::run_untrust_author(&author, repo.as_deref())
            } else if let Some(path) = path {
                beachcomber::cli::commands::trust::run_untrust(&path)
            } else {
                beachcomber::cli::report::error("untrust", "name a file or --author");
                Outcome::Error
            }
        }
        Commands::Migrate { .. } | Commands::External(_) => {
            unreachable!("run before the config is loaded")
        }
    }
}

/// Combine `--include` predicates with negated `--exclude` predicates.
///
/// `--exclude key=value` becomes `key!=value` (and `key!=value` flips to `key=value`),
/// so both flow through the same `apply_filters` and `provider_could_pass` logic.
fn merge_include_exclude(mut include: Vec<String>, exclude: Vec<String>) -> Vec<String> {
    for expr in exclude {
        if let Some(eq) = expr.find('=') {
            if let Some(key) = expr[..eq].strip_suffix('!') {
                include.push(format!("{key}={}", &expr[eq + 1..]));
            } else {
                include.push(format!("{}!={}", &expr[..eq], &expr[eq + 1..]));
            }
        } else {
            include.push(expr);
        }
    }
    include
}

/// `comb get` and `comb io`: the path rules both share, then the read.
/// `put_key` is the `io` spelling, whichever way it was written.
#[allow(clippy::too_many_arguments)]
fn read(
    daemon: &Daemon<'_>,
    put_key: Option<&str>,
    PutOpts { ttl, persist }: PutOpts,
    keys: Vec<String>,
    PathArgs { path, global }: PathArgs,
    format: Format,
    force: bool,
    fresh: bool,
    wait: Option<beachcomber::protocol::Wait>,
    style: Style,
    verbose: u8,
    color: ColorChoice,
    ascii: bool,
) -> Outcome {
    if put_key.is_none() && (ttl.is_some() || persist) {
        let flag = if ttl.is_some() { "--ttl" } else { "--persist" };
        beachcomber::cli::report::error(flag, "only the put of --stdin takes it");
        return Outcome::Error;
    }
    let (keys, resolved_path) = split_keys_and_path(keys, path);
    let keys = expand_brace_keys(keys);
    // `--global` addresses $HOME, which the daemon keys as the pathless
    // global entry, so it is sent as "no path" — and it cannot be
    // combined with a path, whether that came from `--path` (clap
    // refuses it) or from a trailing positional.
    if global && resolved_path.is_some() {
        beachcomber::cli::report::error("--global", "cannot be combined with a path");
        return Outcome::Error;
    }
    // The input of `io` is about a session or a host, not a directory.
    let global = global || (put_key.is_some() && resolved_path.is_none());
    let effective_path = match cli_path(global, resolved_path) {
        Ok(p) => p,
        Err(code) => return code,
    };
    run_get(
        daemon,
        put_key.map(|k| (k, ttl, persist)),
        &keys,
        effective_path.as_deref(),
        format,
        force,
        fresh,
        wait.unwrap_or_default(),
        style,
        verbose,
        Style::new(
            color,
            beachcomber::cli::style::no_color(std::env::var_os("NO_COLOR").as_deref()),
            std::io::IsTerminal::is_terminal(&std::io::stderr()),
            ascii,
        )
        .color,
    )
}

#[cfg(test)]
mod cli_flag_tests {
    use super::{Cli, Commands, merge_include_exclude};
    use clap::{CommandFactory, Parser};

    #[test]
    fn clap_command_tree_has_no_flag_collisions() {
        Cli::command().debug_assert();
    }

    #[test]
    fn short_flags_parse_across_subcommands() {
        let cli = Cli::try_parse_from([
            "comb",
            "-S",
            "-c",
            "never",
            "g",
            "-g",
            "-FF",
            "-w",
            "0",
            "git.branch",
        ])
        .unwrap();
        assert!(cli.strict);
        match cli.command {
            Commands::Get {
                path, freshness, ..
            } => {
                assert!(path.global);
                assert_eq!(freshness, 2);
            }
            _ => panic!("expected Get"),
        }

        let cli = Cli::try_parse_from([
            "comb",
            "s",
            "-i",
            "provider=git",
            "-e",
            "lifecycle=static",
            "-s",
            "age",
            "-r",
            "-d",
            "2",
        ])
        .unwrap();
        match cli.command {
            Commands::Status {
                include,
                exclude,
                sort,
                tree,
                depth,
                ..
            } => {
                assert_eq!(include, vec!["provider=git"]);
                assert_eq!(exclude, vec!["lifecycle=static"]);
                assert_eq!(sort, "age");
                assert!(tree);
                assert_eq!(depth, Some(2));
            }
            _ => panic!("expected Status"),
        }

        let cli = Cli::try_parse_from([
            "comb",
            "history",
            "battery.percent",
            "-m",
            "10",
            "-P",
            "history",
            "-l",
            "comb:source",
        ])
        .unwrap();
        match cli.command {
            Commands::History {
                max, store, layer, ..
            } => {
                assert_eq!(max, Some(10));
                assert_eq!(store.as_deref(), Some("history"));
                assert_eq!(layer.as_deref(), Some("comb:source"));
            }
            _ => panic!("expected History"),
        }

        let cli = Cli::try_parse_from(["comb", "trust", "-a"]).unwrap();
        assert!(matches!(cli.command, Commands::Trust { all: true, .. }));
        let cli = Cli::try_parse_from(["comb", "trust", "--author", "alice"]).unwrap();
        assert!(matches!(
            cli.command,
            Commands::Trust {
                author: Some(ref a),
                repo: None,
                ..
            } if a == "alice"
        ));
        let cli =
            Cli::try_parse_from(["comb", "untrust", "--author", "alice", "--repo", "o/r"]).unwrap();
        assert!(matches!(
            cli.command,
            Commands::Untrust {
                author: Some(ref a),
                repo: Some(ref r),
                ..
            } if a == "alice" && r == "o/r"
        ));
        assert!(Cli::try_parse_from(["comb", "trust", "--repo", "o/r"]).is_err());
        assert!(Cli::try_parse_from(["comb", "trust", "--author", "alice", "-a"]).is_err());
        assert!(
            Cli::try_parse_from(["comb", "untrust", "--author", "alice", ".comb.toml"]).is_err()
        );
        let cli = Cli::try_parse_from(["comb", "migrate", "-n"]).unwrap();
        assert!(matches!(
            cli.command,
            Commands::Migrate { dry_run: true, .. }
        ));
        let cli = Cli::try_parse_from(["comb", "put", "-v", "ps.v", "1"]).unwrap();
        assert_eq!(cli.verbose, 1);
        assert!(matches!(cli.command, Commands::Put { .. }));

        let cli = Cli::try_parse_from(["comb", "persist", "--verbose", "ps.v", "1"]).unwrap();
        assert_eq!(cli.verbose, 1);
        assert!(matches!(cli.command, Commands::Persist { .. }));

        let cli = Cli::try_parse_from(["comb", "kill", "-W", "2s"]).unwrap();
        assert!(matches!(cli.command, Commands::Kill { .. }));

        let cli = Cli::try_parse_from([
            "comb",
            "w",
            "-q",
            "-W",
            "5s",
            "-u",
            "false",
            "git.dirty",
            "git.ahead",
        ])
        .unwrap();
        match cli.command {
            Commands::Watch {
                keys,
                until,
                timeout,
                quiet,
                ..
            } => {
                assert_eq!(keys, vec!["git.dirty", "git.ahead"]);
                assert_eq!(until.as_deref(), Some("false"));
                assert_eq!(timeout, Some(std::time::Duration::from_secs(5)));
                assert!(quiet);
            }
            _ => panic!("expected Watch"),
        }
    }

    #[test]
    fn exclude_negates_predicates_cleanly() {
        let merged = merge_include_exclude(
            vec!["provider=git".into()],
            vec!["lifecycle=static".into(), "value!=-".into()],
        );
        assert_eq!(merged, vec!["provider=git", "lifecycle!=static", "value=-"]);
    }
}
