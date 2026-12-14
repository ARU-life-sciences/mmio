# BGZF writer benchmark (mmio step 2)

Which of the mm* family's two BGZF writers should become mmio's shared compressed-output writer?

- **mmft** `src/io/bgzf.rs` `ParWriter`: a streaming `Write`, 64 KiB blocks compressed with
  libdeflate on its own worker threads. mmkt, mmbt, cdet and mmat use it through mmft.
- **mmst** `src/bgzf.rs` `compress`/`block`: flate2 with zlib-rs, one call per part; `mmst fastq
  -o x.gz` compresses each CRAM container's text on rayon's pool (`par::for_each_container_with`)
  and writes the parts back in order.

`src/main.rs` (`bgzf-bench mmft|mmst|ldf|zflate LEVEL THREADS INPUT OUTPUT`) drives each the
way its tool does; for mmst it copies `for_each_container_with` (reader thread, `par_bridge`, a
window of 4 x threads parts, in-order sink), with 4 MiB parts. `ldf` and `zflate` use that same
harness but compress each block as mmft does, with libdeflate (C) or
[zflate](https://crates.io/crates/zflate) (a pure-Rust port of libdeflate, which mmst already
uses to inflate): against `mmst` they compare the deflate backends alone, and `ldf` against
`mmft` compares the two threading designs. htslib's `bgzip` runs as a reference (its time
includes the container's start-up, which run.sh records).

Built against mmft 0.7.1 (0e9e856) and mmst 0.2.4 (7ba9173; `src/bgzf.rs` unchanged since
8d016b0, which run 1 used).

```bash
# build (one target dir), freeze, run as one 16-core job from a Lustre dir
CARGO_TARGET_DIR=/software/team301/mmio/target cargo build --offline --release
F=/lustre/…/frozen-bgzf; mkdir -p $F
cp /software/team301/mmio/target/release/bgzf-bench /software/team301/mmst/target/release/mmst $(command -v mmft) run.sh $F/
cd /lustre/…; bq -n 16 -m 16G -t 3h -J mmio_bgzf -- "$F/run.sh $F $PWD/bgzf_results.tsv"
python3 summarise.py bgzf_results.tsv > summary.tsv     # medians; determinism and checks on stderr
```

Inputs, made on the node: the first 5.5 M reads of a Hi-C CRAM as FASTQ (about 2 GB) and the
first two chromosomes of the Adonis annua hap1 assembly (about 1 Gb). Levels 1 and 6, 1/4/8/16
threads, 3 repeats with the writer order rotated; output in node-local /tmp. Repeat 1 also
checks each output at 1 and 16 threads: `gzip -dc` gives the input back, htslib indexes it
(`bgzip -r` makes a .gzi), and for the genome `samtools faidx` reads a region identical to the
plain FASTA's.

## Results

`results/run1_546734.tsv` (mmft, mmst, bgzip; node-13-08) and `results/run2_608118.tsv` (all five;
node-13-13, 2026-12-10), raw rows; `results/run2_summary.tsv`, medians of 3. Both nodes were busy
(load 250-300 on 128 cores; the job had 16), so single-thread times varied by up to 50% between
repeats; ratios below are within one run. All writers gave the same file at every thread count,
and every check passed (run 1: 24, run 2: 40).

Level 6, run 2, wall seconds (FASTA 1.09 GB / FASTQ 1.92 GB):

| threads | mmft | ldf | zflate | mmst | bgzip |
|---|---|---|---|---|---|
| 1 | 26.5 / 34.7 | 27.4 / 31.7 | 44.6 / 42.6 | 54.1 / 62.5 | 78.4 / 78.6 |
| 4 | 7.0 / 9.2 | 8.1 / 9.2 | 12.2 / 11.9 | 13.8 / 17.7 | 21.9 / 21.7 |
| 8 | 4.3 / 4.8 | 4.9 / 4.7 | 6.8 / 6.1 | 7.4 / 8.9 | 11.0 / 12.7 |
| 16 | 2.6 / 3.4 | 2.6 / 3.0 | 3.6 / 3.5 | 4.1 / 5.1 | 6.8 / 8.5 |
| peak RSS at 16, MB | 148 / 137 | 341 / 310 | 325 / 312 | 383 / 369 | 38 / 38 |
| output, MB | 351.8 / 400.4 | 352.0 / 400.4 | 352.0 / 400.4 | 351.2 / 400.7 | 344.5 / 393.1 |

- **Writers:** at level 6 mmst's writer takes 1.5-2.0x mmft's time (run 1: 1.2-1.95x), at
  1.6-1.95x its CPU, for the same size within 0.2%.
