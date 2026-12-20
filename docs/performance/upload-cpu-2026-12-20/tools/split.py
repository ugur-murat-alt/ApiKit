#!/usr/bin/env python3
"""Chunked upload (or KIND=known download): per-request process CPU, user/system ticks,
faults and context switches per mode, balanced rotation, fresh server per run.

Reuses benchmarks/run_byte_streams.py (server, workload, process CPU clock). Usage:
  [KIND=upload|known] [CONC=4] split.py BINARY OUT TRIALS REQUESTS [SIZE] MODE[@MASK]...
MASK sets APIKIT_ABLATE for the diagnostic build of tools/ablation.patch.
"""
import json
import os
import statistics
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4] / "benchmarks"))
import run_byte_streams as rbs  # noqa: E402

TICK = os.sysconf("SC_CLK_TCK")
ORIGINAL_NS = rbs.process_ns


def counters(pid):
    stat = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    result = {"utime": int(stat[11]) / TICK, "stime": int(stat[12]) / TICK,
              "minflt": int(stat[7]), "majflt": int(stat[9]), "vcsw": 0, "ivcsw": 0,
              "cpu_ns": ORIGINAL_NS(pid) / 1e9}
    for task in Path(f"/proc/{pid}/task").iterdir():
        for line in (task / "status").read_text().splitlines():
            if line.startswith("voluntary_ctxt_switches:"):
                result["vcsw"] += int(line.split()[1])
            elif line.startswith("nonvoluntary_ctxt_switches:"):
                result["ivcsw"] += int(line.split()[1])
    return result


def main():
    binary, out = Path(sys.argv[1]).resolve(), Path(sys.argv[2])
    trials, requests = int(sys.argv[3]), int(sys.argv[4])
    size = int(sys.argv[5]) if sys.argv[5].isdigit() else None
    modes = sys.argv[6:] if size is not None else sys.argv[5:]
    size = 65536 if size is None else size
    out.mkdir(parents=True, exist_ok=False)
    allowed = sorted(os.sched_getaffinity(0))
    server_cpus, client_cpus = allowed[:2], allowed[2:4]
    os.sched_setaffinity(0, client_cpus)
    rows = []
    for trial in range(trials):
        order = modes[trial % len(modes):] + modes[:trial % len(modes)]
        for mode in order:
            load_before = Path("/proc/loadavg").read_text().split()[0]
            server_mode, _, mask = mode.partition("@")
            os.environ["APIKIT_ABLATE"] = mask or "0"
            with rbs.server(binary, server_mode, out / f"t{trial}-{mode}", server_cpus) as (process, port, _):
                marks = []

                # workload() samples process_ns exactly twice: after warmup and after the load.
                def process_ns(pid):
                    marks.append(counters(pid))
                    return int(marks[-1]["cpu_ns"] * 1e9)
                rbs.process_ns = process_ns
                try:
                    rbs.workload(process, port, os.environ.get("KIND", "upload"), size, requests, int(os.environ.get("CONC", "4")), mode=server_mode)
                finally:
                    rbs.process_ns = ORIGINAL_NS
                if len(marks) != 2:
                    raise RuntimeError("expected two CPU samples")
                marks = {"before": marks[0], "after": marks[1]}
            before, after = marks["before"], marks["after"]
            delta = {key: (after[key] - before[key]) / requests for key in before}
            delta.update(mode=mode, trial=trial, load=load_before)
            rows.append(delta)
            print(f"t{trial} {mode:17s} cpu {delta['cpu_ns']*1e6:7.2f}us user {delta['utime']*1e6:7.2f} "
                  f"sys {delta['stime']*1e6:7.2f} minflt {delta['minflt']:6.2f} vcsw {delta['vcsw']:5.2f} "
                  f"ivcsw {delta['ivcsw']:5.2f} load {load_before}", flush=True)
    (out / "split.json").write_text(json.dumps(rows, indent=1))
    print("\nmedians per request")
    for mode in modes:
        values = [r for r in rows if r["mode"] == mode]
        med = {k: statistics.median(r[k] for r in values) for k in ("cpu_ns", "utime", "stime", "minflt", "vcsw", "ivcsw")}
        print(f"{mode:17s} cpu {med['cpu_ns']*1e6:7.2f}us user {med['utime']*1e6:7.2f} sys {med['stime']*1e6:7.2f} "
              f"minflt {med['minflt']:6.2f} vcsw {med['vcsw']:5.2f} ivcsw {med['ivcsw']:5.2f}")


main()
