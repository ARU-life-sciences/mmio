//! Input fingerprints.
//!
//! Quick (the default): xxh3-64 over the size as a little-endian u64, then the first 1 MiB, then
//! the last 1 MiB not already read. At most 2 MiB is read, however big the file, and a changed or
//! truncated file almost always gives a different value.
//!
//! Full (`--provenance-full`): xxh3-64 of the whole file, the same value as `xxhsum -H3`.

use std::fs::File;
use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
use std::path::Path;
use xxhash_rust::xxh3::Xxh3;

/// How much of each end the quick fingerprint reads.
pub(crate) const PART: u64 = 1 << 20;

/// `(size, "xxh3:…")` or `(size, "xxh3full:…")` for a regular file; `None` for anything else
/// (stdin, a FIFO, a directory, a missing or unreadable file). A FIFO is never opened, because
/// opening one blocks and reading it would take the tool's input.
pub(crate) fn of_path(path: &Path, full: bool) -> Option<(u64, String)> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mut f = File::open(path).ok()?;
    let size = f.metadata().ok()?.len();
    let r = if full {
        full_hash(&mut f)
    } else {
        quick(&mut f, size)
    };
    let h = r.ok()?;
    Some((
        size,
        format!("{}:{h:016x}", if full { "xxh3full" } else { "xxh3" }),
    ))
}

/// The quick hash of a seekable source of `size` bytes.
pub(crate) fn quick<R: Read + Seek>(r: &mut R, size: u64) -> io::Result<u64> {
    let mut h = Xxh3::new();
    h.update(&size.to_le_bytes());
    let mut buf = vec![0u8; size.min(PART) as usize];
    r.read_exact(&mut buf)?;
    h.update(&buf);
    if size > PART {
        let start = (size - PART).max(PART);
        r.seek(SeekFrom::Start(start))?;
        buf.resize((size - start) as usize, 0);
        r.read_exact(&mut buf)?;
        h.update(&buf);
    }
    Ok(h.digest())
}

/// xxh3-64 of everything `r` yields.
pub(crate) fn full_hash<R: Read>(r: &mut R) -> io::Result<u64> {
    let mut h = Xxh3::new();
    let mut buf = vec![0u8; PART as usize];
    loop {
        match r.read(&mut buf) {
            Ok(0) => return Ok(h.digest()),
            Ok(n) => h.update(&buf[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use xxhash_rust::xxh3::xxh3_64;

    /// Seeded xorshift bytes, so failures reproduce.
    fn bytes(n: usize, seed: u64) -> Vec<u8> {
        let mut x = seed | 1;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect()
    }

    /// The definition written out naively: one-shot xxh3 of size ++ head ++ tail.
    fn naive(data: &[u8]) -> u64 {
        let n = data.len();
        let p = PART as usize;
        let mut v = (n as u64).to_le_bytes().to_vec();
        v.extend_from_slice(&data[..n.min(p)]);
        if n > p {
            v.extend_from_slice(&data[(n - p).max(p)..]);
        }
        xxh3_64(&v)
    }

    #[test]
    fn quick_matches_the_definition_at_every_boundary() {
        let p = PART as usize;
        for (i, n) in [
            0,
            1,
            7,
            p - 1,
            p,
            p + 1,
            2 * p - 1,
            2 * p,
            2 * p + 1,
            3 * p + 12345,
        ]
        .into_iter()
        .enumerate()
        {
            let d = bytes(n, 42 + i as u64);
            let got = quick(&mut Cursor::new(&d), n as u64).unwrap();
            assert_eq!(got, naive(&d), "size {n}");
        }
    }

    #[test]
    fn quick_sees_ends_and_size_but_not_the_middle() {
        let n = 3 * PART as usize;
        let d = bytes(n, 7);
        let q = |d: &[u8]| quick(&mut Cursor::new(d), d.len() as u64).unwrap();
        let base = q(&d);
        let mut first = d.clone();
        first[0] ^= 1;
        let mut last = d.clone();
        last[n - 1] ^= 1;
        let mut mid = d.clone();
        mid[n / 2] ^= 1;
        assert_ne!(q(&first), base);
        assert_ne!(q(&last), base);
        assert_eq!(q(&mid), base, "the middle is not read, by design");
        assert_ne!(q(&d[..n - 1]), base, "truncation changes it");
        // The full hash does see the middle.
        assert_ne!(
            full_hash(&mut Cursor::new(&mid)).unwrap(),
            full_hash(&mut Cursor::new(&d)).unwrap()
        );
    }

    #[test]
    fn full_is_plain_xxh3_of_the_content() {
        for n in [0, 5, PART as usize, 2 * PART as usize + 3] {
            let d = bytes(n, 99);
            assert_eq!(
                full_hash(&mut Cursor::new(&d)).unwrap(),
                xxh3_64(&d),
                "size {n}"
            );
        }
    }

    #[test]
    fn short_read_is_an_error_not_a_wrong_value() {
        // The size says 10 bytes but only 4 exist (a file truncated while we look at it).
        assert!(quick(&mut Cursor::new(b"abcd"), 10).is_err());
    }
}
