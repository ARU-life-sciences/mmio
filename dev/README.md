# Farm checks against real tools

Both scripts take the absolute path of a built `demo` example, and load their tools as modules
(biocontainers), so run them as an LSF job from a Lustre directory, with a frozen copy of the
binary:

```bash
cargo build --example demo
cp target/debug/examples/demo /lustre/…/frozen/demo
cd /lustre/…   # bq logs go to ./logs
bq -m 2G -t 1h -J mmio_dev -- "export TMPDIR=/tmp; \
  /software/team301/mmio/dev/samtools_pg.sh /lustre/…/frozen/demo; a=\$?; \
  /software/team301/mmio/dev/readers.sh /lustre/…/frozen/demo; exit \$((a|\$?))"
```

- `samtools_pg.sh`: 17 SAM headers (no `@PG`, standalone lines, chains, branches, broken and
  self links, a cycle, forward links, taken IDs). samtools 1.20 adds its `@PG` line(s) and
  `demo --tool samtools` adds mmio's; their `ID`, `PN` and `PP` must match in order. Ends with
  `samtools_pg: N cases, 0 differ`.
- `readers.sh`: puts the record (with a tab, quotes, a backslash and non-ASCII in its arguments)
  into BED, bedGraph, chrom.sizes, TSV, GFF3, VCF and SAM, and reads them with bedtools 2.31,
  tabix, bedToBigBed, bedGraphToBigWig, DuckDB, pandas (with `comment="#"`), gffread, bcftools
  and samtools. Ends with `readers: N checks, 0 failed`.

Each exits 1 on any difference or failure, and works in a `mktemp -d` that is removed on exit.
