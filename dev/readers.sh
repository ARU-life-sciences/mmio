#!/bin/bash
# Do common downstream readers accept files carrying the record? The record here is the one the
# `demo` example writes, with awkward arguments (a tab, quotes, a backslash, non-ASCII) and real
# input fingerprints. Each reader must exit 0, and, where it can show them, keep the data rows.
#
#   dev/readers.sh /abs/path/to/demo      (loads modules; run it as an LSF job, see dev/README.md)
set -uo pipefail
demo=${1:?usage: readers.sh /abs/path/to/demo}
export PATH=/software/team301/bedtools2/bin:$PATH
source /etc/profile.d/modules.sh
module load samtools/1.20--h50ea8bc_0 bcftools/1.20--h8b25389_0 kentUtils/492 duckdb/v1.5.5 gffread/0.12.7--hdcf5f25_4
w=$(mktemp -d)
trap 'rm -rf "$w"' EXIT
cd "$w"

n=0; bad=0
# ok CMD...: run it, count a failure if it fails. out.txt is removed first, so an `expect` after a
# step that didn't run can't read an older step's output (review finding CR-8).
ok() { n=$((n+1)); rm -f out.txt err.txt; if "$@" > out.txt 2> err.txt; then echo "OK   $*" | cut -c1-110; else bad=$((bad+1)); echo "FAIL $* :: $(head -c 200 err.txt | tr '\n' ' ')"; fi; }
expect() { n=$((n+1)); if [ "$2" == "$3" ]; then echo "OK   $1"; else bad=$((bad+1)); echo "FAIL $1: got [$2] want [$3]"; fi; }

printf '>chr1\n%s\n' "$(printf 'ACGT%.0s' {1..50})" > g.fa
printf 'chr1\t200\n' > plain.sizes
J=$("$demo" --format json --schema -i $'tab\there' 'q"uote' 'back\slash' 'Ätna µ' g.fa plain.sizes)
echo "record: $J" | cut -c1-200
case "$J" in *$'\t'*) echo "FAIL raw tab in the record"; exit 1;; esac

{ echo "#mm $J"; cat plain.sizes; } > g.sizes
{ echo "#mm $J"; printf 'chr1\t10\t50\ta\nchr1\t40\t90\tb\n'; } > a.bed
{ echo "#mm $J"; printf 'chr1\t0\t100\t1.5\nchr1\t100\t200\t2\n'; } > a.bg
{ echo "#mm $J"; printf 'name\tstart\nx\t10\ny\t20\n'; } > h.tsv
{ echo '##gff-version 3'; echo "#mm $J"; printf 'chr1\tx\tgene\t1\t99\t.\t+\t.\tID=g1\nchr1\tx\tmRNA\t1\t99\t.\t+\t.\tID=t1;Parent=g1\nchr1\tx\tCDS\t1\t99\t.\t+\t0\tParent=t1\n'; } > a.gff3

echo "== BED, bedGraph, genome file"
ok bedtools merge -i a.bed;              expect "merge keeps the data" "$(cat out.txt)" $'chr1\t10\t90'
ok bedtools sort -i a.bed
ok bedtools intersect -a a.bed -b a.bed -u; expect "intersect rows" "$(wc -l < out.txt)" 2
ok bedtools getfasta -fi g.fa -bed a.bed
ok bedtools makewindows -g g.sizes -w 50; expect "makewindows rows" "$(wc -l < out.txt)" 4
ok bedtools slop -i a.bed -g g.sizes -b 5
ok bgzip -f -k a.bed
ok tabix -f -p bed a.bed.gz
ok tabix a.bed.gz chr1:1-100
expect "tabix rows" "$(wc -l < out.txt 2>/dev/null)" 2
ok bedToBigBed a.bed g.sizes a.bb
ok bedGraphToBigWig a.bg g.sizes a.bw

echo "== tables"
ok duckdb -csv -c "select * from read_csv('h.tsv')"; expect "duckdb finds the header" "$(head -1 out.txt)" "name,start"
ok python3 -c "import pandas as pd; d=pd.read_csv('h.tsv', sep='\t', comment='#'); assert list(d.columns)==['name','start'] and len(d)==2"
python3 -c "import pandas as pd; d=pd.read_csv('h.tsv', sep='\t'); print('pandas without comment=\"#\" (known to break): columns', list(d.columns)[:1])" | cut -c1-90

echo "== GFF3"
ok gffread -x cds.fa -g g.fa a.gff3; expect "gffread CDS" "$(grep -c '>' cds.fa)" 1
ok bedtools intersect -a a.gff3 -b a.bed -u

echo "== VCF (demo's real vcf_line)"
"$demo" --format vcf -i 'x y' g.fa > a.vcf
printf 'chr1\t5\t.\tA\tC\t.\t.\t.\n' >> a.vcf
sed -i '2a ##contig=<ID=chr1,length=200>' a.vcf
ok bcftools view -Oz -o a.vcf.gz a.vcf
ok bcftools view -h a.vcf.gz; expect "bcftools keeps ##mm=" "$(grep -c '^##mm={' out.txt)" 1
ok tabix -f -p vcf a.vcf.gz

echo "== SAM (demo's real @PG and @CO lines)"
printf '@HD\tVN:1.6\tSO:unsorted\n@SQ\tSN:chr1\tLN:200\n@PG\tID:bwa\tPN:bwa\tVN:0.7.18\n' > h.sam
"$demo" --format sam --header h.sam -i 'x y' > a.sam
printf 'r1\t0\tchr1\t1\t60\t4M\t*\t0\t0\tACGT\tIIII\n' >> a.sam
ok samtools view -b -o a.bam a.sam
ok samtools view -H a.bam
expect "@PG chained to bwa"      "$(grep -c $'^@PG\tID:mm-io\tPN:mm-io\tPP:bwa' out.txt)" 1
expect "@CO record kept"          "$(grep -c $'^@CO\tmm {' out.txt)" 1
expect "samtools chains to mm-io" "$(grep -c $'^@PG\tID:samtools\tPN:samtools\tPP:mm-io' out.txt)" 1
ok samtools quickcheck a.bam

echo "readers: $n checks, $bad failed"
[ "$bad" -eq 0 ]
