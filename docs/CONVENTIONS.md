# mm* output conventions

*2026-12-08. Section 1 is agreed with the user and implemented in mmio 0.1.0: a separate crate
(published as `mm-io`, because `mmio` on crates.io is an unrelated crate; the library is still
`mmio`), the record on by default, written into files only (not pipes or the terminal). The VCF and
GFF3 forms were changed from the first draft after testing downstream readers. Section 3, the
shared BGZF writer, is implemented for 0.2.0 (2026-12-13).*

## 1. The provenance record

Every mm* tool writes one provenance record into each output file it creates, **by default**.

**Where (decided by the user 2026-12-08):** into files, meaning `-o FILE` or stdout
redirected to a regular file (`> out.tsv`, as in LSF jobs and Snakemake rules). Nothing goes into a
pipe or the terminal, so `mmft names x.fa | xargs …`, `| wc -l`, `| sort | uniq -c` and reading the
output on screen are unchanged, and a pipeline's final file still carries the record of the tool that
wrote it. mmio decides this with an `fstat` of stdout, without libc.

The record is always the first line. For stdout that means the file must also be **empty** when the
tool starts: `tool >> all.tsv` onto a non-empty file, `{ echo '#hdr'; tool; } > f`, or a log shared
with stderr that already has text in it, gets no record, rather than one in the middle of the file.
In `{ tool1; tool2; } > f` only `tool1` writes one.

### What it contains

| Field | Example | Notes |
|---|---|---|
| `tool` | `mmbt` | the calling crate's name, captured at compile time in the *tool*, not in mmio |
| `version` | `0.2.0` | the calling crate's `CARGO_PKG_VERSION` |
| `git` | `a1b2c3d4e5f6` or `a1b2c3d4e5f6-dirty` | from the tool's `build.rs`: `git rev-parse --short=12 HEAD`, `-dirty` if the work tree differs. crates.io builds take the commit from the `.cargo_vcs_info.json` that `cargo publish` packs. Absent only when built from a plain tarball |
| `cmd` | `["intersect","-a","x.bed","-b","y.bed"]` | argv after the program name, as a JSON array (no shell-quoting ambiguity) |
| `inputs` | `[{"path":"x.bed","abs":"/lustre/…/x.bed","size":1234,"fp":"xxh3:9f…"}]` | path as given; `abs` only when it differs from `path` (not canonicalised, so symlinks stay as named); stdin is `{"path":"-"}` |
| `schema` (optional) | `[["chrom","str"],["start","u64"],…]` | column names and types for tabular output, so DuckDB can convert TSV to Parquet losslessly. Types: `str`, `i64`, `u64`, `f64`, `bool` |
| `lossy` (only when true) | `true` | some argument or path was not valid UTF-8 and was written with U+FFFD in place of the bad bytes |

The input `fp` is a quick fingerprint: xxh3-64 (16 hex digits) over the size as a little-endian
u64, then the first 1 MiB, then the last 1 MiB not already read. It is cheap even for a 34 GB
CRAM that mmst reads only 4% of, and it catches changed or truncated files.
`--provenance-full` swaps it for a full-file xxh3 (`"xxh3full:…"`, the value `xxhsum -H3` gives).
It is taken when the tool adds the input, before it creates any output, so an output that
overwrites its input (`-o x.bed x.bed`) still records the input as it was read.

The JSON escapes quotes, backslashes, every control character and U+0085, U+2028 and U+2029, so
the record stays on one line for any reader.

**Deterministic by default:** there is no date, host, user or thread count. The same inputs, the
same tool version and the same arguments, run from the same directory (because of `abs`), give
the same bytes, which keeps byte-identical testing working. The file's own timestamp says when it
was made.

### How it is written, per format

| Output | Form |
|---|---|
| TSV, BED, bedGraph, tblout and other tables | first line `#mm {json}` (single line; JSON keys in the order above) |
| SAM header (and CRAM/BAM via mmst) | `@PG\tID:<tool>\tPN:<tool>\tVN:<version>\tCL:<command line>`, chained with `PP:` as samtools does; the full JSON in an `@CO\tmm {json}` line |
| GFF3 | `#mm {json}` after `##gff-version 3` (a plain comment, the same form as tables) |
| VCF | `##mm={json}` in the meta lines (unstructured; htslib drops the `##key=<{json}>` form, see below) |
| HMMER-style tables (mmhm) | `#mm {json}` above HMMER's own header and trailer |
| FASTA, FASTQ, binary indexes | nothing in the file (these formats have no comment syntax); the record goes to stderr when `-v` is given |
| Parquet (later, if ever) | key-value metadata `mm.provenance` |

