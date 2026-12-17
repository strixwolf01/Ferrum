# Boot

Bootloader integration, the normalized Boot Contract, early memory ownership, and boot-time validation.

The first implementation uses a replaceable Limine adapter. Kernel code consumes normalized Boot Contract data, not Limine-specific structures. See AC-06 and WP-01 in the Init-DR design repository.
