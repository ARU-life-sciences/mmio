//! `mmio::build::git_info` on throwaway git repositories (under CARGO_TARGET_TMPDIR).

use mmio::build::git_info;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

fn have_git() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// git with no user or system config (no signing, hooks or templates), and a fixed identity.
fn git(dir: &Path, args: &[&str]) {
    let st = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=mmio test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .unwrap();
    assert!(st.success(), "git {args:?} in {}", dir.display());
}

/// A fresh repository holding `files` (path, content), committed once.
fn repo(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("mmio-build")
        .join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    git(&d, &["init", "-q"]);
    for (p, text) in files {
        let f = d.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, text).unwrap();
    }
    git(&d, &["add", "-A"]);
    git(&d, &["commit", "-q", "-m", "one"]);
    d
}

const CRATE: &[(&str, &str)] = &[
    (
        "Cargo.toml",
        "[package]\nname = \"t\"\nversion = \"0.1.0\"\n",
    ),
    ("src/lib.rs", "pub fn f() {}\n"),
    ("data/adapters.fa", ">a\nACGT\n"),
];

/// The newest mtime under `p`, as cargo checks a rerun-if-changed path.
fn newest(p: &Path) -> SystemTime {
    let own = std::fs::metadata(p).and_then(|m| m.modified()).unwrap();
    if !p.is_dir() {
        return own;
    }
    std::fs::read_dir(p)
        .unwrap()
        .map(|e| newest(&e.unwrap().path()))
        .fold(own, SystemTime::max)
}

/// Review finding CR-2: after `git pack-refs` the branch has no loose ref file, and the next
/// commit creates one; a watched path must change, or MMIO_GIT stays at the old commit.
#[test]
fn cr02_commit_after_pack_refs_changes_a_watched_path() {
    if !have_git() {
        return;
    }
    let d = repo("cr02", CRATE);
    git(&d, &["pack-refs", "--all"]);
    assert!(
        !d.join(".git/refs/heads/main").exists(),
        "pack-refs left the loose ref"
    );
    let info = git_info(&d).unwrap();
    let before = info.watch.iter().map(|p| newest(p)).max().unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    git(&d, &["commit", "-q", "--allow-empty", "-m", "two"]);
    let after = info
        .watch
        .iter()
        .filter(|p| p.exists())
        .map(|p| newest(p))
        .max()
        .unwrap();
    assert!(after > before, "no watched path changed: {:?}", info.watch);
    assert_ne!(git_info(&d).unwrap().commit, info.commit);
}

/// Review finding CR-4: every tracked file counts for `-dirty`, so every one is watched (here a
/// data file a tool could include_str!).
#[test]
fn cr04_tracked_data_files_are_watched_and_make_it_dirty() {
    if !have_git() {
        return;
    }
    let d = repo("cr04", CRATE);
    let info = git_info(&d).unwrap();
    assert!(
        info.watch.contains(&d.join("data/adapters.fa")),
        "{:?}",
        info.watch
    );
    assert!(info.watch.iter().all(|p| p.exists()));
    assert_eq!(info.commit.len(), 12, "{}", info.commit);
    std::fs::write(d.join("data/adapters.fa"), ">a\nACGTT\n").unwrap();
    assert!(git_info(&d).unwrap().commit.ends_with("-dirty"));
}

/// Review finding CR-4: in a workspace the Cargo.lock is at the root, above the member.
#[test]
fn cr04_workspace_cargo_lock_is_watched_and_makes_it_dirty() {
    if !have_git() {
        return;
    }
    let d = repo(
        "cr04ws",
        &[
            ("Cargo.toml", "[workspace]\nmembers = [\"m\"]\n"),
            ("Cargo.lock", "version = 4\n"),
            (
                "m/Cargo.toml",
                "[package]\nname = \"m\"\nversion = \"0.1.0\"\n",
            ),
            ("m/src/lib.rs", "\n"),
        ],
    );
    let m = d.join("m");
    let info = git_info(&m).unwrap();
    assert!(
        info.watch.contains(&d.join("Cargo.lock")),
        "{:?}",
        info.watch
    );
    assert!(
        !info.watch.contains(&d.join("Cargo.toml")),
        "only the member's files"
    );
    assert!(!info.commit.ends_with("-dirty"));
    std::fs::write(d.join("Cargo.lock"), "version = 4\n# changed\n").unwrap();
    assert!(git_info(&m).unwrap().commit.ends_with("-dirty"));
}

/// A crate whose Cargo.toml isn't tracked (unpacked inside some other repository) gets no git.
#[test]
fn untracked_crate_inside_another_repository_has_no_commit() {
    if !have_git() {
        return;
    }
    let d = repo("outer", &[("README", "x\n")]);
    let inner = d.join("vendor/c");
    std::fs::create_dir_all(&inner).unwrap();
    std::fs::write(inner.join("Cargo.toml"), "[package]\nname = \"c\"\n").unwrap();
    assert_eq!(git_info(&inner), None);
}

/// crates.io builds: the commit comes from .cargo_vcs_info.json, not from any repository around.
#[test]
fn cargo_vcs_info_wins() {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("mmio-build")
        .join("vcs");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(
        d.join(".cargo_vcs_info.json"),
        "{\n  \"git\": {\n    \"sha1\": \"0123456789abcdef0123456789abcdef01234567\",\n    \"dirty\": true\n  },\n  \"path_in_vcs\": \"\"\n}\n",
    )
    .unwrap();
    let info = git_info(&d).unwrap();
    assert_eq!(info.commit, "0123456789ab-dirty");
    assert_eq!(info.watch, vec![d.join(".cargo_vcs_info.json")]);
}
