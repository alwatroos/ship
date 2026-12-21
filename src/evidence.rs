//! Deterministic, read-only checks for experiment records and outgoing text: a
//! manifest of a directory, a scan for likely secrets, and a gate that also
//! blocks local paths, `.agent-work`, AI attribution and (for a public target)
//! internal hosts.
//!
//! The scan and the gate report where a hit is and which rule saw it, never
//! the value: not in a finding, not in an error, in no mode. `manifest --out`
//! is the only write here.

use crate::exec;
use crate::output::{fail, hinted, Kind, Outcome};
use crate::platform;
use anyhow::{Context, Error, Result};
use regex::Regex;
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Larger files are not scanned.
const MAX_SCAN_BYTES: u64 = 20 * 1024 * 1024;
/// A NUL this early makes a file binary.
const BINARY_PROBE: usize = 8 * 1024;
/// List length in text mode; `--json` always has everything.
const TEXT_LIST: usize = 50;

/// Name and pattern. `v`, where there is one, is the value a placeholder may
/// stand in for.
const RULES: &[(&str, &str)] = &[
    ("aws_access_key", r"\b(AKIA|ASIA)(?P<v>[0-9A-Z]{16})\b"),
    ("private_key", r"-----BEGIN [A-Z ]*PRIVATE KEY-----"),
    (
        "bearer_token",
        r"(?i)\bbearer\s+(?P<v>[A-Za-z0-9._~+/=-]{20,})",
    ),
    (
        "jwt",
        r"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{5,}",
    ),
    ("github_token", r"\bgh[pousr]_(?P<v>[A-Za-z0-9]{36,})"),
    ("slack_token", r"\bxox[abprs]-(?P<v>[A-Za-z0-9-]{10,})"),
    (
        "aws_session_token",
        r"(?i)x-amz-security-token\s*[:=]\s*(?P<v>\S{16,})",
    ),
    (
        "url_password",
        r"[a-z][a-z0-9+.-]*://[^/\s:@]+:(?P<v>[^@\s/]{3,})@",
    ),
    (
        "assigned_secret",
        r#"(?i)\b(password|passwd|pwd|secret|api[_-]?key|access[_-]?token)\b["']?\s*[:=]\s*["']?(?P<v>[^\s"'<>{}$]{8,})"#,
    ),
];

/// Local paths and agent scratch space, which no outgoing text should carry.
/// A path prefix counts at line start or after any character outside the set a
/// URL path segment is read as continuing from (letters, digits and `. % / + -`),
/// so markdown punctuation around a path does not hide it, and a URL path almost always
/// stays quiet (a segment ending in `_` or `~` before `/home/` is blocked).
const GATE_RULES: &[(&str, &str)] = &[
    (
        "local_path",
        r#"(?:^|[^A-Za-z0-9.%/+-])(?:/Users/|/home/|/root/|/private/|/var/folders/|/tmp/|~/|file://|[A-Za-z]:\\Users\\)"#,
    ),
    ("agent_work", r"\.agent-work"),
];

/// Internal hosts, checked only for a public target. `h` is the host, which an
/// allowed host may stand for.
const HOST_RULES: &[(&str, &str)] = &[
    (
        "internal_host",
        r"(?i)(?:^|[^a-z0-9.-])(?P<h>localhost)(?:$|[^a-z0-9_-])",
    ),
    (
        "internal_host",
        r"(?:^|[^0-9.])(?P<h>127\.0\.0\.1|10\.[0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,3}|192\.168\.[0-9]{1,3}\.[0-9]{1,3}|172\.(?:1[6-9]|2[0-9]|3[01])\.[0-9]{1,3}\.[0-9]{1,3})(?:$|[^0-9])",
    ),
    (
        "internal_host",
        r"(?i)(?P<h>\b[a-z0-9-]+(?:\.[a-z0-9-]+)*\.(?:internal|local|localdomain|lan|corp|intranet|intra|home\.arpa))(?:$|[^a-z0-9_.-]|\.(?:$|[^a-z0-9]))",
    ),
];

/// `<redacted>`, `${VAR}`, `$VAR`, `xxxx`, `****` and their kin: what a
/// record holds where a secret was taken out.
fn is_placeholder(value: &str) -> bool {
    let v = value.trim_matches(|c| "\"'`,;)]".contains(c));
    let is_variable = v.strip_prefix('$').is_some_and(|name| {
        (name.starts_with('{') && name.ends_with('}'))
            || (!name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_'))
    });
    is_variable
        || (v.starts_with('<') && v.ends_with('>'))
        || v.trim_matches(|c: char| !c.is_alphanumeric())
            .eq_ignore_ascii_case("redacted")
        || v.chars()
            .all(|c| matches!(c, 'x' | 'X' | '*' | '.' | '…' | '-' | '_'))
}

/// A path left out, and why: `symlink`, `special`, `unreadable`, `binary` or
/// `too_large`.
#[derive(Serialize, PartialEq, Eq, PartialOrd, Ord)]
struct Skipped {
    path: String,
    reason: &'static str,
}

/// A regular file found under a root.
struct Found {
    /// Relative to the root, `/`-separated.
    rel: String,
    path: PathBuf,
}

/// Every regular file under `root`, sorted. Symlinks are listed as skipped,
/// never followed; `leave_out` is passed over in silence.
fn walk(root: &Path, leave_out: Option<&Path>) -> (Vec<Found>, Vec<Skipped>) {
    let rel_of = |path: &Path| platform::slash_path(path.strip_prefix(root).unwrap_or(path));
    let skip = |path: &Path, reason| Skipped {
        path: rel_of(path),
        reason,
    };
    let mut files = Vec::new();
    let mut skipped = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            skipped.push(skip(&dir, "unreadable"));
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_symlink() => skipped.push(skip(&path, "symlink")),
                Ok(kind) if kind.is_dir() => pending.push(path),
                Ok(kind) if kind.is_file() => {
                    if leave_out != Some(path.as_path()) {
                        files.push(Found {
                            rel: rel_of(&path),
                            path,
                        });
                    }
                }
                Ok(_) => skipped.push(skip(&path, "special")),
                Err(_) => skipped.push(skip(&path, "unreadable")),
            }
        }
    }
    files.sort_by(|a, b| a.rel.cmp(&b.rel));
    skipped.sort();
    (files, skipped)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A file's manifest entry.
