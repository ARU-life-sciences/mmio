//! Microbenchmark of the run log's hot path. The handover's gate (progress adds under 1% to
//! `mmft stats` on a 3 Gb FASTA) needs mmft itself; this measures the two calls a tool makes:
//!
//! - `add`: T threads calling `Progress::add` back to back on one shared handle (the worst
//!   case: every thread on one atomic), against one handle per thread (no sharing). ns per call.
//! - `chunks`: T threads summing the bytes of 64 KiB chunks of a shared 256 MiB buffer (about
//!   the cheapest per-byte work a tool does), with and without one `add` per chunk. Overhead %.
//! - `reader`: the counting reader over a 256 MiB in-memory buffer (a memcpy per call), 8 KiB
//!   and 64 KiB reads, against the bare reader. ns per call and overhead %.
//!
//! Logging is on (stderr is a file in a job, so the ticker thread samples twice a second).
//! Writes TSV to stdout: test, threads, variant, median value, unit.
//!
//! ```text
//! cargo build --release --example log_bench
//! target/release/examples/log_bench 1 2 4 8 16 > bench.tsv 2> bench.err
//! ```

use mmio::log::{self, Progress, Unit};
use std::hint::black_box;
use std::io::Read;
use std::sync::Barrier;
use std::time::{Duration, Instant};

const REPEATS: usize = 5;
const BUF: usize = 256 << 20;
const CHUNK: usize = 64 << 10;

fn main() {
    let threads: Vec<usize> = std::env::args()
        .skip(1)
        .filter_map(|a| a.parse().ok())
        .collect();
    let threads = if threads.is_empty() {
        vec![1, 2, 4]
    } else {
        threads
    };
    let max_threads = *threads.iter().max().unwrap();
    let run = log::init(log::config!().command("bench").threads(max_threads)).expect("init");
    let buf: Vec<u8> = (0..BUF as u64)
        .map(|i| (i.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56) as u8)
        .collect();
    println!("test\tthreads\tvariant\tmedian\tunit");

    for &t in &threads {
        // add: 20 M calls per thread
        let n = 20_000_000u64;
        let shared = log::progress("add", None, Unit::Count(""));
        let ns = median(|| {
            let d = in_threads(t, |_| {
                for _ in 0..n {
                    shared.add(black_box(1));
                }
            });
            d.as_nanos() as f64 / n as f64
        });
        row("add", t, "one shared handle", ns, "ns/call");
        let own: Vec<Progress> = (0..t)
            .map(|_| log::progress("add", None, Unit::Count("")))
            .collect();
        let ns = median(|| {
            let d = in_threads(t, |k| {
                for _ in 0..n {
                    own[k].add(black_box(1));
                }
            });
            d.as_nanos() as f64 / n as f64
        });
        row("add", t, "one handle per thread", ns, "ns/call");
        let ns = median(|| {
            let d = in_threads(t, |_| {
                let mut x = 0u64;
                for _ in 0..n {
                    x = black_box(x + black_box(1));
                }
                black_box(x);
            });
            d.as_nanos() as f64 / n as f64
        });
        row("add", t, "plain local add (floor)", ns, "ns/call");
        assert_eq!(shared.done(), (REPEATS + 1) as u64 * t as u64 * n);
        shared.finish();
        own.into_iter().for_each(Progress::finish);

        // chunks: each thread sums its share of the buffer, 4 passes
        let p = log::progress("chunks", None, Unit::Bytes);
        let chunks: Vec<&[u8]> = buf.chunks(CHUNK).collect();
        let work = |with: bool| {
            let d = in_threads(t, |k| {
                let mut sum = 0u64;
                for _ in 0..4 {
                    for c in chunks.iter().skip(k).step_by(t) {
                        sum = sum.wrapping_add(c.iter().map(|&b| u64::from(b)).sum::<u64>());
                        if with {
                            p.add(c.len() as u64);
                        }
                    }
                }
                black_box(sum);
            });
            d.as_secs_f64()
        };
        // alternate the variants, so drift hits both
        let (mut without, mut with) = (Vec::new(), Vec::new());
        work(true);
        for _ in 0..REPEATS {
            without.push(work(false));
            with.push(work(true));
        }
        let (a, b) = (mid(&mut without), mid(&mut with));
        let gbs = |s: f64| 4.0 * BUF as f64 / s / 1e9;
        row("chunks", t, "without add", gbs(a), "GB/s");
        row("chunks", t, "one add per 64 KiB chunk", gbs(b), "GB/s");
        row("chunks", t, "overhead", (b - a) / a * 100.0, "%");
        p.finish();
    }

    // reader: single thread, a memcpy per read call
    for size in [8 << 10, 64 << 10] {
        let p = log::progress("reader", Some(BUF as u64), Unit::Bytes);
        let mut out = vec![0u8; size];
        let mut go = |counting: bool| {
            let t0 = Instant::now();
            let mut calls = 0u64;
            for _ in 0..4 {
                let mut r: Box<dyn Read> = if counting {
                    Box::new(p.reader(&buf[..]))
                } else {
                    Box::new(&buf[..])
                };
                while r.read(&mut out).unwrap() > 0 {
                    calls += 1;
                    black_box(&out);
                }
            }
            (t0.elapsed(), calls)
        };
        go(true);
        let (mut bare, mut counted) = (Vec::new(), Vec::new());
        let mut calls = 0;
        for _ in 0..REPEATS {
            let (d, c) = go(false);
            bare.push(d.as_secs_f64());
            let (d, _) = go(true);
            counted.push(d.as_secs_f64());
            calls = c;
        }
        let (a, b) = (mid(&mut bare), mid(&mut counted));
        let label = format!("{} KiB reads", size >> 10);
        let ns = |s: f64| s * 1e9 / calls as f64;
        row("reader", 1, &format!("bare, {label}"), ns(a), "ns/call");
        row("reader", 1, &format!("counting, {label}"), ns(b), "ns/call");
        row(
            "reader",
            1,
            &format!("overhead, {label}"),
            (b - a) / a * 100.0,
            "%",
        );
        p.finish();
    }
    drop(run);
}

/// Run `f(k)` on `t` threads started together; the wall time from the start to the last end.
fn in_threads(t: usize, f: impl Fn(usize) + Sync) -> Duration {
    let go = Barrier::new(t + 1);
    std::thread::scope(|s| {
        for k in 0..t {
            let (go, f) = (&go, &f);
            s.spawn(move || {
                go.wait();
                f(k);
            });
        }
        go.wait();
        let t0 = Instant::now();
        // the scope joins every thread before it returns
        t0
    })
    .elapsed()
}

/// The median of `REPEATS` runs, after one warm-up.
fn median(mut f: impl FnMut() -> f64) -> f64 {
    f();
    let mut v: Vec<f64> = (0..REPEATS).map(|_| f()).collect();
    mid(&mut v)
}

fn mid(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

fn row(test: &str, threads: usize, variant: &str, value: f64, unit: &str) {
    println!("{test}\t{threads}\t{variant}\t{value:.3}\t{unit}");
}
