# Changelog

## 0.2.1 (Pseudosenefeldera)

From the first tools to adopt 0.2 (mmbt, mmft, mmhm, mmkt, mmst):

- `init` refuses a `--log FILE` that is the same file as one of the inputs (also through a
  symlink or hard link) instead of truncating it. In mmbt a flag clash had made the input path
  the log path, and the input was emptied before it was read.
- `mmio::log::LongLogArgs` (feature `clap`): `--verbose`, `--quiet` and `--log FILE` without the
  short forms, for tools whose subcommands use `-v` or `-q` for something else (mmft, mmbt, mmst).
- CONVENTIONS: an explicit clap id for a tool's own `--log`; `run.fail` and errors that already
  print their source; what `.threads(0)` shows; counting progress when the input is decoded from
  a memory map; mmst's real-data BGZF numbers (about 18% faster at matched output size).

## 0.2.0 (Halfordia)

- `mmio::bgzf`, behind the new `bgzf` feature (off by default): the one BGZF writer for the mm*
  tools, moved from mmft 0.7.1 after a benchmark against mmst's writer (`bench/bgzf/`).
  `ParWriter` compresses on worker threads with libdeflate and writes blocks in order; its output
  is the same for any thread count, write size or flush, and byte-identical to mmft 0.7.1's.
  `Compressor`, `compress` and `EOF` are for blocks in memory.
- Changes from mmft's writer: job buffers recycled, and a condition-variable job queue (with a
  channel shared behind a mutex, one descheduled worker could stall the rest): 9-25% faster than
  mmft's at level 1 on FASTQ, the same at level 6 (LSF job 189355, `bench/bgzf/`). Also an error
  instead of a panic when writing after `finish()`, and no EOF marker if a compression thread died.
- `mmio::default_threads()`: `LSB_DJOB_NUMPROC`, else the cores, at most 8.
- CI runs the tests with all features too, and checks them with Rust 1.88.
- Run logging for every mm* tool, in `mmio::log` (see "Run logging" in `docs/CONVENTIONS.md`): a
  start line (tool, version, subcommand, UTC start time, threads, inputs with sizes); steps as
  `TOOL [h:mm:ss] …`; details (`-v`) and debug lines (`-vv`); `TOOL: warning: …`; and a summary
  with wall time, CPU time, cores used and peak memory (`TOOL done in …` or `TOOL failed after …`
  then the error; a failed run's summary shows under `-q` too). All on stderr. Levels from `-q`/`-v`/`-vv` or `MM_LOG`, the flag winning.
- Progress handles counting bytes (through a counting reader placed before any decoder) or
  items, from any thread: redrawn in place on a terminal, a line every 30 s in a file or pipe
  (`MM_PROGRESS_EVERY`), nothing for work under 2 s, off on stderr with `MM_PROGRESS=never`; rate
  and time left over the last 30 s. `Config::data_to_stdout`: a tool writing its data to stdout
  shows no progress when that data is on the same terminal (with `-o` or a redirect it does).
- `--log FILE`: everything at the debug level with clock and elapsed times, after the provenance
  record, progress lines included whatever stderr's level and progress settings.
- Nothing is printed before `init`, so library code may log details and progress; `warn!` falls
  back to `CRATE: warning: …`. `Run::fail` and `Run::exit` print the summary before exiting.
- `mmio::log::fmt`: shared number formats (`12.4 GB`, `1.21 G`, `5m10s`, `52 MB/s`).
- `Config::no_provenance` (the tool's `--no-provenance`) leaves the record out of the run log
  file; `Config::threads(0)` shows the default thread count.
- Fixes from a code review before the release, each with a regression test: the time left no
  longer overflows (a panic in debug builds) when a huge total barely moves; rates just under
  1000 show as `1.0 kB/s`, not `1000 B/s`; the terminal line is drawn with line wrap off and
  defaults to 80 columns, so it no longer leaves a wrapped row behind at each redraw on a narrow
  terminal; warnings after the summary also reach the `--log` file. The docs now say that an
  `Err` returned from `main` reports `done` (use `run.fail`), and that under `panic = "abort"` a
  panic prints no summary.
- New optional `clap` feature: `mmio::log::LogArgs` (`-v`, `-q`, `--log FILE`) to flatten into a
  tool's arguments. New dependency `libc`, on Unix only, for `getrusage`; the crate now denies
  (rather than forbids) `unsafe_code`, so that one call can opt out.
- Fixed the test `matches_git_for_this_repository`, which failed in a linked git worktree.


## 0.1.0 (Rostranthera)

First release, published as `mm-io` (the library is `mmio`).

- A provenance record for every mm* tool's output files: tool, version, git commit, command line,
  input fingerprints (xxh3 of the size and first and last MiB, or the whole file), and an optional
  column schema, as one line of JSON. Forms: `#mm {json}` for tables and GFF3, `##mm={json}` for VCF,
  `@PG` (chained as samtools chains it) plus `@CO\tmm {json}` for SAM.
- Written only into files: `-o FILE`, or stdout redirected to an empty regular file; never into a
  pipe or the terminal, and never mid-file. Off with `--no-provenance` or `MM_NO_PROVENANCE=1`.
- Deterministic: no date, host or thread count.
- `mmio::build::emit_git()` for a tool's `build.rs`: the commit from git, or from
  `.cargo_vcs_info.json` in crates.io builds.
- `mmio::is_record_line()` for readers.
- Tested against samtools 1.20's `@PG` chaining (17 headers) and against bedtools, tabix, UCSC
  bigBed/bigWig, bcftools, gffread, DuckDB and pandas as readers (`dev/`).
