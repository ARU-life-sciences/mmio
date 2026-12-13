//! BGZF output, the `bgzf` feature: gzip in independent blocks of at most 64 KiB, which any gzip
//! reader can read and htslib can index (`.gzi`, `samtools faidx`, tabix). The one compressed
//! writer for the mm* tools, moved here from mmft 0.7.1 (`mmft::io::bgzf::ParWriter`) after the
//! benchmark in `bench/bgzf/` (it was 1.5-2x faster than mmst's writer at level 6, for the same
//! size). Blocks are compressed with libdeflate.
//!
//! - [`ParWriter`]: a [`Write`] that compresses on worker threads and writes the blocks in
//!   order. The output is the same at any number of threads.
//! - [`Compressor`] and [`compress`]: blocks in memory, for tools that run their own parallel
//!   pipeline (mmst compresses each CRAM container's text where it decodes it) or pack whole
//!   records into blocks (BAM).
//!
//! Levels are libdeflate's: 0 (stored) to 12; 6 is the default, and higher values mean 12.
//!
//! ```
//! use std::io::Write;
//! # fn main() -> std::io::Result<()> {
//! # let dir = std::env::temp_dir().join(format!("mmio-doc-bgzf-{}", std::process::id()));
//! # std::fs::create_dir_all(&dir)?;
//! # let path = dir.join("out.fa.gz");
//! let mut w = mmio::bgzf::ParWriter::new(std::fs::File::create(&path)?, 4, 6);
//! w.write_all(b">chr1\nACGT\n")?;
//! w.finish()?;                 // the last block and the EOF marker; reports write errors
//!
//! // the same bytes, in memory
//! let mut gz = Vec::new();
//! mmio::bgzf::compress(b">chr1\nACGT\n", 6, &mut gz);
//! gz.extend_from_slice(&mmio::bgzf::EOF);
//! assert_eq!(std::fs::read(&path)?, gz);
//! # std::fs::remove_dir_all(&dir)?;
//! # Ok(()) }
//! ```

use libdeflater::{CompressionLvl, Compressor as Deflater};
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::io::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, sync_channel};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{self, JoinHandle};

/// Most uncompressed bytes in one block (as htslib: room for incompressible data).
pub const BLOCK_DATA: usize = 0xff00;

/// The highest level (libdeflate's).
pub const MAX_LEVEL: u32 = 12;

/// The default level.
pub const DEFAULT_LEVEL: u32 = 6;

/// The empty block that ends a BGZF file. Without it, htslib warns that the file may be
/// truncated.
pub const EOF: [u8; 28] = [
    0x1f, 0x8b, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x06, 0x00, 0x42, 0x43, 0x02, 0x00,
    0x1b, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

/// gzip header of a block: FEXTRA with the 6-byte BC subfield; BSIZE (bytes 16-17) is filled in.
const HEADER: [u8; 16] = [
    0x1f, 0x8b, 8, 4, 0, 0, 0, 0, 0, 0xff, 6, 0, b'B', b'C', 2, 0,
];

/// Blocks per job handed to a worker (2 MiB, as mmft).
const BLOCKS_PER_JOB: usize = 32;
const JOB: usize = BLOCK_DATA * BLOCKS_PER_JOB;

/// A block compressor at one level. It keeps libdeflate's tables between calls, so make one per
/// thread and reuse it.
pub struct Compressor {
    deflater: Deflater,
    level: u32,
}

impl std::fmt::Debug for Compressor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Compressor")
            .field("level", &self.level)
            .finish_non_exhaustive()
    }
}

impl Compressor {
    /// A compressor at `level` (0-12; higher values mean 12).
    pub fn new(level: u32) -> Self {
        let level = level.min(MAX_LEVEL);
        let lvl = CompressionLvl::new(level as i32).expect("levels 0 to 12 are valid");
        Compressor {
            deflater: Deflater::new(lvl),
            level,
        }
    }

