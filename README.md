# mmio

*On crates.io as [`mm-io`](https://crates.io/crates/mm-io) (`mmio` there is an unrelated crate); the
library is `mmio`, so after `mm-io = "0.2"` in Cargo.toml, code says `mmio::`.*

Shared output conventions for the mm* genomics tools (mmft, mmst, mmkt, mmat, mmbt, mmhm, ...).

**Step 1 (implemented):** a provenance record in every output file, on by default: the tool,
version, git commit, command line and input fingerprints, as one line of JSON in the format's own
comment syntax (`#mm {json}` for tables and GFF3, `##mm={json}` for VCF, `@PG` + `@CO` for SAM).
It goes into files (`-o FILE`, or stdout redirected to an empty file), never into a pipe or the
terminal, and it is deterministic, so reruns stay byte-identical. `--no-provenance` or `MM_NO_PROVENANCE=1`
turns it off.

```rust
let prov = mmio::provenance!()
    .args(std::env::args_os().skip(1))
    .off(cli.no_provenance)
    .input(&cli.input);
if prov.wanted(cli.output.as_deref()) {
    prov.write_table(&mut out)?;   // "#mm {...}\n"
}
```

```rust
// build.rs (mm-io as a build-dependency too): adds the git commit
fn main() { mmio::build::emit_git(); }
```

**Step 2 (implemented for 0.2.0):** one shared BGZF writer, `mmio::bgzf::ParWriter`, behind the
`bgzf` feature (`mm-io = { version = "0.2", features = ["bgzf"] }`; libdeflate, built from C). It
compresses on worker threads, its output is the same at any thread count (and byte-identical to
mmft 0.7.1's), and htslib can index it. `bench/bgzf/` holds the benchmark that chose it.

```rust
let mut w = mmio::bgzf::ParWriter::new(std::fs::File::create("out.fa.gz")?, threads, 6);
w.write_all(b">chr1\nACGT\n")?;
w.finish()?;   // the last block and the EOF marker; reports write errors
```

The formats, their reasons, and the API are in [`docs/CONVENTIONS.md`](docs/CONVENTIONS.md).

## Run logging

`mmio::log` gives every mm* tool the same stderr: a start line, steps with the elapsed time,
progress, warnings, and a summary with CPU time and peak memory (the number to size `bq -m`
from). stdout stays data.

```
mmkt 0.3.1 count · started 2026-12-13 14:02:11 UTC · 16 threads · reads.fq.gz (12.4 GB)
mmkt [0:00:00] counting k-mers
mmkt [0:01:30] counting  38% · 4.7 of 12.4 GB · 52 MB/s · about 2m30s left
mmkt done in 5m10s · CPU 1h02m (12.0 cores) · peak memory 8.4 GB
```

```rust
let run = mmio::log::init(mmio::log::config!().command("count").level(cli.log.level())
    .log_file(cli.log.file()).threads(threads).inputs(&paths))?;
mmio::log::step!("counting k-mers");
let p = mmio::log::progress("counting", Some(total), mmio::log::Unit::Bytes);
let reader = p.reader(std::fs::File::open(path)?);   // or p.add(n) per chunk, from any thread
p.finish();
// dropping `run` prints the summary; run.fail(err) prints it, then the error, and exits 1
```

`-q`, `-v`, `-vv` or `MM_LOG=quiet|verbose|debug` set the level (a flag wins over `MM_LOG`);
`--log FILE` writes everything, with clock times, after the provenance record. On a terminal the
progress line is redrawn in place; in a file or pipe (an LSF `.err`) it is a new line every 30 s
(`MM_PROGRESS_EVERY`), and `MM_PROGRESS=never` turns it off on stderr (the `--log` file keeps
it). A tool that writes data to stdout says so with `.data_to_stdout(..)`, and then shows no
progress when its data is on the same terminal. Under `-q` a failed run still prints its summary
before the error. The shared flags are
`mmio::log::LogArgs` (or `LongLogArgs`, without `-v`/`-q`, for tools whose subcommands use
those letters), behind the optional `clap` feature. Library code may log details and
progress, which print nothing until the program calls `init`. `cargo run --example log_demo`
shows every line type. The rules are in "Run logging" in
[`docs/CONVENTIONS.md`](docs/CONVENTIONS.md).

## Tests

`cargo test` runs everything quick: unit tests for each writer, JSON escaping (checked by
Python's `json` module as an independent parser), fingerprints at the 1 MiB boundaries, the
files-only rule and the opt-outs through `examples/demo.rs`, and determinism. Run it in full: the
CLI tests refuse an out-of-date `demo` binary, which `cargo test --test cli` alone doesn't rebuild.
`cargo test --all-features` adds the BGZF writer's tests (`tests/bgzf.rs`): round trips through an
independent gzip reader (flate2), block structure and CRCs, the same bytes at any thread count,
write size or flush, EOF only after `finish`, and write errors.

The run log is tested in two layers: unit tests in `src/log/` drive the logger with a clock moved
by hand and a fixed terminal decision (number formats, levels and `MM_LOG`, the 30 s file
cadence, terminal redraw and clear, 16 threads adding while steps are logged, `getrusage` units),
and `tests/log.rs` runs `examples/log_demo.rs` as a tool. `cargo test --all-features` adds the
`LogArgs` parsing tests. `examples/log_bench.rs` measures the cost of progress on the hot path.

`dev/` holds two farm checks against real tools: `@PG` chaining against samtools, and
downstream readers (bedtools, tabix, UCSC, bcftools, gffread, DuckDB, pandas) on real output.
See [`dev/README.md`](dev/README.md).

License: MIT.
