use beachcomber::cli::commands::check::{CheckCommands, run_check};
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
use beachcomber::cli::output_format::{
    EVAL, Format, GET, HISTORY, STATUS, WATCH, eval_format, get_format, history_format,
    rewrite_suffix, status_format, watch_format,
};
use beachcomber::cli::style::{ColorChoice, Glyphs, Style};
use beachcomber::config::Config;
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;

/// The `comb status` help legend, rendered with the glyph set the user will
/// actually see: `--ascii` anywhere in argv selects the ascii variant (clap
/// builds help before parsing, so the flag is pre-scanned from argv). The
/// unicode variant ends with the ascii translation line; the ascii variant
/// needs no translating and omits it.
fn status_after_help() -> String {
    let ascii = std::env::args().any(|a| a == "--ascii");
    let g = Glyphs::of(ascii);
    let (star, warn, times, dot, rendered) = (g.star, g.warn, g.times, g.dot, g.rendered);
    let mut help = format!(
        "Reading the output:\n\
        \n\
        \x20 PROVIDER  FIELD   SOURCE        VALUE       PATH              AGE    POLL  TTL\n\
        \x20 git       branch  source(head)  main        ~/ws/beachcomber  14s{times}2   37s  {star}  60s{times}12 (12m) {dot}\n\
        \x20 git       branch  rendered      {rendered} main-dev  ~/ws/beachcomber  0s       -   ---\n\
        \n\
        \x20 Each row is one cache ENTRY, returned by a Query ie `comb get`.\n\
        \x20 - ENTRY Refreshes VALUE by SOURCE(PROVIDER.FIELD @ PATH).\n\
        \x20 - Polls and FSEvents Refresh VALUE from SOURCE.\n\
        \x20 - Queries reset AGE.PollCount.\n\
        \x20 - If AGE.PollCount >= TTL.PollCount, the ENTRY Idles.\n\
        \x20   - Idle entries halve their TTL.PollRate each TTL.PollLifetime.\n\
        \x20   - After 4 lifetimes, the ENTRY is Evicted from cache.\n\
        \n\
        \x20 SOURCE source(head)  Which Source of the PROVIDER produced VALUE; `put` / `config(<file>)` for stored data,\n\
        \x20                      `computed(return)` for a leaf a provider line computed\n\
        \x20        rendered      Rendered here, from this shell's directory and environment — never cached\n\
        \x20 VALUE  {rendered} main-dev  A rendered VALUE, marked because it is computed, not stored (cyan with colour on)\n\
        \x20 AGE    43s         RefreshTime:  Time since VALUE Refreshed from SOURCE\n\
        \x20        {times}2          PollCount:    Polls since last Query\n\
        \x20 POLL                             Time until the next Poll / next Retry if Failing\n\
        \x20 TTL    {star} 3..0    {star} Active:       ENTRY is within first TTL.PollLifetime\n\
        \x20                 # Number:        ENTRY is Idle, Polls halve each lifetime, # lifetimes until Eviction\n\
        \x20        {warn} #3                      Failing \u{2014} 3 failures in a row; POLL shows the Retry countdown\n\
        \x20        {warn} stop                    Stopped by _.log.fatal \u{2014} no Retry until an input changes, a reload or a refresh\n\
        \x20        60s{times}12      PollLifetime: Current lifetime, ie 720s with 12 VALUE Refreshes\n\
        \x20                      PollRate:   Every 60s\n\
        \x20                      PollCount:  12 times\n\
        \x20        (12m)       EvictTime:    Total time to Eviction\n\
        \x20        {dot}         {dot} Watch:        Watches files while Active; not during the Idle countdown,\n\
        \x20                                  when a Query checks them instead\n\
        \x20                 <blank>          No FSEvents, Refreshes only by Polling"
    );
    if !ascii {
        help.push_str(
            "\n\nWith --ascii: * ! x - > replace \u{2605} \u{26a0} \u{00d7} \u{2219} \u{25b8}.",
        );
    }
    help
}

