#!/usr/bin/env python3
"""Paired analysis of ab_runner.py output. usage: analyze.py main.jsonl [calib.jsonl] > summary.json (also prints tables)."""
import json, math, random, statistics, sys, collections

def quantile(v, q):
    v = sorted(v); i = (len(v) - 1) * q; lo = math.floor(i); hi = math.ceil(i)
    return v[lo] + (v[hi] - v[lo]) * (i - lo)

def effect(ref, cand, seed=1729, resamples=10000):
    """Same estimator as benchmarks/run.py paired_effect: median of paired percent changes, percentile bootstrap."""
    eff = [100 * (c / r - 1) for r, c in zip(ref, cand)]
    rng = random.Random(seed)
    dist = [statistics.median(rng.choices(eff, k=len(eff))) for _ in range(resamples)]
    return {"effects": [round(e, 2) for e in eff], "n": len(eff), "median_pct": statistics.median(eff), "mean_pct": statistics.fmean(eff),
            "ci95": [quantile(dist, .025), quantile(dist, .975)], "pos": sum(e > 0 for e in eff)}

PHASES = ("producer_transaction_and_envelope", "claim_and_envelope_assertion", "local_receiver_receipt_transaction", "settlement", "status_readback_and_assertions")

def load(path):
    return [json.loads(l) for l in open(path)]

def check(r):
    """Consistency verdict for one run; returns list of failures."""
    bad = []
    total = r["ops"] + r["warmup"]
    if r["exit"] != 0: return ["exit %s" % r["exit"]]
    obs = r["probe"]["observation"]
    want = {"business_rows": total, "verified_receiver_receipts": total, "delivered_outbox_rows": total,
            "retained_outbox_rows": total, "nonterminal_or_failed_rows": 0}
    if obs["completed_including_warmup"] != want: bad.append("probe counts %s" % obs["completed_including_warmup"])
    if obs["measurement"]["completed_operations"] != r["ops"]: bad.append("completed_operations")
    if not obs.get("owned_schema_absent_after_shutdown"): bad.append("schema not absent (probe)")
    if r["fixture_schemas_left"] != 0: bad.append("fixture schema left (independent)")
    calls = {}
    for s in r["statements"]:
        q = s["query"]
        for key in ("INSERT INTO business", "INSERT INTO receipts", "INSERT INTO apikit_outbox_records_v1", "WITH inserted AS (INSERT INTO apikit_outbox_records_v1", "WITH candidates", "UPDATE apikit_outbox_records_v1 SET"):
            if q.startswith(key):
                kk = "outbox insert" if "apikit_outbox_records_v1" in key and "UPDATE" not in key and "candidates" not in key else key
                calls[kk] = calls.get(kk, 0) + s["calls"]
    for key, n in calls.items():
        if n != total: bad.append("pg_stat_statements %s calls %d != %d" % (key, n, total))
    if len(calls) != 5: bad.append("unexpected statement set %s" % sorted(calls))
    if not r["backends_idle_before_after"]: bad.append("backend not idle at snapshot")
    return bad

def metrics(r):
    total = r["ops"] + r["warmup"]
    obs = r["probe"]["observation"]; m = obs["measurement"]
    out = {"wall_us_op": m["ns_per_completed_operation"] / 1000}
    for p in PHASES: out["ph_" + p.split("_")[0]] = obs["measured_phase_wall_ns"][p] / r["ops"] / 1000
    a = r["app"]
    out["app_cpu_us_run"] = (a["utime_s"] + a["stime_s"]) * 1e6
    out["app_user_us_run"] = a["utime_s"] * 1e6; out["app_sys_us_run"] = a["stime_s"] * 1e6
    c = r["db_cpu_us"]
    out["db_cpu_us_run"] = c["usage_usec"]; out["db_user_us_run"] = c["user_usec"]; out["db_sys_us_run"] = c["system_usec"]
    out["db_wbytes_run"] = r["db_io"]["wbytes"]; out["db_wios_run"] = r["db_io"]["wios"]
    for k in ("wal_bytes", "wal_records", "wal_fpi", "wal_sync", "wal_write"): out[k + "_run"] = r["wal"][k]
    out["stmt_exec_ms_run"] = sum(s["exec_ms"] for s in r["statements"])
    out["wall_process_s"] = r["wall_s"]
    out["load1_before"] = float(r["load_before"][0])
    return out, total

