#!/usr/bin/env python3
"""Paired A/B/A/B comparison of the /sql active scenario using the repository harness
(benchmarks/run.py: Server, measure, balanced_order) unchanged. Adds per-run
/proc loadavg before/after, process utime/stime in ticks and per-thread CPU by thread name.

Usage: sqlcmp.py BENCH_DIR OUT.jsonl TRIALS SECONDS WARMUP PATH label=binary [label=binary ...]
"""
import json, os, re, sys, time
from pathlib import Path

bench = Path(sys.argv[1]).resolve()
sys.path.insert(0, str(bench))
import run  # repository harness

out, trials, seconds, warmup, path = Path(sys.argv[2]), int(sys.argv[3]), float(sys.argv[4]), float(sys.argv[5]), sys.argv[6]
specs = run.variants(sys.argv[7:])
TICK = os.sysconf("SC_CLK_TCK")
snaps = []
_orig = run.process_usage


def thread_snapshot(pid):
    rows = {}
    for task in Path(f"/proc/{pid}/task").iterdir():
        try:
            comm = (task / "comm").read_text().strip()
            stat = (task / "stat").read_text().rsplit(")", 1)[1].split()
        except FileNotFoundError:
            continue
        rows[task.name] = {"comm": comm, "utime": int(stat[11]), "stime": int(stat[12])}
    return rows


def patched(pid):
    value = _orig(pid)
    stat = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    value.update(utime=int(stat[11]), stime=int(stat[12]), threads=thread_snapshot(pid),
                 ctxt=ctx(pid))
    snaps.append(value)
    return value


def ctx(pid):
    vol = invol = 0
    for task in Path(f"/proc/{pid}/task").iterdir():
        try:
            text = (task / "status").read_text()
        except FileNotFoundError:
            continue
        vol += int(re.search(r"^voluntary_ctxt_switches:\s+(\d+)", text, re.M).group(1))
        invol += int(re.search(r"^nonvoluntary_ctxt_switches:\s+(\d+)", text, re.M).group(1))
    return [vol, invol]


run.process_usage = patched


def group(name):
    if name.startswith("sqlx-sqlite"):
        return "sqlite_worker"
    if "worker" in name or name.startswith("tokio"):
        return "tokio_workers"
    return "other"


def main():
    for trial in range(trials):
        for name, binary in run.balanced_order(specs, trial):
            directory = out.parent / (out.stem + "-dirs") / f"t{trial}-{name}"
            load0 = Path("/proc/loadavg").read_text().split()[:3]
            with run.Server(binary, directory, active=True) as server:
                run.measure(server, path, warmup, 16, 2, directory / "warmup")
                snaps.clear()
                row = run.measure(server, path, seconds, 16, 2, directory / "measurement")
                first, last = snaps[0], snaps[-1]
                threads = {}
                for tid, info in last["threads"].items():
                    base = first["threads"].get(tid, {"utime": 0, "stime": 0})
                    g = group(info["comm"])
                    entry = threads.setdefault(g, {"user_s": 0.0, "sys_s": 0.0, "n": 0})
                    entry["user_s"] += (info["utime"] - base["utime"]) / TICK
                    entry["sys_s"] += (info["stime"] - base["stime"]) / TICK
                    entry["n"] += 1
                n = row["successes"]
                record = {"trial": trial, "variant": name, "path": path, "load_before": load0,
                          "load_after": Path("/proc/loadavg").read_text().split()[:3],
                          "successes": n, "rps": row["success_requests_per_second"],
                          "cpu_us_per_req": row["server_cpu_us_per_request"],
                          "user_us_per_req": (last["utime"] - first["utime"]) / TICK * 1e6 / n,
                          "sys_us_per_req": (last["stime"] - first["stime"]) / TICK * 1e6 / n,
                          "threads_us_per_req": {g: {"user": v["user_s"] * 1e6 / n, "sys": v["sys_s"] * 1e6 / n, "n": v["n"]} for g, v in threads.items()},
                          "ctx_per_req": [(last["ctxt"][i] - first["ctxt"][i]) / n for i in (0, 1)],
                          "p50_ms": row["p50_ms"], "p99_ms": row["p99_ms"],
                          "rss_end": row["rss_end_bytes"], "client_cpu_pct": row["client_cpu_percent_allocated_workers"]}
            with out.open("a") as handle:
                handle.write(json.dumps(record) + "\n")
            print(name, trial, f"{record['rps']:.0f} rps {record['cpu_us_per_req']:.2f} us/req load {record['load_before'][0]}->{record['load_after'][0]}", flush=True)


if __name__ == '__main__':
    main()