#[derive(Parser, Clone)]
#[command(
    name = "comb",
    version = env!("BEACHCOMBER_VERSION"),
    author = "NavistAu <https://beachcomber.sh>",
    about = "Centralized shell state daemon (beachcomber)",
    long_about = "beachcomber — a daemon that caches shell environment state.\n\n\
        One cache, many consumers. Every prompt, status bar, and script reads\n\
        from the same fast source instead of independently forking processes.\n\n\
        https://beachcomber.sh\n\
        MIT License — Copyright NavistAu",
    after_help = "Format suffixes are the short spelling of -f on get, watch, status and eval: comb g.j (json), \
        g.s (sh), g.c / g.C (csv, CSV with a header row), g.t / g.T (tsv, TSV with a header row), \
        g.f TEMPLATE (a template)."
)]
struct Cli {
    /// A read that finds nothing exits 1 rather than 0 (`get`, `eval`)
    #[arg(
        short = 'S',
        long,
        global = true,
        env = "BEACHCOMBER_STRICT",
        value_parser = clap::builder::FalseyValueParser::new(),
        hide_env_values = true
    )]
    strict: bool,
    /// Colour: auto (a terminal, unless NO_COLOR is set), always or never.
    /// Wins over NO_COLOR, for comb's own output and the template filters alike
    #[arg(short = 'c', long, global = true, value_enum, value_name = "WHEN", default_value_t = ColorChoice::Auto)]
    color: ColorChoice,
    /// Render templates with `_.exec()` off: a template that calls it fails,
    /// naming why, and nothing is spawned
    #[arg(long, global = true)]
    no_exec: bool,
    /// Do not auto-start the daemon if it is not already running
    #[arg(long, global = true)]
    no_autostart: bool,
    /// ASCII glyphs only (no Unicode box drawing, marks or ellipsis)
    #[arg(long, global = true)]
    ascii: bool,
    /// The daemon's socket. Beats `[daemon] socket_path` and
    /// `$BEACHCOMBER_SOCKET`, which it matches
    #[arg(long, global = true, value_name = "PATH")]
    socket: Option<PathBuf>,
    /// `get`: say how each value was read, on stderr, through the same `-f`.
    /// `-v` its age, source and layer with error and warn lines; `-vv` adds
    /// where it answered from, what it hid and info lines; `-vvv` the rest of
    /// its `:cache` and debug lines
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    verbose: u8,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Clone)]
enum Commands {
    /// Run the daemon (usually auto-launched via socket activation)
    #[command(visible_alias = "d")]
    Daemon {
        /// Exit automatically when the spawning parent process dies. Used by the
        /// test harness so a daemon never outlives the test that spawned it —
        /// even when the test process is SIGKILLed (which skips normal cleanup).
        #[arg(long)]
        exit_with_parent: bool,
        /// Exempt this daemon from orphan reaping by the canonical daemon.
        /// For deliberate, supervised daemons on non-canonical sockets (a
        /// supervisor parents the process to PID 1, which otherwise marks it
        /// orphaned). The flag only needs to be visible in argv.
        #[arg(long)]
        no_reap: bool,
        /// Write a newline to this inherited file descriptor once the socket
        /// is served (or a daemon of this build already serves it), then close
        /// it. A daemon that exits first closes it unwritten. How comb and
        /// every SDK know a daemon they started is up.
        #[arg(long, value_name = "FD", value_parser = clap::value_parser!(i32).range(3..))]
        ready_fd: Option<i32>,
    },
    /// Query one or more cached values.
    ///
    /// Positionals are keys (`provider.field`). After the first, a last positional that starts
    /// with `/`, `~` or `.` is the directory to address, the same as --path; no key starts so.
    #[command(visible_alias = "g")]
    Get {
        /// Keys to read (e.g., "hostname.name", "git.branch"); after the first, a last one
        /// starting with /, ~ or . is the directory to address, the same as --path
        #[arg(required = true, num_args = 1..)]
        keys: Vec<String>,
        #[command(flatten)]
        path: PathArgs,
        #[arg(short, long, default_value = "text", value_parser = get_format, help = GET.help())]
        format: Format,
        /// Re-execute every source the key demands, each at the instance that answers for the directory; static records survive
        #[arg(long)]
        force: bool,
        /// Synchronously validate input files, walked root directories, and tree-watch barriers before answering (default serves warm cache directly from memory)
        #[arg(long)]
        fresh: bool,
        /// Shorthand: `-F` = `--fresh`, `-FF` = `--force`
        #[arg(short = 'F', action = clap::ArgAction::Count)]
        freshness: u8,
        /// How long to wait for a run the read needs before answering what is stored: a duration
        /// (`0` answers at once) or `forever`. Without it, a stored record waits its Source's
        /// budget, and a cold read or --force waits for the run
        #[arg(short = 'w', long, value_name = "DURATION|forever", value_parser = str::parse::<beachcomber::protocol::Wait>)]
        wait: Option<beachcomber::protocol::Wait>,
        /// Read stdin as a JSON object, put it at PUT_KEY, then read: `comb io PUT_KEY KEY`
        /// spelled as a get. Global unless --path names a directory
        #[arg(short = 'I', long, value_name = "PUT_KEY")]
        stdin: Option<String>,
        #[command(flatten)]
        opts: PutOpts,
    },
    /// Put stdin, then read a render of it, in one call: `comb io <put key> <get key>`
    ///
    /// Reads stdin (a JSON object, at most 1 MB, to EOF within 1s) and puts it at the put key,
    /// then reads the get key as `comb get` does, with the input bound as `input` in templates
    /// (`{{ input.session_id }}`). Either key may hold `{field}`, filled from the input's top-level
    /// fields: `comb io claude_statusline.{session_id} claude.statusline`. Input that is not a JSON
    /// object stores nothing (`-v` says why) and the read goes on. Global unless --path says
    /// otherwise, for the put and the read alike. The same as `comb get <get key> --stdin <put key>`.
    Io {
        /// Node to put the input at; `{field}` is filled from the input
        put_key: String,
        /// Key to read afterwards, as `comb get` reads it; `{field}` is filled from the input
        key: String,
        #[command(flatten)]
        path: PathArgs,
        #[arg(short, long, default_value = "text", value_parser = get_format, help = GET.help())]
        format: Format,
        /// Re-execute every source the key demands, as `comb get --force`
        #[arg(long)]
        force: bool,
        /// Synchronously validate input files, walked root directories, and tree-watch barriers, as `comb get --fresh`
        #[arg(long)]
        fresh: bool,
        /// Shorthand: `-F` = `--fresh`, `-FF` = `--force`
        #[arg(short = 'F', action = clap::ArgAction::Count)]
        freshness: u8,
        /// How long to wait for a run the read needs, as `comb get --wait`
        #[arg(short = 'w', long, value_name = "DURATION|forever", value_parser = str::parse::<beachcomber::protocol::Wait>)]
        wait: Option<beachcomber::protocol::Wait>,
        #[command(flatten)]
        opts: PutOpts,
    },
    /// Show daemon status
    #[command(visible_alias = "s", after_help = status_after_help())]
    Status {
        #[arg(long, short = 'f', default_value = "human", value_parser = status_format, help = STATUS.help())]
        format: Format,
        /// Include rows matching KEY=VALUE (or KEY!=VALUE), repeatable, all must match. Keys: provider (base
        /// name), facet, path, field, source, value, shadowed, lifecycle;
        /// `*` globs, and `-` means none for facet, path and value. Without a
        /// filter on that key, facet=-, value!=- and shadowed=false apply: facet rows, absent values
        /// and records a read here does not take are hidden.
        #[arg(short = 'i', long, visible_alias = "filter", value_name = "KEY=VALUE", action = clap::ArgAction::Append)]
        include: Vec<String>,
        /// Exclude rows matching KEY=VALUE (shorthand for `--include KEY!=VALUE`), repeatable
        #[arg(short = 'e', long, value_name = "KEY=VALUE", action = clap::ArgAction::Append)]
        exclude: Vec<String>,
        /// Show every row: drop the default facet=-, value!=- and shadowed=false filters
        #[arg(long, short = 'a')]
        all: bool,
        /// Sort by column: default (provider, then its facets, field, path), provider, path, field,
        /// value, age, lifecycle, poll_interval
        #[arg(short = 's', long, default_value = "default")]
        sort: String,
        /// Disable value truncation
        #[arg(long)]
        no_trunc: bool,
        /// Maximum width for VALUE in human format: integer or 'auto' (the default): the terminal width, or 120 when stdout is not a terminal.
        #[arg(long)]
        max_width: Option<String>,
        /// Object destructuring depth: 0 unlimited, 1 top-level fields only, 2 one level down.
        /// Default: 2 for human/table, 1 for json/tsv/csv/sh; 0 with --tree.
        #[arg(short = 'd', long)]
        depth: Option<usize>,
        /// Under each value, the layers a read from here consults — templates, then put,
        /// config and Source records, nearest directory first — the one that answered drawn
        /// plainly and the rest dimmed. human, table and json only.
        #[arg(short = 'r', long)]
        tree: bool,
    },
    /// Show everything visible for a directory (shorthand for `comb status --tree` scoped to PATH)
    Inspect {
        /// Directory to inspect (defaults to the current working directory)
        path: Option<String>,
        #[arg(long, short = 'f', default_value = "human", value_parser = status_format, help = STATUS.help())]
        format: Format,
        /// Include rows matching KEY=VALUE (same as `comb status --include`)
        #[arg(short = 'i', long, visible_alias = "filter", value_name = "KEY=VALUE", action = clap::ArgAction::Append)]
        include: Vec<String>,
        /// Exclude rows matching KEY=VALUE (same as `comb status --exclude`)
        #[arg(short = 'e', long, value_name = "KEY=VALUE", action = clap::ArgAction::Append)]
        exclude: Vec<String>,
        /// Show every row (drop the default facet=-, value!=- and shadowed=false filters)
        #[arg(long, short = 'a')]
        all: bool,
    },
    /// Put ephemeral data at any node (in-memory, shadows :persist); null data removes only the :put tier
    #[command(visible_alias = "p")]
    Put {
        /// Node to write (e.g., "myapp.deploy.status", "tools:template.prompt", or "tools:final.prompt")
        key: String,
        /// JSON data (an object at the root, any JSON below it), or `-` to read it from stdin (at most 1 MB, to EOF within 1s); `null` removes the node's `:put` tier
        data: String,
        /// Directory to address, the same as --path; it starts with /, ~ or .
        #[arg(
            value_name = "PATH",
            conflicts_with_all = ["path", "global"],
            value_parser = trailing_dir
        )]
        at: Option<String>,
        /// Expire the node: current for this long (e.g., "30s", "5m"), then kept as long again, then removed
        #[arg(short = 't', long, value_name = "DURATION", value_parser = beachcomber::config::duration_arg)]
        ttl: Option<std::time::Duration>,
        #[command(flatten)]
        path: PathArgs,
    },
    /// Persist data across daemon restarts (shadowed by ephemeral `comb put`); null data removes only the :persist tier
    Persist {
        /// Node to persist (e.g., "myapp.env", "tools:template.prompt", or "tools:final.prompt")
        key: String,
        /// JSON data, or `-` to read it from stdin; `null` removes the node's `:persist` tier
        data: String,
        /// Directory to address, the same as --path; it starts with /, ~ or .
        #[arg(
            value_name = "PATH",
            conflicts_with_all = ["path", "global"],
            value_parser = trailing_dir
        )]
        at: Option<String>,
        /// Expire the persisted node after this duration (e.g., "30m", "24h")
        #[arg(short = 't', long, value_name = "DURATION", value_parser = beachcomber::config::duration_arg)]
        ttl: Option<std::time::Duration>,
        /// Target a named persist store (e.g., "history") instead of the default store
        #[arg(short = 'P', long, value_name = "NAME")]
        store: Option<String>,
        #[command(flatten)]
        path: PathArgs,
    },
    /// Remove user overlays (`:put` / `:persist`) or evict a cached `:eval:memo`
    Rm {
        /// Layer or node to remove (e.g., "myapp.status", "myapp:put.status", "tools:final:put.prompt", "tools:eval:memo.prompt")
        key: String,
        /// Directory to address, the same as --path; it starts with /, ~ or .
        #[arg(
            value_name = "PATH",
            conflicts_with_all = ["path", "global"],
            value_parser = trailing_dir
        )]
        at: Option<String>,
        /// Target a named persist store (e.g., "history") when removing persisted data
        #[arg(short = 'P', long, value_name = "NAME")]
        store: Option<String>,
        #[command(flatten)]
        path: PathArgs,
    },
    /// Show persisted history samples for a key (newest first)
    History {
        /// Key to query (e.g., "battery.percent", "metric.val")
        key: String,
        /// Directory to address, the same as --path; it starts with /, ~ or .
        #[arg(
            value_name = "PATH",
            conflicts_with_all = ["path", "global"],
            value_parser = trailing_dir
        )]
        at: Option<String>,
        /// Maximum number of samples to return (default: 50)
        #[arg(short = 'm', long, visible_alias = "limit", value_name = "N")]
        max: Option<u64>,
        /// Only include samples at or after this bound: a duration relative to now (e.g., "1h", "7d"), ISO-8601 timestamp, or Unix epoch s/ms
        #[arg(long, value_name = "DURATION")]
        since: Option<String>,
        /// Only include samples at or before this bound: a duration relative to now, ISO-8601 timestamp, or Unix epoch s/ms
        #[arg(long, value_name = "DURATION")]
        until: Option<String>,
        /// Query a specific named persist store (e.g., "history")
        #[arg(short = 'P', long, value_name = "NAME")]
        store: Option<String>,
        /// Filter by layer (e.g., "comb:source", "comb:persist", "eval:memo")
        #[arg(short = 'l', long, value_name = "LAYER")]
        layer: Option<String>,
        #[command(flatten)]
        path: PathArgs,
        #[arg(short, long, default_value = "human", value_parser = history_format, help = HISTORY.help())]
        format: Format,
    },
    /// Re-execute the Sources a key demands, each at the instance that answers for the directory
    #[command(visible_alias = "r")]
    Refresh {
        /// Provider key (e.g., "git" or "git.branch")
        key: String,
        /// Directory to address, the same as --path; it starts with /, ~ or .
        #[arg(
            value_name = "PATH",
            conflicts_with_all = ["path", "global"],
            value_parser = trailing_dir
        )]
        at: Option<String>,
        #[command(flatten)]
        path: PathArgs,
    },
    /// Watch a key and stream changes to stdout
    #[command(visible_alias = "w")]
    Watch {
        /// Provider key (e.g., "git.branch")
        key: String,
        /// Directory to address, the same as --path; it starts with /, ~ or .
        #[arg(
            value_name = "PATH",
            conflicts_with_all = ["path", "global"],
            value_parser = trailing_dir
        )]
        at: Option<String>,
        #[command(flatten)]
        path: PathArgs,
        #[arg(short, long, default_value = "text", value_parser = watch_format, help = WATCH.help())]
        format: Format,
    },
    /// Evaluate a value expression against cached values
    #[command(visible_alias = "e")]
    Eval {
        /// Template or expression: `{{ provider.field }}`, or text with several tags
        template: String,
        /// Directory to address, the same as --path; it starts with /, ~ or .
        #[arg(
            value_name = "PATH",
            conflicts_with_all = ["path", "global"],
            value_parser = trailing_dir
        )]
        at: Option<String>,
        #[command(flatten)]
        path: PathArgs,
        #[arg(short, long, default_value = "text", value_parser = eval_format, help = EVAL.help())]
        format: Format,
        /// Synchronously validate input files, walked root directories, and tree-watch barriers, as `comb get --fresh`
        #[arg(short = 'F', long)]
        fresh: bool,
    },
    /// Detect installed tools and show integration snippets; with a shell,
    /// print the wrapper to `eval` in its rc file (`eval "$(comb init zsh)"`)
    #[command(visible_alias = "i")]
    Init {
        #[arg(value_parser = ["bash", "zsh", "fish"])]
        shell: Option<String>,
    },
    /// The shared resolver shells' `comb` wrapper talks to (internal)
    #[command(hide = true)]
    Resolver {
        #[command(subcommand)]
        command: ResolverCommand,
    },
    /// Run health checks
    #[command(visible_alias = "c")]
    Check {
        /// How long to keep trying to reach the daemon before reporting it
        /// unreachable: `0` for a single attempt, or e.g. `250ms`, `2s`
        #[arg(
            long,
            global = true,
            value_name = "DURATION",
            default_value = "1s",
            value_parser = beachcomber::config::duration_arg
        )]
        connect_timeout: std::time::Duration,
        #[command(subcommand)]
        check_cmd: Option<CheckCommands>,
    },
    /// Migrate config files to this comb's schema, printing a diff of each.
    /// The daemon migrates the files migration is on for when it loads config;
    /// this migrates the files named even where `schema.migrate = false`
    Migrate {
        /// The files to migrate (default: config.toml and every conf.d/*.toml
        /// migration is on for)
        #[arg(value_name = "FILE")]
        files: Vec<PathBuf>,
        /// Print the diffs and write nothing
        #[arg(short = 'n', long)]
        dry_run: bool,
    },
    /// Review a project file (.comb.toml) or a plugin library and approve it by its content.
    /// Untrusted, a project file applies its read-only parts with its acting calls off, and a
    /// plugin does not load. Asks on a terminal; refuses without one
    Trust {
        /// The file to review
        #[arg(value_name = "PATH", required_unless_present = "all")]
        path: Option<PathBuf>,
        /// List every approval and whether it still holds
        #[arg(short = 'a', long, visible_alias = "list", conflicts_with = "path")]
        all: bool,
        /// Show a plugin's sha256 whole
        #[arg(long)]
        no_trunc: bool,
    },
    /// Withdraw the approval of a project file or plugin library
    Untrust {
        /// The file
        #[arg(value_name = "PATH")]
        path: PathBuf,
    },
    /// Assign a query result to a shell variable without a subshell (requires the shell wrapper)
    Let {
        /// Target variable name followed by the comb command (e.g. `comb let branch g git.branch`)
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        _args: Vec<String>,
    },
    /// Stop the running daemon (it will socket-activate on the next query)
    #[command(visible_alias = "k")]
    Kill {
        /// How long to wait for the daemon to exit, e.g. `5s` or `500ms`
        #[arg(
            short = 'W',
            long,
            value_name = "DURATION",
            default_value = "5s",
            value_parser = beachcomber::config::duration_arg
        )]
        timeout: std::time::Duration,
    },
}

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

