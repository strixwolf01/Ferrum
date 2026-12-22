# WP-15 — Basic Boot and Kernel Diagnostic CLI Shell

## Status and authority

- **Status:** PROPOSED — DESIGN ONLY; independent review and explicit owner acceptance pending.
- **Implementation:** Not started; this record grants no implementation authorization.
- **Position:** First planned post-WP-13 Hybrid delivery package, following the required WP-13 and WP-14 foundations.
- **Package shape:** One integrated Work Package with one completion and acceptance gate. No child WPs, sub-stages, or separately accepted tracks.

## 1. Objective

Provide a very small, deterministic command-line interface for interacting with Ferrum during boot and early Kernel operation. It must expose bounded diagnostic information and invoke explicitly registered, safe Kernel self-tests in a way that can be automated through QEMU/OVMF and serial logs.

This is a diagnostic and development interface, not a general-purpose user shell.

## 2. Scope

- A minimal bounded command parser and input/output path.
- A small explicit allow-list of read-only inspection commands for available boot, memory, CPU-capability, scheduler, process/thread, and recent diagnostic state.
- CPU-related output only after the relevant capability and architectural state are safely established.
- Controlled test commands that invoke registered Kernel self-tests or diagnostic routines.
- Structured pass/fail output with stable machine-readable framing suitable for CI and QEMU/OVMF transcripts.
- Clear separation between production-safe diagnostics and test-only commands.
- Bounded input, output, execution time, and resource consumption; malformed or oversized input must be rejected safely.
- Explicit authorization for commands that do more than read diagnostic state.

## 3. Decisions intentionally left open

The design review must decide, with evidence, whether the initial shell runs in a restricted Kernel diagnostic context or as a tiny Userspace program; the initial console transport; command registration and authorization; test-command isolation from normal boot; and CI output capture.

No choice of serial, framebuffer, keyboard, or other console is preselected by this proposal.

## 4. Exclusions

- General-purpose interactive shell, POSIX environment, scripting language, or filesystem shell.
- Arbitrary memory/register editing, unrestricted Kernel monitor, or raw privileged command execution.
- A requirement for a particular console device.
- A replacement for structured Kernel diagnostics, panic reporting, or Userspace services.

## 5. Dependencies and invariants

- Depends on WP-13 completion and the accepted WP-14 foundation, plus the existing WP-10–WP-12 vertical-slice baseline.
- Must preserve Capability authority, execution-domain isolation, bounded IPC, and existing panic/fault reporting.
- Diagnostic visibility never grants authority to mutate Kernel or hardware state.
- Test commands must be explicitly registered and unavailable through production command paths unless independently safe and authorized.
- No new global registry or universal command framework is introduced without a demonstrated requirement.

## 6. Integrated acceptance criteria

1. The execution context, transport, command authorization, and production/test separation are documented and independently reviewed.
2. Parser behavior is deterministic and bounded; malformed, oversized, unknown, and unauthorized commands are rejected.
3. Read-only commands expose only validated, bounded summaries and handle unavailable subsystems explicitly.
4. Registered self-tests have bounded execution and report structured pass/fail results.
5. QEMU/OVMF transcripts demonstrate command handling and at least one automated Kernel self-test invoked through the shell.
6. CI can capture and verify the structured output without relying on fragile human-readable wording.
7. Existing boot, panic, diagnostics, and vertical-slice tests remain passing.

## 7. Final evidence

The final report must include the command grammar, authorization table, transport and execution-context rationale, parser/property tests, output bounds, QEMU/OVMF transcripts, CI evidence, and known limitations.
