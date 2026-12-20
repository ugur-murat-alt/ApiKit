#!/usr/bin/env python3
"""Paired trial differences (B - A) with percentile-bootstrap 95% intervals of the median.
Usage: paired.py RESULTS.jsonl A B"""
import json, random, statistics, sys

rows = [json.loads(line) for line in open(sys.argv[1])]
A, B = sys.argv[2], sys.argv[3]


def get(row, key):
    if key.startswith("thr:"):
        _, group, kind = key.split(":")
        entry = row["threads_us_per_req"].get(group, {"user": 0, "sys": 0})
        return entry["user"] + entry["sys"] if kind == "total" else entry[kind]
    return row[key]


def interval(values, seed=1729):
    rng = random.Random(seed)
    dist = sorted(statistics.median(rng.choices(values, k=len(values))) for _ in range(10000))
    return dist[250], dist[9749]


keys = ["cpu_us_per_req", "user_us_per_req", "sys_us_per_req", "thr:tokio_workers:user", "thr:tokio_workers:sys",
        "thr:tokio_workers:total", "thr:sqlite_worker:user", "thr:sqlite_worker:sys", "thr:sqlite_worker:total", "rps", "p50_ms", "p99_ms"]
by = {}
for row in rows:
    by.setdefault(row["trial"], {})[row["variant"]] = row
trials = sorted(t for t, v in by.items() if A in v and B in v)
print(f"paired trials: {len(trials)}; load1 before (mean) {statistics.mean(float(by[t][v]['load_before'][0]) for t in trials for v in (A,B)):.1f}")
print(f"{'metric':28} {A:>9} {B:>9} {'diff med':>9} {'diff %':>8}  95% CI of median diff (abs)   [min..max]")
for key in keys:
    a = [get(by[t][A], key) for t in trials]
    b = [get(by[t][B], key) for t in trials]
    d = [y - x for x, y in zip(a, b)]
    pct = [100 * (y / x - 1) for x, y in zip(a, b) if x]
    lo, hi = interval(d)
    print(f"{key:28} {statistics.median(a):9.3f} {statistics.median(b):9.3f} {statistics.median(d):+9.3f} {statistics.median(pct):+7.2f}%  [{lo:+.3f}, {hi:+.3f}]   [{min(d):+.3f}..{max(d):+.3f}]")
