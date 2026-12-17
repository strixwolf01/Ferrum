# AC-01 — Identity, Handle, Capability and Ownership

**Status:** Frozen for the first vertical-slice scope by FREEZE-01. Representation details remain implementation-defined.  
**Architecture:** ADR-05, ADR-06, ADR-13, ADR-17, ADR-18, ADR-24.  
**Owners:** Resource-owning subsystem; Execution Domain / Capability Core for authority; narrow Handle Manager for local reference mechanics.

## 1. Responsibility boundaries

### Resource-owning subsystem
Owns resource identity, generation, state, resource-specific operations, lifecycle rules, and reclamation conditions. It decides which operations exist and what those operations mean.

### Execution Domain / Capability Core
Owns the authority boundary and Capability Space. It validates whether a caller has the required rights and scope for a sensitive effect. It does not discover arbitrary resources through a mandatory global registry.

### Handle Manager
Owns only local Handle Table mechanics: allocation, lookup, invalidation, generation/staleness protection, and safe in-flight lookup references where justified. It does not own resource semantics and does not grant authority.

### Lifecycle owner
Coordinates resource teardown and may request operations from the resource-owning subsystem. Lifecycle ownership is distinct from Handle possession, Capability possession, and CPU execution.

## 2. Identity contract

A resource identity MUST be:
- typed by its owning subsystem or resource class;
- unique for the lifetime of the resource instance within its defined scope;
- protected against stale-reference reuse where identifiers can be recycled;
- opaque to consumers unless the subsystem explicitly exposes stable descriptive metadata.

A generation value SHOULD accompany reusable slot/index identities. Generation wrap MUST NOT silently make a stale reference valid. If safe generation advancement cannot be established, the slot remains unavailable.

Identity MUST NOT be accepted as proof of authority. An identity can select a target for an operation only after the caller's authority is validated.

Persistent identity is not implied. Process IDs, endpoint instances, device instances, and other runtime identities are ephemeral unless a separate service contract explicitly defines persistence.

## 3. Handle contract

A Handle is a caller-local reference stored in the Handle Table belonging to an Execution Domain. The initial implementation uses one primary Handle Table per Execution Domain. Secondary tables are deferred and must not be assumed by the ABI.

A Handle lookup:
1. validates the table and slot identity;
2. rejects closed, stale, wrong-domain, or generation-mismatched entries;
3. acquires an internal operation reference or equivalent lifetime protection before exposing the resource reference to the operation;
4. returns a typed internal reference, not authority.

Close semantics:
- Close atomically prevents new lookups from succeeding.
- Operations that already acquired a valid in-flight reference follow the resource's operation/close contract.
- Reclamation waits for in-flight references and resource-specific quiescence.
- A closed slot is not reused until stale-handle protection is preserved.
- Close MUST NOT synchronously wait for an in-flight reference held by the same caller. Self-close is rejected or converted to deferred close; the initial API uses deferred close or returns InProgress.

The Handle Manager MUST NOT expose raw resource pointers to user mode. Handle values are opaque and local to their owning table.

## 4. Capability contract

A Capability is an unforgeable kernel-validated authority token scoped to a resource or explicitly defined resource set. It contains or references:
- the target resource identity/generation;
- a resource-specific rights set;
- scope constraints, where applicable;
- derivation/revocation lineage or equivalent validation metadata;
- lifetime/revocation state sufficient to reject stale authority.

A common rights vocabulary MAY include concepts such as use, read, write, control, transfer, and derive. These are semantic categories, not a universal bitmask imposed on every resource. Each resource class defines the exact rights it supports and the effects each right authorizes.

Control MUST NOT be inferred from use/read/write. Transfer and derive MUST be explicit rights and separate operations.

Capability validation MUST occur close to the sensitive effect, not only at an earlier syscall boundary. A long-running operation MUST use a bounded operation lease to protect resource lifetime and MUST revalidate authority at every externally visible or irreversible effect commit. A lease does not preserve revoked authority and is not an authorization snapshot. Revocation and effect commit use a defined serialization/epoch protocol: an effect committed before revocation linearizes may stand; an effect whose validation occurs after revocation linearizes MUST fail.

