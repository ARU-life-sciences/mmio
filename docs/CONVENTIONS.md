# mm* output conventions

*2026-12-08. Section 1 is agreed with the user and implemented in mmio 0.1.0: a separate crate
(published as `mm-io`, because `mmio` on crates.io is an unrelated crate; the library is still
`mmio`), the record on by default, written into files only (not pipes or the terminal). The VCF and
GFF3 forms were changed from the first draft after testing downstream readers. Section 3 is still
a plan.*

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
mm-io = "0.1"
[build-dependencies]
mm-io = "0.1"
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

## 3. Step 2, later: one compressed-output writer

mmft (`src/io/{bgzf,gzip,output}.rs`) and mmst (`src/bgzf.rs`) each have a multi-threaded BGZF
writer. **Benchmark them first** (the memory `bgzf-writer-benchmark`): same data, same level,
1/4/8/16 threads, in one `bq` job with frozen binaries. Record wall and CPU time, peak RSS and
size, and check that htslib can read and index both. Move the faster one into mmio. mmft and mmst
then switch at their next releases.
