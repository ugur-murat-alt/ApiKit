"""Additive product observations; never replace historical measurement gates."""
import math
import hashlib
from pathlib import Path
import re
import statistics


TARGET_SET_VERSION = "product-targets-2026-12-11-v1"
FIXTURE_CONTRACT = "bounded-loopback-http1-v1"
BUILD_ENVIRONMENT_KEYS = (
    "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_BUILD_JOBS",
    "CARGO_PROFILE_RELEASE_OPT_LEVEL", "CARGO_PROFILE_RELEASE_DEBUG",
    "CARGO_PROFILE_RELEASE_LTO", "CARGO_PROFILE_RELEASE_CODEGEN_UNITS",
)
REQUIRED_PARITY = [("GET", "/plaintext", 200), ("GET", "/json", 200),
                   ("POST", "/echo", 200), ("GET", "/resources", 200),
                   ("HEAD", "/json", 200), ("GET", "/missing", 404),
                   ("POST", "/plaintext", 405), ("POST", "/echo", 400),
                   ("POST", "/echo", 413), ("GET", "/slow", 503)]
REQUIRED_ACTIVE_PARITY = [("GET", "/auth", 200), ("GET", "/cache", 200),
                          ("GET", "/sql", 200), ("POST", "/schema", 200),
                          ("GET", "/auth", 401), ("GET", "/auth", 401),
                          ("GET", "/auth", 401), ("GET", "/cache-miss", 404),
                          ("POST", "/schema", 422), ("POST", "/schema", 400),
                          ("POST", "/schema", 415), ("POST", "/schema", 413),
                          ("POST", "/schema", 415), ("POST", "/schema-invalid", 500)]
RUNTIME_TARGETS = {
    "throughput_loss_percent": (10, 3),
    "p50_increase_percent": (10, 3),
    "p99_increase_percent": (15, 5),
    "cpu_per_request_increase_percent": (15, 5),
    "peak_rss_increase_percent": (20, 10),
    "allocation_count_per_request_increase_percent": (15, 5),
}
PRODUCTIVITY_TARGETS = {
    "infrastructure_source_reduction_percent": (20, 40),
    "development_time_reduction_percent": (30, 50),
    "agent_tokens_reduction_percent": (25, 50),
    "agent_tool_calls_reduction_percent": (25, 50),
    "correction_cycles_reduction_percent": (30, 50),
    "configuration_operations_reduction_percent": (30, 60),
}


