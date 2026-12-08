//! mmio: shared output conventions for the mm* tools (mmft, mmst, mmkt, mmat, mmbt, mmhm, ...).
//!
//! Step 1 (now): a provenance record written into every output, on by default. It records the
//! tool, its version and git commit, the command line, and an identity for each input, in each
//! format's own comment syntax. See `docs/CONVENTIONS.md`.
//! Step 2 (later): one shared compressed-output writer (plain, gzip, BGZF, zstd), chosen by
//! benchmarking mmft's and mmst's existing BGZF writers.
