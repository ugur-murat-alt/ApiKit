#!/usr/bin/env python3
"""Summarize retained completed trials without rerunning or changing evaluators."""
import argparse
import hashlib
import json
from pathlib import Path
import statistics


def digest(path):
    with path.open('rb') as file:
        return hashlib.file_digest(file, 'sha256').hexdigest()


def metric(value):
    return {key: value.get(key) for key in ('metric', 'observed_percent', 'interval_percent',
        'confidence', 'applicable', 'comparable', 'primary', 'advanced', 'reason')}


def targets(rows):
    result = []
    for row in rows:
        comparator = row['comparator']
        result.append({'reference': comparator['reference'], 'candidate': comparator['candidate'],
            'scenario': row['scenario'], 'lane': row['lane'],
            'metrics': [metric(item) for item in row['metrics']],
            'effects': row.get('effects'), 'evidence_error': row.get('evidence_error')})
    return result


def medians(rows, keys, grouping=('variant', 'path', 'resources')):
    groups = {}
    for row in rows:
        groups.setdefault(tuple(row.get(name) for name in grouping), []).append(row)
    result = []
    for group, values in groups.items():
        result.append({**dict(zip(grouping, group)), 'trials': len(values),
            **{key: statistics.median(row[key] for row in values) for key in keys}})
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--campaign', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    cohorts = [('http-public', 'report.json', 'http'), ('http-active', 'report.json', 'http'),
        ('http-unused-json', 'report.json', 'http'), ('feature-idle', 'idle.json', 'idle'),
        ('memory-mappings', 'memory.json', 'memory'), ('outbox-aa-previous38', 'report.json', 'outbox'),
        ('outbox-historical-repeat', 'report.json', 'outbox'), ('outbox-main-final', 'report.json', 'outbox'),
        ('allocations-public', 'allocations.json', 'allocation'),
        ('allocations-active', 'allocations.json', 'allocation')]
    result = {'schema_version': 1, 'campaign': 'q1-after-42-2026-12-13-v2',
        'method': 'Descriptive medians and exact existing paired effects/target verdicts; no new exclusion, resampling, threshold, or interpretation of legacy reports.',
        'effect_note': 'Paired median percentage changes are not the ratio of the two descriptive medians.',
        'cohorts': {}}
    for label, filename, kind in cohorts:
        path = args.campaign / label / filename
        if not path.exists():
            result['cohorts'][label] = {'measurement_complete': False, 'failure': 'report unavailable'}
            continue
        data = json.loads(path.read_text())
        complete = data.get('measurement_complete') is True
        row = {'measurement_complete': complete, 'raw_report': label + '/' + filename,
            'raw_report_sha256': digest(path), 'raw_report_bytes': path.stat().st_size,
            'completed_run_count': len(data.get('runs', [])), 'failure': data.get('failure'),
            'failed_attempts': [attempt for attempt in data.get('attempts', []) if attempt.get('status') == 'failed']}
        result['cohorts'][label] = row
        if not complete:
            row['acceptance'] = 'unverified; completed partial rows remain only in the original raw report'
            continue
        if kind == 'http':
            keys = ('success_requests_per_second', 'p50_ms', 'p95_ms', 'p99_ms',
                    'server_cpu_us_per_request', 'rss_peak_sampled_bytes',
                    'process_start_to_listen_seconds', 'application_startup_seconds',
                    'startup_rss_bytes', 'client_cpu_percent_allocated_workers')
            row.update(settings=data['settings'], medians=medians(data['runs'], keys),
                comparisons=data['comparisons'], target_comparisons=targets(data['product_targets']['comparisons']),
                total_successes=sum(item['successes'] for item in data['runs']),
                total_failures=sum(item['failures'] for item in data['runs']),
                trial_values=[{key: item[key] for key in ('variant', 'path', 'resources', 'trial',
                    'successes', 'failures', *keys)} for item in data['runs']])
            mappings = []
            for item in data['runs']:
                snapshot = item['memory_after']
                classes = snapshot['classes_bytes']
                if sum(value['Rss'] for value in classes.values()) != snapshot['totals_bytes']['Rss']:
                    raise ValueError('ordinary post-work mapping classes do not reconcile')
                mappings.append({**{key: item[key] for key in ('variant', 'path', 'resources', 'trial')},
                    'total_rss_bytes': snapshot['totals_bytes']['Rss'],
                    **{name + '_rss_bytes': classes.get(name, {}).get('Rss', 0) for name in
                        ('file_executable', 'file_other', 'anonymous', 'allocator_heap', 'named_stack', 'other_special')}})
            row['mapping_snapshot_medians'] = medians(mappings, tuple(key for key in mappings[0]
                if key not in ('variant', 'path', 'resources', 'trial')))
            row['mapping_trial_values'] = mappings
            row['mapping_scope'] = 'Post-work process map snapshots outside timing; not sampled peak RSS, not a disjoint allocator/live-object census and never subtracted from target acceptance.'
        elif kind == 'allocation':
            row.update(settings=data['settings'],
                medians=medians(data['runs'], ('marginal_allocations_per_request',
                    'marginal_allocated_bytes_per_request')),
                target_comparisons=targets(data['product_targets']['comparisons']),
                trial_values=[{key: item[key] for key in ('variant', 'path', 'resources', 'trial',
                    'marginal_allocations_per_request', 'marginal_allocated_bytes_per_request', 'samples')}
                    for item in data['runs']])
            points = [{**{key: item[key] for key in ('variant', 'path', 'resources', 'trial')},
                       **sample} for item in data['runs'] for sample in item['samples']]
            row['whole_process_live_medians'] = medians(points,
                ('peak_live_bytes', 'peak_live_blocks', 'exit_live_bytes', 'exit_live_blocks'),
                ('variant', 'path', 'resources', 'requests'))
            row['live_memory_scope'] = 'Whole-process requested live heap under DHAT; neither ordinary RSS nor native allocator arena reservation/fragmentation. N and 2N peaks are not subtracted.'
        elif kind == 'idle':
            row.update(settings=data['settings'], comparisons=data['comparisons'],
                disabled_runtime_acceptance=data['disabled_runtime_acceptance'],
                medians=medians(data['runs'], ('process_start_to_listen_seconds', 'application_startup_seconds',
                    'startup_rss_bytes', 'idle_peak_sampled_rss_bytes', 'idle_cpu_ticks', 'startup_cpu_ticks',
                    'kernel_threads_peak', 'file_descriptors_peak'), ('variant',)),
                cpu_ticks_per_second=data['cpu_ticks_per_second'],
                trial_values=[{key: item[key] for key in ('variant', 'trial', 'startup_cpu_ticks',
                    'idle_cpu_ticks', 'idle_elapsed_seconds', 'post_idle_response_validated')}
                    for item in data['runs']])
        elif kind == 'outbox':
            row.update(trials=data['trials'], operations=data['operations'], warmup_operations=data['warmup_operations'],
                comparisons=data['comparisons'], postgres=data['postgres'],
                medians=medians(data['runs'], ('ns_per_completed_operation',), ('variant',)),
                trial_values=[{key: item[key] for key in ('variant', 'trial', 'ns_per_completed_operation',
                    'completed_operations', 'measured_phase_wall_ns', 'cpu_ticks_status',
                    'process_cpu_ticks_delta')} for item in data['runs']])
        elif kind == 'memory':
            values = []
            snapshots = []
            for item in data['runs']:
                snapshot_path = args.campaign / label / item['directory'] / 'snapshot.json'
                if digest(snapshot_path) != item['snapshot_sha256']:
                    raise ValueError('snapshot does not match retained collector report')
                snapshot = json.loads(snapshot_path.read_text())
                value = {'variant': item['variant'], 'trial': item['trial'],
                         'total_rss_bytes': item['totals_bytes']['Rss'],
                         'main_executable_rss_bytes': item['main_executable_bytes']['Rss']}
                for group in snapshot['by_class']:
                    value[group['class'] + '_rss_bytes'] = group['bytes']['Rss']
                values.append(value)
                snapshots.append({'directory': item['directory'], 'snapshot_sha256': item['snapshot_sha256']})
            common = set(values[0]) - {'variant', 'trial'}
            for item in values:
                common &= item.keys()
            row.update(settings=data['settings'], medians=medians(values, sorted(common), ('variant',)),
                       trial_values=values, snapshots=snapshots,
                       scope='Fixed completed workload snapshots; not sampled peak RSS or disjoint Rust-object ownership. Nothing is subtracted from the ordinary RSS target.')
    result['all_measurements_complete'] = all(row['measurement_complete'] for row in result['cohorts'].values())
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(result, indent=2, allow_nan=False) + '\n')
    print(json.dumps({'summary': str(args.out), 'all_measurements_complete': result['all_measurements_complete']}))


if __name__ == '__main__':
    main()
