#!/usr/bin/env python3
"""Render completed Q1 cohort summaries; never recompute effects or acceptance."""
import argparse
import json
from pathlib import Path


def effect(value):
    if not value or value.get('median_percent_change') is None:
        return 'unverified'
    low, high = value['ci_percent']
    return f"{value['median_percent_change']:+.3f}% [{low:+.3f}, {high:+.3f}]"


def scenario(row):
    path = row.get('path', row.get('scenario', {}).get('path'))
    resources = row.get('resources', row.get('scenario', {}).get('resources'))
    return f'`{path}`' + (f', {resources} resources' if path == '/resources' else '')


def table(headers, rows):
    return '\n'.join(['| ' + ' | '.join(headers) + ' |',
        '|' + '|'.join('---' for _ in headers) + '|',
        *['| ' + ' | '.join(str(cell) for cell in row) + ' |' for row in rows]]) + '\n'


def comparison(data, reference, candidate, path=None, resources=0):
    return next(item for item in data['comparisons'] if item['reference'] == reference
        and item['candidate'] == candidate and (path is None or
        (item.get('path') == path and item.get('resources') == resources)))


def metric(data, reference, candidate, path, resources, name):
    target = next(item for item in data['target_comparisons'] if
        item['reference'] == reference and item['candidate'] == candidate and
        item['scenario'] == {'path': path, 'resources': resources})
    return next(item for item in target['metrics'] if item['metric'] == name)


