#!/usr/bin/env python3
"""Preserve the selected hosted ZIPs and audit without recompressing their payloads."""
import argparse
import hashlib
import json
from pathlib import Path
import time
import zipfile


def sha(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--repo', type=Path, required=True)
    parser.add_argument('--archives', type=Path, required=True)
    parser.add_argument('--audit', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    summary = json.loads((args.audit / 'ci-results-v2.json').read_text())
    if summary.get('all_selected_cohorts_verified') is not True:
        raise ValueError('the selected hosted evidence has not passed its audit')
    if args.out.exists():
        raise FileExistsError('refusing to replace an existing archive')
    plan_path = args.repo / 'docs/performance/q1-after-42/ci-evidence-import-v2.json'
    plan = json.loads(plan_path.read_text())
    items = [(plan_path, 'ci-evidence-import-v2.json')]
    for item in plan['artifacts']:
        path = args.archives / item['filename']
        if path.stat().st_size != item['bytes'] or sha(path) != item['sha256']:
            raise ValueError('original CI ZIP no longer matches the predeclared identity')
        items.append((path, 'original-artifacts/' + path.name))
    items.append((args.archives / 'download-receipt.json', 'download-receipt.json'))
    for path in sorted(args.audit.rglob('*')):
        if path.is_file() and not path.is_symlink():
            items.append((path, 'audit/' + path.relative_to(args.audit).as_posix()))
    recipes = Path(__file__).parent
    for name in ('download_q1_ci_v2.py', 'audit_q1_ci_v2.py',
                 'summarize_q1_campaign_v2.py', 'render_q1_ci_tables_v2.py',
                 'package_q1_ci_v2.py'):
        items.append((recipes / name, 'recipes/' + name))
    if len({name for _, name in items}) != len(items):
        raise ValueError('duplicate archive member')
    manifest = {'schema_version': 1, 'product_commit': plan['product_commit'],
        'workflow_run_id': plan['workflow_run_id'],
        'created_at_utc': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()),
        'scope': 'Three unchanged original CI artifact ZIPs, all-member payload manifests, source/binary/parity/effect/target audits and four independent cohort summaries. No cross-host pooling or replacement of local measurements.',
        'members': [{'path': name, 'bytes': path.stat().st_size, 'sha256': sha(path)}
                    for path, name in items]}
    encoded = (json.dumps(manifest, indent=2) + '\n').encode()
    readme = ('# APIKit Q1 v2 hosted evidence\n\n'
        'Original artifacts are retained byte-for-byte. The outer ZIP is uncompressed because the '
        'inner artifacts are already ZIP files. MANIFEST.json binds every delivered payload.\n\n'
        'audit/ci-results-v2.json records complete results and provenance checks for public, active, '
        'all-unused and the separate metrics cohort. Results stay separate from local measurements '
        'and from the other CI hosts. A green workflow alone is not a numerical target pass.\n\n'
        'Measured product: df6272d8c067d55b8f639041c73cde991a88ea95. '
        'See the existing PR44 docs/performance/q1-after-42/results-v2.md for interpretation.\n').encode()
    args.out.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(args.out, 'x', compression=zipfile.ZIP_STORED, allowZip64=True) as archive:
        archive.writestr('README.md', readme)
        archive.writestr('MANIFEST.json', encoded)
        for path, name in items:
            archive.write(path, name)
    expected = {row['path']: (row['bytes'], row['sha256']) for row in manifest['members']}
    actual = {}
    with zipfile.ZipFile(args.out) as archive:
        names = archive.namelist()
        if len(names) != len(set(names)) or set(names) != set(expected) | {'README.md', 'MANIFEST.json'}:
            raise ValueError('archive inventory differs')
        if archive.read('README.md') != readme or archive.read('MANIFEST.json') != encoded:
            raise ValueError('archive header content differs')
        for name, identity in expected.items():
            h, count = hashlib.sha256(), 0
            with archive.open(name) as stream:
                while chunk := stream.read(1024 * 1024):
                    h.update(chunk)
                    count += len(chunk)
            actual[name] = (count, h.hexdigest())
            if actual[name] != identity:
                raise ValueError('archive payload differs: ' + name)
    receipt = {'schema_version': 1, 'file_name': args.out.name,
        'bytes': args.out.stat().st_size, 'sha256': sha(args.out),
        'manifest_sha256': hashlib.sha256(encoded).hexdigest(),
        'verified_members': len(actual), 'all_payload_hashes_match': True,
        'all_selected_cohorts_verified': True,
        'verified_at_utc': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())}
    args.out.with_name(args.out.name + '.receipt.json').write_text(json.dumps(receipt, indent=2) + '\n')
    args.out.with_name(args.out.name + '.manifest.json').write_bytes(encoded)
    print(json.dumps(receipt), flush=True)


if __name__ == '__main__':
    main()
