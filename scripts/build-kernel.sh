#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

cargo build --locked --release --package ferrum-kernel --target x86_64-unknown-none
printf '\nKernel crate build completed.\n'
printf 'Artifact directory: %s\n' "$repo_root/target/x86_64-unknown-none/release"
printf 'Note: WP-00 does not yet produce a bootable image; boot entry and image packaging are introduced by WP-01/WP-02.\n'
