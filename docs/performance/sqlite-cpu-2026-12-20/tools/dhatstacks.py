#!/usr/bin/env python3
"""Top marginal allocation stacks (bytes/request) from run.py allocations output; and a category grouping.
Usage: dhatstacks.py allocations.json [TOP]"""
import json, re, sys
d = json.load(open(sys.argv[1]))
top = int(sys.argv[2]) if len(sys.argv) > 2 else 12
CATS = [("sqlx-sqlite worker/statement", r"sqlx_sqlite|sqlite3_|libsqlite"), ("sqlx pool/core", r"sqlx_core"), ("flume/channel", r"flume"),
        ("serde_json", r"serde_json"), ("hyper/h1", r"hyper"), ("tokio", r"tokio"), ("apikit", r"apikit"), ("axum/tower/http", r"axum|tower|http::|http_body")]
def cat(stack):
    for label, pat in CATS:
        if re.search(pat, stack): return label
    return "other"
for run in d["runs"]:
    print("==", run["variant"], run["path"], f"{run['marginal_allocations_per_request']:.2f} allocs/req {run['marginal_allocated_bytes_per_request']:.0f} B/req")
    groups = {}
    for s in run["marginal_stacks"]:
        g = groups.setdefault(cat(s["stack"]), [0, 0]); g[0] += s["allocations_per_request"]; g[1] += s["bytes_per_request"]
    for k, v in sorted(groups.items(), key=lambda kv: -kv[1][1]): print(f"  {k:32s} {v[0]:7.2f} allocs {v[1]:9.1f} B")
    for s in run["marginal_stacks"][:top]:
        frames = [f.split(" (")[0][:70] for f in s["stack"].split("\n")][:5]
        print(f"  {s['bytes_per_request']:9.1f} B {s['allocations_per_request']:6.2f}x  " + " < ".join(frames))
