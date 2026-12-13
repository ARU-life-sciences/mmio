//! The BGZF writer (feature `bgzf`): what it writes decodes with an independent gzip reader
//! (flate2), every block is valid BGZF, and the bytes do not depend on threads or write sizes.
#![cfg(feature = "bgzf")]

use mmio::bgzf::{self, BLOCK_DATA, Compressor, EOF, ParWriter};
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex};

/// A `Write` into shared memory, so the test can read what the writer thread wrote.
#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Vec<u8>>>);

impl Write for Shared {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Shared {
    fn bytes(&self) -> Vec<u8> {
        self.0.lock().unwrap().clone()
    }
}

/// Bytes that don't compress (xorshift64). Not a multiplicative hash of the index: its bytes
/// are nearly periodic, compress well, and once hid what this file tests.
fn noise(n: usize) -> Vec<u8> {
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 32) as u8
        })
        .collect()
}

#[test]
fn noise_does_not_compress() {
    let data = noise(1_000_000);
    let mut gz = Vec::new();
    bgzf::compress(&data, 6, &mut gz);
    assert!(gz.len() > data.len(), "{} -> {}", data.len(), gz.len());
}

/// FASTQ-like text that compresses well.
fn text(n: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(n + 100);
    let mut i = 0u64;
    while v.len() < n {
        let s: String = (0..100)
            .map(|j| b"ACGT"[((i * 7 + j * 13) % 4) as usize] as char)
            .collect();
        v.extend_from_slice(format!("@read{i}\n{s}\n+\n{}\n", "F".repeat(100)).as_bytes());
        i += 1;
    }
    v.truncate(n);
    v
}

fn par(data: &[u8], threads: usize, level: u32, piece: usize) -> Vec<u8> {
    let out = Shared::default();
    let mut w = ParWriter::new(out.clone(), threads, level);
    for p in data.chunks(piece.max(1)) {
        w.write_all(p).unwrap();
    }
    w.finish().unwrap();
    drop(w);
    out.bytes()
}

fn gunzip(gz: &[u8]) -> Vec<u8> {
    let mut back = Vec::new();
    flate2::read::MultiGzDecoder::new(gz)
        .read_to_end(&mut back)
        .unwrap();
    back
}

/// Walks the blocks: each has the BGZF header, a BSIZE that ends it, a CRC-32 and size that
/// match its contents, and at most BLOCK_DATA bytes. Returns the data sizes, EOF included.
fn blocks(gz: &[u8]) -> Vec<usize> {
    let mut sizes = Vec::new();
    let mut at = 0;
    while at < gz.len() {
        let b = &gz[at..];
        assert_eq!(
            &b[..4],
            &[0x1f, 0x8b, 8, 4],
            "gzip header with FEXTRA at {at}"
        );
        assert_eq!(&b[10..16], &[6, 0, b'B', b'C', 2, 0], "BC subfield at {at}");
        let bsize = u16::from_le_bytes([b[16], b[17]]) as usize + 1;
        assert!(bsize <= 65536 && at + bsize <= gz.len(), "BSIZE at {at}");
        let block = &b[..bsize];
        let isize = u32::from_le_bytes(block[bsize - 4..].try_into().unwrap()) as usize;
        let crc = u32::from_le_bytes(block[bsize - 8..bsize - 4].try_into().unwrap());
        assert!(isize <= BLOCK_DATA, "block of {isize} bytes at {at}");
        let data = gunzip(block);
        assert_eq!(data.len(), isize, "ISIZE at {at}");
        let mut c = flate2::Crc::new();
        c.update(&data);
        assert_eq!(c.sum(), crc, "CRC at {at}");
        sizes.push(isize);
        at += bsize;
    }
    sizes
}

#[test]
fn round_trip_at_any_thread_count_and_level() {
    let data = [text(5_000_000), noise(3_000_000)].concat();
    for level in [0, 1, 6] {
        for threads in [1, 2, 3, 8, 17] {
            let gz = par(&data, threads, level, 1 << 20);
            assert_eq!(gunzip(&gz), data, "level {level}, {threads} threads");
            assert!(gz.ends_with(&EOF));
        }
    }
    // the slow levels on less data; 99 means 12
    let small = text(300_000);
    for level in [9, 12, 99] {
        assert_eq!(gunzip(&par(&small, 4, level, 4096)), small, "level {level}");
    }
    assert_eq!(par(&small, 2, 99, 4096), par(&small, 2, 12, 4096));
}

#[test]
fn same_bytes_whatever_the_threads_and_write_sizes() {
    let data = [text(3_000_000), noise(500_000), text(1_234_567)].concat();
    let reference = par(&data, 1, 6, data.len());
    for (threads, piece) in [
        (2, 1),
        (4, 7),
        (8, 65_280),
        (8, 65_281),
        (16, 3 << 20),
        (3, 999_999),
    ] {
        let piece_data: &[u8] = if piece == 1 { &data[..200_000] } else { &data };
        let got = par(piece_data, threads, 6, piece);
        let want = if piece == 1 {
            par(&data[..200_000], 1, 6, 200_000)
        } else {
            reference.clone()
        };
        assert!(got == want, "{threads} threads, writes of {piece} bytes");
    }
    // flushing mid-stream changes nothing (callers flush when they like)
    let out = Shared::default();
    let mut w = ParWriter::new(out.clone(), 4, 6);
    for p in data.chunks(999_999) {
        w.write_all(p).unwrap();
        w.flush().unwrap();
    }
    w.finish().unwrap();
    drop(w);
    assert!(
        out.bytes() == reference,
        "flushes put short blocks in the output"
    );
    // and the same as compressing it all in memory
    let mut mem = Vec::new();
    bgzf::compress(&data, 6, &mut mem);
    mem.extend_from_slice(&EOF);
    assert!(mem == reference);
}

