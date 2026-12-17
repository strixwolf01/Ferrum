# AC-02 — Process, Execution Domain and Thread

**Status:** Frozen for the first vertical-slice scope by FREEZE-01. Future multi-Domain policy and representation details remain open.  
**Architecture:** ADR-07, ADR-13, ADR-17, ADR-22.  
**Owners:** Process Manager, Execution Domain / Capability Core, Thread Manager, Scheduler.

## 1. Entities and ownership

- **Process:** management and lifecycle entity. Owns process-level coordination, image identity, exit status, and relationships to its execution domains and threads. It is not automatically the security boundary.
- **Execution Domain:** authority boundary. Owns its Capability Space and primary Handle Table. It may be associated with a Process, but its identity and lifecycle are explicit.
- **Thread:** independently scheduled CPU execution unit. It references an Execution Domain and an Address Space context as required for execution; it does not own the Process's resources.
- **Address Space:** separate memory resource with its own owner, mapping state, and reclamation contract.
- **Scheduler:** chooses runnable Threads; it does not create authority or own Process lifecycle.

The initial product implementation uses one primary Execution Domain per Process. The relationship MUST NOT be encoded as a permanent one-to-one invariant in foundational types or contracts. Multiple domains per Process remain a future-compatible possibility.

## 2. Identity

Process, Execution Domain, and Thread identities are typed, opaque, and generation-protected where reuse is possible. Runtime IDs are not persistent user identities.

A supervisor-visible logical service identity is distinct from an ephemeral Process/Domain/Thread instance identity. Restart creates a new instance generation even when the logical service name remains stable.

## 3. Process creation transaction

Process creation is staged and has one publication/commit point.

Proposed phases:
1. **Allocate:** reserve internal Process identity and bookkeeping.
2. **Initialize:** establish private Process state and failure reporting.
3. **Load:** validate executable image and prepare memory resources.
4. **Attach:** associate the initial Execution Domain and its authority space.
5. **Create execution context:** create Thread metadata, stack, TLS/runtime state, and register context.
6. **Validate readiness:** verify every resource required for safe first execution.
7. **Commit/Publish:** make the Process and initial Thread externally discoverable and eligible for scheduling.

Before commit, no Thread may execute and no partially initialized Process may be observed as ready. Failure before commit rolls back resources whose safe release is proven; uncertain resources are quarantined. After commit, normal lifecycle rules apply and failure is reported as an instance failure, not as an invisible rollback.

## 4. Thread startup and execution

A Thread transitions through conceptual states:

`Allocated → Initialized → Ready → Running ↔ Blocked → Exiting → Exited`

The implementation may add internal transient states, but externally observable transitions must remain coherent.

A Thread MUST NOT become runnable until:
- its kernel bookkeeping is valid;
- its stack and initial context are valid;
- its Address Space context is usable;
- its Execution Domain is attached;
- its initial authority is established;
- required TLS/runtime bootstrap state is ready.

A Thread does not inherit arbitrary authority from the Thread that created it. New Threads execute within an explicitly selected Execution Domain and receive only the authority defined by that Domain's contract.

## 5. Thread blocking and wakeup

Wait queues are owned by the subsystem whose condition is being awaited. There is no mandatory global Wait Manager.

The owner subsystem coordinates the condition check and waiter registration so that signal-before-sleep and wakeup races cannot lose an event. Timeout uses a monotonic clock. Cancellation, timeout, and signal races resolve to one terminal wait result.

The Scheduler only performs runnable/blocked state transitions and dispatch; it does not reinterpret subsystem wait semantics.

## 6. Thread exit and Join

Thread exit ends CPU execution and records a terminal result. It does not imply immediate reclamation of every resource the Thread touched.

Thread object/identity lifetime, joinability, stack reclamation, Address Space teardown, and outstanding I/O/DMA work are distinct lifetimes. Join observes the terminal result and may release join-related bookkeeping; it does not bypass resource-specific quiescence.

The Thread Manager performs only Thread-owned cleanup. Resource owners clean up their own resources.

## 7. Process exit

Process exit is a coordinated, potentially asynchronous lifecycle operation:
1. close new Process-level admission;
2. transition associated Threads toward termination according to policy;
3. close or detach Execution Domains using their own closing protocol;
4. report Process exit status;
5. allow independently owned resources and accepted I/O operations to follow their own lifetimes;
6. report incomplete cleanup or quarantined resources separately from execution exit.

Process execution exit MUST NOT be defined as proof that all external I/O, DMA, device, or shared-memory activity has been reclaimed.

A Process may therefore be execution-exited while cleanup is still pending. Supervisors must be able to distinguish execution termination from resource-reclamation completion.

## 8. Execution Domain closing

Domain closing uses staged admission control:
1. stop creation of new authority/operations;
2. invalidate or revoke new lookups according to the Capability contract;
3. drain or cancel in-flight operations using their owner-specific rules;
4. detach resources and mappings;
5. wait for required quiescence;
6. reclaim only resources whose safety conditions are proven;
7. retain/quarantine uncertain resources and report incomplete close.

Closing one Domain does not automatically destroy its Process, other Domains, or independently owned resources.

Kernel workers have a separate kernel authority context. They MUST NOT inherit a user's Capability Space. Access to user resources requires an explicit, bounded kernel operation reference or an equivalent validated mechanism.

## 9. Failure semantics

- Thread fault: terminate or contain the affected Thread according to fault class; do not silently broaden recovery to unrelated Domains.
- Process failure: report Process instance failure; independent resources follow their own contracts.
- Domain close timeout: report incomplete close and retain uncertain resources.
- Supervisor restart: creates a new service instance generation; it does not inherit old authority implicitly.
- Scheduler failure: kernel-level failure; no user-mode recovery promise is implied.

## 10. Invariants

- **PROC-001:** Process is a lifecycle entity, not implicitly the authority boundary.
- **PROC-002:** Initial one-Domain-per-Process is a policy/implementation simplification, not a permanent type invariant.
- **PROC-003:** No Thread is runnable before its startup transaction commits.
- **PROC-004:** Thread exit and resource reclamation are separate events.
- **PROC-005:** Process execution exit does not certify external I/O/DMA quiescence.
- **DOM-001:** Capability Space and primary Handle Table belong to Execution Domain.
- **DOM-002:** Domain close stops admission before draining/reclamation.
- **DOM-003:** Kernel workers do not inherit User authority.
- **WAIT-001:** Timeout uses monotonic time and terminal wait result is unambiguous.

## 11. Required tests

- Process creation failure at every pre-commit stage;
- no partially initialized Process visible before commit;
- no Thread scheduled before readiness;
- Thread exit with outstanding accepted I/O;
- Process exit while independently owned resource remains active;
- Domain close racing with capability lookup and operation submission;
- timeout/signal/cancel race with exactly one terminal result;
- service restart with new instance generation and no implicit authority inheritance.
