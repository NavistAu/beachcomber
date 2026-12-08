//! Runs one recipe: its `comb.toml` installed in an isolated daemon, its
//! `fixtures/` in place, then the steps of its `test.toml` in order.

use crate::common::daemon::{isolate, launch, stop, test_path};
use crate::common::poll::poll_for;
use crate::common::socket::IsolatedSocket;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

pub fn recipes_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/recipes")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Spec {
    /// Its fixtures are hand-written: `cargo xtask recipes record` refuses it.
    #[serde(default)]
    private: bool,
    /// `comb.toml` is the work directory's `.comb.toml`, not a `conf.d` file.
    #[serde(default)]
    project: bool,
    /// The work directory is a git repository with one commit.
    #[serde(default)]
    git: bool,
    /// More environment for the daemon, every `comb` and every `sh` step.
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default, rename = "step")]
    steps: Vec<Step>,
}

/// One step: exactly one of the actions, then what its output must be.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Step {
    comb: Option<Vec<String>>,
    sh: Option<String>,
    restart: Option<bool>,
    sleep: Option<String>,
    http: Option<String>,
    watch: Option<Vec<String>>,
    #[serde(rename = "as")]
    name: Option<String>,
    collect: Option<String>,
    events: Option<usize>,
    /// The whole of stdout, less its trailing newline.
    stdout: Option<String>,
    /// Text stdout must contain.
    #[serde(default)]
    contains: Vec<String>,
    /// Text stdout must not contain.
    #[serde(default)]
    lacks: Vec<String>,
    exit: Option<i32>,
    /// A directory under the work directory to run in.
    cwd: Option<String>,
    /// Run a `comb` or `sh` step again until its checks hold, for up to this
    /// long ("10s"): for a change that reaches comb through a watch.
    within: Option<String>,
}

struct Run {
    slug: String,
    recipe: PathBuf,
    socket: IsolatedSocket,
    home: PathBuf,
    xdg: PathBuf,
    work: PathBuf,
    replay: PathBuf,
    path: std::ffi::OsString,
    env: Vec<(String, std::ffi::OsString)>,
    daemon: Option<Child>,
    watches: HashMap<String, (Child, Receiver<String>)>,
}

pub fn run(module: &str) {
    let slug = module.replace('_', "-");
    let recipe = recipes_dir().join(&slug);
    let text = std::fs::read_to_string(recipe.join("test.toml"))
        .unwrap_or_else(|e| panic!("{slug}: test.toml: {e}"));
    let spec: Spec = toml::from_str(&text).unwrap_or_else(|e| panic!("{slug}: test.toml: {e}"));
    let mut run = Run::new(slug, recipe, &spec);
    for (i, step) in spec.steps.iter().enumerate() {
        run.step(i + 1, step);
    }
}

impl Run {
    fn new(slug: String, recipe: PathBuf, spec: &Spec) -> Self {
        let socket = IsolatedSocket::new();
        let root = socket.dir.path().to_path_buf();
        let (home, xdg, work) = (root.join("home"), root.join("xdg"), root.join("work"));
        let (scratch, replay, bin) = (root.join("tmp"), root.join("http"), root.join("bin"));
        for dir in [&home, &work, &scratch, &replay, &bin] {
            std::fs::create_dir_all(dir).unwrap();
        }
        // `comb` itself, for the scripts and hooks a recipe runs.
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_comb"), bin.join("comb")).unwrap();
        // No `comb.toml`: the recipe installs its config itself (the case study runs the plugin's installer).
        let config = std::fs::read_to_string(recipe.join("comb.toml")).ok();
        if let (Some(config), true) = (&config, spec.project) {
            std::fs::write(work.join(".comb.toml"), config).unwrap();
        } else if let Some(config) = config {
            let conf_d = xdg.join("beachcomber/conf.d");
            std::fs::create_dir_all(&conf_d).unwrap();
            std::fs::write(conf_d.join(format!("{slug}.toml")), config).unwrap();
        }
        let path = std::env::join_paths(
            [recipe.join("fixtures/bin"), bin]
                .into_iter()
                .chain(std::env::split_paths(&test_path(None))),
        )
        .unwrap();
        let mut env: Vec<(String, std::ffi::OsString)> = vec![
            ("RECIPE_DIR".into(), recipe.clone().into()),
            ("RECIPE_TMP".into(), scratch.into()),
        ];
        if std::env::var_os("RECIPES_RECORD").is_some() {
            assert!(!spec.private, "{slug} is private: hand-write its fixtures");
            env.push((
                "COMB_HTTP_RECORD".into(),
                recipe.join("fixtures/http").into(),
            ));
        } else {
            env.push(("COMB_HTTP_REPLAY".into(), replay.clone().into()));
        }
        env.extend(spec.env.iter().map(|(k, v)| (k.clone(), v.into())));
        let mut run = Self {
            slug,
            recipe,
            socket,
            home,
            xdg,
            work,
            replay,
            path,
            env,
            daemon: None,
            watches: HashMap::new(),
        };
        run.swap_http("http");
        if spec.git {
            run.init_repo();
        }
        run.start();
        run
    }

