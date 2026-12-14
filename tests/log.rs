//! The run log through `examples/log_demo` run as a tool, with stderr captured (a pipe, so
//! file mode): levels, MM_LOG against flags, the run log file, the failure path, nothing before
//! init, and stdout kept for data. Cadence and terminal redraws are unit-tested in
//! src/log/logger.rs with an injected clock.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const V: &str = env!("CARGO_PKG_VERSION");

/// target/<profile>/examples/log_demo, refused if older than a source file (see tests/cli.rs).
fn demo() -> Command {
    let exe = std::env::current_exe().unwrap();
    let name = format!("log_demo{}", std::env::consts::EXE_SUFFIX);
    let bin = exe
        .ancestors()
        .map(|d| d.join("examples").join(&name))
        .find(|p| p.is_file())
        .unwrap_or_else(|| panic!("examples/log_demo not found above {}", exe.display()));
    assert_fresh(&bin);
    let mut c = Command::new(bin);
    for k in [
        "MM_LOG",
        "MM_PROGRESS",
        "MM_PROGRESS_EVERY",
        "NO_COLOR",
        "COLUMNS",
        mmio::ENV_OFF,
    ] {
        c.env_remove(k);
    }
    c.args(["--seconds", "0"]);
    c
}

fn assert_fresh(bin: &Path) {
    let built = std::fs::metadata(bin).and_then(|m| m.modified()).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut stack = vec![root.join("src"), root.join("examples")];
    while let Some(p) = stack.pop() {
        if p.is_dir() {
            stack.extend(std::fs::read_dir(&p).unwrap().map(|e| e.unwrap().path()));
        } else if p.extension().is_some_and(|e| e == "rs")
            && std::fs::metadata(&p)
                .and_then(|m| m.modified())
                .is_ok_and(|t| t > built)
        {
            panic!(
                "{} is newer than {}: run `cargo test` (all targets) or `cargo build --example log_demo`",
                p.display(),
                bin.display()
            );
        }
    }
}

fn tmp(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join("mmio-log");
    std::fs::create_dir_all(&d).unwrap();
    d.join(name)
}

/// A 10-byte input, one per test.
fn input(test: &str) -> PathBuf {
    let p = tmp(&format!("{test}.in"));
    std::fs::write(&p, b"chr1\t0\t10\n").unwrap();
    p
}

fn run(c: &mut Command) -> (Output, String) {
    let o = c.output().unwrap();
    let err = String::from_utf8(o.stderr.clone()).unwrap();
    (o, err)
}

/// stderr with each `[h:mm:ss]` stamp replaced by `[T]`, and the start and summary lines cut
/// to their fixed beginnings, so whole outputs can be compared.
fn shape(err: &str) -> Vec<String> {
    err.lines()
        .map(|l| {
            if let Some(rest) = l.strip_prefix("mm-io [")
                && let Some((t, msg)) = rest.split_once("] ")
                && t.split(':').count() == 3
            {
                return format!("mm-io [T] {msg}");
            }
            if l.starts_with(&format!("mm-io {V} demo · started ")) {
                return "START".to_string();
            }
            for s in ["mm-io done in ", "mm-io failed after "] {
                if l.starts_with(s) {
                    return format!("{s}…");
                }
            }
            l.to_string()
        })
        .collect()
}

/// Lines that vary (rates, times) are compared up to `…`.
fn assert_shape(err: &str, want: &[&str]) {
    let got = shape(err);
    let ok = got.len() == want.len()
        && got
            .iter()
            .zip(want)
            .all(|(g, w)| match w.strip_suffix('…') {
                Some(prefix) => g.starts_with(prefix),
                None => g == w,
            });
    assert!(ok, "stderr:\n{err}\nshaped: {got:#?}\nwanted: {want:#?}");
}

const NORMAL: &[&str] = &[
    "START",
    "mm-io [T] reading 1 input(s), 10 B",
    "mm-io [T] working on 0 B for 0.0s",
    "mm-io [T] counting records",
    "mm-io: warning: 3 records had no name (a demo warning)",
    "mm-io [T] wrote 1 line(s) to stdout",
    "mm-io done in …",
];

