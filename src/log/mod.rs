//! Run logging for the mm* tools: what the program is doing, which step it is on, how long it
//! has taken, progress, and a summary with CPU time and peak memory. All of it goes to stderr;
//! stdout stays data. See "Run logging" in `docs/CONVENTIONS.md`.
//!
//! A default run prints:
//!
//! ```text
//! mmkt 0.3.1 count · started 2026-12-13 14:02:11 UTC · 16 threads · reads.fq.gz (12.4 GB)
//! mmkt [0:00:00] counting k-mers
//! mmkt [0:01:30] counting  38% · 4.7 of 12.4 GB · 52 MB/s · about 2m30s left
//! mmkt [0:04:02] sorting 1.21 G k-mers
//! mmkt [0:05:10] wrote reads.ktab (3.1 GB)
//! mmkt done in 5m10s · CPU 1h02m (12.0 cores) · peak memory 8.4 GB
//! ```
//!
//! In a tool's `main`:
//!
//! ```no_run
//! use mmio::log::{self, Level, Unit, step, detail, warn};
//!
//! fn main() {
//! #   let (paths, threads, verbose, quiet, log_file) = (vec!["reads.fq.gz"], 16, 0u8, false, None::<std::path::PathBuf>);
//!     let run = log::init(
//!         log::config!()                          // this crate's name and version
//!             .command("count")
//!             .level(Level::from_flags(verbose, quiet)) // -v/-q, else MM_LOG (or LogArgs::level())
//!             .log_file(log_file.as_deref())      // --log FILE
//!             .threads(threads)
//!             .inputs(&paths),
//!     )
//!     .unwrap_or_else(|e| {
//!         eprintln!("mmkt: error: {e}");
//!         std::process::exit(1)
//!     });
//!     // After init, every error goes to run.fail: the guard can't see an Err returned from
//!     // main, and would print "done".
//!     if let Err(e) = count(&paths) {
//!         run.fail(e); // prints "mmkt failed after …" then "mmkt: error: …", exits 1
//!     }
//! } // dropping `run` prints "mmkt done in …"
//!
//! fn count(paths: &[&str]) -> std::io::Result<()> {
//!     step!("counting k-mers");
//!     let total = std::fs::metadata(paths[0])?.len();
//!     let p = log::progress("counting", Some(total), Unit::Bytes);
//!     let reader = p.reader(std::fs::File::open(paths[0])?); // counts bytes as they are read
//!     // ... or from any thread: p.add(bytes), once per chunk
//! #   drop(reader);
//!     p.finish();
//!     detail!("k = {}, minimiser {}", 31, 15); // -v
//!     warn!("{} sequences in the BED are not in the input", 3);
//!     Ok(())
//! }
//! ```
//!
//! **Levels:** quiet (`-q`, `MM_LOG=quiet`): warnings and errors only, and the summary of a run
//! that fails. Normal: the start line, steps, progress, warnings and the summary. Verbose
//! (`-v`): also details. Debug (`-vv`): also debug lines. A flag on the command line wins over
//! `MM_LOG`. `--log FILE` writes everything, at the debug level, to FILE, starting with the
//! provenance record.
//!
//! **Macros:** [`step!`], [`detail!`], [`debug!`] and [`warn!`] take `format!` arguments. Use
//! them as `mmio::log::step!(…)`, or import them (`use mmio::log::{step, warn};`). The
//! arguments are not formatted when the line would go nowhere.
//!
//! **In library code:** nothing is printed until the program calls [`init`], so a library may
//! use [`detail!`], [`debug!`], [`warn!`] and [`progress`]; before `init`, `warn!` falls back to
//! `CRATE: warning: …` on stderr and the others do nothing. Steps belong to the program, and only
//! the program calls `init`.
//!
//! **Exits:** `std::process::exit` skips the guard's summary. Use [`Run::fail`] or [`Run::exit`].
//! The guard can't see an `Err` returned from `main` (it would print `done`), so send every error
//! after `init` to [`Run::fail`].
//! A broken pipe on stdout (`| head`) is not an error: call `run.exit(0)`.

