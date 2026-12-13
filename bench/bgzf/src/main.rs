//! bgzf-bench WRITER LEVEL THREADS INPUT OUTPUT
//!
//! Compresses INPUT into BGZF at OUTPUT with one of the mm* family's two writers:
//!
//! - `mmft`: `mmft::io::bgzf::ParWriter`, a streaming `Write` that compresses 64 KiB blocks with
//!   libdeflate on its own worker threads (what `mmft ... -o x.gz` and the crates that use mmft's
//!   I/O write through). Fed 1 MiB at a time.
//! - `mmst`: `mmst::bgzf::compress` (flate2 with zlib-rs), driven exactly the way
//!   `mmst::par::for_each_container_with` drives it in `mmst fastq -o x.gz`: a reader thread hands
//!   out parts (here 4 MiB, about one short-read CRAM container's FASTQ text), rayon's pool of
//!   THREADS compresses whichever part is next, at most 4 x THREADS parts are in flight, and the
//!   main thread writes them back in order through a 1 MiB BufWriter, then the EOF block.
//! - `mmio`: `mmio::bgzf::ParWriter`, mmft's writer as moved into mmio (with buffers recycled),
//!   fed as `mmft` is.
//! - `ldf` and `zflate`: the same harness as `mmst`, but each 0xff00-byte block compressed as
//!   mmft's `compress_block` does it, with libdeflate (C, through libdeflater) or zflate (a
//!   pure-Rust port of libdeflate), one compressor per worker thread. Against `mmst` they compare
//!   the compressors alone; `ldf` against `mmft` compares the two threading designs.
//!
//! Timing, CPU and peak memory are measured from outside (`/usr/bin/time`, see run.sh).

use rayon::prelude::*;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufWriter, ErrorKind, Read, Write};
use std::sync::mpsc::{channel, sync_channel};

/// Read size for both writers.
const READ: usize = 1 << 20;
/// mmst compresses one container's text at a time.
const MMST_PART: usize = 4 << 20;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.len() != 5 {
        eprintln!("usage: bgzf-bench mmft|mmio|mmst|ldf|zflate LEVEL THREADS INPUT OUTPUT");
        std::process::exit(2);
    }
    let level: u32 = a[1].parse().expect("LEVEL");
    let threads: usize = a[2].parse().expect("THREADS");
    let r = match a[0].as_str() {
        "mmft" => mmft_write(level, threads, &a[3], &a[4]),
        "mmio" => mmio_write(level, threads, &a[3], &a[4]),
        "mmst" => parts_write(level, threads, &a[3], &a[4], mmst::bgzf::compress),
        "ldf" => parts_write(level, threads, &a[3], &a[4], ldf_compress),
        "zflate" => parts_write(level, threads, &a[3], &a[4], zflate_compress),
        w => {
            eprintln!("unknown writer {w}");
            std::process::exit(2);
        }
    };
    if let Err(e) = r {
        eprintln!("bgzf-bench: {e}");
        std::process::exit(1);
    }
}