No sidecar files are written, because of the team's file-count quota.

### Tested with downstream readers (2026-12-08, LSF job 398456)

Files with the record in place were read by:

| Reader | Result |
|---|---|
| bedtools 2.31 `merge`, `sort`, `intersect`, `getfasta`, `slop -g`, `makewindows -g` (BED, GFF3 and genome files) | OK |
| `tabix -p bed`, UCSC `bedToBigBed` (the record in the BED and in chrom.sizes), `bedGraphToBigWig` | OK |
| samtools 1.20 `view -b` from SAM with `@PG ID:mmst` + `@CO\tmm` | OK: kept, and samtools chains `PP:mmst` |
| bcftools 1.20 with `##mm-provenance={json}` or `##mm={json}` | OK, kept |
| bcftools 1.20 with `##mm-provenance=<{json}>` | **dropped**: `Could not parse the header line` |
| gffread 0.12.7 with `#mm` or `##mm-provenance` | OK |
| DuckDB 1.5 `read_csv` (auto) | OK: skips the line, finds the real header |
| pandas `read_csv(sep="\t")` | **breaks**: the `#mm` line becomes the header. Needs `comment="#"` (if the real header has no `#`) or `skiprows=1` |
| GenomeScope 2.1 (module `genomescope/2.1.0`) on a k-mer histogram | **breaks**: `scan() expected a real, got #mm` (reads with `read.csv`, no comment character). Tested by mmkt, 2026-12-09, LSF job 546931 |

Where a reader that a tool's output is made for breaks on the record, the tool leaves it out of
that output (and says so in its help):

- **mmkt** (from de5a86b): `mmkt hist` writes no record, because its `-A`/`-G` forms feed
  GenomeScope and GeneScope.FK; `table`, `prof`, `shared`, `windows` and `enrich` write it.
- **mmbt** 0.1.0: writes no record at all, because it promises output byte-identical to
  bedtools 2.31.1 and its main use is `mmbt sort x.bed > out.bed`, which the files-only rule
  counts as a file. It reads the record as a header line, as bedtools does. An opt-in-only mode
  (written only with an explicit `--provenance`) would let it adopt mmio later; not decided.

Unix pipelines (`| xargs`, `| wc -l`, `| sort | uniq -c`) would also see the line, which is why
it goes into files only.

**Reading mm* output in mm* tools:** table readers skip `#` lines at the top of the input, as
bedtools does, so `mmbt sort -o a.bed … && mmbt merge -i a.bed` works. mmio provides
`mmio::is_record_line()` for this.

### Turning it off

`--no-provenance`, or `MM_NO_PROVENANCE=1` in the environment, writes none of the above. Use it for
drop-in comparisons with bedtools, samtools and HMMER output. The `testing` skill's golden
`compare.py` should drop `#mm `, `##mm=` and `@CO\tmm ` lines, and `@PG` lines whose `PN` is an
mm* tool, by default, because a reference build and a new build differ in version and git.

### API (implemented 2026-12-08)

```rust
// In the tool. provenance!() captures the tool's own name and version, and MMIO_GIT from its build.rs.
let prov = mmio::provenance!()
    .args(std::env::args_os().skip(1))
    .off(cli.no_provenance)                       // --no-provenance
    .full(cli.provenance_full)                    // --provenance-full (before the inputs)
    .input(&a).input(&b)                          // or .inputs(&paths); "-" is stdin; fingerprinted now
    .schema(&[("chrom", "str"), ("start", "u64")]); // optional
// ... then create the output, and before writing anything to it:
if prov.wanted(cli.output.as_deref()) {           // on, and the output is a file (stdout: an empty one)
    prov.write_table(&mut out)?;                  // "#mm {json}\n" (tables, and GFF3 after ##gff-version 3)
}
prov.is_on()                                      // false under --no-provenance or MM_NO_PROVENANCE
prov.vcf_line()                                   // "##mm={json}\n"
prov.sam_pg_lines(&header_text)                   // "@PG\tID:mmst\tPN:mmst\tPP:…\tVN:…\tCL:…\n", chained as samtools does
prov.sam_co_line()                                // "@CO\tmm {json}\n"
prov.json()                                       // the JSON alone (e.g. for stderr with -v on FASTA output)
mmio::is_record_line(line)                        // for readers: "#mm ", "##mm=" or "@CO\tmm "
```

