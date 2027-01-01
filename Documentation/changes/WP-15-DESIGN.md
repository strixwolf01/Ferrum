# WP-15 — Basic Boot and Kernel Diagnostic CLI Shell

## Status and authority

- **Status:** IMPLEMENTED — PENDING INDEPENDENT REVIEW AND OWNER ACCEPTANCE; all WP-15 owner decisions D-01 through D-18 approved. See [WP-15.md](WP-15.md) for the implementation record, capacities/budgets, verification evidence, and limitations.
- **Implementation:** Implemented on `dev` pending independent review and explicit owner acceptance (not formally accepted or closed).
- **Position:** First planned post-WP-13 Hybrid delivery package, following the required WP-13 and WP-14 foundations.
- **Package shape:** One integrated Work Package with one completion and acceptance gate. No child WPs, sub-stages, or separately accepted tracks.

## 1. Objective

Provide a very small, deterministic interactive command environment for Ferrum Userspace once the required Userspace infrastructure is ready. It exposes bounded diagnostic information and invokes explicitly registered, safe Kernel self-tests through reviewed interfaces, with automation support through QEMU/OVMF and structured Serial output.

This Userspace Shell does not replace earlier Boot Diagnostics or Panic Reporting, which remain available before the Shell can start. It is a diagnostic and development interface, not a general-purpose user shell.

## 2. Scope

- A minimal bounded command parser and an abstract Console API with independently managed input and output paths.
- A Console Core with independent Serial and GOP output backends; Serial remains the initial diagnostic/CI transport, while GOP provides graphical framebuffer output when valid platform information is available.
- A bounded text renderer for GOP, including a fixed bitmap font, colors, cursor, scrolling, line wrapping, and clear/redraw operations.
- A small explicit allow-list of read-only inspection commands for available boot, memory, CPU-capability, scheduler, process/thread, and recent diagnostic state.
- CPU-related output only after the relevant capability and architectural state are safely established.
- Controlled test commands that invoke registered Kernel self-tests or diagnostic routines.
- Structured pass/fail output with stable machine-readable framing suitable for CI and QEMU/OVMF transcripts.
- Clear separation between production-safe diagnostics and test-only commands.
- Bounded input, output, execution time, and resource consumption; malformed or oversized input must be rejected safely.
- Explicit authorization for commands that do more than read diagnostic state.

## 3. Owner decisions and remaining design work

The owner has approved D-01 through D-18. The execution context, initial transport direction, command registration, authorization, test isolation, and Console backend direction are therefore owner decisions rather than open alternatives. Remaining design work is to define precise interfaces, lifecycle and failure semantics, Boot-to-Kernel GOP handoff, memory ownership, rendering behavior, input integration, and verification evidence. These details must be reconciled with existing Boot, Memory Management, interrupt, panic-reporting, and diagnostic contracts before WP-15 design acceptance.

## 4. Exclusions

- General-purpose interactive shell, POSIX environment, scripting language, or filesystem shell.
- Arbitrary memory/register editing, unrestricted Kernel monitor, or raw privileged command execution.
- A requirement that graphical output be present on every platform; headless operation and Serial diagnostics remain supported.
- A replacement for structured Kernel diagnostics, panic reporting, or Userspace services.

## 5. Dependencies and invariants

- Depends on WP-13 completion and the accepted WP-14 foundation, plus the existing WP-10–WP-12 vertical-slice baseline.
- Must preserve Capability authority, execution-domain isolation, bounded IPC, and existing panic/fault reporting.
- Diagnostic visibility never grants authority to mutate Kernel or hardware state.
- Test commands must be explicitly registered and unavailable through production command paths unless independently safe and authorized.
- No new global registry or universal command framework is introduced without a demonstrated requirement.

## 6. Integrated acceptance criteria

1. The execution context, Serial-first transport, optional platform-dependent GOP output, command authorization, and production/test separation are documented and independently reviewed.
2. Console Core and backend contracts define initialization, capability reporting, output routing, lifecycle, bounded operations, and independent failure handling.
3. GOP Boot Handoff and Framebuffer ownership, validation, reservation, mapping, and lifetime are documented without post-ExitBootServices UEFI service dependencies.
4. GOP rendering behavior is bounded and supports multiple valid resolutions and pixel formats; unsupported or invalid modes fail closed without affecting Serial.
5. Input is abstracted independently from output; GOP is not treated as an input device, and Serial RX support is verified rather than inferred from TX.
6. Parser behavior is deterministic and bounded; malformed, oversized, unknown, and unauthorized commands are rejected.
7. Read-only commands expose only validated, bounded summaries and handle unavailable subsystems explicitly.
8. Registered self-tests have bounded execution and report structured pass/fail results.
9. QEMU/OVMF verification covers GOP-enabled display output and Serial/headless operation, demonstrates command handling, and invokes at least one automated Kernel self-test through the shell.
10. CI can capture and verify structured Serial output without relying on fragile human-readable wording.
11. Existing boot, panic, diagnostics, and vertical-slice tests remain passing; failure of one Console backend does not take down another backend or normal boot.

