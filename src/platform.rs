//! The few places where the operating systems differ: home directory, path
//! canonicalisation, executable file names and path text.

use std::env;
use std::io;
use std::path::{Path, PathBuf};

/// How the home directory variable is named in messages.
#[cfg(windows)]
pub const HOME_VAR: &str = "$HOME or %USERPROFILE%";
/// How the home directory variable is named in messages.
#[cfg(not(windows))]
pub const HOME_VAR: &str = "$HOME";

/// `$HOME` when set and non-empty; on Windows, else `%USERPROFILE%`.
pub fn home_dir() -> Option<PathBuf> {
    let non_empty = |name: &str| env::var_os(name).filter(|value| !value.is_empty());
    let home = non_empty("HOME");
    #[cfg(windows)]
    let home = home.or_else(|| non_empty("USERPROFILE"));
    home.map(PathBuf::from)
}

/// `fs::canonicalize`, with a Windows `\\?\X:\` prefix reduced to `X:\` (UNC `\\?\UNC\` left as is).
pub fn canonical(path: &Path) -> io::Result<PathBuf> {
    let real = path.canonicalize()?;
    Ok(strip_verbatim(real))
}

#[cfg(windows)]
fn strip_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => path,
    }
}

#[cfg(not(windows))]
fn strip_verbatim(path: PathBuf) -> PathBuf {
    path
}

/// Files `name` may be in `dir`: unix `[dir/name]`; Windows `dir/name<ext>` for each `PATHEXT`
/// entry (default `.COM;.EXE;.BAT;.CMD`), then `dir/name` when `name` already has an extension.
pub fn executable_candidates(dir: &Path, name: &str) -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let pathext = env::var_os("PATHEXT").unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".into());
        windows_candidates(dir, name, &pathext.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        vec![dir.join(name)]
    }
}

#[cfg(windows)]
fn windows_candidates(dir: &Path, name: &str, pathext: &str) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = pathext
        .split(';')
        .filter(|ext| !ext.is_empty())
        .map(|ext| dir.join(format!("{name}{ext}")))
        .collect();
    if Path::new(name).extension().is_some() {
        found.push(dir.join(name));
    }
    found
}

/// Path components joined with `/` (lossy), for text that must be the same on every OS.
pub fn slash_path(path: &Path) -> String {
    let parts: Vec<_> = path
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect();
    parts.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slash_path_joins_components_with_slashes() {
        let cases = [("a", "a"), ("a/b/c.txt", "a/b/c.txt"), ("", "")];
        for (input, expected) in cases {
            assert_eq!(slash_path(&PathBuf::from_iter(input.split('/'))), expected);
        }
    }

    #[cfg(unix)]
    #[test]
    fn unix_candidates_are_the_bare_name() {
        let found = executable_candidates(Path::new("/bin"), "git");
        assert_eq!(found, vec![PathBuf::from("/bin/git")]);
    }

    #[cfg(unix)]
    #[test]
    fn canonical_matches_fs_canonicalize() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            canonical(dir.path()).unwrap(),
            dir.path().canonicalize().unwrap()
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_candidates_follow_pathext() {
        let dir = Path::new("C:\\bin");
        let cases = [
            ("git", ".EXE;.CMD", vec!["git.EXE", "git.CMD"]),
            ("twg.cmd", ".EXE", vec!["twg.cmd.EXE", "twg.cmd"]),
            ("git", "", vec![]),
        ];
        for (name, pathext, expected) in cases {
            let expected: Vec<PathBuf> = expected.iter().map(|f| dir.join(f)).collect();
            assert_eq!(windows_candidates(dir, name, pathext), expected);
        }
    }

    #[cfg(windows)]
    #[test]
    fn canonical_has_no_verbatim_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let real = canonical(dir.path()).unwrap();
        assert!(!real.to_string_lossy().starts_with(r"\\?\"));
    }
}
