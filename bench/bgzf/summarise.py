"""summarise.py RESULTS_TSV > SUMMARY_TSV

Medians over the repeats of run.sh's rows, per data, level, threads and writer: wall time,
throughput (input MB/s), CPU seconds (user + sys), the largest peak RSS, the output size and the
compression ratio. Also prints, to stderr, whether each writer's output is the same file at every
thread count (md5 on repeat 1) and every verification result.
"""
import collections, statistics, sys

rows = [l.rstrip("\n").split("\t") for l in open(sys.argv[1]) if not l.startswith("#")]
head, rows = rows[0], [dict(zip(rows[0], r)) for r in rows[1:]]
groups = collections.defaultdict(list)
for r in rows:
    groups[(r["data"], int(r["level"]), int(r["threads"]), r["writer"])].append(r)

print("data\tlevel\tthreads\twriter\tn\twall_s\tMB_per_s\tcpu_s\tmaxrss_MB\tout_MB\tratio")
for (d, lv, t, w), rs in sorted(groups.items()):
    wall = statistics.median(float(r["wall_s"]) for r in rs)
    cpu = statistics.median(float(r["user_s"]) + float(r["sys_s"]) for r in rs)
    rss = max(int(r["maxrss_kb"]) for r in rs) / 1024
    nin, nout = int(rs[0]["bytes_in"]), int(rs[0]["bytes_out"])
    print(f"{d}\t{lv}\t{t}\t{w}\t{len(rs)}\t{wall:.2f}\t{nin / 1e6 / wall:.0f}\t{cpu:.1f}\t{rss:.0f}\t{nout / 1e6:.1f}\t{nin / nout:.3f}")

md5s = collections.defaultdict(set)
for r in rows:
    if r["rep"] == "1":
        md5s[(r["data"], r["level"], r["writer"])].add(r["md5"])
for k, v in sorted(md5s.items()):
    print(f"{'/'.join(k)}: {'same file at every thread count' if len(v) == 1 else f'{len(v)} different files'}", file=sys.stderr)
same = collections.defaultdict(lambda: collections.defaultdict(list))
for r in rows:
    if r["rep"] == "1" and r["threads"] == "1":
        same[(r["data"], r["level"])][r["md5"]].append(r["writer"])
for k, by in sorted(same.items()):
    groups = [g for g in by.values() if len(g) > 1]
    print(f"{'/'.join(k)}: identical files from {' = '.join(map(str, groups)) if groups else 'no two writers'}", file=sys.stderr)
bad = [r for r in rows if r["check"] not in ("-", "ok")]
checked = sum(r["check"] == "ok" for r in rows)
print(f"checks: {checked} ok, {len(bad)} failed {[(r['data'], r['level'], r['threads'], r['writer'], r['check']) for r in bad]}", file=sys.stderr)
