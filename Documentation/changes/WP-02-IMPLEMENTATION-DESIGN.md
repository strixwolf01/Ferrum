# WP-02 — x86_64 Entry and Exception Base: Implementation Design

**Status:** Owner-approved implementation baseline — approved 2026-12-17.  
**Parent design:** [WP-02 Accepted Design](WP-02-DESIGN.md), owner-approved 2026-12-17.  
**Target branch:** `dev`.  
**Scope:** x86_64, UEFI, single-core, Limine, QEMU/OVMF.  
**Code changes:** None in this record. No builds, tests, image generation, or QEMU runs are claimed.

This document translates the accepted WP-02 architecture into an implementation-level plan. It deliberately distinguishes verified repository facts, protocol guarantees, provisional engineering budgets, and evidence gates. It does not amend FREEZE-01.

## 1. Critical implementation findings and clarifications

### 1.1 Limine does not pass the normalized Boot Contract

The current repository already implements the Limine Adapter inside the Kernel:
- `crates/ferrum-kernel/src/boot/limine.rs` owns the Limine request statics and protocol types.
- `boot::publish_from_limine_requests(contract_phys_range)` reads Limine responses, builds the normalized contract, validates it, and publishes it through `BOOT_CONTRACT`.
- `boot::mod.rs` re-exports this function as `ferrum_kernel::boot::publish_from_limine_requests`.

Therefore, the bootloader cannot pass a pointer to a normalized `BootContract`: that object is created by Kernel code after entry. The Assembly entry takes no arguments. The Rust entry calls:

```rust
ferrum_kernel::boot::publish_from_limine_requests(None)
```

The `None` is intentional for the current layout: the global publication slot is in the Kernel image's BSS, and WP-01 already reserves the complete loaded Kernel image. If linker evidence later shows that this storage lies outside the image extent, the reservation argument must be revisited.

This corrects the ambiguous handoff wording in the parent design without changing its architecture-neutral Boot Contract or strict Limine Adapter boundary.

### 1.2 The current package does not yet produce a Kernel ELF executable

The current `crates/ferrum-kernel/Cargo.toml` declares a library target only. The repository currently has no Kernel `main.rs`, no `[[bin]]` target, no linker script, no ELF entry symbol, no Limine image configuration, and no QEMU/OVMF image runner.

Consequently, the existing target build/check validates the library but cannot by itself demonstrate a bootable ELF image. WP-02 must add a dedicated no_std/no_main binary while retaining the library target for host-side tests and reusable Kernel modules.

### 1.3 The accepted 16 KiB Entry Stack budget is too small for the current WP-01 boot path

The current Boot Contract implementation uses fixed-capacity structures on the call path:
- `NormalizedMemoryMap` stores up to 1024 `Option<NormalizedMemoryRegion>` entries.
- `normalize_memory_map` allocates a boundary array sized for 768 64-bit values (6 KiB), in addition to its output map.
- `adapt_limine_input` creates bounded raw-region and reservation arrays.
- `publish_into_slot_from_limine_requests` creates raw Limine memory-map and module staging arrays.

The normalized map alone is materially larger than 16 KiB. A 16 KiB Entry Stack cannot be accepted for this call path without a refactor that moves scratch storage out of stack frames. The recommended initial Entry Stack reservation is therefore **256 KiB**, pending compiler/stack-usage evidence. This is a conservative implementation budget, not a permanent architectural limit.

The three dedicated IST stacks remain provisionally **16 KiB each** because their handlers are deliberately minimal and non-allocating. Their actual usage must still be measured/reviewed.

### 1.4 Limine's undefined entry IDT creates a narrow NMI handoff window

