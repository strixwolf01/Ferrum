# Building Ferrum

## Requirements

Install Rust through rustup. The repository's `rust-toolchain.toml` selects Rust 1.100.1, rustfmt, Clippy, and `x86_64-unknown-none`.

## Build the Kernel crate

```sh
bash scripts/build-kernel.sh
```

Equivalent Cargo command:

```sh
cargo build --locked --release --package ferrum-kernel --target x86_64-unknown-none
```

To build the freestanding Kernel ELF image (including `entry.S`, `exceptions.S`, and `syscall.S`):

```sh
cargo build --locked --release --package ferrum-kernel --bin kernel --features kernel-image --target x86_64-unknown-none
```

To build the Userspace binaries:

```sh
cargo build --locked --release --package ferrum-rt --features user-bin --target x86_64-unknown-none
```

For full bootable UEFI image packaging and runtime validation, run `python3 scripts/verify-qemu-runtime.py`. See [CURRENT-STATUS.md](../CURRENT-STATUS.md) for current work-package status.

## Reproducibility

- Use the pinned toolchain.
- Keep `Cargo.lock` committed.
- Use `--locked` in CI and documented build commands.
- Do not add network-fetched dependencies without review.
- Record toolchain and build command with any claimed artifact.
