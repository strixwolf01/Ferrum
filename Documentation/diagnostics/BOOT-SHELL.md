# Boot and Kernel Diagnostic CLI Shell

**Status:** Implemented on `dev` — pending independent review and explicit owner acceptance (see [WP-15.md](../changes/WP-15.md) and normative design [WP-15-DESIGN.md](../changes/WP-15-DESIGN.md); not formally accepted or closed).

## Purpose

Provide a very small command-line interface for boot-time and Kernel diagnostics, repeatable self-tests, and useful QEMU/OVMF debugging. This is a small interactive Ferrum command environment with diagnostic and development capabilities, not a general-purpose POSIX-compatible shell or a copy of a traditional UNIX shell.

## Intended scope

Planning-level outcomes:
- bounded line input and output;
- a minimal command parser with a small allow-list;
- read-only summaries of validated boot state and available Kernel diagnostic state;
- explicit commands for registered self-tests and diagnostic routines;
- deterministic pass/fail output suitable for serial logs and automated tests;
- clear separation between production-safe diagnostics and test-only commands.

The shell must not imply unrestricted Kernel memory editing or arbitrary register mutation. It must not be required for normal boot or panic reporting.

## Approved owner decisions

The owner approved all eighteen WP-15 decisions (D-01 through D-18). The approved directions are recorded in [WP-15 design](../changes/WP-15-DESIGN.md#9-owner-decision-record): Userspace Process context, initial Serial diagnostic/CI transport with verified receive support, GOP graphical output, bounded Ferrum-native minimal grammar, explicit static command registration, Capability-based authorization, test-image-gated self-tests, guarded restart/poweroff, stable result classes, and subsystem-driven expansion.

The initial shell must not become a full POSIX-compatible shell or a copy of a traditional UNIX shell. POSIX-like syntax or concepts are not forbidden categorically; selective adoption is acceptable when useful and justified. The design must not take on full POSIX compatibility obligations.

These decisions settle the owner-level choices but do not authorize implementation or constitute formal WP-15 design acceptance.

## Verification expectations

The eventual stage should include parser boundary tests, malformed and oversized input rejection, authorization tests, bounded output, deterministic command results, and QEMU/OVMF transcripts. At least one Kernel self-test should be invocable through the shell before the stage is considered complete.


## Ferrum-native direction

The command environment is intended to be a small interactive system interface, not merely a diagnostic menu. Ferrum defines its own scope and retains its own command vocabulary and semantics where useful. A full POSIX-compatible shell, a traditional UNIX-shell clone, GNU Coreutils, BusyBox, and external command lookup are not goals. POSIX-like syntax or concepts may be adopted selectively; resemblance alone is not prohibited.

Proposed initial commands: guide, say, reset-view, about, inspect, cpu, ram, threads, tasks, clock, and test-gated verify. restart and poweroff require explicit authorization and platform support. Exact command behavior and bounds are specified in WP-15.

Future filesystem/resource commands and program-launch commands are deferred until real subsystem interfaces and authority contracts exist. They must not be implemented as placeholders. The interpreter must not bypass Capability checks or become a global resource registry.

The execution context and input transport remain evidence-based design decisions. In particular, serial output does not prove that serial input is implemented or safe.


## Ferrum Native Console (FNC)

The owner approved D-11 through D-18, establishing the following design direction:

- A backend-independent Console Core and Console API separate from Shell command semantics and hardware.
- Serial remains an independent diagnostic and CI backend; COM1/QEMU is the initial target. Serial TX does not establish that RX is available.
- GOP-compatible framebuffer output is the graphical backend role when a valid, normalized Framebuffer handoff is provided. GOP is output-only and does not provide keyboard input.
- Limine is the temporary bootloader used by the current Ferrum path, not the intended permanent solution. Its adapter publishes normalized Boot Contract `FramebufferInfo`; the Kernel must not depend on Limine-specific structures. The long-term direction is a Ferrum-designed and Ferrum-owned bootloader, which must satisfy the same bootloader-neutral Kernel-facing Boot Contract (or a separately reviewed compatible revision). WP-15 does not design or implement that future bootloader.
- The active adapter captures required source metadata before relinquishing its boot environment. Only a future UEFI-based adapter has an `ExitBootServices` requirement; the Kernel never relies on UEFI Boot Services after handoff. The Kernel validates the normalized handoff, reconciles and reserves the Framebuffer range from ordinary PMM allocation, establishes safe mappings, and manages its lifetime.
- The initial renderer provides bounded bitmap monospace text, limited colors, cursor, scrolling, line wrapping, and clear/redraw. It is not a GUI framework.
- Input and output are separate abstractions. Serial RX must be verified; keyboard input requires a separate real input path.
- Backend failure is isolated. Missing or invalid GOP must not prevent boot or disable Serial; Serial failure must not disable GOP.
- Full GUI, Window Manager, mouse support, animation framework, and VGA Text Mode are outside the initial scope.

Serial remains the initial diagnostic and CI transport. GOP is an additional display backend, not a replacement and not a boot requirement. The Console Core may route output to multiple active backends, with capabilities reported explicitly. Exact interfaces, lifecycle semantics, framebuffer mapping/cache policy, and verification evidence remain part of WP-15 design review.

### Verification expectations

The integrated WP-15 design must account for GOP-enabled QEMU/OVMF, Serial diagnostics, headless operation, invalid GOP metadata, multiple supported display modes, bounded rendering, backend failure isolation, and separately verified input capabilities.

These decisions do not authorize implementation or constitute formal WP-15 acceptance.


## Architecture consistency resolutions

FNC is a Kernel mechanism; the Ferrum Shell remains a Userspace Process. Shell clients use a narrow, bounded, versioned, Capability-authorized Console-facing interface through existing IPC/syscall mechanisms. They never receive raw framebuffer addresses or direct hardware authority. Output and input permissions are distinct. Exact endpoint and ABI details remain open and are not frozen here.

The GOP name denotes the graphical framebuffer backend, not a requirement for a UEFI-only Kernel boot path. Current Ferrum boot uses Limine only as a temporary bootloader and its adapter publishes normalized Boot Contract `FramebufferInfo`; FNC consumes that contract without depending on Limine-specific structures. The intended long-term direction is a Ferrum-owned bootloader that supplies the same bootloader-neutral contract. Its design is future work and outside WP-15. A future UEFI-based adapter may populate the same normalized contract and must capture required metadata before `ExitBootServices`; no UEFI Boot Services are used by the Kernel after handoff.

GOP is enabled only after validation of physical range, dimensions, pitch, supported pixel format/masks, checked row/total-size arithmetic, memory-map compatibility, and renderer bounds. Invalid metadata disables GOP locally. Framebuffer memory remains reserved from ordinary PMM allocation; mapping/cache policy is platform-specific and write-combining is not assumed.

Serial TX and RX are separate capabilities. Existing TX does not prove RX. Until RX is implemented and verified, interactive Serial input is reported unavailable. The Shell exposes an interactive session only when Userspace prerequisites and at least one verified input backend are Ready; otherwise the prompt remains unavailable while boot diagnostics and non-interactive output continue. Keyboard input requires an independent backend. Rendering and blocking output never run in hard-IRQ/NMI context. Panic and NMI reporting remain independent of Shell, Console Core, and GOP; the NMI emergency path remains lock-free, allocation-free, and independent of Serial/GOP.

The renderer requires ASCII, validates UTF-8 at input boundaries, defines fallback behavior for unsupported glyphs and explicit handling for control characters. ANSI terminal emulation, Unicode shaping, and arbitrary font loading are not initial requirements. Per-backend queues, bounds, timeout/error handling, ordering, and lifecycle are independent. See WP-15 §11 for the normative design resolutions and required verification additions.



### Detailed interface, queue, and Framebuffer lifecycle constraints

The Shell uses a logical version-negotiated Console service over existing authorized IPC/syscall mechanisms. Its narrow operations are Query, Write, Read, and explicitly authorized Control. Query maps to read-only diagnostic authority, Write to diagnostic-output authority, Read to a distinct input authority, and Control to operation-specific authority. Rights are Domain-scoped; backend visibility grants no authority. Read is initially a bounded non-blocking dequeue. A Write acknowledgement means bounded Kernel acceptance, not guaranteed physical delivery. Per-backend outcomes and aggregate fan-out status are explicit; D-09 remains the outer command-result vocabulary. Queued Control returns a Kernel request ID and uses the existing AC-04 completion/result model, including AC-07 committed-result queryability after an output-copy fault. Malformed versions/lengths, stale authority, and cross-Domain requests fail closed. No new syscall or stable ABI is implied.

Each backend has independent bounded queues, state, worker progress, timeout/error handling, and FIFO ordering. Queue-full rejects the new record for that backend, increments an observable bounded counter, and never blocks the producer or overwrites queued data. Degraded state means safe but reduced capability; recovery is owner-controlled and must revalidate prerequisites before returning to Ready. One backend's failure cannot stall another. Exact finite capacities and work budgets require implementation-time justification and tests.

GOP lifecycle is validate → reconcile memory-map precedence and reserve the complete physical range before PMM Free exposure → map with safe architecture-specific attributes → initialize renderer → Ready. Reserved, unusable, device, and unknown classifications take precedence over usable RAM; ambiguous ranges remain reserved with a bounded diagnostic. Failure at any point disables GOP locally. The reservation remains while the framebuffer may still be live; release requires explicit proof that ownership and all mappings/access have ended. Dynamic hot-unplug is not assumed. Tests must prove PMM exclusion, checked arithmetic, mapping/cache safety, invalidation behavior, backend isolation, queue bounds, IPC authorization, and IRQ/NMI independence—not merely visible pixels. See WP-15 §12 for the detailed normative design constraints.


### Interface result semantics

Console Query uses a read-only status-query right, distinct from the input Read right. Write fan-out reports one bounded outcome per selected backend (`ACCEPTED`, `QUEUE_FULL`, `UNAVAILABLE`, or `FAILED`) and an aggregate (`ALL_ACCEPTED`, `PARTIAL`, or `NONE_ACCEPTED`). A queued Control operation returns a Kernel-generated, caller-Domain-scoped request identifier and uses the existing AC-04 completion/result model; no separate Console completion mechanism is introduced. Backend recovery is owner-controlled and must revalidate initialization prerequisites before returning to Ready.

The WP-15 verification matrix maps framebuffer validation, memory-map reconciliation, PMM exclusion, mapping lifetime, backend isolation, IPC authorization, completion semantics, panic/NMI independence, bootloader neutrality, and input separation to AC-03/04/06/07/08 and WP-15 acceptance criteria. See WP-15 §12.5 for the evidence IDs and required proof.
