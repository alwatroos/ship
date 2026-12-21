//! Running `git`, `gh` and `twg`.
//!
//! Every external command goes through [`Cmd`], so `--verbose` can echo it,
//! `--dry-run` can print a mutating command instead of running it, and a
//! failure always carries the command and both of its output streams.

use crate::platform;
use anyhow::{Context, Result};
use std::env;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

static VERBOSE: AtomicBool = AtomicBool::new(false);
static DRY_RUN: AtomicBool = AtomicBool::new(false);

pub fn set_verbose(on: bool) {
    VERBOSE.store(on, Ordering::Relaxed);
}

pub fn set_dry_run(on: bool) {
    DRY_RUN.store(on, Ordering::Relaxed);
}

pub fn dry_run() -> bool {
    DRY_RUN.load(Ordering::Relaxed)
}

pub fn verbose() -> bool {
    VERBOSE.load(Ordering::Relaxed)
}

/// One argument, quoted the way a shell would need it.
pub fn quote(arg: &str) -> String {
    let plain = !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:=@+,%".contains(c));
    if plain {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

/// The command line as a human reads it.
pub fn render(argv: &[String]) -> String {
    argv.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ")
}

/// Find a tool on `PATH`. `twg` is also looked for in `~/.local/bin`, where
/// its installer puts it.
pub fn resolve_tool(name: &str) -> Result<PathBuf> {
    if name.contains('/') || (cfg!(windows) && name.contains('\\')) {
        return Ok(PathBuf::from(name));
    }
    if let Some(found) = find_on_path(name) {
        return Ok(found);
    }
    if name == "twg" {
        if let Some(home) = platform::home_dir() {
            let dir = home.join(".local").join("bin");
            if let Some(found) = first_file(&dir, "twg") {
                return Ok(found);
            }
        }
    }
    Err(ToolMissing(name.to_string()).into())
}

/// A required CLI is not installed — exit code 5.
#[derive(Debug)]
pub struct ToolMissing(pub String);

impl std::fmt::Display for ToolMissing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let hint = match self.0.as_str() {
            "gh" => " — install the GitHub CLI (https://cli.github.com) and run `gh auth login`",
            "twg" => " (nor in ~/.local/bin) — install the Atlassian TWG CLI and run `twg login --product bitbucket`",
            _ => "",
        };
        write!(f, "`{}` not found on PATH{hint}", self.0)
    }
}

impl std::error::Error for ToolMissing {}

/// Where `PATH` resolves a bare command name to, if anywhere.
pub fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    env::split_paths(&path).find_map(|dir| first_file(&dir, name))
}

/// The first existing file `name` can be in `dir` (see `platform::executable_candidates`).
fn first_file(dir: &Path, name: &str) -> Option<PathBuf> {
    platform::executable_candidates(dir, name)
        .into_iter()
        .find(|candidate| candidate.is_file())
}

pub struct CmdOutput {
    pub stdout: String,
    pub stderr: String,
}

/// Variables that point git at a repository. Unit-test builds strip them from
/// every child: a pre-commit hook exports `GIT_DIR`, and a `git init` that
/// obeys it rewrites the hook's repository instead of its own tempdir.
#[cfg(test)]
pub(crate) const REPO_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_PREFIX",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
];

/// Remove the repository-locating variables from `command` (unit tests only).
#[cfg(test)]
fn strip_repo_env(command: &mut Command) {
    for key in REPO_ENV {
        command.env_remove(key);
    }
}

/// Production children inherit the parent's repository variables unchanged.
#[cfg(not(test))]
fn strip_repo_env(_command: &mut Command) {}

/// Set on every child: no prompt, no pager, no colour, no update notice, so
/// the output is the same whether or not a terminal is attached.
const CHILD_ENV: &[(&str, &str)] = &[
    ("GH_PROMPT_DISABLED", "1"),
    ("GH_NO_UPDATE_NOTIFIER", "1"),
    ("GH_PAGER", "cat"),
    ("PAGER", "cat"),
    ("NO_COLOR", "1"),
];

