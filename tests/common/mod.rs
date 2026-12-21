//! Shared by the integration tests: a throwaway git repository with a local
//! bare remote, and fake `gh` / `twg` programs on `PATH` that print what the
//! test says and log the arguments they were called with. Nothing here
//! reaches GitHub, Bitbucket, Jira or Confluence.
#![allow(dead_code)]

use std::fs;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::RwLock;
use tempfile::TempDir;

/// Variables that point git at a repository; removed from every sandbox child
/// even when the caller set them explicitly.
const REPO_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_PREFIX",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
];

/// A child forked while a fake is open for writing inherits that handle, and
/// then exec of the fake fails with ETXTBSY. Writers take the write side;
/// spawns take the read side, so they stay parallel with each other.
static SPAWN_LOCK: RwLock<()> = RwLock::new(());

/// `fs::canonicalize` without the Windows `\\?\` prefix, the form ship prints paths in.
pub fn canonical(path: &Path) -> PathBuf {
    let real = fs::canonicalize(path).unwrap();
    match real.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
        Some(plain) if !plain.starts_with("UNC\\") => PathBuf::from(plain),
        _ => real,
    }
}

/// Write `script` to `path` and make it executable, with no fork in between.
pub fn write_executable(path: &Path, script: &str) {
    let _guard = SPAWN_LOCK.write().unwrap_or_else(|e| e.into_inner());
    let mut file = fs::File::create(path).unwrap();
    file.write_all(script.as_bytes()).unwrap();
    file.sync_all().unwrap();
    drop(file);
    // Git for Windows runs hooks through its sh without the mode bit.
    #[cfg(unix)]
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// `cmd.output()`, but the spawn holds the read side of `SPAWN_LOCK`. Every
/// process a test starts must go through here, or the race comes back.
pub fn run(cmd: &mut Command) -> std::io::Result<Output> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = {
        let _guard = SPAWN_LOCK.read().unwrap_or_else(|e| e.into_inner());
        cmd.spawn()?
    };
    child.wait_with_output()
}

/// Removes inherited `GIT_*` and the `REPO_ENV` names, even when set on `cmd`.
fn strip_repo_env(cmd: &mut Command) {
    // A pre-commit hook inherits repository variables from `git commit`;
    // none of them may reach the sandbox, least of all a worktree's.
    std::env::vars_os()
        .map(|(key, _)| key)
        .filter(|key| key.to_string_lossy().starts_with("GIT_"))
        .chain(REPO_ENV.iter().map(Into::into))
        .for_each(|key| {
            cmd.env_remove(key);
        });
}

pub struct Sandbox {
    _dir: TempDir,
    pub home: PathBuf,
    pub remote: PathBuf,
    pub work: PathBuf,
}

impl Sandbox {
    pub fn new() -> Sandbox {
        let dir = TempDir::new().unwrap();
        let home = dir.path().join("home");
        let remote = dir.path().join("remote.git");
        let work = dir.path().join("work");
        fs::create_dir_all(&home).unwrap();
        let sb = Sandbox {
            _dir: dir,
            home,
            remote,
            work,
        };
        sb.git(
            sb.home.as_path(),
            &[
                "init",
                "--bare",
                "--initial-branch=trunk",
                sb.remote.to_str().unwrap(),
            ],
        );
        sb.git(
            sb.home.as_path(),
            &[
                "clone",
                sb.remote.to_str().unwrap(),
                sb.work.to_str().unwrap(),
            ],
        );
        sb.write("README.md", "hello\n");
        sb.git(&sb.work, &["add", "README.md"]);
        sb.git(&sb.work, &["commit", "-m", "initial"]);
        sb.git(&sb.work, &["push", "-u", "origin", "trunk"]);
        sb
    }