## 7. Final evidence

The final report must include the command grammar, authorization table, transport and execution-context rationale, parser/property tests, output bounds, QEMU/OVMF transcripts, CI evidence, and known limitations.


## 8. Owner direction — Ferrum-native command environment

This section supersedes any earlier wording in this proposal that excludes an interactive shell or describes the deliverable as only a diagnostic menu.

WP-15 is intended to deliver a small, interactive command environment for Ferrum. The initial shell must not be a full POSIX-compatible shell or a copy of a traditional UNIX shell. However, POSIX resemblance is not prohibited as an absolute rule: individual familiar concepts or syntax may be adopted where they are useful and justified. The design must avoid inheriting full POSIX compatibility obligations or recreating Bash, sh, GNU Coreutils, or BusyBox. Ferrum should retain its own scope, command vocabulary, semantics, result model, and help conventions where those provide clear value.

### Initial vocabulary proposal

| Command | Meaning | Availability |
|---|---|---|
| guide | Display command help and usage | Production-safe |
| say | Print supplied text | Production-safe |
| reset-view | Clear/redraw the console when supported | Transport-dependent |
| about | Show Ferrum build and system identity | Production-safe |
| inspect | Show an allow-listed system/subsystem summary | Production-safe |
| cpu | Show validated CPU/capability summary | Production-safe |
| ram | Show memory summary/accounting | Production-safe |
| threads | Show bounded scheduler/thread summary | Production-safe |
| tasks | Show process/execution-domain summary when available | Production-safe |
| clock | Show uptime and available clock information | Production-safe |
| verify | Run explicitly registered bounded self-tests | Test-image gated initially |
| restart | Request controlled restart | Authorized and platform-dependent |
| poweroff | Request shutdown where supported | Authorized and platform-dependent |

Names and exact output schemas are proposed for review, not frozen ABI. Every command must define its grammar, authority class, output bound, and behavior when the relevant subsystem is unavailable.

### Language rules

- One command per line; command name followed by bounded arguments.
- A small deterministic quoting rule may support arguments containing spaces.
- No variable or environment expansion, command substitution, globbing, scripting, external command lookup, pipes, redirection, background jobs, job control, aliases, or startup scripts initially.
- Unknown, malformed, oversized, excess-argument, denied, and unavailable requests return bounded deterministic errors.
- No full POSIX shell, utility-option, or exit-status compatibility promise. Familiar syntax or concepts may be used selectively, but they do not imply a general compatibility commitment.

### Future command families

Filesystem/resource operations and program execution are reserved for later integration with real subsystem contracts. Candidate Ferrum-native names include catalog, open-data, make-node, duplicate, relocate, remove-node, and launch. These are not WP-15 implementation commitments. Filesystem commands require an actual namespace/filesystem interface; launch requires reviewed executable loading, process creation, execution-domain setup, and authority handling. No stub may report success for an unavailable operation.

### Architecture constraints

The interpreter parses and dispatches only. Handlers call narrow subsystem interfaces and normal Capability checks; command visibility never grants authority. Do not create a global resource or command registry. Verify actual console receive/input support before choosing serial as the initial interactive transport; serial output alone is insufficient evidence. Keep parsing and command execution out of interrupt context.

The package remains one integrated WP with one acceptance gate. This design update does not authorize implementation.


## 9. Owner decision record

The owner approved all ten proposed decisions (D-01 through D-10) without requesting alternatives:

| Decision | Approved direction |
|---|---|
| D-01 | Userspace Process execution context; the interactive shell starts when Userspace infrastructure is ready. Earlier boot diagnostics and panic reporting remain separate. |
| D-02 | Serial Console as the initial transport, with COM1/QEMU as the first target; actual receive/input support must be verified. |
| D-03 | Native Minimal Grammar: one command per line, command plus arguments, deterministic basic quoting; no scripting, expansion, pipes, or redirection initially. |
| D-04 | Initial bounds: 256-byte input line, up to 16 arguments, 64 bytes per argument, and 4 KiB maximum output; accept valid UTF-8 text and reject malformed or oversized input. |
| D-05 | Explicit Static Registration; no dynamic external command lookup and no global resource registry. |
| D-06 | Capability-based authorization, separating read-only, diagnostic, and system-control authority; visibility is not authority. |
| D-07 | Explicitly registered bounded self-tests, initially gated to test images, with stable result codes. |
| D-08 | Define restart and poweroff, but activate only when the platform mechanism and explicit authority exist; never report false success. |
| D-09 | Stable result classes: SUCCESS, INVALID_INPUT, UNKNOWN_COMMAND, DENIED, UNAVAILABLE, and FAILED. |
| D-10 | Subsystem-driven expansion; future filesystem and program commands require real subsystem interfaces and reviewed authority contracts. |