/// An external command. Mutating commands (`mutating()`) are printed, not
/// run, under `--dry-run`; read-only ones always run.
pub struct Cmd {
    argv: Vec<String>,
    cwd: Option<PathBuf>,
    env: Vec<(&'static str, &'static str)>,
    mutating: bool,
}

impl Cmd {
    pub fn new<I, S>(argv: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Cmd {
            argv: argv.into_iter().map(Into::into).collect(),
            cwd: None,
            env: Vec::new(),
            mutating: false,
        }
    }

    pub fn cwd(mut self, dir: impl AsRef<Path>) -> Self {
        self.cwd = Some(dir.as_ref().to_path_buf());
        self
    }

    /// Adds one more environment variable for the child.
    ///
    /// # Arguments
    /// `key` and `value` are applied after `CHILD_ENV`, so they override it.
    ///
    /// # Returns
    /// The builder.
    pub fn env(mut self, key: &'static str, value: &'static str) -> Self {
        self.env.push((key, value));
        self
    }

    /// The value set by `env` for `key`, empty when unset (tests only).
    #[cfg(test)]
    pub(crate) fn env_value(&self, key: &str) -> &'static str {
        self.env
            .iter()
            .find(|(k, _)| *k == key)
            .map_or("", |(_, v)| v)
    }

    pub fn mutating(mut self) -> Self {
        self.mutating = true;
        self
    }

    pub fn rendered(&self) -> String {
        render(&self.argv)
    }

    /// True when `--dry-run` swallowed this (mutating) command.
    fn skipped(&self) -> bool {
        if self.mutating && dry_run() {
            println!("would run: {}", self.rendered());
            return true;
        }
        if verbose() {
            eprintln!("$ {}", self.rendered());
        }
        false
    }

    fn command(&self) -> Result<Command> {
        let program = self.argv.first().context("empty command")?;
        let mut command = Command::new(resolve_tool(program)?);
        command.args(&self.argv[1..]);
        for (key, value) in CHILD_ENV {
            command.env(key, value);
        }
        command.envs(self.env.iter().copied());
        strip_repo_env(&mut command);
        if let Some(dir) = &self.cwd {
            command.current_dir(dir);
        }
        Ok(command)
    }

    /// Run and capture. A non-zero exit is an error carrying stderr.
    pub fn output(&self) -> Result<CmdOutput> {
        self.output_with_stdin(None)
    }

    pub fn output_with_stdin(&self, stdin: Option<&str>) -> Result<CmdOutput> {
        if self.skipped() {
            return Ok(CmdOutput {
                stdout: String::new(),
                stderr: String::new(),
            });
        }
        let mut command = self.command()?;
        command
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .with_context(|| format!("could not start `{}`", self.rendered()))?;
        if let Some(text) = stdin {
            let mut pipe = child.stdin.take().context("no stdin pipe")?;
            pipe.write_all(text.as_bytes())
                .with_context(|| format!("could not write to `{}`", self.rendered()))?;
        }
        let out = child
            .wait_with_output()
            .with_context(|| format!("`{}` did not finish", self.rendered()))?;
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        if !out.status.success() {
            return Err(CommandFailed {
                command: self.rendered(),
                argv: self.argv.clone(),
                code: out.status.code(),
                stdout: stdout.trim().to_string(),
                stderr: stderr.trim().to_string(),
            }
            .into());
        }
        Ok(CmdOutput { stdout, stderr })
    }
}

/// A command that ran and exited non-zero.
#[derive(Debug)]
pub struct CommandFailed {
    pub command: String,
    pub argv: Vec<String>,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl CommandFailed {
    /// Everything the command said, for matching on error text.
    pub fn text(&self) -> String {
        format!("{}\n{}", self.stderr, self.stdout)
    }
}

impl std::fmt::Display for CommandFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "`{}` failed", self.command)?;
        if let Some(code) = self.code {
            write!(f, " (exit {code})")?;
        }
        if !self.stderr.is_empty() || !self.stdout.is_empty() {
            f.write_str(":")?;
        }
        for (label, text) in [("stderr", &self.stderr), ("stdout", &self.stdout)] {
            if !text.is_empty() {
                write!(f, "\n{label}:\n{}", clip(text))?;
            }
        }
        Ok(())
    }
}