#[derive(Serialize)]
struct FileEntry {
    path: String,
    bytes: u64,
    lines: u64,
    sha256: String,
}

/// Size, sha256 and line count in one pass. An unterminated last line counts.
fn measure(rel: &str, path: &Path) -> std::io::Result<FileEntry> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    let (mut bytes, mut lines, mut last) = (0u64, 0u64, b'\n');
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        let chunk = &buffer[..n];
        hasher.update(chunk);
        bytes += n as u64;
        lines += chunk.iter().filter(|b| **b == b'\n').count() as u64;
        last = chunk[n - 1];
    }
    if last != b'\n' {
        lines += 1;
    }
    Ok(FileEntry {
        path: rel.to_string(),
        bytes,
        lines,
        sha256: hex(&hasher.finalize()),
    })
}

/// The sha256 of the sorted `path sha256` lines.
fn digest_of(files: &[FileEntry]) -> String {
    let mut hasher = Sha256::new();
    for file in files {
        hasher.update(format!("{} {}\n", file.path, file.sha256));
    }
    hex(&hasher.finalize())
}

fn missing(path: &Path, what: &str) -> Error {
    hinted(
        fail(
            Kind::InvalidInput,
            format!("{} is not {what}", path.display()),
        ),
        "check the path; a relative one starts at -C DIR, or the current directory",
    )
}

/// What `path` really is, followed through links, even before it exists.
fn resolved(path: &Path) -> Option<PathBuf> {
    platform::canonical(path).ok().or_else(|| {
        let parent = platform::canonical(path.parent()?).ok()?;
        Some(parent.join(path.file_name()?))
    })
}

/// `base` is the directory relative paths start at (`-C`).
pub fn manifest(base: &Path, dir: &Path, out: Option<&Path>) -> Result<Outcome> {
    let root = platform::canonical(&base.join(dir))
        .ok()
        .filter(|path| path.is_dir())
        .ok_or_else(|| missing(dir, "a directory"))?;
    let out_path = out.map(|file| base.join(file));
    let leave_out = out_path.as_deref().and_then(resolved);
    let (found, mut skipped) = walk(&root, leave_out.as_deref());

    let mut files = Vec::with_capacity(found.len());
    for file in &found {
        match measure(&file.rel, &file.path) {
            Ok(entry) => files.push(entry),
            Err(_) => skipped.push(Skipped {
                path: file.rel.clone(),
                reason: "unreadable",
            }),
        }
    }
    skipped.sort();
    let bytes: u64 = files.iter().map(|f| f.bytes).sum();
    let digest = digest_of(&files);
    let verdict = if files.is_empty() { "EMPTY" } else { "OK" };

    let mut text = format!("Files: {}\nBytes: {bytes}\nDigest: {digest}", files.len());
    if let Some(file) = out {
        text.push_str(&format!("\nOut: {}", file.display()));
    }
    let outcome = Outcome::new(
        "ship/evidence.manifest@1",
        verdict,
        json!({
            "dir": dir.display().to_string(),
            "file_count": files.len(),
            "bytes": bytes,
            "digest": digest,
            "out": out.map(|file| file.display().to_string()),
            "files": files,
            "skipped": skipped,
        }),
        text,
    );
    if let Some(path) = &out_path {
        write_document(path, &outcome)?;
    }
    Ok(outcome)
}

fn write_document(path: &Path, outcome: &Outcome) -> Result<()> {
    if exec::dry_run() {
        println!("would write: {}", path.display());
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let document = serde_json::to_string_pretty(&outcome.to_json())?;
    fs::write(path, document + "\n").with_context(|| format!("writing {}", path.display()))
}

#[derive(Serialize, PartialEq, Eq, PartialOrd, Ord)]
struct Finding {
    path: String,
    line: usize,
    rule: &'static str,
}

fn compiled_rules() -> Vec<(&'static str, Regex)> {
    RULES
        .iter()
        .map(|(name, pattern)| (*name, Regex::new(pattern).expect("static regex")))
        .collect()
}

/// The rules that match `line` with something other than a placeholder.
fn hits<'a>(
    rules: &'a [(&'static str, Regex)],
    line: &'a str,
) -> impl Iterator<Item = &'static str> + 'a {
    rules.iter().filter_map(move |(name, re)| {
        re.captures_iter(line)
            .any(|found| !found.name("v").is_some_and(|v| is_placeholder(v.as_str())))
            .then_some(*name)
    })
}

