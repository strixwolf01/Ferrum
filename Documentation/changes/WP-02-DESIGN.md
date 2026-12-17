# WP-02 — x86_64 Entry and Exception Base: Accepted Design

**Status:** Owner-approved design baseline; implementation not started.  
**Approval date:** 2026-12-17.  
**Target branch:** `dev`.  
**Depends on:** WP-00, WP-01.  
**Normative constraints:** ADR--14, ADR--23, ADR--25–ADR--27; AC-06; FREEZE-01; AC-10; WP-01.  
**Scope:** Single-core x86_64, UEFI, QEMU/OVMF, virtual-first Kernel bring-up.

> This record captures the accepted WP-02 design. It does not claim implementation, successful builds, QEMU boot, or hardware validation. It does not reopen or weaken any frozen FREEZE-01 invariant. Where values are explicitly provisional, implementation evidence is required before they become implementation constants.

## 1. Objective and boundary

WP-02 establishes the Kernel-owned x86_64 entry and exception foundation:
- a single Assembly entry point reached from the Limine adapter/image;
- a Kernel-owned entry stack before Rust execution;
- explicit no-argument Assembly/Rust ABI; the in-Kernel Limine Adapter constructs and publishes the Boot Contract after Rust entry;
- Kernel-owned GDT, TSS, IDT, GS state, and selected exception stacks;
- bounded early failure reporting and terminal panic behavior;
- exception- and NMI-safe initialization through the `ExceptionReady` state.

WP-02 does **not** implement external interrupt-controller setup, timer delivery, scheduler, PMM/VMM, syscall/User transition, SMP, or Userspace. WP-03 owns external interrupt mechanics, timer/timekeeping, and the next-stage polling diagnostics integration. WP-02 supplies the early diagnostic and exception foundation required before those stages.

The WP-02 success condition is a real QEMU/OVMF boot reaching `ExceptionReady`, not completion of the first vertical slice or a claim that Ferrum is a complete OS.


## 1.1 Handoff clarification for implementation

The Limine bootloader transfers control to the Kernel ELF entry point; it does not construct or pass Ferrum's normalized `BootContract`. The Limine Adapter is Kernel code in `boot::limine` and runs only after the Assembly entry has established a safe stack and initial exception path and called Rust. The Rust entry invokes the existing `boot::publish_from_limine_requests(None)` API, which reads the retained Limine request responses, normalizes them, validates the contract, and publishes the immutable Kernel-facing value. The `None` physical-range argument is appropriate while the publication slot remains inside the Kernel image range already reserved by WP-01.

Accordingly, the Assembly-to-Rust entry ABI carries **no Boot Contract pointer and no bootloader arguments**. Its exact no-argument System V ABI is specified in the WP-02 implementation design. This clarifies the adapter boundary; it does not change the accepted Limine-independent Boot Contract or the strict Adapter ownership rule.

## 2. Accepted decision register

The following decisions are owner-approved as one coherent WP-02 design set. Their identifiers are local to this work-package record; they are not new ADR numbers.

### 2.1 Previously reviewed decisions

