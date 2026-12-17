# x86_64 Architecture

The first implementation target is x86_64 under QEMU/OVMF.

Future documents in this directory will cover:
- entry and privilege-transition mechanics;
- descriptor tables and exception handling;
- interrupt-controller integration;
- page-table and TLB operations;
- context switching and CPU-local state.

No architecture mechanism is implemented by WP-00. See [AC-06](../../architecture/docs/CONTRACTS/06-boot-platform-scheduler.md) and the [first-slice freeze](../../architecture/docs/CONTRACTS/FREEZE-01-kernel-core.md) before introducing architecture code.
