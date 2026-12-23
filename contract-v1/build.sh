#!/usr/bin/env bash
# Build both contracts with the flags cargo-near uses. Output: target/near/{hub,job}.wasm
# (plus test_publisher.wasm, a helper for the sandbox tests).
# For tests and size checks. The mainnet build must be cargo-near's reproducible one.
set -euo pipefail
cd "$(dirname "$0")"
T="${CARGO_TARGET_DIR:-target}"
command -v wasm-opt >/dev/null || { echo "wasm-opt (binaryen) is needed" >&2; exit 1; }
for c in kavren-v1-hub kavren-v1-job test-publisher; do
  CARGO_ENCODED_RUSTFLAGS=$'-C\x1flink-arg=-s\x1f--cfg\x1fnear' \
    cargo build -p "$c" --lib --target wasm32-unknown-unknown --release --locked
  mkdir -p "$T/near"
  wasm-opt -Oz --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals \
    "$T/wasm32-unknown-unknown/release/${c//-/_}.wasm" -o "$T/near/$(o="${c#kavren-v1-}"; echo "${o//-/_}").wasm"
done
ls -l "$T"/near/*.wasm
