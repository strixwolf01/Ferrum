# Contributing to Ferrum

## Scope and terminology

This repository contains the implementation of Ferrum Kernel. It is not a claim that a complete operating system is available. Architecture decisions and normative contracts are maintained in this repository under [Documentation/architecture/](Documentation/architecture/README.md).

## Branch policy

- `main` is the stable baseline and must remain untouched unless the owner explicitly authorizes a change there.
- All active, authorized development takes place directly on `dev`.
- Do not create a separate work branch or pull request unless explicitly requested or required to contain an exceptional risk.
- Do not force-push shared branches or rewrite existing history.
- Changes to frozen architecture contracts require explicit design review and owner approval before implementation changes.

## Licensing and provenance

- Ferrum Kernel is licensed under `GPL-2.0-or-later`; see the repository-root `LICENSE` file.
- New Kernel source files must carry `SPDX-License-Identifier: GPL-2.0-or-later`.
- By submitting a contribution for inclusion in this repository, you agree that your contribution is distributed under `GPL-2.0-or-later`.
- Only submit material you have the right to contribute. Identify the origin and license of any third-party code or assets; do not copy code from another project without checking its license and recording its provenance.
- This Kernel license does not impose a blanket license on independent Userspace applications distributed as separate works; see [the licensing policy](Documentation/admin-guide/licensing.md).

## Engineering expectations

- Keep changes within the active work package.
- Add focused tests for state transitions, error paths, and invariants.
- Keep unsafe Rust blocks small and document their safety requirements.
- Do not add dependencies without a concrete need and review.
- Keep documentation close to the subsystem it describes.
- Never claim a build, test, or hardware result that has not actually been run.

## Before committing on `dev`

Run:

```sh
bash scripts/test.sh
bash scripts/build-kernel.sh
python3 scripts/verify-qemu-runtime.py
```

Include the commands executed, their results, relevant invariant identifiers, and known limitations in the commit or review record.