/// A trailing `[PATH]`: a directory only when it starts with `/`, `~` or
/// `.`, the one rule `get` reads its last argument by
/// ([`is_path_like`](beachcomber::cli::commands::get::is_path_like)). Where the
/// last argument can only be a directory, anything else is refused with the
/// spelling that would have worked.
fn trailing_dir(arg: &str) -> Result<String, String> {
    if beachcomber::cli::commands::get::is_path_like(arg) {
        Ok(arg.to_string())
    } else {
        Err(format!(
            "{arg} is not a directory: write ./{arg} or --path {arg}"
        ))
    }
}

/// `-p/--path` / `--global`, shared by every command that addresses a
/// directory — get, put, refresh, watch and eval — beside the trailing
/// `[PATH]` each takes, so all five say the same thing in the same words.
/// The options of a put, on `put` and on the put `io` and `get --stdin` make.
#[derive(clap::Args, Clone)]
struct PutOpts {
    /// Expire the node: current for this long (e.g., "30s", "5m"), then kept as long again, then removed; reads do not renew it, the next put does. Whole seconds, at least 1s; not with null data
    #[arg(short = 't', long, value_name = "DURATION", value_parser = beachcomber::config::duration_arg)]
    ttl: Option<std::time::Duration>,
    /// Keep the put across a daemon restart, best effort: in the cache directory, which may be cleared
    #[arg(short = 'P', long)]
    persist: bool,
}