| ID | Decision | Accepted contract |
|---|---|---|
| WP02-01.01 | Bootloader/Kernel boundary | Hybrid handoff: the bootloader supplies minimum transfer preconditions; the Kernel validates and re-establishes sensitive CPU state. Boot Contract remains Limine-independent. |
| WP02-01.02 | Entry stack ownership | Kernel-owned entry stack. The bootloader stack is used only for initial transfer; Assembly switches before Rust. |
| WP02-01.03 | Assembly/Rust entry model | Layered entry. Assembly performs minimal sensitive pre-Rust work; Rust validates and completes initialization. |
| WP02-01.04 | GDT/IDT setup | Staged setup. Kernel does not trust inherited GDT/IDT; an initial valid exception path is installed before final Rust-owned structures. |
| WP02-01.05 | Exception stacks | Hybrid model: ordinary exceptions use the current Kernel stack; selected sensitive exceptions use dedicated IST stacks. |
| WP02-01.06 | GS setup | Staged Kernel-owned GS initialization. Inherited GS is not trusted; Rust constructs and validates CPU data before publishing it as usable. |
| WP02-01.07 | Panic policy | Diagnostic then halt. No generic automatic recovery; panic does not depend on Heap, Scheduler, or Userspace. |
| WP02-01.08 | Exception coverage | Explicit minimum-complete x86_64 exception coverage, with per-vector entry/error-code/policy contracts. NMI is handled separately. |
| WP02-01.09 | Interrupt Flag | Force IF disabled throughout WP-02. External maskable interrupts remain disabled until a later explicit activation stage. |
| WP02-01.10 | CPU validation | Layered validation: critical pre-Rust preconditions in Assembly; complementary feature/state validation in Rust. Unsupported mandatory state fails closed. |
| WP02-01.11 | Early diagnostics | Serial plus fixed-capacity memory buffer. Serial failure cannot break Kernel progress or erase buffered records. |
| WP02-01.12 | Early log records | Structured bounded records with level, event ID, bounded content, and sequence/order. |
| WP02-01.13 | Failure publication | Record first, then best-effort Serial publication. Fatal reporting does not depend on Serial availability or normal locks. |
| WP02-01.14 | Initialization completion | Rust entry alone is insufficient. Completion requires valid Kernel stack, GDT/IDT, GS, CPU validation, essential exception paths, and panic/diagnostics readiness. |
| WP02-01.15 | Kernel Entry return | Main Rust Kernel Entry is non-returning (`-> !`). |
| WP02-01.16 | WP boundary | WP-02 owns entry and exception/NMI foundation. External interrupts, controller, timer, and enabling external interrupts belong to WP-03. |
| WP02-01.17 | Bootloader handoff | Bootloader transfers to one dedicated Assembly entry point; no generic bootloader dispatcher. |
| WP02-01.18 | Assembly/Rust ABI | Explicit ABI contract: argument layout, stack alignment, Boot Contract validity/lifetime, register preservation/clobbers, and target ABI compatibility. |
| WP02-01.19 | Limine boundary | Strict Adapter boundary. Limine structures remain in the boot adapter; Kernel Entry Assembly receives only the normalized handoff contract. |

### 2.2 Additional accepted decisions

