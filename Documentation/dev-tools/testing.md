# Testing and Validation

Run the complete WP-00 validation set:

```sh
bash scripts/test.sh
```

The script performs:
1. rustfmt check;
2. Clippy across workspace targets with warnings denied;
3. host-side Cargo tests;
4. freestanding x86_64 target check;
5. relative Markdown link validation.

CI runs the same checks on pushes and pull requests to `main` and `dev`.

WP-00 contains no substantive Kernel behavior, so a passing test suite at this stage validates the workspace and tooling only. QEMU/OVMF boot tests become meaningful after boot and entry implementation is introduced.
