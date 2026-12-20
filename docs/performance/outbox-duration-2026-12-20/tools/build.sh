#!/bin/sh
# usage: build.sh <label>   builds the outbox-capable runtime_cost_probe from src/<label>
L=$1; W=$(dirname "$0")/..; W=$(cd "$W" && pwd)
export CARGO_TARGET_DIR=$W/target/$L CARGO_PROFILE_RELEASE_DEBUG=1
cd $W/src/$L
exec cargo build --locked --release --manifest-path benchmarks/Cargo.toml -p apikit-bench-managed \
  --bin runtime_cost_probe --no-default-features \
  --features jobs,events,plugins,object-storage,webhooks,outbox-postgres -j 5
