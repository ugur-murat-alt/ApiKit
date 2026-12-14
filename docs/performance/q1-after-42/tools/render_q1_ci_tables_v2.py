#!/usr/bin/env python3
"""Render audited CI cohorts; copy retained statistics and decisions without recalculation."""
import argparse
import json
from pathlib import Path


COHORTS = (
    ('public-ordinary', 'Public ordinary HTTP', ('raw', 'base', 'head')),
    ('active-ordinary', 'Active ordinary HTTP', ('raw', 'control', 'head')),
    ('public-metrics', 'Explicit metrics configuration', ('head', 'head-metrics')),
    ('all-unused-ordinary', 'Default versus compiled-unused optional features', ('default', 'optional')),
)
EFFECTS = ('throughput', 'p50', 'p99', 'cpu_per_request', 'peak_rss')


def cell(value):
    if value is None:
        return 'not recorded'
    if isinstance(value, (dict, list, bool)):
        value = json.dumps(value, sort_keys=True, ensure_ascii=False)
    return str(value).replace('|', '\\|').replace('\r', '').replace('\n', ' / ')


def table(headers, rows):
    return '\n'.join([
        '| ' + ' | '.join(map(cell, headers)) + ' |',
        '|' + '|'.join('---' for _ in headers) + '|',
        *['| ' + ' | '.join(map(cell, row)) + ' |' for row in rows],
    ]) + '\n'


def scenario(row):
    item = row.get('scenario', row)
    return f"`{item['path']}`; resources={item['resources']}"


def effect(value):
    if not value or value.get('median_percent_change') is None or value.get('ci_percent') is None:
        return 'unverified: retained interval unavailable'
    if value.get('confidence') != 0.95:
        raise ValueError('refusing to label a non-95% retained interval as 95%')
    low, high = value['ci_percent']
    return f"{value['median_percent_change']:+.3f}% [{low:+.3f}, {high:+.3f}]"


def effects_table(rows):
    return table(['Scenario', 'Reference → candidate', 'Throughput change', 'P50 change',
                  'P99 change', 'CPU/request change', 'Total peak RSS change'], [
        [scenario(item), item['reference'] + ' → ' + item['candidate'],
         *[effect(item.get(key)) for key in EFFECTS]] for item in rows
    ])


def target_metric(data, compared, name):
    matches = [item for item in data['target_comparisons']
               if item['reference'] == compared['reference'] and item['candidate'] == compared['candidate']
               and item['scenario'] == {'path': compared['path'], 'resources': compared['resources']}]
    if len(matches) != 1:
        raise ValueError('missing or duplicate retained target comparison')
    metrics = [item for item in matches[0]['metrics'] if item['metric'] == name]
    if len(metrics) != 1:
        raise ValueError('missing or duplicate retained CPU/RSS assessment')
    return metrics[0]


def verdict(value):
    result = value['status']
    if value.get('threshold_percent') is not None:
        result += f" (stored limit {value['threshold_percent']:g}%"
        if value.get('inclusive') is not None:
            result += '; inclusive=' + str(value['inclusive']).lower()
        result += ')'
    return result


def cpu_models(cpuinfo):
    # Host identity presentation only; the full captured text stays in the input JSON.
    if not isinstance(cpuinfo, str):
        return 'not recorded'
    names = []
    for line in cpuinfo.splitlines():
        key, separator, value = line.partition(':')
        if separator and key.strip() in ('model name', 'Hardware', 'Processor'):
            value = value.strip()
            if value and value not in names:
                names.append(value)
    return '; '.join(names) or 'see retained cpuinfo in summary'