pub mod fmt;
mod logger;
mod progress;
mod usage;

#[cfg(feature = "clap")]
mod args;
#[cfg(feature = "clap")]
pub use args::{LogArgs, LongLogArgs};

pub use progress::{CountingReader, Progress};

use crate::Provenance;
use logger::{Kind, Logger, Outcome, Setup};
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Instant, SystemTime};

/// The environment variable that sets the level when no `-v`/`-q` flag is given: `quiet`,
/// `normal`, `verbose` or `debug`.
pub const ENV_LEVEL: &str = "MM_LOG";
/// `MM_PROGRESS=never` turns progress lines off on stderr (steps are still logged, and the run
/// log file keeps its progress lines).
pub const ENV_PROGRESS: &str = "MM_PROGRESS";
/// Seconds between progress lines when stderr is a file or pipe (default 30).
pub const ENV_PROGRESS_EVERY: &str = "MM_PROGRESS_EVERY";

/// How much goes to stderr. The run log file (`--log`) always gets everything.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    /// Warnings and errors only (`-q`).
    Quiet,
    /// The start line, steps, progress, warnings and the summary.
    #[default]
    Normal,
    /// Also details: settings, per-file numbers, decisions and their reasons (`-v`).
    Verbose,
    /// Also timings of internals and other developer output (`-vv`).
    Debug,
}

impl Level {
    /// `quiet`, `normal`, `verbose` or `debug`, in any case.
    pub fn from_name(name: &str) -> Option<Level> {
        let n = name.trim();
        [Level::Quiet, Level::Normal, Level::Verbose, Level::Debug]
            .into_iter()
            .find(|l| n.eq_ignore_ascii_case(l.name()))
    }

    /// The level from the command line: `-q` gives quiet, `-v` verbose, `-vv` (or more) debug;
    /// with neither, `MM_LOG`; else normal.
    pub fn from_flags(verbose: u8, quiet: bool) -> Level {
        resolve(verbose, quiet, std::env::var(ENV_LEVEL).ok().as_deref())
    }

    /// The level's name, as `MM_LOG` takes it.
    pub fn name(self) -> &'static str {
        match self {
            Level::Quiet => "quiet",
            Level::Normal => "normal",
            Level::Verbose => "verbose",
            Level::Debug => "debug",
        }
    }
}

/// [`Level::from_flags`] with the value of `MM_LOG` given.
fn resolve(verbose: u8, quiet: bool, env: Option<&str>) -> Level {
    if quiet {
        Level::Quiet
    } else if verbose >= 2 {
        Level::Debug
    } else if verbose == 1 {
        Level::Verbose
    } else {
        env.and_then(Level::from_name).unwrap_or_default()
    }
}

/// What a [`Progress`] counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Unit {
    /// Bytes: `4.7 of 12.4 GB · 52 MB/s`.
    Bytes,
    /// Things, named by the noun (which may be empty): `1.21 G reads · 3.41 M reads/s`.
    Count(&'static str),
}

/// What [`init`] needs: start from [`config!`], which fills in the calling crate's name, version
/// and git commit.
#[derive(Clone, Debug)]
pub struct Config<'a> {
    tool: &'a str,
    version: &'a str,
    git: Option<&'a str>,
    command: &'a str,
    level: Level,
    log_file: Option<&'a Path>,
    threads: Option<usize>,
    inputs: Vec<PathBuf>,
    provenance: Option<&'a Provenance>,
    no_provenance: bool,
    data_to_stdout: bool,
}

impl<'a> Config<'a> {
    /// A config for `tool` at `version`, at the level `MM_LOG` gives (else normal). Most tools
    /// use [`config!`] instead.
    pub fn new(tool: &'a str, version: &'a str) -> Self {
        Config {
            tool,
            version,
            git: None,
            command: "",
            level: Level::from_flags(0, false),
            log_file: None,
            threads: None,
            inputs: Vec::new(),
            provenance: None,
            no_provenance: false,
            data_to_stdout: false,
        }
    }