The owner additionally clarified that the initial shell should not be a full POSIX-compatible shell or a UNIX-shell clone. POSIX-like syntax or concepts are not categorically forbidden; selective adoption is acceptable when justified. This clarification supersedes any interpretation of the earlier phrase “not POSIX-oriented” as an absolute ban on POSIX resemblance.

**Interactive readiness:** the Shell may expose an interactive session only when Userspace prerequisites are ready and at least one independently verified input backend is Ready. Serial TX does not satisfy this condition. If Serial RX is unavailable and no other input backend exists, the interactive session remains unavailable; boot, diagnostics, and non-interactive CI output continue without claiming an interactive prompt.

These approvals settle the listed owner-level design choices. They do not constitute WP-15 implementation authorization or formal acceptance of the WP design. The numerical limits in D-04 are approved as initial design bounds, subject to implementation validation within WP-15; any proposed change to them must be documented and justified during implementation review.


## 10. Owner decision record — Ferrum Native Console

The owner approved all eight Ferrum Native Console decisions (D-11 through D-18). Together with D-01 through D-10, these decisions establish the owner-approved direction for the integrated WP-15 design. They do not authorize implementation and do not constitute formal WP-15 acceptance.

| Decision | Approved direction |
|---|---|
| D-11 | A backend-independent Console Core and Console API separate from Shell, command dispatch, authorization, and hardware-specific backends. |
| D-12 | GOP-compatible framebuffer output as the graphical backend role, using a Framebuffer descriptor delivered through the validated, bootloader-neutral Boot Handoff. The current Limine adapter is temporary; the long-term bootloader is intended to be Ferrum-owned. |
| D-13 | Serial remains an independent diagnostic and CI backend; it is retained rather than replaced by GOP. |
| D-14 | Framebuffer information is handed off to the Kernel; the Kernel validates, reserves, maps, and manages the Framebuffer memory lifetime. |
| D-15 | Initial rendering supports a bitmap monospace font, bounded colors, cursor, scrolling, line wrapping, and clear/redraw. This is not a GUI or windowing commitment. |
| D-16 | Input and output are independent abstractions. GOP is output-only. Serial RX must be verified; keyboard input can be integrated through a separate Input Backend when its real device path is available. |
| D-17 | Backend failures are isolated. A failed or unavailable backend must not disable another backend or make normal boot depend on console availability. |
| D-18 | The initial scope excludes a full GUI, Window Manager, mouse support, animation framework, and VGA Text Mode implementation. |

### Console transport and routing semantics

Serial is the initial diagnostic and CI transport, with COM1/QEMU as the first target. GOP is an additional graphical output backend and is enabled only when the Boot Handoff is valid and the Framebuffer is safely accessible. Headless operation remains supported. A Serial transmit path does not prove receive support; interactive input capability must be independently detected and verified.

The Console Core may route output to multiple active backends. Backend capabilities are reported explicitly; consumers must not assume all backends provide identical features. Failure, absence, or invalidation of one backend is local to that backend. No backend may make Shell, diagnostic reporting, or boot correctness depend on a display being present.

### GOP and Framebuffer constraints

The active bootloader/adapter captures the required framebuffer mode information while its source environment permits and transfers normalized data through the versioned, validated Boot Contract. For the current temporary Limine path, the Limine adapter supplies normalized `FramebufferInfo`; no UEFI `ExitBootServices` sequence is implied. If a future UEFI-based adapter is used, it must capture the required data before `ExitBootServices`, and the Kernel must not call UEFI Boot Services afterward. The Kernel validates the physical range, dimensions, stride, pixel format/masks, and arithmetic bounds before enabling the GOP backend.

Framebuffer memory must remain excluded from ordinary PMM allocation and be mapped with architecture-appropriate attributes. Cache policy, including any use of write-combining, must be selected only where supported and safe. The Framebuffer must not be assumed to remain valid if platform ownership or mapping guarantees are lost. Invalid or unsupported metadata disables GOP safely without affecting Serial.

### Rendering and input boundaries

The initial GOP renderer is a bounded text renderer, not a general graphics stack. It supports the rendering features listed in D-15 and must handle multiple valid resolutions without hard-coded assumptions about one screen size. Rendering and command execution must not occur in hard-interrupt context.