Fingerprints are taken as inputs are added (about 2 MiB read per input, or the whole file with
`--provenance-full`); the JSON is built once, when first used. `MM_NO_PROVENANCE` is read by
`is_on()` and `wanted()`; tools add the `--no-provenance` and `--provenance-full` flags themselves
(mmio has no clap dependency).

```toml
# the tool's Cargo.toml: the package is mm-io, the library mmio
[dependencies]
mm-io = "0.2"
[build-dependencies]
mm-io = "0.2"
```
```rust
// build.rs in the tool
fn main() { mmio::build::emit_git(); }  // sets MMIO_GIT; see the mmio::build docs for when it reruns
```

**SAM in pipes:** samtools writes its `@PG` into pipes too. Whether mmst does the same for
SAM/BAM/CRAM is for the mmst session to decide; the files-only rule was made for line-oriented
text. A tool that writes `@PG` regardless of `wanted()` must still check `prov.is_on()`, so the
opt-outs keep working.

## 2. Command-line conventions (already followed, written down)

- `-o FILE` names the output; the default is stdout. A `.gz` extension writes BGZF (indexable), and `.zst` writes zstd.
- `-j N` sets threads, defaulting to `$LSB_DJOB_NUMPROC`, else the crate's default. Output is byte-identical for any `-j`.
- Inputs are detected by content, not by name: plain, gzip, BGZF or zstd, or `-` for stdin.
- A broken pipe (`| head`) exits quietly with status 0.
- Errors name the file and line number. Exit status is 0 on success, 1 on an error, 2 on a usage error (clap's default).
- Help: `TOOL help COMMAND`, `TOOL COMMAND --help`, and `--version`.

## 3. One compressed-output writer (`mmio::bgzf`, the `bgzf` feature)

mmft and mmst each had a multi-threaded BGZF writer. They were benchmarked first (`bench/bgzf/`,
LSF jobs 546734 and 608118; 1.9 GB FASTQ and 1.09 Gb FASTA, levels 1 and 6, 1-16 threads): at
level 6, mmst's (flate2 on zlib-rs) took 1.5-2.0x the time of mmft's `ParWriter` (libdeflate) for
the same size, and zflate, a pure-Rust libdeflate, 1.1-1.6x libdeflate's CPU. In mmst itself (LSF job 199681, a 4.1 GB raw Hi-C CRAM to a pair of FASTQ.gz, 6 threads,
compressing on the decode workers) the gain was smaller: at matched output size, libdeflate level 1
(R1 3.32 GB) took about 18% less wall and CPU time than zlib-rs level 3 (3.30 GB; means of 2 runs,
13-22% between them). At the same level number libdeflate writes smaller files (5% at level 3, 38%
at level 1) and takes 10-32% longer. The decompressed FASTQ was identical (md5). The user chose mmft's
writer with libdeflate (2026-12-12). It is now `mmio::bgzf`, behind the `bgzf` feature (off by
default, so tools that only write the provenance record build no C):

```toml
mm-io = { version = "0.2", features = ["bgzf"] }
```

```rust
let mut w = mmio::bgzf::ParWriter::new(File::create(path)?, threads, level);  // threads 0: default
w.write_all(&bytes)?;
w.finish()?;                    // the last block and the EOF marker; reports write errors
```

- **Output** is the same for any number of threads and however the data is split into writes
  or flushed: every block holds 0xff00 bytes but the last. It is byte-identical to mmft 0.7.1's
  `ParWriter` at the same level, so mmft's `.gz` output does not change when it switches.
- **Levels** are libdeflate's, 0-12 (higher means 12); 6 is the default. mmst's `-l` meant
  zlib-rs levels 0-9: they give the same sizes within 0.2%, except level 1, where zlib-rs writes
  62-70% larger files than libdeflate. mmst's level-1 output shrinks when it switches.