    /// The git commit, for the run log file's provenance record ([`config!`] fills it in from
    /// the tool's `build.rs`, see [`crate::build`]).
    pub fn git(mut self, git: Option<&'a str>) -> Self {
        self.git = git.filter(|g| !g.is_empty());
        self
    }

    /// The subcommand, for the start line.
    pub fn command(mut self, command: &'a str) -> Self {
        self.command = command;
        self
    }

    /// The level for stderr: [`Level::from_flags`], or `LogArgs::level` with the `clap` feature.
    pub fn level(mut self, level: Level) -> Self {
        self.level = level;
        self
    }

    /// The run log file (`--log FILE`), created (or truncated) by [`init`], which refuses it when
    /// it is the same file as one of the [`inputs`](Self::inputs) (an `InvalidInput` error).
    pub fn log_file(mut self, path: Option<&'a Path>) -> Self {
        self.log_file = path;
        self
    }

    /// The number of threads, for the start line. 0, a tool's `-j 0` meaning "the default",
    /// shows as [`crate::default_threads`].
    pub fn threads(mut self, n: usize) -> Self {
        self.threads = Some(if n == 0 { crate::default_threads() } else { n });
        self
    }

    /// Add a main input, for the start line (with its size) and the provenance record. `-` is
    /// stdin.
    pub fn input(mut self, path: impl AsRef<Path>) -> Self {
        self.inputs.push(path.as_ref().to_path_buf());
        self
    }

    /// Add several inputs, in order.
    pub fn inputs<I, P>(mut self, paths: I) -> Self
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        self.inputs
            .extend(paths.into_iter().map(|p| p.as_ref().to_path_buf()));
        self
    }

    /// The provenance record to start the run log file with, if the tool has built one for its
    /// output (its inputs are fingerprinted already). Without it, [`init`] builds one from the
    /// tool, version, git commit, command line and inputs, when there is a log file.
    pub fn provenance(mut self, prov: &'a Provenance) -> Self {
        self.provenance = Some(prov);
        self
    }

    /// The tool's `--no-provenance`: the run log file starts without the record that [`init`]
    /// would build (`MM_NO_PROVENANCE` does the same). A record given with
    /// [`provenance`](Self::provenance) follows its own [`Provenance::off`].
    pub fn no_provenance(mut self, yes: bool) -> Self {
        self.no_provenance = yes;
        self
    }

    /// Whether the tool writes its data to stdout (no `-o`): pass `output.is_none()`. When it
    /// does and stdout and stderr are the same terminal, stderr shows no progress, because a
    /// line redrawn there would garble the data. Steps, the summary and the run log file are
    /// unchanged, and with `-o` or a redirect (`> out.fa`) progress shows as usual.
    pub fn data_to_stdout(mut self, yes: bool) -> Self {
        self.data_to_stdout = yes;
        self
    }
}

/// A [`Config`] for the calling crate: its package name and version, and the git commit its
/// `build.rs` recorded with [`crate::build::emit_git`].
#[doc(hidden)]
#[macro_export]
macro_rules! __mmio_log_config {
    () => {
        $crate::log::Config::new(
            ::core::env!("CARGO_PKG_NAME"),
            ::core::env!("CARGO_PKG_VERSION"),
        )
        .git(::core::option_env!("MMIO_GIT"))
    };
}

/// A step of the program, at the normal level: `TOOL [h:mm:ss] MESSAGE`. Name the work and,
/// when known, its size: `step!("sorting {} k-mers", fmt::count(n))`.
#[doc(hidden)]
#[macro_export]
macro_rules! __mmio_log_step {
    ($($arg:tt)+) => {
        if $crate::log::enabled($crate::log::Level::Normal) {
            $crate::log::__emit($crate::log::Level::Normal, ::core::format_args!($($arg)+));
        }
    };
}

