#!/usr/bin/env python3
"""Group marginal self Ir per request into categories. Usage: cggroup.py DIR N BASE CANDIDATE [BASE2 CAND2]"""
import re
import sys
from pathlib import Path

from cgdiff_lib import self_ir

GROUPS = [
    ("sha256", r"sha2::"),
    ("memcpy/memmove/memset", r"__mem(cpy|move|set)"),
    ("malloc/free", r"^(malloc|free|realloc|calloc|_int_|tcache|malloc_consolidate|unlink_chunk)"),
    ("cancellation token", r"cancellation_token|WaitForCancellation"),
    ("tokio Notify", r"tokio::sync::notify"),
    ("timer/Sleep/clock", r"tokio::time|time::entry|runtime::time|clock_gettime|Timespec|Instant>::now|SystemTime"),
    ("byte semaphores", r"semaphore"),
    ("apikit byte_streams", r"apikit::byte_streams"),
    ("apikit operation", r"apikit_core::operation"),
    ("apikit request/app", r"apikit::(request|app|server|endpoint|contract|error|cors)|apikit_core::"),
    ("http headers", r"http::header|HeaderMap|HeaderValue|HeaderName"),
    ("uuid/trace ids", r"uuid|rand|trace_context|getrandom"),
    ("hyper", r"hyper"),
    ("axum/tower", r"axum|tower"),
    ("tokio runtime/io", r"tokio::|mio::"),
    ("fixture", r"byte_streams_bench"),
]


def group(name):
    for label, pattern in GROUPS:
        if re.search(pattern, name):
            return label
    return "other"


def marginal(directory, n, mode):
    a, b = self_ir(directory / f"{mode}-{n}.cg"), self_ir(directory / f"{mode}-{2 * n}.cg")
    out = {}
    for key in set(a) | set(b):
        g = group(key)
        out[g] = out.get(g, 0) + (b.get(key, 0) - a.get(key, 0)) / n
    return out


directory, n = Path(sys.argv[1]), int(sys.argv[2])
pairs = list(zip(sys.argv[3::2], sys.argv[4::2]))
data = {mode: marginal(directory, n, mode) for pair in pairs for mode in pair}
labels = [label for label, _ in GROUPS] + ["other"]
print(f"{'group':24s}" + "".join(f"{b+' -> '+c:>40s}" for b, c in pairs))
for label in labels:
    print(f"{label:24s}" + "".join(
        f"{data[b].get(label, 0):>14,.0f} {data[c].get(label, 0):>12,.0f} {data[c].get(label, 0) - data[b].get(label, 0):>+12,.0f}"
        for b, c in pairs))
print(f"{'TOTAL':24s}" + "".join(
    f"{sum(data[b].values()):>14,.0f} {sum(data[c].values()):>12,.0f} {sum(data[c].values()) - sum(data[b].values()):>+12,.0f}"
    for b, c in pairs))
