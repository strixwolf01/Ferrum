# Testing and Validation

Run the baseline host/target validation set:

```sh
bash scripts/test.sh
```

The script performs:
1. rustfmt check;
2. Clippy across workspace targets with warnings denied;
3. host-side Cargo tests (`ferrum-abi`, `ferrum-kernel`, `ferrum-rt`);
4. freestanding `x86_64-unknown-none` target check;
5. Markdown link, anchor, and WP-index validation (`scripts/check-docs.py`).

CI also runs `python3 scripts/verify-qemu-runtime.py` for end-to-end QEMU/OVMF runtime verification, ELF checks (`scripts/check-kernel-elf.py`), and soft-float/no-MMX instruction auditing (`scripts/check-kernel-no-mmx.py`). See [CURRENT-STATUS.md](../CURRENT-STATUS.md) and [WP-14](../changes/WP-14.md) for current coverage and hardware-only limitations.
