# Hybrid Architecture — Default Design Resolutions

**Status:** Mixed architecture record: proposed defaults plus accepted ADR-39–ADR-42 resolutions; not a frozen contract or implementation authorization.  
**Scope:** Remaining cross-subsystem Hybrid architecture topics identified by the responsibility map, AC-11/AC-12, and the Decision Register after ADR-38.  
**Normative precedence:** Accepted ADRs and frozen contract scopes take precedence. This document may refine their open areas but cannot weaken or silently amend them.

## 1. Purpose

This document turns recurring open questions into a coherent set of low-complexity default directions. The intent is to prevent every future subsystem from inventing its own control plane while preserving subsystem ownership, Kernel-enforced authority, Userspace policy, and resource-specific lifecycle semantics.

The word **default** means a recommended design direction for owner review. It does not mean accepted architecture. No implementation, ABI, or hardware enablement is authorized by this document.

## 2. Enumeration and hotplug

### 2.1 Producer ownership

- The Platform Layer owns platform/firmware topology facts and platform-wide discovery context.
- Each bus-specific Kernel enumerator owns discovery of instances on its bus and issues owner-scoped Device Identities for those instances.
- Platform and bus enumerators cooperate through validated topology/resource descriptions; neither becomes a universal Device Manager.
- Firmware and device-reported values remain source claims until validated. A parsed value is not a safety guarantee.
- The enumerator publishes references to independently owned resources; it does not acquire ownership of PMM/VMM/Interrupt/DMA resources merely by describing them.

### 2.2 Snapshot and event model

Use immutable producer snapshots plus bounded change notifications:
- snapshot is the authoritative current view;
- notification is a wakeup/change hint, not a durable event log;
- each producer has a distinguishable incarnation and monotonic revision within that incarnation;
- subscribe/snapshot establishment provides a revision watermark to close the initial race;
- events may be coalesced;
- overflow, missing revision, producer restart, or uncertain ordering forces a fresh snapshot;
- consumers never infer missing device state or authority from event history.

This reuses ADR-38's distinction between Device Generation and Producer Snapshot Revision. Exact endpoint, transport, serialization, and queue sizing are not selected.

## 3. Device Management and binding

### 3.1 Responsibility split

- Device Management (Userspace) owns matching policy, driver selection, desired binding state, and policy-driven replacement.
- Driver Framework owns common registration/contract negotiation and the mechanics of preparing, activating, quiescing, and detaching a binding.
- Device Subsystems own device-family compatibility and operation semantics.
- Kernel authority mechanisms validate resource assignment and grants independently.

### 3.2 Default binding lifecycle

The semantic lifecycle is:

`Unbound → CandidateSelected → Preparing → GrantPending → Active → Quiescing → Unbound`

Exceptional outcomes: `Rejected`, `Failed`, and `Quarantined`.

A binding becomes Active only after the required grants have been committed and the Driver Framework has completed preparation. A match, launch, registration, or Userspace approval never creates hardware authority.

### 3.3 Default cardinality

One exclusive active driver binding per independently assignable device function is the default. Multi-driver/shared access is allowed only when a device-class contract defines safe partitioning, arbitration, and independent grant scopes. This is a default for a function, not a claim that a physical device has only one function.

### 3.4 Grant-request security boundary

The requester, target subject, and target resource are distinct identities. Every request must authenticate the requester, name the exact subject Execution Domain and target generation, and pass independent Kernel authorization. Device Management policy alone is insufficient.

The final principal and delegation Capability for requesting a grant on behalf of a driver are deliberately left for owner review. This is a security boundary, not a routine transport choice.

## 4. Driver execution and service supervision

### 4.1 Driver placement

Preserve ADR-34: user-mode driver by default. Kernel-mode driver is an exception and requires a written technical case and explicit review of added Kernel trust, failure, and maintenance impact.

