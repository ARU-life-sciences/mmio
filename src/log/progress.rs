//! Progress handles and the counting reader.

use super::Unit;
use super::logger::Logger;
use std::io::{self, IoSliceMut, Read};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// What one progress handle counts. The count is one atomic, added to with `Relaxed` ordering:
/// the ticker only needs a recent value, not a synchronised one.
pub(crate) struct Bar {
    pub(crate) label: String,
    pub(crate) total: Option<u64>,
    pub(crate) unit: Unit,
    /// When it started, on the logger's clock.
    pub(crate) start: Duration,
    done: AtomicU64,
}

impl Bar {
    pub(crate) fn new(label: String, total: Option<u64>, unit: Unit, start: Duration) -> Self {
        Bar {
            label,
            total,
            unit,
            start,
            done: AtomicU64::new(0),
        }
    }

    pub(crate) fn done(&self) -> u64 {
        self.done.load(Ordering::Relaxed)
    }

    fn add(&self, n: u64) {
        self.done.fetch_add(n, Ordering::Relaxed);
    }
}

/// A progress handle, from [`progress`](super::progress). Add to it from any thread with
/// [`add`](Self::add) (once per chunk of work, not per record), or count the bytes read through
/// [`reader`](Self::reader). Clones share the count. [`finish`](Self::finish) ends it; a handle
/// dropped without `finish` just stops being shown.
///
/// Before [`init`](super::init), or when nothing would show it (`-q` without `--log`,
/// `MM_PROGRESS=never`), it still counts but prints nothing.
#[must_use = "a progress handle shows nothing unless it is added to"]
#[derive(Clone)]
pub struct Progress {
    bar: Arc<Bar>,
    log: Option<&'static Logger>,
}

impl Progress {
    pub(crate) fn new(bar: Arc<Bar>, log: Option<&'static Logger>) -> Self {
        Progress { bar, log }
    }

    /// Add `n` (bytes, or items for a [`Unit::Count`]). One relaxed atomic add: cheap, but call
    /// it per chunk, not per record.
    #[inline]
    pub fn add(&self, n: u64) {
        self.bar.add(n);
    }

    /// The count so far.
    pub fn done(&self) -> u64 {
        self.bar.done()
    }

    /// Wrap `inner` so that the bytes read through it are added to this handle. For compressed
    /// input, wrap the `File` *before* the decoder, so the count is of compressed bytes, which
    /// is what the file's size (the total) measures:
    ///
    /// ```no_run
    /// # use std::io::{BufReader, Read};
    /// # fn main() -> std::io::Result<()> {
    /// use mmio::log::{progress, Unit};
    /// let path = "reads.fq.gz";
    /// let p = progress("reading", Some(std::fs::metadata(path)?.len()), Unit::Bytes);
    /// let counted = BufReader::new(p.reader(std::fs::File::open(path)?));
    /// // let mut fq = GzDecoder::new(counted); ...
    /// # drop(counted);
    /// p.finish();
    /// # Ok(()) }
    /// ```
    pub fn reader<R: Read>(&self, inner: R) -> CountingReader<R> {
        CountingReader {
            inner,
            bar: Arc::clone(&self.bar),
        }
    }

    /// End it: the progress line goes, and at the verbose level (and in the run log file) a
    /// line says `LABEL done: 12.4 GB in 3m10s (65 MB/s)`.
    pub fn finish(self) {
        if let Some(log) = self.log {
            log.finish_bar(&self.bar);
        }
    }
}

impl std::fmt::Debug for Progress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Progress")
            .field("label", &self.bar.label)
            .field("done", &self.bar.done())
            .field("total", &self.bar.total)
            .finish()
    }
}

/// A reader that adds the bytes read through it to a [`Progress`]; from
/// [`Progress::reader`]. One atomic add per `read` call.
pub struct CountingReader<R> {
    inner: R,
    bar: Arc<Bar>,
}

impl<R> CountingReader<R> {
    /// The wrapped reader.
    pub fn get_ref(&self) -> &R {
        &self.inner
    }

    /// The wrapped reader, mutably (bytes read from it directly are not counted).
    pub fn get_mut(&mut self) -> &mut R {
        &mut self.inner
    }

    /// Unwrap it.
    pub fn into_inner(self) -> R {
        self.inner
    }
}

impl<R: Read> Read for CountingReader<R> {
    #[inline]
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.bar.add(n as u64);
        Ok(n)
    }

    fn read_vectored(&mut self, bufs: &mut [IoSliceMut<'_>]) -> io::Result<usize> {
        let n = self.inner.read_vectored(bufs)?;
        self.bar.add(n as u64);
        Ok(n)
    }
}

impl<R: std::fmt::Debug> std::fmt::Debug for CountingReader<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CountingReader")
            .field("inner", &self.inner)
            .field("counted", &self.bar.done())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handle() -> Progress {
        Progress::new(
            Arc::new(Bar::new("t".into(), None, Unit::Bytes, Duration::ZERO)),
            None,
        )
    }

    #[test]
    fn reader_counts_every_byte_and_passes_them_through() {
        let data: Vec<u8> = (0..100_000u32).map(|i| (i * 7) as u8).collect();
        let p = handle();
        let mut r = p.reader(&data[..]);
        let mut out = Vec::new();
        let mut buf = [0u8; 4093];
        loop {
            let n = r.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n]);
        }
        assert_eq!(out, data);
        assert_eq!(p.done(), data.len() as u64);
        // read_to_end and vectored reads count too, and clones share the count
        let q = p.clone();
        let mut all = Vec::new();
        q.reader(&data[..]).read_to_end(&mut all).unwrap();
        let (mut a, mut b) = ([0u8; 10], [0u8; 20]);
        let n = q
            .reader(&data[..])
            .read_vectored(&mut [IoSliceMut::new(&mut a), IoSliceMut::new(&mut b)])
            .unwrap();
        assert_eq!(n, 30);
        assert_eq!(p.done(), 2 * data.len() as u64 + 30);
    }

    #[test]
    fn errors_count_nothing() {
        struct Fail;
        impl Read for Fail {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("x"))
            }
        }
        let p = handle();
        assert!(p.reader(Fail).read(&mut [0u8; 8]).is_err());
        assert_eq!(p.done(), 0);
        // without a logger, finish does nothing
        p.finish();
    }
}
