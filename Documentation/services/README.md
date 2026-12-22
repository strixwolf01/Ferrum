# Userspace Service Model

**Status:** Accepted architectural role; detailed service infrastructure remains deferred.

Ferrum's Userspace is organized as modular services with explicit authority and bounded IPC. The service model is intended to keep higher-level policy outside the Kernel while relying on Kernel-enforced isolation and resource invariants.

## Service families

Candidate service families include:
- Service Supervisor — startup/monitoring coordination and failure reporting;
- Device Management — device discovery and binding policy;
- Storage Management and Filesystem services;
- Networking services;
- Graphics/compositor, input, and audio;
- Session management and application runtime.

These names identify responsibility areas, not an accepted process topology or one-service-per-feature requirement.

## Boundary rules

- A service receives only explicitly granted capabilities.
- IPC is the communication mechanism; a service dependency does not imply ownership.
- The Service Supervisor does not automatically own every service resource.
- Parent failure does not imply cascade destruction or automatic resource adoption.
- Kernel enforces authority, isolation, and safety; services own policy within their grants.

## Deferred questions

Service registration/discovery, startup ordering, restart/recovery policy, health protocol, dependency representation, resource ownership during supervisor failure, and service packaging remain open. See [ADR-16](../architecture/docs/DECISIONS.md) and [the Hybrid roadmap](../architecture/docs/HYBRID-ROADMAP.md).
