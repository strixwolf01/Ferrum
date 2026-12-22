# ADR-41 — Exclusive Device Binding by Default

**Status:** Accepted by owner.  
**Scope:** Concurrent independent driver bindings for an independently assignable device function.  
**Related:** ADR-05, ADR-21, ADR-32–ADR-39; proposed AC-05, AC-11, and AC-12.

## Decision

Each independently assignable device function has at most one active Driver Framework binding by default. Multiple independent clients should normally share the service/API of that driver rather than receive separate direct driver bindings.

Multiple independent drivers may share a function only when a device-class/platform contract explicitly proves and defines:
- hardware or protocol-level partitioning of independently assignable resources;
- arbitration and serialization for shared state;
- separate, non-overlapping or otherwise safely coordinated grant scopes;
- buffer, queue, interrupt, and DMA ownership boundaries;
- failure containment and teardown behavior when one participant fails;
- revocation and quiescence obligations for each participant and for shared resources.

The Kernel validates each participant's grant independently and does not infer isolation from the existence of multiple queues, interfaces, or software handles. If independent isolation cannot be established, the function remains under one active binding; clients use that driver's bounded service interface.

## Rationale

Exclusive binding is the safest comprehensible default and aligns with subsystem-local resource ownership, explicit grants, and user-mode driver isolation. The exception preserves future support for hardware that offers genuine function/queue partitioning without assuming that software-visible subdivisions are security boundaries.

## Consequences and limits

This ADR does not require one driver per physical device: a device may expose multiple independently assignable functions, each governed separately. It does not define a universal device topology, client IPC, queue model, or a particular device-class sharing mechanism. Shared access must be specified by the relevant class contract and cannot weaken AC-03/05/06/11/12 obligations.

## Rejected alternatives

- Unconditional multi-driver sharing: rejected because common hardware state, DMA requester identity, interrupts, and reset domains may remain shared.
- Absolute prohibition of all sharing: rejected because some devices can provide real hardware-backed partitioning and bounded arbitration.
