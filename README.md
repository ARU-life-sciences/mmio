# mmio

Shared output conventions for the mm* genomics tools (mmft, mmst, mmkt, mmat, mmbt, mmhm, ...).

**Step 1:** a provenance record in every output, on by default: the tool, version, git commit,
command line and input fingerprints. It uses each format's own comment syntax (`#mm {json}` for
tables, `@PG`/`@CO` for SAM, `##mm-provenance` for GFF and VCF), and is deterministic, so reruns
stay byte-identical. **Step 2 (later):** one shared compressed-output writer.

Status: nothing is implemented yet. The draft conventions are in
[`docs/CONVENTIONS.md`](docs/CONVENTIONS.md).

License: MIT.
