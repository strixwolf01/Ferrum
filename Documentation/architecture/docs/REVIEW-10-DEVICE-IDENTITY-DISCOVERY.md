# Review 10 — Device Identity, Generation, and Discovery Consistency

**Status:** Documentation consistency review; no implementation authorization.  
**Scope:** Proposed Device Identity/Generation/Discovery direction approved for registration as ADR-38; consistency against ADR-05, ADR-06, ADR-23, ADR-32–ADR-38, AC-03, AC-05, AC-06, AC-07, AC-11, and AC-12.  
**Result:** No fundamental architectural contradiction identified. The accepted semantic boundaries are recorded; representation and transport details remain open.

## 1. Findings

### REVIEW-10-01 — Subsystem-owned identity remains consistent with ADR-05 and ADR-23

ADR-05 requires resource-centric, subsystem-owned identity/state/operations and rejects a universal Base Object. ADR-23 assigns firmware/platform discovery and topology to the Platform Layer while keeping architecture, interrupt mechanics, HAL, and device-family behavior distinct. ADR-38 assigns each Device Identity to the responsible discovering Kernel subsystem or bus/platform enumerator, scoped to that producer. This does not create a global identity authority or transfer resource ownership.

### REVIEW-10-02 — Identity, Handle, Capability, and Ownership remain separate

ADR-06 makes Capability the authority-bearing representation; a Handle alone is not authority. ADR-38 preserves this separation and additionally distinguishes Device Locator, Device Identity, Device Generation, and independently owned Resource Identity. Discovery references and resource associations cannot authorize access or imply ownership.

### REVIEW-10-03 — Generation protection closes stale-instance ambiguity without fixing encoding

A reused bus locator or owner-local slot cannot make a removed Device Instance valid again. Generation must distinguish incarnations and must not wrap/reuse into validity; unsafe advancement retires the affected identity slot. This supports the stale-target protection already required by AC-11 HW-009 and ADR-36 without prescribing field widths, numeric encoding, or a global counter.

### REVIEW-10-04 — Immutable snapshots and producer revisions complement generation

Device Generation distinguishes incarnations. Producer Snapshot Revision orders a producer's published discovery state and detects gaps or reordering. These values have different semantics and must not be conflated. Immutable snapshots prevent a consumer from observing a descriptor mutate after publication; a revision gap requires resynchronization from a current snapshot. Transport and serialization remain open.

### REVIEW-10-05 — Discovery trust boundary is compatible with Kernel authorization

Kernel-validated topology, range, and resource facts are distinguished from untrusted firmware/bus/device claims. A safely parsed source claim does not become a safety guarantee. Userspace Device Management receives information for matching policy, but neither a descriptor nor a successful match/binding creates a grant. AC-11/AC-12 and ADR-35–ADR-37 remain authoritative for hardware authorization and grant lifecycle.

### REVIEW-10-06 — Resource identity remains independently owned

A Device Instance may be associated with MMIO, interrupt, DMA, or other resources, but those resources retain their own identities and lifecycle under their owning Kernel subsystems. This avoids treating a Device Identity as a universal resource identifier and preserves AC-03/AC-05/AC-06 ownership and lifetime rules.

### REVIEW-10-07 — Scope and compatibility remain controlled

ADR-38 accepts semantic boundaries only. Exact owner-scope encoding, generation width, descriptor fields, serialization, event transport, compatibility policy, physical-address exposure, and bus-specific enumeration details remain open. AC-11 and AC-12 remain Proposed; AC-07 remains only partially frozen. No ABI, implementation, hardware enablement, or WP-13 authorization follows from this review.

## 2. Required follow-up boundaries

- AC-11 Section 3 records the accepted semantic requirements and leaves concrete representation open.
- AC-11 Sections 10–11 add invariants and future verification themes for identity reuse, immutable snapshots, and revision-gap recovery.
- AC-11 Section 13 and the Hybrid Subsystem Map distinguish accepted semantics from open bus/transport/schema details.
- No changes are made to frozen AC-03, AC-06, or scoped AC-07 requirements.
