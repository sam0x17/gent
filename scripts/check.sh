#!/usr/bin/env bash
# The same client checks used by Linux CI; no provider or cloud credentials.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."

if [[ ${1:-} == --desktop-linux ]]; then
    bash scripts/test_desktop_build_lock.sh
    work=$(mktemp -d)
    trap 'rm -rf -- "$work"' EXIT
    revision=$(git rev-parse HEAD)
    rustc --edition=2024 scripts/build_desktop.rs -o "$work/builder"
    "$work/builder" stage crates/gent-link/src/desktop/tauri "$work/source"
    cargo fmt --manifest-path "$work/source/Cargo.toml" -- --check
    export GENT_DESKTOP_BUILD_REVISION="$revision"
    cargo clippy --locked --manifest-path "$work/source/Cargo.toml" --all-targets -- -D warnings
    cargo test --locked --manifest-path "$work/source/Cargo.toml"
    cargo build --locked --manifest-path "$work/source/Cargo.toml"
    presenter_target=$(cargo metadata --manifest-path "$work/source/Cargo.toml" --locked --no-deps --format-version 1 |
        python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
    cargo build --locked -p gent-link --features test-entitlements
    cli_target=$(cargo metadata --locked --no-deps --format-version 1 |
        python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
    # The child shell receives both executable paths as positional arguments.
    # shellcheck disable=SC2016
    dbus-run-session -- xvfb-run -a sh -ec '
        openbox >/dev/null 2>&1 &
        /usr/bin/python3 scripts/desktop_card_fixture.py
        exec /usr/bin/python3 scripts/smoke_tauri_linux.py "$@"
    ' sh "$cli_target/debug/gent" "$presenter_target/debug/gent-desktop"
    exit
fi

for program in cargo rustc python3 bash zsh fish; do
    if ! command -v "$program" >/dev/null; then
        printf 'Missing required program: %s\n' "$program" >&2
        exit 1
    fi
done
python3 -c 'import sys; assert sys.version_info >= (3, 11), "Python 3.11 or newer is required"'

if [[ -z ${CI:-} && ${1:-} != --run-headless ]]; then
    exec python3 scripts/check_cache.py "$BASH" scripts/check.sh --run-headless
fi

python3 scripts/test_check_cache.py
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy -p gent-protocol -p gent-crypto --lib --all-features \
    --target wasm32-unknown-unknown --locked -- -D warnings
# Cryptographic integration tests are expensive without optimization. Keep
# development assertions and checked arithmetic in this faster test build.
CARGO_PROFILE_TEST_OPT_LEVEL=1 \
    CARGO_PROFILE_TEST_DEBUG_ASSERTIONS=true \
    CARGO_PROFILE_TEST_OVERFLOW_CHECKS=true \
    RUST_TEST_THREADS="${RUST_TEST_THREADS:-2}" \
    cargo test --workspace --locked
bash scripts/test_invitation_compat.sh
cargo build -p gent-link --bin gent --locked

# Respect Cargo's selected target directory, including absolute overrides.
target_dir="$(cargo metadata --no-deps --format-version 1 --locked |
    python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')"
binary="$target_dir/debug/gent"
python3 scripts/smoke_cli.py "$binary"
python3 scripts/smoke_shell.py "$binary"
python3 scripts/smoke_mcp.py "$binary"
python3 scripts/smoke_inbox.py "$binary"
python3 scripts/smoke_host_bindings.py "$binary"
python3 scripts/smoke_secret_entry.py "$binary"
python3 scripts/prove_chat_names.py --gent "$binary"
python3 scripts/smoke_config_edit.py "$binary"
python3 scripts/smoke_hooks.py --binary "$binary" \
    --bash "$(command -v bash)" --zsh "$(command -v zsh)" --fish "$(command -v fish)"
