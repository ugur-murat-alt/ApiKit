#!/usr/bin/env python3
"""Interleaved Outbox probe runs against ONE disposable Docker PostgreSQL, with separate
application (rusage) and PostgreSQL (container cgroup, pg_stat_*) accounting per run.

The probe binaries are the unchanged benchmarks `runtime_cost_probe --scenario outbox-postgres`
(benchmarks/run_outbox_probe.py's measured program). This script replaces only the controller,
because the original controller starts a native postgres cluster and samples no server CPU.

usage: ab_runner.py --container NAME --pw-file F --port 55437 --out FILE.jsonl
         --variant label=/path/to/probe ... --rounds N --ops 1000 --warmup 10 [--seed-order k]
Each round runs every label once, order = balanced rotation/reversal (as run.balanced_order).
"""
import argparse, json, os, re, subprocess, sys, time, resource
import psycopg

def loadavg(): return open("/proc/loadavg").read().split()[:3]
def balanced_order(values, trial):
    values = list(values)
    if (trial // len(values)) % 2: values.reverse()
    o = trial % len(values)
    return values[o:] + values[:o]

def cgroup_dir(container):
    cid = subprocess.check_output(["docker", "inspect", container, "--format", "{{.Id}}"], text=True).strip()
    return f"/sys/fs/cgroup/system.slice/docker-{cid}.scope"

def kv(path):
    d = {}
    for line in open(path):
        p = line.split()
        if len(p) == 2: d[p[0]] = int(p[1])
        elif len(p) > 2 and "=" in p[1]:   # io.stat: dev k=v ...
            for t in p[1:]:
                k, v = t.split("="); d[k] = d.get(k, 0) + int(v)
    return d

def aux_ticks(cg):
    """user+system ticks of the long-lived postgres processes, by role (backends excluded)."""
    out = {}
    for pid in open(cg + "/cgroup.procs").read().split():
        try:
            cmd = open(f"/proc/{pid}/cmdline").read().replace("\0", " ").strip()
            st = open(f"/proc/{pid}/stat").read()
        except OSError: continue
        m = re.match(r"postgres: (checkpointer|background writer|walwriter|autovacuum launcher|logical replication launcher)", cmd)
        if not m: continue
        f = st[st.rindex(")") + 2:].split()
        out[m.group(1)] = (int(f[11]), int(f[12]))
    return out

def snap(cg, conn):
    cur = conn.cursor()
    cur.execute("select wal_records, wal_fpi, wal_bytes, wal_write, wal_sync from pg_stat_wal")
    w = cur.fetchone()
    cur.execute("select xact_commit, xact_rollback, blks_read, blks_hit, tup_inserted, tup_updated, tup_deleted from pg_stat_database where datname='postgres'")
    d = cur.fetchone()
    cur.execute("select num_timed, num_requested from pg_stat_checkpointer") if False else None
    cur.execute("select checkpoints_timed, checkpoints_req, buffers_checkpoint, buffers_backend, buffers_backend_fsync from pg_stat_bgwriter")
    b = cur.fetchone()
    return {"cpu": kv(cg + "/cpu.stat"), "io": kv(cg + "/io.stat"), "aux": aux_ticks(cg),
            "wal": dict(zip(("wal_records", "wal_fpi", "wal_bytes", "wal_write", "wal_sync"), map(int, w))),
            "db": dict(zip(("xact_commit", "xact_rollback", "blks_read", "blks_hit", "tup_inserted", "tup_updated", "tup_deleted"), map(int, d))),
            "bgw": dict(zip(("ckpt_timed", "ckpt_req", "buf_ckpt", "buf_backend", "buf_backend_fsync"), map(int, b)))}

def idle_wait(conn, timeout=5.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        cur = conn.cursor()
        cur.execute("select count(*) from pg_stat_activity where backend_type='client backend' and pid<>pg_backend_pid()")
        if cur.fetchone()[0] == 0: return True
        time.sleep(0.02)
    return False

def delta(a, b):
    return {k: b[k] - a.get(k, 0) for k in b if isinstance(b[k], int)}

def run_one(label, binary, args, env, conn, cg, ticks):
    cur = conn.cursor()
    cur.execute("select pg_stat_statements_reset()")
    idle_wait(conn)
    l0 = loadavg(); s0 = snap(cg, conn)
    cmd = [binary, "--scenario", "outbox-postgres", "--operations", str(args.ops), "--warmup", str(args.warmup),
           "--deadline-seconds", "120", "--allow-disposable-postgres", "true"]
    t0 = time.monotonic()
    p = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)
    out = p.stdout.read(); err = p.stderr.read()
    _, status, ru = os.wait4(p.pid, 0)
    p.returncode = os.waitstatus_to_exitcode(status)
    wall = time.monotonic() - t0
    settled = idle_wait(conn)
    s1 = snap(cg, conn); l1 = loadavg()
    cur.execute("select query, calls, total_exec_time, rows, shared_blks_hit, shared_blks_read, wal_records, wal_bytes from pg_stat_statements where dbid=(select oid from pg_database where datname='postgres') and query not like '%pg_stat_%' order by total_exec_time desc")
    stmts = [{"query": q[:160], "calls": c, "exec_ms": round(t, 3), "rows": r, "hit": h, "read": rd, "wal_rec": wr, "wal_bytes": int(wb)} for q, c, t, r, h, rd, wr, wb in cur.fetchall()]
    cur.execute("select count(*) from pg_namespace where nspname like 'fixture\\_%'")
    leftover = cur.fetchone()[0]
    row = {"label": label, "binary": binary, "exit": p.returncode, "load_before": l0, "load_after": l1,
           "wall_s": wall, "backends_idle_before_after": settled, "fixture_schemas_left": leftover,
           "app": {"utime_s": ru.ru_utime, "stime_s": ru.ru_stime, "maxrss_kb": ru.ru_maxrss,
                   "minflt": ru.ru_minflt, "majflt": ru.ru_majflt, "nvcsw": ru.ru_nvcsw, "nivcsw": ru.ru_nivcsw,
                   "inblock": ru.ru_inblock, "oublock": ru.ru_oublock},
           "db_cpu_us": delta(s0["cpu"], s1["cpu"]), "db_io": delta(s0["io"], s1["io"]),
           "db_aux_ticks": {k: [s1["aux"][k][0] - s0["aux"].get(k, (0, 0))[0], s1["aux"][k][1] - s0["aux"].get(k, (0, 0))[1]] for k in s1["aux"]},
           "ticks_per_s": ticks, "wal": delta(s0["wal"], s1["wal"]), "pgdb": delta(s0["db"], s1["db"]),
           "bgwriter": delta(s0["bgw"], s1["bgw"]), "statements": stmts}
    try: row["probe"] = json.loads(out)
    except Exception: row["probe_stdout_head"] = out[:300].decode(errors="replace"); row["probe_stderr_head"] = err[:300].decode(errors="replace")
    return row

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--container", required=True); ap.add_argument("--pw-file", required=True)
    ap.add_argument("--port", type=int, default=55437); ap.add_argument("--out", required=True)
    ap.add_argument("--variant", action="append", required=True)
    ap.add_argument("--rounds", type=int, default=24); ap.add_argument("--ops", type=int, default=1000)
    ap.add_argument("--warmup", type=int, default=10); ap.add_argument("--series", default="main")
    ap.add_argument("--first-round", type=int, default=0)
    args = ap.parse_args()
    pw = open(args.pw_file).read().strip()
    url = f"postgresql://postgres:{pw}@127.0.0.1:{args.port}/postgres"
    env = os.environ.copy(); env["APIKIT_RUNTIME_COST_PG_URL"] = url
    variants = [v.split("=", 1) for v in args.variant]
    cg = cgroup_dir(args.container)
    conn = psycopg.connect(url, autocommit=True)
    ticks = os.sysconf("SC_CLK_TCK")
    with open(args.out, "a") as f:
        for r in range(args.first_round, args.first_round + args.rounds):
            order = balanced_order([v[0] for v in variants], r)
            for pos, label in enumerate(order):
                binary = dict(variants)[label]
                row = run_one(label, binary, args, env, conn, cg, ticks)
                row.update(series=args.series, round=r, position=pos, order=order, ops=args.ops, warmup=args.warmup)
                f.write(json.dumps(row) + "\n"); f.flush()
                obs = (row.get("probe") or {}).get("observation", {})
                ns = obs.get("measurement", {}).get("ns_per_completed_operation")
                print(r, pos, label, "exit", row["exit"], "us/op", None if ns is None else round(ns / 1000, 1),
                      "load", row["load_before"][0], flush=True)
                if row["exit"] != 0: print(row.get("probe_stderr_head"), file=sys.stderr)

if __name__ == "__main__": main()