    /// `cmd` with the recipe's environment: isolated, its fakes first on `PATH`.
    fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut cmd = Command::new(program);
        // Nothing of the developer's environment (a Claude Code session id, a token).
        cmd.env_clear();
        isolate(&mut cmd, &self.home, &self.xdg, &self.socket.path)
            .env("PATH", &self.path)
            .current_dir(&self.work);
        for (k, v) in &self.env {
            cmd.env(k, v);
        }
        cmd
    }

    fn start(&mut self) {
        let mut cmd = self.command(env!("CARGO_BIN_EXE_comb"));
        cmd.args(["daemon", "--exit-with-parent", "--socket"])
            .arg(&self.socket.path);
        self.daemon = Some(launch(&mut cmd));
    }

    /// The replay directory now holds `fixtures/<set>/`, or nothing.
    fn swap_http(&self, set: &str) {
        for old in std::fs::read_dir(&self.replay).unwrap().flatten() {
            std::fs::remove_file(old.path()).unwrap();
        }
        let from = self.recipe.join("fixtures").join(set);
        if set.is_empty() || !from.is_dir() {
            return;
        }
        for f in std::fs::read_dir(from).unwrap().flatten() {
            std::fs::copy(f.path(), self.replay.join(f.file_name())).unwrap();
        }
    }

    fn init_repo(&self) {
        for args in [
            &["init", "-q", "--initial-branch=main"][..],
            &["commit", "-q", "--allow-empty", "-m", "init"],
        ] {
            let out = self
                .command("git")
                .args(args)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@test.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@test.com")
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
        }
    }

    /// `run`'s output, run again until the step's checks hold when it has `within`.
    fn until(&self, step: &Step, run: impl Fn() -> Output) -> Output {
        let mut out = run();
        if let Some(within) = &step.within {
            poll_for(seconds(within), Duration::from_millis(100), || {
                out = run();
                holds(step, &out)
            });
        }
        out
    }

    fn step(&mut self, n: usize, step: &Step) {
        let what = format!("{} step {n}", self.slug);
        let cwd = step
            .cwd
            .as_ref()
            .map_or(self.work.clone(), |d| self.work.join(d));
        if let Some(args) = &step.comb {
            let out = self.until(step, || {
                self.command(env!("CARGO_BIN_EXE_comb"))
                    .args(args)
                    .current_dir(&cwd)
                    .output()
                    .unwrap()
            });
            check(&format!("{what} (comb {args:?})"), step, &out);
        } else if let Some(script) = &step.sh {
            let out = self.until(step, || {
                self.command("/bin/sh")
                    .args(["-c", script])
                    .current_dir(&cwd)
                    .output()
                    .unwrap()
            });
            check(&format!("{what} (sh {script:?})"), step, &out);
        } else if step.restart == Some(true) {
            if let Some(mut d) = self.daemon.take() {
                stop(&mut d);
            }
            self.start();
        } else if let Some(time) = &step.sleep {
            // sleep-justified: a recipe's `sleep` step is real time passing (a ttl lapsing), which is the thing tested.
            std::thread::sleep(seconds(time));
        } else if let Some(set) = &step.http {
            self.swap_http(set);
        } else if let Some(args) = &step.watch {
            let mut child = self
                .command(env!("CARGO_BIN_EXE_comb"))
                .args(args)
                .current_dir(&cwd)
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let (tx, rx) = channel();
            let out = child.stdout.take().unwrap();
            std::thread::spawn(move || {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            });
            let name = step
                .name
                .clone()
                .expect("a watch step names itself with `as`");
            self.watches.insert(name, (child, rx));
        } else if let Some(name) = &step.collect {
            let (_, rx) = self.watches.get(name).expect("collect names a watch");
            let want = step.events.unwrap_or(1);
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut lines = Vec::new();
            while lines.len() < want {
                let left = deadline.saturating_duration_since(Instant::now());
                match rx.recv_timeout(left) {
                    Ok(line) => lines.push(line),
                    Err(_) => panic!("{what}: {} of {want} events: {lines:?}", lines.len()),
                }
            }
            compare(&what, step, &lines.join("\n"));
        } else {
            panic!("{what}: no action");
        }
    }
}

/// "1.5s" as a duration.
fn seconds(text: &str) -> Duration {
    Duration::from_secs_f64(
        text.trim_end_matches('s')
            .parse()
            .expect("a duration such as \"1.5s\""),
    )
}

/// Whether `out` passes the step's checks.
fn holds(step: &Step, out: &Output) -> bool {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let got = stdout.strip_suffix('\n').unwrap_or(&stdout);
    out.status.code() == Some(step.exit.unwrap_or(0))
        && step.stdout.as_ref().is_none_or(|want| got == want)
        && step.contains.iter().all(|p| got.contains(p.as_str()))
        && !step.lacks.iter().any(|p| got.contains(p.as_str()))
}

fn check(what: &str, step: &Step, out: &Output) {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let code = out.status.code().unwrap_or(-1);
    let want = step.exit.unwrap_or(0);
    assert_eq!(
        code,
        want,
        "{what}: exit {code}, wanted {want}\nstdout: {stdout}\nstderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    compare(what, step, &stdout);
}

fn compare(what: &str, step: &Step, stdout: &str) {
    let got = stdout.strip_suffix('\n').unwrap_or(stdout);
    if let Some(want) = &step.stdout {
        assert_eq!(got, want, "{what}: stdout");
    }
    for part in &step.contains {
        assert!(
            got.contains(part.as_str()),
            "{what}: {part:?} not in {got:?}"
        );
    }
    for part in &step.lacks {
        assert!(!got.contains(part.as_str()), "{what}: {part:?} in {got:?}");
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        for (_, (mut child, _)) in self.watches.drain() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(mut d) = self.daemon.take() {
            stop(&mut d);
        }
    }
}
