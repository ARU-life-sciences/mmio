#!/bin/bash
# Differential test: mmio's @PG chaining against samtools' own (htslib sam_hdr_add_pg).
# For each SAM header below, samtools view -H adds its @PG line(s); `demo --tool samtools`
# adds mmio's. The ID, PN and PP of the added lines must match, in order.
#
#   dev/samtools_pg.sh /abs/path/to/demo      (needs samtools; run it as an LSF job, see dev/README.md)
set -uo pipefail
demo=${1:?usage: samtools_pg.sh /abs/path/to/demo}
source /etc/profile.d/modules.sh
module load samtools/1.20--h50ea8bc_0
command -v samtools > /dev/null || { echo "samtools_pg: samtools not found"; exit 1; }
w=$(mktemp -d)
trap 'rm -rf "$w"' EXIT
cd "$w"

T=$'\t'
declare -A cases=(
  [01_no_pg]=""
  [02_one_standalone]="@PG${T}ID:bwa${T}PN:bwa"
  [03_two_standalone]="@PG${T}ID:a${T}PN:a
@PG${T}ID:b${T}PN:b"
  [04_chain]="@PG${T}ID:a${T}PN:a
@PG${T}ID:b${T}PN:b${T}PP:a"
  [05_two_chains]="@PG${T}ID:a${T}PN:a
@PG${T}ID:b${T}PN:b${T}PP:a
@PG${T}ID:c${T}PN:c
@PG${T}ID:d${T}PN:d${T}PP:c"
  [06_branch]="@PG${T}ID:a${T}PN:a
@PG${T}ID:b${T}PN:b${T}PP:a
@PG${T}ID:c${T}PN:c${T}PP:a"
  [07_chain_then_standalone]="@PG${T}ID:a${T}PN:a
@PG${T}ID:b${T}PN:b${T}PP:a
@PG${T}ID:c${T}PN:c"
  [08_standalone_then_chain]="@PG${T}ID:c${T}PN:c
@PG${T}ID:a${T}PN:a
@PG${T}ID:b${T}PN:b${T}PP:a"
  [09_pp_missing]="@PG${T}ID:a${T}PN:a${T}PP:zz"
  [10_pp_self]="@PG${T}ID:a${T}PN:a${T}PP:a"
  [11_cycle]="@PG${T}ID:a${T}PN:a${T}PP:b
@PG${T}ID:b${T}PN:b${T}PP:a"
  [12_forward_link]="@PG${T}ID:b${T}PN:b${T}PP:a
@PG${T}ID:a${T}PN:a"
  [13_id_taken]="@PG${T}ID:samtools${T}PN:other"
  [14_ids_taken_two_chains]="@PG${T}ID:samtools${T}PN:x
@PG${T}ID:samtools.1${T}PN:x${T}PP:samtools
@PG${T}ID:c${T}PN:c
@PG${T}ID:d${T}PN:d${T}PP:c"
  [15_three_chains]="@PG${T}ID:a${T}PN:a
@PG${T}ID:b${T}PN:b${T}PP:a
@PG${T}ID:c${T}PN:c
@PG${T}ID:d${T}PN:d${T}PP:c
@PG${T}ID:e${T}PN:e
@PG${T}ID:f${T}PN:f${T}PP:e"
  [16_long_chain_and_standalones]="@PG${T}ID:s1${T}PN:s
@PG${T}ID:p1${T}PN:p
@PG${T}ID:p2${T}PN:p${T}PP:p1
@PG${T}ID:p3${T}PN:p${T}PP:p2
@PG${T}ID:p4${T}PN:p${T}PP:p3
@PG${T}ID:s2${T}PN:s"
  [17_gap_in_suffixes]="@PG${T}ID:samtools${T}PN:x
@PG${T}ID:samtools.2${T}PN:x${T}PP:samtools"
)

# ID, PN and PP of the @PG lines in $2 that are not in $1.
added() { grep -vxF -f "$1" "$2" | awk -F'\t' '$1=="@PG"{id=pn=pp="-"; for(i=2;i<=NF;i++){split($i,kv,":"); t=substr($i,1,2); v=substr($i,4); if(t=="ID")id=v; else if(t=="PN")pn=v; else if(t=="PP")pp=v} print id, pn, pp}'; }

n=0; bad=0
for c in $(printf '%s\n' "${!cases[@]}" | sort); do
  n=$((n+1))
  { printf '@HD\tVN:1.6\tSO:unsorted\n@SQ\tSN:chr1\tLN:100\n'; [ -n "${cases[$c]}" ] && printf '%s\n' "${cases[$c]}"; printf '@CO\tcase %s\n' "$c"; } > "$c.sam"
  samtools view -H "$c.sam" > "$c.samtools" 2> "$c.samtools.err" || { echo "ERROR $c: samtools failed: $(head -c 200 "$c.samtools.err")"; bad=$((bad+1)); continue; }
  "$demo" --format sam --tool samtools --header "$c.sam" > "$c.mmio" 2> "$c.mmio.err" < /dev/null
  # demo's stdout is a regular file here, so it writes the record.
  want=$(added "$c.sam" "$c.samtools"); got=$(added "$c.sam" "$c.mmio")
  if [ "$want" == "$got" ]; then
    echo "same  $c: $(echo $want | tr '\n' ';')$( [ -s "$c.samtools.err" ] && echo "  [samtools: $(head -1 "$c.samtools.err" | cut -c1-80)]")"
  else
    bad=$((bad+1)); echo "DIFF  $c"; echo "  samtools: $(echo "$want" | tr '\n' ';')"; echo "  mmio:     $(echo "$got" | tr '\n' ';')"
  fi
done
echo "samtools_pg: $n cases, $bad differ ($(samtools --version | head -1))"
[ "$bad" -eq 0 ]
