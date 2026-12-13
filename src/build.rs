//! For a tool's `build.rs`: record the git commit the tool is built from.
//!
//! ```toml
//! # the tool's Cargo.toml (the package is `mm-io` on crates.io; the library is `mmio`)
//! [build-dependencies]
//! mm-io = "0.1"
//! ```
//! ```ignore
//! // the tool's build.rs
//! fn main() { mmio::build::emit_git(); }
//! ```
//!
//! This sets `MMIO_GIT` for the tool's compilation, which [`provenance!`](crate::provenance)
//! reads. The value is the commit's 12-character hash, with `-dirty` when a tracked file of the
//! crate (or the workspace's `Cargo.lock`) differs from it. It comes from:
//! 1. `.cargo_vcs_info.json`, which `cargo publish` packs into the crate, for crates.io builds;
//! 2. else git, if the crate's `Cargo.toml` is tracked in the repository around it (so a crate
//!    unpacked inside some other repository, such as a home directory under git, is not
//!    mistaken for it);
//! 3. else nothing, and the record has no `git` field (a build from a plain tarball).
//!
//! **When the build script reruns.** Emitting `rerun-if-changed` replaces cargo's default (rerun
//! when any file of the package changes), so `emit_git` watches what decides the value:
//! - every tracked file of the crate, the files `-dirty` is worked out from (so an edit to a
//!   README or a test rebuilds the tool, as it does under cargo's default), and the `Cargo.lock`
//!   that applies, also a workspace's;
//! - git's `HEAD`, `logs/HEAD` (which changes on every commit, reset and checkout), `packed-refs`,
//!   the current branch's ref and its directory (after `git pack-refs` a commit creates the ref
//!   file afresh), and `reftable/` where that is used.
//!
//! It does not watch the git index, so a `git status` elsewhere doesn't force a rebuild. A tool
//! whose `build.rs` does more must emit its own `rerun-if-changed` lines too. Without git (and
//! no `.cargo_vcs_info.json`) it emits nothing, and cargo's default applies.

use std::path::{Path, PathBuf};
use std::process::Command;

/// What `emit_git` found: the value for `MMIO_GIT` and the files to watch.
#[derive(Debug, PartialEq, Eq)]
pub struct GitInfo {
    /// `a1b2c3d4e5f6` or `a1b2c3d4e5f6-dirty`.
    pub commit: String,
    /// Paths for `cargo:rerun-if-changed`, all existing.
    pub watch: Vec<PathBuf>,
}

/// Print the `cargo:` lines for the crate being built (`CARGO_MANIFEST_DIR`).
pub fn emit_git() {
    let dir =
        std::env::var_os("CARGO_MANIFEST_DIR").map_or_else(|| PathBuf::from("."), PathBuf::from);
    if let Some(g) = git_info(&dir) {
        for p in &g.watch {
            println!("cargo:rerun-if-changed={}", p.display());
        }
        println!("cargo:rustc-env=MMIO_GIT={}", g.commit);
    }
}

/// The git commit of the crate in `dir`, by the rules in the module docs.
pub fn git_info(dir: &Path) -> Option<GitInfo> {
    let vcs = dir.join(".cargo_vcs_info.json");
    if let Ok(text) = std::fs::read_to_string(&vcs) {
        let sha = json_str_after(&text, "\"sha1\"")?;
        let dirty = json_true_after(&text, "\"dirty\"");
        return Some(GitInfo {
            commit: commit(sha, dirty),
            watch: vec![vcs],
        });
    }

    git(dir, &["ls-files", "--error-unmatch", "Cargo.toml"])?;
    let sha = git(dir, &["rev-parse", "HEAD"])?;

    // The crate's tracked files (git lists those under `dir`, relative to it).
    let tracked = git_raw(dir, &["ls-files", "-z"])?;
    let mut watch: Vec<PathBuf> = tracked
        .split(|&b| b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| dir.join(String::from_utf8_lossy(p).as_ref()))
        .filter(|p| p.exists())
        .collect();

    let mut specs = vec![".".to_string()];
    if let Some((lock, up)) = cargo_lock(dir) {
        watch.push(lock);
        if up > 0 {
            specs.push(format!("{}Cargo.lock", "../".repeat(up)));
        }
    }
    let mut args = vec![
        "--no-optional-locks",
        "status",
        "--porcelain",
        "--untracked-files=no",
        "--",
    ];
    args.extend(specs.iter().map(String::as_str));
    let status = git(dir, &args)?;

    let mut git_path = |p: &str| {
        if let Some(g) = git(dir, &["rev-parse", "--git-path", p]) {
            let g = dir.join(g); // a no-op when git printed an absolute path
            if g.exists() {
                watch.push(g);
            }
        }
    };
    for p in ["HEAD", "logs/HEAD", "packed-refs", "reftable"] {
        git_path(p);
    }
    if let Some(r) = git(dir, &["rev-parse", "--symbolic-full-name", "HEAD"])
        && r.starts_with("refs/")
    {
        git_path(&r);
        if let Some(parent) = Path::new(&r).parent().and_then(Path::to_str) {
            git_path(parent);
        }
    }
    watch.sort();
    watch.dedup();
    Some(GitInfo {
        commit: commit(&sha, !status.is_empty()),
        watch,
    })
}

