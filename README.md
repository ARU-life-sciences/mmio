# mmio

mmio (the crate `mm-io`) is a Rust library with the shared output conventions of the mm* genomics
tools (mmft, mmst, mmkt, mmbt, mmhm, mmom, ...). It writes a provenance line into each output
file: the tool, version, git commit, command line and input fingerprints, as one line of JSON. It
also holds the tools' one BGZF writer, which compresses on worker threads, and their run log on
stderr.

## Install

```toml
[dependencies]
mm-io = "0.2"                     # code says mmio::
# with the BGZF writer and the log flags:
# mm-io = { version = "0.2", features = ["bgzf", "clap"] }

[build-dependencies]
mm-io = "0.2"                     # build.rs adds the git commit
```

On crates.io the package is [`mm-io`](https://crates.io/crates/mm-io) (`mmio` there is an
unrelated crate); the library is `mmio`. Both features are off by default: `bgzf` (the BGZF
writer; libdeflate, built from C) and `clap` (the shared `-v`/`-q`/`--log` flags). Building needs
Rust 1.88 or later. Tested on Linux x86_64 and macOS (Apple silicon and Intel); compiles on Windows.

## Usage

```rust
// the run log on stderr: the start line now
let run = mmio::log::init(mmio::log::config!().command("count").level(cli.log.level())
    .log_file(cli.log.file()).threads(threads).inputs(&paths))?;
mmio::log::step!("counting k-mers");
let p = mmio::log::progress("counting", Some(total), mmio::log::Unit::Bytes);
let reader = p.reader(std::fs::File::open(path)?);   // or p.add(n) per chunk, from any thread
p.finish();

// provenance: one line of JSON at the top of each output file
let prov = mmio::provenance!()
    .args(std::env::args_os().skip(1))
    .off(cli.no_provenance)                          // the tool's --no-provenance
    .input(&cli.input);
if prov.wanted(cli.output.as_deref()) {              // on, and the output is a file
    prov.write_table(&mut out)?;                     // "#mm {...}\n"
}

// BGZF output (feature "bgzf"): the same bytes at any thread count
let mut w = mmio::bgzf::ParWriter::new(std::fs::File::create("out.fa.gz")?, threads, 6);
w.write_all(b">chr1\nACGT\n")?;
w.finish()?;   // the last block and the EOF marker; reports write errors

// dropping `run` prints the summary; run.fail(err) prints it, then the error, and exits 1
```

```rust
// build.rs (mm-io as a build-dependency too): adds the git commit
fn main() { mmio::build::emit_git(); }
```

| Item | What it is for |
|---|---|
| `mmio::provenance!()` | the record for the calling tool; `wanted` says whether to write it, then `write_table`, `vcf_line`, `sam_pg_lines` or `sam_co_line` |
| `mmio::is_record_line` | for readers: whether a line is a record |
| `mmio::log` | `init`, `step!`, `detail!`, `debug!`, `warn!`, `progress` (from any thread), `fmt` (number formats) |
| `LogArgs`, `LongLogArgs` | the shared `-v`, `-q` and `--log FILE` flags (feature `clap`); `LongLogArgs` has only the long forms |
| `mmio::bgzf` | `ParWriter`, and `Compressor`, `compress` and `EOF` for blocks in memory (feature `bgzf`) |
| `mmio::default_threads` | threads when `-j` is 0 or not given: the job's cores under LSF, else the cores, at most 8 |

Library code may log details and progress, which print nothing until the program calls `init`.
After `init`, send every error to `run.fail`: the guard can't see an `Err` returned from `main`.
API docs: [docs.rs/mm-io](https://docs.rs/mm-io).

## Output

**The provenance record** is the first line of each output file. It goes into files (`-o FILE`,
or stdout redirected to an empty file), never into a pipe or the terminal. It is deterministic,
so reruns stay byte-identical: there is no date, host or thread count. `--no-provenance` or `MM_NO_PROVENANCE=1` turns it off.

| Output | Form |
|---|---|
| TSV, BED, bedGraph and other tables | first line `#mm {json}` |
| GFF3 | `#mm {json}` after `##gff-version 3` |
| VCF | `##mm={json}` among the meta lines |
| SAM header | `@PG` line(s), chained with `PP:` as samtools chains them, then `@CO\tmm {json}` |
| FASTA, FASTQ, binary files | nothing: these formats have no comment syntax |

From `cargo run --example demo -- -o out.tsv peaks.bed`:

```
#mm {"tool":"mm-io","version":"0.2.1","cmd":["-o","out.tsv","peaks.bed"],"inputs":[{"path":"peaks.bed","abs":"/data/run1/peaks.bed","size":10,"fp":"xxh3:7d8de31ff13b8380"}]}
```

`tool` and `version` are the calling crate's; `git` is its commit (`-dirty` if the work tree
differs), absent without `emit_git`. `cmd` is the arguments as a JSON array. Each input has its
`path` as given, `abs` when that differs, `size`, and `fp`. `fp` is xxh3-64 over the size, the
first MiB and the last MiB, or `xxh3full:` over the whole file with `.full(true)`. An optional
`schema` gives column names and types.

**BGZF** is gzip in independent blocks, which any gzip reader can read and htslib can index
(`.gzi`, `samtools faidx`, tabix). Every block holds 0xff00 bytes but the last. Levels are
libdeflate's, 0 to 12, and 6 is the default. The output is the same for any thread count, write
size or flush, and byte-identical to mmft 0.7.1's. `finish()` writes the EOF marker.