Input is independent of output. GOP does not provide keyboard input. Serial receive support must be verified on the target platform. Keyboard support is not implied by GOP and must use a separately defined input path when available. The Shell consumes the abstract input interface and must not depend on a specific physical device.

### Verification expectations

The integrated WP-15 verification must cover:
- GOP-enabled QEMU/OVMF display output and valid framebuffer handoff;
- Serial output and, separately, verified Serial receive behavior where available;
- headless operation without GOP;
- invalid or unsupported GOP metadata and safe backend disablement;
- multiple supported resolutions and pixel formats;
- backend failure isolation and continued availability of another backend;
- bounded rendering, line wrapping, scrolling, and clear/redraw;
- command execution and structured CI-capturable Serial output.

These owner decisions establish design direction only. Concrete interface definitions, implementation details, test evidence, and any required contract changes remain subject to design review. No source implementation is authorized by this record.


## 11. Architecture consistency review — required design resolutions

This section records the WP-15 design resolutions from the cross-contract review. It does not amend or freeze AC-03, AC-04, AC-06, or AC-07, and it does not authorize implementation.

### 11.1 Boot-source-neutral framebuffer handoff

The term **GOP backend** identifies the graphical output role and its initial UEFI-compatible pixel/framebuffer model; it does not require the Kernel to call UEFI GOP protocols or retain UEFI Boot Services after boot. It is independent of which bootloader supplied the normalized framebuffer descriptor. The current Ferrum boot path uses Limine as a temporary bootloader solution and its adapter publishes normalized `FramebufferInfo` through the Boot Contract. Limine is not the intended permanent boot architecture. WP-15 consumes the normalized contract and must not introduce a Limine-specific Console dependency or a parallel UEFI-only Kernel handoff. The long-term direction is a Ferrum-designed and Ferrum-owned bootloader. Its design and implementation are future work and are not authorized or specified by WP-15. The Boot Handoff contract must remain bootloader-source-neutral so the current Limine adapter and a future Ferrum bootloader can independently produce the same validated Kernel-facing contract. A future UEFI-based adapter may also populate that contract from UEFI GOP, provided its own handoff contract is separately verified.

The boot adapter captures source metadata before relinquishing the relevant boot environment. The Kernel consumes only normalized, validated data. No post-boot firmware service dependency is permitted.

### 11.2 Framebuffer validation and ownership

Before enabling GOP, the Kernel must validate at least:
- non-zero width, height, pitch, and framebuffer physical base;
- supported bits-per-pixel and pixel format, including valid RGB/reserved masks where applicable;
- minimum row-byte requirement against pitch, using checked arithmetic;
- checked total byte length and physical end-address calculations;
- the complete physical range against the normalized memory map and existing reservations;
- supported renderer bounds and safe pixel-offset calculations.

Unsupported formats, malformed masks, inconsistent pitch, overflow, or an invalid physical range disable GOP only. They must not invalidate an otherwise valid Boot Contract or affect Serial. The framebuffer range remains reserved from ordinary PMM allocation for the duration of its mapping/ownership contract. Mapping attributes and cache policy are architecture/platform decisions; write-combining is optional and must never be assumed universally safe. The Kernel must not access the range after its validity or mapping guarantee is lost.

### 11.3 Kernel/Userspace boundary

The Shell remains a Userspace Process. The Console Core is a Kernel mechanism responsible for bounded backend access, output routing, input queues, and backend lifecycle. Userspace consumers do not receive raw framebuffer addresses, MMIO/port-I/O authority, Kernel pointers, or direct backend handles.

The Shell uses a narrow, versioned, bounded Console-facing Userspace interface backed by the existing authorized IPC/syscall mechanisms. The exact endpoint and ABI are not frozen by this design. Requests must be Capability-authorized at the effect boundary, Domain-scoped, size-bounded, and fault-contained according to AC-04/AC-07. No new syscall number, public stable ABI, global registry, or general-purpose I/O broker is implied. Console output access and interactive input access are distinct rights/capabilities; read-only diagnostic visibility does not confer input or system-control authority.

### 11.4 Input and Serial capability reporting

Serial TX, Serial RX, and interactive Serial input are separate capabilities. Existing TX support does not establish RX support. Until RX has a real implementation and platform verification, the Console must report input as unavailable on that backend; the Shell must not claim an interactive Serial session. GOP remains output-only. Keyboard input requires a separately implemented and authorized input backend and is not implied by GOP or this WP's output work.

### 11.5 Rendering, encoding, and bounded work

