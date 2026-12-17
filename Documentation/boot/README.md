# Boot

Bootloader integration, the normalized Boot Contract, early memory ownership, and boot-time validation.

The first implementation uses a replaceable Limine adapter (`limine = "=0.5.0"`, isolated in `boot::limine`). Kernel code consumes normalized Boot Contract data (`boot::contract`, `boot::memory_map`, `boot::ownership`), not Limine-specific structures. The WP-01 design and implementation record is tracked in [WP-01](../changes/WP-01.md). See [AC-06](../architecture/docs/CONTRACTS/06-boot-platform-scheduler.md) and [FREEZE-01](../architecture/docs/CONTRACTS/FREEZE-01-kernel-core.md) before changing boot invariants.
