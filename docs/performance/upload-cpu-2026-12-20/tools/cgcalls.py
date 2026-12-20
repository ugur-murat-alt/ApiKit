#!/usr/bin/env python3
"""Marginal call counts per request for functions matching a regex. Usage: cgcalls.py DIR N REGEX MODE..."""
import re
import sys
from pathlib import Path


def calls(path):
    names, counts, current = {}, {}, None
    for line in open(path, errors="replace"):
        if line.startswith(("cfn=", "cfni=")):
            m = re.match(r"cfni?=\((\d+)\)(?: (.*))?", line.strip())
            if m.group(2):
                names[m.group(1)] = m.group(2)
            current = names.get(m.group(1))
        elif line.startswith(("fn=",)):
            m = re.match(r"fn=\((\d+)\)(?: (.*))?", line.strip())
            if m and m.group(2):
                names[m.group(1)] = m.group(2)
        elif line.startswith("calls=") and current:
            counts[current] = counts.get(current, 0) + int(line.split("=")[1].split()[0])
    return counts


directory, n, pattern, modes = Path(sys.argv[1]), int(sys.argv[2]), re.compile(sys.argv[3]), sys.argv[4:]
table = {}
for mode in modes:
    a, b = calls(directory / f"{mode}-{n}.cg"), calls(directory / f"{mode}-{2 * n}.cg")
    for key in set(a) | set(b):
        if pattern.search(key):
            table.setdefault(key, {})[mode] = (b.get(key, 0) - a.get(key, 0)) / n
for key, row in sorted(table.items(), key=lambda kv: -max(kv[1].values())):
    if max(abs(v) for v in row.values()) >= 0.5:
        print("  ".join(f"{row.get(m, 0):7.1f}" for m in modes), " ", key[:140])
print("columns:", modes)
