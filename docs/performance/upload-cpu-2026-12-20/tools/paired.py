#!/usr/bin/env python3
"""Per-trial paired CPU deltas (us/request) against a reference mode. Usage: paired.py split.json REF [REF2:MODE...]"""
import json
import statistics
import sys

rows = json.load(open(sys.argv[1]))
reference = sys.argv[2]
by = {}
for row in rows:
    by.setdefault(row["mode"], {})[row["trial"]] = row
loads = [float(r["load"]) for r in rows]
print(f"trials {len(by[reference])}, 1-min load {min(loads):.2f}-{max(loads):.2f}")
for mode, trials in by.items():
    ref = reference
    for spec in sys.argv[3:]:
        r, _, m = spec.partition(":")
        if m == mode:
            ref = r
    deltas = sorted((trials[t]["cpu_ns"] - by[ref][t]["cpu_ns"]) * 1e6 for t in trials)
    users = sorted((trials[t]["utime"] - by[ref][t]["utime"]) * 1e6 for t in trials)
    cpu = statistics.median(r["cpu_ns"] for r in trials.values()) * 1e6
    print(f"{mode:22s} cpu {cpu:7.2f}us  vs {ref:16s} median {statistics.median(deltas):+6.2f} "
          f"[{deltas[0]:+6.2f} .. {deltas[-1]:+6.2f}]  user {statistics.median(users):+6.2f}")
