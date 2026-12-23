use crate::cli::commands::check::CheckCommands;
use crate::cli::output_format::{
    EVAL, Format, GET, HISTORY, STATUS, WATCH, eval_format, get_format, history_format,
    status_format, watch_format,
};
use crate::cli::style::{ColorChoice, Glyphs};
use clap::{Parser, Subcommand};
use std::ffi::OsString;
use std::path::PathBuf;

/// The `comb status` help legend, rendered with the glyph set the user will
/// actually see: `--ascii` anywhere in argv selects the ascii variant (clap
/// builds help before parsing, so the flag is pre-scanned from argv). The
/// unicode variant ends with the ascii translation line; the ascii variant
/// needs no translating and omits it.
pub fn status_after_help() -> String {
    let ascii = std::env::args().any(|a| a == "--ascii");
    let g = Glyphs::of(ascii);
    let (star, warn, times, dot, rendered) = (g.star, g.warn, g.times, g.dot, g.rendered);
    let mut help = format!(
        "Reading the output:\n\
        \n\
        \x20 PROVIDER  FIELD   SOURCE        VALUE       PATH              AGE    POLL  TTL\n\
        \x20 git       branch  source(head)  main        ~/ws/beachcomber  14s{times}2   37s  {star}  60s{times}12 (12m) {dot}\n\
        \x20 git       branch  product       {rendered} main-dev  ~/ws/beachcomber  0s       -   ---\n\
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
        \x20        product       Rendered here, from this shell's directory and environment — never cached\n\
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
pub struct Cli {
    /// A read that finds nothing exits 1 rather than 0 (`get`, `eval`)
    #[arg(
        short = 'S',
        long,
        global = true,
        env = "BEACHCOMBER_STRICT",
        value_parser = clap::builder::FalseyValueParser::new(),
        hide_env_values = true
    )]
    pub strict: bool,
    /// Colour: auto (a terminal, unless NO_COLOR is set), always or never.
    /// Wins over NO_COLOR, for comb's own output and the template filters alike
    #[arg(short = 'c', long, global = true, value_enum, value_name = "WHEN", default_value_t = ColorChoice::Auto)]
    pub color: ColorChoice,
    /// Colour theme: auto, dark, light, ansi, mono, or a loaded theme name
    #[arg(long, global = true, env = "COMB_THEME", value_name = "THEME")]
    pub theme: Option<String>,
    /// Render templates with `_.exec()` off: a template that calls it fails,
    /// naming why, and nothing is spawned
    #[arg(long, global = true)]
    pub no_exec: bool,
    /// Do not auto-start the daemon if it is not already running
    #[arg(long, global = true)]
    pub no_autostart: bool,
    /// ASCII glyphs only (no Unicode box drawing, marks or ellipsis)
    #[arg(long, global = true)]
    pub ascii: bool,
    /// The daemon's socket. Beats `[daemon] socket_path` and
    /// `$BEACHCOMBER_SOCKET`, which it matches
    #[arg(long, global = true, value_name = "PATH")]
    pub socket: Option<PathBuf>,
    /// `get`: say how each value was read, on stderr, through the same `-f`.
    /// `-v` its age, source and layer with error and warn lines; `-vv` adds
    /// where it answered from, what it hid and info lines; `-vvv` the rest of
    /// its `:cache` and debug lines. `put`/`persist`: `-v` also warns when the
    /// put hides a lower Source value
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    pub verbose: u8,
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Subcommand, Clone)]
pub enum Commands {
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
        #[arg(short = 'w', long, value_name = "DURATION|forever", value_parser = str::parse::<crate::protocol::Wait>)]
        wait: Option<crate::protocol::Wait>,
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
        #[arg(short = 'w', long, value_name = "DURATION|forever", value_parser = str::parse::<crate::protocol::Wait>)]
        wait: Option<crate::protocol::Wait>,
        #[command(flatten)]
        opts: PutOpts,
    },
    /// Show daemon status
    #[command(visible_alias = "s", after_help = status_after_help())]
    Status {
        #[arg(long, short = 'f', default_value = "human", value_parser = status_format, help = STATUS.help())]
        format: Format,
        /// Include rows matching KEY=VALUE (or KEY!=VALUE), repeatable, all must match. Keys: provider (base
        /// name), facet, path, field, source, value, lifecycle;
        /// `*` globs, and `-` means none for facet, path and value. Without a
        /// filter on that key, facet=- and value!=- apply: facet rows and absent values
        /// are hidden.
        #[arg(short = 'i', long, visible_alias = "filter", value_name = "KEY=VALUE", action = clap::ArgAction::Append)]
        include: Vec<String>,
        /// Exclude rows matching KEY=VALUE (shorthand for `--include KEY!=VALUE`), repeatable
        #[arg(short = 'e', long, value_name = "KEY=VALUE", action = clap::ArgAction::Append)]
        exclude: Vec<String>,
        /// Show every row: drop the default facet=- and value!=- filters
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
        /// Show every row (drop the default facet=- and value!=- filters)
        #[arg(long, short = 'a')]
        all: bool,
        /// Disable value truncation
        #[arg(long)]
        no_trunc: bool,
        /// Maximum total table width in human format: integer or 'auto' (the default): COLUMNS / terminal width, or 120 when not a terminal.
        #[arg(long)]
        max_width: Option<String>,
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
        #[arg(short = 't', long, value_name = "DURATION", value_parser = crate::config::duration_arg)]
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
        #[arg(short = 't', long, value_name = "DURATION", value_parser = crate::config::duration_arg)]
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
    /// Watch one or more keys and stream changes to stdout
    #[command(visible_alias = "w")]
    Watch {
        /// Keys to watch (e.g., "git.branch", "git.{dirty,ahead}"); after the first, a last one
        /// starting with /, ~ or . is the directory to address, the same as --path
        #[arg(required = true, num_args = 1..)]
        keys: Vec<String>,
        #[command(flatten)]
        path: PathArgs,
        #[arg(short, long, default_value = "text", value_parser = watch_format, help = WATCH.help())]
        format: Format,
        /// Exit once the watched value(s) satisfy EXPR: a scalar primitive (false, true, 0, main,
        /// null — cast by type across all watched keys) or a Jinja template ({{ ... }} / {% ... %};
        /// supports _.exit(code) and | exit(code) for custom exit codes)
        #[arg(short = 'u', long, value_name = "EXPR")]
        until: Option<String>,
        /// Maximum time to wait after the initial snapshot before exiting 124 (e.g., "30s", "5m", "0s")
        #[arg(
            short = 'W',
            long,
            value_name = "DURATION",
            value_parser = crate::config::duration_arg
        )]
        timeout: Option<std::time::Duration>,
        /// Suppress printing frames to stdout
        #[arg(short = 'q', long)]
        quiet: bool,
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
            value_parser = crate::config::duration_arg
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
    /// Review pending untrusted items (project .comb.toml files, conf.d/ edits,
    /// plugins, ditty binaries, and acting comb put/persist templates), review a
    /// specific file, or trust a ditty author. Asks on a terminal; refuses without one
    Trust {
        /// Optional file or binary to review (omit to review all pending items)
        #[arg(
            value_name = "PATH",
            conflicts_with_all = ["all", "author"]
        )]
        path: Option<PathBuf>,
        /// List every approval and whether it still holds
        #[arg(short = 'a', long, visible_alias = "list", conflicts_with_all = ["path", "author", "repo"])]
        all: bool,
        /// Trust a ditty author for future config and plugin updates
        #[arg(long, value_name = "AUTHOR")]
        author: Option<String>,
        /// Repository scope for --author (default: NavistAu/beachcomber-cove)
        #[arg(long, value_name = "REPO", requires = "author")]
        repo: Option<String>,
        /// Show a plugin's sha256 whole
        #[arg(long)]
        no_trunc: bool,
    },
    /// Withdraw the approval of a project file, plugin library, or ditty author
    Untrust {
        /// The file
        #[arg(
            value_name = "PATH",
            required_unless_present = "author",
            conflicts_with = "author"
        )]
        path: Option<PathBuf>,
        /// Untrust a ditty author
        #[arg(long, value_name = "AUTHOR")]
        author: Option<String>,
        /// Repository scope for --author (default: NavistAu/beachcomber-cove)
        #[arg(long, value_name = "REPO", requires = "author")]
        repo: Option<String>,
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
            value_parser = crate::config::duration_arg
        )]
        timeout: std::time::Duration,
    },
    /// Dispatch an unknown subcommand to an external `comb-<name>` executable
    #[command(external_subcommand)]
    External(Vec<OsString>),
}

