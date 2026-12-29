# AC-06 — Boot, Platform, Interrupts and Scheduler

**Status:** Frozen for the first vertical-slice scope by FREEZE-01, including the owner-approved WP-13 CPU/FP/SIMD safety addenda. The exact minimum CPU feature matrix, timer selection, and unrelated policy parameters remain open.  
**Architecture:** ADR-10, ADR-12, ADR-14, ADR-22, ADR-23, ADR-25, ADR-26, ADR-27, ADR-43.  
**Owners:** Boot Interface, Architecture Layer, Platform Layer, Interrupt Core, HAL, Scheduler.

## 1. Boot contract and adapter

The Kernel consumes a versioned, architecture-neutral Boot Contract. Limine is the initial bootloader and is isolated behind a replaceable adapter. Kernel subsystems must not depend directly on Limine-specific structures after adapter normalization.

The Boot Contract provides validated descriptions of:
- memory regions and their types;
- kernel image and boot module ranges;
- CPU/firmware/platform discovery references needed during early initialization;
- framebuffer or early console information when available;
- boot command/configuration data with bounded lengths;
- bootloader and contract version/feature information.

The adapter validates source structures, lengths, alignment, address ranges, and version compatibility before publishing normalized data. Kernel validates the normalized contract again at its trust boundary.

Boot data is immutable after publication. Data required beyond early boot is copied into Kernel-owned structures or retained under an explicit lifetime contract. Bootloader-owned memory is reclaimed region-by-region only after every consumer has released it; no blanket reclaim of all boot memory is allowed.

## 2. Boot memory-map normalization

The normalized memory map uses conservative classification. The adapter validates range arithmetic without overflow, supported physical-address width, and source-format structure. The Kernel splits ranges at every boundary before reconciliation. Reserved, unusable, device, and unknown classifications take precedence over usable RAM. Only ranges proven usable after reconciliation may enter the PMM Free set. Overlapping usable ranges may be merged only after exact classification and ownership checks. Kernel image, stacks, boot structures, modules, retained firmware tables, framebuffer/MMIO, and explicit reservations remain reserved. Any conflict that cannot be reconciled unambiguously remains reserved and produces a bounded diagnostic; it is never guessed to be Free.

## 3. Initialization ordering

Initialization is dependency-driven and staged:
1. establish minimal CPU execution and exception handling;
2. validate Boot Contract and preserve required boot data;
3. establish physical memory accounting and protected Kernel mappings;
4. establish interrupt/exception infrastructure;
5. initialize monotonic time source and timer delivery;
6. initialize single-core scheduler and safe idle path;
7. expose controlled Kernel services required for the first user execution;
8. start the first user-space service through the Process/Domain/Thread contracts.

Each stage declares hard dependencies and failure behavior. A missing hard dependency aborts the boot stage safely. Optional platform information may produce a degraded capability set rather than unsafe assumptions.

## 4. Architecture, Platform, Interrupt and HAL boundaries

- **Architecture Layer:** CPU/ISA behavior, privilege transitions, exception entry/return, architecture-specific page-table/TLB operations, low-level context switch.
- **Platform Layer:** firmware/platform discovery, topology, interrupt-controller description, timers and platform device discovery. ACPI belongs here.
- **Interrupt Core:** vector allocation/dispatch mechanics, interrupt state rules, deferred-work handoff, and generic interrupt lifecycle.
- **HAL:** narrow stable interfaces between upper layers and platform/architecture mechanisms. It is not a catch-all device framework.
- **Device Subsystems:** device-family policy, protocols, driver binding, and recovery.

Interrupt vector allocation is owned by the Kernel Architecture/Interrupt layer. Interrupt source ownership and routing information are coordinated with Platform and the owning Device Subsystem. A vector number alone does not grant authority over a physical source.

Firmware table parsing is minimized in the Kernel. Parsing that does not require privileged execution should be moved out of the Kernel where feasible, while the Kernel retains validation of security-critical hardware configuration.

## 5. CPU feature policy

The boot path distinguishes required, optional, and unsupported CPU features. Required features are validated before dependent code executes. Optional features are enabled only after runtime probing and appropriate state initialization.

The first target is x86_64 under QEMU/OVMF. The precise minimum CPU feature matrix is an implementation gate and must be documented from actual compiler output, boot requirements, and tested virtual CPU models. No unverified feature is assumed.

SMP compatibility is preserved in design where inexpensive, but the first scheduler and core invariants are single-core. No broad cross-CPU locking framework is introduced before a demonstrated need.

CPU capability readiness is governed by five independent gates: compiler permission, hardware CPUID support, verified CR0/CR4/XCR0/MXCSR configuration, per-CPU readiness publication, and per-Thread state ownership. No feature-dependent instruction may execute before all applicable gates are satisfied. The generic soft-float Kernel baseline remains the fallback; global SIMD enablement and `target-cpu=native` are prohibited. Runtime dispatch remains at Baseline until readiness is complete. If the selected mode is `SaveMode::None`, `CR0.TS=1` remains the denial gate and normal Ring 3 Process/Thread admission is denied.

## 6. Interrupt safety