| ID | Decision | Accepted contract |
|---|---|---|
| WP02-20 | Initialization order | Assembly stabilization → Rust Boot Contract validation → final architecture structures → exception-ready publication. No Rust executes before the minimum trusted stack and initial exception path are established. |
| WP02-21 | Boot Contract ownership/lifetime | Adapter-published Boot Contract is immutable. Rust validates at the Kernel trust boundary. Data needed long-term is copied to Kernel-owned storage or retained under explicit region-specific lifetime rules. WP-02 does not reclaim bootloader memory. |
| WP02-22 | Pre-Rust failure | A minimal terminal Assembly failure path emits only a bounded marker when a known-safe mechanism is available, then halts. It does not assume Rust runtime, Heap, normal logger, Scheduler, or Userspace. |
| WP02-23 | CPU feature baseline | Use the x86_64 architectural baseline plus only evidenced mandatory requirements. Do not invent a feature matrix. Compiler output, target flags, boot requirements, and tested virtual CPU models must determine the final matrix before implementation constants are frozen. |
| WP02-24 | CPU state ownership | Kernel owns the architectural state it relies on. Inherited state is accepted only when specified and validated. Invalid or unsupported mandatory state stops initialization. |
| WP02-25 | GDT ownership | Kernel-owned staged GDT; no reliance on bootloader GDT after the initial transfer boundary. |
| WP02-26 | TSS responsibility | Architecture Layer owns one TSS for the initial CPU. It provides privilege-entry stack state and selected IST pointers. I/O Permission Bitmap does not grant I/O authority in this stage. |
| WP02-27 | IDT coverage | Every IDT slot installed by the Kernel has a valid gate. Exception vectors have explicit handlers; unused/unassigned vectors route to a controlled default handler. External interrupt dispatch remains WP-03. |
| WP02-28 | Exception policy | Kernel exceptions are fatal by default. Recording an exception is not recovery. Recovery requires a separate fault-containment contract, such as the future AC-10 user-copy path. |
| WP02-29 | IST assignment | Dedicated IST stacks are assigned selectively to Double Fault, NMI, and Machine Check. Ordinary exceptions use the current Kernel stack unless later evidence requires a separately reviewed assignment. |
| WP02-30 | GS state | Kernel owns and explicitly initializes GS state. `IA32_GS_BASE` and `IA32_KERNEL_GS_BASE` are distinct architectural state and must have separately documented values/roles. During boot, before any User Context exists, the Kernel GS base is established directly; User/Kernel `swapgs` transitions are a later ABI integration, not assumed in WP-02 boot. |
| WP02-31 | NMI safety | Early NMI handling must not depend on GS being valid. The contract anticipates the future `swapgs` transition window; a future entry path must determine actual GS state safely and must not infer it from CPL alone. |
| WP02-32 | Stack sizing | Initial planning reservation is 16 KiB per Entry, Double Fault IST, NMI IST, and Machine Check IST stack. These are provisional sizing inputs, not proven final sizes. Validate actual stack usage, nesting, ABI alignment, and linker layout before freezing implementation constants. |
| WP02-33 | Stack transition | One explicit transition from the bootloader-provided transfer stack to the Kernel-owned Entry Stack occurs in Assembly before Rust. No ordinary return to the bootloader stack exists. |
| WP02-34 | Diagnostic buffer | Initial bounded buffer capacity is 64 records × 128 bytes = 8 KiB. One record slot is reserved for the first Fatal event; ordinary records may consume at most 63 slots. No silent overwrite. Overflow is represented explicitly. This capacity is provisional pending implementation review. |
| WP02-35 | Serial behavior | Serial publication is bounded and best-effort. The buffer is authoritative for records already committed. Missing or non-responsive Serial cannot cause an unbounded wait or prevent the terminal Kernel path. |
| WP02-36 | NMI diagnostics | NMI does not enter the normal logger, allocate, wait, or acquire ordinary locks. It may write only a minimal preallocated emergency record under a separately proven NMI-safe protocol. Serial output from NMI is not required. |
| WP02-37 | Initialization state machine | Monotonic states: `EntryReceived` → `EntryStabilized` → `BootContractValidated` → `ArchitectureInitialized` → `ExceptionReady`. Failure never publishes a later state; no rollback to an earlier successful state is implied. |
| WP02-38 | Interrupt activation | IF remains disabled throughout WP-02. IDT readiness does not mean external interrupts are enabled. NMI remains independently handled. |
| WP02-39 | Panic behavior | Fatal record first, bounded best-effort publication second, terminal halt last. No generic recovery, unbounded retry, or dependency on Heap/Scheduler/Userspace. |
| WP02-40 | Verification layers | Host tests cover pure bounded/state/validation logic; static and Assembly review cover ABI, linker, stack and descriptor contracts; QEMU/OVMF validates the real entry and architecture initialization. Host tests do not prove privileged entry correctness. |
| WP02-41 | Acceptance evidence | Acceptance requires real Limine-to-Assembly transfer, Kernel stack before Rust, valid ABI and Boot Contract validation, Kernel-owned GDT/TSS/IDT/GS, selected exception/NMI paths, bounded diagnostics, and terminal fatal behavior, with evidence mapped to tests and review. |
| WP02-42 | Boot success definition | First Bootable Ferrum Kernel means QEMU/OVMF reaches `ExceptionReady`, executes Rust Kernel Entry, and retains/publishes bounded diagnostics. It does not claim PMM, VMM, Timer, Scheduler, Userspace, SMP, or full OS completion. |

