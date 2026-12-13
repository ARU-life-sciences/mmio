#!/bin/bash
# bench/bgzf/run.sh FROZEN_DIR RESULTS_TSV
#
# Benchmarks the mm* family's two BGZF writers (bgzf-bench mmft|mmst, see src/main.rs), the two
# deflate backends on their own in mmst's harness (bgzf-bench ldf|zflate) and htslib's bgzip as a
# reference (WRITERS="mmio mmft ..." picks some), on the same inputs, at levels 1 and 6 with 1, 4, 8 and 16 threads, three
# repeats with the writer order rotated. Run it as one LSF job with 16 cores (see README.md).
# FROZEN_DIR holds frozen copies of bgzf-bench, mmst and mmft. Inputs and outputs live in
# node-local /tmp and are removed on exit.
#
# Rows: data level threads writer rep wall_s user_s sys_s maxrss_kb bytes_in bytes_out md5 check
# md5 (of the compressed file) and check are filled on repeat 1; check (threads 1 and 16) is
# "ok" when gzip -dc gives back the input, htslib builds a .gzi for it (bgzip -r), and, for the
# genome, samtools faidx reads a region from it identical to the plain FASTA's.
set -uo pipefail
F=${1:?usage: run.sh FROZEN_DIR RESULTS_TSV}; OUT=${2:?usage: run.sh FROZEN_DIR RESULTS_TSV}
CRAM='/lustre/scratch122/tol/data/f/6/0/d/d/9/Adonis_annua/genomic_data/dmAdoAnnu1/hic-arima2/45520_1#1.cram'
GENOME=/lustre/scratch122/tol/data/f/6/0/d/d/9/Adonis_annua/assembly/release/dmAdoAnnu1.hap1.2/insdc/GCA_964200825.2.fa.gz
export TMPDIR=/tmp
W=$(mktemp -d /tmp/mmio-bgzf.XXXXXX)
trap 'rm -rf "$W"' EXIT
source /etc/profile.d/modules.sh
module load samtools/1.20--h50ea8bc_0

free=$(df -Pk /tmp | awk 'NR==2 {print $4}')
[ "$free" -gt $((12 * 1024 * 1024)) ] || { echo "only $free KB free in /tmp"; exit 1; }

# Inputs: the first 5.5 M Hi-C reads as FASTQ (Illumina, binned qualities), and the first two
# chromosomes of the Adonis annua hap1 assembly (about 1 Gb).
"$F/mmst" fastq "$CRAM" 2>/dev/null | head -n 22000000 > "$W/reads.fq"
"$F/mmft" head -n 2 "$GENOME" > "$W/genome.fa"
for d in reads.fq genome.fa; do
  [ "$(stat -c %s "$W/$d")" -gt 500000000 ] || { echo "input $d too small"; exit 1; }
done
SEQ=$(head -1 "$W/genome.fa" | cut -c2- | cut -d' ' -f1)
samtools faidx "$W/genome.fa"
REF=$(samtools faidx "$W/genome.fa" "$SEQ:50000001-50000200" | md5sum)
cat "$W/reads.fq" "$W/genome.fa" > /dev/null   # warm the page cache

{
  echo "# host $(hostname); $(nproc) cores; $(grep -m1 'model name' /proc/cpuinfo | cut -d: -f2 | sed 's/^ //')"
  echo "# $(uptime)"
  echo "# inputs: reads.fq $(stat -c %s "$W/reads.fq") bytes (first 5.5 M reads of $CRAM); genome.fa $(stat -c %s "$W/genome.fa") bytes (first 2 sequences of $GENOME)"
  echo "# bgzip: $(bgzip --version | head -1); container start-up $( { /usr/bin/time -f %e bgzip --version > /dev/null; } 2>&1 | tail -1 ) s"
  printf 'data\tlevel\tthreads\twriter\trep\twall_s\tuser_s\tsys_s\tmaxrss_kb\tbytes_in\tbytes_out\tmd5\tcheck\n'
} > "$OUT"

verify() {   # INPUT OUTPUT DATA
  gzip -dc "$2" | cmp -s - "$1" || { echo decompress-differs; return; }
  rm -f "$2.gzi" "$2.fai"
  bgzip -r "$2" 2> /dev/null && [ -s "$2.gzi" ] || { echo no-gzi; return; }
  if [ "$3" == genome.fa ]; then
    samtools faidx "$2" 2> /dev/null || { echo faidx-failed; return; }
    [ "$(samtools faidx "$2" "$SEQ:50000001-50000200" | md5sum)" == "$REF" ] || { echo region-differs; return; }
  fi
  echo ok
}

read -r -a writers <<< "${WRITERS:-mmio mmft ldf zflate mmst bgzip}"; nw=${#writers[@]}
for rep in 1 2 3; do
  for d in reads.fq genome.fa; do
    in=$W/$d; nin=$(stat -c %s "$in")
    for level in 1 6; do
      for t in 1 4 8 16; do
        for ((k = 0; k < nw; k++)); do
          w=${writers[$(( (k + rep) % nw ))]}
          o=$W/out.gz; rm -f "$o" "$o.gzi" "$o.fai"
          if [ "$w" == bgzip ]; then
            /usr/bin/time -f '%e %U %S %M' -o "$W/time" bgzip -@ "$t" -l "$level" -c "$in" > "$o"
          else
            /usr/bin/time -f '%e %U %S %M' -o "$W/time" "$F/bgzf-bench" "$w" "$level" "$t" "$in" "$o"
          fi
          rc=$?
          read -r e u s m < <(tail -1 "$W/time")
          md5=-; check=-
          [ "$rc" -eq 0 ] || check="exit-$rc"
          if [ "$rep" == 1 ] && [ "$rc" -eq 0 ]; then
            md5=$(md5sum < "$o" | cut -c1-12)
            if [ "$t" == 1 ] || [ "$t" == 16 ]; then check=$(verify "$in" "$o" "$d"); fi
          fi
          printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$d" "$level" "$t" "$w" "$rep" \
            "$e" "$u" "$s" "$m" "$nin" "$(stat -c %s "$o")" "$md5" "$check" >> "$OUT"
        done
      done
    done
  done
  echo "rep $rep done $(date +%T)"
done
rm -f "$W/out.gz"*
echo "bgzf bench: $(($(wc -l < "$OUT") - 5)) runs written to $OUT"