The initial renderer is a text renderer with an explicit supported glyph repertoire. ASCII is required. UTF-8 input is validated at the input boundary; unsupported valid Unicode code points render through a defined replacement glyph when available. Invalid UTF-8 is rejected at the relevant input boundary. Control-character behavior for newline, carriage return, tab, and unsupported controls is explicit and bounded. ANSI escape interpretation, terminal emulation, Unicode shaping, and arbitrary font loading are not required.

All render and output requests have explicit byte, work, and queue bounds. A single request cannot monopolize Kernel execution. Per-backend queues, state, timeout/error handling, and ordering are independent. A blocked or failed backend cannot hold a shared lock or prevent progress on another backend. Backend recovery/re-enable requires a defined controlled state transition; silent reuse after invalidation is forbidden.

### 11.6 Interrupt, panic, and fatal paths

Normal rendering, text formatting, command execution, and blocking output are forbidden in hard-IRQ and NMI context. Hard-IRQ producers may only use an already-defined bounded deferred-work mechanism where appropriate; actual rendering and backend I/O run later in ordinary Kernel context. The existing deferred queue is not automatically a console queue and must not be repurposed without a separate reviewed item contract and capacity analysis.

Panic/fatal reporting remains independent of the interactive Console Core, Shell, Userspace, and GOP renderer. It uses the existing bounded diagnostic capture and best-effort emergency transport paths. The NMI emergency path must remain allocation-free, lock-free, and independent of Serial, GOP, GS-dependent formatting, and Console Core. GOP rendering is explicitly excluded from NMI and emergency panic guarantees.

### 11.7 AC contract compatibility

WP-15 consumes existing AC-03 memory ownership/mapping rules, AC-04 bounded IPC rules, AC-06 boot/interrupt/fatal-path rules, and AC-07 syscall/user-copy/authority rules. This design does not modify or freeze those contracts. If implementation requires a change to a frozen invariant or ABI, work must stop for a separate architecture decision and contract review; WP-15 cannot silently override it.

### 11.8 Required verification additions

The integrated WP-15 evidence must additionally cover:
- malformed pitch, unsupported BPP/pixel format, invalid masks, and checked-arithmetic overflow;
- physical-range/reservation conflicts and proof that Framebuffer memory is not allocated as ordinary RAM;
- headless fallback and GOP-only/Serial-only backend failure isolation;
- independent per-backend bounded progress under timeout or failure;
- no rendering or blocking output from hard-IRQ/NMI contexts;
- NMI emergency capture remaining independent of all Console backends;
- invalid UTF-8, unsupported glyphs, and control-character handling;
- denied cross-Domain or insufficient-Capability Console requests;
- Serial RX unavailable reporting until separately implemented and verified.

These resolutions close design ambiguities only. They are not implementation evidence, do not amend frozen contracts, and do not constitute WP-15 acceptance.



## 12. Remaining interface, concurrency, lifecycle, and verification resolutions

This section resolves the remaining design-review details within the existing integrated WP-15. It defines constraints and observable semantics, not a frozen syscall ABI, concrete endpoint number, implementation data structure, or new architecture contract.

### 12.1 Console-facing Userspace interface

The Shell interacts with FNC through one logical, version-negotiated Console service interface carried by the existing AC-04 IPC and AC-07 syscall/user-copy mechanisms. The concrete endpoint identity, message encoding, syscall numbers, and ABI layout remain implementation details subject to compatibility review; no new syscall is implied.

The logical operation set is deliberately narrow:

| Operation | Request meaning | Required authorization | Result meaning |
|---|---|---|---|
| Query | Request protocol version, backend capability/state summary, and bounded limits | Console status-query right (read-only metadata; distinct from input/read authority) | Version and capability snapshot; unavailable backends are represented explicitly |
| Write | Submit a bounded text record to the Console Core | Console output right scoped to the caller's Domain | A bounded per-target outcome set and aggregate status identify which selected backends accepted or rejected the record; never silently claim display delivery |
| Read | Obtain bounded input events from an input backend | Separate Console input right scoped to the caller's Domain | Input records, no-data, unavailable, invalid, or denied |
| Control | Request a narrowly defined operation such as clear/redraw | Separate operation-specific right; no implicit system-control authority | Completed, queued with a Kernel-issued request identifier, unavailable, invalid, or denied; queued completion is retrieved through the existing AC-04 completion/result model |

Every request carries or is associated with a negotiated protocol version, operation, bounded payload length, and caller Domain identity established by the Kernel rather than trusted from Userspace payload data. The Kernel validates the full message and any user-memory ranges before use. Unknown versions/operations, malformed lengths, integer overflow, stale or revoked authority, and cross-Domain access fail closed with bounded errors.

