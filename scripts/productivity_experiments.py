#!/usr/bin/env python3
"""Prepare and record independent, frozen consumer maintenance experiments.

This is a coordinator, not an agent or token estimator. Use separate worker
sessions and supply actual collector events. Missing telemetry stays unknown.
"""
from __future__ import annotations

import argparse
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import platform
import re
import shutil
import signal
import statistics
import subprocess
import sys
import tarfile
import time

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
ASSETS = ROOT / "examples/developer-productivity/experiments"
HEX = re.compile(r"[0-9a-f]{64}")
MAX_LOG = 16 * 1024 * 1024
IDENTITY_TASK = "identity-preferences-summary-v1"
SHARED_INPUTS = {
    "sqlite_crud": ["examples/developer-productivity/domain", "examples/developer-productivity/acceptance.rs"],
    "enterprise": ["examples/orders-inventory/domain", "examples/orders-inventory/migrations",
                   "examples/orders-inventory/scripts/acceptance.py", "examples/orders-inventory/scripts/harness.py"],
    "identity": ["examples/identity-workflow/domain", "examples/identity-workflow/session",
                 "examples/identity-workflow/support", "examples/identity-workflow/fixtures",
                 "examples/identity-workflow/scripts/acceptance.py",
                 "examples/identity-workflow/scripts/fixture_support.py",
                 "examples/identity-workflow/scripts/clients.py",
                 "examples/identity-workflow/scripts/response_gate.py", "scripts/transport_tls_fixture.py"],
}


def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False).encode()


def digest(value):
    return hashlib.sha256(canonical(value)).hexdigest()


def file_hash(path):
    checksum = hashlib.sha256()
    with Path(path).open("rb") as source:
        while block := source.read(1024 * 1024):
            checksum.update(block)
    return checksum.hexdigest()


def read_json(path):
    return json.loads(Path(path).read_text(encoding="utf-8"))


def write_new(path, value):
    with Path(path).open("x", encoding="utf-8") as stream:
        json.dump(value, stream, indent=2, sort_keys=True, allow_nan=False)
        stream.write("\n")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def integer(value):
    return type(value) is int and value >= 0


def git(repo, *args):
    return subprocess.check_output(["git", "-C", str(repo), *args], timeout=60).decode().strip()


def outside_git_tree(path):
    ancestor = path.resolve()
    while not ancestor.exists():
        ancestor = ancestor.parent
    detected = subprocess.run(["git", "-C", str(ancestor), "rev-parse", "--show-toplevel"],
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30, check=False)
    require(detected.returncode != 0, "experiment output must live outside every Git working tree")


def files(root):
    result = {}
    for path in sorted(root.rglob("*")):
        require(not path.is_symlink(), "symlinks are not supported in trial source")
        if path.is_file():
            result[path.relative_to(root).as_posix()] = file_hash(path)
    return result


def clock():
    boot = Path("/proc/sys/kernel/random/boot_id")
    return {"wall_time_ns": time.time_ns(), "monotonic_ns": time.monotonic_ns(),
            "host": platform.node(), "boot": boot.read_text().strip() if boot.exists() else None}


@contextmanager
def locked(run):
    lock = run / ".controller-lock"
    lock.mkdir()  # fail on concurrent controller access; never overwrite a lease
    try:
        yield
    finally:
        lock.rmdir()


def events(run):
    previous = "0" * 64
    result = []
    for index, path in enumerate(sorted((run / "events").glob("*.json")), 1):
        require(path.name == f"{index:06}.json", "event ledger has a missing or unexpected entry")
        event = read_json(path)
        checksum = event.pop("sha256", None)
        require(event.get("sequence") == index and event.get("previous") == previous
                and checksum == digest(event), "event ledger integrity failed")
        event["sha256"] = checksum
        result.append(event)
        previous = checksum
    return result


def append(run, kind, data):
    prior = events(run)
    entry = {"sequence": len(prior) + 1, "previous": prior[-1]["sha256"] if prior else "0" * 64,
             "kind": kind, "clock": clock(), "data": data}
    entry["sha256"] = digest(entry)
    write_new(run / "events" / f"{entry['sequence']:06}.json", entry)
    return entry


def plan_data(path):
    plan = read_json(path)
    checksum = plan.pop("sha256", None)
    require(checksum == digest(plan), "plan integrity failed")
    plan["sha256"] = checksum
    for name, expected in plan["assets"].items():
        require(file_hash(path.parent / "assets" / name) == expected, "frozen task asset changed")
    return plan


def run_data(run):
    metadata = read_json(run / "metadata.json")
    ledger = events(run)
    require(ledger and ledger[0]["kind"] == "prepared"
            and ledger[0]["data"]["metadata_sha256"] == digest(metadata), "run metadata changed")
    plan = plan_data(Path(metadata["plan"]))
    require(plan["sha256"] == metadata["plan_sha256"], "run plan changed")
    require(plan["controller_sha256"] == file_hash(__file__), "use the frozen controller version")
    return metadata, plan, ledger


def active(run):
    metadata, plan, ledger = run_data(run)
    starts = [event for event in ledger if event["kind"] == "started"]
    require(len(starts) == 1 and not any(event["kind"] == "finished" for event in ledger),
            "trial must be started and unfinished")
    now = clock()
    started = starts[0]["clock"]
    require(now["host"] == started["host"] and now["boot"] == started["boot"]
            and now["monotonic_ns"] >= started["monotonic_ns"], "trial host or monotonic clock changed")
    return metadata, plan, ledger, starts[0]