    /// Strip repository variables, inherited or set on `cmd`, then isolate it.
    pub fn env(&self, cmd: &mut Command) {
        strip_repo_env(cmd);
        cmd.env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .env("SHIP_CONFIG", self.home.join("ship.toml"))
            .env("GIT_CONFIG_GLOBAL", self.home.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .env_remove("SHIP_JSON")
            .env("PATH", self.path_with_fakes());
    }

    pub fn git(&self, cwd: &Path, args: &[&str]) -> String {
        let mut cmd = Command::new("git");
        cmd.args(args).current_dir(cwd);
        self.env(&mut cmd);
        let out = run(&mut cmd).expect("git runs");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// Run `ship` in the working clone.
    pub fn ship(&self, args: &[&str]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ship"));
        cmd.args(args).current_dir(&self.work);
        self.env(&mut cmd);
        run(&mut cmd).expect("ship runs")
    }

    /// Run `ship` with an exact `PATH` (to test a missing tool).
    pub fn ship_with_path(&self, args: &[&str], path: &Path) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ship"));
        cmd.args(args).current_dir(&self.work);
        self.env(&mut cmd);
        cmd.env("PATH", path);
        run(&mut cmd).expect("ship runs")
    }

    /// Run `ship` with extra environment variables.
    pub fn ship_env(&self, args: &[&str], vars: &[(&str, &str)]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ship"));
        cmd.args(args).current_dir(&self.work);
        self.env(&mut cmd);
        for (key, value) in vars {
            cmd.env(key, value);
        }
        run(&mut cmd).expect("ship runs")
    }

    /// Commits a file of `lines` lines, on a new branch `branch` when given.
    pub fn commit_lines(&self, branch: Option<&str>, file: &str, lines: usize) {
        if let Some(name) = branch {
            self.git(&self.work, &["checkout", "-b", name]);
        }
        self.write(file, &"x\n".repeat(lines));
        self.git(&self.work, &["add", "."]);
        self.git(&self.work, &["commit", "-m", file]);
    }

    pub fn write(&self, rel: &str, content: &str) {
        let path = self.work.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    /// A directory with only the fakes in it (and nothing else).
    pub fn fakes_dir(&self) -> PathBuf {
        let dir = self.home.join("fakebin");
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn path_with_fakes(&self) -> std::ffi::OsString {
        let mut paths = vec![self.fakes_dir()];
        paths.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        std::env::join_paths(paths).unwrap()
    }

    fn fake_state(&self, name: &str) -> PathBuf {
        self.home.join("fakestate").join(name)
    }

    /// Put a fake `name` on `PATH`. Every call prints `stdout`, writes
    /// `stderr` to stderr and exits `exit`; the arguments of each call are
    /// logged (see [`Sandbox::calls`]). Calling it again replaces the default.
    pub fn fake_tool(&self, name: &str, stdout: &str, stderr: &str, exit: i32) {
        let state = self.fake_state(name);
        fs::create_dir_all(&state).unwrap();
        fs::write(state.join("default.out"), stdout).unwrap();
        fs::write(state.join("default.err"), stderr).unwrap();
        fs::write(state.join("default.code"), exit.to_string()).unwrap();
        let script = format!(
            r#"#!/bin/sh
d="{dir}"
printf '%s\037' "$@" >> "$d/argv.log"; printf '\n' >> "$d/argv.log"
if [ ! -t 0 ]; then cat >> "$d/stdin.log"; printf '\n--call--\n' >> "$d/stdin.log"; fi
args="$*"
for m in "$d"/rule.*.match; do
  [ -e "$m" ] || continue
  n="${{m%.match}}"
  needle=$(cat "$m")
  case "$args" in
    *"$needle"*) cat "$n.out"; cat "$n.err" >&2; exit "$(cat "$n.code")";;
  esac
done
cat "$d/default.out"; cat "$d/default.err" >&2; exit "$(cat "$d/default.code")"
"#,
            dir = state.display()
        );
        let path = self.fakes_dir().join(name);
        write_executable(&path, &script);
    }

    /// For the calls of `name` whose joined arguments contain `needle`,
    /// answer with this instead of the default. Rules are tried in the order
    /// they were added.
    pub fn fake_tool_on(&self, name: &str, needle: &str, stdout: &str, stderr: &str, exit: i32) {
        let state = self.fake_state(name);
        fs::create_dir_all(&state).unwrap();
        let n = fs::read_dir(&state)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".match")
            })
            .count();
        let base = state.join(format!("rule.{n:03}"));
        fs::write(format!("{}.match", base.display()), needle).unwrap();
        fs::write(format!("{}.out", base.display()), stdout).unwrap();
        fs::write(format!("{}.err", base.display()), stderr).unwrap();
        fs::write(format!("{}.code", base.display()), exit.to_string()).unwrap();
    }

    /// The calls a fake received, each as its argument list.
    pub fn calls(&self, name: &str) -> Vec<Vec<String>> {
        let log = self.fake_state(name).join("argv.log");
        let text = fs::read_to_string(log).unwrap_or_default();
        text.lines()
            .map(|line| {
                line.split('\u{1f}')
                    .filter(|part| !part.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .collect()
    }

    /// Everything the fake read on stdin, calls separated by `--call--`.
    pub fn stdin_log(&self, name: &str) -> String {
        fs::read_to_string(self.fake_state(name).join("stdin.log")).unwrap_or_default()
    }
}

pub fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

pub fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Asserts that stderr contains `needle`, showing stderr when it does not.
pub fn assert_stderr_has(out: &Output, needle: &str) {
    let text = stderr(out);
    assert!(text.contains(needle), "{needle:?} not in: {text}");
}

pub fn code(out: &Output) -> i32 {
    out.status.code().unwrap_or(-1)
}

/// stdout parsed as one JSON document.
pub fn json(out: &Output) -> serde_json::Value {
    serde_json::from_str(&stdout(out))
        .unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {}", stdout(out)))
}

/// Both gate keys are present and null (an absent key would also read as null by index).
pub fn assert_gate_keys_null(v: &serde_json::Value) {
    for key in ["size", "over_budget"] {
        assert_eq!(v.get(key), Some(&serde_json::Value::Null), "{key} in {v}");
    }
}