/// Fills `buf` as far as the input allows; returns the bytes read (0 at the end).
fn read_full(r: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

fn mmft_write(level: u32, threads: usize, input: &str, output: &str) -> io::Result<()> {
    let mut w = mmft::io::bgzf::ParWriter::new(Box::new(File::create(output)?), threads, level as i32);
    let mut r = File::open(input)?;
    let mut buf = vec![0u8; READ];
    loop {
        let n = read_full(&mut r, &mut buf)?;
        if n == 0 {
            break;
        }
        w.write_all(&buf[..n])?;
    }
    w.finish()
}

fn mmio_write(level: u32, threads: usize, input: &str, output: &str) -> io::Result<()> {
    let mut w = mmio::bgzf::ParWriter::new(File::create(output)?, threads, level);
    let mut r = File::open(input)?;
    let mut buf = vec![0u8; READ];
    loop {
        let n = read_full(&mut r, &mut buf)?;
        if n == 0 {
            break;
        }
        w.write_all(&buf[..n])?;
    }
    w.finish()
}

/// Appends one BGZF block: header, raw deflate from `deflate` (given the bound to write into),
/// CRC-32 and size, as mmft's `compress_block`.
fn bgzf_block(data: &[u8], out: &mut Vec<u8>, bound: usize, crc: u32, deflate: impl FnOnce(&[u8], &mut [u8]) -> usize) {
    const BLOCK: usize = 0xff00;
    debug_assert!(data.len() <= BLOCK);
    let start = out.len();
    out.resize(start + 18 + bound, 0);
    let n = deflate(data, &mut out[start + 18..]);
    out.truncate(start + 18 + n);
    out[start..start + 18].copy_from_slice(&[0x1f, 0x8b, 8, 4, 0, 0, 0, 0, 0, 0xff, 6, 0, b'B', b'C', 2, 0, 0, 0]);
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    let bsize = out.len() - start - 1;
    assert!(bsize < 65536, "BGZF block overflow");
    out[start + 16..start + 18].copy_from_slice(&(bsize as u16).to_le_bytes());
}

thread_local! {
    static LDF: std::cell::RefCell<Option<libdeflater::Compressor>> = const { std::cell::RefCell::new(None) };
    static ZF: std::cell::RefCell<Option<zflate::Compressor>> = const { std::cell::RefCell::new(None) };
}

fn ldf_compress(data: &[u8], level: u32, out: &mut Vec<u8>) {
    LDF.with(|c| {
        let mut c = c.borrow_mut();
        let c = c.get_or_insert_with(|| {
            libdeflater::Compressor::new(libdeflater::CompressionLvl::new(level as i32).expect("level 0-12"))
        });
        for chunk in data.chunks(0xff00) {
            let mut crc = libdeflater::Crc::new();
            crc.update(chunk);
            let bound = c.deflate_compress_bound(chunk.len());
            bgzf_block(chunk, out, bound, crc.sum(), |d, o| c.deflate_compress(d, o).expect("deflate"));
        }
    })
}

fn zflate_compress(data: &[u8], level: u32, out: &mut Vec<u8>) {
    ZF.with(|c| {
        let mut c = c.borrow_mut();
        let c = c.get_or_insert_with(|| {
            zflate::Compressor::new(zflate::CompressionLevel::new(level as u8).expect("level 0-12"))
        });
        for chunk in data.chunks(0xff00) {
            let bound = zflate::deflate_compress_bound(chunk.len());
            bgzf_block(chunk, out, bound, zflate::crc32(0, chunk), |d, o| c.deflate_compress(d, o).expect("deflate"));
        }
    })
}

/// mmst's threading (`par::for_each_container_with`) around a part compressor `compress`.
fn parts_write(level: u32, threads: usize, input: &str, output: &str, compress: fn(&[u8], u32, &mut Vec<u8>)) -> io::Result<()> {
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build_global()
        .map_err(io::Error::other)?;
    let window = (4 * rayon::current_num_threads()).max(2);
    let mut out = BufWriter::with_capacity(1 << 20, File::create(output)?);
    let mut r = File::open(input)?;

    // As mmst::par::for_each_container_with: a permit per part in flight, handed back by the sink.
    let (permit_tx, permit_rx) = sync_channel::<()>(window);
    for _ in 0..window {
        permit_tx.send(()).expect("permits");
    }
    let (work_tx, work_rx) = sync_channel::<(usize, Vec<u8>)>(window);
    let (done_tx, done_rx) = channel::<(usize, Vec<u8>)>();
    std::thread::scope(move |sc| {
        let reader = sc.spawn(move || -> io::Result<()> {
            for i in 0.. {
                if permit_rx.recv().is_err() {
                    break;
                }
                let mut part = vec![0u8; MMST_PART];
                let n = read_full(&mut r, &mut part)?;
                if n == 0 {
                    break;
                }
                part.truncate(n);
                if work_tx.send((i, part)).is_err() {
                    break;
                }
            }
            Ok(())
        });
        sc.spawn(move || {
            work_rx.into_iter().par_bridge().for_each_with(done_tx, |tx, (i, part)| {
                let mut gz = Vec::with_capacity(part.len() / 3);
                compress(&part, level, &mut gz);
                let _ = tx.send((i, gz));
            });
        });
        let mut next = 0usize;
        let mut pending = BTreeMap::new();
        for (i, gz) in done_rx {
            pending.insert(i, gz);
            while let Some(gz) = pending.remove(&next) {
                next += 1;
                out.write_all(&gz)?;
                let _ = permit_tx.send(());
            }
        }
        reader.join().expect("reader thread")?;
        out.write_all(mmst::bgzf::EOF)?;
        out.flush()
    })
}