def validate_actor(actor):
    require(actor.get("kind") in ("human", "agent", "observational_agent", "harness_control"), "unknown actor kind")
    for key in ("environment", "hardware", "permissions", "tool_budget", "documentation_policy",
                "initial_context_sha256", "task_timeout_seconds"):
        require(actor.get(key) is not None, f"actor descriptor requires {key}")
    require(HEX.fullmatch(actor["initial_context_sha256"]) is not None, "initial context needs its actual SHA-256")
    require(type(actor["task_timeout_seconds"]) is int
            and 1 <= actor["task_timeout_seconds"] <= 86400, "invalid task time budget")
    if actor["kind"] == "agent":
        for key in ("model", "model_version", "effort", "collector"):
            require(isinstance(actor.get(key), str) and actor[key].strip(), f"agent requires {key}")
    if actor["kind"] == "observational_agent":
        require(isinstance(actor.get("model"), str) and actor["model"].strip(),
                "observational agent requires an observed model label")
        unavailable = actor.get("unavailable_reasons")
        require(isinstance(unavailable, dict) and unavailable,
                "observational agent requires explicit unavailable reasons")
        for key in ("model_version", "effort", "collector"):
            require(key in actor, f"observational agent requires explicit {key}, using null when unavailable")
            value = actor[key]
            require(isinstance(value, str) and value.strip() or value is None
                    and isinstance(unavailable.get(key), str) and unavailable[key].strip(),
                    f"unavailable {key} requires null and its reason")
        require(set(unavailable) == {key for key in ("model_version", "effort", "collector") if actor[key] is None},
                "unavailable reasons must describe exactly the unknown actor fields")
    if actor["kind"] == "human":
        require(bool(actor.get("participant_protocol")), "human participant allocation protocol is required")


def identity_fixture_snapshot(descriptor, repo, references):
    """Freeze public local fixture artifacts, never credentials or service URLs."""
    required = {"source_revision", "fixture_binary", "postgres_bin", "keycloak_archive"}
    require(isinstance(descriptor, dict) and required <= descriptor.keys()
            and not descriptor.keys() - required - {"postgres_share"}, "invalid identity fixture descriptor fields")
    revision = descriptor["source_revision"]
    require(isinstance(revision, str) and re.fullmatch(r"[0-9a-f]{40}", revision) is not None
            and revision in references.values(), "identity fixture source must name an exact planned revision")

    def artifact(value, executable=False):
        require(isinstance(value, dict) and set(value) == {"path", "sha256"}
                and isinstance(value["path"], str) and HEX.fullmatch(value.get("sha256", "")) is not None,
                "identity artifact requires a path and its actual SHA-256")
        path = Path(value["path"])
        require(path.is_absolute() and path.is_file(), "identity fixture artifact is missing or not absolute")
        require(not executable or os.access(path, os.X_OK), "identity fixture binary is not executable")
        require(file_hash(path) == value["sha256"], "identity fixture artifact checksum differs")
        return {"path": str(path.resolve()), "sha256": value["sha256"]}

    pg_bin = Path(descriptor["postgres_bin"])
    require(pg_bin.is_absolute() and pg_bin.is_dir(), "identity PostgreSQL binary directory is missing or not absolute")
    binaries = {}
    for name in ("initdb", "pg_ctl", "postgres", "psql"):
        path = pg_bin / name
        require(path.is_file() and os.access(path, os.X_OK), "required identity PostgreSQL binary is missing")
        binaries[name] = file_hash(path)
    share = descriptor.get("postgres_share")
    if share is not None:
        share = Path(share)
        require(share.is_absolute() and share.is_dir(), "identity PostgreSQL share directory is missing or not absolute")
    return {"schema": "apikit.identity.experiment-fixtures.v1", "source_revision": revision,
            "source_tree": git(repo, "rev-parse", revision + "^{tree}"),
            "fixture_binary": artifact(descriptor["fixture_binary"], executable=True),
            "keycloak_archive": artifact(descriptor["keycloak_archive"]),
            "postgres_bin": str(pg_bin.resolve()), "postgres_binaries": binaries,
            "postgres_share": str(share.resolve()) if share else None,
            "postgres_share_sha256": digest(files(share)) if share else None}


def check_identity_fixtures(frozen):
    for name in ("fixture_binary", "keycloak_archive"):
        artifact = frozen[name]
        path = Path(artifact["path"])
        require(path.is_file() and file_hash(path) == artifact["sha256"], "frozen identity artifact changed or missing")
        require(name != "fixture_binary" or os.access(path, os.X_OK), "frozen identity fixture is not executable")
    for name, checksum in frozen["postgres_binaries"].items():
        path = Path(frozen["postgres_bin"]) / name
        require(path.is_file() and os.access(path, os.X_OK) and file_hash(path) == checksum,
                "frozen identity PostgreSQL binary changed or missing")
    if frozen["postgres_share"] is not None:
        share = Path(frozen["postgres_share"])
        require(share.is_dir() and digest(files(share)) == frozen["postgres_share_sha256"],
                "frozen identity PostgreSQL share changed or missing")


