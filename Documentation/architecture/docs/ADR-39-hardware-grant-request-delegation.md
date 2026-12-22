# ADR-39 — Capability-authorized Hardware Grant Requests

**Status:** Accepted by owner.  
**Scope:** Authority to request a Hardware Resource Grant for a distinct driver Execution Domain.  
**Related:** ADR-06, ADR-32–ADR-38; AC-01, AC-07, proposed AC-11 and AC-12.

## Decision

Userspace Device Management is the policy coordinator for driver binding and may submit a Hardware Resource Grant request on behalf of a selected driver, but only when it presents an explicit, Kernel-issued **Grant Request Delegation Capability**. This delegation Capability authorizes a bounded request; it does not authorize hardware access and is not the resulting Hardware Resource Grant.

The request must distinguish and authenticate:
- the requester (the Device Management Execution Domain);
- the intended subject (the exact driver Execution Domain);
- the target Device Instance identity and generation;
- the target resource identity;
- requested rights, scope, and applicable constraints.

The Kernel independently validates the requester's delegation authority, the subject's current identity, the target's current identity/generation, resource ownership and availability, requested rights/scope, and all applicable platform/resource prerequisites. A Userspace binding decision, manifest, driver registration, service launch, or discovery descriptor is never sufficient authorization.

## Delegation constraints

- Delegation is explicit, non-ambient, and non-transferable unless a future contract explicitly permits a narrower transfer.
- The delegation Capability is bounded by eligible resource classes/owners, permitted rights, scope ceilings, and eligible subject relationships.
- It cannot mint or directly expose a Hardware Resource Grant, bypass Capability Core validation, or authorize a broader target than its own scope.
- The Kernel may deny or constrain a request even when Device Management policy selected the driver.
- The resource-owning Kernel subsystem retains preparation, lifecycle-record ownership, access-path withdrawal, and final quiescence responsibility under ADR-36/37.
- Capability Core remains responsible for authority validation and Capability lineage/revocation mechanics.

## Rationale

This preserves the accepted separation between Userspace policy and Kernel authority while providing a clear authenticated principal for the request. It avoids self-authorization by drivers, avoids assigning hardware authority to the Service Supervisor, and avoids a global Grant Manager. Device Management coordinates *who should serve the device*; the Kernel decides *whether and how that subject receives authority*.

## Consequences and limits

The delegation Capability's concrete representation, issuance policy, exact scope vocabulary, request transport, and revocation synchronization remain contract/implementation details. This ADR does not define a syscall, IPC schema, public ABI, global registry, or grant data layout. It does not imply that Device Management can request every grant or act outside its explicitly delegated scope.

A future implementation must test forged requester/subject/target combinations, stale generations, scope escalation, revoked delegation, invalid subject identity, and partial grant preparation.

## Rejected alternatives

- Driver self-request without a distinct delegation authority: rejected because it blurs driver identity with authority to request its own privilege.
- Service Supervisor as grant requester: rejected because supervision and restart coordination do not make it the owner of device-binding policy or hardware authority.
- Device Management request without a Kernel-issued delegation Capability: rejected because Userspace policy must not become authority.