- **Backends** (same harness, CPU time): zlib-rs needs 1.5-1.95x libdeflate's CPU at level 6,
  zflate 1.1-1.6x. zflate takes 7-33% less time than zlib-rs and matches libdeflate's size to 0.02%.
  At level 1 zflate matches libdeflate on FASTQ (0.96-1.03x CPU) and takes 1.1-1.5x on FASTA.
- **Level 1 in mmst** is zlib-rs's quick deflate: 62-70% larger output (ratio 1.71 vs 2.90 on
  FASTA), so its speed there is not comparable.
- **In mmst itself** (after the move, LSF job 199681, node-13-23, 6 threads; mmst's table:
  `/lustre/scratch122/tol/teams/blaxter/users/mb39/mmst/mmio02/v1.fastq_gz.tsv`): a 4.1 GB raw
  Hi-C CRAM to a FASTQ.gz pair, compressed on the decode workers with `mmio::bgzf::compress`. At
  matched output size, libdeflate level 1 (R1 3.32 GB) took about 18% less wall and CPU time than
  zlib-rs level 3 (3.30 GB; means of 2 runs, 13-22% between them). At the same level number
  libdeflate's files are smaller (5% at level 3, 38% at level 1) and take 10-32% longer. So in a
  real tool, with decoding sharing the cores, the gain is well below this harness's 1.5-2.0x.
- **Threading design** (mmft's `ParWriter` against `ldf`, the same libdeflate): equal at level 6
  (0.89-1.16x). At level 1 on FASTQ with 8-16 threads `ParWriter` stops at about 0.9 GB/s of input
  (2.2 s) while `ldf` reaches 1.7 GB/s, so something serial in it (its feeding thread copies
  every byte into 2 MiB jobs) limits it when compression is cheap. It uses 2.3x less memory at level 6 (about 4x at level 1).
- **bgzip** `-l 6` writes 2% smaller files at 2.1-2.8x the CPU of libdeflate level 6, so htslib
  uses a slower setting for its level 6; at level 1 its output is the same size as mmft's.

## Gate: mmio's writer (2026-12-13)

`results/gate_189355.tsv` and `results/gate_summary.tsv`: `WRITERS='mmio mmft ldf' run.sh`, LSF
job 189355 on node-14-15 (load 100-124 on 128 cores). `mmio` is `mmio::bgzf::ParWriter`: mmft
0.7.1's writer with job buffers recycled and a condition-variable job queue.

- **Correctness:** mmio's output is byte-identical to mmft's for both inputs at both levels, the
  same at every thread count, and passed all 24 checks.
- **Noise:** CPU time for byte-identical work varied by up to 27% between repeats (mmio, FASTA,
  level 6, 1 thread: 27.8 and 35.4 s), so differences under about 15% are not resolved here.

Median wall seconds, FASTA / FASTQ:

| level, threads | mmio | mmft | ldf |
|---|---|---|---|
| 1, 1 | 7.18 / 9.00 | 6.26 / 10.06 | 6.18 / 9.02 |
| 1, 4 | 1.65 / 2.38 | 1.68 / 2.87 | 1.74 / 2.62 |
| 1, 8 | 1.31 / 2.14 | 1.65 / 2.85 | 1.25 / 1.93 |
| 1, 16 | 1.53 / 2.20 | 1.42 / 2.43 | 1.14 / 1.90 |
| 6, 1 | 32.14 / 30.49 | 26.03 / 29.87 | 25.50 / 29.92 |
| 6, 8 | 4.58 / 5.09 | 4.13 / 5.08 | 4.05 / 4.78 |
| 6, 16 | 2.94 / 3.32 | 2.94 / 3.43 | 2.96 / 3.15 |

- **Level 1, FASTQ:** mmio beat mmft's median at every thread count, by 9-25%; at 8 threads
  every mmio repeat (2.10-2.29 s) beat every mmft repeat (2.55-3.17 s).
- **Level 6:** the same as mmft within the noise; the repeats overlap at every thread count
  (FASTA, 1 thread: mmio 25.6-33.2 s, mmft 25.2-28.0 s).
- **Not closed:** at level 1 with 8-16 threads `ldf` was still 10-16% faster on FASTQ, and on
  FASTA at 16 threads mmio's median was 8% behind mmft's (repeats overlap: 1.48-1.60 s against
  1.24-1.57 s). On this node even `ldf` stopped near 1.0 GB/s (1.7 GB/s in run 2).