def create_plan(repo, baseline, candidate, output, actor, trials, condition,
                baseline_implementation="axum", candidate_implementation="apikit", task_ids=None, identity_fixtures=None):
    validate_actor(actor)
    require(3 <= trials <= 30, "predeclare between 3 and 30 matched trials per task")
    require(condition in ("cold", "warm"), "cache condition must be cold or warm")
    repo = repo.resolve()
    outside_git_tree(output)
    references = {"baseline": git(repo, "rev-parse", "--verify", baseline + "^{commit}"),
                  "candidate": git(repo, "rev-parse", "--verify", candidate + "^{commit}")}
    scope = read_json(ASSETS / "tasks.json")
    available = scope["tasks"]
    selected = [name for name, task in available.items() if not task.get("opt_in", False)] if task_ids is None else task_ids
    require(selected and len(selected) == len(set(selected)) and all(name in available for name in selected),
            "task selection must name distinct existing tasks")
    tasks = {name: available[name] for name in selected}
    identity = any(task["profile"] == "identity" for task in tasks.values())
    require(identity == (identity_fixtures is not None), "identity task requires its fixture descriptor; other tasks do not accept one")
    frozen_identity = identity_fixture_snapshot(identity_fixtures, repo, references) if identity else None
    # Business inputs and the pre-existing common evaluator must be equal before
    # randomization. Different framework versions remain an explicit dimension.
    for path in dict.fromkeys(path for task in tasks.values() for path in SHARED_INPUTS[task["profile"]]):
        require(git(repo, "rev-parse", references["baseline"] + ":" + path)
                == git(repo, "rev-parse", references["candidate"] + ":" + path),
                "task/domain inputs differ between revisions: " + path)
    output.mkdir(parents=True, exist_ok=False)
    (output / "assets").mkdir()
    asset_names = {"tasks.json"}
    for task in tasks.values():
        asset_names.update((task["brief"], task["acceptance"]))
    for name in sorted(asset_names):
        shutil.copyfile(ASSETS / name, output / "assets" / name)
    runs = []
    for task_index, task_id in enumerate(tasks):
        for trial in range(1, trials + 1):
            # Counterbalance order without learning from prior outcomes.
            order = ["baseline", "candidate"] if (task_index + trial) % 2 else ["candidate", "baseline"]
            for arm in order:
                runs.append({"id": f"{task_id}-{trial:02}-{arm}", "task": task_id, "trial": trial,
                             "arm": arm, "revision": references[arm],
                             "implementation": baseline_implementation if arm == "baseline" else candidate_implementation})
    plan = {"protocol_version": 1, "repository": str(repo), "revisions": references,
            "trees": {arm: git(repo, "rev-parse", sha + "^{tree}") for arm, sha in references.items()},
            "actor": actor, "condition": condition, "trials_per_task": trials, "runs": runs,
            "tasks": tasks, "created": clock(), "controller_sha256": file_hash(__file__),
            "assets": {name: file_hash(output / "assets" / name) for name in sorted(asset_names)},
            "comparison_lane": "direct_axum_consumer" if baseline_implementation == "axum"
            and candidate_implementation == "apikit" else "named_implementation_revision_comparison",
            "measured_productivity": False}
    if actor["kind"] == "observational_agent":
        plan["evidence_qualification"] = "observational_nonqualifying"
        plan["qualifying_productivity_evidence"] = False
    if frozen_identity is not None:
        plan["identity_fixtures"] = frozen_identity
    plan["sha256"] = digest(plan)
    write_new(output / "plan.json", plan)
    return plan


def extract(repo, revision, destination):
    archive = subprocess.Popen(["git", "-C", str(repo), "archive", "--format=tar", revision],
                               stdout=subprocess.PIPE)
    try:
        with tarfile.open(fileobj=archive.stdout, mode="r|") as contents:
            for entry in contents:
                name = PurePosixPath(entry.name)
                require(not name.is_absolute() and ".." not in name.parts
                        and (entry.isfile() or entry.isdir()), "archive contains unsupported path or link")
                target = destination.joinpath(*name.parts)
                if entry.isdir():
                    target.mkdir(parents=True, exist_ok=True)
                else:
                    target.parent.mkdir(parents=True, exist_ok=True)
                    with contents.extractfile(entry) as src, target.open("xb") as dst:
                        shutil.copyfileobj(src, dst)
                    target.chmod(entry.mode & 0o777)
        require(archive.wait(timeout=30) == 0, "git archive failed")
    finally:
        archive.stdout.close()
        if archive.poll() is None:
            archive.kill()
            archive.wait(timeout=5)


def project_workspace(source, task, implementation, assets):
    peer = "axum" if implementation == "apikit" else "apikit"
    # Preserve manifests/lock graphs while removing peer solutions. Placeholder
    # libraries are never used by the frozen single-consumer evaluator.
    for workspace in ("examples/developer-productivity", "examples/orders-inventory", "examples/identity-workflow"):
        package = source / workspace / (peer + "-app") / "src"
        if not package.exists():
            continue
        shutil.rmtree(package)
        package.mkdir()
        (package / "lib.rs").write_text("// Opposite-arm implementation intentionally absent.\n")
        if not workspace.endswith("developer-productivity"):
            (package / "main.rs").write_text("fn main() {}\n")
        measurements = source / workspace / "measurements"
        if measurements.exists():
            shutil.rmtree(measurements)
    current = source / task["workspace"]
    for path in [*list((current / (implementation + "-app") / "src").rglob("*.rs")),
                 *list((current / "domain/src").rglob("*.rs"))]:
        require(task["solution_marker"] not in path.read_text(), "seed already contains the new task route")
    if task["profile"] == "sqlite_crud":
        original = (current / "acceptance.rs").read_text()
        require(original.count("async fn run() -> Value {") == 1, "unexpected original acceptance entry point")
        common = original.split("async fn run() -> Value {", 1)[0]
        # The original helper source (including all 161 checks) is unchanged.
        (current / "acceptance.rs").write_text(
            common + f"\nuse productivity_{implementation} as subject_app;\n"
            + (assets / task["acceptance"]).read_text())