/// A detail, at the verbose level (`-v`): settings, per-file numbers, decisions and their
/// reasons.
#[doc(hidden)]
#[macro_export]
macro_rules! __mmio_log_detail {
    ($($arg:tt)+) => {
        if $crate::log::enabled($crate::log::Level::Verbose) {
            $crate::log::__emit($crate::log::Level::Verbose, ::core::format_args!($($arg)+));
        }
    };
}

/// A debug line (`-vv`): timings of internals and other developer output.
#[doc(hidden)]
#[macro_export]
macro_rules! __mmio_log_debug {
    ($($arg:tt)+) => {
        if $crate::log::enabled($crate::log::Level::Debug) {
            $crate::log::__emit($crate::log::Level::Debug, ::core::format_args!($($arg)+));
        }
    };
}

/// A warning, at every level: `TOOL: warning: MESSAGE`. Before [`init`] (and in a library whose
/// program didn't call it) it is printed as `CRATE: warning: MESSAGE`, where CRATE is the
/// package that wrote the `warn!`.
#[doc(hidden)]
#[macro_export]
macro_rules! __mmio_log_warn {
    ($($arg:tt)+) => {
        $crate::log::__warn(::core::env!("CARGO_PKG_NAME"), ::core::format_args!($($arg)+))
    };
}

#[doc(inline)]
pub use crate::__mmio_log_config as config;
#[doc(inline)]
pub use crate::__mmio_log_debug as debug;
#[doc(inline)]
pub use crate::__mmio_log_detail as detail;
#[doc(inline)]
pub use crate::__mmio_log_step as step;
#[doc(inline)]
pub use crate::__mmio_log_warn as warn;

/// The process's logger, set by [`init`].
static GLOBAL: OnceLock<Logger> = OnceLock::new();
/// 0 before [`init`] and after the summary; else 1 + the highest level anything wants. The
/// macros check this before formatting anything.
static WANT: AtomicU8 = AtomicU8::new(0);
static TICKER: OnceLock<Option<std::thread::Thread>> = OnceLock::new();
static STOP: AtomicBool = AtomicBool::new(false);

/// Whether a line at `level` would go anywhere (stderr or the run log file). False before
/// [`init`]. For output that is costly to prepare: `if log::enabled(Level::Debug) { … }`.
#[inline]
pub fn enabled(level: Level) -> bool {
    (level as u8) < WANT.load(Ordering::Relaxed)
}

#[doc(hidden)]
pub fn __emit(level: Level, args: std::fmt::Arguments<'_>) {
    if let Some(log) = GLOBAL.get() {
        let kind = match level {
            Level::Quiet | Level::Normal => Kind::Step,
            Level::Verbose => Kind::Detail,
            Level::Debug => Kind::Debug,
        };
        log.emit(kind, &std::fmt::format(args));
    }
}

#[doc(hidden)]
pub fn __warn(package: &str, args: std::fmt::Arguments<'_>) {
    match GLOBAL.get() {
        Some(log) => log.emit(Kind::Warn, &std::fmt::format(args)),
        None => eprintln!("{package}: warning: {args}"),
    }
}