/// How many lines a stream keeps at its head and at its tail when it is clipped.
const CLIP_HEAD: usize = 10;
const CLIP_TAIL: usize = 50;

/// `text` unchanged up to 60 lines; else its first 10 lines, `... N lines omitted ...`, its last 50.
pub fn clip(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= CLIP_HEAD + CLIP_TAIL {
        return text.to_string();
    }
    let omitted = lines.len() - CLIP_HEAD - CLIP_TAIL;
    let mut kept = lines[..CLIP_HEAD].to_vec();
    let marker = format!("... {omitted} lines omitted ...");
    kept.push(&marker);
    kept.extend(&lines[lines.len() - CLIP_TAIL..]);
    kept.join("\n")
}

impl std::error::Error for CommandFailed {}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(stderr: &str, stdout: &str) -> CommandFailed {
        CommandFailed {
            command: "git push".into(),
            argv: Vec::new(),
            code: Some(1),
            stdout: stdout.into(),
            stderr: stderr.into(),
        }
    }

    fn numbered(count: usize) -> String {
        (1..=count)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn clip_keeps_head_and_tail_only_past_sixty_lines() {
        for (count, omitted) in [(60, 0), (61, 1), (985, 925)] {
            let clipped = clip(&numbered(count));
            if omitted == 0 {
                assert_eq!(clipped, numbered(count));
                continue;
            }
            let lines: Vec<&str> = clipped.lines().collect();
            assert_eq!(lines.len(), 61, "{count}");
            assert_eq!(lines[9], "line 10");
            assert_eq!(lines[10], format!("... {omitted} lines omitted ..."));
            assert_eq!(lines[11], format!("line {}", count - 49));
            assert_eq!(lines[60], format!("line {count}"));
        }
    }

    #[test]
    fn display_labels_each_non_empty_stream() {
        assert_eq!(
            failed("", "why").to_string(),
            "`git push` failed (exit 1):\nstdout:\nwhy"
        );
        assert_eq!(
            failed("bad", "").to_string(),
            "`git push` failed (exit 1):\nstderr:\nbad"
        );
        assert_eq!(
            failed("bad", "why").to_string(),
            "`git push` failed (exit 1):\nstderr:\nbad\nstdout:\nwhy"
        );
        assert_eq!(failed("", "").to_string(), "`git push` failed (exit 1)");
    }

    #[test]
    fn renders_with_quotes_where_needed() {
        let argv = vec![
            "git".to_string(),
            "commit".to_string(),
            "-m".to_string(),
            "fix: it's done".to_string(),
        ];
        assert_eq!(render(&argv), "git commit -m 'fix: it'\\''s done'");
    }

    // `sh` is not available on Windows; the twin below covers it.
    #[cfg(unix)]
    #[test]
    fn env_reaches_the_child_only_when_set() {
        let script = ["sh", "-c", "printf %s \"$SHIP_TEST_ENV_PROBE\""];
        assert_eq!(
            Cmd::new(script)
                .env("SHIP_TEST_ENV_PROBE", "1")
                .output()
                .unwrap()
                .stdout,
            "1"
        );
        assert_eq!(Cmd::new(script).output().unwrap().stdout, "");
    }

    #[cfg(windows)]
    #[test]
    fn env_reaches_the_child_only_when_set() {
        let script = ["cmd", "/C", "echo %SHIP_TEST_ENV_PROBE%"];
        let set = Cmd::new(script)
            .env("SHIP_TEST_ENV_PROBE", "1")
            .output()
            .unwrap();
        assert_eq!(set.stdout.trim(), "1");
        let unset = Cmd::new(script).output().unwrap();
        assert_eq!(unset.stdout.trim(), "%SHIP_TEST_ENV_PROBE%");
    }

    #[test]
    fn plain_arguments_stay_bare() {
        assert_eq!(quote("--output=json"), "--output=json");
        assert_eq!(
            quote("https://github.com/o/r/pull/1"),
            "https://github.com/o/r/pull/1"
        );
        assert_eq!(quote(""), "''");
    }
}
