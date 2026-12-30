#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

cargo build --locked --release --package ferrum-kernel --target x86_64-unknown-none
printf '\nKernel crate build completed.\n'
printf 'Artifact directory: %s\n' "$repo_root/target/x86_64-unknown-none/release"
printf 'Note: builds the freestanding library crate; pass --bin kernel --features kernel-image (or run scripts/verify-qemu-runtime.py) for the bootable UEFI Kernel image.\n'
