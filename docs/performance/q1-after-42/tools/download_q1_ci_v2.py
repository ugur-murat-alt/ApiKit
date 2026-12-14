#!/usr/bin/env python3
"""Fetch preselected immutable CI ZIPs without logging temporary signed URLs."""
import argparse
import hashlib
import json
from pathlib import Path
import time
import urllib.request


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--input', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--controller', type=Path, required=True)
    args = parser.parse_args()
    controller = json.loads(args.controller.read_text())
    if not controller.get('finished_at_utc'):
        raise ValueError('all local cohorts must finish before local CI transfer/unpacking')
    requests = json.loads(args.input.read_text())
    args.out.mkdir(parents=True, exist_ok=True)
    if any(args.out.iterdir()):
        raise FileExistsError('CI transfer output must be fresh; failed attempts are preserved')
    receipt = {'schema_version': 1, 'workflow_run_id': 49161212074,
        'product_commit': 'df6272d8c067d55b8f639041c73cde991a88ea95',
        'started_at_utc': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()),
        'local_campaign_finished_at_utc': controller['finished_at_utc'], 'artifacts': []}
    path = args.out / 'download-receipt.json'
    for item in requests['artifacts']:
        destination = args.out / item['filename']
        if destination.parent != args.out or not destination.name.endswith('.zip'):
            raise ValueError('invalid archive filename')
        partial = destination.with_suffix('.zip.partial')
        row = {key: item[key] for key in ('lane', 'id', 'filename', 'bytes', 'sha256')}
        row['status'] = 'running'
        receipt['artifacts'].append(row)
        path.write_text(json.dumps(receipt, indent=2) + '\n')
        try:
            url = item['download_url']
            if not url.startswith('https://'):
                raise ValueError('artifact reference is not HTTPS')
            h, count = hashlib.sha256(), 0
            deadline = time.monotonic() + 300
            with urllib.request.urlopen(url, timeout=30) as response, partial.open('xb') as output:
                while chunk := response.read(1024 * 1024):
                    if time.monotonic() > deadline:
                        raise TimeoutError('bounded archive transfer exceeded deadline')
                    if count + len(chunk) > item['bytes']:
                        raise ValueError('artifact transfer exceeds the declared byte length')
                    output.write(chunk)
                    h.update(chunk)
                    count += len(chunk)
            row.update(observed_bytes=count, observed_sha256=h.hexdigest())
            if (count, h.hexdigest()) != (item['bytes'], item['sha256']):
                raise ValueError('downloaded bytes differ from the predeclared artifact identity')
            partial.rename(destination)
            row['status'] = 'verified'
            print('VERIFIED', item['lane'], count, h.hexdigest(), flush=True)
        except BaseException as error:
            row.update(status='failed', error_type=type(error).__name__,
                reason='Transfer or archive identity verification failed; signed URL intentionally omitted.',
                partial_bytes=partial.stat().st_size if partial.exists() else 0)
            path.write_text(json.dumps(receipt, indent=2) + '\n')
            print(json.dumps({'lane': item['lane'], 'status': 'failed', 'error_type': type(error).__name__}), flush=True)
            raise SystemExit(1) from None
        path.write_text(json.dumps(receipt, indent=2) + '\n')
    receipt['finished_at_utc'] = time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())
    receipt['all_artifacts_verified'] = True
    path.write_text(json.dumps(receipt, indent=2) + '\n')
    args.input.unlink()


if __name__ == '__main__':
    main()
