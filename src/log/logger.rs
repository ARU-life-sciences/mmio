//! The engine behind the run log. The process has one [`Logger`] (the global one, made by
//! `init`); tests make their own with a clock they move by hand, a fixed terminal decision and
//! buffers for stderr and the log file, so cadence and formatting are tested without sleeping.

use super::progress::{Bar, Progress};
use super::usage::Usage;
use super::{ENV_LEVEL, ENV_PROGRESS, ENV_PROGRESS_EVERY, Level, Unit, fmt};
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::io::Write;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

/// Return to the start of the line and erase it: before any line printed over a progress line,
/// and before each redraw. (Windows: spaces instead, see `Setup::vt`.)
pub(crate) const CLEAR: &str = "\r\x1b[2K";
/// Line wrap off while the progress line is drawn, then on again (DECAWM), so a terminal
/// narrower than [`Setup::width`] cuts the line instead of wrapping it: [`CLEAR`] erases only
/// the cursor's row, and a wrapped line would leave its first row behind at every redraw.
pub(crate) const WRAP_OFF: &str = "\x1b[?7l";
pub(crate) const WRAP_ON: &str = "\x1b[?7h";
/// How often the ticker thread wakes.
pub(crate) const TICK: Duration = Duration::from_millis(500);
/// Progress that ends sooner than this prints nothing.
pub(crate) const SHOW_AFTER: Duration = Duration::from_secs(2);
/// Rates (and so times left) are over this much of the recent past.
const WINDOW: Duration = Duration::from_secs(30);
/// The default cadence of progress lines in a file or pipe.
pub(crate) const EVERY: Duration = Duration::from_secs(30);

const YELLOW: &str = "\x1b[33m";
const RED: &str = "\x1b[1;31m";
const RESET: &str = "\x1b[0m";

/// Time since the run started.
pub(crate) trait Clock: Send + Sync {
    fn elapsed(&self) -> Duration;
}

pub(crate) struct Monotonic(pub Instant);

impl Clock for Monotonic {
    fn elapsed(&self) -> Duration {
        self.0.elapsed()
    }
}

/// Settings fixed at `init`, from the `Config` and the environment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Setup {
    pub tool: String,
    pub level: Level,
    /// stderr is a terminal: one progress line, redrawn in place.
    pub term: bool,
    /// The terminal takes VT escapes (`\x1b[2K`, colour). Not assumed on Windows, whose console
    /// needs a `SetConsoleMode` call for them: there the line is cleared with spaces.
    pub vt: bool,
    pub color: bool,
    /// Columns for the redrawn line, which is cut to fit: `COLUMNS` (which shells seldom
    /// export), else 80. With VT escapes the terminal also cuts it at its real width
    /// ([`WRAP_OFF`]), so it never wraps.
    pub width: usize,
    /// Progress on stderr: false under `MM_PROGRESS=never`, and when the tool's data goes to
    /// stdout on the same terminal ([`Setup::data_on_terminal`]). The run log file gets progress
    /// lines either way.
    pub progress: bool,
    /// The cadence of progress lines in a file or pipe, and in the run log file.
    pub every: Duration,
    /// When the run started, since 1970.
    pub t0_unix: Duration,
}

impl Setup {
    /// The settings for `tool` at `level`, with the environment read through `env`. Returns
    /// warnings for values it ignored.
    pub(crate) fn resolve(
        tool: &str,
        level: Level,
        term: bool,
        t0_unix: Duration,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> (Setup, Vec<String>) {
        let mut warnings = Vec::new();
        // https://no-color.org: set and not empty
        let vt = !cfg!(windows);
        let color = term && vt && env("NO_COLOR").is_none_or(|v| v.is_empty());
        let width = env("COLUMNS")
            .and_then(|c| c.trim().parse::<usize>().ok())
            .filter(|&w| w >= 20)
            .unwrap_or(80);
        let progress = match env(ENV_PROGRESS) {
            None => true,
            Some(v) => match v.trim() {
                "" => true,
                t if t.eq_ignore_ascii_case("never") => false,
                t if t.eq_ignore_ascii_case("auto") => true,
                _ => {
                    warnings.push(format!(
                        "ignoring {ENV_PROGRESS}={v}: only `never` turns progress off"
                    ));
                    true
                }
            },
        };
        let every = match env(ENV_PROGRESS_EVERY) {
            None => EVERY,
            Some(v) => match v.trim().parse::<f64>().ok().filter(|s| *s > 0.0) {
                Some(s) => match Duration::try_from_secs_f64(s) {
                    Ok(d) => d.max(TICK),
                    Err(_) => {
                        warnings.push(format!("ignoring {ENV_PROGRESS_EVERY}={v}: too large"));
                        EVERY
                    }
                },
                None => {
                    warnings.push(format!(
                        "ignoring {ENV_PROGRESS_EVERY}={v}: give a number of seconds"
                    ));
                    EVERY
                }
            },
        };
        if let Some(v) = env(ENV_LEVEL)
            && !v.trim().is_empty()
            && Level::from_name(&v).is_none()
        {
            warnings.push(format!(
                "ignoring {ENV_LEVEL}={v}: use quiet, normal, verbose or debug"
            ));
        }
        let setup = Setup {
            tool: tool.to_string(),
            level,
            term,
            vt,
            color,
            width,
            progress,
            every,
            t0_unix,
        };
        (setup, warnings)
    }

    /// The tool writes its data to stdout (`data_to_stdout`), and stdout is a terminal
    /// (`stdout_term`): with stderr on a terminal too, a progress line redrawn there would
    /// garble the data, so stderr shows no progress. With `-o` or a redirect it does.
    pub(crate) fn data_on_terminal(&mut self, data_to_stdout: bool, stdout_term: bool) {
        if self.term && data_to_stdout && stdout_term {
            self.progress = false;
        }
    }
}

pub(crate) type Sink = Box<dyn Write + Send>;

/// What a line is, which decides its level and its form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Start,
    Step,
    Detail,
    Debug,
    Warn,
    Error,
    Summary,
    /// The summary of a failed run: shown at every level, `-q` included.
    Failure,
}