/// Start logging: print the start line, open the run log file (if any) and write the provenance
/// record into it. Call it once, in `main`. Library code never calls it.
///
/// The returned guard prints the summary when it is dropped, at the end of `main`; keep it in a
/// variable (`let run = …`, not `let _ = …`).
///
/// Errors: the run log file is one of the inputs or can't be created, or `init` was called
/// before.
pub fn init(cfg: Config<'_>) -> io::Result<Run> {
    if GLOBAL.get().is_some() {
        return Err(io::Error::other("mmio::log::init: logging is already on"));
    }
    let t0 = Instant::now();
    let t0_unix = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    let env = |k: &str| std::env::var(k).ok();
    let term = io::stderr().is_terminal() && env("TERM").as_deref() != Some("dumb");
    let (mut setup, warnings) = Setup::resolve(cfg.tool, cfg.level, term, t0_unix, &env);
    setup.data_on_terminal(cfg.data_to_stdout, io::stdout().is_terminal());

    // creating the log file truncates it: never when it is one of the inputs (a flag clash
    // that made the input path the log path emptied the input before it was read)
    if let Some(p) = cfg.log_file
        && let Some(i) = cfg.inputs.iter().find(|i| same_file(p, i))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "the run log file {} is also an input ({}): not overwriting it",
                p.display(),
                i.display()
            ),
        ));
    }
    let file = match cfg.log_file {
        Some(p) => Some(std::fs::File::create(p).map_err(|e| {
            io::Error::new(e.kind(), format!("cannot create {}: {e}", p.display()))
        })?),
        None => None,
    };
    let record = if file.is_some() {
        log_record(&cfg)
    } else {
        None
    };
    let file = file.map(|f| Box::new(f) as logger::Sink);
    let logger = Logger::new(
        setup,
        Box::new(logger::Monotonic(t0)),
        Box::new(io::stderr()),
        file,
    );
    if let Some(r) = record {
        logger.file_raw(&r)?;
    }
    if GLOBAL.set(logger).is_err() {
        return Err(io::Error::other("mmio::log::init: logging is already on"));
    }
    let Some(log) = GLOBAL.get() else {
        unreachable!("set just now")
    };
    WANT.store(log.want(), Ordering::Relaxed);

    let inputs: Vec<(String, Option<u64>)> = cfg
        .inputs
        .iter()
        .map(|p| {
            if p.as_os_str() == "-" {
                ("stdin".to_string(), None)
            } else {
                let size = std::fs::metadata(p)
                    .ok()
                    .filter(|m| m.is_file())
                    .map(|m| m.len());
                (p.display().to_string(), size)
            }
        })
        .collect();
    let start = logger::start_line(cfg.version, cfg.command, t0_unix, cfg.threads, &inputs);
    log.emit(Kind::Start, &start);
    for w in warnings {
        log.emit(Kind::Warn, &w);
    }
    let s = &log.setup;
    log.emit(
        Kind::Debug,
        &format!(
            "log: stderr {} at level {}, progress {}",
            if s.term {
                "is a terminal"
            } else {
                "is a file or pipe"
            },
            s.level.name(),
            if !log.wants_progress() {
                "off".to_string()
            } else if !s.progress || s.level < Level::Normal {
                "in the log file only".to_string()
            } else if s.term {
                "redrawn in place".to_string()
            } else {
                format!("every {}", fmt::duration(s.every))
            }
        ),
    );
    Ok(Run { log })
}

/// A progress handle for work of `total` (bytes, or items for a [`Unit::Count`]; `None` when
/// unknown, as for stdin). Before [`init`], or when nothing would show it, it still counts but
/// prints nothing. See [`Progress`].
///
/// - On a terminal: one line, redrawn in place twice a second, cleared around other lines.
/// - In a file or pipe: a line every 30 s (`MM_PROGRESS_EVERY`), with no `\r`.
/// - Nothing for work that ends within 2 s. Nothing on stderr with `MM_PROGRESS=never`, or when
///   the data goes to stdout on the same terminal ([`Config::data_to_stdout`]); the run log file
///   gets progress lines either way.
///
/// The rate and time left are over the last 30 s.
pub fn progress(label: impl Into<String>, total: Option<u64>, unit: Unit) -> Progress {
    match GLOBAL.get() {
        Some(log) => {
            let p = log.progress(label.into(), total, unit);
            if log.wants_progress() {
                start_ticker(log);
            }
            p
        }
        None => Progress::new(
            std::sync::Arc::new(progress::Bar::new(
                label.into(),
                total,
                unit,
                std::time::Duration::ZERO,
            )),
            None,
        ),
    }
}

/// One thread for all progress handles, started with the first one.
fn start_ticker(log: &'static Logger) {
    TICKER.get_or_init(|| {
        std::thread::Builder::new()
            .name("mmio-log".into())
            .spawn(move || {
                while !STOP.load(Ordering::Relaxed) {
                    std::thread::park_timeout(logger::TICK);
                    if STOP.load(Ordering::Relaxed) {
                        break;
                    }
                    log.tick();
                }
            })
            .ok()
            .map(|h| h.thread().clone())
    });
}