/// A trailing `[PATH]`: a directory only when it starts with `/`, `~` or
/// `.`, the one rule `get` reads its last argument by
/// ([`is_path_like`](crate::cli::commands::get::is_path_like)). Where the
/// last argument can only be a directory, anything else is refused with the
/// spelling that would have worked.
pub fn trailing_dir(arg: &str) -> Result<String, String> {
    if crate::cli::commands::get::is_path_like(arg) {
        Ok(arg.to_string())
    } else {
        Err(format!(
            "{arg} is not a directory: write ./{arg} or --path {arg}"
        ))
    }
}

/// The options of a put, on `put` and on the put `io` and `get --stdin` make.
#[derive(clap::Args, Clone)]
pub struct PutOpts {
    /// Expire the node: current for this long (e.g., "30s", "5m"), then kept as long again, then removed; reads do not renew it, the next put does. Whole seconds, at least 1s; not with null data
    #[arg(short = 't', long, value_name = "DURATION", value_parser = crate::config::duration_arg)]
    pub ttl: Option<std::time::Duration>,
    /// Keep the put across a daemon restart, best effort: in the cache directory, which may be cleared
    #[arg(short = 'P', long)]
    pub persist: bool,
}

/// `-p/--path` / `--global`, shared by every command that addresses a
/// directory — get, put, refresh, watch and eval — beside the trailing
/// `[PATH]` each takes, so all five say the same thing in the same words.
#[derive(clap::Args, Clone)]
pub struct PathArgs {
    /// Directory to address (default: the current directory)
    #[arg(short = 'p', long, value_name = "PATH")]
    pub path: Option<String>,
    /// Address the global entry ($HOME) instead of a directory
    #[arg(short = 'g', long, conflicts_with = "path")]
    pub global: bool,
}

#[derive(Subcommand, Clone)]
pub enum ResolverCommand {
    /// Serve shells (started by `attach`)
    Serve,
    /// Attach shell `--pid`: print its request, response and lock FIFOs
    Attach {
        #[arg(long)]
        pid: i32,
    },
}
