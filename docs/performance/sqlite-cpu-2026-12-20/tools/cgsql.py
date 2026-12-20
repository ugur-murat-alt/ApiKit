#!/usr/bin/env python3
"""Callgrind with --separate-threads=yes for the /sql scenario, N and 2N requests, using the
repository harness (run.Server, run.instrument_requests: 100 warmup + N requests, one keep-alive client).
Usage: cgsql.py BENCH_DIR OUTDIR N VALGRIND_PREFIX label=binary [...]"""
import sys, os
from pathlib import Path
bench = Path(sys.argv[1]).resolve()
sys.path.insert(0, str(bench))
import run


def main():
    out, n, vg = Path(sys.argv[2]).resolve(), int(sys.argv[3]), Path(sys.argv[4])
    os.environ["VALGRIND_LIB"] = str(vg / "usr/libexec/valgrind")
    for name, binary in run.variants(sys.argv[5:]):
        for count in (n, 2 * n):
            d = out / f"{name}-n{count}"
            d.mkdir(parents=True, exist_ok=True)
            prefix = [str(vg / "usr/bin/valgrind"), "--tool=callgrind", "--separate-threads=yes", "--error-exitcode=97",
                      f"--callgrind-out-file={d}/cg.out"]
            with run.Server(binary, d, resources=0, prefix=prefix, timeout_ms=10000, active=True) as server:
                run.instrument_requests(server, "/sql", count)
            print(name, count, sorted(p.name for p in d.glob("cg.out*")), flush=True)


if __name__ == "__main__":
    main()
