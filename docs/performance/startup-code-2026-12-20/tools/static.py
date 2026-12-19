#!/usr/bin/env python3
"""Static .text size by origin/module for two binaries, and fault-around window stats.

Usage: static.py CANDIDATE_BIN BASELINE_BIN [RESULTS.json CAND_NAME BASE_NAME]
"""
import json
import statistics
import sys

from measure import Attributor

PAGE = 4096


def text_breakdown(binary):
    attributor = Attributor(binary)
    text = [s for s in attributor.sections if s[2] == ".text"][0]
    origin, module = {}, {}
    for start, stop, crate, mod, org in attributor.symbols:
        if start >= text[0] and stop <= text[1]:
            origin[org] = origin.get(org, 0) + stop - start
            module[mod] = module.get(mod, 0) + stop - start
    return (text[1] - text[0]) / 1024, origin, module


cand, base = sys.argv[1], sys.argv[2]
ct, co, cm = text_breakdown(cand)
bt, bo, bm = text_breakdown(base)
print(f".text KiB: candidate {ct:.1f} baseline {bt:.1f} diff {ct - bt:+.1f}")
for title, a, b, limit in (("origin", co, bo, 16), ("module", cm, bm, 30)):
    rows = sorted((((a.get(k, 0) - b.get(k, 0)) / 1024, k, a.get(k, 0) / 1024, b.get(k, 0) / 1024)
                   for k in set(a) | set(b)), key=lambda r: -abs(r[0]))
    print(f"-- static .text by {title}: sum diff {sum(r[0] for r in rows):+.1f}")
    for diff, key, x, y in rows[:limit]:
        print(f"   {diff:+8.1f}  {key:40s} {x:8.1f} {y:8.1f}")

if len(sys.argv) > 3:
    data = json.load(open(sys.argv[3]))
    for name in sys.argv[4:6]:
        meta = data["meta"][name]
        seg = [s for s in meta["segments"] if "E" in s["flags"]][0]
        lo, hi = seg["vaddr"] // PAGE, (seg["vaddr"] + seg["filesz"] + PAGE - 1) // PAGE
        for point in ("listen", "load"):
            full, total, partial_present = [], [], []
            for run in data["results"][name]:
                pages = {p // PAGE for p in run["points"][point]["present_pages"] if lo <= p // PAGE < hi}
                windows = {}
                for page in range(lo, hi):
                    windows.setdefault(page // 16, []).append(page in pages)
                touched = [w for w in windows.values() if any(w)]
                full.append(sum(all(w) for w in touched))
                total.append(len(windows))
                partial_present.append(sum(sum(w) for w in touched if not all(w)))
            print(f"{name} {point}: 64 KiB windows in exec segment {statistics.median(total)}, "
                  f"fully resident {statistics.median(full)}, pages in partially resident windows {statistics.median(partial_present)}")
