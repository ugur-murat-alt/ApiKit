#!/usr/bin/env python3
"""Deliver a verified large evidence archive as two independently verified ZIP parts."""
import argparse
import hashlib
import json
from pathlib import Path
import zipfile

ASSEMBLER = '''#!/usr/bin/env python3
import hashlib, json, pathlib
root = pathlib.Path(__file__).resolve().parent
plan = json.loads((root / "ASSEMBLY.json").read_text())
out = root / plan["archive_name"]
temporary = out.with_name(out.name + ".assembling")
if out.exists() or temporary.exists():
    raise SystemExit("Output already exists; refusing to overwrite it.")
whole = hashlib.sha256()
total = 0
with temporary.open("xb") as destination:
    for part in plan["parts"]:
        name = part["payload_name"]
        if pathlib.Path(name).name != name:
            raise SystemExit("Invalid part name.")
        digest, count = hashlib.sha256(), 0
        with (root / name).open("rb") as source:
            while chunk := source.read(1024 * 1024):
                digest.update(chunk); whole.update(chunk)
                destination.write(chunk); count += len(chunk); total += len(chunk)
        if (count, digest.hexdigest()) != (part["bytes"], part["sha256"]):
            raise SystemExit("Part hash/size mismatch: " + name)
if (total, whole.hexdigest()) != (plan["archive_bytes"], plan["archive_sha256"]):
    raise SystemExit("Combined archive hash/size mismatch.")
temporary.rename(out)
print("VERIFIED", out.name, total, whole.hexdigest())
'''