def prepare(plan_path, run_id):
    plan_path = plan_path.resolve()
    plan = plan_data(plan_path)
    spec = next((run for run in plan["runs"] if run["id"] == run_id), None)
    require(spec is not None, "run is not in the predeclared plan")
    run = plan_path.parent / "runs" / run_id
    outside_git_tree(run)
    run.mkdir(parents=True, exist_ok=False)
    for directory in ("events", "source", "attempts", "cache", "evaluator"):
        (run / directory).mkdir()
    task = plan["tasks"][spec["task"]]
    if task["profile"] == "identity":
        check_identity_fixtures(plan["identity_fixtures"])
    extract(plan["repository"], spec["revision"], run / "source")
    project_workspace(run / "source", task, spec["implementation"], plan_path.parent / "assets")
    for name in (task["brief"], task["acceptance"]):
        shutil.copyfile(plan_path.parent / "assets" / name, run / "evaluator" / name)
    if task["profile"] == "identity":
        write_new(run / "evaluator/identity-fixtures.json", plan["identity_fixtures"])
    snapshot = files(run / "source")
    prefix = task["workspace"] + "/"
    editable = [prefix + spec["implementation"] + "-app/src/", prefix + "domain/src/"]
    protected = {path: sha for path, sha in snapshot.items() if not any(path.startswith(p) for p in editable)}
    for path in task.get("frozen_source_paths", []):
        if path in snapshot:
            protected[path] = snapshot[path]
    metadata = {**spec, "plan": str(plan_path), "plan_sha256": plan["sha256"],
                "initial_source_sha256": digest(snapshot), "protected": protected,
                "editable_prefixes": editable, "evaluator": files(run / "evaluator"),
                "cache_environment": {"CARGO_HOME": str(run / "cache/cargo"),
                                      "CARGO_TARGET_DIR": str(run / "cache/target")}}
    write_new(run / "metadata.json", metadata)
    append(run, "prepared", {"metadata_sha256": digest(metadata), "source_sha256": digest(snapshot)})
    return run


def source_state(run, metadata):
    current = files(run / "source")
    for path, checksum in metadata["protected"].items():
        require(current.get(path) == checksum, "protected evaluator/framework input changed: " + path)
    for path in current.keys() - metadata["protected"].keys():
        require(any(path.startswith(prefix) for prefix in metadata["editable_prefixes"]),
                "new file outside task scope: " + path)
    require(files(run / "evaluator") == metadata["evaluator"], "task evaluator changed")
    return digest(current)


def process_identity(pid):
    try:
        fields = Path(f"/proc/{pid}/stat").read_text().rsplit(") ", 1)[1].split()
        return fields[0], int(fields[1]), int(fields[19])
    except (OSError, ValueError, IndexError):
        return None


def descendants(root):
    table = {int(path.parent.name): process_identity(path.parent.name)
             for path in Path("/proc").glob("[0-9]*/stat")}
    family, pending = set(), {root}
    while pending:
        children = {pid for pid, info in table.items() if info and info[1] in pending and pid not in family}
        family.update(children)
        pending = children
    require(len(family) <= 4096, "owned descendant observation capacity exceeded")
    return {(pid, table[pid][2]) for pid in family}


def still_running(identity):
    pid, born = identity
    info = process_identity(pid)
    return info is not None and info[2] == born and info[0] != "Z"


def signal_owned(identity, number):
    if still_running(identity):
        try:
            os.kill(identity[0], number)
        except ProcessLookupError:
            pass


def execute(command, run, metadata, label, timeout):
    require(sys.platform.startswith("linux") and Path("/proc/self/stat").is_file(),
            "owned descendant execution currently requires Linux /proc")
    directory = run / "attempts" / label
    directory.mkdir()
    started = clock()
    result = {"command": command, "label": label, "started": started,
              "returncode": None, "failure": None}
    process, owned = None, set()
    with (directory / "stdout").open("xb") as stdout, (directory / "stderr").open("xb") as stderr:
        try:
            process = subprocess.Popen(command, cwd=run / "source",
                                       env=dict(os.environ, PYTHONDONTWRITEBYTECODE="1", **metadata["cache_environment"]),
                                       stdout=stdout, stderr=stderr, start_new_session=True)
            deadline = time.monotonic() + timeout
            while process.poll() is None:
                owned.update(descendants(process.pid))
                if time.monotonic() >= deadline:
                    result["failure"] = "timeout"
                    break
                if max(stdout.tell(), stderr.tell()) > MAX_LOG:
                    result["failure"] = "output_limit"
                    break
                time.sleep(0.05)
        except BaseException as error:
            result["failure"] = "interrupted" if isinstance(error, KeyboardInterrupt) else type(error).__name__
        finally:
            if process is not None:
                if process.poll() is None:
                    owned.update(descendants(process.pid))
                    os.killpg(process.pid, signal.SIGTERM)
                    # Enterprise SIGTERM unwinds the existing server/schema
                    # owners. The separate bounded cleanup allowance is not
                    # additional task-development time or successful acceptance.
                    grace = 60 if metadata["task"] in ("enterprise-availability-v1", IDENTITY_TASK) and label.endswith("acceptance") else 3
                    until = time.monotonic() + grace
                    while process.poll() is None and time.monotonic() < until:
                        owned.update(descendants(process.pid))
                        time.sleep(0.05)
                    if process.poll() is None:
                        os.killpg(process.pid, signal.SIGKILL)
                    process.wait(timeout=3)
                result["returncode"] = process.returncode
                # Native fixtures intentionally create their own sessions. A
                # process-group kill alone does not own those descendants.
                surviving = {identity for identity in owned if still_running(identity)}
                if surviving and result["failure"] is None:
                    result["failure"] = "descendants_survived_parent"
                for identity in surviving:
                    signal_owned(identity, signal.SIGTERM)
                until = time.monotonic() + 1
                while any(still_running(identity) for identity in surviving) and time.monotonic() < until:
                    time.sleep(0.02)
                for identity in surviving:
                    signal_owned(identity, signal.SIGKILL)
                until = time.monotonic() + 1
                while any(still_running(identity) for identity in surviving) and time.monotonic() < until:
                    time.sleep(0.02)
                remaining = sum(still_running(identity) for identity in surviving)
                result["descendant_cleanup"] = {"observed": len(owned), "forced": len(surviving), "still_running": remaining}
                if remaining:
                    result["failure"] = "descendant_cleanup_failed"
    result["completed"] = clock()
    result["elapsed_ms"] = (result["completed"]["monotonic_ns"] - started["monotonic_ns"]) / 1_000_000
    result["outputs"] = {}
    for name in ("stdout", "stderr"):
        path = directory / name
        observed = path.stat().st_size
        if observed > MAX_LOG:
            result["failure"] = "output_limit"
            with path.open("r+b") as stream:
                stream.truncate(MAX_LOG)
        result["outputs"][name] = {"sha256": file_hash(path), "bytes": path.stat().st_size,
                                   "observed_bytes": observed, "truncated": observed > MAX_LOG}
    result["passed"] = result["returncode"] == 0 and result["failure"] is None
    write_new(directory / "process.json", result)
    return result