Authorization maps to the approved D-06 categories without conflating transport rights: Query uses read-only diagnostic authority; Write uses diagnostic-output authority; Read uses a distinct input authority; Control uses only its operation-specific authority. None of these rights is inferred from command visibility, another right, or possession of a backend status snapshot. The Kernel rechecks the relevant authority at the effect boundary.

Read is a bounded non-blocking dequeue in the initial design: it returns available input records or an explicit no-data/unavailable result. It does not hold a Kernel worker or IPC request waiting indefinitely for input. A future bounded wait may be considered only through the existing AC-04 wait semantics and must define cancellation and terminal completion.

Output authority does not imply input authority. Input authority does not imply system-control authority. Query/visibility does not grant either. Restart, poweroff, and self-test execution are not Console transport privileges; they retain their own command-specific Capability checks and service contracts. A backend capability snapshot is advisory and may become stale; the actual operation rechecks authority and backend state at the effect boundary.

A Write acknowledgement means the Console Core accepted the record into its bounded processing path, not that every backend physically displayed or transmitted it. For fan-out, the response contains a bounded outcome entry for each selected backend (accepted, queue-full, unavailable, or failed) plus an aggregate status (`ALL_ACCEPTED`, `PARTIAL`, or `NONE_ACCEPTED`). Backend completion/failure remains independently observable; accepted means queued, not physically delivered. The initial design does not require a blocking flush operation or guarantee synchronous physical delivery.

The D-09 result classes remain the outer Shell/command-dispatch result vocabulary; backend and service details are operation-specific result payloads, not new global command result classes. `PARTIAL` is represented as a successful submission with an explicit partial outcome payload, never as full delivery. `NONE_ACCEPTED` is not success: the outer result is `UNAVAILABLE` when no eligible backend exists or every target is unavailable, and `FAILED` when eligible targets reject/fail for operational reasons. Invalid, denied, and unknown-command outcomes retain their D-09 meanings.

### 12.2 Per-backend queue and concurrency contract

Each backend owns independent bounded queue capacity, queue state, worker/progress context, error state, and ordering domain. A shared producer-facing API may fan out a record, but it must not create a shared queue or lock whose congestion or failure couples backend progress.

- Producers submit bounded records without waiting for hardware progress. Queue insertion has a finite execution bound.
- A record is copied or otherwise lifetime-pinned into Kernel-owned bounded storage before the request is acknowledged; no backend may retain an unvalidated Userspace pointer.
- Per-backend FIFO order is preserved for accepted records within that backend. No total ordering across Serial and GOP is promised.
- Queue-full behavior is explicit: reject the new record for that backend and increment a bounded observable drop/rejection counter. Do not overwrite unread queued records or block the producer. Fan-out to another backend proceeds independently.
- A backend worker processes only a bounded amount per scheduling opportunity. Hardware polling and timeout behavior are backend-local; no unbounded retry loop is permitted.
- Backend state transitions are explicit (Unavailable, Initializing, Ready, Degraded, Failed). `Degraded` means the backend remains safe and can make bounded progress, but one or more advertised capabilities or service guarantees are reduced; its Query snapshot must identify the degraded capability. `Failed` means new submissions are rejected and the backend must not be accessed. Recovery is backend-local and is initiated only by the backend's owning Kernel component after it re-establishes and validates the failed prerequisites (for example, mapping validity, hardware readiness, and worker quiescence). `Failed` never transitions directly to `Ready` on a timer or optimistic retry; it must pass through `Initializing` and complete the same relevant validation/initialization checks as first bring-up. `Degraded` may return to `Ready` only after the degraded condition is cleared and the affected capability is revalidated. If proof cannot be re-established, the backend remains `Failed` or `Unavailable`.
- Backend locks are not held across unbounded polling, waits, user-copy, IPC, or calls into another backend. Lock ordering must not permit cross-backend lock cycles.
- Input queues are separate from output queues, have independent bounds, and report overflow rather than silently fabricating or reordering input.
- Counters and state queries are snapshots, not authority. Counter saturation is handled without wraparound.

The exact queue byte/count capacities and scheduling budget must be selected and justified during implementation against the approved 4 KiB maximum output request, available Kernel memory, and target hardware latency. They must be finite, statically or otherwise safely bounded, and covered by tests. This design intentionally does not invent a capacity that has not yet been validated.

### 12.3 GOP backend initialization and lifecycle

GOP initialization consumes only the normalized Boot Contract FramebufferInfo supplied by the active Boot adapter. It does not call UEFI protocols or Boot Services after handoff. The lifecycle is:

