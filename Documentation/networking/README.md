# Networking Services

**Status:** Accepted Userspace placement direction; subsystem contracts deferred.

Ferrum's accepted architecture places the network stack and higher-level networking policy primarily in Userspace. Kernel responsibilities remain limited to reviewed mechanisms, capability enforcement, and device/I/O integration.

## Responsibility areas

Future design may cover network-device integration, packet ownership and buffering, protocol layering, interface configuration, name resolution, transport services, and application-facing APIs.

## Boundary

Network protocols and service policy are not part of the Kernel IPC subsystem. IPC remains inter-domain communication; the I/O Manager remains generic device-I/O lifecycle machinery. A networking service must use explicit capabilities for device and shared-memory resources.

## Deferred questions

Driver-to-network handoff, packet-buffer lifetime, DMA/IOMMU interaction, interrupt delivery, protocol decomposition, socket/API compatibility, service restart behavior, and network isolation remain open. No POSIX socket contract is implied.