**The run log** goes to stderr; stdout stays data. Every mm* tool prints a start line, steps
with the elapsed time, progress, warnings, and a summary with CPU time and peak memory (the
number to size a job's memory request from).

```
mmkt 0.3.1 count · started 2026-12-13 14:02:11 UTC · 16 threads · reads.fq.gz (12.4 GB)
mmkt [0:00:00] counting k-mers
mmkt [0:01:30] counting  38% · 4.7 of 12.4 GB · 52 MB/s · about 2m30s left
mmkt done in 5m10s · CPU 1h02m (12.0 cores) · peak memory 8.4 GB
```

`-q`, `-v`, `-vv` or `MM_LOG` set the level; a flag wins. Under `-q` a failed run still prints
its summary before the error. `--log FILE` writes everything, with clock times, after the
provenance record. On a terminal the progress line is redrawn in place; in a file or pipe (an
LSF `.err`) it is a new line every 30 s. A tool that writes data to stdout says so with
`.data_to_stdout(..)`, and then shows no progress when its data is on the same terminal.

## Performance

The BGZF writer against mmft 0.7.1's, from which it was moved. Median wall seconds of 3 runs,
FASTA / FASTQ, on a shared 16-core node (AMD EPYC 7713).

| Level, threads | mm-io 0.2 | mmft 0.7.1 | mm-io peak memory |
|---|---|---|---|
| 1, 1 | 7.18 / 9.00 | 6.26 / 10.06 | 15 / 14 MB |
| 1, 8 | 1.31 / 2.14 | 1.65 / 2.85 | 75 / 40 MB |
| 1, 16 | 1.53 / 2.20 | 1.42 / 2.43 | 50 / 34 MB |
| 6, 1 | 32.14 / 30.49 | 26.03 / 29.87 | 15 / 14 MB |
| 6, 8 | 4.58 / 5.09 | 4.13 / 5.08 | 69 / 66 MB |
| 6, 16 | 2.94 / 3.32 | 2.94 / 3.43 | 153 / 134 MB |

The FASTA is the first two chromosomes of *Adonis annua* hap1 (GCA_964200825.2, 1.09 GB); the
FASTQ is 5.5 M Hi-C reads of the same species (1.92 GB). Repeats varied by up to 27%, so
differences under about 15% are noise. In another run, htslib's bgzip 1.20 at level 6 took 6.8 s
on the FASTA at 16 threads, against 2.6 s for mmft's writer, for a file 2% smaller. Scripts and
all results: [`bench/bgzf/`](bench/bgzf/README.md).

**Correctness.** The BGZF output was byte-identical to mmft 0.7.1's for both inputs, levels and
every thread count; gzip read it back, and htslib 1.20 and samtools indexed and read it. The
record's `@PG` lines chain as samtools 1.20's do (17 headers), and bedtools, tabix, UCSC,
bcftools, gffread and DuckDB read files carrying the record ([`dev/`](dev/README.md)). The tests
are in [`docs/testing.md`](docs/testing.md).

## Limitations

- pandas `read_csv(sep="\t")` takes the `#mm` line as the header: use `comment="#"` or
  `skiprows=1`.
- GenomeScope 2.1 fails on a histogram with the record, so `mmkt hist` leaves it out.
- The record never goes mid-file: `tool >> all.tsv` onto a non-empty file gets none.
- BGZF only: no plain gzip, zstd, `.gzi` or readers (mmft has them).
- A `ParWriter` dropped without `finish()` writes no EOF marker; htslib calls the file possibly
  truncated.
- Run log times are UTC only.
- On Windows the summary has wall time only, and there is no colour.
- Under `panic = "abort"` a panic ends the run with no summary.

## More

| Variable | Effect |
|---|---|
| `MM_NO_PROVENANCE` | any value but empty or `0`: no record |
| `MM_LOG` | `quiet`, `normal`, `verbose` or `debug` when no `-v`/`-q` is given |
| `MM_PROGRESS` | `never` turns progress off on stderr (the `--log` file keeps it) |
| `MM_PROGRESS_EVERY` | seconds between progress lines in a file or pipe (default 30) |
| `NO_COLOR` | no colour on the terminal |
| `COLUMNS` | the terminal width for the redrawn progress line (default 80) |

- [`docs/CONVENTIONS.md`](docs/CONVENTIONS.md): the formats, their reasons, and the API, as the
  full rules each tool follows, with the shared command-line conventions.
- `examples/demo.rs` writes the record in each form; `cargo run --example log_demo` shows every
  run log line.

## Citation and related tools

There is no paper: cite the repository and the version used.

- The mm* tools that use it: [mmft](https://crates.io/crates/mmft), [mmst](https://crates.io/crates/mmst),
  [mmkt](https://crates.io/crates/mmkt), [mmbt](https://crates.io/crates/mmbt),
  [mmhm](https://crates.io/crates/mmhm), [mmom](https://crates.io/crates/mmom) and
  [cdet](https://crates.io/crates/cdet).
- [libdeflate](https://github.com/ebiggers/libdeflate) compresses the BGZF blocks.
- [htslib](https://github.com/samtools/htslib): BGZF is defined in the
  [SAM/BAM specification](https://samtools.github.io/hts-specs/SAMv1.pdf); the `@PG` lines chain
  as [samtools](https://github.com/samtools/samtools) chains them.
- [xxHash](https://github.com/Cyan4973/xxHash): the xxh3 input fingerprints.

## Licence

MIT ([`LICENSE`](LICENSE)). The `bgzf` feature builds libdeflate (MIT) from C.