1. **Handoff available:** the active bootloader adapter publishes the normalized descriptor and its memory-map context. Today this is the temporary Limine adapter; the Kernel consumes only the normalized contract and does not depend on Limine-specific structures. A future Ferrum-owned bootloader must provide the same contract or a separately reviewed compatible revision. Missing descriptor means GOP is unavailable; Serial and normal boot continue.
2. **Validate:** Kernel checks descriptor version/size, nonzero base/dimensions/pitch, supported pixel layout and masks, row-byte and total-length arithmetic, physical end address, memory-map compatibility, overlap with reservations, and renderer bounds.
3. **Reconcile and reserve:** reconcile the complete framebuffer range against normalized memory-map entries and existing reservations before any renderer mapping or write. AC-06 precedence applies: reserved, unusable, device, and unknown classifications take precedence over usable RAM. Split ranges at every relevant boundary; only reconciled usable subranges may enter PMM Free, and the framebuffer range must be carved out/reserved before such ranges become allocatable. An overlap with a nominal usable-RAM entry is resolved by the higher-precedence framebuffer reservation, not treated as permission to allocate it. Ambiguous or contradictory metadata that cannot be safely reconciled remains reserved and produces a bounded diagnostic; never guess or expose it to PMM. If complete exclusion cannot be proven, disable GOP.
4. **Map:** Kernel establishes the required virtual mapping with architecture-appropriate permissions and cache attributes. The renderer uses the validated mapping and checked offsets only; it never derives an address from unchecked dimensions or pitch.
5. **Initialize renderer:** allocate or reserve bounded renderer state and initialize the backend without making boot success depend on display availability. Failure leaves GOP unavailable.
6. **Ready/use:** requests enter the GOP-specific bounded queue and are rendered in ordinary Kernel context. No rendering occurs in hard-IRQ/NMI context.
7. **Degrade/fail:** a mapping fault, invalidated ownership guarantee, or unrecoverable backend error transitions GOP to Failed/Unavailable. Stop new submissions, preserve the PMM reservation while the mapping/ownership may still exist, and do not access the range again until a separately verified recovery transition restores all guarantees.
8. **Shutdown/teardown:** release renderer-owned auxiliary state only after workers are quiesced. The framebuffer reservation is released only if the platform/memory ownership contract explicitly proves the range is no longer a live framebuffer and no mapping or access can remain. The default boot framebuffer lifetime is Kernel/platform lifetime; WP-15 does not assume dynamic hot-unplug.

Mapping cache policy is selected by the architecture/platform implementation and must avoid conflicting aliases with incompatible attributes. Write-combining is optional, not a requirement. If safe mapping attributes cannot be established, GOP is disabled. A renderer failure must never unreserve framebuffer memory or compromise PMM safety.

### 12.4 Framebuffer reservation and mapping verification

The integrated evidence must prove more than successful pixel output. Tests must cover:

- Descriptor validation for zero/invalid base, dimensions, pitch, unsupported BPP, unsupported pixel format, malformed/overlapping masks, and undersized pitch.
- Checked arithmetic for row bytes, total length, physical end address, and pixel offsets at boundary values; overflow must reject the descriptor before mapping or writing.
- Memory-map classification and reservation conflicts, including overlap with usable RAM, existing reserved regions, and address-space boundaries.
- PMM exclusion: after successful reservation, repeated allocation pressure must never return a frame overlapping the framebuffer range; after failed validation, no framebuffer mapping or write is attempted.
- Mapping properties: correct range/permissions, no unchecked alias, architecture-appropriate cache attributes, and no access after a simulated mapping/ownership invalidation.
- Lifecycle failure injection at validation, reservation, mapping, renderer initialization, queue submission, and backend operation; Serial and normal boot remain operational.
- Multiple valid resolutions and supported pixel layouts, with bounds-safe corner/last-pixel and row-stride tests.
- Per-backend queue saturation, FIFO ordering, bounded worker progress, independent timeout/failure, drop counters, and proof that one backend cannot block another.
- IPC request validation, version mismatch, malformed lengths, user-copy faults, Domain isolation, revoked/insufficient Capabilities, and separation of output/input/control rights.
- IRQ/NMI context assertions and an NMI emergency-path test proving no Console/GOP dependency.
- Serial RX unavailable reporting until an independently implemented and verified receive path exists.

A passing GOP visual smoke test is necessary but insufficient to establish reservation, mapping, PMM exclusion, or isolation correctness. These require deterministic unit/integration tests and QEMU evidence where the relevant behavior is observable. Any property not testable under QEMU must be identified with the required platform-level evidence rather than reported as verified.

These resolutions complete the four remaining design-detail topics for the next independent review. They do not freeze AC contracts, authorize implementation, or constitute formal WP-15 acceptance.


### 12.5 Completion, fan-out, and verification traceability

