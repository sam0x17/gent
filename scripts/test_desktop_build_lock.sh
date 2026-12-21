#!/usr/bin/env bash
# Exercise the macOS build script's nested Cargo invocation on Linux.
set -euo pipefail
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$work/outer/src" "$work/desktop/src"
cp "$(dirname -- "$0")/../crates/gent-link/src/desktop_build.rs" "$work/outer/"
cd "$work"
export CARGO_HOME="$work/cargo-home" CARGO_NET_OFFLINE=true

echo 'fn main() {}' > outer/src/main.rs
echo 'fn main() { println!("{}", env!("GENT_DESKTOP_BUILD_REVISION")); }' > desktop/src/main.rs
for package in outer desktop; do
    cat > "$package/Cargo.toml" <<EOF
[package]
name = "gent-$package"
version = "0.1.0"
edition = "2024"
EOF
    cargo generate-lockfile --offline --manifest-path "$package/Cargo.toml"
done
mv desktop/Cargo.toml desktop/Cargo.toml.in
cat > outer/build.rs <<'RS'
mod desktop_build;
use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
};

fn main() {
    let work = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("desktop-build");
    let target = env::var("TARGET").unwrap();
    let revision = env::var("FIXTURE_REVISION").unwrap_or_else(|_| "fixture".into());
    let binary = desktop_build::build(Path::new("../desktop"), &work, &target, &revision).unwrap();
    let probe = Command::new(binary).output().unwrap();
    assert!(probe.status.success());
    assert_eq!(probe.stdout, format!("{revision}\n").as_bytes());
}
RS

install_outer() {
    timeout --kill-after=5s 30s cargo install --locked --path outer --root "$work/install" --force
}

# The updater sets both directories to its versioned cache. The outer Cargo
# holds the build-directory lock while its build script waits for the child.
CARGO_TARGET_DIR="$work/cache" CARGO_BUILD_BUILD_DIR="$work/cache" install_outer

# Dropping the inherited variable alone lets Cargo read this override again.
# Use a fresh cache so the outer build script actually runs a second time.
unset CARGO_BUILD_BUILD_DIR
mkdir .cargo
printf '[build]\nbuild-dir = "configured-cache"\n' > .cargo/config.toml
CARGO_TARGET_DIR="$work/configured-cache" install_outer

# The desktop target survives replacement of the entire outer OUT_DIR.
shared="$work/.gent-updates/target/shared"
for revision in first second; do
    rm -rf -- "$shared/release"
    FIXTURE_REVISION="$revision" CARGO_TARGET_DIR="$shared" CARGO_BUILD_BUILD_DIR="$shared" install_outer
    test -d "$shared/desktop-target/release"
    if [[ "$revision" == first ]]; then
        touch "$shared/desktop-target/release/retained"
    fi
    test -f "$shared/desktop-target/release/retained"
done
