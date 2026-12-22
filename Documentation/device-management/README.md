# Device Management

**Status:** Proposed Userspace decomposition based on accepted Hybrid and driver directions.

Device Management is a candidate Userspace service responsible for device inventory policy, discovery coordination, device-to-driver binding policy, and presenting device availability to other services.

It does not replace:
- Platform Layer firmware/topology discovery;
- Kernel authority checks and hardware safety;
- Driver Framework registration and request lifecycle;
- device-family-specific driver semantics.

The accepted architecture does not yet freeze whether discovery, binding, policy, and driver supervision belong to one service or multiple cooperating components.

## Deferred questions

Device identity publication, discovery authority, binding arbitration, driver loading/trust, hotplug events, failure recovery, and the relationship with the Service Supervisor require explicit architecture decisions. This page creates no Device Object or global registry requirement.