The admission review should, at minimum, document:
- why the required operation cannot reasonably be provided through a user-mode driver and existing Kernel grants;
- the smallest privileged code surface;
- memory-safety/unsafe-code exposure and review evidence;
- failure containment and recovery behavior;
- resource/Capability scope and revocation path;
- measurable performance or hardware constraint supporting the exception.

This checklist is a proposed review aid. It does not decide the signing, loading, provenance, Secure Boot, revocation, or formal admission authority model.

### 4.2 Service Supervisor

The Service Supervisor is a Userspace coordination service. It owns health observations, startup/restart policy, failure reporting, and coordination—not supervised resources or Capabilities.

A restart creates a new execution identity. Capabilities and Handles are not inherited. For a service holding hardware grants, safe restart/reuse is conditional on the resource-owning Kernel subsystem establishing the required quiescence. If quiescence cannot be established, the affected resources remain quarantined; a replacement service must not reuse or inherit them.

Supervisor health signals and driver acknowledgements are advisory inputs. They cannot override Kernel denial or declare hardware safe.

## 5. Interrupt delivery

The default user-mode driver model is Kernel-owned interrupt mechanics with bounded deferred notification:
- Kernel owns physical source assignment, routing, masking, dispatch, and storm containment.
- Hard-IRQ work is bounded and non-blocking; no Userspace execution or device-family policy runs in hard-IRQ context.
- The Kernel safely acknowledges/masks or otherwise places the source into the state required by its device/controller contract, then signals a bounded event/IPC path.
- Notifications may be coalesced and mean “inspect/drain device state,” not “exactly one event occurred.”
- Driver acknowledgement does not prove source quiescence; the Kernel owns final teardown and source reuse.

Exact interrupt-controller, acknowledgement, moderation, and user-mode event ABI details remain hardware/contract-specific.

## 6. MMIO and port I/O

- MMIO is the preferred controlled direct-access mechanism where the platform/device contract can safely constrain it.
- The Kernel validates ranges and mapping constraints. A grant cannot claim sub-page isolation if the actual mapping exposes a larger page; unsafe adjacent exposure requires denial or a mediated alternative.
- Memory type, cacheability, ordering, access widths, and mapping withdrawal are specified by platform/device contracts.
- Raw physical addresses are omitted from generic Userspace discovery views by default.
- x86 port I/O is Kernel-mediated per operation by default. Direct Userspace port-I/O delegation requires a separate x86 contract and explicit review.

## 7. DMA and IOMMU

- Untrusted DMA/bus mastering is denied unless verified IOMMU or equivalent isolation is active for the relevant requester/isolation unit.
- DMA authority is separate from MMIO authority and is bound to the current device/function generation, isolation context, buffers/ranges, direction, and lifetime.
- DMA buffers remain pinned/accounted while hardware may reference them.
- Release requires device-side stop/drain evidence and the applicable IOMMU/IOTLB completion.
- If multiple functions share an isolation group, treat the group as the unit of isolation until a platform contract proves a safe narrower boundary.
- Unknown isolation or teardown state means deny and quarantine.

The exact IOMMU domain owner, requester grouping, mapping API, cache coherency, reset, and transaction-drain semantics remain open platform/device details.

## 8. Storage, filesystem, networking, and other services

### 8.1 Storage and filesystem

- Storage Management is Userspace policy/coordination for discovery, volume selection, and device/service composition.
- Device-specific storage drivers remain under the Driver Framework and Storage Device Subsystem.
- A generic block request contract belongs to the storage/device subsystem and reuses AC-05's request ownership, terminal-result, cancellation, and buffer-lifetime principles without forcing filesystem semantics into the I/O Manager.
- Filesystem services own namespace, file/directory semantics, filesystem metadata, and filesystem cache policy.
- Device/block layers own only their bounded transfer/request buffers and device-facing state. No global cache manager is introduced by default.

### 8.2 Networking

