//! Every line type of mmio's run log (`mmio::log`), from a tool-shaped program. Try it on a
//! terminal, and redirected to a file:
//!
//! ```text
//! cargo run --example log_demo                        # terminal: progress redrawn in place
//! MM_PROGRESS_EVERY=1 cargo run --example log_demo 2> demo.err; cat demo.err
//! cargo run --example log_demo -- -v --log demo.log   # details on stderr, everything in demo.log
//! cargo run --example log_demo -- --fail              # the failure summary and error
//! ```
//!
//! log_demo [-v|-vv|-q] [--log FILE] [--seconds S] [--fail] [--before-init] [INPUT...]
//!
//! It reads each INPUT, counting its bytes, then "works" for S seconds (default 5) on 4
//! threads, then counts records with no known total. stdout gets `path<TAB>bytes` per input
//! (data); everything else goes to stderr. `--fail` ends with an error; `--before-init` logs
//! before `init`, where only the warning shows. The tests in `tests/log.rs` run it.

use mmio::log::{self, Level, Unit, debug, detail, fmt, step, warn};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

struct Args {
    verbose: u8,
    quiet: bool,
    log: Option<PathBuf>,
    seconds: f64,
    fail: bool,
    before_init: bool,
    inputs: Vec<PathBuf>,
}

fn main() {
    let a = match parse() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("log_demo: error: {e}");
            std::process::exit(2);
        }
    };
    if a.before_init {
        step!("not shown: logging is not on yet");
        detail!("not shown either");
        let p = log::progress("not shown", Some(10), Unit::Bytes);
        p.add(10);
        p.finish();
        warn!("before init: a plain warning");
    }
    let cfg = log::config!()
        .command("demo")
        .level(Level::from_flags(a.verbose, a.quiet))
        .log_file(a.log.as_deref())
        .threads(4)
        .inputs(&a.inputs);
    let run = match log::init(cfg) {
        Ok(run) => run,
        Err(e) => {
            eprintln!("log_demo: error: {e}");
            std::process::exit(1);
        }
    };
    match work(&a) {
        Ok(()) => {}
        // `log_demo | head`: not an error
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => run.exit(0),
        Err(e) => run.fail(e),
    }
    // `run` is dropped here, which prints "mm-io done in …"
}

fn work(a: &Args) -> io::Result<()> {
    detail!(
        "settings: {} input(s), {:.1} s of work on 4 threads",
        a.inputs.len(),
        a.seconds
    );

    // 1. read the inputs, counting the bytes read: the total is their summed size
    let total: u64 = a
        .inputs
        .iter()
        .filter_map(|p| std::fs::metadata(p).ok())
        .map(|m| m.len())
        .sum();
    step!("reading {} input(s), {}", a.inputs.len(), fmt::bytes(total));
    let p = log::progress("reading", Some(total), Unit::Bytes);
    let mut out = io::stdout().lock();
    for path in &a.inputs {
        let f = std::fs::File::open(path)
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
        let n = io::copy(&mut p.reader(f), &mut io::sink())?;
        detail!("{}: {}", path.display(), fmt::bytes(n));
        writeln!(out, "{}\t{n}", path.display())?;
    }
    out.flush()?;
    p.finish();

    // 2. work on 4 threads, adding once per 1 MB chunk (about 400 MB/s in all)
    const CHUNK: u64 = 1_000_000;
    let total = (a.seconds * 400.0) as u64 * CHUNK;
    step!(
        "working on {} for {}",
        fmt::bytes(total),
        fmt::duration(Duration::from_secs_f64(a.seconds))
    );
    let p = log::progress("working", Some(total), Unit::Bytes);
    let next = AtomicU64::new(0);
    let t0 = Instant::now();
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                while next.fetch_add(CHUNK, Ordering::Relaxed) < total {
                    std::thread::sleep(Duration::from_millis(10));
                    p.add(CHUNK);
                }
            });
        }
    });
    debug!(
        "working: {} chunks of {} on 4 threads in {:.3}s",
        total / CHUNK,
        fmt::bytes(CHUNK),
        t0.elapsed().as_secs_f64()
    );
    p.finish();

    // 3. no known total (as for stdin): a count and a rate
    step!("counting records");
    let p = log::progress("counting", None, Unit::Count("records"));
    for _ in 0..(a.seconds * 10.0) as u64 {
        std::thread::sleep(Duration::from_millis(50));
        p.add(12_345);
    }
    p.finish();

    warn!("{} records had no name (a demo warning)", 3);
    step!("wrote {} line(s) to stdout", a.inputs.len());
    if a.fail {
        return Err(io::Error::other("demo failure (--fail)"));
    }
    Ok(())
}

fn parse() -> Result<Args, String> {
    let mut a = Args {
        verbose: 0,
        quiet: false,
        log: None,
        seconds: 5.0,
        fail: false,
        before_init: false,
        inputs: Vec::new(),
    };
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-v") | Some("--verbose") => a.verbose += 1,
            Some("-vv") => a.verbose += 2,
            Some("-q") | Some("--quiet") => a.quiet = true,
            Some("--log") => a.log = Some(args.next().ok_or("--log needs a FILE")?.into()),
            Some("--seconds") => {
                let s = args.next().ok_or("--seconds needs a number")?;
                a.seconds = s
                    .to_str()
                    .and_then(|s| s.parse().ok())
                    .filter(|s: &f64| s.is_finite() && *s >= 0.0)
                    .ok_or("--seconds needs a number")?;
            }
            Some("--fail") => a.fail = true,
            Some("--before-init") => a.before_init = true,
            _ => a.inputs.push(arg.into()),
        }
    }
    Ok(a)
}
