#!/usr/bin/env bash
set -euo pipefail

export RUSTC=$(realpath target/release/lockbud-stable)

target_dir="$1"
pushd $target_dir

ROOT="$(realpath .)"
TARGET_CRATE_NAME=$(cargo metadata --no-deps --format-version 1 | jq -r --arg root "$ROOT" '
first(.packages[]
  | select(.manifest_path | startswith($root + "/"))
  | .targets[]
  |.name
)
')
TARGET_CRATE_NAME="${TARGET_CRATE_NAME//_/-}"
echo $TARGET_CRATE_NAME

if [ -z "$TARGET_CRATE_NAME" ]; then
    echo "error: the ${target_dir} does not contain target crate name"
else
    cargo clean --package $TARGET_CRATE_NAME
    # cargo clean
    RUST_BACKTRACE=full TARGET_CRATE_NAME=$TARGET_CRATE_NAME cargo check
    # RUST_BACKTRACE=full TARGET_CRATE_NAME=$TARGET_CRATE_NAME cargo test --no-run
fi
popd