def identity(data, roles):
    provenance = {item['variant']: item for item in data['verified_provenance']}
    if set(provenance) != set(roles) or len(provenance) != len(data['verified_provenance']):
        raise ValueError('unexpected or duplicate cohort source roles')
    host = data['host']
    output = [table(['Host / report identity', 'Retained value'], [
        *[[key, host.get(key)] for key in
          ('platform', 'machine', 'cpu_count', 'run_id', 'run_attempt', 'python')],
        ['CPU model(s)', cpu_models(host.get('cpuinfo'))],
        ['Report member', data['report_member']],
        ['Report SHA-256', data['report_sha256']],
    ])]
    output.append('Source roles and binary identities:\n')
    output.append(table(['Role', 'Package', 'Product revision', 'Product inventory SHA-256',
                         'Features', 'Binary SHA-256'], [
        [role, provenance[role]['package'], provenance[role]['revision'],
         provenance[role]['product_source_sha256'], provenance[role]['features'],
         provenance[role]['binary_sha256']] for role in roles
    ]))
    output.append('Within-cohort compiler, profile, lock and build-environment identity:\n\n```json\n'
                  + json.dumps(data['compiler_profile'], indent=2, ensure_ascii=False) + '\n```\n')
    output.append('Workload settings for this cohort only:\n\n```json\n'
                  + json.dumps(data['settings'], indent=2, ensure_ascii=False) + '\n```\n')
    output.append(table(['Retained audit check', 'Verified'], [
        [key, data[key]] for key in ('ordinary_and_active_parity_signatures_verified',
                                    'cached_trial_effects_match_raw_samples',
                                    'unchanged_target_decisions_verified')
    ]))
    return output


