# Changelog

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
