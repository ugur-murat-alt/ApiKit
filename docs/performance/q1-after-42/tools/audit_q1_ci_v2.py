#!/usr/bin/env python3
"""Verify preselected CI ZIP bytes, embedded provenance and complete ordinary cohorts."""
import argparse
import hashlib
import itertools
import json
from pathlib import Path, PurePosixPath
import re
import statistics
import sys
import tomllib
import zipfile

from summarize_q1_campaign_v2 import medians, targets


def sha(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def baseline_reconciliation(archive_path, manifest, documents, report, role, local):
    """Verify the one documented removal of an unmeasured raw workspace member.

    The observed hashes remain different. This is a separate structural and
    dependency-inventory receipt, never a replacement for retained target rules.
    """
    require(role in ('base', 'control') and 'head' in report['variant_provenance'],
            'baseline reconciliation is restricted to the measured base/control')
    before = report['variant_provenance'][role]['build']
    after = report['variant_provenance']['head']['build']
    require(documents.get('base/build.json') == before and documents.get('head/build.json') == after,
            'baseline reconciliation build locations do not match the measured roles')
    members = {item['path']: item for item in manifest}
    names = ('baseline-lock/audit.json', 'baseline-lock/Cargo.lock',
             'baseline-lock/baseline-workspace.toml', 'baseline-lock/candidate-workspace.toml',
             'baseline-lock/baseline-fixture.toml', 'baseline-lock/candidate-fixture.toml',
             'base/Cargo.lock', 'head/Cargo.lock', 'base/dependencies.txt', 'head/dependencies.txt')
    payloads = {}
    with zipfile.ZipFile(archive_path) as archive:
        for name in names:
            require(name in members and members[name]['bytes'] <= 2 * 1024 * 1024,
                    'missing or unexpectedly large baseline reconciliation member: ' + name)
            payload = archive.read(name)
            require(len(payload) == members[name]['bytes'] and
                    hashlib.sha256(payload).hexdigest() == members[name]['sha256'],
                    'baseline member changed after complete ZIP verification: ' + name)
            payloads[name] = payload
    audit = json.loads(payloads['baseline-lock/audit.json'])
    require(audit == documents.get('baseline-lock/audit.json') and audit.get('schema_version') == 4,
            'baseline audit JSON identity or schema differs')
    require(before['revision'] == local['base-default']['revision'] and
            after['revision'] == local['final-default']['revision'] and
            audit['requested_baseline_ref'] == before['revision'] and
            audit['baseline_product_revision'] == before['revision'] and
            audit['candidate_product_revision'] == after['revision'] and
            audit['comparison_basis'] == 'requested baseline',
            'baseline audit does not describe the fixed measured product revisions')
    require(before['features'] == after['features'] == audit['features'] and
            before['resolved_fixture_features'] == after['resolved_fixture_features'],
            'baseline reconciliation changes the measured fixture features')
    bindings = {
        'baseline-lock/Cargo.lock': before['lock_sha256'],
        'base/Cargo.lock': before['lock_sha256'],
        'head/Cargo.lock': after['lock_sha256'],
        'baseline-lock/baseline-workspace.toml': before['workspace_manifest_sha256'],
        'baseline-lock/candidate-workspace.toml': after['workspace_manifest_sha256'],
        'baseline-lock/baseline-fixture.toml': before['fixture_manifest_sha256'],
        'baseline-lock/candidate-fixture.toml': after['fixture_manifest_sha256'],
    }
    require(all(members[name]['sha256'] == expected for name, expected in bindings.items()),
            'baseline reconciliation bytes disagree with measured build hashes')
    require(after['lock_sha256'] == local['final-default']['lock_sha256'] and
            after['workspace_manifest_sha256'] == local['final-default']['workspace_manifest_sha256'] and
            after['fixture_manifest_sha256'] == local['final-default']['fixture_manifest_sha256'],
            'candidate reconciliation inputs differ from the retained candidate fixture')
    require(payloads['baseline-lock/Cargo.lock'] == payloads['base/Cargo.lock'] and
            payloads['baseline-lock/baseline-fixture.toml'] == payloads['baseline-lock/candidate-fixture.toml'],
            'baseline lock copy or measured managed fixture differs')
    candidate_workspace = payloads['baseline-lock/candidate-workspace.toml']
    baseline_workspace = payloads['baseline-lock/baseline-workspace.toml']
    original_line, reconciled_line = b'members = ["raw", "apikit"]', b'members = ["apikit"]'
    require(candidate_workspace.count(original_line) == 1 and
            baseline_workspace == candidate_workspace.replace(original_line, reconciled_line, 1),
            'baseline workspace differs by more than the exact unmeasured raw-member removal')
    candidate_toml = tomllib.loads(candidate_workspace.decode())
    baseline_toml = tomllib.loads(baseline_workspace.decode())
    require(candidate_toml['workspace']['members'] == ['raw', 'apikit'] and
            baseline_toml['workspace']['members'] == ['apikit'], 'unexpected reconciled workspace members')
    require(audit['baseline_workspace_reconciliation'] == {
                'removed_unmeasured_members': ['raw'],
                'original_workspace_manifest': candidate_workspace.decode()},
            'baseline workspace audit does not match the retained manifest bytes')

    locks = {name: tomllib.loads(payloads[name + '/Cargo.lock'].decode()) for name in ('base', 'head')}
    def lock_inventory(lock):
        registry, paths = {}, {}
        for package in lock['package']:
            if package.get('source'):
                key = (package['name'], package['version'], package['source'])
                require(key not in registry, 'duplicate registry release in reconciled lock')
                registry[key] = package
            else:
                require(package['name'] not in paths, 'ambiguous path package in reconciled lock')
                paths[package['name']] = package
        return registry, paths
    baseline_registry, baseline_paths = lock_inventory(locks['base'])
    candidate_registry, candidate_paths = lock_inventory(locks['head'])
    require(baseline_registry and baseline_registry == candidate_registry,
            'full registry release rows, checksums or dependency edges differ')
    require({key: value for key, value in locks['base'].items() if key != 'package'} ==
            {key: value for key, value in locks['head'].items() if key != 'package'},
            'non-package Cargo.lock fields differ')
    require('apikit-bench-raw' not in baseline_paths and 'apikit-bench-raw' in candidate_paths and
            baseline_paths == {key: value for key, value in candidate_paths.items() if key != 'apikit-bench-raw'},
            'path packages differ by more than removal of the unmeasured raw fixture')
    require(audit['baseline_path_packages'] == baseline_paths and
            audit['candidate_path_packages'] == candidate_paths and
            audit['changed_path_packages'] == ['apikit-bench-raw'] and
            audit['baseline_lock_sha256'] == before['lock_sha256'] and
            audit['candidate_lock_sha256'] == after['lock_sha256'],
            'baseline lock audit differs from actual retained Cargo.lock rows')
    require(audit['registry_solution_identical'] is True and audit['active_registry_pin_drift'] is False and
            audit['shared_registry_release_integrity_identical'] is True and
            audit['active_registry_graph_identical'] is True and
            audit['pruned_candidate_inactive_registry_packages'] == [] and
            audit['restored_baseline_inactive_registry_packages'] == [] and
            audit['removed_unavailable_baseline_feature_forwarding'] == {} and
            audit['candidate_active_graph_additions'] == [] and audit['candidate_active_graph_removals'] == [],
            'baseline audit claims a broader transformation than the verified raw-member removal')

    def measured_inventory(name, build, registry, paths):
        lines = payloads[name + '/dependencies.txt'].decode().splitlines()
        require(lines and len({line.removesuffix(' (*)') for line in lines}) ==
                build['resolved_normal_build_package_count'], 'measured dependency inventory count differs')
        pairs = set()
        for line in lines:
            match = re.fullmatch(r'([A-Za-z0-9_-]+) v([^ ]+)(?: .*)?', line)
            require(match is not None, 'unrecognized retained cargo-tree row')
            pairs.add(match.groups())
        all_pairs = {(item['name'], item['version']) for item in [*registry.values(), *paths.values()]}
        require(pairs.issubset(all_pairs) and any(name == 'apikit-bench-managed' for name, _ in pairs) and
                not any(name == 'apikit-bench-raw' for name, _ in pairs),
                'measured dependency tree includes an unknown package or the unmeasured raw fixture')
        active = sorted((item['name'], item['version'], item['source'], item.get('checksum', ''))
                        for item in registry.values() if (item['name'], item['version']) in pairs)
        require(active, 'measured registry dependency inventory is empty')
        return pairs, active
    baseline_pairs, baseline_active = measured_inventory('base', before, baseline_registry, baseline_paths)
    candidate_pairs, candidate_active = measured_inventory('head', after, candidate_registry, candidate_paths)
    require(baseline_pairs == candidate_pairs and baseline_active == candidate_active and
            [list(item) for item in baseline_active] == audit['baseline_active_registry_packages'] and
            [list(item) for item in candidate_active] == audit['candidate_active_registry_packages'],
            'actual measured normal/build registry inventory differs from the baseline audit')
    receipt = {'verified': True, 'kind': 'exact_unmeasured_raw_workspace_member_removal',
        'baseline_role': role, 'candidate_role': 'head', 'features': before['features'],
        'baseline_revision': before['revision'], 'candidate_revision': after['revision'],
        'baseline_lock_sha256': before['lock_sha256'], 'candidate_lock_sha256': after['lock_sha256'],
        'baseline_workspace_manifest_sha256': before['workspace_manifest_sha256'],
        'candidate_workspace_manifest_sha256': after['workspace_manifest_sha256'],
        'literal_lock_hashes_equal': before['lock_sha256'] == after['lock_sha256'],
        'literal_workspace_hashes_equal': before['workspace_manifest_sha256'] == after['workspace_manifest_sha256'],
        'removed_unmeasured_workspace_members': ['raw'], 'changed_path_packages': ['apikit-bench-raw'],
        'full_registry_package_rows_identical': True, 'registry_packages': len(baseline_registry),
        'measured_normal_build_package_pairs_identical': True,
        'measured_normal_build_packages': len(baseline_pairs), 'measured_registry_packages': len(baseline_active),
        'managed_fixture_bytes_identical': True, 'verified_members': [members[name] for name in names],
        'retained_target_decisions_unchanged': True,
        'limitation': 'This independently verifies the documented workspace/lock reconciliation. Observed hashes are not made equal; the unchanged evaluator may still mark raw-to-baseline overhead incomparable because its lock hashes differ. No target is upgraded and no timing result is replaced.'}
    return receipt, payloads


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--repo', type=Path, required=True)
    parser.add_argument('--archives', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    repo = args.repo.resolve(strict=True)
    sys.path.insert(0, str(repo / 'benchmarks'))
    import product_targets
    plan = json.loads((repo / 'docs/performance/q1-after-42/ci-evidence-import-v2.json').read_text())
    builds = repo / 'target/q1-campaign/builds'
    local = {path.parent.name: json.loads(path.read_text()) for path in builds.glob('*/build.json')}
    require(plan['product_commit'] == local['final-default']['revision'], 'plan/product snapshot mismatch')
    args.out.mkdir(parents=True, exist_ok=True)
    require(not any(args.out.iterdir()), 'CI audit output must be fresh')
    summary = {'schema_version': 1, 'workflow_run_id': plan['workflow_run_id'],
        'product_commit': plan['product_commit'],
        'scope': 'Existing standing CI cohorts only; each job/host/settings combination stays separate from every local and other CI cohort. No rerun, cross-host pooling, exclusion or replacement of local results.',
        'artifacts': [], 'cohorts': {}}
    for artifact in plan['artifacts']:
        path = args.archives / artifact['filename']
        require(path.stat().st_size == artifact['bytes'], 'CI ZIP size differs from predeclaration')
        require(sha(path) == artifact['sha256'], 'CI ZIP hash differs from predeclaration')
        label = artifact['lane']
        directory = args.out / label
        directory.mkdir()
        manifest, documents = [], {}
        print('VERIFY_ZIP_MEMBERS', label, flush=True)
        with zipfile.ZipFile(path) as archive:
            names = [info.filename for info in archive.infolist()]
            require(len(names) == len(set(names)), 'duplicate ZIP member names')
            for info in archive.infolist():
                name = PurePosixPath(info.filename)
                require(not name.is_absolute() and '..' not in name.parts and '\\' not in info.filename,
                        'unsafe ZIP member path')
                if info.is_dir():
                    continue
                h, count = hashlib.sha256(), 0
                capture = info.filename.endswith('.json') and info.file_size <= 64 * 1024 * 1024
                data = bytearray() if capture else None
                with archive.open(info) as stream:
                    while chunk := stream.read(1024 * 1024):
                        h.update(chunk)
                        count += len(chunk)
                        if capture:
                            data.extend(chunk)
                require(count == info.file_size, 'incomplete ZIP member')
                manifest.append({'path': info.filename, 'bytes': count, 'sha256': h.hexdigest()})
                if capture:
                    try:
                        document = json.loads(data)
                    except (UnicodeDecodeError, json.JSONDecodeError):
                        continue
                    documents[info.filename] = document
                    if (info.filename in ('measurements/report.json', 'metrics/report.json',
                        'comparison-basis.json', 'bench-cli.json') or info.filename.endswith('/build.json')
                        or info.filename.startswith('baseline-lock/')):
                        dest = directory / info.filename
                        dest.parent.mkdir(parents=True, exist_ok=True)
                        dest.write_bytes(data)
        (directory / 'archive-member-manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
        record = {**artifact, 'all_member_crc_reads_completed': True,
            'verified_members': len(manifest), 'uncompressed_bytes': sum(x['bytes'] for x in manifest)}
        summary['artifacts'].append(record)
        reports = [('ordinary', 'measurements/report.json', artifact['declared_trials'])]
        if label == 'public':
            reports.append(('metrics', 'metrics/report.json', 8))
        for suffix, report_name, trial_count in reports:
            require(report_name in documents, 'selected CI report unavailable: ' + report_name)
            data = documents[report_name]
            require(data.get('schema_version') == 2 and data['product_targets'].get('schema_version') == 1,
                    'unexpected report/target schema version')
            require(data.get('measurement_complete') is True, 'CI cohort is incomplete')
            require(data['settings']['trials'] == trial_count, 'unexpected CI trial count')
            require(data['settings']['seconds'] == 5 and data['settings']['warmup_seconds'] == 2,
                    'unexpected standing CI workload duration')
            require(data['settings']['concurrency'] == 16 and data['settings']['client_workers'] == 2,
                    'unexpected standing CI concurrency/client worker configuration')
            require(data['settings']['active_adapters'] is (label == 'active'), 'wrong active-adapter mode')
            require(data['settings']['ordering'] == 'rotate variants/scenarios; reverse each complete rotation block',
                    'unexpected standing paired ordering')
            require(data['limits'] == {'server_workers': 2, 'capacity': 128,
                    'request_body_bytes': 65536, 'request_timeout_ms': 2000}, 'runtime safety limits changed')
            require(data['driver_sha256'] == sha(repo / 'benchmarks/run.py') and
                data['product_targets']['evaluator_sha256'] == sha(repo / 'benchmarks/product_targets.py') and
                data['product_targets']['target_set_version'] == product_targets.TARGET_SET_VERSION,
                'driver/evaluator identity differs from retained source')
            require(str(data['run_id']) == str(plan['workflow_run_id']), 'report belongs to a different CI run')
            require(all(x.get('status') == 'passed' for x in data['attempts']), 'CI measurement attempt failed')
            require(all(x['successes'] > 0 and x['failures'] == 0 for x in data['runs']),
                    'CI completed-response condition failed')
            roles = list(data['variant_provenance'])
            expected_roles = (['head', 'head-metrics'] if suffix == 'metrics' else
                ['raw', 'base', 'head'] if label == 'public' else ['raw', 'control', 'head']
                if label == 'active' else ['default', 'optional'])
            require(set(roles) == set(expected_roles) and {x['variant'] for x in data['runs']} == set(expected_roles),
                    'missing or unexpected variant role')
            require(len(set((x['variant'], x['trial'], x['path'], x['resources']) for x in data['runs']))
                == len(data['runs']), 'duplicate CI run')
            scenarios = sorted({(x['path'], x['resources']) for x in data['runs']})
            expected_scenarios = ([('/json', 0)] if suffix == 'metrics' or label == 'all-unused' else
                [('/auth', 0), ('/cache', 0), ('/schema', 0), ('/sql', 0)] if label == 'active' else
                [('/echo', 0), ('/json', 0), ('/plaintext', 0), ('/resources', 0), ('/resources', 32)])
            require(scenarios == expected_scenarios, 'selected scenario inventory changed')
            require(len(data['runs']) == len(roles) * len(scenarios) * trial_count and
                len(data['attempts']) == len(data['runs']) + len(roles), 'unexpected run/attempt inventory')
            ordinary_attempts = [item for item in data['attempts'] if 'path' in item]
            observed_attempts = [(item['variant'], item['trial'], item['path'], item['resources']) for item in ordinary_attempts]
            observed_runs = [(item['variant'], item['trial'], item['path'], item['resources']) for item in data['runs']]
            require(len(observed_attempts) == len(observed_runs) and set(observed_attempts) == set(observed_runs),
                    'ordinary attempts do not correspond to completed runs')
            for role in roles:
                for scenario in scenarios:
                    actual = sorted(x['trial'] for x in data['runs'] if x['variant'] == role and
                                    (x['path'], x['resources']) == scenario)
                    require(actual == list(range(trial_count)), 'incomplete balanced CI trial inventory')
                capacity = [x['capacity_probe'] for x in data['parity'] if x['variant'] == role and 'capacity_probe' in x]
                require(len(capacity) == 1 and capacity[0]['rejected_while_occupied'] is True and
                    capacity[0]['reusable_after_timeout'] is True, 'missing negative capacity parity')
            provenance = []
            reconciliation = None
            embedded_builds = [value for name, value in documents.items() if name.endswith('/build.json')]
            for role, item in data['variant_provenance'].items():
                require(item['verified'] is True, 'unverified CI provenance')
                build = item['build']
                require(build.get('schema_version') == 2 and build['package'] ==
                    ('apikit-bench-raw' if role == 'raw' else 'apikit-bench-managed'), 'wrong package/build schema for role')
                require(item['binary_sha256'] == build['binary_sha256'] and
                        build['measurement_contract'] == product_targets.FIXTURE_CONTRACT,
                        'binary identity or fixture contract differs inside provenance')
                require(build in embedded_builds, 'embedded build.json disagrees with runtime provenance')
                binaries = [x for x in manifest if x['path'].endswith('/server') and
                    x['sha256'] == item['binary_sha256'] and x['bytes'] == build['binary_bytes']]
                require(binaries, 'CI binary bytes do not match runtime provenance')
                source = local['base-default'] if role in ('base', 'control') else local['final-default']
                require(build['product_source_sha256'] == source['product_source_sha256'] and
                    build['product_source_files'] == source['product_source_files'], 'unexpected product source inventory')
                require(build['revision'] == (source['revision']), 'unexpected measured Git revision')
                expected_key = ('raw-active' if label == 'active' else 'raw-default') if build['package'] == 'apikit-bench-raw' else (
                    'final-active' if label == 'active' else 'final-all' if role == 'optional' else 'final-default')
                expected = local[expected_key]
                same_fixture_keys = ('harness_sha256', 'common_source_sha256', 'fixture_manifest_sha256',
                    'workspace_manifest_sha256', 'lock_sha256', 'guarded_inputs_sha256', 'builder_sha256')
                different_keys = {key for key in same_fixture_keys if build[key] != expected[key]}
                if different_keys:
                    require(role in ('base', 'control') and reconciliation is None and
                            different_keys.issubset({'workspace_manifest_sha256', 'lock_sha256'}),
                            'CI fixture, builder, locked or guarded inputs differ from the retained source')
                    reconciliation, payloads = baseline_reconciliation(path, manifest, documents, data, role, local)
                    for name, payload in payloads.items():
                        dest = directory / name
                        if dest.exists():
                            require(dest.read_bytes() == payload, 'extracted reconciliation member changed')
                        else:
                            dest.parent.mkdir(parents=True, exist_ok=True)
                            dest.write_bytes(payload)
                    (directory / 'baseline-reconciliation-receipt.json').write_text(
                        json.dumps(reconciliation, indent=2, allow_nan=False) + '\n')
                require(build['features'] == expected['features'], 'unexpected feature selection')
                provenance.append({'variant': role, 'package': build['package'], 'revision': build['revision'],
                    'product_source_sha256': build['product_source_sha256'], 'features': build['features'],
                    'binary_sha256': build['binary_sha256'], 'binary_members': [x['path'] for x in binaries],
                    'full_product_inventory_matches_fixed_source': True,
                    'fixture_sources_builder_and_guarded_inputs_match_retained_source': True,
                    'observed_lock_sha256': build['lock_sha256'],
                    'observed_workspace_manifest_sha256': build['workspace_manifest_sha256'],
                    'retained_snapshot_lock_sha256': expected['lock_sha256'],
                    'retained_snapshot_workspace_manifest_sha256': expected['workspace_manifest_sha256'],
                    'workspace_lock_identity': 'verified_baseline_reconciliation' if different_keys else
                                               'byte_identical_to_retained_snapshot'})
            values = list(data['variant_provenance'].values())
            parity_keys = ('rustc', 'cargo', 'profile', 'common_source_sha256', 'build_environment')
            require(all(all(item['build'][key] == values[0]['build'][key] for item in values)
                        for key in parity_keys), 'within-cohort compiler/profile/environment parity differs')
            anchor = data['variant_provenance']['head' if 'head' in roles else 'default']['build']
            for role, item in data['variant_provenance'].items():
                for key in ('lock_sha256', 'workspace_manifest_sha256'):
                    require(item['build'][key] == anchor[key] or
                            (reconciliation is not None and role == reconciliation['baseline_role'] and
                             item['build'][key] == reconciliation['baseline_' + key] and
                             anchor[key] == reconciliation['candidate_' + key]),
                            'within-cohort lock/workspace differs without exact baseline reconciliation')
            numeric_keys = {'throughput': 'success_requests_per_second', 'p50': 'p50_ms',
                'p99': 'p99_ms', 'cpu_per_request': 'server_cpu_us_per_request', 'peak_rss': 'rss_peak_sampled_bytes'}
            expected_comparisons = {(a, b, path, resources) for a, b in itertools.combinations(expected_roles, 2)
                                    for path, resources in scenarios}
            actual_comparisons = [(item['reference'], item['candidate'], item['path'], item['resources'])
                                  for item in data['comparisons']]
            require(len(actual_comparisons) == len(expected_comparisons) and
                set(actual_comparisons) == expected_comparisons, 'missing or duplicate selected comparison')
            for compared in data['comparisons']:
                left, right = compared['reference'], compared['candidate']
                rows = [item for item in data['runs'] if item['variant'] in (left, right) and
                    (item['path'], item['resources']) == (compared['path'], compared['resources'])]
                invalid = product_targets.valid_runtime_evidence(data, left, right, rows,
                    compared['path'], compared['resources'])
                require(invalid is None, invalid or 'runtime parity evidence is invalid')
                for effect_key, sample_key in numeric_keys.items():
                    invalid = product_targets.metric_evidence_error(rows, left, right, sample_key, compared[effect_key])
                    require(invalid is None, invalid or 'cached effect differs from raw trial values')
            require(product_targets.runtime_report(data) == data['product_targets'],
                    'retained target decisions differ from the unchanged evaluator and raw observations')
            keys = ('success_requests_per_second', 'p50_ms', 'p99_ms', 'server_cpu_us_per_request',
                    'rss_peak_sampled_bytes', 'application_startup_seconds', 'process_start_to_listen_seconds',
                    'client_cpu_percent_allocated_workers')
            summary['cohorts'][label + '-' + suffix] = {'measurement_complete': True,
                'report_member': report_name, 'report_sha256': next(x['sha256'] for x in manifest if x['path'] == report_name),
                'settings': data['settings'], 'host': {key: data.get(key) for key in
                    ('platform', 'machine', 'cpu_count', 'cpuinfo', 'run_id', 'run_attempt', 'python')},
                'compiler_profile': {key: values[0]['build'][key] for key in parity_keys},
                'compiler_profile_scope': 'Identical fields across all cohort variants; observed per-role lock/workspace hashes and any exact reconciliation remain separate.',
                'baseline_reconciliation': reconciliation,
                'verified_provenance': provenance, 'runs': len(data['runs']),
                'successful_complete_responses': sum(x['successes'] for x in data['runs']), 'failed_responses': 0,
                'parity_records': len(data['parity']), 'attempts': len(data['attempts']),
                'ordinary_and_active_parity_signatures_verified': True,
                'cached_trial_effects_match_raw_samples': True,
                'unchanged_target_decisions_verified': True,
                'medians': medians(data['runs'], keys), 'comparisons': data['comparisons'],
                'target_comparisons': targets(data['product_targets']['comparisons']),
                'trial_values': [{key: item[key] for key in ('variant', 'trial', 'path', 'resources', *keys)}
                                 for item in data['runs']]}
            print('VERIFIED_COHORT', label + '-' + suffix, len(data['runs']), flush=True)
    summary['all_selected_cohorts_verified'] = True
    (args.out / 'ci-results-v2.json').write_text(json.dumps(summary, indent=2, allow_nan=False) + '\n')
    print(json.dumps({'selected_artifacts': len(summary['artifacts']), 'verified_cohorts': len(summary['cohorts'])}), flush=True)


if __name__ == '__main__':
    main()