fn verbose(path: &Path) -> Vec<String> {
    [
        "START",
        "mm-io [T] settings: 1 input(s), 0.0 s of work on 4 threads",
        "mm-io [T] reading 1 input(s), 10 B",
        &format!("mm-io [T] {}: 10 B", path.display()),
        "mm-io [T] reading done: 10 B in …",
        "mm-io [T] working on 0 B for 0.0s",
        "mm-io [T] working done: 0 B in …",
        "mm-io [T] counting records",
        "mm-io [T] counting done: 0 records in …",
        "mm-io: warning: 3 records had no name (a demo warning)",
        "mm-io [T] wrote 1 line(s) to stdout",
        "mm-io done in …",
    ]
    .map(String::from)
    .to_vec()
}

fn debug(path: &Path) -> Vec<String> {
    let mut v = verbose(path);
    v.insert(
        1,
        "mm-io [T] log: stderr is a file or pipe at level debug, progress every 30.0s".into(),
    );
    v.insert(
        7,
        "mm-io [T] working: 0 chunks of 1.0 MB on 4 threads in …".into(),
    );
    v
}

fn strs(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}

#[test]
fn default_level_prints_start_steps_warnings_and_summary() {
    let i = input("default");
    let (o, err) = run(demo().arg(&i));
    assert!(o.status.success(), "{err}");
    assert_shape(&err, NORMAL);
    let first = err.lines().next().unwrap();
    assert!(
        first.ends_with(&format!(" UTC · 4 threads · {} (10 B)", i.display())),
        "{first}"
    );
    let last = err.lines().last().unwrap();
    if cfg!(unix) {
        assert!(
            last.contains(" · CPU ") && last.contains(" · peak memory "),
            "{last}"
        );
    } else {
        assert!(!last.contains(" · "), "{last}");
    }
    // a file or pipe: no redraws, no colour
    assert!(!err.contains('\r') && !err.contains('\x1b'));
}

#[test]
fn stdout_stays_data() {
    let i = input("stdout");
    let (o, _) = run(demo().args(["-vv"]).arg(&i));
    assert_eq!(
        String::from_utf8(o.stdout).unwrap(),
        format!("{}\t10\n", i.display())
    );
}

#[test]
fn quiet_prints_warnings_only() {
    let i = input("quiet");
    let (o, err) = run(demo().arg("-q").arg(&i));
    assert!(o.status.success());
    assert_shape(
        &err,
        &["mm-io: warning: 3 records had no name (a demo warning)"],
    );
}

#[test]
fn verbose_adds_details_and_debug_adds_internals() {
    let i = input("verbose");
    let (_, err) = run(demo().arg("-v").arg(&i));
    assert_shape(&err, &strs(&verbose(&i)));
    let (_, err) = run(demo().arg("-vv").arg(&i));
    assert_shape(&err, &strs(&debug(&i)));
}

#[test]
fn mm_log_sets_the_level_and_flags_win() {
    let i = input("mm_log");
    let (_, err) = run(demo().env("MM_LOG", "verbose").arg(&i));
    assert_shape(&err, &strs(&verbose(&i)));
    let (_, err) = run(demo().env("MM_LOG", "QUIET").arg(&i));
    assert_shape(
        &err,
        &["mm-io: warning: 3 records had no name (a demo warning)"],
    );
    // a flag on the command line wins over MM_LOG
    let (_, err) = run(demo().env("MM_LOG", "verbose").arg("-q").arg(&i));
    assert_shape(
        &err,
        &["mm-io: warning: 3 records had no name (a demo warning)"],
    );
    let (_, err) = run(demo().env("MM_LOG", "debug").arg("-v").arg(&i));
    assert_shape(&err, &strs(&verbose(&i)));
    let (_, err) = run(demo().env("MM_LOG", "quiet").arg("-vv").arg(&i));
    assert_shape(&err, &strs(&debug(&i)));
}