fn commit(sha: &str, dirty: bool) -> String {
    let short: String = sha.chars().take(12).collect();
    if dirty {
        format!("{short}-dirty")
    } else {
        short
    }
}

/// The `Cargo.lock` that applies to the crate in `dir`: its own, or the nearest above it (a
/// workspace's), looking no higher than the repository's top (the first directory with `.git`).
/// Returns the path and how many levels up it is.
fn cargo_lock(dir: &Path) -> Option<(PathBuf, usize)> {
    for (up, d) in dir.ancestors().enumerate() {
        let lock = d.join("Cargo.lock");
        if lock.is_file() {
            return Some((lock, up));
        }
        if d.join(".git").exists() {
            return None;
        }
    }
    None
}

/// Raw stdout of a successful `git -C dir ARGS`.
fn git_raw(dir: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()?;
    out.status.success().then_some(out.stdout)
}

/// Trimmed stdout of a successful `git -C dir ARGS`.
fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = String::from_utf8(git_raw(dir, args)?).ok()?;
    Some(out.trim().to_string())
}

/// The string value after `key` in a small JSON document (enough for `.cargo_vcs_info.json`).
fn json_str_after<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let rest = text[text.find(key)? + key.len()..]
        .trim_start()
        .strip_prefix(':')?
        .trim_start();
    let rest = rest.strip_prefix('"')?;
    let v = &rest[..rest.find('"')?];
    (!v.is_empty() && v.bytes().all(|b| b.is_ascii_hexdigit())).then_some(v)
}

fn json_true_after(text: &str, key: &str) -> bool {
    text.find(key)
        .and_then(|i| text[i + key.len()..].trim_start().strip_prefix(':'))
        .is_some_and(|r| r.trim_start().starts_with("true"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_cargo_vcs_info() {
        let t = "{\n  \"git\": {\n    \"sha1\": \"0123456789abcdef0123456789abcdef01234567\"\n  },\n  \"path_in_vcs\": \"\"\n}\n";
        assert_eq!(
            json_str_after(t, "\"sha1\""),
            Some("0123456789abcdef0123456789abcdef01234567")
        );
        assert!(!json_true_after(t, "\"dirty\""));
        let d = "{\"git\":{\"sha1\":\"abcdef012345678\",\"dirty\": true},\"path_in_vcs\":\"x\"}";
        assert!(json_true_after(d, "\"dirty\""));
        assert_eq!(
            commit(json_str_after(d, "\"sha1\"").unwrap(), true),
            "abcdef012345-dirty"
        );
        assert_eq!(json_str_after("{\"sha1\":\"not hex\"}", "\"sha1\""), None);
    }

    #[test]
    fn matches_git_for_this_repository() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let Some(head) = git(dir, &["rev-parse", "--short=12", "HEAD"]) else {
            eprintln!("not a git checkout: skipped");
            return;
        };
        let g = git_info(dir).expect("git info");
        assert!(
            g.commit == head || g.commit == format!("{head}-dirty"),
            "{} vs {head}",
            g.commit
        );
        let has = |end: &str| g.watch.iter().any(|p| p.ends_with(end));
        // HEAD is .git/HEAD, or .git/worktrees/NAME/HEAD in a linked worktree (`git worktree
        // add`), where this test failed although emit_git watched the right file
        let head = g
            .watch
            .iter()
            .any(|p| p.file_name().is_some_and(|f| f == "HEAD") && !p.ends_with("logs/HEAD"));
        assert!(head && has("logs/HEAD"), "{:?}", g.watch);
        assert!(has("Cargo.toml") && has("Cargo.lock"), "{:?}", g.watch);
        assert!(g.watch.iter().all(|p| p.exists()));
    }
}
