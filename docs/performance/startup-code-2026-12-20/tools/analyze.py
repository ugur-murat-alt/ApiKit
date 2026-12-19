#!/usr/bin/env python3
"""Median breakdowns and paired differences from measure.py results.json.

Usage: analyze.py RESULTS.json CANDIDATE BASELINE [POINT ...]
Medians are taken per key over trials (a key absent in a trial counts as 0),
then candidate minus baseline. Values in KiB.
"""
import json
import statistics
import sys

data = json.load(open(sys.argv[1]))
candidate, baseline = sys.argv[2], sys.argv[3]
points = sys.argv[4:] or ["listen", "first", "load"]
results = data["results"]


def medians(name, point, field):
    runs = [run["points"][point][field] for run in results[name]]
    keys = set().union(*runs)
    return {key: statistics.median(run.get(key, 0) for run in runs) / 1024 for key in keys}


def scalar(name, point, field):
    return [run["points"][point][field] / 1024 for run in results[name]]


for name in (candidate, baseline):
    meta = data["meta"][name]
    text = [s for s in meta["segments"] if "E" in s["flags"]]
    print(f"{name}: binary {meta['binary_bytes']} bytes, exec segment {sum(s['filesz'] for s in text) / 1024:.0f} KiB, active={meta['active']}")

for point in points:
    print(f"\n== {point}")
    for field in ("own_exec_rss", "own_rss", "own_exec_referenced"):
        a, b = scalar(candidate, point, field), scalar(baseline, point, field)
        print(f"{field}: {candidate} median {statistics.median(a):.0f} (all {sorted(a)}) | "
              f"{baseline} median {statistics.median(b):.0f} (all {sorted(b)}) | diff {statistics.median(a) - statistics.median(b):+.0f}")
    for field, limit in (("by_section", 12), ("exec_origin", 16), ("exec_crate", 18), ("exec_module", 30)):
        a, b = medians(candidate, point, field), medians(baseline, point, field)
        rows = sorted(((a.get(k, 0) - b.get(k, 0), k, a.get(k, 0), b.get(k, 0)) for k in set(a) | set(b)),
                      key=lambda row: -abs(row[0]))
        print(f"-- {field} (diff, key, {candidate}, {baseline}); sum diff {sum(r[0] for r in rows):+.1f}")
        for diff, key, x, y in rows[:limit]:
            print(f"   {diff:+8.1f}  {key:40s} {x:8.1f} {y:8.1f}")