def verdict(value):
    return value['primary']['status'] + ' / ' + value['advanced']['status']


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--summary', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    summary = json.loads(args.summary.read_text())
    cohorts = summary['cohorts']
    output = ['## Completed local cohort results\n',
        'Every interval below is the retained 95% paired-trial interval. '
        'Negative CPU, RSS, allocation or wall-time changes mean lower observed cost. '
        'A met overhead ceiling does not establish improvement when the interval includes zero.\n']
    output.append(table(['Cohort', 'Complete', 'Rows', 'Failure'], [
        [name, item['measurement_complete'], item.get('completed_run_count', 0), item.get('failure') or 'none']
        for name, item in cohorts.items()]))

    for label, heading in [('http-public', 'Public ordinary HTTP'), ('http-active', 'Active ordinary HTTP')]:
        data = cohorts[label]
        output.append('### ' + heading + '\n')
        if not data['measurement_complete']:
            output.append('Incomplete; no acceptance is inferred. Retained partial rows remain in the raw report.\n')
            continue
        output.append(f"{data['completed_run_count']} complete runs, {data['total_successes']:,} measured "
            f"successful responses, {data['total_failures']} failures. Descriptive medians are:\n")
        output.append(table(['Scenario', 'Variant', 'CPU us/request', 'Peak RSS MiB', 'Requests/s', 'P50 ms', 'P99 ms'],
            [[scenario(item), item['variant'], f"{item['server_cpu_us_per_request']:.3f}",
              f"{item['rss_peak_sampled_bytes']/1048576:.3f}", f"{item['success_requests_per_second']:.1f}",
              f"{item['p50_ms']:.4f}", f"{item['p99_ms']:.4f}"] for item in data['medians']]))
        chosen = [item for item in data['comparisons'] if item['reference'] == 'raw' and item['candidate'] == 'head']
        output.append('Candidate relative to native Axum; target columns are primary / advanced:\n')
        output.append(table(['Scenario', 'CPU/request effect', 'CPU target', 'Total peak RSS effect', 'RSS target'],
            [[scenario(item), effect(item['cpu_per_request']), verdict(metric(data, 'raw', 'head', item['path'], item['resources'],
               'cpu_per_request_increase_percent')), effect(item['peak_rss']),
               verdict(metric(data, 'raw', 'head', item['path'], item['resources'], 'peak_rss_increase_percent'))]
             for item in chosen]))
        output.append(table(['Scenario', 'Throughput change', 'P50 change', 'P99 change'],
            [[scenario(item), effect(item['throughput']), effect(item['p50']), effect(item['p99'])] for item in chosen]))
        output.append('Previous-source comparisons retain their own denominators:\n')
        pairs = [('base', 'head')] if label == 'http-public' else [('base', 'entry'), ('entry', 'head'), ('base', 'head')]
        output.append(table(['Scenario', 'Reference → candidate', 'CPU/request effect', 'Total peak RSS effect'],
            [[scenario(item), item['reference'] + ' → ' + item['candidate'],
              effect(item['cpu_per_request']), effect(item['peak_rss'])]
             for item in data['comparisons'] if (item['reference'], item['candidate']) in pairs]))

    data = cohorts['http-unused-json']
    output.append('### Compiled-unused loaded HTTP\n')
    if data['measurement_complete']:
        pairs = [('entry-default', 'final-default'), ('entry-all', 'final-all'),
                 ('entry-default', 'entry-all'), ('final-default', 'final-all')]
        output.append('The first two rows compare revisions at fixed features; the last two compare feature '
            'configurations at fixed product source. Mixed revision/feature pairs remain in JSON but do not isolate either cause.\n')
        output.append(table(['Reference → candidate', 'CPU/request effect', 'Total peak RSS effect', 'Throughput change', 'P99 change'],
            [[a + ' → ' + b, *[effect(comparison(data, a, b)[key])
                for key in ['cpu_per_request', 'peak_rss', 'throughput', 'p99']]] for a, b in pairs]))
        output.append('Retained post-work map snapshots provide this separate descriptive attribution (KiB):\n')
        map_keys = ['total_rss_bytes', 'file_executable_rss_bytes', 'file_other_rss_bytes',
                    'anonymous_rss_bytes', 'allocator_heap_rss_bytes', 'named_stack_rss_bytes']
        output.append(table(['Variant', 'Total', 'Executable files', 'Other files', 'Anonymous', 'Named heap', 'Stack'],
            [[item['variant'], *[f"{item[key]/1024:.1f}" for key in map_keys]]
                for item in data['mapping_snapshot_medians']]))
        output.append('Each cell is a separate median, so displayed component medians need not sum to the '
            'displayed total median; every individual raw snapshot reconciles exactly. These snapshots locate '
            'residency differences but do not identify the allocator arena layout or assign the whole observed '
            'difference to one CORS function. The named heap includes only its labelled map.\n')
    else:
        output.append('Incomplete; no acceptance is inferred.\n')

    data = cohorts['feature-idle']
    output.append('### Startup and idle observations\n')
    if data['measurement_complete']:
        output.append(table(['Variant', 'Process→listen ms', 'App setup ms', 'Startup RSS MiB', 'Idle peak RSS MiB',
                            'Idle CPU ticks', 'Startup CPU ticks', 'Kernel threads', 'FDs'],
            [[item['variant'], f"{item['process_start_to_listen_seconds']*1000:.3f}",
              f"{item['application_startup_seconds']*1000:.3f}", f"{item['startup_rss_bytes']/1048576:.3f}",
              f"{item['idle_peak_sampled_rss_bytes']/1048576:.3f}", item['idle_cpu_ticks'], item['startup_cpu_ticks'],
              item['kernel_threads_peak'], item['file_descriptors_peak']] for item in data['medians']]))
        pairs = [('entry-default', 'final-default'), ('entry-all', 'final-all'),
                 ('entry-default', 'entry-all'), ('final-default', 'final-all')]
        output.append(table(['Reference → candidate', 'Process→listen effect', 'App setup effect', 'Idle peak RSS effect'],
            [[a + ' → ' + b, *[effect(comparison(data, a, b)['effects'][key]) for key in
                ['process_start_to_listen_seconds', 'application_startup_seconds', 'idle_peak_sampled_rss_bytes']]]
                for a, b in pairs]))
        setup_effect = comparison(data, 'entry-all', 'final-all')['effects']['application_startup_seconds']
        output.append('The all-feature app-setup change versus entry in this cohort is '
            '**' + effect(setup_effect) + '**. ' +
            ('Its interval is adverse and is retained as a regression. ' if setup_effect['ci_percent'][0] > 0 else '') +
            'The absolute duration is short and the process-to-listen interval is separate. '
            'Reduced startup allocation events do not establish reduced startup wall time.\n')
        output.append('The application timer starts after argument parsing and includes Tokio runtime creation, '
            'route/resource setup, Api::build and loopback bind. It is not a timer around Api::build alone.\n')
        nonzero = [item for item in data['trial_values'] if item['idle_cpu_ticks'] != 0]
        if nonzero:
            output.append('Nonzero idle CPU observations are retained explicitly:\n')
            output.append(table(['Variant', 'Trial', 'Idle ticks', 'CPU ms'],
                [[item['variant'], item['trial'], item['idle_cpu_ticks'],
                  f"{item['idle_cpu_ticks']/data['cpu_ticks_per_second']*1000:.1f}"] for item in nonzero]))
        output.append(f"CPU resolution is {data['cpu_ticks_per_second']} ticks/second. Zero observed ticks "
            'does not establish zero work; kernel threads do not count Tokio tasks. '
            f"Global disabled-runtime acceptance remains **{data['disabled_runtime_acceptance']}**. "
            'Fixed-feature/fixed-source effect intervals are retained in results-v2.json.\n')
    else:
        output.append('Incomplete; no acceptance is inferred.\n')

    data = cohorts['memory-mappings']
    output.append('### Fixed-work memory attribution\n')
    if data['measurement_complete']:
        keys = ['total_rss_bytes', 'main_executable_rss_bytes', 'file_executable_rss_bytes',
                'file_other_rss_bytes', 'allocator_heap_rss_bytes', 'anonymous_rss_bytes', 'named_stack_rss_bytes']
        output.append(table(['Variant', 'Total KiB', 'Main exe KiB', 'Executable files KiB', 'Other files KiB',
                            'Named heap KiB', 'Anonymous KiB', 'Stack KiB'],
            [[item['variant'], *[f"{item[key]/1024:.1f}" if key in item else 'not present' for key in keys]]
                for item in data['medians']]))
        output.append('These are medians of six fresh-process snapshots after 100 warmup and 500 fully consumed JSON '
            'responses. The main-executable column is a subset of the file classes and must not be added again. '
            'All map totals reconcile in the retained smaps records. Anonymous mappings can contain allocator arenas, '
            'stacks and other native runtime state; the named heap is not the whole allocator. '
            'This is not a disjoint Rust-object census or the ordinary sampled peak. '
            '**No component is subtracted from total RSS acceptance.**\n')
    else:
        output.append('Incomplete; no attribution is inferred.\n')

    output.append('### PostgreSQL controlled pairs\n')
    rows = []
    for label in ['outbox-aa-previous38', 'outbox-historical-repeat', 'outbox-main-final']:
        data = cohorts[label]
        if data['measurement_complete']:
            values = {item['variant']: item['ns_per_completed_operation'] for item in data['medians']}
            rows.append([label, f"{values['base']/1000:.3f}", f"{values['head']/1000:.3f}",
                         effect(data['comparisons'][0]['wall_ns_per_completed_operation'])])
        else:
            rows.append([label, 'unverified', 'unverified', data.get('failure') or 'incomplete'])
    output.append(table(['Cohort', 'Base us/completed operation', 'Head us/completed operation', 'Paired wall-time effect'], rows))
    output.append('The operation includes producer commit, claim checks, receiver receipt commit, fenced delivery '
        'settlement and status readback. Each successful invocation must retain exactly 1,010 business rows, '
        'receipts and delivered Outbox rows including warmup, with zero failed/nonterminal rows, independent schema '
        'cleanup and normal database shutdown. AB/BA/BA/AB ordering repeats three times. '
        'Per-phase wall effects remain in JSON; PostgreSQL server CPU is not sampled. '
        'A/A is neither subtracted nor used to relabel a candidate interval.\n')

    for label, heading in [('allocations-public', 'Public repeated allocations'), ('allocations-active', 'Active repeated allocations')]:
        data = cohorts[label]
        output.append('### ' + heading + '\n')
        if not data['measurement_complete']:
            output.append('Incomplete; no allocation acceptance is inferred.\n')
            continue
        output.append('Each trial uses independent N=500 and 2N=1,000 DHAT processes after 100 warmups; '
            'the table gives descriptive medians of marginal per-request slopes.\n')
        output.append(table(['Scenario', 'Variant', 'Allocations/request', 'Allocated bytes/request'],
            [[scenario(item), item['variant'], f"{item['marginal_allocations_per_request']:.4f}",
              f"{item['marginal_allocated_bytes_per_request']:.3f}"] for item in data['medians']]))
        pairs = [('raw', 'head'), ('base', 'head')]
        if label == 'allocations-active':
            pairs += [('base', 'entry'), ('entry', 'head')]
        output.append(table(['Scenario', 'Reference → candidate', 'Allocation count effect', 'Allocated bytes effect',
                            'Count target primary / advanced'],
            [[scenario(item), item['reference'] + ' → ' + item['candidate'],
              effect(item['effects'].get('allocations')), effect(item['effects'].get('allocated_bytes')),
              verdict(item['metrics'][0])] for item in data['target_comparisons']
                if (item['reference'], item['candidate']) in pairs]))
        output.append('Whole-process peak/exit-live allocation quantities remain per process in the raw samples; '
            'they are not differenced into per-request peaks. Instrumented timing is not ordinary CPU evidence.\n')
        live = [item for item in data['whole_process_live_medians'] if item['requests'] == 1000 and
                (label == 'allocations-active' or item['path'] == '/json')]
        output.append('Whole-process DHAT peak and exit-live medians from processes that completed '
            '1,000 measured requests after 100 warmups are:\n')
        output.append(table(['Scenario', 'Variant', 'Peak requested live bytes', 'Peak blocks', 'Exit-live bytes', 'Exit-live blocks'],
            [[scenario(item), item['variant'], f"{item['peak_live_bytes']:.1f}", f"{item['peak_live_blocks']:.1f}",
              f"{item['exit_live_bytes']:.1f}", f"{item['exit_live_blocks']:.1f}"] for item in live]))
        output.append('DHAT describes requested allocator blocks under instrumentation. Native arena reserve, '
            'allocator metadata and fragmentation are not isolated by this table. These finite workloads '
            'do not establish long-duration leak or production acceptance.\n')
    output.append('The machine-readable [results-v2.json](results-v2.json) retains all selected effects, '
        'unchanged primary/advanced verdicts, trial values and SHA-256 identities of the underlying raw reports.\n')
    args.out.write_text('\n'.join(output))


if __name__ == '__main__':
    main()