#[test]
fn every_block_is_valid_bgzf_and_full_but_the_last() {
    let data = [noise(1_000_000), text(2_000_000)].concat();
    for level in [0, 1, 6] {
        let sizes = blocks(&par(&data, 4, level, 100_000));
        let (eof, rest) = sizes.split_last().unwrap();
        assert_eq!(*eof, 0, "ends with the EOF block");
        let (last, full) = rest.split_last().unwrap();
        assert!(full.iter().all(|&n| n == BLOCK_DATA));
        assert_eq!(full.len() * BLOCK_DATA + last, data.len());
    }
}

#[test]
fn empty_input_is_just_the_eof_block() {
    assert_eq!(par(b"", 4, 6, 1), EOF);
    let mut out = Vec::new();
    bgzf::compress(b"", 6, &mut out);
    assert!(out.is_empty());
    // and EOF is a valid empty gzip member
    assert!(gunzip(&EOF).is_empty());
    assert_eq!(blocks(&EOF), vec![0]);
}

#[test]
fn drop_without_finish_writes_the_data_but_no_eof() {
    let data = text(5_000_000);
    let out = Shared::default();
    {
        let mut w = ParWriter::new(out.clone(), 3, 1);
        w.write_all(&data).unwrap();
    }
    let gz = out.bytes();
    assert!(!gz.ends_with(&EOF));
    assert_eq!(gunzip(&gz), data);
}

/// Accepts `left` bytes, then fails every write.
struct Failing {
    left: usize,
}

impl Write for Failing {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if self.left == 0 {
            return Err(io::Error::new(
                io::ErrorKind::StorageFull,
                "disk full (test)",
            ));
        }
        let n = b.len().min(self.left);
        self.left -= n;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_write_error_is_reported_and_closes_the_writer() {
    // fails in the middle: the error comes back from a later write or from finish
    let data = noise(20_000_000);
    let mut w = ParWriter::new(Failing { left: 3_000_000 }, 4, 1);
    let mut err = None;
    for p in data.chunks(1 << 20) {
        if let Err(e) = w.write_all(p) {
            err = Some(e);
            break;
        }
    }
    let err = match err {
        Some(e) => e,
        None => w.finish().unwrap_err(),
    };
    assert_eq!(err.kind(), io::ErrorKind::StorageFull, "{err}");
    // closed now: writes and finish fail, and keep failing
    assert!(w.write_all(b"more").is_err());
    assert!(w.finish().is_err());
    assert!(w.finish().is_err());

    // fails on the EOF block itself: finish reports it
    let small = text(1000);
    let mut gz = Vec::new();
    bgzf::compress(&small, 6, &mut gz);
    let mut w = ParWriter::new(Failing { left: gz.len() }, 2, 6);
    w.write_all(&small).unwrap();
    assert_eq!(w.finish().unwrap_err().kind(), io::ErrorKind::StorageFull);
}

#[test]
fn write_after_finish_is_an_error_and_finish_twice_is_ok() {
    let out = Shared::default();
    let mut w = ParWriter::new(out.clone(), 2, 6);
    w.write_all(b"ACGT\n").unwrap();
    w.finish().unwrap();
    w.finish().unwrap();
    assert!(w.write(b"more").is_err());
    drop(w);
    assert_eq!(gunzip(&out.bytes()), b"ACGT\n");
}

#[test]
fn compressor_blocks_and_levels() {
    let data = text(200_000);
    let mut c = Compressor::new(6);
    let mut a = Vec::new();
    c.compress(&data, &mut a);
    let mut b = Vec::new();
    for chunk in data.chunks(BLOCK_DATA) {
        c.block(chunk, &mut b);
    }
    assert_eq!(a, b);
    let mut t = Vec::new();
    bgzf::compress(&data, 6, &mut t);
    assert_eq!(a, t);
    // the thread's compressor follows the level
    let mut fast = Vec::new();
    bgzf::compress(&data, 1, &mut fast);
    assert_ne!(fast, a);
    assert_eq!(gunzip(&fast), data);
    assert_eq!(Compressor::new(40).level(), 12);
    // a block of data that doesn't compress at all still fits, at every level
    let worst = noise(BLOCK_DATA);
    for level in 0..=12 {
        let mut out = Vec::new();
        Compressor::new(level).block(&worst, &mut out);
        assert!(out.len() <= 65536);
        assert_eq!(blocks(&out), vec![BLOCK_DATA], "level {level}");
    }
}

#[test]
#[should_panic(expected = "a BGZF block holds at most")]
fn a_block_over_the_limit_panics() {
    Compressor::new(6).block(&[b'A'; BLOCK_DATA + 1], &mut Vec::new());
}

#[test]
fn par_writer_is_send() {
    fn send<T: Send>(_: &T) {}
    let w = ParWriter::new(io::sink(), 1, 6);
    send(&w);
}