**Fan-out response semantics.** A Write request identifies a bounded target set derived from the current backend selection policy. The response reports one outcome per selected backend, in stable backend-identity order, and one aggregate result: `ALL_ACCEPTED` when every selected backend accepted the record, `PARTIAL` when at least one but not all accepted it, and `NONE_ACCEPTED` when none did. A backend outcome is one of `ACCEPTED`, `QUEUE_FULL`, `UNAVAILABLE`, or `FAILED`. An empty target set is `NONE_ACCEPTED` with an explicit no-target reason. The response is bounded by the finite backend set; it must not imply physical delivery.

**Asynchronous Control completion.** If Control cannot complete synchronously within its bounded execution budget, the service operation is accepted and returns an operation payload state of `QUEUED` with a Kernel-generated request identifier; the outer Shell result remains the D-09 `SUCCESS` class for accepted submission. Completion and terminal result are recorded using the existing AC-04 IPC completion/result model, with the AC-07 user-copy rule: a committed operation's result remains queryable if copying the initial response to Userspace fails. No Console-specific completion channel, unbounded wait, or new syscall is introduced. The identifier is scoped to the caller Domain and cannot be used to query another Domain's request.

**AC-08 verification traceability.** The following WP-15 evidence map makes each required property reviewable against the integrated acceptance criteria and existing AC-08 verification discipline. It does not amend AC-08 or create a new contract.

| WP-15 evidence ID | Property / invariant | Required evidence | WP-15 acceptance coverage |
|---|---|---|---|
| FNC-V-01 | Descriptor validation and checked arithmetic reject malformed/overflowing metadata before access | Unit/property tests for dimensions, pitch, masks, length/end/offset boundaries; negative cases prove no mapping/write | AC-03 memory safety; WP-15 AC-3, AC-4 |
| FNC-V-02 | Memory-map precedence and framebuffer reservation prevent PMM allocation overlap | Deterministic range-reconciliation tests, split-boundary cases, PMM pressure test, conflict diagnostic evidence | AC-03 memory ownership; AC-06 boot memory-map contract; WP-15 AC-3, AC-4 |
| FNC-V-03 | Mapping/cache attributes and lifetime remain safe | Mapping attribute/alias tests, invalidation/fault injection, proof reservation persists until quiescence | AC-03 mapping safety; AC-06 handoff; WP-15 AC-3, AC-4, AC-11 |
| FNC-V-04 | Backend queues are bounded, FIFO per backend, and failure-isolated | Saturation, ordering, progress-budget, timeout, counter saturation, and cross-backend independence tests | AC-08 bounded/failure-contained verification; WP-15 AC-2, AC-11 |
| FNC-V-05 | Console requests are versioned, bounded, Domain-scoped, and Capability-authorized | IPC integration tests for malformed version/length, user-copy fault, cross-Domain, revoked/insufficient rights, and distinct Query/Write/Read/Control rights | AC-04 IPC; AC-07 syscall/security/user-copy; WP-15 AC-2, AC-5, AC-6 |
| FNC-V-06 | Write fan-out and async Control results are unambiguous and recoverable | Multi-backend outcome matrix; queued Control completion, Domain isolation, and lost initial user-copy response tests | AC-04 completion; AC-07 committed-result semantics; WP-15 AC-2, AC-5 |
| FNC-V-07 | IRQ/NMI and panic reporting never depend on FNC/GOP | Context assertions, NMI emergency-path test, failure injection with Console disabled | AC-06 interrupt/fault isolation; WP-15 AC-11 |
| FNC-V-08 | Bootloader independence is preserved | Contract-level adapter tests proving the Kernel consumes normalized Boot Contract data; Limine adapter fixture and future-adapter conformance fixture when available | AC-06 Boot Contract; WP-15 AC-3, AC-9 |
| FNC-V-09 | Input capability is not inferred from output capability | Serial TX/RX separate capability tests; RX-unavailable reporting until verified; independent input queue tests | AC-04 IPC; AC-07 authority boundary; WP-15 AC-5, AC-9 |

Evidence must identify the exact test or runtime artifact, expected invariant, and observed result. For each applicable FNC-V item, evidence must include positive and negative validation/authority cases, fault-injection coverage for failure/recovery/lifetime behavior, and integration evidence where multiple owners or contracts participate, following AC-08 §5. A visual GOP smoke test alone cannot satisfy FNC-V-01 through FNC-V-03. FNC-V-08 is satisfied for WP-15 by proving adapter substitution at the normalized-contract boundary with independent test fixtures; it does not require the future Ferrum bootloader to exist or be implemented. Where QEMU cannot establish a hardware property, the report must state the limitation and identify required platform evidence rather than claiming verification.
