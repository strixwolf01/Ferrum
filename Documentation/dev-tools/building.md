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

The current output is a freestanding Rust library artifact, not a bootable Kernel image. Bootloader integration, the Kernel entry point, linker layout, and bootable image packaging belong to WP-01/WP-02.

## Reproducibility

- Use the pinned toolchain.
- Keep `Cargo.lock` committed.
- Use `--locked` in CI and documented build commands.
- Do not add network-fetched dependencies without review.
- Record toolchain and build command with any claimed artifact.