## 3. Required initialization sequence

1. Limine transfers control directly to the Kernel ELF Assembly entry; it does not pass a normalized Boot Contract pointer.
2. Assembly loads the initial IDT, disables maskable interrupts, stabilizes the minimal CPU state, and switches to the Kernel-owned Entry Stack.
3. Assembly installs the Kernel GDT, loads a provisional TSS, and retains the valid initial IDT with IST disabled until Rust validates the architecture state.
4. Assembly calls the no-argument Rust entry using the documented target ABI.
5. Rust invokes the in-Kernel Limine Adapter through `boot::publish_from_limine_requests(None)`, which constructs, validates, and immutably publishes the normalized Boot Contract; Rust then validates remaining mandatory CPU state/features.
6. Rust finalizes TSS state, establishes CPU-local data/GS state, and loads the final IDT with the selected IST assignments.
7. Rust verifies selected IST configuration and required exception/NMI handlers.
8. Early diagnostics and terminal panic path are confirmed usable.
9. Kernel publishes `ExceptionReady`. IF remains disabled.

No dependent initialization stage may run after a failed prerequisite. The precise instruction sequence, descriptor encodings, and register values belong in the implementation design and Assembly review; this document does not substitute for that proof.

## 4. Exception, NMI, and stack policy

- All installed IDT entries must be valid.
- Required architectural exception vectors have explicit entry stubs and documented hardware error-code behavior.
- NMI has a distinct safety contract and must not assume GS validity.
- Dedicated IST is initially assigned to #DF, NMI, and #MC. Other exceptions use the current Kernel stack unless a concrete safety case justifies an additional IST assignment.
- IST provides stack switching only; it does not by itself prove reentrancy, nested-fault safety, or handler correctness.
- Fatal Kernel exceptions record bounded context and halt. A future recoverable fault path must be separately specified and must not weaken this default.

The exact exception vector table, error-code normalization, descriptor values, and IST indices are mandatory implementation-design artifacts before code is accepted.

## 5. GS and future syscall compatibility

WP-02 initializes Kernel GS state for the boot CPU and does not introduce a User GS context. The implementation design must specify both `IA32_GS_BASE` and `IA32_KERNEL_GS_BASE` values at each relevant boot stage.

The future syscall/User transition must comply with FREEZE-01 and AC-10:
- establish trusted per-CPU Kernel state and Kernel stack before ordinary Kernel code;
- handle NMI during the `swapgs` transition window;
- never infer the active GS base solely from CPL;
- validate user return state before SYSRETQ and retain the specified IRETQ fallback.

WP-02's boot NMI path is the foundation, not a claim that the future syscall entry is already implemented.

## 6. Diagnostics and fatal behavior

The early diagnostic record is fixed-size and bounded. The initial proposed layout reserves space for level, event ID, sequence, bounded payload, and any minimal flags required for overflow/fatal classification. The implementation design must define exact field widths and serialization without heap allocation.

The 64 × 128-byte capacity is an initial design limit:
- at most 63 ordinary records;
- one reserved Fatal record slot;
- no overwrite of committed records;
- explicit overflow indication;
- Fatal recording must not depend on ordinary buffer capacity;
- Serial is best-effort and bounded;
- NMI uses a separate emergency protocol and does not call the ordinary logger.

The exact NMI-safe emergency record representation and atomicity/interrupt-reentrancy proof must be reviewed before implementation.

## 7. CPU feature and compiler evidence gate

Before freezing the implementation feature matrix, record:
- `x86_64-unknown-none` target configuration and all target CPU/codegen flags;
- relevant compiler-generated instructions or disassembly for the entry/early code;
- required architectural features and the exact point each is checked;
- QEMU/OVMF CPU model used for verification;
- behavior when an optional feature is absent and when a mandatory feature is absent.

No optional feature is used before runtime validation and any required state initialization. An unsupported mandatory feature fails closed before dependent code executes.

## 8. Required implementation artifacts

