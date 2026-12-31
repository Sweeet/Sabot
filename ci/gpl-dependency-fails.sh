#!/usr/bin/env bash
# Proves the license check works: adds a GPL dependency to a throwaway copy of
# the workspace and passes only if cargo-deny rejects it because of its license.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

cp -r "$root"/{Cargo.toml,Cargo.lock,deny.toml,crates} "$work"
mkdir -p "$work/gpl-canary/src"
touch "$work/gpl-canary/src/lib.rs"
cat > "$work/gpl-canary/Cargo.toml" <<'TOML'
[package]
name = "gpl-canary"
version = "0.0.0"
edition = "2024"
license = "GPL-3.0-only"
publish = false
TOML
printf '\n[dependencies.gpl-canary]\npath = "../../gpl-canary"\nversion = "0.0.0"\n' >> "$work/crates/vt/Cargo.toml"

cd "$work"
if output=$(cargo deny --color never check licenses 2>&1); then
    echo "FAIL: cargo-deny accepted a GPL dependency"
    exit 1
fi
if ! grep -q 'error\[rejected\]' <<<"$output" || ! grep -q 'gpl-canary' <<<"$output"; then
    echo "FAIL: cargo-deny failed for some other reason:"
    echo "$output"
    exit 1
fi
echo "OK: a GPL dependency fails the license check"
