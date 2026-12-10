#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."

previous=b6a43fcf4cefda1dbccd89f03ce5046ece4a208a
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
umask 077

# Shallow CI checkouts may lack the pin. Fetch only that commit into scratch.
repo=.
if ! git --no-replace-objects cat-file -e "$previous^{commit}" 2>/dev/null; then
    repo="$work/upstream.git"
    git init --quiet --bare "$repo"
    git -C "$repo" fetch --quiet --depth=1 --no-tags https://github.com/sam0x17/gent.git "$previous"
fi
mkdir "$work/stable"
git -C "$repo" --no-replace-objects archive "$previous" | tar -x -C "$work/stable"
test_file=crates/gent-crypto/tests/invitation_compat.rs
cp "$test_file" "$work/stable/$test_file"

check() {
    cargo test --locked --manifest-path "$1/Cargo.toml" -p gent-crypto \
        --features invitation --test invitation_compat
}

unset GENT_TEST_INVITATION_EXPORT GENT_TEST_INVITATION_IMPORT
echo "Generating current invitations"
GENT_TEST_INVITATION_EXPORT="$work/current.json" check .
echo "Checking current writer -> Stable $previous reader and generating Stable invitations"
GENT_TEST_INVITATION_IMPORT="$work/current.json" GENT_TEST_INVITATION_EXPORT="$work/stable.json" \
    CARGO_TARGET_DIR="$work/stable-target" CARGO_BUILD_BUILD_DIR="$work/stable-build" check "$work/stable"
echo "Checking Stable $previous writer -> current reader"
GENT_TEST_INVITATION_IMPORT="$work/stable.json" check .