The Limine x86-64 protocol specifies the System V ABI without FP/SIMD, a bootloader-provided stack, known initial code/data selectors and GDT layout, IF/DF cleared, and an undefined IDT. The protocol also specifies that the kernel must load its own IDT. See the [official Limine protocol specification](https://github.com/limine-bootloader/limine-protocol/blob/trunk/PROTOCOL.md).

Because NMI is not masked by IF, no Kernel handler can service an NMI that arrives before the first `lidt` instruction has installed a valid IDT. The implementation must make the initial `lidt` the first instruction at the entry point, using a statically linked IDTR and an initial IDT whose gates use the protocol-guaranteed code selector. The initial NMI stub must not use GS or require a TSS/IST.

The unavoidable interval before that first instruction remains a Limine handoff limitation. WP-02 must not claim absolute NMI coverage before the initial IDT is loaded. From the first instruction after `lidt`, NMI is handled by the Kernel-owned minimal path. If the owner requires a zero-width pre-IDT NMI window, the Limine handoff contract alone cannot satisfy that requirement and a different bootloader guarantee would be needed.

## 2. Target structure and Cargo model

Retain the existing package and library target:

- `ferrum-kernel` library: existing `src/lib.rs`, `boot` modules, and host tests.
- `ferrum-kernel` binary: new `src/bin/kernel.rs`, compiled as a freestanding ELF executable.
- Architecture assembly: `src/arch/x86_64/entry.S`, included by the binary using `global_asm!` or an equivalent stable assembly inclusion mechanism.
- Linker script: repository-root `linker.ld`, passed only for `x86_64-unknown-none`.

The binary must use `#![no_std]` and `#![no_main]`. It must define the panic handler and the unmangled Rust entry symbol. The library remains independently host-testable; privileged assembly and privileged operations must not execute in host tests.

The binary's Rust entry contract is:

```rust
#[unsafe(no_mangle)]
pub extern "C" fn ferrum_rust_entry() -> !;
```

The final symbol spelling may be adjusted to match the assembly symbol convention, but it must be unique, unmangled, and checked in the linked ELF symbol table.

## 3. Limine entry contract

### 3.1 Entry source

Use the ELF entry point (`e_entry`) as the one Kernel entry. The linker script declares:

```ld
ENTRY(_start)
```

Do not add a second boot dispatcher. Do not request a separate Limine Entry Point feature unless a concrete integration need is found; the single ELF entry is sufficient for this stage.

### 3.2 Handoff assumptions to verify against the exact requested Base Revision

The implementation must record the exact Limine Base Revision requested by the pinned `limine 0.5.0` crate and compare every relied-upon guarantee with that revision's protocol text. Do not silently substitute guarantees from the current protocol revision.

For the x86-64 handoff, the implementation design relies on:
- long mode active and the Kernel ELF segments mapped at their requested higher-half virtual addresses;
- System V x86-64 calling convention, explicitly without FP/SIMD use at the protocol boundary;
- no argument payload: the Kernel does not interpret any GPR as a Boot Contract pointer;
- bootloader stack in bootloader-reclaimable memory, with protocol-defined minimum size;
- bootloader GDT containing the documented descriptors, with current CS selector `0x28` and data selectors `0x30`;
- FS/GS bases zero at entry;
- IF and DF clear at entry;
- IDT undefined and therefore unusable until the Kernel loads one;
- paging already enabled by the bootloader; WP-02 does not replace CR3 or construct new page tables.

The exact register, selector, stack, control-register, and EFER guarantees must be captured in the implementation review against the pinned Base Revision. Anything not guaranteed by that revision is treated as unknown and explicitly initialized or rejected.

### 3.3 Assembly-to-Rust ABI

The Assembly entry calls Rust with:
- ABI: `extern "C"` / x86-64 System V;
- arguments: none;
- return: none (`-> !`);
- stack: Kernel-owned Entry Stack;
- pre-call RSP alignment: 16-byte aligned; the `call` instruction establishes the ABI-required entry alignment;
- direction flag: clear;
- maskable interrupts: disabled;
- FP/SIMD: not used by the entry stub or assumed initialized for Rust code;
- no bootloader stack pointer or Limine response pointer passed to Rust.

The Assembly entry never returns. A return from the Rust entry is an invariant violation and routes to a terminal Assembly halt path.

## 4. Entry assembly sequence

The entry stub must remain small, auditable, and independent of Limine Rust types.

### 4.1 First-instruction IDT installation

The first instruction at `_start` is `lidt` using a statically linked initial IDTR. This is required because the protocol leaves IDT undefined and NMI is not masked by IF. The initial IDT:
- contains valid gates for all 256 vectors;
- uses the protocol-guaranteed current code selector `0x28`;
- uses IST index zero until the Kernel TSS is loaded;
- points only to minimal Assembly stubs;
- has no dependency on GS, Rust, Heap, normal diagnostics, or TSS.

The pre-first-instruction NMI window is documented as an unavoidable handoff limitation (Section 1.4).

### 4.2 Stabilization and stack switch

Immediately after loading the initial IDT:
1. execute `cli` and `cld` explicitly (the Limine handoff already guarantees IF/DF clear for the pinned supported revision, but the Kernel enforces this itself);
2. switch RSP directly to the top of the Kernel-owned Entry Stack without pushing to or reading from the bootloader stack;
3. align RSP for the target ABI;
4. sanitize RFLAGS on the Kernel Entry Stack to the documented baseline, preserving reserved bit 1 and keeping IF/DF/TF clear;
5. record `EntryStabilized` using a simple bounded state publication.

No Rust executes before the Kernel Entry Stack is active.

### 4.3 Kernel GDT and TSS

The Kernel GDT preserves the documented selector positions for the long-mode code and data descriptors:
- null descriptor;
- 16-bit code/data descriptors;
- 32-bit code/data descriptors;
- 64-bit code descriptor at selector `0x28`;
- 64-bit data descriptor at selector `0x30`;
- 64-bit TSS descriptor beginning at selector `0x38`.

The code/data descriptors at `0x28` and `0x30` must be semantically compatible with the Limine entry descriptors. After `lgdt`, perform an explicit far control transfer to reload CS, then reload the data segment registers. The GDT is Kernel-owned after this point.

The 64-bit TSS is a statically allocated Architecture-Layer object. The initial TSS fields are:
- RSP0: Entry Stack top as a temporary bootstrap value only; no Ring 3 transition is permitted in WP-02;
- IST1: Double Fault stack top;
- IST2: NMI stack top;
- IST3: Machine Check stack top;
- remaining IST and privilege stack fields: zero unless explicitly required;
- I/O-map base: one byte beyond the TSS limit, so no I/O bitmap is exposed.

Load the TSS with `ltr` only after the Kernel GDT is active. The TSS descriptor's base, type, present bit, and limit must be checked in static review and by a descriptor-construction unit test where practical.

### 4.4 Final IDT

After the Rust entry has validated and published the Boot Contract and initialized CPU-local state, Rust validates/finalizes the TSS fields and installs the final 256-entry IDT. Until then, the initial all-valid IDT remains active with IST index zero, so the early exception path never references an unvalidated TSS/IST configuration:
- every gate is present and points to a valid Kernel handler;
- selector is the Kernel code selector `0x28`;
- DPL is zero;
- gate type is a 64-bit interrupt gate;
- IST1 assigned to vector 8 (#DF);
- IST2 assigned to vector 2 (NMI);
- IST3 assigned to vector 18 (#MC);
- other vectors use IST0.

Vectors 0–31 have explicit stubs and documented hardware error-code behavior. Vectors 32–255 route to a controlled unexpected-vector stub until WP-03 owns external interrupt routing. The default handler must not silently return from an unexpected event.

## 5. Exception entry ABI and policy

Each exception stub normalizes the hardware frame into one common Assembly frame:
- vector number;
- error code (synthetic zero for vectors without a hardware error code);
- saved RIP, CS, and RFLAGS;
- saved old RSP/SS when the architecture supplies them due to a stack/privilege switch;
- any additional minimal registers required by the diagnostic record.

The common fatal path is Assembly-only and non-returning. It must not depend on Rust stack frames, formatting, locks, Heap, Scheduler, or Userspace. It records bounded scalar context into the reserved Fatal record where the slot is available, then halts.

The vector/error-code table is a mandatory source artifact. The implementation must verify the hardware error-code set against the supported Intel/AMD architecture manuals, including the feature-conditional vectors. The initial expected error-code vectors are #DF (8), #TS (10), #NP (11), #SS (12), #GP (13), #PF (14), #AC (17), #CP (21), #VC (29), and #SX (30). Every other vector stub uses the no-error-code entry shape unless the selected CPU architecture specification says otherwise. Reserved vectors still receive valid IDT gates and a controlled handler.

Kernel exceptions are fatal by default. No generic recovery or exception resumption is implemented. A future recoverable user-copy fault path must be separately designed under AC-10.

## 6. Stack and linker layout

### 6.1 Initial stack budgets

| Stack | Initial reservation | Purpose |
|---|---:|---|
| Kernel Entry Stack | **256 KiB (provisional)** | Boot Contract adapter and early initialization call depth |
| Double Fault IST | 16 KiB (provisional) | Minimal fatal #DF entry |
| NMI IST | 16 KiB (provisional) | Minimal NMI-safe entry |
| Machine Check IST | 16 KiB (provisional) | Minimal fatal #MC entry |

The Entry Stack budget supersedes the earlier provisional 16 KiB estimate for implementation planning because WP-01's fixed-capacity boot normalization data already exceeds that budget. All stack sizes remain subject to compiler and call-depth evidence.

### 6.2 Linker sections

Place each stack in its own aligned, non-executable, writable `.bss` output section:
- `.bss.stack.entry`
- `.bss.stack.ist_df`
- `.bss.stack.ist_nmi`
- `.bss.stack.ist_mc`

Each stack exports explicit bottom and top symbols. The top is 16-byte aligned (and preferably page-aligned); the allocated extent is included in the Kernel image reservation. No guard-page protection is claimed because WP-05 has not established Kernel-controlled page mappings.

The linker script must define:
- ELF64 x86-64 output and `ENTRY(_start)`;
- higher-half image placement at or above the Limine x86-64 minimum higher-half address;
- separate RX text, R-only rodata, and RW data/BSS load segments;
- request marker/request sections retained with `KEEP`;
- stack sections retained and included in the RW segment;
- page alignment between permission classes;
- symbols for image bounds, BSS bounds, entry stack, and each IST stack;
- assertions for stack alignment, nonzero sizes, and expected entry symbol presence.

No PT_LOAD segment may be both writable and executable.

## 7. CPU state and feature policy

The implementation must not infer optional CPU features from the x86_64 target name.

Before a feature-dependent instruction or control bit is used:
1. confirm the CPUID leaf is available;
2. inspect the exact feature bit;
3. validate any required architectural state;
4. enable the feature only at the documented stage;
5. test both supported and absent-feature paths where the virtual CPU permits it.

Mandatory baseline checks and the exact code that depends on them must be documented. NX is optional at the architectural level: verify CPUID NX support and EFER.NXE before relying on NX page permissions. Do not set or interpret unsupported bits.

WP-02 must preserve the bootloader's active page tables and CR3. It must not change PCID, paging mode, or mapping permissions. The 4-level paging assumption required by the first-slice memory design must be verified from the actual Limine request/default and entry control state; if the handoff does not establish the required mode, fail before dependent code.

The pinned Rust target's effective CPU features must be inspected using the exact Rust toolchain. Review target specification, rustc flags, and disassembly of entry/early-init paths. No FP/SIMD use is allowed until an explicit future FPU/SIMD state-initialization contract exists.

## 8. GS and NMI contract

At Limine entry, FS/GS bases are treated according to the exact pinned Base Revision guarantee; the Kernel does not use inherited GS as a per-CPU pointer.

Before Rust publishes CPU-local data:
- early Assembly exception/NMI stubs use no GS-relative access;
- no `swapgs` instruction is used during WP-02;
- no user GS context exists;
- Rust creates and validates the boot CPU data structure;
- Kernel writes the intended `IA32_GS_BASE` and `IA32_KERNEL_GS_BASE` values explicitly and records the chosen boot-stage semantics.

The boot-stage MSR values are explicit: `IA32_GS_BASE = &BootCpuLocal` after the Kernel CPU-local structure is initialized; `IA32_KERNEL_GS_BASE = 0` throughout WP-02 because no User GS context or `swapgs` transition exists yet. `FS_BASE` remains zero and is not used. Before any future Ring 3 transition, the later syscall/Thread-entry design must set `IA32_KERNEL_GS_BASE` to the trusted per-CPU Kernel data and establish the User GS value in `IA32_GS_BASE` before the controlled transition; WP-02 does not perform that transition.

The initial NMI stub is Assembly-only, uses the current stack until TSS/IST is ready, and never acquires normal locks or calls the normal logger. After TSS load, final IDT routes NMI through IST2. The NMI path may claim one dedicated preallocated emergency slot using a proven atomic single-writer protocol; it must not touch the ordinary diagnostic ring or Fatal slot. Before TSS is loaded, #DF also has no IST and uses the current Kernel Entry Stack; a double fault caused by failure of that stack during this short setup window may still lead to a triple fault. This bounded setup limitation must not be hidden or confused with the final #DF IST guarantee.

The future syscall path must implement the FREEZE-01/AC-10 NMI-safe `swapgs` transition. WP-02 does not claim that future transition is implemented.

## 9. Early diagnostics and panic

### 9.1 Fixed record layout

Use a fixed 128-byte record:

| Field | Width |
|---|---:|
| sequence | 8 bytes |
| level | 1 byte |
| flags | 1 byte |
| event_id | 2 bytes |
| payload_len | 2 bytes |
| reserved | 2 bytes |
| payload | 112 bytes |
| **Total** | **128 bytes** |

Use an explicitly defined `repr(C)` layout and compile-time size/alignment assertions. Do not store Rust references, pointers with implicit lifetimes, or dynamically sized data in records.

The main buffer is 64 records (8 KiB):
- records 0–62: ordinary append-only records;
- record 63: first Fatal record reservation;
- no overwrite of committed records;
- explicit overflow flag when ordinary capacity is exhausted;
- sequence values never silently wrap into a duplicate identity.

NMI uses a separate preallocated emergency record/slot outside the 8 KiB main buffer. Its claim/publication protocol must be NMI-safe and independently reviewed.

### 9.2 Writer contexts

- Ordinary early logging: single-core, bounded append; no Heap; no blocking locks.
- Fatal panic/exception: reserved Fatal slot; never waits for the ordinary writer.
- NMI: separate emergency slot only; no ordinary logger, no serial polling, no GS.
- Assembly faults before Rust initialization: Assembly-only scalar record/marker and halt.

The implementation must prove that a fault or NMI interrupting a partially written ordinary record cannot corrupt the Fatal or NMI record.

### 9.3 Serial

Use a minimal COM1-compatible 16550 polling backend for the QEMU/OVMF first boot. Initialize it without IRQs. Every transmitter-ready poll has a finite iteration budget; serial absence or non-responsiveness drops serial publication but does not block Kernel progress. The in-memory record is committed first.

Do not create a generic logging/backend framework in WP-02. Physical UART availability is not claimed.

### 9.4 Panic handler

The binary panic handler:
1. extracts only bounded scalar panic metadata (for example, source line/column when available);
2. claims and writes the reserved Fatal record;
3. attempts bounded Serial publication if Serial initialization completed;
4. enters a `cli; hlt` terminal loop.

Avoid general-purpose formatting and heap allocation in the panic path.

## 10. Initialization state machine

Publish only monotonic state transitions:

1. `EntryReceived` — initial Assembly entry has begun.
2. `EntryStabilized` — initial IDT loaded, Kernel Entry Stack active, maskable interrupts disabled, Kernel GDT active, and provisional TSS loaded; the initial IDT remains active with IST disabled.
3. `BootContractValidated` — in-Kernel Limine Adapter has constructed, validated, and published the immutable Boot Contract.
4. `ArchitectureInitialized` — CPU feature checks, GS/CPU-local data, finalized TSS, final IDT/IST configuration, exception policy, and early diagnostics are ready.
5. `ExceptionReady` — terminal panic/exception paths are ready and the Kernel may proceed to the next WP stage.

The state representation must be fixed-size and must not require Heap or a scheduler. State publication is single-core and monotonic; failed initialization never publishes a later state. IF remains disabled for all of WP-02.

## 11. Build and image pipeline

The implementation must add reproducible targets for:
1. building the Kernel ELF binary with the pinned Rust toolchain;
2. inspecting ELF headers, program headers, entry symbol, sections, and relocations;
3. preparing a UEFI boot image with a pinned Limine binary release;
4. launching QEMU with OVMF and serial output;
5. preserving build logs and image hashes as acceptance evidence.

The Limine bootloader binary is a separate artifact from the Rust `limine 0.5.0` crate. Pin its exact release/tag and checksum; do not clone a floating branch or silently use latest. Pin or record the OVMF firmware package/version used in CI or the reproducible local runner.

The UEFI image must boot through Limine into the Kernel ELF. BIOS boot, physical hardware, Secure Boot, and SMP are outside WP-02.

## 12. Verification plan

### 12.1 Host tests

- GDT descriptor constructors and TSS descriptor bounds.
- IDT gate constructor, selector, DPL, type, IST and present-bit validation.
- Exception vector/error-code table consistency.
- Diagnostic record exact size/layout and bounded payload behavior.
- Normal buffer capacity, overflow, Fatal-slot reservation, and NMI-slot isolation.
- Initialization state monotonicity and rejection of invalid transitions.
- Boot Contract adapter substitution and existing WP-01 tests remain passing.

Host tests cannot prove privileged instructions, descriptor loading, or real exception entry.

### 12.2 Static and binary inspection

- `readelf -h -l -S`: ELF class, machine, entry, PT_LOAD permissions, section placement.
- `nm`/symbol inspection: `_start`, Rust entry, image bounds, stack symbols, request sections.
- `objdump`/LLVM disassembly: first instruction is initial `lidt`; no stack access before IDT; stack switch before Rust; no unexpected FP/SIMD; no red-zone use; no dynamic relocations requiring a runtime loader.
- Verify every IDT slot is initialized and every handler address lies in executable Kernel text.
- Verify GDT/TSS/IDT selector and descriptor consistency.
- Review all unsafe blocks and inline/global Assembly boundaries.

### 12.3 QEMU/OVMF integration

Required scenarios:
- normal Limine handoff reaches `EntryStabilized`;
- Rust entry runs on the Kernel-owned Entry Stack;
- Limine Adapter publishes the normalized Boot Contract;
- Kernel reaches `ExceptionReady` with IF still clear;
- serial present: bounded diagnostic output appears;
- serial absent/non-responsive: Kernel still reaches its defined failure/terminal behavior;
- deliberate test-only exception injection for representative no-error and error-code exceptions;
- test-only NMI injection after the initial IDT is installed;
- fatal paths write the reserved record and halt without returning to Limine.

Do not claim to test an NMI before the first `lidt`; the protocol leaves that interval without a valid IDT. Do not claim physical-hardware validation.

## 13. Implementation sequence

1. Add binary target and minimal ELF/linker infrastructure; inspect ELF before adding complex handlers.
2. Add first-instruction initial IDT and minimal Assembly fatal stubs.
3. Add Kernel Entry Stack switch and explicit Assembly-to-Rust ABI.
4. Add Kernel GDT and provisional TSS; keep the initial IDT active with IST disabled.
5. Add Rust entry, early Serial, bounded diagnostics, and terminal panic.
6. Invoke the existing Limine Adapter and validate/publish Boot Contract.
7. Initialize CPU-local data/GS, finalize TSS, load the final IDT with IST stacks, and publish `ExceptionReady`.
8. Add host/static/QEMU tests and collect acceptance evidence.

Each step remains on `dev`; no work-package branch, PR, worktree, or `main` change is part of the ordinary workflow.

## 14. Explicit non-goals

- PMM/VMM, new page tables, CR3 replacement, guard-page mappings.
- External interrupt controllers, external IRQ dispatch, timer delivery, scheduler.
- Ring 3, syscall entry, `swapgs` user transition, SYSRETQ/IRETQ.
- SMP, AP startup, cross-CPU synchronization.
- FP/SIMD state enablement.
- Generic logger, exception recovery, or device framework.
- Physical hardware support claims.

## 15. Owner review gates

The following points require explicit review before implementation begins:

1. **Entry ABI correction:** no bootloader arguments; Assembly calls a no-argument Rust entry; Rust invokes the in-Kernel Limine Adapter.
2. **Initial IDT/NMI limitation:** first instruction loads an initial IDT; the pre-first-instruction NMI window is acknowledged as an unavoidable Limine handoff limitation.
3. **Entry Stack budget:** 256 KiB provisional reservation, replacing the earlier 16 KiB estimate because the existing WP-01 boot path has large fixed-capacity stack data.
4. **GDT/TSS/IDT layout:** selector positions, TSS selector, 256 valid IDT gates, and IST1/2/3 assignment.
5. **Build artifact:** retain the library for tests and add a no_std/no_main binary plus linker and UEFI image pipeline.
6. **Protocol revision gate:** record the exact Base Revision requested by pinned `limine 0.5.0`; verify all entry assumptions against that revision.
7. **CPU/compiler gate:** confirm target features, red-zone behavior, and emitted instructions before finalizing CPU feature constants.
8. **Stack/diagnostic evidence:** validate stack budgets and fixed record layout with compiler/binary evidence.

## 16. Owner approval

The owner explicitly approved this implementation design on 2026-12-17. The eight review gates in Section 15 are accepted as the implementation baseline, including their stated evidence requirements and provisional values. This approval authorizes WP-02 implementation on `dev`; it does not waive any evidence gate, authorize changes to FREEZE-01, or establish that any code has been built, tested, or booted. If implementation reveals a required frozen-contract change, stop and use the FREEZE-01 change process.