def sha(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--archive', type=Path, required=True)
    args = parser.parse_args()
    archive = args.archive.resolve(strict=True)
    receipt_path = archive.with_name(archive.name + '.receipt.json')
    receipt = json.loads(receipt_path.read_text())
    if receipt.get('all_payload_hashes_match') is not True:
        raise ValueError('source archive has no successful member verification')
    chunk_size = 350 * 1024 * 1024
    parts, whole, total = [], hashlib.sha256(), 0
    with archive.open('rb') as source:
        index = 0
        while True:
            digest, count = hashlib.sha256(), 0
            while count < chunk_size:
                chunk = source.read(min(1024 * 1024, chunk_size - count))
                if not chunk:
                    break
                count += len(chunk); total += len(chunk)
                digest.update(chunk); whole.update(chunk)
            if count == 0:
                break
            index += 1
            parts.append({'part': index, 'payload_name': archive.name + f'.part{index:02d}',
                          'bytes': count, 'sha256': digest.hexdigest()})
    if (total, whole.hexdigest()) != (receipt['bytes'], receipt['sha256']):
        raise ValueError('source archive differs from its verified identity')
    plan = {'schema_version': 1, 'archive_name': archive.name, 'archive_bytes': total,
            'archive_sha256': whole.hexdigest(), 'parts': parts,
            'original_payload_manifest_sha256': receipt['manifest_sha256']}
    encoded = (json.dumps(plan, indent=2) + '\n').encode()
    readme = ('''# APIKit Q1 v2 — yerel ham kanıtlar

Bu teslimat iki ZIP parçasından oluşur. Her iki ZIP'i aynı klasöre çıkartın.
Ortak README, manifest ve birleştirme betiği iki pakette de aynıdır.

Ardından o klasörde çalıştırın:

    python3 reassemble_q1_evidence.py

Betik her parçanın boyutunu ve SHA-256 değerini, ardından birleşik arşivin
tam kimliğini doğrular; mevcut dosyanın üzerine yazmaz. Başarıdan sonra:

    tar -xzf APIKit_Q1_v2_Local_Evidence.tar.gz

ARCHIVE_RECEIPT.json, özgün arşivin 6.710 üyesinin hash denetimini;
MANIFEST.json her ham dosyanın kimliğini; ASSEMBLY.json parçaların sırasını
ve birleşik arşivin kimliğini verir. Byte dilimleri hiçbir ölçümü değiştirmez.

Ürün commit'i: df6272d8c067d55b8f639041c73cde991a88ea95.
Kapsam: tamamlanmış yerel kohortlar, değişmez binary/build metadata,
başarılı/başarısız ham denemeler, DHAT/smaps/Outbox kayıtları, çevre ve
tarihsel kurtarma kanıtları. CI'nin üç özgün artifact ZIP'i ayrı teslimattır.
Yerel ve CI sonuçları birleştirilmez; Q1 hedefleri bütünüyle kapanmış değildir.

Tam değerlendirme mevcut PR44'ün docs/performance/q1-after-42/results-v2.md
dosyasındadır. Binary ve ölçüm kaynak kimlikleri ham kayıtlarda korunmuştur.
''').encode()
    headers = {'README.md': readme, 'ASSEMBLY.json': encoded,
        'ARCHIVE_RECEIPT.json': receipt_path.read_bytes(),
        'MANIFEST.json': archive.with_name(archive.name + '.manifest.json').read_bytes(),
        'reassemble_q1_evidence.py': ASSEMBLER.encode()}
    deliveries = []
    with archive.open('rb') as source:
        for part in parts:
            out = archive.parent / f'APIKit_Q1_v2_Local_Evidence_Part_{part["part"]}.zip'
            with zipfile.ZipFile(out, 'x', compression=zipfile.ZIP_STORED, allowZip64=True) as bundle:
                for name, payload in headers.items():
                    bundle.writestr(name, payload)
                remaining = part['bytes']
                with bundle.open(part['payload_name'], 'w', force_zip64=True) as destination:
                    while remaining:
                        chunk = source.read(min(1024 * 1024, remaining))
                        if not chunk:
                            raise ValueError('source archive ended early')
                        destination.write(chunk); remaining -= len(chunk)
            with zipfile.ZipFile(out) as bundle:
                if len(bundle.namelist()) != len(headers) + 1 or set(bundle.namelist()) != set(headers) | {part['payload_name']}:
                    raise ValueError('part ZIP inventory differs')
                for name, payload in headers.items():
                    if bundle.read(name) != payload:
                        raise ValueError('part ZIP header differs')
                with bundle.open(part['payload_name']) as payload:
                    digest, count = hashlib.sha256(), 0
                    while chunk := payload.read(1024 * 1024):
                        count += len(chunk); digest.update(chunk)
                if (count, digest.hexdigest()) != (part['bytes'], part['sha256']):
                    raise ValueError('delivered part bytes differ')
            row = {'file_name': out.name, 'bytes': out.stat().st_size, 'sha256': sha(out),
                'part': part['part'], 'payload_bytes': count, 'payload_sha256': digest.hexdigest(),
                'headers_and_payload_verified': True}
            deliveries.append(row)
            out.with_name(out.name + '.receipt.json').write_text(json.dumps(row, indent=2) + '\n')
            print(json.dumps(row), flush=True)
        if source.read(1):
            raise ValueError('source archive contains undeclared remaining bytes')
    # Verify concatenation directly from delivered ZIP payloads, without a second large output file.
    digest, count = hashlib.sha256(), 0
    for row, part in zip(deliveries, parts):
        with zipfile.ZipFile(archive.parent / row['file_name']) as bundle:
            with bundle.open(part['payload_name']) as stream:
                while chunk := stream.read(1024 * 1024):
                    digest.update(chunk); count += len(chunk)
    if (count, digest.hexdigest()) != (total, whole.hexdigest()):
        raise ValueError('delivered ZIP concatenation differs from the original archive')
    record = {'schema_version': 1, 'archive': receipt, 'assembly': plan,
        'deliveries': deliveries, 'delivered_zip_concatenation_verified': True}
    (archive.parent / 'APIKit_Q1_v2_Local_Evidence_delivery.json').write_text(json.dumps(record, indent=2) + '\n')
    print('VERIFIED_EXACT_ARCHIVE_RECONSTRUCTION', count, digest.hexdigest(), flush=True)


if __name__ == '__main__':
    main()