#[test]
fn unknown_environment_values_are_warned_about() {
    let i = input("unknown_env");
    let (o, err) = run(demo()
        .env("MM_LOG", "loud")
        .env("MM_PROGRESS", "off")
        .arg(&i));
    assert!(o.status.success());
    let mut want = NORMAL.to_vec();
    want.insert(
        1,
        "mm-io: warning: ignoring MM_PROGRESS=off: only `never` turns progress off",
    );
    want.insert(
        2,
        "mm-io: warning: ignoring MM_LOG=loud: use quiet, normal, verbose or debug",
    );
    assert_shape(&err, &want);
}

#[test]
fn log_file_has_the_record_first_then_everything_with_clock_times() {
    let i = input("log_file");
    let log = tmp("log_file.log");
    let (o, err) = run(demo().arg("--log").arg(&log).arg(&i));
    assert!(o.status.success(), "{err}");
    // stderr is unchanged by --log
    assert_shape(&err, NORMAL);
    let text = std::fs::read_to_string(&log).unwrap();
    let mut lines = text.lines();
    let record = lines.next().unwrap();
    assert!(mmio::is_record_line(record), "{record}");
    assert!(
        record.contains(r#""tool":"mm-io""#)
            && record.contains(r#""cmd":["--seconds","0","--log""#)
    );
    assert!(record.contains(r#""size":10,"fp":"xxh3:"#), "{record}");
    // each line: "YYYY-MM-DD HH:MM:SS [h:mm:ss] ", then the message (at the debug level)
    let mut msgs = Vec::new();
    for l in lines {
        let b = l.as_bytes();
        assert!(
            b.len() > 30
                && b[4] == b'-'
                && b[7] == b'-'
                && b[10] == b' '
                && b[13] == b':'
                && b[16] == b':'
                && &l[19..21] == " [",
            "{l}"
        );
        msgs.push(format!("mm-io [T] {}", l.split_once("] ").unwrap().1));
    }
    let want = debug(&i);
    assert_eq!(msgs.len(), want.len(), "{text}");
    assert!(msgs[0].starts_with(&format!("mm-io [T] mm-io {V} demo · started ")));
    assert!(
        msgs.contains(&"mm-io [T] warning: 3 records had no name (a demo warning)".to_string())
    );
    assert!(msgs.contains(&format!("mm-io [T] {}: 10 B", i.display())));
    assert!(
        msgs.iter()
            .any(|m| m.starts_with("mm-io [T] working: 0 chunks"))
    );
    assert!(msgs.last().unwrap().starts_with("mm-io [T] mm-io done in "));
}

#[test]
fn log_file_respects_no_provenance() {
    let i = input("log_noprov");
    let log = tmp("log_noprov.log");
    let (o, _) = run(demo()
        .env(mmio::ENV_OFF, "1")
        .arg("--log")
        .arg(&log)
        .arg(&i));
    assert!(o.status.success());
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(!text.lines().next().unwrap().starts_with("#mm "), "{text}");
}

#[test]
fn unwritable_log_file_is_an_error_before_anything_is_logged() {
    let i = input("log_bad");
    let (o, err) = run(demo().arg("--log").arg(tmp("no/such/dir/run.log")).arg(&i));
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(
        err.starts_with("log_demo: error: cannot create ") && err.contains("run.log"),
        "{err}"
    );
}

/// mmbt's finding (2026-12-14): a flag clash made the input path the `--log` path, and `init`
/// truncated the input before it was read. Now `init` refuses, by name, through a symlink and
/// through a hard link, and the input is left as it was.
#[test]
fn log_file_that_is_an_input_is_refused_and_left_alone() {
    let i = input("log_is_input");
    let other = input("log_is_input_other");
    let mut same: Vec<PathBuf> = vec![i.clone()];
    #[cfg(unix)]
    {
        let sym = tmp("log_is_input.sym");
        let hard = tmp("log_is_input.hard");
        let _ = std::fs::remove_file(&sym);
        let _ = std::fs::remove_file(&hard);
        std::os::unix::fs::symlink(&i, &sym).unwrap();
        std::fs::hard_link(&i, &hard).unwrap();
        same.extend([sym, hard]);
    }
    for log in &same {
        let (o, err) = run(demo().arg("--log").arg(log).arg(&other).arg(&i));
        assert_eq!(o.status.code(), Some(1), "{err}");
        assert_eq!(err.lines().count(), 1, "{err}");
        assert!(
            err.starts_with("log_demo: error: the run log file ")
                && err.contains(&format!("is also an input ({})", i.display())),
            "{err}"
        );
        assert_eq!(
            std::fs::read(&i).unwrap(),
            b"chr1\t0\t10\n",
            "input changed"
        );
    }
    // a log file that exists but is no input is overwritten as before
    let log = tmp("log_is_input.log");
    std::fs::write(&log, "old").unwrap();
    let (o, err) = run(demo()
        .args(["--seconds", "0"])
        .arg("--log")
        .arg(&log)
        .arg(&i));
    assert!(o.status.success(), "{err}");
    assert!(!std::fs::read_to_string(&log).unwrap().starts_with("old"));
}

#[test]
fn failure_prints_the_failed_summary_then_the_error() {
    let i = input("fail");
    let (o, err) = run(demo().arg("--fail").arg(&i));
    assert_eq!(o.status.code(), Some(1));
    let mut want = NORMAL.to_vec();
    want.pop();
    want.extend([
        "mm-io failed after …",
        "mm-io: error: demo failure (--fail)",
    ]);
    assert_shape(&err, &want);
    // a real I/O error, with the file named
    let missing = tmp("missing.in");
    let (o, err) = run(demo().arg(&missing));
    assert_eq!(o.status.code(), Some(1));
    let last = err.lines().last().unwrap();
    assert!(
        last.starts_with(&format!("mm-io: error: {}: ", missing.display())),
        "{err}"
    );
    // quiet: the failure summary and the error (a quiet run that succeeds prints no summary)
    let (_, err) = run(demo().args(["-q", "--fail"]).arg(&i));
    assert_shape(
        &err,
        &[
            "mm-io: warning: 3 records had no name (a demo warning)",
            "mm-io failed after …",
            "mm-io: error: demo failure (--fail)",
        ],
    );
}

#[test]
fn nothing_before_init_but_warnings() {
    let i = input("before_init");
    let (o, err) = run(demo().arg("--before-init").arg(&i));
    assert!(o.status.success());
    let mut want = vec!["mm-io: warning: before init: a plain warning"];
    want.extend(NORMAL);
    assert_shape(&err, &want);
}

/// The real ticker thread (unit tests drive `tick` by hand): with a line every second, 2.5 s of
/// work gives at least one progress line, in the file-mode form. (The 1.25 s of counting after
/// it should give none, but a loaded machine may stretch it past 2 s, so that isn't asserted.)
#[test]
fn real_ticker_writes_progress_lines_to_a_pipe() {
    let i = input("ticker");
    let (o, err) = run(demo()
        .env("MM_PROGRESS_EVERY", "1")
        .args(["--seconds", "2.5"])
        .arg(&i));
    assert!(o.status.success(), "{err}");
    let shaped = shape(&err);
    let working: Vec<&String> = shaped
        .iter()
        .filter(|l| l.starts_with("mm-io [T] working  ") || l.starts_with("mm-io [T] working 1"))
        .collect();
    assert!(!working.is_empty(), "{err}");
    for l in &working {
        assert!(
            l.contains("% · ") && l.contains(" of 1.0 GB · ") && l.contains(" MB/s"),
            "{l}"
        );
    }
    for l in shaped
        .iter()
        .filter(|l| l.starts_with("mm-io [T] counting "))
    {
        assert!(
            l == "mm-io [T] counting records"
                || (l.contains(" records · ") && l.ends_with(" records/s")),
            "{l}"
        );
    }
    assert!(!err.contains('\r'));
}