def per_op_table(rows, calib, label):
    pass

def main():
    main_rows = load(sys.argv[1]); calib_rows = load(sys.argv[2]) if len(sys.argv) > 2 else []
    res = {"consistency": {}, "pairs": {}, "medians": {}, "marginal": {}}
    labels = sorted({r["label"] for r in main_rows})
    bad_total = 0
    for series, rows in (("main", main_rows), ("calib", calib_rows)):
        n_bad = [(r["round"], r["label"], check(r)) for r in rows if check(r)]
        res["consistency"][series] = {"runs": len(rows), "failed": len(n_bad), "failures": n_bad[:20]}
    by = collections.defaultdict(dict)
    for r in main_rows:
        if check(r): continue
        met, total = metrics(r); by[r["round"]][r["label"]] = met
    rounds = sorted(k for k, v in by.items() if len(v) == len(labels))
    res["rounds_complete"] = len(rounds)
    keys = list(next(iter(by[rounds[0]].values())).keys())
    # per-op normalisation of run-level totals: marginal cost uses calibration series
    cal = collections.defaultdict(lambda: collections.defaultdict(list))
    for r in calib_rows:
        if check(r): continue
        met, total = metrics(r); [cal[r["label"]][k].append(v) for k, v in met.items()]
    ops_main = main_rows[0]["ops"] + main_rows[0]["warmup"]; ops_cal = calib_rows[0]["ops"] + calib_rows[0]["warmup"] if calib_rows else None
    def per_op(label, k, v):
        """run-level total -> per completed op incl. warmup (whole process incl. setup)."""
        return v / ops_main
    def marginal(label, k, v):
        if not ops_cal: return None
        base = statistics.median(cal[label][k])
        return (v - base) / (ops_main - ops_cal)
    runkeys = [k for k in keys if k.endswith("_run")]
    flat = {}   # round -> label -> metric dict (derived)
    for rd in rounds:
        flat[rd] = {}
        for lab in labels:
            m = dict(by[rd][lab])
            for k in runkeys:
                m[k[:-4] + "_per_op_whole"] = per_op(lab, k, m[k])
                mg = marginal(lab, k, m[k])
                if mg is not None: m[k[:-4] + "_per_op_marginal"] = mg
            flat[rd][lab] = m
    dkeys = [k for k in next(iter(flat[rounds[0]].values())) if not k.endswith("_run") and k not in ("wall_process_s",)]
    for lab in labels:
        res["medians"][lab] = {k: statistics.median(flat[rd][lab][k] for rd in rounds) for k in dkeys}
    # synthetic reference: mean of the two HEAD labels in each round
    for rd in rounds:
        h = [flat[rd][l] for l in labels if l.startswith("head")]
        flat[rd]["head(A+B)/2"] = {k: statistics.fmean(x[k] for x in h) for k in dkeys}
    pairs = [("headA", "headB"), ("headA", "d88"), ("headB", "d88"), ("headA", "ee4"), ("headB", "ee4"), ("d88", "ee4"),
             ("head(A+B)/2", "d88"), ("head(A+B)/2", "ee4")]
    for ref, cand in pairs:
        res["pairs"]["%s -> %s" % (ref, cand)] = {}
        for k in dkeys:
            rv = [flat[rd][ref][k] for rd in rounds]; cv = [flat[rd][cand][k] for rd in rounds]
            if any(x <= 0 for x in rv + cv): continue
            res["pairs"]["%s -> %s" % (ref, cand)][k] = effect(rv, cv)
    # load relation
    wl = [(flat[rd][l]["load1_before"], flat[rd][l]["wall_us_op"]) for rd in rounds for l in labels]
    xs, ys = zip(*wl); mx, my = statistics.fmean(xs), statistics.fmean(ys)
    res["wall_vs_load1_corr"] = sum((x - mx) * (y - my) for x, y in wl) / math.sqrt(sum((x - mx) ** 2 for x in xs) * sum((y - my) ** 2 for y in ys))
    res["load1_before_range"] = [min(xs), max(xs)]
    res["per_round_wall_us_op"] = {rd: {l: round(flat[rd][l]["wall_us_op"], 1) for l in labels} for rd in rounds}
    json.dump(res, sys.stdout, indent=1)

main()