fn stop_ticker() {
    STOP.store(true, Ordering::Relaxed);
    if let Some(Some(t)) = TICKER.get() {
        t.unpark();
    }
}

/// Whether `a` and `b` are the same existing file: the same device and inode on Unix (through
/// symlinks and hard links), else the same canonical path. `-` (stdin) is no file.
fn same_file(a: &Path, b: &Path) -> bool {
    if a.as_os_str() == "-" || b.as_os_str() == "-" {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (std::fs::metadata(a), std::fs::metadata(b)) {
            (Ok(x), Ok(y)) => x.dev() == y.dev() && x.ino() == y.ino(),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
            (Ok(x), Ok(y)) => x == y,
            _ => false,
        }
    }
}

/// The provenance record that starts the run log file: the tool's own, or one built from the
/// config; `None` when provenance is off.
fn log_record(cfg: &Config<'_>) -> Option<String> {
    let owned;
    let prov = match cfg.provenance {
        Some(p) => p,
        None if cfg.no_provenance => return None,
        None => {
            owned = Provenance::new(cfg.tool, cfg.version, cfg.git)
                .args(std::env::args_os().skip(1))
                .inputs(&cfg.inputs);
            &owned
        }
    };
    prov.is_on().then(|| prov.table_line())
}

/// The guard from [`init`]. Dropping it prints the summary: `TOOL done in 5m10s · CPU 1h02m
/// (12.0 cores) · peak memory 8.4 GB` (wall time only on Windows), or `TOOL failed after …` if
/// the thread is panicking.
///
/// The guard can't tell an `Err` returned from `main` from success: after [`init`], send every
/// error to [`Run::fail`]. A panic gives `failed after …` only with `panic = "unwind"`: under
/// `panic = "abort"` (mmio's and the mm* tools' release profile) the process ends at the panic
/// message, before any guard is dropped.
#[must_use = "the summary is printed when the guard is dropped: keep it until the end of main"]
#[derive(Debug)]
pub struct Run {
    log: &'static Logger,
}

impl Run {
    /// Print `TOOL failed after … · peak memory …`, then `TOOL: error: ERR` (with `{:#}`, so an
    /// `anyhow` error shows its whole chain), and exit with status 1. Both lines show at every
    /// level, `-q` included.
    pub fn fail(self, err: impl std::fmt::Display) -> ! {
        let msg = format!("{err:#}");
        self.close(Outcome::Failed, Some(&msg));
        std::process::exit(1)
    }

    /// Print the summary (`done in` for 0, `failed after` otherwise) and exit with `code`.
    pub fn exit(self, code: i32) -> ! {
        let outcome = if code == 0 {
            Outcome::Done
        } else {
            Outcome::Failed
        };
        self.close(outcome, None);
        std::process::exit(code)
    }

    fn close(&self, outcome: Outcome, error: Option<&str>) {
        self.log.finish_run(outcome, error, usage::usage());
        WANT.store(0, Ordering::Relaxed);
        stop_ticker();
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let outcome = if std::thread::panicking() {
            Outcome::Failed
        } else {
            Outcome::Done
        };
        self.close(outcome, None);
    }
}

