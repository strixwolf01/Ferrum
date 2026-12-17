# Core API

This directory documents internal Kernel contracts and subsystem-facing interfaces.

The first-slice boundaries are defined by the frozen contracts in [Documentation/architecture/docs/CONTRACTS/](../architecture/docs/CONTRACTS/README.md), especially identity/authority, memory, IPC, boot/platform, and userspace security. Implementation APIs must preserve those semantics.

No universal base object or global resource registry is implied by this directory.
