# mmio

*On crates.io as [`mm-io`](https://crates.io/crates/mm-io) (`mmio` there is an unrelated crate); the
library is `mmio`, so after `mm-io = "0.1"` in Cargo.toml, code says `mmio::`.*

Shared output conventions for the mm* genomics tools (mmft, mmst, mmkt, mmat, mmbt, mmhm, ...).

**Step 1 (implemented):** a provenance record in every output file, on by default: the tool,
version, git commit, command line and input fingerprints, as one line of JSON in the format's own
comment syntax (`#mm {json}` for tables and GFF3, `##mm={json}` for VCF, `@PG` + `@CO` for SAM).
It goes into files (`-o FILE`, or stdout redirected to an empty file), never into a pipe or the
terminal, and it is deterministic, so reruns stay byte-identical. `--no-provenance` or `MM_NO_PROVENANCE=1`
turns it off. **Step 2 (later):** one shared compressed-output writer.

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

The format, its reasons, and the API are in [`docs/CONVENTIONS.md`](docs/CONVENTIONS.md).

## Tests

`cargo test` runs everything quick: unit tests for each writer, JSON escaping (checked by
Python's `json` module as an independent parser), fingerprints at the 1 MiB boundaries, the
files-only rule and the opt-outs through `examples/demo.rs`, and determinism. Run it in full: the
CLI tests refuse an out-of-date `demo` binary, which `cargo test --test cli` alone doesn't rebuild.

`dev/` holds two farm checks against real tools: `@PG` chaining against samtools, and
downstream readers (bedtools, tabix, UCSC, bcftools, gffread, DuckDB, pandas) on real output.
See [`dev/README.md`](dev/README.md).

License: MIT.
