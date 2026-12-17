# AC-04 — IPC and Synchronization

**Status:** Frozen for the first vertical-slice scope by FREEZE-01. Wire encoding and numeric limits remain implementation gates.  
**Architecture:** ADR-06, ADR-09, ADR-13, ADR-17, ADR-20, ADR-24.  
**Owner:** IPC Core; resource-specific owners retain authority over transferred Capabilities and Shared Memory.

## 1. Responsibility boundary

IPC provides inter-domain communication mechanisms:
- point-to-point Channel and Endpoint instances;
- bounded message queues;
- asynchronous submission and completion;
- notifications;
- explicit Capability transfer;
- explicit Shared Memory references where separately authorized.

IPC is not a universal object broker, device I/O framework, filesystem protocol, or global service registry. I/O request lifecycle remains with I/O Manager and device subsystems.

## 2. Channel topology and endpoint identity

The initial contract is point-to-point. A Channel connects two endpoint instances. Multi-peer broker semantics are deferred and must not be simulated by silently sharing a queue among unrelated senders.

A logical service name is distinct from an Endpoint Instance identity. When a peer restarts, the new endpoint receives a new instance generation. Old endpoint handles and pending operations must not silently bind to the replacement instance.

Control and data separation may be implemented by separate Channels when it provides meaningful isolation or boundedness; it is not a universal requirement.

## 3. Message framing and bounds

Messages are bounded, versioned protocol units. Each service protocol defines:
- protocol/version identifier;
- message type;
- declared length and validated bounds;
- field layout and alignment requirements;
- permitted flags and unknown-field behavior;
- correlation/request identifier where asynchronous completion is required.

The Kernel IPC mechanism validates structural bounds and safe copying; it does not interpret every service's semantic payload.

Malformed, oversized, truncated, or unsupported messages are rejected without crashing the receiver or corrupting queue state. Unknown flags are rejected unless a protocol explicitly defines them as safe to ignore.

Large payloads use explicit Shared Memory rather than unbounded inline messages. The threshold is protocol/implementation-specific and must be measured; this contract does not invent a universal byte limit.

## 4. Submission and backpressure

IPC is asynchronous-first. Submission has an explicit result:
- Accepted: ownership of the message/transfer record has moved to the Channel according to its contract.
- WouldBlock/QueueFull: no message or Capability transfer was committed.
- PeerLost/EndpointClosed: the operation was not accepted.
- Invalid/Denied: validation failed before side effects.
- ResourceExhausted: bounded capacity could not be reserved.

Queue capacity is bounded. Admission accounting is scoped so one sender cannot consume all capacity reserved for unrelated senders. Per-sender quotas and fair service (initially round-robin or an equivalent simple policy) prevent monopolization.

Synchronous wrappers may be provided by a Runtime only for paths with safe bounded waiting semantics. The Kernel IPC core does not promise that arbitrary RPC calls are deadlock-free.

## 5. Ordering and completion

Ordering is defined per Channel and per accepted sequence. The baseline does not promise global ordering across Channels or exactly-once execution.

Every accepted asynchronous operation has one terminal result observable by its caller or completion recipient. Terminal result classes include:
- Completed;
- Partial;
- Cancelled;
- TimedOut;
- PeerLost;
- Failed.

A transport-level delivery result is not proof that the service committed a semantic operation. Protocols requiring idempotency, deduplication, or transaction semantics define them at the service layer.

## 6. Capability transfer

Capability transfer follows AC-01. The destination receives a receiver-local Handle only after transfer commit. Queue capacity and receiver eligibility are reserved before commit. If the operation fails before commit, sender authority remains intact.

A queued message carrying authority cannot become visible to an unauthorized receiver. Transfer uses a bounded reservation record that consumes queue capacity but remains invisible to the receiver until commit. Resource preparation that may block occurs outside the commit critical section while the reservation pins the relevant objects.

The first implementation uses one documented lock order for transfer participants: sender Capability/Handle table state, then Channel reservation/queue state, then receiver Handle-table reservation/installation state. No code path may acquire these locks in reverse order. Before commit, queue capacity and a receiver-local Handle slot are reserved; the reservation pins the relevant table/endpoint instances but remains invisible to the receiver. If either reservation fails, transfer fails before commit and sender authority remains intact.

Resource preparation that may block occurs outside the commit critical section. The commit section is bounded and non-blocking. Locks are not held across scheduling, waits, user copies, or resource-specific blocking work. At commit, the Channel becomes owner of the transfer record and the reserved receiver slot is guaranteed available for later installation. Dequeue installs the receiver-local Handle before message visibility. Channel close or peer loss resolves each committed record exactly once; moved authority is never silently restored to the sender.

## 7. Shared Memory

Shared Memory is explicit and separately authorized. It is not an implicit optimization hidden inside ordinary message passing.

The protocol defines:
- backing resource identity;
- permitted access mode;
- mapping lifetime;
- ownership versus mapping authority;
- pinning/DMA constraints if applicable;
- revocation and unmap behavior;
- reclamation conditions.

Copy-based transfer is the default for the first vertical slice. Zero-copy and scatter/gather are deferred until measurement and lifetime contracts justify them.

## 8. Notification and wait semantics

Notifications are level-triggered in the baseline. Coalescing is permitted when the consumer can re-read authoritative state and does not rely on counting every event.

Waits use a monotonic clock. A wait resolves to one terminal outcome: Signaled, Timeout, Cancelled, PeerLost, or Error. Wakeup registration and condition checking must be coordinated to prevent lost wakeups.

Wait queues are owned by the relevant subsystem. IPC may own its endpoint/queue wait state; it does not create a global Wait Manager.

## 9. Peer failure and endpoint close

Peer failure is distinguishable from timeout. Pending accepted operations resolve according to their commit state:
- unaccepted submissions have no side effects;
- accepted but not completed messages resolve as PeerLost/Failed according to the defined boundary;
- committed service-side effects are not rolled back merely because the peer later disappears;
- transferred authority is resolved without duplication and with resource-specific reclamation.

Reconnect creates a new Endpoint Instance generation. Automatic replay is prohibited unless the service protocol explicitly defines idempotent replay.

## 10. Invariants

- **IPC-001:** Channel queues and message sizes are bounded.
- **IPC-002:** First-slice topology is point-to-point.
- **IPC-003:** Submission failure before Accept has no message/transfer side effect.
- **IPC-004:** Accepted operations have one observable terminal result.
- **IPC-005:** No universal exactly-once or cross-channel ordering promise exists.
- **IPC-006:** Capability transfer is atomic at its defined commit point.
- **IPC-007:** Peer restart creates a new endpoint instance generation.
- **IPC-008:** Timeout, cancellation, and peer loss are distinguishable.
- **IPC-009:** Notification coalescing cannot destroy authoritative state.
- **IPC-010:** Shared Memory is explicit and has an independent lifetime contract.

## 11. Required tests

- bounded queue saturation and per-sender fairness;
- malformed length, version, alignment, and unknown flag rejection;
- sender/receiver Domain mismatch;
- Capability transfer with queue-full before commit and peer-close at commit boundary;
- completion delivery after caller cancellation;
- timeout/signal/cancel race;
- peer crash with queued and in-flight messages;
- endpoint restart with stale old endpoint references;
- notification coalescing without lost state;
- shared-memory unmap/revoke while an operation is in flight.