def build_command(metadata, task):
    command = ["cargo", "build", "--locked", "--manifest-path", task["workspace"] + "/Cargo.toml"]
    if task["profile"] == "sqlite_crud":
        return command + ["--bin", "productivity-acceptance"]
    if task["profile"] == "identity":
        name = "identity-" + metadata["implementation"]
        return command + ["-p", name, "--bin", name]
    return command + ["-p", "orders-" + metadata["implementation"]]


def prime(run):
    metadata, plan, ledger = run_data(run)
    require(plan["condition"] == "warm" and not any(event["kind"] == "started" for event in ledger),
            "only a not-started warm trial can prime caches")
    source_state(run, metadata)
    if plan["tasks"][metadata["task"]]["profile"] == "identity":
        check_identity_fixtures(plan["identity_fixtures"])
    result = execute(build_command(metadata, plan["tasks"][metadata["task"]]), run, metadata,
                     f"{len(ledger):06}-prime", plan["tasks"][metadata["task"]]["timeout_seconds"])
    append(run, "cache_primed", result)
    return result["passed"]


def start(run, session):
    metadata, plan, ledger = run_data(run)
    require(re.fullmatch(r"[A-Za-z0-9_.-]{1,100}", session) is not None, "session identifier is invalid")
    require(not any(event["kind"] in ("started", "finished") for event in ledger), "trial already started")
    require(source_state(run, metadata) == metadata["initial_source_sha256"], "task source changed before the timer started")
    for peer in (Path(metadata["plan"]).parent / "runs").iterdir():
        if peer.is_dir() and (peer / "events").is_dir():
            require(not any(event["kind"] == "started" and event["data"]["session"] == session
                            for event in events(peer)), "each trial needs an independent session")
    primes = [event for event in ledger if event["kind"] == "cache_primed"]
    if plan["condition"] == "warm":
        require(primes and primes[-1]["data"]["passed"], "warm trial requires a recorded successful prime")
    else:
        require(not any((run / "cache").iterdir()), "cold trial cache is not empty")
    append(run, "started", {"session": session, "source_sha256": metadata["initial_source_sha256"]})


def validate_telemetry(data, ledger):
    kind = data.get("kind")
    require(kind in ("model_usage", "tool_call", "configuration", "machine_wait", "coverage"), "unknown telemetry event")
    fields = {
        "model_usage": {"input_tokens", "output_tokens", "cache_read_tokens", "cache_write_tokens", "reasoning_tokens", "billed_cost_usd"},
        "tool_call": {"tool", "outcome"}, "configuration": {"category"},
        "machine_wait": {"start_offset_ns", "end_offset_ns"},
        "coverage": {"model_calls", "tool_calls", "configuration_operations", "tokens_complete", "tools_complete", "configuration_complete", "wait_complete"},
    }
    require(not (data.keys() - fields[kind] - {"kind", "id", "evidence_sha256"}),
            "telemetry accepts counters and evidence digests, not raw prompts, tool arguments or credentials")
    require(HEX.fullmatch(data.get("evidence_sha256", "")) is not None, "collector event requires evidence SHA-256")
    identity = data.get("id")
    require(isinstance(identity, str) and 0 < len(identity) <= 128, "collector event needs bounded stable id")
    require(not any(event["kind"] == "telemetry" and event["data"]["id"] == identity for event in ledger),
            "duplicate collector event id")
    if kind == "model_usage":
        for key in ("input_tokens", "output_tokens", "cache_read_tokens", "cache_write_tokens", "reasoning_tokens"):
            require(data.get(key) is None or integer(data[key]), "token usage must be reported nonnegative integers or null")
        cost = data.get("billed_cost_usd")
        require(cost is None or type(cost) in (int, float) and 0 <= cost < float("inf"), "invalid reported cost")
    elif kind == "tool_call":
        require(isinstance(data.get("tool"), str) and data["tool"]
                and data.get("outcome") in ("success", "failure", "timeout", "cancelled"), "invalid tool call")
    elif kind == "configuration":
        require(data.get("category") in ("dependency", "service", "environment", "policy", "resource", "contract", "build"),
                "configuration event requires a declared operation category")
    elif kind == "machine_wait":
        require(integer(data.get("start_offset_ns")) and integer(data.get("end_offset_ns"))
                and data["start_offset_ns"] <= data["end_offset_ns"], "invalid wait interval")
    else:
        require(not any(event["kind"] == "telemetry" and event["data"]["kind"] == "coverage" for event in ledger),
                "coverage can be sealed only once")
        for key in ("model_calls", "tool_calls", "configuration_operations"):
            require(integer(data.get(key)), "coverage requires exact collector counts")
        require(all(type(data.get(key)) is bool for key in ("tokens_complete", "tools_complete", "configuration_complete", "wait_complete")),
                "coverage requires explicit completeness booleans")


