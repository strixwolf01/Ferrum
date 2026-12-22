# Storage and Filesystem Services

**Status:** Accepted Userspace placement direction; subsystem contracts deferred.

Ferrum's accepted architecture places filesystem policy primarily in Userspace. Storage and filesystem documentation is grouped here because their service boundaries and dependencies must be reviewed together; this grouping does not decide whether they become one service or several.

## Responsibility areas

Candidate responsibilities include storage discovery and volume policy, block request coordination, namespace and file/directory semantics, caching, persistence, and recovery. Device-family behavior remains with the relevant device subsystem and driver.

## Boundary

The Kernel may provide reviewed mechanisms for memory, capabilities, IPC, scheduling, and generic I/O request lifecycle. It does not acquire filesystem policy merely because a filesystem needs I/O.

## Deferred questions

Block-device interface, storage service decomposition, cache ownership, filesystem isolation, namespace model, persistence guarantees, crash recovery, and application-facing API remain open. No filesystem API or on-disk format is defined here.
