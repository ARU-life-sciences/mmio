//! mmio: shared output conventions for the mm* tools (mmft, mmst, mmkt, mmat, mmbt, mmhm, ...).
//!
//! Step 1: a provenance record written into every output file, on by default. It records the
//! tool, its version and git commit, the command line, and an identity for each input, in each
//! format's own comment syntax. It is deterministic: the same inputs, version and arguments give
//! the same bytes. See `docs/CONVENTIONS.md`.
//!
//! ```no_run
//! use std::io::Write;
//! # fn main() -> std::io::Result<()> {
//! # let (input, output, no_provenance) = ("x.bed", None::<std::path::PathBuf>, false);
//! let prov = mmio::provenance!()
//!     .args(std::env::args_os().skip(1))
//!     .off(no_provenance)                 // the tool's --no-provenance flag
//!     .input(input);
//! let mut out = std::io::stdout().lock();
//! if prov.wanted(output.as_deref()) {     // on, and the output is a file (not a pipe/terminal)
//!     prov.write_table(&mut out)?;        // "#mm {...}\n"
//! }
//! writeln!(out, "chr1\t0\t10")?;
//! # Ok(()) }
//! ```
//!
//! Readers of mm* output skip the record with [`is_record_line`]. The tool's `build.rs` can add
//! the git commit with [`build::emit_git`].
//!
//! Step 2: one shared compressed-output writer, [`bgzf::ParWriter`], behind the `bgzf` feature
//! (`mm-io = { version = "0.2", features = ["bgzf"] }`), with [`default_threads`] for the
//! thread count.
//!
//! Run logging for every mm* tool (start line, steps, progress, summary) is in [`log`].

// No unsafe code except the one getrusage call for the run summary, in src/log/usage.rs (a test,
// `unsafe_only_in_usage_rs`, keeps it there). `deny` rather than `forbid` so that module can opt out.
#![deny(unsafe_code)]

#[cfg(feature = "bgzf")]
pub mod bgzf;
pub mod build;
mod fingerprint;
mod json;
pub mod log;
mod record;
mod sam;

pub use record::Provenance;

use std::path::Path;

/// The environment variable that turns provenance off: any value but empty or `0`.
pub const ENV_OFF: &str = "MM_NO_PROVENANCE";

/// A [`Provenance`] for the calling crate: its package name and version, and the git commit its
/// `build.rs` recorded with [`build::emit_git`] (none without one).
#[macro_export]
macro_rules! provenance {
    () => {
        $crate::Provenance::new(
            ::core::env!("CARGO_PKG_NAME"),
            ::core::env!("CARGO_PKG_VERSION"),
            ::core::option_env!("MMIO_GIT"),
        )
    };
}

/// Threads to use when a tool's `-j`/`--threads` is 0 or not given: `LSB_DJOB_NUMPROC` (the
/// cores LSF gave the job) when it is set, else the cores available, at most 8.
pub fn default_threads() -> usize {
    threads_from(
        std::env::var("LSB_DJOB_NUMPROC").ok().as_deref(),
        std::thread::available_parallelism().ok().map(|n| n.get()),
    )
}

fn threads_from(lsf: Option<&str>, cores: Option<usize>) -> usize {
    match lsf.and_then(|s| s.trim().parse::<usize>().ok()) {
        Some(n) => n.max(1),
        None => cores.map_or(1, |n| n.min(8)),
    }
}

/// False when `MM_NO_PROVENANCE` is set to anything but empty or `0`.
pub fn enabled() -> bool {
    std::env::var_os(ENV_OFF).is_none_or(|v| v.is_empty() || v == "0")
}

/// Whether `line` is an mm* provenance record: `#mm `, `##mm=` or `@CO\tmm `. Table readers
/// skip these (they skip all leading `#` lines, as bedtools does, but this is the precise test).
pub fn is_record_line(line: impl AsRef<[u8]>) -> bool {
    let l = line.as_ref();
    l.starts_with(b"#mm ") || l.starts_with(b"##mm=") || l.starts_with(b"@CO\tmm ")
}

/// Whether `output` (a `-o` value; `None` or `-` is stdout) is a file that the record can open:
/// - A named path counts unless it is a device or FIFO (`/dev/null`); one that doesn't exist
///   yet counts too, because the tool is about to create it, and the tool truncates it, so the
///   record is its first line.
/// - Stdout counts only when it is redirected to an **empty** regular file (`> out.tsv`). Not
///   when appending to a non-empty file (`>> all.tsv`), or after a group of commands has already
///   written to it (`{ echo '#hdr'; tool; } > f`), so the record never lands mid-file. Call this
///   before writing anything to stdout or (with `2>&1`) stderr.
pub fn is_file_output(output: Option<&Path>) -> bool {
    match output {
        Some(p) if p.as_os_str() != "-" => std::fs::metadata(p).map_or(true, |m| m.is_file()),
        _ => stdout_is_empty_file(),
    }
}

fn stdout_is_empty_file() -> bool {
    is_empty_regular(&std::io::stdout())
}

/// fstat on a duplicate of the descriptor: no libc, no unsafe.
#[cfg(unix)]
fn is_empty_regular(f: &impl std::os::fd::AsFd) -> bool {
    let dup = f.as_fd().try_clone_to_owned().map(std::fs::File::from);
    dup.and_then(|f| f.metadata())
        .is_ok_and(|m| m.is_file() && m.len() == 0)
}

/// The same on Windows, through a duplicated handle.
#[cfg(windows)]
fn is_empty_regular(f: &impl std::os::windows::io::AsHandle) -> bool {
    let dup = f.as_handle().try_clone_to_owned().map(std::fs::File::from);
    dup.and_then(|f| f.metadata())
        .is_ok_and(|m| m.is_file() && m.len() == 0)
}

#[cfg(not(any(unix, windows)))]
fn is_empty_regular<T>(_: &T) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_lines_are_recognised() {
        assert!(is_record_line("#mm {\"tool\":\"x\"}"));
        assert!(is_record_line(b"##mm={}"));
        assert!(is_record_line("@CO\tmm {}"));
        assert!(!is_record_line("#chrom\tstart"));
        assert!(!is_record_line("#mmx"));
        assert!(!is_record_line("##mm-provenance={}"));
        assert!(!is_record_line("@CO\tother"));
        assert!(!is_record_line(""));
    }

    #[cfg(unix)]
    #[test]
    fn pipes_and_devices_are_not_files() {
        let (r, w) = std::io::pipe().unwrap();
        assert!(!is_empty_regular(&r));
        assert!(!is_empty_regular(&w));
        let null = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/null")
            .unwrap();
        assert!(!is_empty_regular(&null));
        assert!(!is_file_output(Some(Path::new("/dev/null"))));
        assert!(is_file_output(Some(Path::new("/nonexistent/dir/out.tsv"))));
        assert!(is_file_output(Some(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("Cargo.toml")
                .as_path()
        )));
    }

    #[test]
    fn default_threads_from_lsf_else_cores_up_to_8() {
        assert_eq!(threads_from(Some("16"), Some(4)), 16);
        assert_eq!(threads_from(Some(" 3 "), Some(64)), 3);
        assert_eq!(threads_from(Some("0"), Some(64)), 1);
        assert_eq!(threads_from(Some("lots"), Some(64)), 8);
        assert_eq!(threads_from(None, Some(64)), 8);
        assert_eq!(threads_from(None, Some(2)), 2);
        assert_eq!(threads_from(None, None), 1);
        assert!(default_threads() >= 1);
    }
}