def record(run, data):
    _, _, ledger, started = active(run)
    require(not any(event["kind"] == "telemetry" and event["data"]["kind"] == "coverage" for event in ledger),
            "telemetry coverage is sealed")
    validate_telemetry(data, ledger)
    if data["kind"] == "machine_wait":
        require(data["end_offset_ns"] <= time.monotonic_ns() - started["clock"]["monotonic_ns"], "wait ends in the future")
    append(run, "telemetry", data)


def valid_acceptance(report, task_id, task):
    if not isinstance(report, dict) or report.get("protocol_version") != 1 or report.get("task") != task_id \
            or report.get("passed") is not True or report.get("skipped", 0) != 0:
        return False
    checks = report.get("checks")
    if not isinstance(checks, list) or len(checks) != len(task["required_checks"]):
        return False
    if any(not isinstance(check, dict) or check.get("passed") is not True
           or check.get("skipped", False) for check in checks):
        return False
    if [check.get("name") for check in checks] != task["required_checks"]:
        return False
    if task["profile"] == "sqlite_crud":
        return all(type(check.get("accepted_cases")) is int and check["accepted_cases"] == count
                   and check.get("cleanup") is True for check, count in zip(checks, task["required_case_counts"]))
    if task["profile"] == "identity":
        return (report.get("client_mode") == "real_https_protocol" and report.get("browser_verified") is False
                and report.get("full_e1_acceptance") is False and report.get("cleanup") == "confirmed")
    return True


def check(run, allow_write):
    require(allow_write, "check requires --allow-write for disposable fixtures")
    metadata, plan, ledger, started = active(run)
    task = plan["tasks"][metadata["task"]]
    begin = clock()
    # Reserve an attempt before I/O so interruptions cannot reuse old outputs.
    sequence = append(run, "check_started", {})["sequence"]
    results, report = [], None
    before = after = failure = None
    try:
        before = source_state(run, metadata)
        if task["profile"] == "identity":
            check_identity_fixtures(plan["identity_fixtures"])
        remaining = plan["actor"]["task_timeout_seconds"] - (begin["monotonic_ns"] - started["clock"]["monotonic_ns"]) / 1e9
        require(remaining > 0, "task time budget exhausted")
        results.append(execute(build_command(metadata, task), run, metadata,
                               f"{sequence:06}-build", min(remaining, task["timeout_seconds"])))
        if results[0]["passed"]:
            binary = Path(metadata["cache_environment"]["CARGO_TARGET_DIR"]) / "debug"
            if task["profile"] == "sqlite_crud":
                command = [str(binary / "productivity-acceptance"), "--allow-write"]
            else:
                prefix = "identity-" if task["profile"] == "identity" else "orders-"
                command = [sys.executable, "-B", str(run / "evaluator" / task["acceptance"]),
                           "--workspace", str(run / "source" / task["workspace"]), "--kind", metadata["implementation"],
                           "--binary", str(binary / (prefix + metadata["implementation"])),
                           "--reports", str(run / "attempts" / f"{sequence:06}-service-reports"), "--allow-write"]
                if task["profile"] == "identity":
                    command += ["--fixture-manifest", str(run / "evaluator/identity-fixtures.json")]
            remaining = plan["actor"]["task_timeout_seconds"] - (time.monotonic_ns() - started["clock"]["monotonic_ns"]) / 1e9
            result = execute(command, run, metadata, f"{sequence:06}-acceptance", max(0, min(remaining, task["timeout_seconds"])))
            results.append(result)
            if result["outputs"]["stdout"]["bytes"] <= MAX_LOG:
                try:
                    report = read_json(run / "attempts" / result["label"] / "stdout")
                except (ValueError, OSError):
                    pass
        if task["profile"] == "identity":
            check_identity_fixtures(plan["identity_fixtures"])
        after = source_state(run, metadata)
    except Exception as error:
        failure = type(error).__name__
    completed = clock()
    within_budget = completed["monotonic_ns"] - started["clock"]["monotonic_ns"] <= plan["actor"]["task_timeout_seconds"] * 1_000_000_000
    passed = (failure is None and len(results) == 2 and all(result["passed"] for result in results)
              and valid_acceptance(report, metadata["task"], task) and before == after and within_budget)
    prior = [event for event in ledger if event["kind"] == "required_check"]
    configured = bool(prior and any(event["sequence"] > prior[-1]["sequence"]
                      and event["kind"] == "telemetry" and event["data"]["kind"] == "configuration" for event in ledger))
    correction = False
    if prior and not prior[-1]["data"]["passed"]:
        previous_source = prior[-1]["data"]["source_sha256"]
        if configured:
            correction = True
        elif previous_source is None or before is None:
            correction = None  # A missing fingerprint is not evidence of an edit.
        else:
            correction = previous_source != before
    append(run, "required_check", {"passed": passed, "source_sha256": after,
                                   "changed_during_check": before != after, "within_task_budget": within_budget,
                                   "correction_cycle": correction, "configuration_correction": configured,
                                   "controller_failure": failure, "processes": results, "report": report,
                                   "started": begin, "completed": completed})
    return passed


