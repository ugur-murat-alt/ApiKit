#!/usr/bin/env python3
"""Parse callgrind outputs (per-thread files) into per-function self and inclusive Ir.
Library + CLI:  cgparse.py DIR N   -> per thread-class marginal totals per request"""
import re, sys, glob
from pathlib import Path


def parse(path):
    names, self_ir, incl, calls = {}, {}, {}, {}
    fn = None
    pending = None
    cfn = None
    cur_ncalls = 0
    for line in open(path, errors="replace"):
        line = line.rstrip("\n")
        if not line:
            continue
        if line.startswith(("fn=", "cfn=")):
            kind, rest = line.split("=", 1)
            m = re.match(r"\((\d+)\)(?: (.*))?$", rest)
            if m.group(2):
                names[m.group(1)] = m.group(2)
            nm = names[m.group(1)]
            if kind == "fn":
                fn = nm
                self_ir.setdefault(fn, 0)
                incl.setdefault(fn, 0)
            else:
                cfn = nm
        elif line.startswith("calls="):
            pending = True
            cur_ncalls = int(line.split("=", 1)[1].split()[0])
        elif line[0].isdigit() or line[0] in "+-*":
            parts = line.split()
            cost = int(parts[1]) if len(parts) > 1 else 0
            if pending:
                incl[fn] += cost
                calls[(fn, cfn)] = calls.get((fn, cfn), 0) + cur_ncalls
                pending = False
            else:
                self_ir[fn] += cost
                incl[fn] += cost
        elif line.startswith(("cfi=", "cfl=", "fl=", "fi=", "fe=", "ob=", "cob=")):
            m = re.match(r"c?f[ile]=\((\d+)\)(?: (.*))?$", line)
            if m and m.group(2):
                names[m.group(1)] = m.group(2)
            m = re.match(r"c?ob=\((\d+)\)(?: (.*))?$", line)
            if m and m.group(2):
                names[m.group(1)] = m.group(2)
    return self_ir, incl, calls


def classify(self_ir):
    keys = " ".join(self_ir)
    if "sqlite3_step" in keys:
        return "sqlite_worker"
    if "multi_thread::worker::run" in keys:
        return "tokio_worker"
    return "other"


def load(directory):
    res = {}
    for f in sorted(glob.glob(str(Path(directory) / "cg.out*"))):
        s, i, c = parse(f)
        cls = classify(s)
        agg = res.setdefault(cls, ({}, {}, {}))
        for k, v in s.items():
            agg[0][k] = agg[0].get(k, 0) + v
        for k, v in i.items():
            agg[1][k] = agg[1].get(k, 0) + v
        for k, v in c.items():
            agg[2][k] = agg[2].get(k, 0) + v
    return res


if __name__ == "__main__":
    d, n = Path(sys.argv[1]), int(sys.argv[2])
    for name in sys.argv[3:]:
        a, b = load(d / f"{name}-n{n}"), load(d / f"{name}-n{2*n}")
        for cls in sorted(set(a) | set(b)):
            sa, sb = sum(a.get(cls, ({},))[0].values()), sum(b.get(cls, ({},))[0].values())
            print(f"{name:6s} {cls:14s} total Ir {sa:>14,} -> {sb:>14,}  marginal/request {(sb - sa) / n:>12,.0f}")