impl Kind {
    /// The least level at which the line goes to stderr.
    fn level(self) -> Level {
        match self {
            Kind::Warn | Kind::Error | Kind::Failure => Level::Quiet,
            Kind::Start | Kind::Step | Kind::Summary => Level::Normal,
            Kind::Detail => Level::Verbose,
            Kind::Debug => Level::Debug,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Done,
    Failed,
}

pub(crate) struct Logger {
    pub(crate) setup: Setup,
    /// [`CLEAR`], or without VT escapes `\r`, spaces to the width, `\r`.
    clear: String,
    has_file: bool,
    clock: Box<dyn Clock>,
    st: Mutex<State>,
}

struct State {
    err: Sink,
    file: Option<Sink>,
    bars: Vec<Slot>,
    /// The progress line on the terminal now, if any.
    drawn: Option<String>,
    /// The summary has been printed: nothing more but warnings and errors.
    closed: bool,
}

/// A progress handle as the logger tracks it.
struct Slot {
    bar: Weak<Bar>,
    /// When the next line is due in a file or pipe (and in the run log file).
    next_line: Duration,
    /// `(time, done)` at each tick, back to one sample at or before `WINDOW` ago.
    samples: VecDeque<(Duration, u64)>,
}

impl Logger {
    pub(crate) fn new(
        mut setup: Setup,
        clock: Box<dyn Clock>,
        err: Sink,
        file: Option<Sink>,
    ) -> Self {
        setup.every = setup.every.max(TICK);
        setup.width = setup.width.max(20);
        let clear = if setup.vt {
            CLEAR.to_string()
        } else {
            format!("\r{}\r", " ".repeat(setup.width - 1))
        };
        Logger {
            setup,
            clear,
            has_file: file.is_some(),
            clock,
            st: Mutex::new(State {
                err,
                file,
                bars: Vec::new(),
                drawn: None,
                closed: false,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The value for the macros' quick check: 1 + the highest level anything wants (the run
    /// log file wants everything).
    pub(crate) fn want(&self) -> u8 {
        1 + if self.has_file {
            Level::Debug as u8
        } else {
            self.setup.level as u8
        }
    }

    /// Whether progress is shown anywhere: on stderr (not quiet, not turned off), or in the run
    /// log file, which gets it whatever stderr's settings.
    pub(crate) fn wants_progress(&self) -> bool {
        self.err_progress() || self.has_file
    }

    fn err_progress(&self) -> bool {
        self.setup.progress && self.setup.level >= Level::Normal
    }

    /// Log `msg` (each of its lines) as `kind`.
    pub(crate) fn emit(&self, kind: Kind, msg: &str) {
        let mut st = self.lock();
        let now = self.clock.elapsed();
        if st.closed {
            // after the summary, warnings and errors still reach stderr and the run log file
            if kind.level() == Level::Quiet {
                let mut s = String::new();
                for line in lines(msg) {
                    self.err_line(&mut s, now, kind, line);
                }
                let _ = st.err.write_all(s.as_bytes());
                if let Some(f) = st.file.as_mut() {
                    let mut s = String::new();
                    for line in lines(msg) {
                        self.file_line(&mut s, now, kind, line);
                    }
                    let _ = f.write_all(s.as_bytes());
                    let _ = f.flush();
                }
            }
            return;
        }
        self.emit_locked(&mut st, now, kind, msg);
    }

    fn emit_locked(&self, st: &mut State, now: Duration, kind: Kind, msg: &str) {
        if kind.level() <= self.setup.level {
            let mut s = String::new();
            for line in lines(msg) {
                self.err_line(&mut s, now, kind, line);
            }
            write_err(st, &self.clear, &s);
        }
        if let Some(f) = st.file.as_mut() {
            let mut s = String::new();
            for line in lines(msg) {
                self.file_line(&mut s, now, kind, line);
            }
            let _ = f.write_all(s.as_bytes());
        }
    }

    /// Write a line straight to the log file (the provenance record, before anything else).
    pub(crate) fn file_raw(&self, text: &str) -> std::io::Result<()> {
        match self.lock().file.as_mut() {
            Some(f) => f.write_all(text.as_bytes()),
            None => Ok(()),
        }
    }

    fn err_line(&self, s: &mut String, now: Duration, kind: Kind, line: &str) {
        let tool = &self.setup.tool;
        let _ = match kind {
            Kind::Step | Kind::Detail | Kind::Debug => {
                writeln!(s, "{tool} [{}] {line}", fmt::hms(now))
            }
            Kind::Warn => writeln!(s, "{tool}: {} {line}", self.paint("warning:", YELLOW)),
            Kind::Error => writeln!(s, "{tool}: {} {line}", self.paint("error:", RED)),
            Kind::Start | Kind::Summary | Kind::Failure => writeln!(s, "{tool} {line}"),
        };
    }

    fn file_line(&self, s: &mut String, now: Duration, kind: Kind, line: &str) {
        let clock = fmt::utc((self.setup.t0_unix + now).as_secs());
        let at = fmt::hms(now);
        let _ = match kind {
            Kind::Step | Kind::Detail | Kind::Debug => writeln!(s, "{clock} [{at}] {line}"),
            Kind::Warn => writeln!(s, "{clock} [{at}] warning: {line}"),
            Kind::Error => writeln!(s, "{clock} [{at}] error: {line}"),
            Kind::Start | Kind::Summary | Kind::Failure => {
                writeln!(s, "{clock} [{at}] {} {line}", self.setup.tool)
            }
        };
    }

    fn paint(&self, s: &str, color: &str) -> String {
        if self.setup.color {
            format!("{color}{s}{RESET}")
        } else {
            s.to_string()
        }
    }

    /// A progress handle, tracked if progress is shown anywhere.
    pub(crate) fn progress(
        &'static self,
        label: String,
        total: Option<u64>,
        unit: Unit,
    ) -> Progress {
        let mut st = self.lock();
        let now = self.clock.elapsed();
        let bar = Arc::new(Bar::new(label, total, unit, now));
        if self.wants_progress() && !st.closed {
            st.bars.push(Slot {
                bar: Arc::downgrade(&bar),
                next_line: now + self.setup.every.max(SHOW_AFTER),
                samples: VecDeque::from([(now, 0)]),
            });
        }
        Progress::new(bar, Some(self))
    }

    /// The ticker's work, every [`TICK`]: sample each handle, write the lines that are due in a
    /// file or pipe and in the log file, and redraw the terminal line.
    pub(crate) fn tick(&self) {
        let mut guard = self.lock();
        let now = self.clock.elapsed();
        let st = &mut *guard;
        if st.closed {
            return;
        }
        st.bars.retain(|s| s.bar.strong_count() > 0);
        let to_err = self.err_progress();
        let (mut err_lines, mut file_lines) = (String::new(), String::new());
        for slot in &mut st.bars {
            let Some(bar) = slot.bar.upgrade() else {
                continue;
            };
            slot.samples.push_back((now, bar.done()));
            while slot.samples.len() >= 2 && slot.samples[1].0 + WINDOW <= now {
                slot.samples.pop_front();
            }
            if now >= slot.next_line {
                while slot.next_line <= now {
                    slot.next_line += self.setup.every;
                }
                let text = bar_text(&bar, &slot.samples, now);
                if to_err && !self.setup.term {
                    self.err_line(&mut err_lines, now, Kind::Step, &text);
                }
                if st.file.is_some() {
                    self.file_line(&mut file_lines, now, Kind::Step, &text);
                }
            }
        }
        if !err_lines.is_empty() {
            write_err(st, &self.clear, &err_lines);
        }
        if let Some(f) = st.file.as_mut()
            && !file_lines.is_empty()
        {
            let _ = f.write_all(file_lines.as_bytes());
        }
        if self.setup.term && to_err {
            let text = self.term_text(&st.bars, now);
            self.draw(st, text);
        }
    }

    /// Put `text` on the terminal's progress line, or clear it.
    fn draw(&self, st: &mut State, text: Option<String>) {
        match text {
            Some(t) => {
                // what is drawn, which `write_err` redraws after other lines
                let shown = if self.setup.vt {
                    format!("{WRAP_OFF}{t}{WRAP_ON}")
                } else {
                    t
                };
                let _ = st
                    .err
                    .write_all(format!("{}{shown}", self.clear).as_bytes());
                let _ = st.err.flush();
                st.drawn = Some(shown);
            }
            None => {
                if st.drawn.take().is_some() {
                    let _ = st.err.write_all(self.clear.as_bytes());
                    let _ = st.err.flush();
                }
            }
        }
    }

    /// The terminal line for the handles that have run for [`SHOW_AFTER`], cut to the width.
    fn term_text(&self, bars: &[Slot], now: Duration) -> Option<String> {
        let mut out = String::new();
        for slot in bars {
            let Some(bar) = slot.bar.upgrade() else {
                continue;
            };
            if now.saturating_sub(bar.start) < SHOW_AFTER {
                continue;
            }
            if !out.is_empty() {
                out.push_str(" | ");
            }
            out.push_str(&bar_text(&bar, &slot.samples, now));
        }
        if out.is_empty() {
            return None;
        }
        let line = format!("{} [{}] {out}", self.setup.tool, fmt::hms(now));
        Some(truncate(&line, self.setup.width - 1))
    }

    /// End a progress handle: stop showing it, and log `LABEL done: AMOUNT in TIME (RATE)` as a
    /// detail.
    pub(crate) fn finish_bar(&self, bar: &Arc<Bar>) {
        let mut guard = self.lock();
        let now = self.clock.elapsed();
        let st = &mut *guard;
        if st.closed {
            return;
        }
        st.bars
            .retain(|s| !std::ptr::eq(s.bar.as_ptr(), Arc::as_ptr(bar)));
        if self.setup.term && st.drawn.is_some() {
            let text = self.term_text(&st.bars, now);
            self.draw(st, text);
        }
        let took = now.saturating_sub(bar.start);
        let done = bar.done();
        let mut msg = format!(
            "{} done: {} in {}",
            bar.label,
            fmt::amount(done, bar.unit),
            fmt::duration(took)
        );
        if !took.is_zero() {
            let _ = write!(msg, " ({})", fmt::rate(done, took, bar.unit));
        }
        self.emit_locked(st, now, Kind::Detail, &msg);
    }

    /// Print the summary (and the error, if any), once. Returns false if it was already printed.
    pub(crate) fn finish_run(
        &self,
        outcome: Outcome,
        error: Option<&str>,
        usage: Option<Usage>,
    ) -> bool {
        let mut guard = self.lock();
        let now = self.clock.elapsed();
        let st = &mut *guard;
        if st.closed {
            return false;
        }
        self.draw(st, None);
        let kind = match outcome {
            Outcome::Done => Kind::Summary,
            Outcome::Failed => Kind::Failure,
        };
        self.emit_locked(st, now, kind, &summary(outcome, now, usage));
        if let Some(e) = error {
            self.emit_locked(st, now, Kind::Error, e);
        }
        if let Some(f) = st.file.as_mut() {
            let _ = f.flush();
        }
        let _ = st.err.flush();
        st.closed = true;
        true
    }
}

/// Write whole lines to stderr, over the progress line if one is drawn: clear it, write the
/// lines, draw it again, all in one write.
fn write_err(st: &mut State, clear: &str, lines: &str) {
    match &st.drawn {
        Some(d) => {
            let s = format!("{clear}{lines}{clear}{d}");
            let _ = st.err.write_all(s.as_bytes());
        }
        None => {
            let _ = st.err.write_all(lines.as_bytes());
        }
    }
    let _ = st.err.flush();
}

/// The lines of a message; an empty message is one empty line.
fn lines(msg: &str) -> Vec<&str> {
    let v: Vec<&str> = msg.lines().collect();
    if v.is_empty() { vec![""] } else { v }
}

/// The first `n` characters of `s`.
fn truncate(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((i, _)) => s[..i].to_string(),
        None => s.to_string(),
    }
}

/// `counting  38% · 4.7 of 12.4 GB · 52 MB/s · about 2m30s left`, or with no total
/// `reading 4.7 GB · 52 MB/s`. The rate is over the samples (the last ~30 s).
fn bar_text(bar: &Bar, samples: &VecDeque<(Duration, u64)>, now: Duration) -> String {
    let done = bar.done();
    let mut s = bar.label.clone();
    let recent = samples.front().and_then(|&(t0, d0)| {
        let dt = now.checked_sub(t0).filter(|d| !d.is_zero())?;
        Some((done.saturating_sub(d0), dt))
    });
    match bar.total {
        Some(total) if total > 0 => {
            let pct = (u128::from(done) * 100 / u128::from(total)).min(100);
            let (d, t) = fmt::of_total(done, total, bar.unit);
            let _ = write!(s, " {pct:>3}% · {d} of {t}");
            if let Some((n, dt)) = recent {
                let _ = write!(s, " · {}", fmt::rate(n, dt, bar.unit));
                if n > 0 && done < total {
                    let left = (total - done) as f64 * dt.as_secs_f64() / n as f64;
                    let left = Duration::try_from_secs_f64(left).unwrap_or(Duration::MAX);
                    let _ = write!(s, " · about {} left", fmt::eta(left));
                }
            }
        }
        _ => {
            let _ = write!(s, " {}", fmt::amount(done, bar.unit));
            if let Some((n, dt)) = recent {
                let _ = write!(s, " · {}", fmt::rate(n, dt, bar.unit));
            }
        }
    }
    s
}

/// `done in 5m10s · CPU 1h02m (12.0 cores) · peak memory 8.4 GB`, or `failed after …`. Without
/// `usage` (Windows), the wall time alone.
pub(crate) fn summary(outcome: Outcome, wall: Duration, usage: Option<Usage>) -> String {
    let mut s = match outcome {
        Outcome::Done => format!("done in {}", fmt::duration(wall)),
        Outcome::Failed => format!("failed after {}", fmt::duration(wall)),
    };
    if let Some(u) = usage {
        let _ = write!(s, " · CPU {}", fmt::duration(u.cpu));
        // under 0.1 s ("done in 0.0s") the ratio is noise
        if wall >= Duration::from_millis(100) {
            let _ = write!(
                s,
                " ({:.1} cores)",
                u.cpu.as_secs_f64() / wall.as_secs_f64()
            );
        }
        let _ = write!(s, " · peak memory {}", fmt::bytes(u.peak));
    }
    s
}

/// `0.3.1 count · started 2026-12-13 14:02:11 UTC · 16 threads · reads.fq.gz (12.4 GB)`; the
/// tool name goes in front when it is printed. Inputs are `(name, size)`.
pub(crate) fn start_line(
    version: &str,
    command: &str,
    t0_unix: Duration,
    threads: Option<usize>,
    inputs: &[(String, Option<u64>)],
) -> String {
    let mut s = version.to_string();
    if !command.is_empty() {
        let _ = write!(s, " {command}");
    }
    let _ = write!(s, " · started {} UTC", fmt::utc(t0_unix.as_secs()));
    match threads {
        Some(1) => s.push_str(" · 1 thread"),
        Some(n) => {
            let _ = write!(s, " · {n} threads");
        }
        None => {}
    }
    if !inputs.is_empty() {
        let _ = write!(s, " · {}", inputs_text(inputs));
    }
    s
}

/// Up to three inputs with their sizes; more as the first three and a count, with the total.
fn inputs_text(inputs: &[(String, Option<u64>)]) -> String {
    if inputs.len() <= 3 {
        let named: Vec<String> = inputs
            .iter()
            .map(|(n, size)| match size {
                Some(b) => format!("{n} ({})", fmt::bytes(*b)),
                None => n.clone(),
            })
            .collect();
        return named.join(", ");
    }
    let first: Vec<&str> = inputs[..3].iter().map(|(n, _)| n.as_str()).collect();
    let mut s = format!("{} and {} more", first.join(", "), inputs.len() - 3);
    if inputs.iter().any(|(_, size)| size.is_some()) {
        let total = inputs
            .iter()
            .filter_map(|(_, size)| *size)
            .fold(0u64, u64::saturating_add);
        let _ = write!(s, " ({} in all)", fmt::bytes(total));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The progress line as drawn on a VT terminal: line wrap off around it.
    fn shown(t: &str) -> String {
        format!("{WRAP_OFF}{t}{WRAP_ON}")
    }
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    /// A sink tests can read back.
    #[derive(Clone, Default)]
    struct Buf(Arc<Mutex<Vec<u8>>>);

    impl Write for Buf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Buf {
        /// Everything written since the last take.
        fn take(&self) -> String {
            String::from_utf8(std::mem::take(&mut *self.0.lock().unwrap())).unwrap()
        }
    }

    /// A clock moved by hand, in milliseconds.
    #[derive(Default)]
    struct Manual(AtomicU64);

    impl Manual {
        fn set(&self, ms: u64) {
            self.0.store(ms, Ordering::SeqCst);
        }
    }

    impl Clock for Arc<Manual> {
        fn elapsed(&self) -> Duration {
            Duration::from_millis(self.0.load(Ordering::SeqCst))
        }
    }

    /// 2026-12-02 11:42:07 UTC
    const T0: u64 = 1_796_211_727;

    fn setup(level: Level, term: bool) -> Setup {
        Setup {
            tool: "test".into(),
            level,
            term,
            vt: true,
            color: false,
            width: 100,
            progress: true,
            every: EVERY,
            t0_unix: Duration::from_secs(T0),
        }
    }

    struct T {
        log: &'static Logger,
        clock: Arc<Manual>,
        err: Buf,
        file: Buf,
    }

    /// A logger for one test (leaked: progress handles need `&'static`).
    fn with(setup: Setup, file: bool) -> T {
        let clock = Arc::new(Manual::default());
        let (err, f) = (Buf::default(), Buf::default());
        let sink: Option<Sink> = file.then(|| Box::new(f.clone()) as Sink);
        let log = Box::leak(Box::new(Logger::new(
            setup,
            Box::new(Arc::clone(&clock)),
            Box::new(err.clone()),
            sink,
        )));
        T {
            log,
            clock,
            err,
            file: f,
        }
    }

    fn new(level: Level, term: bool, file: bool) -> T {
        with(setup(level, term), file)
    }

    const GB: u64 = 1_000_000_000;
    const MB: u64 = 1_000_000;

    #[test]
    fn level_filtering() {
        let kinds = [Kind::Step, Kind::Detail, Kind::Debug, Kind::Warn];
        let cases = [
            (Level::Quiet, "W"),
            (Level::Normal, "SW"),
            (Level::Verbose, "SDW"),
            (Level::Debug, "SDGW"),
        ];
        for (level, want) in cases {
            let t = new(level, false, true);
            for (k, m) in kinds.iter().zip(["S", "D", "G", "W"]) {
                t.log.emit(*k, m);
            }
            let got: String = t
                .err
                .take()
                .lines()
                .map(|l| l.chars().last().unwrap())
                .collect();
            assert_eq!(got, want, "{level:?}");
            // the run log file gets everything, whatever the level
            assert_eq!(t.file.take().lines().count(), 4, "{level:?}");
        }
    }

    #[test]
    fn line_forms_on_stderr_and_in_the_file() {
        let t = new(Level::Debug, false, true);
        t.clock.set(90_500);
        t.log.emit(Kind::Start, "0.1.0 count · started …");
        t.log.emit(Kind::Step, "sorting 1.21 G k-mers");
        t.log.emit(Kind::Detail, "k = 31");
        t.log.emit(Kind::Debug, "bucket fill 0.75");
        t.log
            .emit(Kind::Warn, "3 sequences in the BED are not in the input");
        t.log.emit(Kind::Error, "x.fa: no such file");
        t.log.emit(Kind::Summary, "done in 1m30s");
        assert_eq!(
            t.err.take(),
            "test 0.1.0 count · started …\n\
             test [0:01:30] sorting 1.21 G k-mers\n\
             test [0:01:30] k = 31\n\
             test [0:01:30] bucket fill 0.75\n\
             test: warning: 3 sequences in the BED are not in the input\n\
             test: error: x.fa: no such file\n\
             test done in 1m30s\n"
        );
        assert_eq!(
            t.file.take(),
            "2026-12-02 11:43:37 [0:01:30] test 0.1.0 count · started …\n\
             2026-12-02 11:43:37 [0:01:30] sorting 1.21 G k-mers\n\
             2026-12-02 11:43:37 [0:01:30] k = 31\n\
             2026-12-02 11:43:37 [0:01:30] bucket fill 0.75\n\
             2026-12-02 11:43:37 [0:01:30] warning: 3 sequences in the BED are not in the input\n\
             2026-12-02 11:43:37 [0:01:30] error: x.fa: no such file\n\
             2026-12-02 11:43:37 [0:01:30] test done in 1m30s\n"
        );
    }

    #[test]
    fn multi_line_messages_prefix_every_line() {
        let t = new(Level::Normal, false, false);
        t.log.emit(Kind::Step, "a\nb\r\nc\n");
        t.log.emit(Kind::Warn, "x\ny");
        t.log.emit(Kind::Step, "");
        assert_eq!(
            t.err.take(),
            "test [0:00:00] a\ntest [0:00:00] b\ntest [0:00:00] c\n\
             test: warning: x\ntest: warning: y\ntest [0:00:00] \n"
        );
    }

    #[test]
    fn colour_only_on_warnings_and_errors_when_asked() {
        let mut s = setup(Level::Normal, true);
        s.color = true;
        let t = with(s, true);
        t.log.emit(Kind::Warn, "w");
        t.log.emit(Kind::Error, "e");
        t.log.emit(Kind::Step, "s");
        assert_eq!(
            t.err.take(),
            "test: \x1b[33mwarning:\x1b[0m w\ntest: \x1b[1;31merror:\x1b[0m e\ntest [0:00:00] s\n"
        );
        assert!(!t.file.take().contains('\x1b'));
    }

    /// File or pipe: no progress line in the first 30 s, then one every 30 s, never a `\r`; the
    /// rate and time left are over the last 30 s, not since the start.
    #[test]
    fn file_mode_cadence() {
        let t = new(Level::Normal, false, true);
        let p = t
            .log
            .progress("counting".into(), Some(12_400 * MB), Unit::Bytes);
        let mut ms = 0;
        let mut step = |t: &T, until: u64, add: u64| {
            while ms < until {
                ms += 500;
                t.clock.set(ms);
                p.add(add);
                t.log.tick();
            }
        };
        step(&t, 29_500, 100 * MB);
        assert_eq!(t.err.take(), "");
        assert_eq!(t.file.take(), "");
        step(&t, 30_000, 100 * MB);
        assert_eq!(
            t.err.take(),
            "test [0:00:30] counting  48% · 6.0 of 12.4 GB · 200 MB/s · about 30s left\n"
        );
        assert_eq!(
            t.file.take(),
            "2026-12-02 11:42:37 [0:00:30] counting  48% · 6.0 of 12.4 GB · 200 MB/s · about 30s left\n"
        );
        step(&t, 59_500, 100 * MB);
        assert_eq!(t.err.take(), "");
        step(&t, 60_000, 100 * MB);
        assert_eq!(
            t.err.take(),
            "test [0:01:00] counting  96% · 12.0 of 12.4 GB · 200 MB/s · about 5s left\n"
        );
        // slower now: the line at 90 s has the rate over the last 30 s (2.0 MB/s, not the
        // 134 MB/s average) and the time left from it
        step(&t, 90_000, MB);
        let line = t.err.take();
        assert_eq!(
            line,
            "test [0:01:30] counting  97% · 12.1 of 12.4 GB · 2.0 MB/s · about 2m50s left\n"
        );
        assert!(!line.contains('\r') && !line.contains('\x1b'));
        t.file.take();
        p.finish();
        // the finish line is a detail: in the file, not on stderr at the normal level
        assert_eq!(t.err.take(), "");
        assert_eq!(
            t.file.take(),
            "2026-12-02 11:43:37 [0:01:30] counting done: 12.1 GB in 1m30s (134 MB/s)\n"
        );
    }

    #[test]
    fn progress_every_sets_the_file_cadence() {
        let mut s = setup(Level::Normal, false);
        s.every = Duration::from_secs(5);
        let t = with(s, false);
        let p = t.log.progress("reading".into(), None, Unit::Count("reads"));
        for k in 1..=40 {
            t.clock.set(k * 500);
            p.add(1000);
            t.log.tick();
        }
        let out = t.err.take();
        let stamps: Vec<&str> = out.lines().map(|l| &l[5..14]).collect();
        assert_eq!(stamps, ["[0:00:05]", "[0:00:10]", "[0:00:15]", "[0:00:20]"]);
        assert!(
            out.starts_with("test [0:00:05] reading 10.0 k reads · 2.00 k reads/s\n"),
            "{out}"
        );
    }

    /// No progress output at all for work under ~2 s, on a terminal or in a file.
    #[test]
    fn short_progress_prints_nothing() {
        for term in [true, false] {
            let t = new(Level::Normal, term, true);
            let p = t.log.progress("quick".into(), Some(GB), Unit::Bytes);
            for k in 1..=3 {
                t.clock.set(k * 500);
                p.add(GB / 4);
                t.log.tick();
            }
            t.clock.set(1_900);
            p.finish();
            assert_eq!(t.err.take(), "", "term {term}");
            // only the finish detail in the log file
            assert_eq!(t.file.take().lines().count(), 1);
        }
    }

    /// Terminal: one line redrawn in place; cleared (`\r\x1b[2K`) before any other line, then
    /// redrawn; cleared when the work finishes.
    #[test]
    fn terminal_redraw_and_clear_around_a_step() {
        let t = new(Level::Normal, true, false);
        let p = t.log.progress("counting".into(), Some(GB), Unit::Bytes);
        for k in 1..=3 {
            t.clock.set(k * 500);
            p.add(100 * MB);
            t.log.tick();
        }
        assert_eq!(t.err.take(), "", "nothing before 2 s");
        t.clock.set(2_000);
        p.add(100 * MB);
        t.log.tick();
        let bar = shown("test [0:00:02] counting  40% · 0.4 of 1.0 GB · 200 MB/s · about 5s left");
        assert_eq!(t.err.take(), format!("{CLEAR}{bar}"));
        t.clock.set(2_200);
        t.log.emit(Kind::Step, "sorting");
        assert_eq!(
            t.err.take(),
            format!("{CLEAR}test [0:00:02] sorting\n{CLEAR}{bar}")
        );
        t.log.emit(Kind::Detail, "hidden at the normal level");
        assert_eq!(t.err.take(), "");
        t.clock.set(2_400);
        p.finish();
        assert_eq!(t.err.take(), CLEAR);
        t.log.emit(Kind::Step, "next");
        assert_eq!(t.err.take(), "test [0:00:02] next\n");
        t.log.tick();
        assert_eq!(t.err.take(), "", "nothing to clear or draw");
    }

    /// Without VT escapes (Windows), the line is cleared by overwriting it with spaces.
    #[test]
    fn terminal_without_vt_clears_with_spaces() {
        let mut s = setup(Level::Normal, true);
        s.vt = false;
        s.width = 30;
        let t = with(s, false);
        let p = t.log.progress("x".into(), None, Unit::Bytes);
        t.clock.set(2_000);
        t.log.tick();
        let clear = format!("\r{}\r", " ".repeat(29));
        // cut to 29 characters (the width less one)
        let bar = "test [0:00:02] x 0 B · 0.0 B/";
        assert_eq!(t.err.take(), format!("{clear}{bar}"));
        t.log.emit(Kind::Step, "s");
        assert_eq!(
            t.err.take(),
            format!("{clear}test [0:00:02] s\n{clear}{bar}")
        );
        p.finish();
        assert_eq!(t.err.take(), clear);
        let (s, _) = Setup::resolve("t", Level::Normal, true, Duration::ZERO, &|_| None);
        assert_eq!(s.vt, !cfg!(windows));
        assert_eq!(s.color, s.vt);
    }

    #[test]
    fn terminal_line_is_cut_to_the_width_never_wrapped() {
        let mut s = setup(Level::Normal, true);
        s.width = 40;
        let t = with(s, false);
        let p = t.log.progress("é".repeat(100), None, Unit::Bytes);
        t.clock.set(2_000);
        t.log.tick();
        let out = t.err.take();
        // cut to the width, and drawn with line wrap off in case the terminal is narrower
        let line = out
            .strip_prefix(CLEAR)
            .and_then(|l| l.strip_prefix(WRAP_OFF))
            .and_then(|l| l.strip_suffix(WRAP_ON))
            .unwrap();
        assert_eq!(line.chars().count(), 39);
        assert!(line.starts_with("test [0:00:02] éé"));
        drop(p);
    }

    #[test]
    fn several_handles_share_the_terminal_line() {
        let t = new(Level::Normal, true, false);
        let a = t.log.progress("reading".into(), None, Unit::Bytes);
        let b = t.log.progress("hashing".into(), None, Unit::Count(""));
        t.clock.set(2_000);
        a.add(5 * MB);
        b.add(42);
        t.log.tick();
        assert_eq!(
            t.err.take(),
            format!(
                "{CLEAR}{}",
                shown("test [0:00:02] reading 5.0 MB · 2.5 MB/s | hashing 42 · 21/s")
            )
        );
        a.finish();
        assert_eq!(
            t.err.take(),
            format!("{CLEAR}{}", shown("test [0:00:02] hashing 42 · 21/s"))
        );
        // a handle dropped without finish() disappears at the next tick
        drop(b);
        t.log.tick();
        assert_eq!(t.err.take(), CLEAR);
    }

    #[test]
    fn quiet_shows_no_progress() {
        let t = new(Level::Quiet, true, false);
        assert!(!t.log.wants_progress());
        let p = t.log.progress("x".into(), None, Unit::Bytes);
        t.clock.set(5_000);
        t.log.tick();
        p.finish();
        assert_eq!(t.err.take(), "");
    }

    /// `MM_PROGRESS=never`, or the data on the terminal: no progress on stderr, in a file or on
    /// a terminal, but the run log file still gets its progress lines.
    #[test]
    fn progress_off_on_stderr_still_reaches_the_log_file() {
        for term in [false, true] {
            let mut s = setup(Level::Normal, term);
            s.progress = false;
            let t = with(s.clone(), true);
            assert!(t.log.wants_progress());
            let p = t.log.progress("x".into(), Some(10), Unit::Bytes);
            for k in 1..=200 {
                t.clock.set(k * 500);
                t.log.tick();
            }
            p.finish();
            assert_eq!(t.err.take(), "", "stderr a terminal: {term}");
            let file = t.file.take();
            let lines: Vec<&str> = file.lines().collect();
            assert_eq!(lines.len(), 4, "{file}");
            for (line, at) in lines
                .iter()
                .zip(["[0:00:30] x ", "[0:01:00] x ", "[0:01:30] x "])
            {
                assert!(line.contains(at), "{line}");
            }
            assert_eq!(
                lines[3],
                "2026-12-02 11:43:47 [0:01:40] x done: 0 B in 1m40s (0.0 B/s)"
            );

            // and without a log file nothing tracks it
            let t = with(s, false);
            assert!(!t.log.wants_progress());
        }
    }

    #[test]
    fn data_on_the_terminal_turns_stderr_progress_off() {
        // (stderr a terminal, data to stdout, stdout a terminal) -> progress on stderr
        for (term, data, out_term, want) in [
            (true, true, true, false),
            (true, true, false, true),
            (true, false, true, true),
            (false, true, true, true),
            (false, false, false, true),
        ] {
            let mut s = setup(Level::Normal, term);
            s.data_on_terminal(data, out_term);
            assert_eq!(
                s.progress, want,
                "term {term}, data {data}, stdout term {out_term}"
            );
        }
    }

    /// Stderr quiet, but a log file: progress lines still go to the file.
    #[test]
    fn log_file_gets_progress_when_stderr_is_quiet() {
        let t = new(Level::Quiet, false, true);
        assert!(t.log.wants_progress());
        let p = t.log.progress("x".into(), None, Unit::Bytes);
        for k in 1..=60 {
            t.clock.set(k * 500);
            p.add(1);
            t.log.tick();
        }
        assert_eq!(t.err.take(), "");
        assert_eq!(
            t.file.take(),
            "2026-12-02 11:42:37 [0:00:30] x 60 B · 2.0 B/s\n"
        );
    }

    #[test]
    fn summary_forms() {
        let s = Duration::from_secs;
        let u = Some(Usage {
            cpu: s(3720),
            peak: 8_400 * MB,
        });
        assert_eq!(
            summary(Outcome::Done, s(310), u),
            "done in 5m10s · CPU 1h02m (12.0 cores) · peak memory 8.4 GB"
        );
        assert_eq!(
            summary(Outcome::Failed, s(182), u),
            "failed after 3m02s · CPU 1h02m (20.4 cores) · peak memory 8.4 GB"
        );
        // Windows: wall time only
        assert_eq!(summary(Outcome::Done, s(310), None), "done in 5m10s");
        // no cores from a wall time under 0.1 s (the demo showed "done in 0.0s · CPU 0.0s
        // (1.9 cores)")
        let small = Some(Usage {
            cpu: Duration::from_millis(19),
            peak: 4_900_000,
        });
        assert_eq!(
            summary(Outcome::Done, Duration::from_millis(10), small),
            "done in 0.0s · CPU 0.0s · peak memory 4.9 MB"
        );
        assert_eq!(
            summary(Outcome::Done, Duration::ZERO, u),
            "done in 0.0s · CPU 1h02m · peak memory 8.4 GB"
        );
        assert_eq!(
            summary(Outcome::Done, Duration::from_millis(100), small),
            "done in 0.1s · CPU 0.0s (0.2 cores) · peak memory 4.9 MB"
        );
    }

    #[test]
    fn finish_run_prints_once_then_only_warnings() {
        let t = new(Level::Normal, true, true);
        let p = t.log.progress("x".into(), None, Unit::Bytes);
        t.clock.set(182_000);
        t.log.tick();
        t.err.take();
        let usage = Some(Usage {
            cpu: Duration::from_secs(364),
            peak: 3 * GB,
        });
        assert!(t.log.finish_run(Outcome::Failed, Some("bad input"), usage));
        assert_eq!(
            t.err.take(),
            format!(
                "{CLEAR}test failed after 3m02s · CPU 6m04s (2.0 cores) · peak memory 3.0 GB\n\
                 test: error: bad input\n"
            )
        );
        assert!(t.file.take().ends_with(
            "2026-12-02 11:45:09 [0:03:02] test failed after 3m02s · CPU 6m04s (2.0 cores) · peak memory 3.0 GB\n\
             2026-12-02 11:45:09 [0:03:02] error: bad input\n"
        ));
        assert!(!t.log.finish_run(Outcome::Done, None, None));
        t.log.emit(Kind::Step, "after");
        t.log.tick();
        p.finish();
        assert_eq!(t.err.take(), "");
        t.file.take();
        t.log.emit(Kind::Warn, "late");
        t.log.emit(Kind::Detail, "not after the summary");
        assert_eq!(t.err.take(), "test: warning: late\n");
        // review 2: late warnings and errors reach the run log file too
        assert_eq!(
            t.file.take(),
            "2026-12-02 11:45:09 [0:03:02] warning: late\n"
        );
    }

    #[test]
    fn quiet_run_prints_the_failure_summary_and_the_error() {
        let t = new(Level::Quiet, false, true);
        t.clock.set(182_000);
        t.log.finish_run(Outcome::Failed, Some("boom"), None);
        assert_eq!(t.err.take(), "test failed after 3m02s\ntest: error: boom\n");
        assert_eq!(t.file.take().lines().count(), 2);
    }

    #[test]
    fn quiet_run_that_succeeds_prints_nothing() {
        let t = new(Level::Quiet, false, true);
        t.clock.set(182_000);
        t.log.finish_run(Outcome::Done, None, None);
        assert_eq!(t.err.take(), "");
        assert_eq!(
            t.file.take().lines().count(),
            1,
            "the summary is still in the log file"
        );
    }

    #[test]
    fn start_line_forms() {
        let t0 = Duration::from_secs(T0);
        let i = |n: &str, s: Option<u64>| (n.to_string(), s);
        assert_eq!(
            start_line(
                "0.3.1",
                "count",
                t0,
                Some(16),
                &[i("reads.fq.gz", Some(12_400 * MB))]
            ),
            "0.3.1 count · started 2026-12-02 11:42:07 UTC · 16 threads · reads.fq.gz (12.4 GB)"
        );
        assert_eq!(
            start_line("1.0", "", t0, Some(1), &[i("stdin", None)]),
            "1.0 · started 2026-12-02 11:42:07 UTC · 1 thread · stdin"
        );
        assert_eq!(
            start_line("1.0", "x", t0, None, &[]),
            "1.0 x · started 2026-12-02 11:42:07 UTC"
        );
        let many = [
            i("a.fa", Some(GB)),
            i("b.fa", Some(2 * GB)),
            i("stdin", None),
            i("c.fa", Some(GB)),
            i("d.fa", Some(GB)),
        ];
        assert_eq!(
            start_line("1.0", "x", t0, None, &many),
            "1.0 x · started 2026-12-02 11:42:07 UTC · a.fa, b.fa, stdin and 2 more (5.0 GB in all)"
        );
        assert_eq!(
            start_line("1.0", "x", t0, None, &many[..3]),
            "1.0 x · started 2026-12-02 11:42:07 UTC · a.fa (1.0 GB), b.fa (2.0 GB), stdin"
        );
    }

    #[test]
    fn environment_settings() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        let t0 = Duration::ZERO;
        let (s, w) = Setup::resolve("t", Level::Normal, true, t0, &env(&[]));
        assert!(s.color && s.progress && w.is_empty());
        assert_eq!((s.width, s.every), (80, EVERY));
        // colour: only on a terminal, never with NO_COLOR set to something
        let (s, _) = Setup::resolve("t", Level::Normal, false, t0, &env(&[]));
        assert!(!s.color);
        let (s, _) = Setup::resolve("t", Level::Normal, true, t0, &env(&[("NO_COLOR", "1")]));
        assert!(!s.color);
        let (s, _) = Setup::resolve("t", Level::Normal, true, t0, &env(&[("NO_COLOR", "")]));
        assert!(s.color);
        // width from COLUMNS, if sensible
        let (s, _) = Setup::resolve("t", Level::Normal, true, t0, &env(&[("COLUMNS", "132")]));
        assert_eq!(s.width, 132);
        let (s, _) = Setup::resolve("t", Level::Normal, true, t0, &env(&[("COLUMNS", "x")]));
        assert_eq!(s.width, 80, "COLUMNS=x: the default");
        // MM_PROGRESS and MM_PROGRESS_EVERY
        let (s, w) = Setup::resolve(
            "t",
            Level::Normal,
            true,
            t0,
            &env(&[("MM_PROGRESS", "NEVER")]),
        );
        assert!(!s.progress && w.is_empty());
        let (s, w) = Setup::resolve(
            "t",
            Level::Normal,
            true,
            t0,
            &env(&[("MM_PROGRESS", "off")]),
        );
        assert!(s.progress);
        assert_eq!(
            w,
            ["ignoring MM_PROGRESS=off: only `never` turns progress off"]
        );
        let (s, _) = Setup::resolve(
            "t",
            Level::Normal,
            true,
            t0,
            &env(&[("MM_PROGRESS_EVERY", "5")]),
        );
        assert_eq!(s.every, Duration::from_secs(5));
        let (s, _) = Setup::resolve(
            "t",
            Level::Normal,
            true,
            t0,
            &env(&[("MM_PROGRESS_EVERY", "0.1")]),
        );
        assert_eq!(s.every, TICK);
        for bad in ["0", "-3", "soon", "1e300", "NaN"] {
            let pairs: &'static [(&str, &str)] = Box::leak(Box::new([("MM_PROGRESS_EVERY", bad)]));
            let (s, w) = Setup::resolve("t", Level::Normal, true, t0, &env(pairs));
            assert_eq!(s.every, EVERY, "{bad}");
            assert_eq!(w.len(), 1, "{bad}");
        }
        // an unknown MM_LOG is warned about (the level itself comes from Level::from_flags)
        let (_, w) = Setup::resolve("t", Level::Normal, true, t0, &env(&[("MM_LOG", "loud")]));
        assert_eq!(
            w,
            ["ignoring MM_LOG=loud: use quiet, normal, verbose or debug"]
        );
        let (_, w) = Setup::resolve("t", Level::Normal, true, t0, &env(&[("MM_LOG", "Debug")]));
        assert!(w.is_empty());
    }

    /// 16 threads add to one handle while steps are logged and a ticker redraws: the total is
    /// exact, and every line on stderr and in the file is whole.
    #[test]
    fn concurrent_adds_and_steps() {
        const THREADS: usize = 16;
        const ADDS: usize = 20_000;
        const STEP_EVERY: usize = 1000;
        let t = new(Level::Normal, true, true);
        let p = t.log.progress(
            "counting".into(),
            Some((THREADS * ADDS * 3) as u64),
            Unit::Bytes,
        );
        let stop = AtomicBool::new(false);
        let go = std::sync::Barrier::new(THREADS + 1);
        std::thread::scope(|s| {
            // ticks as fast as it can (capped, so the buffers stay small) while the workers run;
            // the first tick, past SHOW_AFTER and before the workers start, draws the line, so
            // there is a redraw however the threads are scheduled (on a 2-core CI runner the
            // workers could finish before the ticker had run 4 times)
            let ticker = s.spawn(|| {
                let mut ms = 2_500;
                t.clock.set(ms);
                t.log.tick();
                go.wait();
                while !stop.load(Ordering::SeqCst) && ms < 10_000_000 {
                    ms += 500;
                    t.clock.set(ms);
                    t.log.tick();
                    std::thread::yield_now();
                }
            });
            let workers: Vec<_> = (0..THREADS)
                .map(|i| {
                    let (p, log, go) = (&p, t.log, &go);
                    s.spawn(move || {
                        go.wait();
                        for j in 0..ADDS {
                            p.add(3);
                            if j % STEP_EVERY == 0 {
                                log.emit(Kind::Step, &format!("thread {i} at {j}"));
                            }
                        }
                    })
                })
                .collect();
            for w in workers {
                w.join().unwrap();
            }
            stop.store(true, Ordering::SeqCst);
            ticker.join().unwrap();
        });
        assert_eq!(p.done(), (THREADS * ADDS * 3) as u64);
        p.finish();

        let is_bar = |s: &str| {
            // drawn on the terminal (wrap off around it) or written to the log file (bare)
            let s = s
                .strip_prefix(WRAP_OFF)
                .and_then(|r| r.strip_suffix(WRAP_ON))
                .unwrap_or(s);
            let rest = s
                .strip_prefix("test [")
                .and_then(|r| r.split_once("] counting "));
            rest.is_some_and(|(hms, bar)| hms.split(':').count() == 3 && bar.contains("% · "))
        };
        let is_step = |s: &str| -> Option<(usize, usize)> {
            let (_, rest) = s.strip_prefix("test [")?.split_once("] thread ")?;
            let (i, j) = rest.split_once(" at ")?;
            Some((i.parse().ok()?, j.parse().ok()?))
        };
        let err = t.err.take();
        let mut steps = Vec::new();
        let mut redraws = 0;
        for piece in err.split('\n') {
            // a piece: redraws (CLEAR + wrap off + bar + wrap on) and then, unless it is the
            // tail, a step
            let mut parts = piece.split(CLEAR);
            let first = parts.next().unwrap();
            let mut rest: Vec<&str> = parts.collect();
            let line = if rest.is_empty() {
                first
            } else {
                assert_eq!(first, "");
                rest.pop().unwrap()
            };
            for r in rest {
                assert!(is_bar(r) && r.starts_with(WRAP_OFF), "broken redraw {r:?}");
                redraws += 1;
            }
            if line.is_empty() || is_bar(line) {
                continue;
            }
            steps.push(is_step(line).unwrap_or_else(|| panic!("broken line {line:?}")));
        }
        steps.sort_unstable();
        let want: Vec<(usize, usize)> = (0..THREADS)
            .flat_map(|i| (0..ADDS).step_by(STEP_EVERY).map(move |j| (i, j)))
            .collect();
        assert_eq!(steps, want);
        assert!(redraws > 0);

        let file = t.file.take();
        for line in file.lines() {
            let (stamp, msg) = line.split_once("] ").unwrap();
            assert!(
                stamp.starts_with("2026-12-") && stamp.contains(" ["),
                "{line:?}"
            );
            let msg = format!("test [0:00:00] {msg}");
            assert!(
                is_step(&msg).is_some()
                    || is_bar(&msg)
                    || msg.contains("] counting done: 960 kB in "),
                "{line:?}"
            );
        }
        assert_eq!(
            file.lines()
                .filter(
                    |l| is_step(&format!("test [0:00:00] {}", l.split_once("] ").unwrap().1))
                        .is_some()
                )
                .count(),
            want.len()
        );
    }
}
