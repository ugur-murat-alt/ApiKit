#!/bin/bash
# usage: build.sh SRC_WORKSPACE OUTDIR_PREFIX  (builds raw + head active fixtures)
set -e
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:?}
F=auth-api-key,cache-memory,sqlite,schema-validation
cd "$1"
python3 build.py --workspace . --out "$2/raw" --raw --features $F > "$2-build-raw.log" 2>&1
python3 build.py --workspace . --out "$2/head" --features $F > "$2-build-head.log" 2>&1
echo done > "$2.done"