def target_set(**fields):
    return {"schema_version": 1, "target_set_version": TARGET_SET_VERSION,
            "source": "docs/PRODUCT-TARGETS.md", "hard_ci_gate": False,
            "evaluator_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(), **fields}


def finite(value):
    return isinstance(value, (int, float)) and not isinstance(value, bool) and math.isfinite(value)


def assessment(metric, limits, *, direction="maximum", value=None, interval=None,
               confidence=None, data=None, comparable=False, applicable=True,
               reason=None, exclusions=(), exact=False):
    """Inclusive current targets; legacy strict classifications are independent.

    Exact source inventories need no sampling interval, but still need a matched
    declared scope. Runtime/productivity samples need repeated 95% evidence.
    """
    bounds = [value, value] if exact and finite(value) else interval
    usable = (isinstance(bounds, (list, tuple)) and len(bounds) == 2
              and all(finite(item) for item in bounds) and bounds[0] <= bounds[1])
    repeated = (isinstance(confidence, dict) and confidence.get("level") == .95
                and finite(confidence.get("paired_trials"))
                and confidence["paired_trials"] >= 6)
    status_reason = reason
    if applicable is False:
        unavailable = "not_applicable"
    elif applicable is not True or not comparable:
        unavailable = "unverified"
        status_reason = reason or "Comparable, applicable scope has not been established."
    elif not finite(value) or not usable or not (exact or repeated):
        unavailable = "unverified"
        status_reason = reason or "A complete measurement and repeated 95% interval are unavailable."
    else:
        unavailable = None
    result = {"metric": metric, "unit": "percent", "direction": direction,
              "observed_percent": value, "interval_percent": bounds if usable else None,
              "confidence": confidence, "data": data, "applicable": applicable,
              "comparable": comparable, "exclusions": list(exclusions), "reason": status_reason}
    for level, limit in zip(("primary", "advanced"), limits):
        if unavailable:
            status = unavailable
        elif direction == "maximum":
            status = "met" if bounds[1] <= limit else "missed" if bounds[0] > limit else "inconclusive"
        elif direction == "minimum":
            status = "met" if bounds[0] >= limit else "missed" if bounds[1] < limit else "inconclusive"
        else:
            raise ValueError("unknown target direction")
        result[level] = {"threshold_percent": limit, "inclusive": True, "status": status}
    return result


def effect_assessment(metric, effect, data, *, comparable, applicable, reason, exclusions):
    value, interval, confidence = None, None, None
    if effect:
        value, interval = effect.get("median_percent_change"), effect.get("ci_percent")
        confidence = {"level": effect.get("confidence"), "paired_trials": effect.get("paired_trials"),
                      "method": effect.get("method"), "resamples": effect.get("resamples"),
                      "seed": effect.get("seed")}
        if metric == "throughput_loss_percent":
            value = -value if finite(value) else value
            interval = [-interval[1], -interval[0]] if interval else None
    return assessment(metric, RUNTIME_TARGETS[metric], value=value, interval=interval,
                      confidence=confidence, data=data, comparable=comparable,
                      applicable=applicable, reason=reason, exclusions=exclusions)


def comparison_scope(report, reference, candidate):
    """Names alone never establish which implementation or workload was measured."""
    provenance = report.get("variant_provenance", {})
    before, after = provenance.get(reference, {}), provenance.get(candidate, {})
    comparator = {"reference": reference, "candidate": candidate,
                  "reference_build": before, "candidate_build": after}
    if not before.get("verified") or not after.get("verified"):
        return "unknown", None, False, "Matching binary/build provenance is unavailable.", comparator
    base, head = before["build"], after["build"]
    environment_error = None
    if "build_environment" not in base and "build_environment" not in head:
        # Retain the historical evaluator's scope for old immutable artifacts;
        # do not silently present it as new environment-equivalence evidence.
        comparator["build_environment_evidence"] = {
            "status": "legacy_unrecorded",
            "scope": "Historical profile/compiler/lock matching only; explicit environment overrides were not recorded.",
        }
    else:
        environments = [build.get("build_environment") for build in (base, head)]
        complete = all(isinstance(value, dict)
                       and set(BUILD_ENVIRONMENT_KEYS).issubset(value)
                       and all(item is None or isinstance(item, str) for item in value.values())
                       for value in environments)
        matched = complete and environments[0] == environments[1]
        comparator["build_environment_evidence"] = {
            "status": "matched_recorded_variables" if matched else "missing_or_mismatched",
            "scope": "Explicit recorded build variables only; not a claim about all external Cargo configuration.",
        }
        if not matched:
            environment_error = "Unmatched or missing build input: build_environment."
    if base.get("package") == head.get("package") == "apikit-bench-managed":
        source_hashes = [build.get("product_source_sha256") for build in (base, head)]
        source_hashes_known = all(isinstance(value, str) and re.fullmatch(r"[0-9a-f]{64}", value)
                                  for value in source_hashes)
        comparator["product_source_comparison"] = "content_sha256" if source_hashes_known else "legacy_revision_only"
        if (base.get("revision") != head.get("revision")
                or (source_hashes_known and source_hashes[0] != source_hashes[1])):
            lane = "apikit_revision_regression"
        elif base.get("features") != head.get("features"):
            active = report.get("settings", {}).get("active_adapters", report.get("active_adapters", False))
            lane = "active_feature_comparison" if active else "enabled_unused_features"
        else:
            lane = "apikit_configuration_comparison"
        reason = "Direct-Axum product overhead targets do not apply to this comparison lane."
        if environment_error:
            reason += " " + environment_error
        return lane, False, False, reason, comparator
    if base.get("package") != "apikit-bench-raw" or head.get("package") != "apikit-bench-managed":
        return "unknown", None, False, "The reference is not direct Axum and the candidate is not APIKit.", comparator
    if environment_error:
        return "runtime_overhead", True, False, environment_error, comparator
    # Shared sources, pins and compiler are recorded by the existing build tool.
    # A documented but different lock requires an explicit reviewed equivalence
    # assessment, not an automatic pass based on variant labels.
    for key in ("rustc", "cargo", "profile", "features", "lock_sha256", "common_source_sha256"):
        if (key not in base or key not in head or base[key] is None or base[key] != head[key]
                or (key != "features" and not base[key])):
            return "runtime_overhead", True, False, f"Unmatched or missing build input: {key}.", comparator
    if reference.endswith("metrics") != candidate.endswith("metrics"):
        return "runtime_overhead", True, False, "In-process metrics activation differs between variants.", comparator
    return "runtime_overhead", True, True, None, comparator


def valid_runtime_evidence(report, reference, candidate, rows, path, resources):
    if report.get("measurement_complete") is not True:
        return "The measurement did not complete; partial results are not acceptance."
    expected = report.get("settings", {}).get("trials")
    if not isinstance(expected, int) or expected < 1:
        return "The predeclared trial count is unavailable."
    for variant in (reference, candidate):
        selected = [row for row in rows if row["variant"] == variant]
        if len(selected) != expected or {row.get("trial") for row in selected} != set(range(expected)):
            return "The paired scenario does not contain every declared trial."
        if any(not finite(row.get("successes")) or row["successes"] <= 0 or row.get("failures") != 0 for row in selected):
            return "Failed, missing or invalid responses cannot establish performance acceptance."
        parity = [item for item in report.get("parity", []) if item.get("variant") == variant]
        if not any(item.get("capacity_probe", {}).get("capacity") == 1
                   and item["capacity_probe"].get("rejected_while_occupied") is True
                   and item["capacity_probe"].get("reusable_after_timeout") is True for item in parity):
            return "The required bounded-capacity parity evidence is unavailable."
        def signatures(item, key):
            checks = item.get(key, [])
            if not isinstance(checks, list) or any(not isinstance(check, dict) for check in checks):
                return None
            return [(check.get("method"), check.get("path"), check.get("status")) for check in checks]
        if not any(item.get("resources") == resources and signatures(item, "checks") == REQUIRED_PARITY for item in parity):
            return "The required body, status, deadline and error parity evidence is unavailable."
        if report.get("settings", {}).get("active_adapters"):
            if not any(signatures(item, "active_checks") == REQUIRED_ACTIVE_PARITY for item in parity):
                return "The actively exercised adapter has no parity evidence."
    return None


def metric_evidence_error(rows, reference, candidate, sample_key, effect):
    """A cached effect cannot certify absent, invalid or changed raw samples."""
    if not isinstance(effect, dict):
        return "This metric has no paired effect."
    if any(not finite(row.get(sample_key)) or row[sample_key] <= 0 for row in rows):
        return "This metric has missing, nonpositive or nonfinite raw observations."
    before = {row["trial"]: row[sample_key] for row in rows if row["variant"] == reference}
    after = {row["trial"]: row[sample_key] for row in rows if row["variant"] == candidate}
    if not before or set(before) != set(after) or effect.get("paired_trials") != len(before):
        return "This metric's paired effect does not cover the recorded trial pairs."
    actual = [100 * (after[trial] / before[trial] - 1) for trial in sorted(before)]
    stored = effect.get("trial_percent_changes")
    if (not isinstance(stored, list) or len(actual) != len(stored)
            or any(not finite(value) or not math.isclose(value, expected, abs_tol=1e-12)
                   for value, expected in zip(stored, actual))
            or not finite(effect.get("median_percent_change"))
            or not math.isclose(effect["median_percent_change"], statistics.median(actual), abs_tol=1e-12)):
        return "This metric's paired effect is stale or inconsistent with its raw observations."
    return None


def runtime_report(report):
    comparisons = []
    keys = {"throughput_loss_percent": ("throughput", "success_requests_per_second"),
            "p50_increase_percent": ("p50", "p50_ms"), "p99_increase_percent": ("p99", "p99_ms"),
            "cpu_per_request_increase_percent": ("cpu_per_request", "server_cpu_us_per_request"),
            "peak_rss_increase_percent": ("peak_rss", "rss_peak_sampled_bytes")}
    exclusions = report.get("limitations", [])
    for comparison in report.get("comparisons", []):
        reference, candidate = comparison["reference"], comparison["candidate"]
        lane, applicable, comparable, reason, comparator = comparison_scope(report, reference, candidate)
        rows = [row for row in report["runs"] if row["path"] == comparison["path"]
                and row["resources"] == comparison["resources"] and row["variant"] in (reference, candidate)]
        invalid = valid_runtime_evidence(report, reference, candidate, rows, comparison["path"], comparison["resources"])
        if invalid and applicable is not False:
            comparable, reason = False, invalid
        metrics = []
        for metric, (effect_key, sample_key) in keys.items():
            data = {name: [{"trial": row.get("trial"), "value": row.get(sample_key)}
                           for row in rows if row["variant"] == variant]
                    for name, variant in (("reference", reference), ("candidate", candidate))}
            metric_error = metric_evidence_error(rows, reference, candidate, sample_key, comparison.get(effect_key))
            metrics.append(effect_assessment(metric, comparison.get(effect_key), data,
                                            comparable=comparable and not metric_error, applicable=applicable,
                                            reason=reason or metric_error, exclusions=exclusions))
        metrics.append(assessment("allocation_count_per_request_increase_percent", (15, 5),
                                  applicable=applicable, comparable=comparable,
                                  reason="Timing runs do not measure allocation counts; separate DHAT observations are retained."))
        metrics.append({"metric": "disabled_optional_runtime_work", "data": None,
                        "applicable": applicable, "comparable": False,
                        "reason": "An enabled-unused or whole-framework comparison cannot prove absent work for disabled modules. Feature-graph and code-path evidence are also required.",
                        "primary": {"target": "no_measurable_additional_work", "status": "not_applicable" if applicable is False else "unverified"},
                        "advanced": {"target": "no_measurable_additional_work", "status": "not_applicable" if applicable is False else "unverified"}})
        comparisons.append({"lane": lane, "comparator": comparator,
                            "scenario": {"path": comparison["path"], "resources": comparison["resources"]},
                            "metrics": metrics})
    return target_set(comparisons=comparisons, production_acceptance="unverified",
                      unmeasured_profiles=["active gRPC", "background jobs", "event bus", "webhooks", "WebSocket/SSE"],
                      reason="Only the recorded bounded HTTP/1 scenarios are measured. No portfolio average or production acceptance is inferred.")


def allocation_report(report):
    groups = {}
    for row in report["runs"]:
        groups.setdefault((row["path"], row["resources"]), []).append(row)
    comparisons = []
    for (path, resources), rows in groups.items():
        for index, candidate in enumerate(rows):
            for reference in rows[:index]:
                lane, applicable, comparable, reason, comparator = comparison_scope(report, reference["variant"], candidate["variant"])
                before, after = reference["marginal_allocations_per_request"], candidate["marginal_allocations_per_request"]
                value = 100 * (after / before - 1) if finite(before) and before > 0 and finite(after) and after >= 0 else None
                metric = assessment("allocation_count_per_request_increase_percent", (15, 5),
                                    value=value, data={"reference": before, "candidate": after},
                                    applicable=applicable, comparable=comparable,
                                    reason=reason or "One N/2N process pair is not repeated independent allocation evidence; no 95% interval exists.",
                                    exclusions=["Instrumented allocation observations are separate from release timing."])
                comparisons.append({"lane": lane, "comparator": comparator,
                                    "scenario": {"path": path, "resources": resources}, "metrics": [metric]})
    return target_set(comparisons=comparisons, production_acceptance="unverified")


def code_report(result):
    comparison, categories = result["comparison"], result["categories"]
    before, after = comparison["axum_infrastructure_lines"], comparison["apikit_infrastructure_lines"]
    exclusions = result["non_equivalent_capabilities"]
    reason = "The counted whole-application scope includes declared non-equivalent capabilities; no matched source-only profile is established."
    metrics = [assessment("infrastructure_source_reduction_percent", (20, 40), direction="minimum",
                          value=100 * (before - after) / before if before > 0 else None,
                          data={"reference": before, "candidate": after, "unit": result["metric"]},
                          exact=True, comparable=False, reason=reason, exclusions=exclusions,
                          confidence={"method": "exact declared source inventory with per-file SHA-256; not a sampled trial"})]
    for metric, limits in PRODUCTIVITY_TARGETS.items():
        if metric != "infrastructure_source_reduction_percent":
            metrics.append(assessment(metric, limits, direction="minimum", applicable=None,
                                      reason="No matched successful task trials or this metric were recorded. Source lines are not a proxy.",
                                      exclusions=["Framework capability and CI correctness are separate evidence lanes."]))
    totals = {}
    for implementation in ("axum", "apikit"):
        selected = [categories[f"{implementation}_infrastructure"], categories[f"{implementation}_configuration"]]
        totals[implementation] = {"nonblank_noncomment_lines": sum(category["code_lines"] for category in selected),
                                  "physical_lines": sum(item["physical_lines"] for category in selected for item in category["files"]),
                                  "categories": [f"{implementation}_infrastructure", f"{implementation}_configuration"]}
    baseline, candidate = totals["axum"]["nonblank_noncomment_lines"], totals["apikit"]["nonblank_noncomment_lines"]
    return target_set(lane="developer_productivity", profile="orders-inventory-v1",
                      comparator={"reference": "direct Axum application", "candidate": "APIKit application",
                                  "manifest": "examples/orders-inventory/comparison.json"},
                      metrics=metrics, whole_product_acceptance="unverified",
                      authored_infrastructure_burden={"counts": totals,
                          "reduction_percent": 100 * (baseline - candidate) / baseline if baseline > 0 else None,
                          "scope": "Runtime infrastructure including all Rust wiring/manual glue, plus authored Cargo configuration. Shared domain, verification/scripts/fixtures and unmodified generated output remain separately reported or excluded symmetrically.",
                          "status": "unverified", "reason": reason})