/// The files `paths` name, by the path to report: a named path is followed,
/// what a directory holds is walked without following links.
fn scan_targets(
    base: &Path,
    paths: &[PathBuf],
) -> Result<(BTreeMap<String, PathBuf>, Vec<Skipped>)> {
    let mut targets = BTreeMap::new();
    let mut skipped = Vec::new();
    for given in paths {
        let real = base.join(given);
        let meta = fs::metadata(&real).map_err(|_| missing(given, "a file or directory"))?;
        let shown = given.display().to_string();
        if meta.is_dir() {
            let (files, left) = walk(&real, None);
            for file in files {
                let path = given.join(&file.rel).display().to_string();
                targets.insert(path, file.path);
            }
            skipped.extend(left.into_iter().map(|skip| Skipped {
                path: given.join(&skip.path).display().to_string(),
                reason: skip.reason,
            }));
        } else if meta.is_file() {
            targets.insert(shown, real);
        } else {
            skipped.push(Skipped {
                path: shown,
                reason: "special",
            });
        }
    }
    Ok((targets, skipped))
}

/// Hands every readable target to `each` as `(shown path, lossy text)`, one
/// file at a time so memory stays at one file. What cannot be read goes to
/// `skipped`; returns how many files were handed over.
fn read_each(
    targets: BTreeMap<String, PathBuf>,
    skipped: &mut Vec<Skipped>,
    mut each: impl FnMut(&str, &str),
) -> usize {
    let mut scanned = 0;
    for (shown, path) in targets {
        let mut leave = |reason| {
            skipped.push(Skipped {
                path: shown.clone(),
                reason,
            })
        };
        if fs::metadata(&path).is_ok_and(|meta| meta.len() > MAX_SCAN_BYTES) {
            leave("too_large");
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            leave("unreadable");
            continue;
        };
        if bytes[..bytes.len().min(BINARY_PROBE)].contains(&0) {
            leave("binary");
            continue;
        }
        each(&shown, &String::from_utf8_lossy(&bytes));
        scanned += 1;
    }
    scanned
}

/// `read_each` over the targets of `paths`; returns how many were handed
/// over, and the sorted, deduplicated list of what was skipped.
fn read_texts(
    base: &Path,
    paths: &[PathBuf],
    each: impl FnMut(&str, &str),
) -> Result<(usize, Vec<Skipped>)> {
    let (targets, mut skipped) = scan_targets(base, paths)?;
    let scanned = read_each(targets, &mut skipped, each);
    skipped.sort();
    skipped.dedup();
    Ok((scanned, skipped))
}

/// The text body of a scan or gate result, and whether the lists were cut.
fn findings_text(
    scanned: usize,
    findings: &BTreeSet<Finding>,
    skipped: &[Skipped],
) -> (String, bool) {
    let truncated = findings.len() > TEXT_LIST;
    let mut text = format!("Scanned: {scanned}\nFindings: {}\n", findings.len());
    for finding in findings.iter().take(TEXT_LIST) {
        text.push_str(&format!(
            "  - {}:{} {}\n",
            finding.path, finding.line, finding.rule
        ));
    }
    if truncated {
        text.push_str(&format!(
            "Truncated: yes, the first {TEXT_LIST}; --json lists every finding\n"
        ));
    }
    text.push_str(&format!("Skipped: {}\n", skipped.len()));
    for skip in skipped.iter().take(TEXT_LIST) {
        text.push_str(&format!("  - {} ({})\n", skip.path, skip.reason));
    }
    (text, truncated)
}

/// Scan `targets` (path to report, file) for secrets. What cannot be scanned
/// goes to `skipped`; the count is of the files that were.
fn scan_files(
    targets: BTreeMap<String, PathBuf>,
    skipped: &mut Vec<Skipped>,
) -> (BTreeSet<Finding>, usize) {
    let rules = compiled_rules();
    let mut findings = BTreeSet::new();
    let scanned = read_each(targets, skipped, |shown, text| {
        for (index, line) in text.lines().enumerate() {
            for rule in hits(&rules, line) {
                findings.insert(Finding {
                    path: shown.to_string(),
                    line: index + 1,
                    rule,
                });
            }
        }
    });
    (findings, scanned)
}

/// `base` is the directory relative paths start at (`-C`).
pub fn scan(base: &Path, paths: &[PathBuf]) -> Result<Outcome> {
    let (targets, mut skipped) = scan_targets(base, paths)?;
    let (findings, scanned) = scan_files(targets, &mut skipped);
    skipped.sort();
    skipped.dedup();

    let (text, truncated) = findings_text(scanned, &findings, &skipped);
    let verdict = if findings.is_empty() {
        "CLEAN"
    } else {
        "FOUND"
    };
    Ok(Outcome::new(
        "ship/evidence.scan@1",
        verdict,
        json!({
            "scanned": scanned,
            "findings": findings,
            "skipped": skipped,
            "truncated": truncated,
        }),
        text,
    ))
}

