# Boot

Bootloader integration, the normalized Boot Contract, early memory ownership, and boot-time validation.

The first implementation uses a replaceable Limine adapter. Kernel code consumes normalized Boot Contract data, not Limine-specific structures. See [AC-06](../architecture/docs/CONTRACTS/06-boot-platform-scheduler.md) and [WP-01](../architecture/docs/IMPLEMENTATION-PLAN.md) in the architecture documentation.
