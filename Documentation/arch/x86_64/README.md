# x86_64 Architecture

The first implementation target is x86_64 under QEMU/OVMF.

Future documents in this directory will cover:
- entry and privilege-transition mechanics;
- descriptor tables and exception handling;
- interrupt-controller integration;
- page-table and TLB operations;
- context switching and CPU-local state.

No architecture mechanism is implemented by WP-00. See AC-06 and the first-slice freeze in the Init-DR design repository before introducing architecture code.