/// `base` is the directory relative paths start at (`-C`). A hit, or a file
/// that could not be read, is `BLOCKED` (exit 4).
pub fn gate(
    base: &Path,
    paths: &[PathBuf],
    public: bool,
    allow_hosts: &[String],
) -> Result<Outcome> {
    let secrets = compiled_rules();
    let local: Vec<(&'static str, Regex)> = GATE_RULES
        .iter()
        .map(|(name, pattern)| (*name, Regex::new(pattern).expect("static regex")))
        .collect();
    let hosts: Vec<Regex> = HOST_RULES
        .iter()
        .map(|(_, pattern)| Regex::new(pattern).expect("static regex"))
        .collect();
    // Gate-local (`message.rs` is anchored and shared with `ship commit`).
    // Attribution anywhere in a line, not only at its start: `<sub>`, `1.`,
    // `(`, `|` or a lead-in word may come first. Tied to an agent name, so
    // "generated with pandoc" stays quiet. Verbs: generated, written, powered,
    // assisted ...; prepositions: with, by, using, via.
    const AGENTS: &str = "claude|anthropic|copilot|openai|chatgpt|gpt|gemini|cursor|codex|opencode|aider|devin|windsurf";
    // Mid-line only: names that are not also ordinary words or first names.
    const UNAMBIGUOUS: &str =
        "claude|anthropic|copilot|openai|chatgpt|gpt|gemini|codex|opencode|windsurf";
    let unanchored: Vec<Regex> = [
        // Start of a line, after markup or a list number: any text before the name.
        format!(
            r"(?i)^(?:[\W\d_]*<\/?\w+>)*[\W\d_]*(generated|written|authored|created|made|powered|assisted|drafted|built)\s+(with|by|using|via)\b.*\b({AGENTS})\b"
        ),
        // Mid-line: at most one word between `with/by` and the name, a word
        // boundary after it, unambiguous names only: "made with the cursor"
        // and "written by Devin" stay quiet.
        format!(
            r"(?i)\b(generated|written|authored|created|made|powered|assisted|drafted|built)\s+(with|by|using|via)\W+(?:\w+\W+)?({UNAMBIGUOUS})\b"
        ),
        format!(r"(?i)\b(co-authored-by|signed-off-by):.*(\b({AGENTS})|\[bot\]|noreply@anthropic)"),
        r"(?i)\bclaude-session:".to_string(),
        r"(?i)^[\W_]*generated\s+(with|by|using|via)\b".to_string(),
        "🤖".to_string(),
        r"(?i)claude\.(com/claude-code|ai/code)".to_string(),
    ]
    .iter()
    .map(|p| Regex::new(p).expect("static regex"))
    .collect();
    let mut findings = BTreeSet::new();
    let (scanned, skipped) = read_texts(base, paths, |shown, text| {
        for (index, line) in text.lines().enumerate() {
            let mut add = |rule| {
                findings.insert(Finding {
                    path: shown.to_string(),
                    line: index + 1,
                    rule,
                });
            };
            for rule in hits(&secrets, line) {
                add(rule);
            }
            for (name, re) in &local {
                if re.is_match(line) {
                    add(name);
                }
            }
            // A comment is markdown: `_Generated with X_`, `> ...`, `- ...`.
            let bare = line.trim_start_matches(|c: char| c.is_whitespace() || "*_>-+#".contains(c));
            if crate::message::is_attribution(bare) || unanchored.iter().any(|re| re.is_match(line))
            {
                add("ai_attribution");
            }
            if public {
                let foreign = hosts.iter().any(|re| {
                    // Restart each search at the end of the host, so the
                    // boundary a match consumed still counts for the next.
                    let mut at = 0;
                    while let Some(found) = re.captures_at(line, at) {
                        let Some(h) = found.name("h") else { break };
                        if !allow_hosts
                            .iter()
                            .any(|allowed| allowed.eq_ignore_ascii_case(h.as_str()))
                        {
                            return true;
                        }
                        at = h.end().max(at + 1);
                    }
                    false
                });
                if foreign {
                    add("internal_host");
                }
            }
        }
    })?;
    let (body, truncated) = findings_text(scanned, &findings, &skipped);
    let blocked = !findings.is_empty() || !skipped.is_empty();
    let audience = if public { "public" } else { "internal" };
    let rules: Vec<&str> = findings
        .iter()
        .map(|finding| finding.rule)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut text = format!("Audience: {audience}\n{body}");
    if blocked && !rules.is_empty() {
        text.push_str(&format!("Rules: {}\n", rules.join(", ")));
    }
    let outcome = Outcome::new(
        "ship/evidence.gate@1",
        if blocked { "BLOCKED" } else { "CLEAN" },
        json!({
            "audience": audience,
            "scanned": scanned,
            "findings": findings,
            "rules": rules,
            "skipped": skipped,
            "truncated": truncated,
        }),
        text,
    );
    Ok(if blocked { outcome.exit(4) } else { outcome })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stream {
    Out,
    Err,
}

impl Stream {
    fn name(self) -> &'static str {
        match self {
            Stream::Out => "out",
            Stream::Err => "err",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl Op {
    fn parse(word: &str) -> Option<Op> {
        Some(match word {
            "==" => Op::Eq,
            "!=" => Op::Ne,
            "<" => Op::Lt,
            "<=" => Op::Le,
            ">" => Op::Gt,
            ">=" => Op::Ge,
            _ => return None,
        })
    }

    fn symbol(self) -> &'static str {
        match self {
            Op::Eq => "==",
            Op::Ne => "!=",
            Op::Lt => "<",
            Op::Le => "<=",
            Op::Gt => ">",
            Op::Ge => ">=",
        }
    }

    fn holds(self, left: i64, right: i64) -> bool {
        match self {
            Op::Eq => left == right,
            Op::Ne => left != right,
            Op::Lt => left < right,
            Op::Le => left <= right,
            Op::Gt => left > right,
            Op::Ge => left >= right,
        }
    }
}

/// One condition of an `Abort if` expression.
enum Cond {
    Exit(Op, i64),
    Contains(Stream, String),
    Matches(Stream, String, Regex),
    Count(Stream, String, Op, i64),
}

fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

impl Cond {
    fn canonical(&self) -> String {
        match self {
            Cond::Exit(op, n) => format!("exit {} {n}", op.symbol()),
            Cond::Contains(stream, text) => {
                format!("{} contains {}", stream.name(), quoted(text))
            }
            Cond::Matches(stream, text, _) => {
                format!("{} matches {}", stream.name(), quoted(text))
            }
            Cond::Count(stream, text, op, n) => {
                format!(
                    "count {} {} {} {n}",
                    stream.name(),
                    quoted(text),
                    op.symbol()
                )
            }
        }
    }
}

#[derive(PartialEq, Debug)]
enum Token {
    Word(String),
    Str(String),
}

fn bad_abort_if(reason: &str, token: usize) -> Error {
    fail(
        Kind::InvalidInput,
        format!("abort-if: {reason} at token {token}"),
    )
}

/// Words and quoted strings; a quoted string is one token.
fn tokenize(expr: &str) -> Result<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut chars = expr.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c == '"' {
            chars.next();
            let mut text = String::new();
            loop {
                match chars.next() {
                    Some('"') => break,
                    Some('\\') => match chars.next() {
                        Some(e @ ('"' | '\\' | '|')) => text.push(e),
                        _ => return Err(bad_abort_if("bad escape", tokens.len() + 1)),
                    },
                    Some(other) => text.push(other),
                    None => return Err(bad_abort_if("unterminated string", tokens.len() + 1)),
                }
            }
            tokens.push(Token::Str(text));
        } else {
            let mut word = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() {
                    break;
                }
                chars.next();
                if c == '\\' && chars.peek() == Some(&'|') {
                    chars.next();
                    word.push('|');
                } else {
                    word.push(c);
                }
            }
            tokens.push(Token::Word(word));
        }
    }
    Ok(tokens)
}

