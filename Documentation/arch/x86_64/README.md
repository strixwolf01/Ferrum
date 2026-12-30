# x86_64 Architecture

The first implementation target is x86_64 under QEMU/OVMF.

Future documents in this directory will cover:
- entry and privilege-transition mechanics;
- descriptor tables and exception handling;
- interrupt-controller integration;
- page-table and TLB operations;
- context switching and CPU-local state.

Current x86_64 implementation covers entry and privilege-transition mechanics, GDT/TSS/IDT, exception and NMI dispatch, PMM/VMM/TLB/NX, context switching and per-CPU GS state, FP/SIMD/XSAVE (WP-13), and single-core ACPI/MADT/xAPIC/IOAPIC/APIC-timer foundations (WP-14). See [AC-06](../../architecture/docs/CONTRACTS/06-boot-platform-scheduler.md), [CURRENT-STATUS.md](../../CURRENT-STATUS.md), and the [first-slice freeze](../../architecture/docs/CONTRACTS/FREEZE-01-kernel-core.md).