def finish(run, outcome):
    metadata, _, ledger, _ = active(run)
    latest = next((event for event in reversed(ledger) if event["kind"] == "required_check"), None)
    last_started = next((event for event in reversed(ledger) if event["kind"] == "check_started"), None)
    try:
        current = source_state(run, metadata)
    except ValueError:
        current = None
    accepted = (outcome == "accepted" and latest is not None and latest["data"]["passed"]
                and last_started is not None and latest["sequence"] > last_started["sequence"]
                and current is not None and latest["data"]["source_sha256"] == current)
    append(run, "finished", {"outcome": outcome if outcome != "accepted" or accepted else "incomplete",
                             "accepted": accepted, "source_sha256": current})
    return accepted if outcome == "accepted" else False


def union_ns(intervals):
    total, end = 0, 0
    for left, right in sorted(intervals):
        total += max(0, right - max(left, end))
        end = max(end, right)
    return total


def summarize_run(run):
    metadata, plan, ledger = run_data(run)
    started = next((event for event in ledger if event["kind"] == "started"), None)
    finished = next((event for event in ledger if event["kind"] == "finished"), None)
    checks = [event for event in ledger if event["kind"] == "required_check"]
    check_starts = [event for event in ledger if event["kind"] == "check_started"]
    telemetry = [event["data"] for event in ledger if event["kind"] == "telemetry"]
    sealed = next((event for event in ledger if event["kind"] == "telemetry" and event["data"]["kind"] == "coverage"), None)
    # New work after the collector closed coverage makes its counts incomplete.
    coverage = sealed["data"] if sealed and not any(event["sequence"] > sealed["sequence"]
                and event["kind"] != "finished" for event in ledger) else {}
    usages = [data for data in telemetry if data["kind"] == "model_usage"]
    tools = [data for data in telemetry if data["kind"] == "tool_call"]
    configs = [data for data in telemetry if data["kind"] == "configuration"]
    # Verify raw outputs, even for failed attempts; never accept a stale report.
    for event in ledger:
        processes = event["data"].get("processes", []) if event["kind"] == "required_check" else [event["data"]] if event["kind"] == "cache_primed" else []
        for process in processes:
            for name, output in process["outputs"].items():
                require(file_hash(run / "attempts" / process["label"] / name) == output["sha256"], "process evidence changed")
    accepted = bool(finished and finished["data"]["accepted"] and checks and checks[-1]["data"]["passed"]
                    and check_starts and checks[-1]["sequence"] > check_starts[-1]["sequence"]
                    and source_state(run, metadata) == checks[-1]["data"]["source_sha256"])
    if finished and finished["data"]["accepted"]:
        require(accepted, "accepted source changed after final verification")
    start_ns = started["clock"]["monotonic_ns"] if started else None
    intervals = [(data["start_offset_ns"], data["end_offset_ns"]) for data in telemetry if data["kind"] == "machine_wait"]
    if started:
        intervals += [(event["data"]["started"]["monotonic_ns"] - start_ns,
                       event["data"]["completed"]["monotonic_ns"] - start_ns) for event in checks]
    totals = {}
    token_complete = coverage.get("tokens_complete") is True and coverage.get("model_calls") == len(usages) and bool(usages)
    for key in ("input_tokens", "output_tokens", "cache_read_tokens", "cache_write_tokens", "reasoning_tokens", "billed_cost_usd"):
        totals[key] = sum(data[key] for data in usages) if token_complete and all(data.get(key) is not None for data in usages) else None
    totals["total_tokens"] = totals["input_tokens"] + totals["output_tokens"] if totals["input_tokens"] is not None and totals["output_tokens"] is not None else None
    # Cache/reasoning tokens can be subsets of provider totals; never add again.
    totals["tool_calls"] = len(tools) if coverage.get("tools_complete") is True and coverage.get("tool_calls") == len(tools) else None
    totals["configuration_operations"] = len(configs) if coverage.get("configuration_complete") is True and coverage.get("configuration_operations") == len(configs) else None
    totals["observed_required_correction_cycles"] = sum(event["data"]["correction_cycle"] is True for event in checks)
    corrections_known = all(event["data"]["correction_cycle"] is not None for event in checks)
    totals["correction_cycles"] = totals["observed_required_correction_cycles"] if corrections_known and totals["tool_calls"] is not None and totals["configuration_operations"] is not None else None
    totals["task_to_acceptance_seconds"] = (checks[-1]["data"]["completed"]["monotonic_ns"] - start_ns) / 1e9 if accepted and started else None
    totals["attempt_elapsed_seconds"] = (finished["clock"]["monotonic_ns"] - start_ns) / 1e9 if finished and started else None
    totals["machine_wait_seconds"] = union_ns(intervals) / 1e9 if coverage.get("wait_complete") is True else None
    totals["observed_required_check_wait_seconds"] = sum((event["data"]["completed"]["monotonic_ns"] - event["data"]["started"]["monotonic_ns"]) / 1e9 for event in checks)
    return {"id": metadata["id"], "task": metadata["task"], "trial": metadata["trial"], "arm": metadata["arm"],
            "implementation": metadata["implementation"], "revision": metadata["revision"],
            "accepted": accepted, "outcome": finished["data"]["outcome"] if finished else "unfinished",
            "evidence_kind": plan["actor"]["kind"], "metrics": totals,
            "check_attempts": len(check_starts), "interrupted_checks": len(check_starts) - len(checks),
            "failed_checks": sum(not event["data"]["passed"] for event in checks) + len(check_starts) - len(checks),
            "failed_tool_calls": sum(data["outcome"] != "success" for data in tools),
            "telemetry_basis": "external collector reports and coordinator clock; completeness is attested, not independently authenticated",
            "ledger_head_sha256": ledger[-1]["sha256"]}


