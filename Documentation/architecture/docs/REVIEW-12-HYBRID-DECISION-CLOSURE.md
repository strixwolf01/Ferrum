# Review 12 — Hybrid Architecture Decision Closure and Cross-contract Consistency

**Status:** Completed after owner acceptance of ADR-39 through ADR-42.  
**Scope:** ADR-01–ADR-42; AC-03/05/06/07/11/12; Hybrid Default Design Resolutions; Hybrid Subsystem Map; Review 11.  
**Implementation effect:** None. No implementation, ABI freeze, hardware enablement, WP-13, or POST-13-A authorization.

## 1. Executive result

The four owner-sensitive Hybrid architecture questions retained by Review 11 are now resolved by four accepted, independently documented ADRs:

- ADR-39 — Capability-authorized Hardware Grant Requests.
- ADR-40 — Layered Driver Trust and Kernel-mode Admission.
- ADR-41 — Exclusive Device Binding by Default.
- ADR-42 — Hardware-proven DMA Isolation Boundary.

The decisions establish authority, trust, binding-cardinality, and DMA-isolation boundaries without selecting premature IPC/ABI layouts, package formats, IOMMU APIs, bus protocols, or device-specific reset sequences.

No contradiction was found with the accepted ownership, Capability, lifecycle, driver-placement, platform, memory, interrupt, and recovery architecture. AC-11 and AC-12 remain Proposed, not frozen and not implementation specifications.

## 2. Decision closure

| Review 11 question | Accepted resolution | Remaining implementation detail |
|---|---|---|
| Grant requester/delegation | ADR-39: Device Management requests only through bounded Kernel-issued Grant Request Delegation Capability; Kernel independently validates requester, subject, target, rights, and scope. | Capability issuance/scope representation, request transport, resource-specific preparation. |
| Driver trust and Kernel-mode admission | ADR-40: package provenance, boot trust, execution authorization, and Kernel-mode admission are separate; Kernel-mode requires explicit security/architecture admission. | Package format, algorithms, key lifecycle, update/recovery, platform trust evidence, admission workflow implementation. |
| Shared-device binding | ADR-41: one active binding per independently assignable function by default; independent sharing requires explicit hardware/class proof and a complete isolation/arbitration contract. | Device-class partitioning, arbitration, queues, DMA and interrupt sharing, per-class failure semantics. |
| IOMMU isolation boundary | ADR-42: smallest platform-proven requester isolation unit; IOMMU group/equivalent is the default minimum; untrusted DMA denied absent verified containment. | Requester-ID mapping, group discovery, IOMMU API, reset topology, transaction-drain and invalidation evidence. |

## 3. Cross-contract consistency findings

### REVIEW-12-01 — ADR-39 preserves Capability authority and resource ownership

ADR-39 distinguishes requester, intended driver subject, target Device identity/generation, resource identity, and the resulting Hardware Resource Grant. The delegation Capability authorizes a bounded request only; it is not the grant and cannot bypass Capability Core. This is consistent with ADR-06, ADR-36, AC-01, AC-07, and AC-12. The resource-owning Kernel subsystem retains preparation and quiescence responsibility, so no global Grant Manager or ownership transfer is introduced.

### REVIEW-12-02 — ADR-40 does not collapse provenance into safety or admission

ADR-40 separates package provenance/integrity, boot trust, execution authorization, and Kernel-mode admission. This preserves ADR-34's user-mode default and does not make Secure Boot a universal hardware prerequisite. Kernel enforcement remains authoritative, consistent with AC-07 and the ADR-35–37 grant/revocation model. Revoking package trust does not falsely imply that active mappings, interrupts, or DMA have quiesced.

### REVIEW-12-03 — ADR-41 is compatible with resource identity and binding semantics

ADR-41 applies exclusivity to an independently assignable device function, not necessarily an entire physical device. Multiple clients can share a driver service without creating multiple independent hardware bindings. Any multi-driver exception must prove partitioning and define arbitration, grant scope, ownership, failure isolation, and teardown. This is consistent with ADR-05/18/21/32/33/38 and AC-05/11/12. Software-visible queues or handles are not treated as proof of hardware isolation.

### REVIEW-12-04 — ADR-42 aligns DMA authority with memory lifetime and real requester topology

ADR-42 makes the platform-proven requester isolation unit authoritative and prevents software function boundaries from overstating DMA isolation. This is consistent with ADR-26/35–37, AC-03, AC-11, and AC-12. DMA buffers remain pinned/accounted while hardware may reference them; reuse requires device stop/drain plus applicable IOMMU/IOTLB completion. Reset scope is not assumed to equal function scope. Unknown evidence means deny/quarantine, never release.

### REVIEW-12-05 — No ABI, implementation, or frozen-contract scope was inferred

The ADRs do not define syscall numbers, IPC schemas, public structures, package encodings, key algorithms, requester-ID encodings, IOMMU APIs, or device reset sequences. They do not amend AC-03/05/06/07 frozen scopes. AC-05, AC-11, and AC-12 remain Proposed; AC-07 remains partially frozen only within its existing recorded scope.

## 4. Remaining work correctly deferred

The following are no longer generic owner-level architecture questions; they require concrete consumers or platform evidence:

- grant delegation Capability issuance, representation, revocation synchronization, and request transport;
- package format, signature algorithms, key enrollment/rotation/revocation, update and recovery chain;
- Secure Boot measurement and trust-state reporting for supported platforms;
- formal operational workflow and records for Kernel-mode exception admission;
- device-class-specific partitioning and shared-driver arbitration;
- requester-ID aliases, IOMMU group discovery, domain lifecycle, IOTLB invalidation, and cache coherency;
- device-specific reset domains, transaction drain, interrupt shutdown, and quiescence evidence;
- public Driver Framework, Device Management, Supervisor, and syscall/IPC interfaces.

These details must be specified by the responsible Platform, Security, Driver Framework, or Device Subsystem contract before implementation. They must preserve the accepted ADRs and the frozen AC-03/06/07 boundaries.

## 5. Guardrails and final disposition

- ADR-01–ADR-42 are the accepted architecture baseline, subject to each ADR's stated scope.
- AC-11 and AC-12 remain Proposed; this review does not freeze them.
- AC-05 remains Proposed; no universal I/O request structure or ABI is selected.
- AC-07 remains partially frozen only within its existing recorded scope.
- No new global Device Registry, Grant Manager, Trust Manager, or universal hardware object is introduced.
- WP-13 remains deferred and unauthorized.
- POST-13-A remains future-only after WP-13 and is not authorized here.
- No Kernel code, driver, hardware access, DMA, or ABI implementation is authorized.

**Conclusion:** The four previously open owner-level Hybrid architecture decisions are closed. The remaining work is appropriately narrowed to platform-, package-, and device-specific contracts with evidence from actual consumers. The architecture is more complete; implementation readiness is not claimed.
