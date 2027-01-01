# Boot and Kernel Diagnostic CLI Shell

**Status:** Planned future stage (WP-15; WP-13 closed 2026-12-29); not designed, implemented, or authorized for implementation.

## Purpose

Provide a very small command-line interface for boot-time and Kernel diagnostics, repeatable self-tests, and useful QEMU/OVMF debugging. This is a diagnostic and development facility, not a general-purpose user shell.

## Intended scope

Planning-level outcomes:
- bounded line input and output;
- a minimal command parser with a small allow-list;
- read-only summaries of validated boot state and available Kernel diagnostic state;
- explicit commands for registered self-tests and diagnostic routines;
- deterministic pass/fail output suitable for serial logs and automated tests;
- clear separation between production-safe diagnostics and test-only commands.

The shell must not imply unrestricted Kernel memory editing or arbitrary register mutation. It must not be required for normal boot or panic reporting.

## Decisions intentionally left open

- Kernel diagnostic context versus a tiny Userspace process;
- serial-only first transport versus later console/input support;
- command registration, authorization, and test-only command gating;
- output framing and CI capture;
- which Kernel subsystems expose safe inspection or self-test commands.

These choices belong to a later architecture decision stage. See [WP-15 in the Hybrid roadmap](../architecture/docs/HYBRID-ROADMAP.md#wp-15--basic-boot-and-kernel-diagnostic-cli-shell).

## Verification expectations

The eventual stage should include parser boundary tests, malformed and oversized input rejection, authorization tests, bounded output, deterministic command results, and QEMU/OVMF transcripts. At least one Kernel self-test should be invocable through the shell before the stage is considered complete.


## Ferrum-native direction

The command environment is intended to be a small interactive system interface, not merely a diagnostic menu. Ferrum defines its own command vocabulary and semantics; POSIX shell compatibility, GNU Coreutils, BusyBox, and external command lookup are not goals.

Proposed initial commands: guide, say, reset-view, about, inspect, cpu, ram, threads, tasks, clock, and test-gated verify. restart and poweroff require explicit authorization and platform support. Exact command behavior and bounds are specified in WP-15.

Future filesystem/resource commands and program-launch commands are deferred until real subsystem interfaces and authority contracts exist. They must not be implemented as placeholders. The interpreter must not bypass Capability checks or become a global resource registry.

The execution context and input transport remain evidence-based design decisions. In particular, serial output does not prove that serial input is implemented or safe.