The WP-02 implementation design must include:
1. exact Assembly entry symbol and Limine handoff ABI;
2. exact Assembly-to-Rust ABI, arguments, register preservation/clobbers, stack alignment, and non-returning behavior;
3. linker section/symbol map for entry and all Kernel/IST stacks;
4. initial and final GDT/TSS/IDT layouts and descriptor validation;
5. complete exception vector/error-code/handler policy table;
6. GS base values and NMI-safe transition proof;
7. stack sizing evidence and guard strategy (no Guard Page claim before actual protected mapping exists);
8. diagnostic record byte layout, overflow behavior, Fatal slot, and NMI emergency record proof;
9. CPU feature matrix derived from compiler and tested target evidence;
10. Host, static/assembly, and QEMU/OVMF test matrix mapped to the relevant AC-06/FREEZE-01 invariants.

## 9. Required verification matrix

| Area | Required evidence |
|---|---|
| Entry/handoff | Real Limine-to-Assembly transfer; one entry path; normalized Boot Contract only |
| Stack/ABI | Kernel Entry Stack active before Rust; target ABI alignment and clobber proof |
| Boot Contract | Rust-side semantic revalidation; immutable ownership/lifetime respected |
| CPU | Mandatory feature rejection and optional-feature absence behavior |
| GDT/TSS/IDT | Kernel-owned descriptors loaded; valid TSS/IST; all installed IDT slots valid |
| Exceptions | Required vectors, error-code normalization, fatal behavior |
| NMI | Early NMI does not depend on GS; future swapgs-window requirement remains explicit |
| Diagnostics | Fixed capacity, ordering, overflow, reserved Fatal record, Serial failure bounded |
| Failure | Pre-Rust terminal path and Rust panic terminal path |
| Integration | QEMU/OVMF reaches ExceptionReady; no return to bootloader |

A successful boot log alone is insufficient. Static review and focused fault/exception tests remain required.

## 10. Explicitly deferred

- External interrupt-controller discovery, vector routing, dispatch, and activation: WP-03.
- Timer/timekeeping and scheduler: later WPs.
- PMM/VMM and real Guard Page mappings: WP-04/WP-05.
- Syscall/User GS transition and user return: WP-10, constrained by AC-10 and FREEZE-01.
- SMP, per-CPU scaling, cross-CPU NMI delivery, and broad synchronization.
- Generic exception recovery framework.
- Physical hardware support claims.

## 11. Compatibility disposition

This design preserves the frozen semantics of FREEZE-01 and the responsibilities in AC-06/AC-10:
- normalized Limine-independent Boot Contract and region-specific boot-data lifetime;
- Rust-first implementation with Assembly restricted to machine boundaries;
- Architecture/Platform/Interrupt/HAL separation;
- single-core and virtual-first scope;
- NMI-safe future GS transition requirement;
- bounded early diagnostics independent of Heap, Scheduler, IPC, and Userspace;
- fail-closed handling of unsupported mandatory CPU state;
- no premature recovery or resource reclamation.

No frozen contract is amended by this record. Any implementation discovery that requires changing a frozen trust boundary, ownership rule, failure invariant, or NMI/syscall contract must follow the FREEZE-01 change process before implementation proceeds.

## 12. Owner acceptance and implementation status

The owner approved this WP-02 design as a complete design baseline on 2026-12-17. This approval authorizes preparation of the WP-02 implementation design and implementation work only within the accepted scope and frozen contracts.

It does **not** mean:
- WP-02 implementation has started or completed;
- any code, build, CI, QEMU/OVMF, or hardware test has passed;
- 16 KiB stacks or 64 × 128-byte diagnostics have been empirically validated;
- future syscall/NMI transition implementation is already proven;
- Ferrum Kernel is bootable or a complete operating system.

Next step: produce the implementation design with exact entry/ABI, linker, descriptor, exception, GS/NMI, feature, and verification details; then implement WP-02 on `dev` under the repository's existing review policy.
