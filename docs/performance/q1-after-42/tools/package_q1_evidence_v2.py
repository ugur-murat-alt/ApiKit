#!/usr/bin/env python3
"""Freeze completed Q1 local evidence with per-member hashes and verified hardlinks."""
import argparse
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import tarfile
import time


def sha(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def utc():
    return time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--workspace', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    workspace = args.workspace.resolve(strict=True)
    campaign = workspace / 'ApiKit/target/q1-campaign'
    controller = json.loads((campaign / 'serial-campaign-controller.json').read_text())
    if not controller.get('finished_at_utc') or any(item['status'] == 'running' for item in controller['steps']):
        raise ValueError('the measurement controller has not finished; no live evidence is archived')
    out = args.out.resolve()
    if out.exists():
        raise FileExistsError('archive already exists; never overwrite delivered or failed attempts')
    out.parent.mkdir(parents=True, exist_ok=True)
    mappings = [(campaign, 'q1-campaign'), (workspace / 'tooling/logs', 'environment'),
                (workspace / 'tooling/source-diagnostics', 'source-diagnostics'),
                (workspace / 'evidence-audit', 'historical-recovery')]
    recipes = ['collect_memory_diagnostics.py', 'test_collect_memory_diagnostics.py',
               'inspect_linkage.py', 'run_q1_campaign_v2.py', 'summarize_q1_campaign_v2.py',
               'render_q1_tables_v2.py', 'package_q1_evidence_v2.py']
    items, exclusions = [], []
    for root, prefix in mappings:
        for path in sorted(root.rglob('*')):
            relative = path.relative_to(root)
            name = prefix + '/' + relative.as_posix()
            reason = ('private storage catalog' if path.name == 'archive-recovery-catalog.json' else
                      'intermediate report preview' if 'preview' in path.name else
                      'interpreter cache' if '__pycache__' in path.parts or path.suffix == '.pyc' else
                      'symbolic link outside the frozen regular-file evidence set' if path.is_symlink() else None)
            if reason:
                exclusions.append({'path': name, 'reason': reason})
            elif path.is_file():
                items.append((path, name))
    for name in recipes:
        items.append((workspace / 'tooling' / name, 'recipes/' + name))
    smoke = workspace / 'tooling/postgres-smoke'
    for name in ('report.json', 'initdb.stdout.log', 'initdb.stderr.log', 'postgres.log'):
        if (smoke / name).is_file():
            items.append((smoke / name, 'environment/postgres-smoke/' + name))
    items.sort(key=lambda value: value[1])
    if len({name for _, name in items}) != len(items):
        raise ValueError('duplicate member name')
    manifest = {'schema_version': 1, 'campaign': controller['campaign'], 'created_at_utc': utc(),
        'product_commit': 'df6272d8c067d55b8f639041c73cde991a88ea95',
        'product_source_sha256': '15d2081c08f00bb9d82c77e5403a5e9a1b9913a1e2a0390296bf5b2c954be545',
        'scope': 'Completed local campaign, immutable binaries/build metadata, raw successful/failed attempts, mapping/DHAT/probe records, environment and recovery receipts. CI artifact ZIPs are delivered separately.',
        'not_included': ['Compiler caches and installed system packages; versions/commands are retained.',
                         'A duplicate full Git repository; exact source commits and per-file identities are retained.',
                         'Private storage identifiers and intermediate generated report previews.'],
        'controller_finalized': True, 'all_commands_passed': controller.get('all_commands_passed'), 'exclusions': exclusions,
        'members': []}
    print('HASHING', len(items), 'evidence files', utc(), flush=True)
    for path, name in items:
        stat = path.stat()
        manifest['members'].append({'path': name, 'bytes': stat.st_size, 'sha256': sha(path)})
    encoded = (json.dumps(manifest, indent=2, allow_nan=False) + '\n').encode()
    readme = ("# APIKit Q1 v2 local evidence\n\n"
        "The per-file MANIFEST.json identifies the retained payload bytes. Tar hardlinks are intentional; "
        "verification resolves them to their payload rather than comparing a zero-sized link header.\n\n"
        "Read q1-campaign/serial-campaign-controller.json for every executed command and final cohort status. "
        "Each cohort retains its own report, raw attempts and source/binary provenance. "
        "Historical recovered bytes are separate and unchanged; the missing final PR39 archive was not reconstructed.\n\n"
        "Measured product: df6272d8c067d55b8f639041c73cde991a88ea95. "
        "Full conclusions and the separate hosted cohort record are published in the existing PR44 "
        "docs/performance/q1-after-42/results-v2.md. Ordinary timing, instrumentation and diagnostic maps "
        "have separate meanings. No component is subtracted from RSS acceptance.\n\n"
        "The recipes retain actual absolute execution paths; adapt those paths to your own rebuilt immutable "
        "snapshots rather than claiming the old binary was newly compiled. System tool versions are in environment/.\n").encode()
    print('ARCHIVING', utc(), flush=True)
    try:
        with out.open('xb') as destination:
            with gzip.GzipFile(filename='', fileobj=destination, mode='wb', compresslevel=3, mtime=0) as compressed:
                with tarfile.open(fileobj=compressed, mode='w', format=tarfile.PAX_FORMAT, dereference=False) as archive:
                    for name, payload in [('README.md', readme), ('MANIFEST.json', encoded)]:
                        header = tarfile.TarInfo(name)
                        header.size = len(payload)
                        header.mode = 0o644
                        archive.addfile(header, io.BytesIO(payload))
                    for path, name in items:
                        archive.add(path, arcname=name, recursive=False)
        print('VERIFYING', utc(), flush=True)
        actual = {}
        expected = {row['path']: (row['bytes'], row['sha256']) for row in manifest['members']}
        headers = {'README.md': readme, 'MANIFEST.json': encoded}
        with tarfile.open(out, 'r|gz') as archive:
            for member in archive:
                if member.name in headers:
                    if archive.extractfile(member).read() != headers[member.name]:
                        raise ValueError('archive header payload differs: ' + member.name)
                    continue
                if member.name not in expected or member.name in actual:
                    raise ValueError('unexpected/duplicate member: ' + member.name)
                if member.islnk():
                    if member.linkname not in actual:
                        raise ValueError('hardlink has no preceding verified payload: ' + member.name)
                    observed = actual[member.linkname]
                elif member.isfile():
                    stream = archive.extractfile(member)
                    h, count = hashlib.sha256(), 0
                    while chunk := stream.read(1024 * 1024):
                        count += len(chunk)
                        h.update(chunk)
                    observed = (count, h.hexdigest())
                else:
                    raise ValueError('unexpected non-file member: ' + member.name)
                if observed != expected[member.name]:
                    raise ValueError('archive bytes differ from manifest: ' + member.name)
                actual[member.name] = observed
        if set(actual) != set(expected):
            raise ValueError('archive is missing declared payloads')
        receipt = {'schema_version': 1, 'verified_at_utc': utc(), 'file_name': out.name,
            'bytes': out.stat().st_size, 'sha256': sha(out), 'verified_members': len(actual),
            'logical_payload_bytes': sum(item[0] for item in actual.values()), 'manifest_sha256': hashlib.sha256(encoded).hexdigest(),
            'all_payload_hashes_match': True, 'controller_finalized': True,
            'all_commands_passed': controller.get('all_commands_passed')}
        out.with_name(out.name + '.receipt.json').write_text(json.dumps(receipt, indent=2) + '\n')
        out.with_name(out.name + '.manifest.json').write_bytes(encoded)
        print(json.dumps(receipt), flush=True)
    except BaseException as error:
        failure = {'failed_at_utc': utc(), 'error': type(error).__name__ + ': ' + str(error),
                   'partial_archive': str(out), 'partial_bytes': out.stat().st_size if out.exists() else 0,
                   'source_evidence_retained': True}
        out.with_name(out.name + '.failure.json').write_text(json.dumps(failure, indent=2) + '\n')
        raise


if __name__ == '__main__':
    main()
