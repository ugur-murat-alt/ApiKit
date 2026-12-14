#!/usr/bin/env python3
"""Serial controller for the predeclared Q1 v2 campaign; no implicit retries."""
import hashlib
import json
import os
from pathlib import Path
import signal
import subprocess
import time

ROOT = Path('/workspace/scratch/a20add72f04a')
REPO = ROOT / 'ApiKit'
OUT = REPO / 'target/q1-campaign'
BUILDS = OUT / 'builds'
ENV = os.environ.copy()
ENV.update(
    PATH=str(ROOT / 'tooling/prefix/usr/bin') + ':' + ENV['PATH'],
    PYTHONPATH=str(ROOT / 'tooling/python'),
    VALGRIND_LIB=str(ROOT / 'tooling/prefix/usr/libexec/valgrind'),
    VALGRIND_OPTS='--extra-debuginfo-path=' + str(ROOT / 'tooling/prefix/usr/lib/debug'),
)


def sha(path):
    with path.open('rb') as file:
        return hashlib.file_digest(file, 'sha256').hexdigest()


def utc():
    return time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())


def variant(label, build, executable='server'):
    return ['--variant', label + '=' + str(BUILDS / build / executable)]


def ordinary(name, specs, extra=()):
    command = ['python3', 'benchmarks/run.py', 'compare']
    for label, build in specs:
        command += variant(label, build)
    return name, command + ['--out', str(OUT / name), '--trials', '6', '--seconds', '5',
                           '--warmup', '2', '--concurrency', '16', '--client-workers', '2', *extra]


def allocations(name, specs, active=False):
    command = ['python3', 'benchmarks/profile_http_allocations.py']
    for label, build in specs:
        command += variant(label, build)
    return name, command + ['--out', str(OUT / name), '--trials', '6', '--requests', '500'] + (['--active'] if active else [])


def outbox(name, before, after):
    return name, ['python3', 'benchmarks/run_outbox_probe.py', '--postgres-bin',
        str(ROOT / 'tooling/prefix/usr/lib/postgresql/17/bin'),
        *variant('base', before, 'probe'), *variant('head', after, 'probe'),
        '--out', str(OUT / name), '--trials', '12', '--operations', '1000', '--warmup', '10',
        '--deadline-seconds', '120', '--process-timeout-seconds', '150']


def deduplicate_completed_copies(directory):
    """Only immutable preserved snapshots; never a compiler cache or changed bytes."""
    originals = {}
    for metadata in sorted(BUILDS.glob('*/build.json')):
        data = json.loads(metadata.read_text())
        name = 'server' if (metadata.parent / 'server').exists() else 'probe'
        binary = metadata.parent / name
        digest = sha(binary)
        if digest != data['binary_sha256']:
            raise ValueError('preserved original does not match build metadata: ' + str(binary))
        originals.setdefault(digest, binary)
    records = []
    for binary in sorted((directory / 'variants').rglob('*')):
        if not binary.is_file() or binary.name not in ('server', 'probe'):
            continue
        digest = sha(binary)
        original = originals.get(digest)
        if original is None:
            raise ValueError('unknown copied binary: ' + str(binary))
        if os.path.samefile(binary, original):
            continue
        if binary.stat().st_dev != original.stat().st_dev:
            records.append({'copy': str(binary), 'source': str(original), 'sha256': digest,
                            'deduplicated': False, 'reason': 'different filesystem'})
            continue
        temporary = binary.with_name(binary.name + '.verified-link')
        os.link(original, temporary)
        if sha(temporary) != digest:
            temporary.unlink()
            raise ValueError('immutable snapshot changed during deduplication')
        size = binary.stat().st_size
        os.replace(temporary, binary)
        records.append({'copy': str(binary), 'source': str(original), 'sha256': digest,
                        'bytes_deduplicated': size, 'deduplicated': True})
    if records:
        (directory / 'preserved-copy-deduplication.json').write_text(json.dumps(records, indent=2) + '\n')
    return records