## 5. Derivation, move and transfer

Capability derivation creates a new authority that is no broader than its parent:
- target scope is equal or narrower;
- rights are a subset or otherwise semantically narrower;
- lifetime cannot exceed the parent unless the resource contract explicitly defines a safe independent grant;
- no derivation may manufacture a right absent from the source authority.

Move and Derive are distinct:
- **Move:** transfers the existing authority; after commit, the sender no longer has it.
- **Derive:** creates a narrower delegated authority while the source remains valid, subject to resource policy.

Cross-domain transfer creates a new receiver-local Handle. A raw sender Handle is never copied into another Handle Table.

Transfer uses a staged operation:
1. validate source Capability and transfer right;
2. reserve destination/transport capacity;
3. prepare the resource-specific transfer record;
4. commit atomically;
5. publish the receiver-local authority.

If preparation or capacity reservation fails before commit, the sender retains the original authority and no receiver authority is visible. After commit, the operation MUST have one unambiguous owner/result; rollback must not duplicate authority. Resource-specific transfer semantics may require a temporary reservation, but there is no universal escrow object.

## 6. Revocation and close

Revocation prevents future authority checks from succeeding. It does not imply that already committed effects can be undone.

Each resource contract MUST define:
- whether revocation is immediate or staged;
- which in-flight operations may finish;
- whether an operation lease is revocable;
- when the authority record can be reclaimed;
- what result is returned to operations that lose authority.

Revocation and resource destruction are distinct. Revoking a Capability does not automatically destroy the resource or transfer lifecycle ownership.

## 7. Lifecycle ownership

A resource has zero or one lifecycle owner at a time. A resource may continue executing or servicing operations after its owner exits if its own contract permits this.

Ownership transfer MUST be explicit, validated, and committed as one state transition. A parent crash MUST NOT implicitly destroy children, adopt them, or transfer ownership. Dependencies may become degraded or blocked, but that is not an ownership transition.

When teardown cannot establish that external references, mappings, pins, DMA, or operations are quiescent, the resource remains preserved or quarantined.

## 8. Error/result semantics

The internal contract distinguishes at least:
- InvalidHandle
- StaleHandle
- WrongDomain
- AccessDenied
- UnsupportedRight
- Revoked
- ResourceClosing
- ResourceQuarantined
- CapacityExceeded
- TransferNotCommitted
- TransferCommitted
- ResourceLost

The eventual ABI may encode these in a compact error namespace, but must preserve distinctions needed for safe caller behavior.

## 9. Invariants

- **AUTH-001:** Handle possession alone never authorizes a sensitive operation.
- **AUTH-002:** Resource identity is never treated as authority.
- **AUTH-003:** Capability rights and scope are checked at the sensitive effect.
- **AUTH-004:** Derivation never broadens authority.
- **AUTH-005:** Move/transfer cannot leave two independently usable copies of moved authority.
- **AUTH-006:** Close blocks new lookups before slot reuse.
- **AUTH-007:** Stale generations never resolve to a different live resource.
- **AUTH-008:** Revocation does not claim to undo already committed effects.
- **LIFE-001:** A resource has at most one lifecycle owner.
- **LIFE-002:** Parent failure does not imply child destruction or ownership transfer.
- **LIFE-003:** Uncertain reclamation retains or quarantines the resource.

## 10. Required tests

Positive:
- valid Handle + matching Capability permits an allowed operation;
- narrower derived Capability permits only the narrowed operation;
- receiver gets a new local Handle after successful transfer.

Negative:
- valid Handle without Capability is denied;
- Capability with insufficient rights/scope is denied;
- stale generation, wrong Domain, revoked Capability, and forged Handle are rejected;
- attempted derivation broadening is rejected.

Fault/race:
- Close racing with lookup;
- revoke racing with a multi-stage operation;
- destination capacity exhaustion before transfer commit;
- failure immediately before and after transfer commit;
- generation/slot reuse under stale references;
- owner crash while a child resource remains independently active.
