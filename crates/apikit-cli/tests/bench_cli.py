"""Real CLI bench acceptance using binaries already built by performance CI."""
import argparse
import json
from pathlib import Path
import subprocess
import time


def _parent_pid(record):
    # comm can contain spaces, parentheses and non-UTF-8 bytes. The numeric
    # fields begin after its final closing parenthesis, not at a fixed token.
    opening = record.find(b" (")
    closing = record.rfind(b")")
    fields = record[closing + 1:].split()
    if (opening < 1 or not record[:opening].isdigit() or closing <= opening + 1
            or len(fields) < 2 or len(fields[0]) != 1 or not fields[1].isdigit()):
        raise ValueError("malformed proc stat parent field")
    return int(fields[1])


def descendants(pid):
    """Observe a PPid snapshot in this proc namespace, including worker children."""
    proc = Path("/proc")
    try:
        _parent_pid((proc / "self" / "stat").read_bytes())
        entries = list(proc.iterdir())
    except (OSError, ValueError) as error:
        raise RuntimeError("bench process observation requires readable proc stat") from error
    children = {}
    for entry in entries:
        if not entry.name.isdecimal():
            continue
        try:
            parent = _parent_pid((entry / "stat").read_bytes())
        except (FileNotFoundError, ProcessLookupError):
            # The process can exit between directory enumeration and stat read.
            continue
        except (OSError, ValueError) as error:
            raise RuntimeError(f"cannot read process parent: {entry / 'stat'}") from error
        children.setdefault(parent, set()).add(int(entry.name))
    result, pending = set(), [pid]
    while pending:
        for child in children.get(pending.pop(), ()):
            if child != pid and child not in result:
                result.add(child)
                pending.append(child)
    return result


def main():
    parser = argparse.ArgumentParser()
    for name in ("launcher", "harness", "binary", "completed", "out"):
        parser.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    args.out.mkdir()
    completed = json.loads(args.completed.read_text())
    assert completed["report_version"] == 1 and completed["command"] == "bench", completed
    assert completed["ok"] and completed["executed"] and completed["exit_code"] == 0, completed
    measurements = json.loads(Path(completed["measurement_report"]).read_text())
    assert measurements["schema_version"] == 2 and len(measurements["runs"]) == completed["runs"], completed
    assert measurements["runs"] and measurements["parity"], measurements
    command = [str(args.launcher.resolve()), "bench", "--harness", str(args.harness.resolve()),
               "--variant", "head=" + str(args.binary.resolve()), "--json"]
    planned = args.out / "planned"
    result = subprocess.run(command + ["--out", str(planned), "--plan"], capture_output=True, text=True, timeout=10)
    plan = json.loads(result.stdout)
    assert result.returncode == 0 and plan["ok"] and not plan["executed"], (result, plan)
    assert not planned.exists(), "bench plan created output or ran a fixture"
    assert "--variant" in plan["arguments"] and plan["program"] == "python3", plan
    stale = subprocess.run(command + ["--out", completed["output"]], capture_output=True, text=True, timeout=10)
    rejected = json.loads(stale.stdout)
    assert stale.returncode == 2 and not rejected["ok"], rejected
    # Run a workload longer than the adapter deadline. Observe actual descendants
    # so this proves owned-server cleanup, not just termination before startup.
    with subprocess.Popen(command + ["--out", str(args.out / "interrupted"), "--quick",
                                     "--trials", "30", "--seconds", "60", "--warmup", "1",
                                     "--timeout-ms", "5000"],
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) as process:
        observed = set()
        end = time.monotonic() + 75
        while process.poll() is None:
            observed.update(descendants(process.pid))
            if time.monotonic() >= end:
                process.kill()
                process.wait(timeout=5)
                raise AssertionError("bench exceeded deadline plus owned cleanup grace")
            time.sleep(0.025)
        stdout, stderr = process.communicate(timeout=5)
        failed = json.loads(stdout)
        assert process.returncode == 3 and not failed["ok"], (failed, stderr)
        assert failed["reason"] == "process_deadline_exceeded", (failed, stderr)
        assert len(observed) >= 2, "did not observe both harness and owned fixture process"
        assert not [pid for pid in observed if Path(f"/proc/{pid}").exists()], "bench left an owned child running"
    evidence = {"real_measurement_runs": completed["runs"], "plan_did_not_execute": True,
                "stale_output_rejected": True, "deadline_exit": failed["exit_code"],
                "owned_descendants_reaped": len(observed)}
    (args.out / "acceptance.json").write_text(json.dumps(evidence, indent=2) + "\n")
    print(json.dumps(evidence))


if __name__ == "__main__":
    main()