#[derive(clap::Args, Clone)]
struct PathArgs {
    /// Directory to address (default: the current directory)
    #[arg(short = 'p', long, value_name = "PATH")]
    path: Option<String>,
    /// Address the global entry ($HOME) instead of a directory
    #[arg(short = 'g', long, conflicts_with = "path")]
    global: bool,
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

#[derive(Subcommand, Clone)]
enum ResolverCommand {
    /// Serve shells (started by `attach`)
    Serve,
    /// Attach shell `--pid`: print its request, response and lock FIFOs
    Attach {
        #[arg(long)]
        pid: i32,
    },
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
    // A command that only talks to a running daemon needs the socket from
    // the configuration, and the rest only when it must start or restart one
    // ([`Daemon`]); only `daemon` and `check` load it whole. Loading does not
    // write: only the daemon migrates config files (and `comb migrate`).
    let mut loaded = std::cell::OnceCell::new();
    let socket_flag = cli.socket.clone();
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
                style,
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
            key,
            at,
            path: PathArgs { path, global },
            format,
        } => {
            let effective_path = match cli_path(global, path.or(at)) {
                Ok(p) => p,
                Err(code) => return code,
            };
            run_watch(&daemon(), &key, effective_path.as_deref(), format, style)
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
            no_trunc,
        } => beachcomber::cli::commands::trust::run_trust(path, all, no_trunc, load(), style),
        Commands::Let { .. } => {
            beachcomber::cli::report::error(
                "let",
                "requires the shell wrapper — source \"${XDG_CACHE_HOME:-$HOME/.cache}/beachcomber/init.zsh\" (or init.bash)",
            );
            Outcome::Error
        }
        Commands::Untrust { path } => beachcomber::cli::commands::trust::run_untrust(&path),
        Commands::Migrate { .. } => unreachable!("run before the config is loaded"),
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
        let cli = Cli::try_parse_from(["comb", "migrate", "-n"]).unwrap();
        assert!(matches!(
            cli.command,
            Commands::Migrate { dry_run: true, .. }
        ));
        let cli = Cli::try_parse_from(["comb", "kill", "-W", "2s"]).unwrap();
        assert!(matches!(cli.command, Commands::Kill { .. }));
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