Hard interrupt handlers are bounded and non-blocking. They acknowledge/record the event, perform only work safe at interrupt level, and defer complex processing to an appropriate execution context.

Hard interrupt paths MUST NOT:
- wait on user services;
- perform unbounded allocation;
- acquire locks that can be held by preempted code in a deadlocking way;
- execute device-family policy;
- assume a user Domain remains alive.

Interrupt storms require a bounded mitigation path, such as masking/throttling or disabling the affected source under its owner’s policy. The exact mechanism is platform-specific.

Kernel `#NM` is a fatal Kernel invariant violation; it is not used for lazy FP/SIMD switching. HardIRQ, NMI (`IST2`), double fault (`IST1`), machine check (`IST3`), and panic/fatal paths MUST NOT assume FP/SIMD availability and remain safe on the generic baseline. Any permitted Kernel-side FP/SIMD operation MUST use the non-reentrant, non-blocking `KernelFpuGuard`; the guard enforces the required interrupt/preemption state and preserves the caller’s prior IF state.

### 6.1 Synchronization and interrupt/preemption discipline

The first single-core Kernel uses distinct synchronization classes:
- **Preemption-disabled lock:** protects state shared by schedulable Kernel contexts; acquisition disables preemption and release restores the prior state.
- **IRQ-safe lock:** protects state also accessed by hard interrupt context; acquisition saves/disables local interrupts and restores the previous interrupt state on release.
- **Atomic state:** used only with a documented memory-ordering and linearization proof.

Hard IRQ handlers never acquire task-context-only locks. IRQ-shared critical sections are bounded. No lock is held across blocking, scheduling, user copy, device waits, or unbounded work. A global lock-rank order is documented and checked in debug builds. Reference-drain waits occur only after releasing the lock needed by the releaser. The single-core implementation MUST NOT spin while waiting for a preempted owner on the same CPU.

## 7. Timekeeping and timers

Kernel timekeeping provides a monotonic clock for deadlines, timeouts, scheduling, and wait semantics. Wall-clock time is a Userspace service responsibility.

Scheduler tick/timer delivery and high-resolution timers are separate concepts even if they initially share a hardware source. Clocksource failure or instability must be detected; failover is platform-specific and requires validation.

Timeout comparisons use monotonic time and must be robust to wrap/representation limits through a documented time type and comparison rule.

## 8. Scheduler contract

The first scheduler is single-core and preemptive. It provides:
- runnable Thread selection;
- bounded dispatch/preemption behavior;
- idle execution when no Thread is runnable;
- explicit Thread state transitions;
- accounting sufficient to diagnose starvation and validate fairness.

Priority classes and fairness are introduced incrementally. Priority inheritance is added only when a concrete blocking/resource scenario requires it and its transitive behavior is testable. Deadline scheduling and advanced CPU affinity are deferred until workload evidence justifies them. SMP follows stabilization of memory, interrupt, scheduler, and lifecycle contracts.

The Scheduler does not own Thread lifecycle, resource authority, wait conditions, or service policy. Subsystems make Threads runnable/blocked through defined scheduler interfaces.

Every context switch involving a Thread with FP/SIMD state MUST eagerly save the outgoing state and restore the incoming state through the shared architecture helper before the GPR-only context-switch boundary. Switching to a Kernel-only/idle context restores deterministic clean state. The FP/GPR switch sequence runs with IF=0, without allocation, blocking, or lock acquisition; blocking transitions disable interrupts before publishing a Thread as Blocked.

## 9. Early console and diagnostics

Early console is a minimal polling/debug path, not the final console service. It must remain bounded and usable before normal scheduling. Panic/exception output must not rely on allocation, IPC, or a functioning Userspace service.

After Userspace is available, a Console/Logging Service may take over richer output. Kernel diagnostics should use bounded metadata and avoid sensitive payload capture by default.

## 10. Invariants

- **BOOT-001:** Kernel depends on normalized Boot Contract, not Limine-specific structures.
- **BOOT-002:** Boot data is immutable after publication.
- **BOOT-003:** Boot memory is reclaimed only after region-specific consumers release it.
- **PLAT-001:** ACPI/platform discovery belongs to Platform responsibilities.
- **PLAT-002:** HAL remains narrow and non-owning of device-family policy.
- **IRQ-001:** Hard interrupt work is bounded and non-blocking.
- **IRQ-002:** Vector allocation is distinct from interrupt-source ownership.
- **TIME-001:** Timeout/deadline semantics use monotonic time.
- **SCHED-001:** Initial scheduler is single-core and preemptive.
- **SCHED-002:** Scheduler dispatch does not create authority or own resource lifecycle.
- **SCHED-003:** Advanced scheduling policies require evidence and separate contracts.

## 11. Required tests

- malformed Boot Contract version/length/range rejection;
- bootloader adapter substitution without Kernel subsystem changes;
- region-by-region boot memory reclamation;
- missing required CPU feature fails before dependent execution;
- optional feature absent does not break baseline boot;
- interrupt handler boundedness and no-blocking assertions;
- interrupt storm containment in a simulated source;
- monotonic timeout correctness under wall-clock changes;
- timer failure/degraded path;
- single-core preemption, fairness, idle, and starvation regression tests;
- no user authority inherited by early Kernel workers.