/// The conditions of an `Abort if` expression; none for `none`.
fn parse_abort_if(expr: &str) -> Result<Vec<Cond>> {
    if expr.contains('\'') {
        return Err(bad_abort_if("a single quote is not allowed", 1));
    }
    let tokens = tokenize(expr)?;
    if tokens.is_empty() {
        return Err(bad_abort_if("empty expression", 1));
    }
    if tokens == [Token::Word("none".into())] {
        return Ok(Vec::new());
    }
    let mut at = 0usize;
    let mut conds = Vec::new();
    loop {
        conds.push(parse_cond(&tokens, &mut at)?);
        match tokens.get(at) {
            None => return Ok(conds),
            Some(Token::Word(w)) if w == "or" => at += 1,
            Some(_) => return Err(bad_abort_if("expected `or` or the end", at + 1)),
        }
    }
}

fn word<'a>(tokens: &'a [Token], at: &mut usize, what: &str) -> Result<&'a str> {
    match tokens.get(*at) {
        Some(Token::Word(w)) => {
            *at += 1;
            Ok(w)
        }
        _ => Err(bad_abort_if(&format!("expected {what}"), *at + 1)),
    }
}

fn string(tokens: &[Token], at: &mut usize) -> Result<String> {
    match tokens.get(*at) {
        Some(Token::Str(s)) => {
            *at += 1;
            Ok(s.clone())
        }
        _ => Err(bad_abort_if("expected a quoted string", *at + 1)),
    }
}

fn stream(tokens: &[Token], at: &mut usize) -> Result<Stream> {
    let place = *at + 1;
    match word(tokens, at, "`out` or `err`")? {
        "out" => Ok(Stream::Out),
        "err" => Ok(Stream::Err),
        _ => Err(bad_abort_if("expected `out` or `err`", place)),
    }
}

fn operator(tokens: &[Token], at: &mut usize) -> Result<Op> {
    let place = *at + 1;
    Op::parse(word(tokens, at, "a comparison")?)
        .ok_or_else(|| bad_abort_if("expected a comparison", place))
}

fn integer(tokens: &[Token], at: &mut usize) -> Result<i64> {
    let place = *at + 1;
    word(tokens, at, "a number")?
        .parse()
        .map_err(|_| bad_abort_if("expected a number", place))
}

fn parse_cond(tokens: &[Token], at: &mut usize) -> Result<Cond> {
    let place = *at + 1;
    match word(tokens, at, "a condition")? {
        "exit" => {
            let op = operator(tokens, at)?;
            Ok(Cond::Exit(op, integer(tokens, at)?))
        }
        "count" => {
            let which = stream(tokens, at)?;
            let text = string(tokens, at)?;
            let op = operator(tokens, at)?;
            Ok(Cond::Count(which, text, op, integer(tokens, at)?))
        }
        "out" | "err" => {
            *at -= 1;
            let which = stream(tokens, at)?;
            let verb = *at + 1;
            match word(tokens, at, "`contains` or `matches`")? {
                "contains" => Ok(Cond::Contains(which, string(tokens, at)?)),
                "matches" => {
                    let text_at = *at + 1;
                    let text = string(tokens, at)?;
                    let re = Regex::new(&text)
                        .map_err(|_| bad_abort_if("not a regular expression", text_at))?;
                    Ok(Cond::Matches(which, text, re))
                }
                _ => Err(bad_abort_if("expected `contains` or `matches`", verb)),
            }
        }
        _ => Err(bad_abort_if("unknown condition", place)),
    }
}

/// What the evaluator needs of one captured stream.
struct Captured {
    shown: String,
    bytes: usize,
    lines: Vec<String>,
}