- Network protocol stack and policy remain Userspace-first.
- NIC drivers expose bounded device/queue operations through the Driver Framework; packet ownership and buffer lifetime are explicit across driver, network service, and application boundaries.
- Kernel supplies only the reviewed memory, scheduling, IPC, and hardware-authority mechanisms.
- Socket/API compatibility, packet representation, zero-copy policy, and protocol layering remain open until a concrete network vertical slice justifies them.

### 8.3 Graphics, input, and audio

- Graphics/compositor, input aggregation/policy, and audio mixing/application policy remain Userspace services.
- Device drivers and hardware grants remain below those services; GPU command validation and DMA isolation require their own contracts.
- No Kernel graphics, input, or audio policy subsystem is introduced by default.

These are responsibility defaults consistent with ADR-03/16, not finalized service APIs or implementation plans.

## 9. Generic I/O Manager boundary

AC-05 already provides the architecture-level request model: request identity, Accept ownership transfer, one terminal result, explicit cancellation semantics, buffer lifetime, and bounded completion delivery. Keep the I/O Manager limited to generic request lifecycle mechanics.

Do not force every Device Subsystem into one universal request struct or make I/O Manager own filesystem/network semantics. Concrete request layouts, queue topology, and whether a subsystem uses one component or cooperating components should be chosen only when real consumers and measurable cross-subsystem reuse exist.

## 10. Diagnostic CLI

The basic Boot/Kernel diagnostic shell remains WP-15 (formerly POST-13-A) in the Hybrid Roadmap. Its execution context, console transport, command set, and authorization are intentionally not decided here. *(Historical snapshot note: at the time this document was written, WP-13 was deferred; WP-13 was subsequently owner-accepted and closed on 2026-12-29 — see [WP-13](../../changes/WP-13.md).)* This document does not authorize WP-15 implementation.

## 11. Owner decisions resolved by ADR-39 through ADR-42

The four owner-sensitive questions identified in Review 11 have been accepted and registered:

1. **Grant requester/delegation principal — ADR-39:** Device Management may request a grant for a selected driver Execution Domain only through a bounded, Kernel-issued Grant Request Delegation Capability. It authorizes requesting, not hardware access; Kernel validates requester, subject, target, rights, and scope independently.
2. **Driver trust and Kernel-mode admission — ADR-40:** package provenance/integrity, boot trust, execution authorization, and Kernel-mode admission are separate. Secure Boot/equivalent verification is consumed when available but is not a universal boot prerequisite. Kernel-mode remains exceptional and requires explicit system security/architecture admission approval; signature alone is insufficient.
3. **Shared-device binding — ADR-41:** one active driver binding per independently assignable function is the default. Independent sharing requires a device-class/platform contract proving partitioning, arbitration, grant-scope separation, resource ownership, failure containment, and teardown.
4. **IOMMU isolation boundary — ADR-42:** the smallest platform-proven requester isolation unit is authoritative; an IOMMU group/equivalent requester group is the default minimum. Untrusted DMA remains denied absent verified containment, and reset scope must be established rather than inferred from function boundaries.

These decisions resolve generic architecture policy, not implementation details. Exact package formats, trust-store/update protocol, grant IPC and Capability encoding, requester-ID mapping, IOMMU APIs, reset sequences, and platform-specific quiescence evidence remain open for narrower contracts with actual consumers.

Public ABI and IPC schemas also remain intentionally deferred until their consuming vertical slices exist.

## 12. Status

This document is an architecture-resolution record containing both accepted decisions and proposed defaults. It does not:
- change the accepted ADR decisions;
- freeze AC-05, AC-11, or AC-12;
- change the WP-00–WP-13 implementation plan *(historical snapshot: WP-13 was owner-accepted and closed on 2026-12-29)*;
- authorize driver, DMA, interrupt, storage, network, or service implementation;
- authorize WP-15 (POST-13-A) *(historical snapshot: WP-13 has since been closed)*.

Accepted ADRs and frozen contract scopes retain precedence.
