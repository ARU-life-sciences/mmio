# Tests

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
See [`dev/README.md`](../dev/README.md).