def render_cohort(label, heading, roles, data):
    output = ['### ' + heading + ' — `' + label + '`\n']
    if data['measurement_complete'] is not True:
        output.append('Incomplete cohort. No acceptance conclusion or completed-cohort table is rendered.\n')
        return output
    output.extend(identity(data, roles))
    output.append(f"{data['runs']:,} completed measured runs; "
                  f"{data['successful_complete_responses']:,} successful complete responses; "
                  f"{data['failed_responses']:,} failed responses; "
                  f"{data['attempts']:,} retained attempts; {data['parity_records']:,} parity records.\n")
    output.append('Descriptive medians already stored by the audit (unit conversion and display rounding only):\n')
    output.append(table(['Scenario', 'Variant', 'Trials', 'CPU µs/request', 'Total peak RSS MiB',
                         'Requests/s', 'P50 ms', 'P99 ms'], [
        [scenario(item), item['variant'], item['trials'], f"{item['server_cpu_us_per_request']:.3f}",
         f"{item['rss_peak_sampled_bytes'] / 1048576:.3f}",
         f"{item['success_requests_per_second']:.1f}", f"{item['p50_ms']:.4f}", f"{item['p99_ms']:.4f}"]
        for item in data['medians']
    ]))
    methods = []
    for compared in data['comparisons']:
        for key in EFFECTS:
            item = compared.get(key)
            if item:
                row = [item.get(name) for name in ('confidence', 'paired_trials', 'method', 'resamples', 'seed')]
                if row not in methods:
                    methods.append(row)
    output.append('Retained paired-effect method metadata:\n')
    output.append(table(['Confidence', 'Paired trials', 'Method', 'Resamples', 'Seed'], methods))
    if label in ('public-ordinary', 'active-ordinary'):
        native = [item for item in data['comparisons']
                  if (item['reference'], item['candidate']) == ('raw', 'head')]
        if not native:
            raise ValueError('native/head comparisons missing from ordinary cohort')
        output.append('#### Candidate relative to native Axum — `raw → head`\n')
        output.append(effects_table(native))
        target_rows = []
        for compared in native:
            for title, key, metric in (
                ('CPU/request', 'cpu_per_request', 'cpu_per_request_increase_percent'),
                ('Total peak RSS', 'peak_rss', 'peak_rss_increase_percent'),
            ):
                value = target_metric(data, compared, metric)
                target_rows.append([scenario(compared), title, effect(compared.get(key)),
                                    verdict(value['primary']), verdict(value['advanced']),
                                    value['applicable'], value['comparable'], value.get('reason')])
        output.append('Stored CPU/RSS target verdicts; limits and statuses are copied without reevaluation:\n')
        output.append(table(['Scenario', 'Metric', 'Effect [95% CI]', 'Primary', 'Advanced',
                             'Applicable', 'Comparable', 'Retained reason'], target_rows))
        source_role = 'base' if label == 'public-ordinary' else 'control'
        source = [item for item in data['comparisons']
                  if (item['reference'], item['candidate']) == (source_role, 'head')]
        if not source:
            raise ValueError('previous-source/head comparisons missing from ordinary cohort')
        output.append(f'#### Previous APIKit source — `{source_role} → head`\n')
        output.append('This comparison keeps its previous-APIKit denominator; it is separate from native-Axum acceptance.\n')
        output.append(effects_table(source))
        remaining = [item for item in data['comparisons']
                     if (item['reference'], item['candidate']) not in (('raw', 'head'), (source_role, 'head'))]
        if remaining:
            output.append('#### Other retained pairs within this cohort\n')
            output.append(effects_table(remaining))
    else:
        pair = ('head', 'head-metrics') if label == 'public-metrics' else ('default', 'optional')
        if not any((item['reference'], item['candidate']) == pair for item in data['comparisons']):
            raise ValueError('required within-source configuration comparison missing')
        output.append('#### Configuration comparison — `' + ' → '.join(pair) + '`\n')
        output.append('All five retained paired metrics are shown. This is a configuration comparison at fixed '
                      'product source, not a native-Axum or previous-source denominator.\n')
        output.append(effects_table(data['comparisons']))
    return output


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--summary', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    if args.summary.resolve() == args.out.resolve():
        parser.error('output must not overwrite the input JSON')
    summary = json.loads(args.summary.read_text())
    if summary.get('schema_version') != 1 or set(summary['cohorts']) != {item[0] for item in COHORTS}:
        raise ValueError('expected the four cohorts emitted by audit_q1_ci_v2.py schema 1')
    output = ['## Retained CI cohort results\n',
              'Each cohort below retains its own host, compiler, workload, source roles and denominators. '
              'No local or cross-host values are pooled. Effects, confidence intervals and target decisions '
              'are copied from the audited summary; no statistics, resampling or acceptance thresholds are recomputed.\n',
              table(['Workflow run', 'Product commit', 'All selected cohorts verified'], [[
                  summary['workflow_run_id'], summary['product_commit'], summary.get('all_selected_cohorts_verified')]]),
              table(['Cohort', 'Complete', 'Measured runs', 'Successful complete responses',
                     'Failed responses', 'Attempts', 'Parity records'], [[
                  label, data['measurement_complete'], data.get('runs'), data.get('successful_complete_responses'),
                  data.get('failed_responses'), data.get('attempts'), data.get('parity_records')]
                  for label, _, _ in COHORTS for data in [summary['cohorts'][label]]]),
              '### Imported artifact identity\n',
              table(['Lane', 'Archive filename', 'Bytes', 'SHA-256', 'Members verified', 'CRC reads complete'], [[
                  item['lane'], item['filename'], item['bytes'], item['sha256'],
                  item['verified_members'], item['all_member_crc_reads_completed']]
                  for item in summary['artifacts']]),
              'Percentage entries are retained paired median changes with their 95% intervals, not ratios '
              'of the descriptive medians. Negative CPU, RSS or latency changes mean lower observed cost; '
              'positive throughput changes mean higher observed throughput. A stored `met` ceiling does '
              'not establish improvement when an interval includes zero. Total RSS is unadjusted.\n']
    for label, heading, roles in COHORTS:
        output.extend(render_cohort(label, heading, roles, summary['cohorts'][label]))
    output.append('Full CPU-info text, per-trial values, all selected comparison pairs, source inventories and '
                  'retained target assessments remain in `ci-results-v2.json` and the underlying reports. '
                  'Archive filenames alone are not evidence of measured source identity.\n')
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text('\n'.join(output), encoding='utf-8')


if __name__ == '__main__':
    main()