def report(plan_path):
    plan = plan_data(plan_path)
    results = []
    for spec in plan["runs"]:
        run = plan_path.parent / "runs" / spec["id"]
        if not (run / "metadata.json").exists():
            results.append({**spec, "accepted": False, "outcome": "not_prepared", "metrics": {}})
        else:
            results.append(summarize_run(run))
    groups = {}
    metric_names = ("task_to_acceptance_seconds", "total_tokens", "tool_calls", "correction_cycles", "configuration_operations")
    for task in plan["tasks"]:
        arms = {}
        for arm in ("baseline", "candidate"):
            attempts = [result for result in results if result["task"] == task and result["arm"] == arm]
            metrics = {}
            for metric in metric_names:
                values = [entry["metrics"].get(metric) for entry in attempts if entry["accepted"]]
                observed = [value for value in values if value is not None]
                metrics[metric] = {"successful_values": observed, "median": statistics.median(observed) if observed else None,
                                   "complete_successful_trials": len(observed), "planned_trials": len(attempts)}
            arms[arm] = {"attempts": len(attempts), "accepted": sum(entry["accepted"] for entry in attempts), "metrics": metrics}
        paired = {}
        for metric in metric_names:
            reductions = []
            for trial in range(1, plan["trials_per_task"] + 1):
                pair = {entry["arm"]: entry for entry in results if entry["task"] == task and entry["trial"] == trial}
                b, c = pair["baseline"], pair["candidate"]
                bv, cv = b["metrics"].get(metric), c["metrics"].get(metric)
                if b["accepted"] and c["accepted"] and bv is not None and cv is not None and bv > 0:
                    reductions.append(100 * (bv - cv) / bv)
            paired[metric] = {"paired_reduction_percent": reductions,
                              "median_reduction_percent": statistics.median(reductions) if reductions else None,
                              "target_verdict": "unverified", "reason": "descriptive observations only; independent statistical and comparability review required"}
        groups[task] = {"arms": arms, "paired_descriptive": paired}
    result = {"protocol_version": 1, "plan_sha256": plan["sha256"], "condition": plan["condition"],
            "evidence_kind": plan["actor"]["kind"], "comparison_lane": plan["comparison_lane"],
            "planned_attempts": len(results), "accepted_attempts": sum(result["accepted"] for result in results),
            "complete": all(result["outcome"] not in ("unfinished", "not_prepared") for result in results),
            "all_accepted": all(result["accepted"] for result in results),
            "results": results, "profiles": groups, "productivity_target_verdict": "unverified"}
    if plan["actor"]["kind"] == "observational_agent":
        result.update(evidence_qualification="observational_nonqualifying", qualifying_productivity_evidence=False,
                      actor_unavailable_reasons=plan["actor"]["unavailable_reasons"])
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("plan")
    p.add_argument("--repo", type=Path, default=ROOT)
    p.add_argument("--baseline", required=True)
    p.add_argument("--candidate", required=True)
    p.add_argument("--output", type=Path, required=True)
    p.add_argument("--actor", type=Path, required=True)
    p.add_argument("--trials", type=int, default=5)
    p.add_argument("--condition", choices=("cold", "warm"), required=True)
    p.add_argument("--baseline-implementation", choices=("axum", "apikit"), default="axum")
    p.add_argument("--candidate-implementation", choices=("axum", "apikit"), default="apikit")
    p.add_argument("--task", action="append", help="select frozen task IDs; defaults remain the original two tasks")
    p.add_argument("--identity-fixtures", type=Path, help="public artifact descriptor required only for the opt-in identity task")
    p = sub.add_parser("prepare")
    p.add_argument("--plan", type=Path, required=True)
    p.add_argument("--id", required=True)
    for command in ("prime", "start", "event", "check", "finish"):
        p = sub.add_parser(command)
        p.add_argument("--run", type=Path, required=True)
        if command == "start":
            p.add_argument("--session", required=True)
        elif command == "event":
            p.add_argument("--input", type=Path, required=True)
        elif command == "check":
            p.add_argument("--allow-write", action="store_true")
        elif command == "finish":
            p.add_argument("--outcome", choices=("accepted", "failed", "timeout", "abandoned"), required=True)
    p = sub.add_parser("report")
    p.add_argument("--plan", type=Path, required=True)
    p.add_argument("--output", type=Path)
    args = parser.parse_args()
    try:
        if args.command == "plan":
            value = create_plan(args.repo, args.baseline, args.candidate, args.output.resolve(), read_json(args.actor),
                                args.trials, args.condition, args.baseline_implementation, args.candidate_implementation,
                                args.task, read_json(args.identity_fixtures) if args.identity_fixtures else None)
            print(json.dumps({"plan": str(args.output.resolve() / "plan.json"), "planned_runs": len(value["runs"])}))
        elif args.command == "prepare":
            print(json.dumps({"run": str(prepare(args.plan, args.id))}))
        elif args.command == "report":
            value = report(args.plan.resolve())
            if args.output:
                write_new(args.output, value)
            print(json.dumps(value, indent=2, sort_keys=True))
            return 0 if value["complete"] and value["all_accepted"] else 1
        else:
            run = args.run.resolve()
            with locked(run):
                if args.command == "prime":
                    return 0 if prime(run) else 1
                if args.command == "start":
                    start(run, args.session)
                elif args.command == "event":
                    record(run, read_json(args.input))
                elif args.command == "check":
                    return 0 if check(run, args.allow_write) else 1
                elif args.command == "finish":
                    return 0 if finish(run, args.outcome) else 1
        return 0
    except (ValueError, OSError, subprocess.SubprocessError, KeyError, TypeError) as error:
        print(json.dumps({"protocol_version": 1, "ok": False, "error": str(error)}), file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
