# mm* output conventions (draft for the user to approve)

*Draft 2026-12-08. The user decided: a separate crate called `mmio`, and provenance on by default.
Everything else here is a proposal for the first mmio session to agree with the user before
writing code.*

## 1. The provenance record

Every mm* tool writes one provenance record into each output file it creates, **by default**.

### What it contains

| Field | Example | Notes |
|---|---|---|
| `tool` | `mmbt` | the calling crate's name, captured at compile time in the *tool*, not in mmio |
| `version` | `0.2.0` | the calling crate's `CARGO_PKG_VERSION` |
| `git` | `a1b2c3d` or `a1b2c3d-dirty` | from the tool's `build.rs` (`git describe --always --dirty`); absent in crates.io builds |
| `cmd` | `["intersect","-a","x.bed","-b","y.bed"]` | argv after the program name, as a JSON array (no shell-quoting ambiguity) |
| `inputs` | `[{"path":"x.bed","size":1234,"fp":"xxh3:9f…"}]` | path as given, plus the absolute path if they differ |
| `schema` (optional) | `[["chrom","str"],["start","u64"],…]` | column names and types for tabular output, so DuckDB can convert TSV to Parquet losslessly |

The input `fp` is a quick fingerprint: xxh3 of the size plus the first and last 1 MiB. It is
cheap even for a 34 GB CRAM that mmst reads only 4% of, and it catches changed or truncated
files. `--provenance-full` swaps it for a full-file xxh3 (`"xxh3full:…"`).

**Deterministic by default:** there is no date, host, user or thread count. The same inputs, the
same tool version and the same arguments give the same bytes, which keeps byte-identical testing
working. The file's own timestamp says when it was made.

### How it is written, per format

| Output | Form |
|---|---|
| TSV, BED, bedGraph, tblout and other tables | first line `#mm {json}` (single line; JSON keys in the order above) |
| SAM header (and CRAM/BAM via mmst) | `@PG\tID:<tool>\tPN:<tool>\tVN:<version>\tCL:<command line>`, chained with `PP:` as samtools does; the full JSON in an `@CO\tmm {json}` line |
| GFF3 | `##mm-provenance {json}` after `##gff-version 3` |
| VCF | `##mm-provenance=<{json}>` in the meta lines |
| HMMER-style tables (mmhm) | `#mm {json}` above HMMER's own header and trailer |
| FASTA, FASTQ, binary indexes | nothing in the file (these formats have no comment syntax); the record goes to stderr when `-v` is given |
| Parquet (later, if ever) | key-value metadata `mm.provenance` |

No sidecar files are written, because of the team's file-count quota.

### Turning it off

`--no-provenance`, or `MM_NO_PROVENANCE=1` in the environment, writes none of the above. Use it for
drop-in comparisons with bedtools, samtools and HMMER output. The `testing` skill's golden
`compare.py` should drop `#mm ` lines, and `@CO\tmm ` and `##mm-provenance` lines, by default,
because a reference build and a new build differ in version and git.

### API sketch (for the session to refine)

```rust
// in the tool: captures the tool's own name/version (and MMIO_GIT from its build.rs)
let prov = mmio::provenance!().args(std::env::args_os().skip(1)).input(&path)?;
prov.write_tsv_header(&mut out)?;                // "#mm {...}\n"
let pg = prov.sam_pg_line(previous_pg_id);        // "@PG\t...\n" + "@CO\tmm {...}\n"
mmio::enabled()                                   // false under MM_NO_PROVENANCE=1
```

```rust
// build.rs in the tool (mmio as a build-dependency)
fn main() { mmio::build::emit_git(); }           // sets MMIO_GIT, rerun-if-changed on .git/HEAD
```

## 2. Command-line conventions (already followed, written down)

- `-o FILE` names the output; the default is stdout. A `.gz` extension writes BGZF (indexable), and `.zst` writes zstd.
- `-j N` sets threads, defaulting to `$LSB_DJOB_NUMPROC`, else the crate's default. Output is byte-identical for any `-j`.
- Inputs are detected by content, not by name: plain, gzip, BGZF or zstd, or `-` for stdin.
- A broken pipe (`| head`) exits quietly with status 0.
- Errors name the file and line number. Exit status is 0 on success, 1 on an error, 2 on a usage error (clap's default).
- Help: `TOOL help COMMAND`, `TOOL COMMAND --help`, and `--version`.

## 3. Step 2, later: one compressed-output writer

mmft (`src/io/{bgzf,gzip,output}.rs`) and mmst (`src/bgzf.rs`) each have a multi-threaded BGZF
writer. **Benchmark them first** (the memory `bgzf-writer-benchmark`): same data, same level,
1/4/8/16 threads, in one `bq` job with frozen binaries. Record wall and CPU time, peak RSS and
size, and check that htslib can read and index both. Move the faster one into mmio. mmft and mmst
then switch at their next releases.