impl std::fmt::Debug for Logger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Logger")
            .field("tool", &self.setup.tool)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review 2: a tool's `-j 0` ("the default") showed as `0 threads` on the start line.
    #[test]
    fn threads_0_is_the_default_count() {
        let c = Config::new("t", "1.0");
        assert_eq!(c.clone().threads(0).threads, Some(crate::default_threads()));
        assert_eq!(c.clone().threads(3).threads, Some(3));
        assert_eq!(c.threads, None);
    }

    /// Review 2: the run log file's record ignored the tool's `--no-provenance`.
    #[test]
    fn run_log_record_follows_no_provenance() {
        let c = Config::new("t", "1.0");
        if crate::enabled() {
            let r = log_record(&c).unwrap();
            assert!(r.starts_with(r#"#mm {"tool":"t","version":"1.0","#), "{r}");
        } else {
            assert_eq!(log_record(&c), None, "MM_NO_PROVENANCE is set here");
        }
        assert_eq!(log_record(&c.clone().no_provenance(true)), None);
        assert_eq!(log_record(&c.clone().no_provenance(false)), log_record(&c));
        // the tool's own record follows its own switch
        let off = Provenance::new("t", "1.0", None).off(true);
        assert_eq!(log_record(&c.clone().provenance(&off)), None);
        let on = Provenance::new("t", "1.0", None);
        assert_eq!(
            log_record(&c.provenance(&on).no_provenance(true)),
            on.is_on().then(|| on.table_line())
        );
    }

    #[test]
    fn mm_log_against_flags() {
        use Level::*;
        assert_eq!(resolve(0, false, None), Normal);
        assert_eq!(resolve(0, false, Some("verbose")), Verbose);
        assert_eq!(resolve(0, false, Some(" DEBUG ")), Debug);
        assert_eq!(resolve(0, false, Some("quiet")), Quiet);
        assert_eq!(resolve(0, false, Some("loud")), Normal);
        assert_eq!(resolve(0, false, Some("")), Normal);
        // a flag on the command line wins
        assert_eq!(resolve(0, true, Some("debug")), Quiet);
        assert_eq!(resolve(1, false, Some("quiet")), Verbose);
        assert_eq!(resolve(2, false, Some("quiet")), Debug);
        assert_eq!(resolve(5, false, None), Debug);
        assert_eq!(resolve(2, true, None), Quiet);
        for l in [Quiet, Normal, Verbose, Debug] {
            assert_eq!(Level::from_name(l.name()), Some(l));
        }
        assert!(Quiet < Normal && Normal < Verbose && Verbose < Debug);
    }

    /// Unit tests never call `init` (one logger per process), so here the global is off:
    /// nothing is enabled and handles are inert.
    #[test]
    fn nothing_before_init() {
        assert!(GLOBAL.get().is_none());
        for l in [Level::Quiet, Level::Normal, Level::Verbose, Level::Debug] {
            assert!(!enabled(l));
        }
        step!("not shown {}", 1);
        detail!("not shown");
        debug!("not shown");
        let p = progress("x", Some(10), Unit::Bytes);
        p.add(4);
        assert_eq!(p.done(), 4);
        p.finish();
        assert!(TICKER.get().is_none());
        // a config from the macro: this package
        let c = config!();
        assert_eq!((c.tool, c.version), ("mm-io", env!("CARGO_PKG_VERSION")));
    }

    /// The crate denies unsafe code; only `src/log/usage.rs` (the getrusage call) opts out.
    #[test]
    fn unsafe_only_in_usage_rs() {
        let needles = [
            concat!("allow(", "unsafe_code)"),
            concat!("unsafe", " {"),
            concat!("unsafe", " fn"),
            concat!("unsafe", " impl"),
            concat!("unsafe", "(no_mangle"),
        ];
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut stack = vec![root.clone()];
        let mut seen = 0;
        while let Some(p) = stack.pop() {
            if p.is_dir() {
                stack.extend(std::fs::read_dir(&p).unwrap().map(|e| e.unwrap().path()));
            } else if p.extension().is_some_and(|e| e == "rs") {
                seen += 1;
                let text = std::fs::read_to_string(&p).unwrap();
                let rel = p.strip_prefix(&root).unwrap();
                let hits = needles.iter().filter(|n| text.contains(*n)).count();
                if rel == Path::new("log").join("usage.rs") {
                    assert!(hits > 0, "usage.rs should hold the getrusage call");
                } else {
                    assert_eq!(hits, 0, "unsafe code in {}", rel.display());
                }
            }
        }
        assert!(seen >= 10);
        let lib = std::fs::read_to_string(root.join("lib.rs")).unwrap();
        assert!(lib.contains("#![deny(unsafe_code)]"));
    }
}
