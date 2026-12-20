#!/usr/bin/env python3
"""Marginal Ir/request (N=300 vs 600) per stage, inclusive of callees, from per-thread callgrind files.
Usage: cgstages.py DIR N label..."""
import re, sys
from pathlib import Path
from cgparse import load
STAGES = [  # (label, regex on function name, which Ir: incl|self, thread class)
 ("sqlite worker thread total (query execution: sqlite3_* + sqlx-sqlite)", None, "total", "sqlite_worker"),
 ("  of which sqlite3_step self+callees", r"^sqlite3_step$", "incl", "sqlite_worker"),
  ("tokio worker total", None, "total", "tokio_worker"),
 ("  malloc/free (self)", r"^(malloc|free|realloc|calloc|_int_malloc|_int_free|cfree|tcache)", "self", "tokio_worker"),
 ("  memcpy/memmove/memset (self)", r"^__mem(cpy|move|set)|^memcpy|^memmove", "self", "tokio_worker"),
]
def val(res, cls, rx, kind):
    if cls not in res: return 0
    s, i, _ = res[cls]
    if kind == "total": return sum(s.values())
    src = i if kind == "incl" else s
    # inclusive: take the max single matching function per pattern group would double count; sum distinct top-level matches is wrong too -> use sum of self for matched names (self) or sum of incl of matched (upper bound w/ nesting)
    return sum(v for k, v in src.items() if re.search(rx, k))
d, n = Path(sys.argv[1]), int(sys.argv[2])
labels = sys.argv[3:]
data = {l: (load(d / f"{l}-n{n}"), load(d / f"{l}-n{2*n}")) for l in labels}
print(f"{'stage (Ir per request, marginal)':72s}" + "".join(f"{l:>12s}" for l in labels) + f"{'diff':>10s}")
for label, rx, kind, cls in STAGES:
    vals = [(val(data[l][1], cls, rx, kind) - val(data[l][0], cls, rx, kind)) / n for l in labels]
    print(f"{label:72s}" + "".join(f"{v:12,.0f}" for v in vals) + f"{vals[-1]-vals[0]:+10,.0f}")