fn capture(base: &Path, path: &Path) -> Result<(Captured, PathBuf)> {
    let real = base.join(path);
    let meta = fs::metadata(&real)
        .ok()
        .filter(|meta| meta.is_file())
        .ok_or_else(|| missing(path, "a file"))?;
    // A file too large to scan is not read here either; the scan skips it.
    let bytes = if meta.len() > MAX_SCAN_BYTES {
        Vec::new()
    } else {
        fs::read(&real).map_err(|_| missing(path, "a readable file"))?
    };
    let lines = String::from_utf8_lossy(&bytes)
        .lines()
        .map(str::to_string)
        .collect();
    let captured = Captured {
        shown: path.display().to_string(),
        bytes: meta.len() as usize,
        lines,
    };
    Ok((captured, real))
}

/// The first condition that holds, with the count it saw for a `count`.
fn first_that_holds(
    conds: &[Cond],
    exit: i32,
    out: &Captured,
    err: &Captured,
) -> Option<(String, Option<usize>)> {
    let of = |s: Stream| if s == Stream::Out { out } else { err };
    for cond in conds {
        let (holds, seen) = match cond {
            Cond::Exit(op, n) => (op.holds(i64::from(exit), *n), None),
            Cond::Contains(s, text) => (of(*s).lines.iter().any(|l| l.contains(text)), None),
            Cond::Matches(s, _, re) => (of(*s).lines.iter().any(|l| re.is_match(l)), None),
            Cond::Count(s, text, op, n) => {
                let seen = of(*s).lines.iter().filter(|l| l.contains(text)).count();
                (op.holds(seen as i64, *n), Some(seen))
            }
        };
        if holds {
            return Some((cond.canonical(), seen));
        }
    }
    None
}