def main():
    public = [('raw', 'raw-default'), ('base', 'base-default'), ('head', 'final-default')]
    active = [('raw', 'raw-active'), ('base', 'base-active'), ('entry', 'entry-active'), ('head', 'final-active')]
    unused = [('entry-default', 'entry-default'), ('final-default', 'final-default'),
              ('entry-all', 'entry-all-matched'), ('final-all', 'final-all')]
    steps = [ordinary('http-public', public), ordinary('http-active', active, ['--active']),
             ordinary('http-unused-json', unused, ['--quick'])]
    idle = ['python3', 'benchmarks/profile_feature_idle.py']
    for label, build in unused:
        idle += variant(label, build)
    steps.append(('feature-idle', idle + ['--out', str(OUT / 'feature-idle'), '--trials', '6',
                                        '--idle-seconds', '3', '--sample-seconds', '0.25']))
    mapping = ['python3', str(ROOT / 'tooling/collect_memory_diagnostics.py'),
               '--benchmarks', str(REPO / 'benchmarks')]
    for label, build in public:
        mapping += variant(label, build)
    steps.append(('memory-mappings', mapping + ['--out', str(OUT / 'memory-mappings'), '--trials', '6']))
    steps += [outbox('outbox-aa-previous38', 'previous38-module', 'previous38-module'),
              outbox('outbox-historical-repeat', 'historical-module', 'previous38-module'),
              outbox('outbox-main-final', 'base-module', 'final-module-v2'),
              allocations('allocations-public', public), allocations('allocations-active', active, True)]

    report_path = OUT / 'serial-campaign-controller.json'
    if report_path.exists():
        raise FileExistsError('controller evidence already exists; no implicit rerun')
    for name, _ in steps:
        if (OUT / name).exists():
            raise FileExistsError('cohort output already exists: ' + name)
    for build in {value for _, value in public + active + unused} | {
            'previous38-module', 'historical-module', 'base-module', 'final-module-v2'}:
        metadata = json.loads((BUILDS / build / 'build.json').read_text())
        binary = BUILDS / build / ('server' if (BUILDS / build / 'server').exists() else 'probe')
        if sha(binary) != metadata['binary_sha256']:
            raise ValueError('binary changed before campaign: ' + str(binary))
    report = {'schema_version': 1, 'campaign': 'q1-after-42-2026-12-13-v2',
              'started_at_utc': utc(), 'controller_sha256': sha(Path(__file__)),
              'ordering': 'serial cohorts; existing within-cohort balanced orders retained',
              'builds_and_instrumented_pilots_completed_before_start': True,
              'automatic_retries': False, 'steps': []}

    def save():
        temporary = report_path.with_suffix('.json.tmp')
        temporary.write_text(json.dumps(report, indent=2) + '\n')
        temporary.replace(report_path)

    save()
    for name, command in steps:
        row = {'name': name, 'command': command, 'started_at_utc': utc(), 'status': 'running'}
        report['steps'].append(row)
        save()
        print('START', name, utc(), flush=True)
        started = time.monotonic()
        log = OUT / (name + '-controller.log')
        with log.open('x') as output:
            child = subprocess.Popen(command, cwd=REPO, env=ENV, stdout=output,
                                     stderr=subprocess.STDOUT, start_new_session=True)
            try:
                code = child.wait(timeout=3600)
            except BaseException as error:
                row['controller_error'] = type(error).__name__ + ': ' + str(error)
                child.send_signal(signal.SIGTERM)
                try:
                    child.wait(timeout=30)
                except subprocess.TimeoutExpired:
                    os.killpg(child.pid, signal.SIGKILL)
                    child.wait(timeout=10)
                row.update(status='interrupted', exit_code=child.returncode,
                           finished_at_utc=utc(), elapsed_seconds=time.monotonic() - started)
                save()
                raise
        row.update(status='passed' if code == 0 else 'failed', exit_code=code,
                   finished_at_utc=utc(), elapsed_seconds=time.monotonic() - started,
                   controller_log_sha256=sha(log))
        save()
        if code == 0:
            row['deduplicated_copies'] = deduplicate_completed_copies(OUT / name)
            save()
        print('END', name, 'exit', code, utc(), flush=True)
    report['finished_at_utc'] = utc()
    report['all_commands_passed'] = all(step['status'] == 'passed' for step in report['steps'])
    save()
    raise SystemExit(0 if report['all_commands_passed'] else 1)


if __name__ == '__main__':
    main()
