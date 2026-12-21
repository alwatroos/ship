# Cross-platform rules

`ship` ships for macOS, Linux and Windows (x86_64 and aarch64). CI runs fmt, clippy and the tests
on all three systems, so code has to be right on each.

- OS differences live in `src/platform.rs` only: the home directory (`HOME`, and `USERPROFILE` on
  Windows), executable lookup (`PATHEXT` on Windows, so `gh.exe` and `twg.cmd` are found), and path
  text. Do not scatter `cfg!(windows)` through other modules.
- Build paths with `Path::join` and `PathBuf::push`, never by concatenating `/` or `\`.
- Do not use `std::fs::canonicalize` for paths that are compared or printed: on Windows it returns
  a `\\?\` prefixed path. Use the helper in `platform.rs`.
- In tests, build expected paths from separate components (see [testing](testing.md)).
- Line endings: `.gitattributes` sets `* text=auto eol=lf`. Do not commit CRLF files.
- Shell scripts under `.github/scripts/` target Bash on Linux and macOS and are checked with
  shellcheck. PowerShell scripts support Windows PowerShell 5.1 and PowerShell 7 and are checked
  with PSScriptAnalyzer.
- Check the Windows build before pushing when you touch platform code:
  `rustup target add x86_64-pc-windows-msvc` then
  `cargo clippy --target x86_64-pc-windows-msvc --all-targets -- -D warnings`.
- Release binaries for Linux are static (musl); do not add a dependency that needs a system
  library.