    /// The level, after clamping.
    pub fn level(&self) -> u32 {
        self.level
    }

    /// Appends `data` to `out` as one BGZF block.
    ///
    /// # Panics
    ///
    /// If `data` is longer than [`BLOCK_DATA`].
    pub fn block(&mut self, data: &[u8], out: &mut Vec<u8>) {
        assert!(
            data.len() <= BLOCK_DATA,
            "a BGZF block holds at most {BLOCK_DATA} bytes, not {}",
            data.len()
        );
        let start = out.len();
        let bound = self.deflater.deflate_compress_bound(data.len());
        out.resize(start + 18 + bound, 0);
        let n = self
            .deflater
            .deflate_compress(data, &mut out[start + 18..])
            .expect("the compress bound always fits");
        out.truncate(start + 18 + n);
        out.extend_from_slice(&libdeflater::crc32(data).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        // libdeflate stores what doesn't compress, so a full block stays under 64 KiB
        let bsize = u16::try_from(out.len() - start - 1).expect("a BGZF block fits in 64 KiB");
        out[start..start + 16].copy_from_slice(&HEADER);
        out[start + 16..start + 18].copy_from_slice(&bsize.to_le_bytes());
    }

    /// Appends `data` to `out` as BGZF blocks of [`BLOCK_DATA`] bytes (the last one shorter).
    /// Nothing for empty `data`; the file still needs [`EOF`] at its end.
    pub fn compress(&mut self, data: &[u8], out: &mut Vec<u8>) {
        for chunk in data.chunks(BLOCK_DATA) {
            self.block(chunk, out);
        }
    }
}

/// [`Compressor::compress`] with a compressor kept per thread (made again if `level` changes).
pub fn compress(data: &[u8], level: u32, out: &mut Vec<u8>) {
    thread_local! {
        static C: RefCell<Option<Compressor>> = const { RefCell::new(None) };
    }
    C.with(|c| {
        let mut c = c.borrow_mut();
        let level = level.min(MAX_LEVEL);
        if c.as_ref().is_none_or(|c| c.level != level) {
            *c = Some(Compressor::new(level));
        }
        c.as_mut().expect("made above").compress(data, out);
    })
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The jobs queue between the caller's thread and the workers: bounded, and any idle worker
/// takes the next job. (A channel receiver shared behind a `Mutex` lets only the worker holding
/// the lock take a job, so on a busy node one descheduled worker could hold up all the others.)
struct Jobs {
    q: Mutex<JobsState>,
    /// a job was queued, or the queue closed
    ready: Condvar,
    /// a job was taken, or a worker quit
    room: Condvar,
}

struct JobsState {
    jobs: VecDeque<(u64, Vec<u8>)>,
    cap: usize,
    closed: bool,
    workers: usize,
}

impl Jobs {
    fn new(cap: usize, workers: usize) -> Self {
        let q = JobsState {
            jobs: VecDeque::with_capacity(cap),
            cap,
            closed: false,
            workers,
        };
        Jobs {
            q: Mutex::new(q),
            ready: Condvar::new(),
            room: Condvar::new(),
        }
    }

    /// Queues a job, waiting while the queue is full; false once no worker is left.
    fn push(&self, job: (u64, Vec<u8>)) -> bool {
        let mut q = lock(&self.q);
        while q.jobs.len() >= q.cap && q.workers > 0 {
            q = self.room.wait(q).unwrap_or_else(PoisonError::into_inner);
        }
        if q.workers == 0 {
            return false;
        }
        q.jobs.push_back(job);
        drop(q);
        self.ready.notify_one();
        true
    }

    /// The next job; None once the queue is closed and empty.
    fn pop(&self) -> Option<(u64, Vec<u8>)> {
        let mut q = lock(&self.q);
        loop {
            if let Some(job) = q.jobs.pop_front() {
                drop(q);
                self.room.notify_one();
                return Some(job);
            }
            if q.closed {
                return None;
            }
            q = self.ready.wait(q).unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn close(&self) {
        lock(&self.q).closed = true;
        self.ready.notify_all();
    }
}

/// Counts a worker out of the queue when it ends, even by a panic, so `push` never waits for a
/// worker that is gone.
struct WorkerExit(Arc<Jobs>);

impl Drop for WorkerExit {
    fn drop(&mut self) {
        lock(&self.0.q).workers -= 1;
        self.0.room.notify_all();
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Open,
    Finished,
    Failed,
}

/// A parallel BGZF compressor: bytes written are cut into [`BLOCK_DATA`]-byte blocks,
/// compressed on worker threads in jobs of 32 blocks, and written to the inner writer in order
/// by a writer thread. Every block is full but the last, so the output does not depend on the
/// number of threads or on how the data was split into `write` calls.
///
/// Call [`ParWriter::finish`] at the end: it writes the last block and the EOF marker, waits,
/// and reports any write error. Dropping a `ParWriter` without it still writes everything
/// (ignoring errors) but leaves out the EOF marker, so htslib reports the file as possibly
/// truncated: an unfinished file doesn't pass for a complete one.
///
/// `flush` does nothing: a flush in mid-block would put a short block in the file and make the
/// output depend on when the caller flushed (a `LineWriter` flushes at every newline). Data
/// reaches the inner writer as its jobs complete.
pub struct ParWriter {
    buf: Vec<u8>,
    seq: u64,
    jobs: Arc<Jobs>,
    /// emptied job buffers, back from the workers, so steady state allocates nothing
    spare: Receiver<Vec<u8>>,
    writer: Option<JoinHandle<io::Result<()>>>,
    workers: Vec<JoinHandle<()>>,
    /// 0 while open; jobs sent + 1 once `finish` sent the last, for the writer's check
    finished: Arc<AtomicU64>,
    state: State,
}

impl std::fmt::Debug for ParWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParWriter")
            .field("threads", &self.workers.len())
            .field("jobs_sent", &self.seq)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

impl ParWriter {
    /// Compresses into `inner` on `threads` worker threads (0 for [`crate::default_threads`])
    /// at `level` (0-12; higher values mean 12). A writer thread owns `inner`, which needs no
    /// buffering of its own: it gets one `write_all` per 2 MiB of input.
    pub fn new(inner: impl Write + Send + 'static, threads: usize, level: u32) -> Self {
        let threads = if threads == 0 {
            crate::default_threads()
        } else {
            threads
        };
        let level = level.min(MAX_LEVEL);
        let jobs = Arc::new(Jobs::new(threads * 2, threads));
        let (done_tx, done_rx) = sync_channel::<(u64, Vec<u8>)>(threads * 4);
        // Buffers are recycled both ways: input buffers back to the caller's thread, output
        // buffers back to the workers. A fresh 2 MiB buffer per job costs the one thread that
        // feeds every worker a page fault per 4 KiB.
        let (spare_tx, spare_rx) = sync_channel::<Vec<u8>>(threads * 4);
        let pool: Arc<Mutex<Vec<Vec<u8>>>> = Arc::default();
        let pool_cap = threads * 6;
        let mut workers = Vec::with_capacity(threads);
        for _ in 0..threads {
            let (jobs, done_tx, spare_tx, pool) = (
                Arc::clone(&jobs),
                done_tx.clone(),
                spare_tx.clone(),
                Arc::clone(&pool),
            );
            workers.push(thread::spawn(move || {
                let _exit = WorkerExit(Arc::clone(&jobs));
                let mut c = Compressor::new(level);
                while let Some((seq, mut raw)) = jobs.pop() {
                    let mut out = lock(&pool)
                        .pop()
                        .unwrap_or_else(|| Vec::with_capacity(raw.len() / 2 + 1024));
                    c.compress(&raw, &mut out);
                    raw.clear();
                    let _ = spare_tx.try_send(raw);
                    if done_tx.send((seq, out)).is_err() {
                        break;
                    }
                }
            }));
        }
        drop(done_tx);
        let finished = Arc::new(AtomicU64::new(0));
        let total = Arc::clone(&finished);
        let writer = thread::spawn(move || -> io::Result<()> {
            let mut inner = inner;
            let mut pending = BTreeMap::new();
            let mut next = 0u64;
            while let Ok((seq, out)) = done_rx.recv() {
                pending.insert(seq, out);
                while let Some(mut out) = pending.remove(&next) {
                    inner.write_all(&out)?;
                    next += 1;
                    out.clear();
                    let mut p = lock(&pool);
                    if p.len() < pool_cap {
                        p.push(out);
                    }
                }
            }
            match total.load(Ordering::Acquire) {
                0 => {}
                t if t - 1 == next => inner.write_all(&EOF)?,
                t => {
                    // a worker died with a job: never end a file with a gap as if complete
                    return Err(io::Error::other(format!(
                        "BGZF output incomplete: {next} of {} jobs written",
                        t - 1
                    )));
                }
            }
            inner.flush()
        });
        ParWriter {
            buf: Vec::with_capacity(JOB),
            seq: 0,
            jobs,
            spare: spare_rx,
            writer: Some(writer),
            workers,
            finished,
            state: State::Open,
        }
    }

    /// Writes the last block and the EOF marker, waits until everything is written, and reports
    /// the first error (a failed write, or a thread that died). Calling it again returns the
    /// same outcome: `Ok` after a success, an error after a failure.
    pub fn finish(&mut self) -> io::Result<()> {
        match self.state {
            State::Finished => Ok(()),
            State::Failed => Err(closed()),
            State::Open => {
                let r = self.close(true);
                self.state = if r.is_ok() {
                    State::Finished
                } else {
                    State::Failed
                };
                r
            }
        }
    }

    fn send(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let fresh = self
            .spare
            .try_recv()
            .unwrap_or_else(|_| Vec::with_capacity(JOB));
        let raw = std::mem::replace(&mut self.buf, fresh);
        if !self.jobs.push((self.seq, raw)) {
            return Err(self.fail());
        }
        self.seq += 1;
        Ok(())
    }

    /// The pipeline stopped (the writer thread failed, so the workers quit): shut it down and
    /// return the writer's error.
    fn fail(&mut self) -> io::Error {
        self.state = State::Failed;
        self.jobs.close();
        for w in self.workers.drain(..) {
            let _ = w.join();
        }
        match self.writer.take().map(JoinHandle::join) {
            Some(Ok(Err(e))) => e,
            Some(Err(_)) => io::Error::other("BGZF writer thread panicked"),
            _ => io::Error::other("BGZF writer stopped"),
        }
    }

    /// Sends the last job, closes the pipeline and waits; `complete` ends the file with EOF.
    fn close(&mut self, complete: bool) -> io::Result<()> {
        self.send()?;
        if complete {
            self.finished.store(self.seq + 1, Ordering::Release);
        }
        self.jobs.close();
        let mut died = false;
        for w in self.workers.drain(..) {
            died |= w.join().is_err();
        }
        let r = match self.writer.take() {
            Some(w) => w
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("BGZF writer thread panicked"))),
            None => Ok(()),
        };
        r?;
        if died {
            return Err(io::Error::other("a BGZF compression thread panicked"));
        }
        Ok(())
    }
}

fn closed() -> io::Error {
    io::Error::other("the BGZF writer is closed (finished, or stopped by an earlier error)")
}

impl Drop for ParWriter {
    fn drop(&mut self) {
        // not finished (and not failed): write the rest, without the EOF block
        if self.state == State::Open {
            let _ = self.close(false);
        }
    }
}

impl Write for ParWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.state != State::Open {
            return Err(closed());
        }
        let n = data.len().min(JOB - self.buf.len());
        self.buf.extend_from_slice(&data[..n]);
        if self.buf.len() == JOB {
            self.send()?;
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
