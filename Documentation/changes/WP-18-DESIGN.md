# WP-18 — Storage and Filesystem Services

## Status and authority

- **Status:** PROPOSED — DESIGN ONLY; independent review and explicit owner acceptance pending.
- **Implementation:** Not started; this record grants no implementation authorization.
- **Position:** Post-WP-13 Hybrid delivery, after WP-17 Driver and I/O Architecture.
- **Package shape:** One integrated Work Package with one completion and acceptance gate. No child WPs, sub-stages, or separately accepted tracks.

## 1. Objective

Establish a Userspace-first storage and filesystem service path with explicit boundaries between storage discovery/volume policy, device-facing block operations, filesystem semantics, caching, persistence, and recovery.

## 2. Scope

- Storage Management responsibility for storage discovery, volume selection, and service coordination.
- Storage-device and block-I/O contract between device drivers and storage services, reusing AC-05 request ownership, completion, cancellation, and buffer-lifetime principles without making the generic I/O Manager own storage policy.
- Filesystem service ownership of namespace, file/directory semantics, metadata, filesystem cache policy, and persistence behavior.
- Explicit ownership and lifetime of block buffers, filesystem buffers, metadata, and cached data.
- Mount/unmount and service restart behavior, including failure-safe handling of in-flight operations.
- Persistence ordering, flush/barrier semantics where supported, and recovery from interrupted updates.
- A minimal end-to-end storage-to-filesystem path with deterministic tests and QEMU/OVMF evidence.

## 3. Architecture constraints

- Storage Management and filesystem policy remain Userspace-first.
- Device-specific storage drivers remain under WP-17's Driver Framework boundary.
- Kernel supplies only reviewed memory, scheduling, IPC, and hardware-authority mechanisms.
- Do not introduce a global cache manager or move filesystem cache policy into the Kernel by default.
- Do not assume a disk format, partition scheme, filesystem format, or POSIX API before explicit design review.
- Storage discovery does not grant device authority; access requires the reviewed driver/resource-grant path.
- Failure and restart must preserve buffer ownership and prevent reuse while a device or service may still reference data.

## 4. Exclusions

- Network filesystems and remote storage.
- A general package manager, desktop file picker, or application-level storage UI.
- A mandatory POSIX filesystem/API compatibility layer.
- Unreviewed Kernel filesystem code or direct Userspace hardware access.
- Broad storage-driver catalogues beyond the minimal validation path.

## 5. Dependencies

Depends on WP-13 completion, WP-14 foundations, WP-16 service infrastructure, and WP-17 Driver and I/O Architecture. It reuses the accepted lifecycle, Capability, IPC, and I/O principles without reopening their completed first-slice implementation.

## 6. Integrated acceptance criteria

1. Storage Management, storage-device driver, block-I/O, and filesystem ownership boundaries are explicit.
2. Request ownership, cancellation, completion, buffer lifetime, and service restart semantics are consistent end to end.
3. Filesystem namespace, metadata, cache, persistence, and recovery contracts are documented and independently reviewed.
4. No unreviewed assumption is made about filesystem format, partitioning, or POSIX compatibility.
5. A minimal storage-to-filesystem path demonstrates bounded I/O, data integrity, restart/failure behavior, and persistence/recovery expectations.
6. QEMU/OVMF tests cover malformed metadata, I/O errors, cancellation, service loss, and interrupted operations.
7. No resource or buffer is reused while outstanding device/service references remain possible.

## 7. Final evidence

Provide accepted storage/block/filesystem contracts, ownership and cache diagrams, persistence/recovery model, fault-injection results, data-integrity tests, QEMU/OVMF evidence, and documented limitations.