/// Judge one experiment step from what it left: its exit code and the two
/// files its output went to. Nothing is run and nothing is written; the
/// output is never printed.
pub fn step(base: &Path, exit: i32, out: &Path, err: &Path, abort_if: &str) -> Result<Outcome> {
    let conds = parse_abort_if(abort_if)?;
    let (out_cap, out_real) = capture(base, out)?;
    let (err_cap, err_real) = capture(base, err)?;

    let mut targets = BTreeMap::new();
    targets.insert(out_cap.shown.clone(), out_real);
    targets.insert(err_cap.shown.clone(), err_real);
    let mut skipped = Vec::new();
    let (findings, _) = scan_files(targets, &mut skipped);
    skipped.sort();
    skipped.dedup();

    // A file the scan could not read takes precedence: its content was never
    // judged, so no condition is evaluated on it and the caller must not read it.
    let held = if let Some(skip) = skipped.first() {
        Some((
            format!("not scanned: {} ({})", skip.path, skip.reason),
            None,
        ))
    } else if exit != 0 && !conds.iter().any(|c| matches!(c, Cond::Exit(..))) {
        Some(("exit != 0 (implicit)".to_string(), None))
    } else {
        first_that_holds(&conds, exit, &out_cap, &err_cap)
    };

    let verdict = if !findings.is_empty() {
        "SECRET"
    } else if held.is_some() {
        "ABORT"
    } else {
        "CONTINUE"
    };

    let mut text = format!(
        "Exit: {exit}\nOut: {} ({} lines)\nErr: {} ({} lines)\n",
        out_cap.shown,
        out_cap.lines.len(),
        err_cap.shown,
        err_cap.lines.len()
    );
    if let Some((condition, seen)) = &held {
        text.push_str(&format!("Condition: {condition}"));
        if let Some(n) = seen {
            text.push_str(&format!(" (count {n})"));
        }
        text.push('\n');
    }
    text.push_str(&format!("Findings: {}\n", findings.len()));
    for finding in findings.iter().take(TEXT_LIST) {
        text.push_str(&format!(
            "  - {}:{} {}\n",
            finding.path, finding.line, finding.rule
        ));
    }
    let truncated = findings.len() > TEXT_LIST;
    if truncated {
        text.push_str(&format!(
            "Truncated: yes, the first {TEXT_LIST}; --json lists every finding\n"
        ));
    }
    text.push_str(&format!("Skipped: {}\n", skipped.len()));
    for skip in skipped.iter().take(TEXT_LIST) {
        text.push_str(&format!("  - {} ({})\n", skip.path, skip.reason));
    }
    let stream_json =
        |cap: &Captured| json!({"path": cap.shown, "bytes": cap.bytes, "lines": cap.lines.len()});
    Ok(Outcome::new(
        "ship/evidence.step@1",
        verdict,
        json!({
            "exit": exit,
            "out": stream_json(&out_cap),
            "err": stream_json(&err_cap),
            "abort_if": abort_if,
            "condition": held.as_ref().map(|(c, _)| c),
            "findings": findings,
            "skipped": skipped,
            "truncated": truncated,
        }),
        text,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules_on(line: &str) -> Vec<&'static str> {
        hits(&compiled_rules(), line).collect()
    }

    #[test]
    fn an_escaped_backslash_before_an_escaped_pipe_parses() {
        let conds = parse_abort_if(r#"err contains "a\\\|b" or exit != 0"#).unwrap();
        assert_eq!(conds.len(), 2);
        match &conds[0] {
            Cond::Contains(_, text) => assert_eq!(text, "a\\|b"),
            _ => panic!("not a contains condition"),
        }
    }

    #[test]
    fn markdown_prefixed_attribution_is_blocked() {
        let dir = std::env::temp_dir().join(format!("ship-attr-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let cases = [
            ("a.md", "_Generated with Claude Code_", true),
            ("b.md", "> Generated with Claude Code", true),
            (
                "c.md",
                "- Generated with [Claude Code](https://claude.com/claude-code)",
                true,
            ),
            ("d.md", "https://claude.com/claude-code", true),
            ("e.md", "The report is generated with pandoc", false),
            ("e2.md", "Generated using Claude Code", true),
            ("e3.md", "Generated via Claude Code", true),
            ("e4.md", "Powered by Claude Code", true),
            ("e5.md", "Created with Claude", true),
            ("e6.md", "Assisted by Claude", true),
            ("e7.md", "Written using ChatGPT", true),
            ("e8.md", "Note: built via Claude Code.", true),
            ("e9.md", "The report is generated using pandoc", false),
            ("e10.md", "The site is powered by Jekyll", false),
            ("f.md", "<sub>🤖 Generated with Claude Code</sub>", true),
            ("g.md", "1. Generated with Claude Code", true),
            ("h.md", "1) Generated by Claude", true),
            (
                "i.md",
                "[Generated with Claude Code](https://example.com)",
                true,
            ),
            ("j.md", "| Generated with Claude Code |", true),
            ("k.md", "(Generated with Claude Code)", true),
            ("l.md", "Note: generated with Claude Code.", true),
            ("m.md", "The selection is made with the mouse cursor", false),
            ("n.md", "See: Created by Devine", false),
            ("o.md", "Made with GPT-4", true),
            ("p.md", "Generated by the Claude agent", true),
            (
                "q.md",
                "<sub>Co-Authored-By: Claude <noreply@anthropic.com></sub>",
                true,
            ),
            ("r.md", "| Co-Authored-By: Claude |", true),
            (
                "s.md",
                "1. Co-Authored-By: Claude <noreply@anthropic.com>",
                true,
            ),
            ("t.md", "Co-authored-by: Alice <a@x.com>", false),
            ("u.md", "The report was made with the mouse cursor", false),
            ("w.md", "The selection is made with the cursor", false),
            ("x.md", "The fix was written by Devin", false),
            ("y.md", "Made with Cursor", true),
            ("z.md", "Written with the help of Claude", true),
            ("za.md", "Written with assistance from Claude Code", true),
            ("zb.md", "Authored by an AI assistant (Claude)", true),
            ("zc.md", "Co-Authored-By: ClaudeAI <bot@x.com>", true),
            ("zd.md", "1. Created by Devin AI", true),
            ("ze.md", "<sub>Written with the help of Claude</sub>", true),
            (
                "v.md",
                "Generated with [Claude Code](https://claude.com/claude-code)",
                true,
            ),
        ];
        for (name, text, blocked) in cases {
            fs::write(dir.join(name), text).unwrap();
            let out = gate(&dir, &[PathBuf::from(name)], false, &[]).unwrap();
            let rules = out.payload["rules"].clone();
            let want = if blocked {
                json!(["ai_attribution"])
            } else {
                json!([])
            };
            assert_eq!(rules, want, "{text}");
        }
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn placeholders_are_not_secrets() {
        for line in [
            "password=<redacted>",
            "password = ${DB_PASSWORD}",
            "password: $DB_PASSWORD",
            "password=xxxxxxxxxx",
            "password=xxxxxxxx;",
            "api_key: \"**********\",",
            "secret=[REDACTED]",
            "Authorization: Bearer xxxxxxxxxxxxxxxxxxxxxxxxxxxx",
            "Authorization: Bearer ${TOKEN}",
            "Authorization: Bearer <redacted>",
            "AKIAXXXXXXXXXXXXXXXX",
            "ghp_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
            "xoxb-xxxx-xxxx-xxxx",
            "x-amz-security-token: ${AWS_SESSION_TOKEN}",
            "x-amz-security-token: $AWS_SESSION_TOKEN",
            "x-amz-security-token: ****************",
            "postgres://app:<redacted>@db/x",
            "postgres://app:${DB_PASSWORD}@db/x",
            "postgres://app:$DB_PASSWORD@db/x",
            "https://user:***@example.com",
            "https://user:xxx…@example.com",
        ] {
            assert_eq!(rules_on(line), Vec::<&str>::new(), "{line}");
        }
    }

    #[test]
    fn a_real_value_beside_a_placeholder_still_counts() {
        assert_eq!(
            rules_on("password=xxxxxxxx password=hunter2hunter2"),
            ["assigned_secret"]
        );
    }

    #[test]
    fn near_misses_stay_quiet() {
        for line in [
            "http://localhost:8080/path@x",
            "git@github.com:acme/widgets.git",
            "the password is long",
            "-----BEGIN PUBLIC KEY-----",
            "bearer token",
        ] {
            assert_eq!(rules_on(line), Vec::<&str>::new(), "{line}");
        }
    }

    fn canon(expr: &str) -> Vec<String> {
        parse_abort_if(expr)
            .unwrap_or_else(|e| panic!("{expr}: {e}"))
            .iter()
            .map(Cond::canonical)
            .collect()
    }

    fn rejected(expr: &str) -> String {
        match parse_abort_if(expr) {
            Ok(_) => panic!("{expr} parsed"),
            Err(e) => e.to_string(),
        }
    }

    #[test]
    fn abort_if_forms_parse() {
        assert!(canon("none").is_empty());
        assert_eq!(canon("exit != 0"), ["exit != 0"]);
        assert_eq!(canon("exit >= 2"), ["exit >= 2"]);
        assert_eq!(canon("out contains \"ok\""), ["out contains \"ok\""]);
        assert_eq!(
            canon("err matches \"Access ?Denied\""),
            ["err matches \"Access ?Denied\""]
        );
        assert_eq!(
            canon("count out \"ERROR\" > 2"),
            ["count out \"ERROR\" > 2"]
        );
        assert_eq!(
            canon("exit != 0 or out contains \"AccessDenied\" or count err \"x\" <= 1"),
            [
                "exit != 0",
                "out contains \"AccessDenied\"",
                "count err \"x\" <= 1"
            ]
        );
    }

    #[test]
    fn abort_if_escapes_and_table_pipes() {
        assert_eq!(
            canon(r#"out contains "say \"hi\" \\ there""#),
            [r#"out contains "say \"hi\" \\ there""#]
        );
        assert_eq!(canon(r#"err matches "a\|b""#), [r#"err matches "a|b""#]);
    }

    #[test]
    fn abort_if_errors_name_a_token() {
        assert!(rejected("exits != 0").ends_with("at token 1"));
        assert!(rejected("exit !=").ends_with("at token 3"));
        assert!(rejected("exit != x").ends_with("at token 3"));
        assert!(rejected("exit =! 0").ends_with("at token 2"));
        assert!(rejected("out contains \"abc").contains("unterminated"));
        assert!(rejected("out contains abc").ends_with("at token 3"));
        assert!(rejected("out has \"x\"").ends_with("at token 2"));
        assert!(rejected("exit != 0 and out contains \"x\"").ends_with("at token 4"));
        assert!(rejected("exit != 0 or").ends_with("at token 5"));
        assert!(rejected("out matches \"(\"").ends_with("at token 3"));
        assert!(rejected("out contains \"it's\"").contains("single quote"));
        assert!(rejected("out contains \"a\\b\"").contains("bad escape"));
        assert!(rejected("").contains("empty"));
        assert!(rejected("none or exit != 0").ends_with("at token 1"));
    }

    fn gate_rules_on(line: &str, public: bool, allow: &[&str]) -> Vec<&'static str> {
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ship-gate-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("c.md");
        fs::write(&file, format!("{line}\n")).unwrap();
        let allow: Vec<String> = allow.iter().map(|a| a.to_string()).collect();
        let out = gate(&dir, &[PathBuf::from("c.md")], public, &allow).unwrap();
        let rules = out.to_json()["rules"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| match r.as_str().unwrap() {
                "local_path" => "local_path",
                "agent_work" => "agent_work",
                "ai_attribution" => "ai_attribution",
                "internal_host" => "internal_host",
                _ => "secret",
            })
            .collect();
        fs::remove_dir_all(&dir).ok();
        rules
    }

    #[test]
    fn an_allowed_host_does_not_hide_the_one_next_to_it() {
        assert_eq!(
            gate_rules_on("10.0.0.1 10.0.0.2", true, &["10.0.0.1"]),
            vec!["internal_host"]
        );
        assert_eq!(
            gate_rules_on("localhost localhost:80", true, &["localhost"]),
            Vec::<&str>::new()
        );
    }

    #[test]
    fn local_paths_hit_only_at_a_boundary() {
        for line in [
            "see /Users/jane/x",
            "open (/home/jane/x)",
            "at ~/work",
            "file:///tmp/x",
            "cwd=/var/folders/ab/c",
            r"C:\Users\jane",
            "**/Users/jane/x**",
            "[/home/jane/x]",
            "<code>/Users/jane/x</code>",
            "|/Users/jane/x|",
            "a,/tmp/x",
            "see _/Users/jane/x_",
            "__/home/jane/x__",
            "~~/Users/jane/x~~",
            "_~/work_",
        ] {
            assert_eq!(gate_rules_on(line, false, &[]), ["local_path"], "{line}");
        }
        assert!(gate_rules_on("https://example.com/home/x", false, &[]).is_empty());
        assert!(gate_rules_on("https://example.com/Users/x", false, &[]).is_empty());
        assert!(gate_rules_on("https://example.com/~/x", false, &[]).is_empty());
        assert!(gate_rules_on("https://example.com/a_b/home/x", false, &[]).is_empty());
    }

    #[test]
    fn agent_work_hits_anywhere() {
        assert_eq!(
            gate_rules_on("in x/.agent-work/y", false, &[]),
            ["agent_work"]
        );
        assert!(gate_rules_on("the agent work is done", false, &[]).is_empty());
    }

    #[test]
    fn attribution_is_blocked_and_pandoc_is_not() {
        assert_eq!(
            gate_rules_on("Generated with Claude Code", false, &[]),
            ["ai_attribution"]
        );
        assert!(gate_rules_on("The report is generated with pandoc", false, &[]).is_empty());
    }

    #[test]
    fn internal_hosts_need_public_and_honour_the_allow_list() {
        for line in [
            "see db.internal",
            "see localhost:8080",
            "ip 10.1.2.3",
            "ip 192.168.0.5",
            "ip 172.20.0.1",
            "ip 127.0.0.1",
            "host a.b.LOCAL.",
        ] {
            assert_eq!(gate_rules_on(line, true, &[]), ["internal_host"], "{line}");
            assert!(gate_rules_on(line, false, &[]).is_empty(), "{line}");
        }
        assert!(gate_rules_on("see db.internal", true, &["DB.internal"]).is_empty());
        assert!(gate_rules_on("ip 172.32.0.1 and config.local.json", true, &[]).is_empty());
    }
}