- **Finishing:** `finish()` writes the EOF marker. A writer dropped without it still writes all
  the data but no EOF, so htslib reports the file as possibly truncated, and a writer whose
  compression thread died never writes EOF. A write error comes back from a later `write` or
  from `finish()`; writing after `finish()` is an error.
- **In memory:** `Compressor` (one per thread: it keeps libdeflate's tables), `Compressor::block`
  for one block (BAM packs whole records into blocks), and `compress(data, level, out)`, for tools
  with their own parallel pipeline (mmst compresses each CRAM container's text where it decodes
  it). End the file with `EOF`.
- **Threads:** `mmio::default_threads()` is `LSB_DJOB_NUMPROC`, else the cores, at most 8 (as mmft).
- **Changes from mmft 0.7.1:** job buffers are recycled; workers take jobs from a condition-variable
  queue (behind a mutex, one descheduled worker could stall the rest); writing after `finish()`
  returns an error instead of panicking. In the gate run (LSF job 189355) it was 9-25% faster
  than mmft's at level 1 on FASTQ and the same at level 6 within the node's noise; at level 1
  with 8-16 threads a libdeflate harness was still 10-16% faster (`bench/bgzf/README.md`).
- **Not here (yet):** plain gzip and zstd output, writing a `.gzi` alongside, and readers; they
  stay in mmft. mmft and mmst switch to `mmio::bgzf` at their next releases.

## 4. Run logging

*Agreed with the user 2026-12-13 (handover `mmio-logging.md`); implemented in `mmio::log`.*

Every mm* tool says what it is doing, which step it is on, how long it has taken, how far it
has got, and at the end what it used, in the same form. All of it goes to **stderr**; stdout
stays data. A default run prints:

```
mmkt 0.3.1 count · started 2026-12-13 14:02:11 UTC · 16 threads · reads.fq.gz (12.4 GB)
mmkt [0:00:00] counting k-mers
mmkt [0:01:30] counting  38% · 4.7 of 12.4 GB · 52 MB/s · about 2m30s left
mmkt [0:04:02] sorting 1.21 G k-mers
mmkt [0:05:10] wrote reads.ktab (3.1 GB)
mmkt done in 5m10s · CPU 1h02m (12.0 cores) · peak memory 8.4 GB
```

### Levels

| Level | How | Shows on stderr |
|---|---|---|
| quiet | `-q`, `MM_LOG=quiet` | warnings and errors only, and the summary of a run that fails |
| normal (default) | | the start line, steps with elapsed time, progress, warnings, the summary |
| verbose | `-v`, `MM_LOG=verbose` | also details: settings, per-file numbers, decisions and their reasons |
| debug | `-vv`, `MM_LOG=debug` | also timings of internals and other developer output |

`MM_LOG` lets a pipeline or an LSF job set the level once; a `-v` or `-q` on the command line
wins over it. An unknown `MM_LOG` value is ignored with a warning.

### Lines

- **Start line:** tool, version, subcommand, start time, threads, and the main inputs with their
  sizes (up to three; more as "a.fa, b.fa, c.fa and 7 more (15.2 GB in all)"). The time is
  UTC, with the date, and says so: mmio has no time-zone support (that needs `localtime_r`, a
  second unsafe call; decided by the user 2026-12-13).
- **Steps:** `TOOL [h:mm:ss] what it is doing`, with the time since the start (hours keep
  counting past a day). A step names the work and, when known, its size. Details and debug
  lines have the same form.
- **Warnings and errors:** `TOOL: warning: …` and `TOOL: error: …`. Tools keep the text of
  their existing warnings and errors, since tests check some of them (mmft's CLI tests).
- **Summary:** wall time, CPU time (user + sys), cores used (CPU / wall, from 0.1 s of wall
  time), and peak memory: the number to size `bq -m` from. On failure: `TOOL failed after 3m02s
  · …`, then the error, at every level: under `-q` a run that succeeds prints nothing, but one
  that fails says how long it ran and what it used. Windows has wall time only.
- **Numbers** (`mmio::log::fmt`): decimal units, `12.4 GB`, `1.21 G`, `5m10s`, `52 MB/s`; times
  left are rounded (`about 2m30s left`).

### Progress

- **Units:** bytes of input wherever the size is known, giving a percentage, a rate and the time
  left. For gzip, BGZF or zstd input, count compressed bytes: wrap the `File` in the counting
  reader *before* the decoder. With several inputs the total is their sum. When the total is
  unknown (stdin, a pipe), a count and a rate. When the input library decodes from a memory map
  (`mmft::io::input::open` on a plain gzip file), no reader sits below the decoder: count the
  decoded bytes and give no total for compressed input (as mmhm does).
- **On a terminal:** one line, redrawn in place twice a second, cut to the width (`COLUMNS`,
  else 80; shells seldom export `COLUMNS`) and drawn with the terminal's line wrap off
  (`\x1b[?7l` … `\x1b[?7h`), so a narrower terminal or pane cuts it rather than wrapping it. It
  is cleared (`\r\x1b[2K`) before any other line is printed, then redrawn. Colour (only the `warning:` and `error:` labels) only on a terminal, never with
  `NO_COLOR`, and no redraws with `TERM=dumb`. On Windows, whose console takes escape codes only
  after a `SetConsoleMode` call, the line is cleared with spaces and there is no colour.
- **In a file or pipe** (an LSF `.err`, `2> log`): a new line every 30 s (`MM_PROGRESS_EVERY=S`),
  with no `\r`, so LSF logs stay readable and `bjstat` tails show the latest line.
- Work that ends within 2 s prints no progress at all. `MM_PROGRESS=never` turns progress off
  on stderr; steps are still logged, and the run log file keeps its progress lines.
- The rate and time left are over the last 30 s, not since the start.
- **Data on the terminal:** a tool that writes its data to stdout when there is no `-o` passes
  `.data_to_stdout(cli.output.is_none())` to `Config`. When stdout and stderr are then the same
  terminal (`mmft seq big.fq`), stderr shows no progress, because a redrawn line would land in
  the data. Steps, the summary and the run log file are unchanged, and with `-o` or a redirect
  (`> out.fq`) progress shows as usual (decided by the user 2026-12-13).
- Anything else written to the terminal while a progress line is drawn (a bare `eprintln!` or a
  child process) lands after it on the same line, so write messages through the macros.

### The run log file

`--log FILE` writes everything at the debug level, whatever the level on stderr, with each line
stamped with the clock time (UTC) and the elapsed time:

```
#mm {"tool":"mmkt","version":"0.3.1","cmd":["count","--log","run.log","reads.fq.gz"],"inputs":[…]}
2026-12-13 14:02:11 [0:00:00] mmkt 0.3.1 count · started 2026-12-13 14:02:11 UTC · 16 threads · …
2026-12-13 14:02:11 [0:00:00] k = 31, minimiser 15
2026-12-13 14:02:41 [0:00:30] counting  12% · 1.5 of 12.4 GB · 50 MB/s · about 3m40s left
2026-12-13 14:02:52 [0:00:41] warning: 3 sequences in the BED are not in the input
```

The first line is the provenance record (section 1), left out under `MM_NO_PROVENANCE` or the
tool's `--no-provenance`, which it passes to `Config::no_provenance` (or with its own record,
`.provenance(&prov)`). `init` refuses a `--log FILE` that is the same file as one of the inputs
given to `.input`/`.inputs` (also through a symlink or a hard link), rather than truncating it:
a flag clash once made mmbt's input path the log path. Progress lines go into the file every 30 s even when stderr is a terminal,
quiet, or has progress off (`MM_PROGRESS=never`, data on the terminal), so the file is the same
whatever the terminal settings. This generalises cdet's `PREFIX.log`.

### Environment

| Variable | Effect |
|---|---|
| `MM_LOG` | `quiet`, `normal`, `verbose` or `debug` when no `-v`/`-q` is given |
| `MM_PROGRESS` | `never` turns progress lines off on stderr (the run log file keeps them) |
| `MM_PROGRESS_EVERY` | seconds between progress lines in a file or pipe (default 30) |
| `NO_COLOR` | no colour on the terminal |
| `COLUMNS` | the terminal width for the redrawn line (default 80) |

### API

```rust
// main(): once. Prints the start line; the guard prints the summary when it is dropped.
let run = mmio::log::init(
    mmio::log::config!()                     // the tool's name, version and git commit
        .command("count")
        .level(cli.log.level())              // LogArgs (feature "clap"), or Level::from_flags(v, q)
        .log_file(cli.log.file())            // --log FILE
        .threads(threads)
        .data_to_stdout(cli.output.is_none()) // no progress on stderr when the data is on that terminal
        .no_provenance(cli.no_provenance)    // --no-provenance: no record in the --log file
        .inputs(&paths),                     // .provenance(&prov) reuses the output's record
)?;
use mmio::log::{fmt, step, detail, debug, warn, Unit};
step!("sorting {} k-mers", fmt::count(n));
detail!("k = {k}, minimiser {m}");          // -v
debug!("bucket fill {fill:.2}");            // -vv
warn!("{n} sequences in the BED are not in the input");
let p = mmio::log::progress("counting", Some(total_bytes), Unit::Bytes);
let reader = p.reader(std::fs::File::open(path)?);  // counts bytes as they are read
p.add(bytes);                               // from any thread, once per chunk (not per record)
p.finish();                                 // "counting done: 12.4 GB in 3m10s (65 MB/s)" at -v
run.fail(err);                              // summary, then "TOOL: error: {err:#}"; exit 1
run.exit(0);                                // summary and exit (e.g. after a broken pipe on stdout)
```

- **Shared flags:** with the `clap` feature, `mmio::log::LogArgs` (`-v/--verbose` counted,
  `-q/--quiet`, `--log FILE`, all global) to `#[command(flatten)]` into each tool. Tools whose
  `--quiet` or `--verbose` means something now map it onto these. A tool whose subcommands
  already use `-v` or `-q` for something else keeps that meaning, since clap won't let a global
  flag share the letter: mmft (`grep -v`, `trim -q`), mmbt (`filter -v`, as bedtools) and mmst
  (`-q`, samtools' MAPQ filter). It flattens `mmio::log::LongLogArgs` instead (`--verbose`,
  `--quiet`, `--log FILE`). A tool that defines its own flags gives `--log` the explicit clap id
  `log`: a field named `file` takes the id `file`, which a positional input often has too, and
  `Command::debug_assert` does not catch a duplicate id across flattened `Args` (clap 4.5).
- **Library code never prints on its own and never calls `init`.** Before `init`, `step!`,
  `detail!`, `debug!` and progress do nothing, and `warn!` prints `CRATE: warning: …` (CRATE is
  the package that wrote it). So mmkt using mmft as a library gets no mmft output unless mmkt
  turned logging on. Steps belong to the program; libraries may emit details, debug lines,
  warnings and progress.
- **Exits:** `std::process::exit` skips the guard, so tools call `run.fail(err)` or
  `run.exit(code)` instead. A broken pipe on stdout (`| head`) still exits quietly with status
  0 (section 2): `run.exit(0)`, which prints the normal summary. The guard can't see an `Err`
  returned from `main` (it would print `done`), so after `init` every error goes to
  `run.fail`: do the work in a function and match its result. Under `panic = "abort"`, the
  mm* release profile, a panic ends the run at the panic message, with no summary.
- **Error text:** `run.fail` prints `{err:#}`, so an `anyhow` error shows its whole chain. An
  error whose `Display` already includes its source (thiserror's `"{path}: {source}"` with
  `#[source]`) would then show the source twice: pass `e.to_string()` instead (mmkt).
- **Threads:** `.threads(n)` takes the number of threads the tool will use. 0 shows as
  `mmio::default_threads()` (`LSB_DJOB_NUMPROC`, else the cores up to 8), which is right only
  for a tool with that default: mmkt, which uses all cores by default, passes its own number.
- **Cost:** a progress `add` is one relaxed atomic add; the counting reader does one per `read`.
  Macros check one atomic before formatting anything. One ticker thread serves all progress
  handles, started with the first. Measured with `examples/log_bench.rs` (LSF job 189695, a
  16-core node): an `add` takes 2 ns from one thread, but about 300 ns when 16 threads call it
  back to back on one handle, so add per chunk, never per record. One `add` per 64 KiB chunk of
  byte-summing (6 to 21 GB/s on 1 to 16 threads) and the counting reader (8 KiB and 64 KiB
  reads from memory) cost nothing measurable: -1.4% to +0.8%, within run-to-run noise.
- **Dependencies:** `libc` on Unix (for `getrusage`, the crate's only `unsafe` call; the crate
  denies `unsafe_code` elsewhere), and `clap` only with the `clap` feature.
