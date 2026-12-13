#!/usr/bin/env python3
"""Read preserved DHAT/ELF records; never launch fixtures or build binaries."""
import argparse
import hashlib
import json
from pathlib import Path
import re


def sha(contents):
    return hashlib.sha256(contents).hexdigest()


def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":")).encode()


def union_bytes(rows):
    intervals = []
    for start, size in sorted({(row["address"], row["size_bytes"]) for row in rows}):
        end = start + size
        if intervals and start <= intervals[-1][1]:
            intervals[-1][1] = max(intervals[-1][1], end)
        else:
            intervals.append([start, end])
    return sum(end - start for start, end in intervals)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--campaign", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()
    campaign, out = args.campaign.resolve(), args.out.resolve()
    sources = {}

    def read(relative, parsed=True):
        content = (campaign / relative).read_bytes()
        sources[relative] = {"sha256": sha(content), "bytes": len(content)}
        return json.loads(content) if parsed else content.decode()

    builds = {name: read(f"builds/{name}/build.json") for name in (
        "entry-default", "entry-all", "entry-all-matched", "final-default", "final-active", "final-all")}
    transport = read("preflight/product-transport-receipt.json")
    mechanism = read("diagnostics/final-startup-mechanisms/report.json")
    old = read("diagnostics/allocation-pilot-entry-default/report.json")
    run_records = {row["variant"]: row for row in mechanism["runs"]}
    profiles = {}
    for name in ("entry-default", "entry-all-matched", "final-default", "final-all"):
        folder = ("diagnostics/allocation-pilot-entry-default" if name == "entry-default"
                  else f"diagnostics/final-startup-mechanisms/{name}")
        raw = read(f"{folder}/dhat.json")
        record = old if name == "entry-default" else run_records[name]
        assert record["binary_sha256"] == builds[name]["binary_sha256"]
        assert record["requests"] == 500 and record["warmup_requests"] == 100
        selected_count = None
        if name != "entry-default":
            assert record["failures"] == 0 and record["completed_requests"] == 500
            assert record["dhat_sha256"] == sources[f"{folder}/dhat.json"]["sha256"]
            selected = read(f"diagnostics/final-startup-mechanisms/{name}-selected-stacks.json")
            for row in selected:
                point = raw["pps"][row["point_index"]]
                assert row["stack"] == "\n".join(raw["ftbl"][index] for index in point["fs"])
                assert row["blocks"] == point["tbk"] and row["bytes"] == point["tb"]
            selected_count = len(selected)
            inputs = read(f"{folder}/input.json")
            assert not inputs["active"] and not inputs["metrics"] and inputs["resources"] == 0
        else:
            assert old["measurement_complete"]
            inputs = {"source": "older report and raw DHAT command", "profile_command": old["profile_command"]}
        label_lines = (2106, 2108) if name.startswith("entry-") else (2135, 2137)
        categories = {key: [] for key in ("metrics_route_labels", "inactive_admission_token",
                                         "supervisor_cancellation_token", "app_task_state",
                                         "admission_getter")}
        for index, point in enumerate(raw["pps"]):
            frames = [(frame_index, raw["ftbl"][frame_index]) for frame_index in point["fs"]]
            stack = "\n".join(frame for _, frame in frames)
            app_tasks = "AppTasks>::new" in stack
            supervisor = "TaskSupervisor" in stack
            token = "CancellationToken>::new" in stack
            labels = "alloc::fmt::format" in stack and any(
                re.search(rf"app\.rs:{line}\)", stack) for line in label_lines)
            keys = []
            if labels:
                keys.append("metrics_route_labels")
            if app_tasks and token and not supervisor:
                keys.append("inactive_admission_token")
            if app_tasks and token and supervisor:
                keys.append("supervisor_cancellation_token")
            if app_tasks and not token and not supervisor:
                keys.append("app_task_state")
            if "admission_closed_token" in stack:
                keys.append("admission_getter")
            if not keys:
                continue
            chosen = [(i, f) for i, f in frames if any(term in f for term in (
                "AppTasks>::new", "TaskSupervisor", "CancellationToken>::new", "alloc::fmt::format::format_inner",
                "<apikit::app::Api>::build", "admission_closed_token"))]
            evidence = {"point_json_pointer": f"/pps/{index}",
                        "point_canonical_sha256": sha(canonical(point)),
                        "stack_sha256": sha(stack.encode()), "frame_indices": point["fs"],
                        "total_blocks": point["tbk"], "total_bytes": point["tb"],
                        "relevant_frames": [{"json_pointer": f"/ftbl/{i}", "frame": frame,
                                             "sha256": sha(frame.encode())} for i, frame in chosen]}
            for key in keys:
                categories[key].append(evidence)
        profiles[name] = {"raw_source": f"{folder}/dhat.json", "binary_sha256": builds[name]["binary_sha256"],
                          "raw_command": raw["cmd"], "input": inputs,
                          "selected_stacks_reconciled": selected_count,
                          "point_count_scanned": len(raw["pps"]), "categories": {
                              key: {"total_blocks": sum(row["total_blocks"] for row in rows),
                                    "total_bytes": sum(row["total_bytes"] for row in rows),
                                    "points": rows} for key, rows in categories.items()}}
    for name in ("entry-default", "entry-all-matched"):
        assert profiles[name]["categories"]["metrics_route_labels"]["total_bytes"] == 200
        assert profiles[name]["categories"]["metrics_route_labels"]["total_blocks"] == 16
    for name in ("final-default", "final-all"):
        assert not profiles[name]["categories"]["metrics_route_labels"]["points"]
        assert not profiles[name]["categories"]["inactive_admission_token"]["points"]
        assert not profiles[name]["categories"]["admission_getter"]["points"]
    assert profiles["entry-all-matched"]["categories"]["inactive_admission_token"]["total_bytes"] == 112
    for name in profiles:
        assert profiles[name]["categories"]["supervisor_cancellation_token"]["total_bytes"] == 112

    linkage = {}
    for name, directory in (("entry-default", "link-inspection-entry"), ("entry-all", "link-inspection-entry"),
                            ("final-default", "link-inspection-final-http"), ("final-active", "link-inspection-final-http"),
                            ("final-all", "link-inspection-final-all")):
        meta = read(f"{directory}/report.json")["builds"][name]
        assert meta["binary_sha256"] == builds[name]["binary_sha256"]
        prefix = f"{directory}/{name}"
        sections = read(f"{prefix}/readelf-sections.txt", False)
        read(f"{prefix}/readelf-segments.txt", False)
        sizes = read(f"{prefix}/size-sections.txt", False)
        symbols = read(f"{prefix}/nm-symbols.txt", False)
        selected_sections = {}
        for section in (".text", ".rodata", ".eh_frame", ".data.rel.ro"):
            elf = re.search(rf"^\s*\[\s*\d+\]\s+{re.escape(section)}\s+\S+\s+\S+\s+\S+\s+([0-9a-fA-F]+)", sections, re.M)
            size = re.search(rf"^{re.escape(section)}\s+(\d+)", sizes, re.M)
            assert elf and size
            assert int(elf.group(1), 16) == int(size.group(1)) == meta["sections_bytes"][section]
            selected_sections[section] = int(size.group(1))
        rows = []
        for line_number, line in enumerate(symbols.splitlines(), 1):
            match = re.fullmatch(r"([0-9a-fA-F]+)\s+([0-9a-fA-F]+)\s+(\S)\s+(.+)", line)
            if match:
                address, size, kind, symbol = match.groups()
                rows.append({"line": line_number, "address": int(address, 16), "size_bytes": int(size, 16),
                             "type": kind, "symbol": symbol, "line_sha256": sha(line.encode())})
        groups = {}
        for key, term in (("tower_cors_mentions", "tower_http::cors::"), ("apikit_cors_mentions", "apikit::cors::"),
                          ("native_cors_service", "tower_http::cors::Cors<"),
                          ("native_cors_response_future", "tower_http::cors::ResponseFuture<")):
            matches = [row for row in rows if term in row["symbol"]]
            text = [row for row in matches if row["type"] in "tT"]
            groups[key] = {"substring": term, "defined_symbol_mentions": len(matches),
                           "text_symbol_mentions": len(text), "text_address_union_bytes": union_bytes(text)}
            if key.startswith("native_"):
                groups[key]["rows"] = [{**{k: row[k] for k in ("line", "address", "size_bytes", "type", "line_sha256")},
                                        "symbol_preview": row["symbol"][:180]} for row in matches]
        if name.startswith("final-"):
            assert groups["native_cors_service"]["defined_symbol_mentions"] == 0
            assert groups["native_cors_response_future"]["defined_symbol_mentions"] == 0
        linkage[name] = {"record_prefix": prefix, "binary_sha256": meta["binary_sha256"],
                         "feature_set": meta["features"], "sections_bytes": selected_sections,
                         "stripped_binary_bytes": meta["stripped_binary_bytes"], "groups": groups}
    assert builds["entry-all"]["binary_sha256"] == builds["entry-all-matched"]["binary_sha256"]
    pairs = []
    for before, after, matched in (("entry-default", "final-default", "entry-default"),
                                   ("entry-all", "final-all", "entry-all-matched")):
        assert builds[matched]["harness_sha256"] == builds[after]["harness_sha256"]
        assert builds[matched]["features"] == builds[after]["features"]
        assert builds[matched]["build_environment"] == builds[after]["build_environment"]
        pairs.append({"before_link_record": before, "before_matched_build": matched, "after": after,
                      "section_deltas_bytes": {key: linkage[after]["sections_bytes"][key] - value
                                               for key, value in linkage[before]["sections_bytes"].items()},
                      "stripped_binary_delta_bytes": linkage[after]["stripped_binary_bytes"]
                      - linkage[before]["stripped_binary_bytes"]})
    receipt = {"schema_version": 1, "scope": "Read-only attribution of preserved startup allocations and static linked code; no new execution",
               "script_sha256": sha(Path(__file__).read_bytes()), "campaign": str(campaign),
               "input_sources": sources, "profiles": profiles, "linkage": linkage, "paired_static_deltas": pairs,
               "build_provenance": builds, "product_transport": transport,
               "limitations": ["One instrumented process per profile; no repeated acceptance, ordinary CPU, RSS or startup-time conclusion.",
                               "The 200 B/16 blocks are fixture startup route-label allocations, not a per-request or universal application saving.",
                               "The 112 B/one block saving applies to compiled but unconfigured jobs/outbox; default did not contain that admission token.",
                               "The supervisor's separate cancellation token remains present; no cancellation/ownership work is removed.",
                               "Older default pilot explicitly selected --num-callers=24; new profiles omit that flag. Use the matched all-feature pair for same-configuration mechanism evidence, not whole-process default deltas.",
                               "Symbol groups contain generic/drop-glue mentions and may overlap; address unions within a group avoid aliases but are not independent code-source attributions.",
                               "Native CORS symbol-name absence is evidence for these frozen linked binaries; policy/layer-preparation code remains. Active has final-state evidence only in this inspection.",
                               "Section/file byte changes cover the complete app.rs patch; they are not CORS-only attribution and are not resident-memory savings.",
                               "Binary identities are cross-checked among preserved build/profile/link records; binaries are not rehashed during the serial runtime campaign."]}
    out.mkdir(parents=True, exist_ok=True)
    destination = out / "startup-mechanism-receipt.json"
    if destination.exists():
        raise FileExistsError("Refusing to overwrite an existing receipt")
    destination.write_text(json.dumps(receipt, indent=2) + "\n")
    print(json.dumps({"receipt": str(destination), "sha256": sha(destination.read_bytes()),
                      "metric_label_blocks_removed": 16, "metric_label_bytes_removed": 200,
                      "inactive_admission_blocks_removed_all": 1, "inactive_admission_bytes_removed_all": 112,
                      "static_pairs": pairs}))


if __name__ == "__main__":
    main()
