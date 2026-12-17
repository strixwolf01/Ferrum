# Contributing to Ferrum

## Scope and terminology

This repository contains the implementation of Ferrum Kernel. It is not a claim that a complete operating system is available. Architecture decisions and normative contracts are maintained in [Ferrum-Project/Init-DR](https://github.com/Ferrum-Project/Init-DR).

## Branch policy

- `main` is the stable baseline.
- All active development takes place on `dev` or a short-lived topic branch based on `dev`.
- Work packages should be submitted as focused pull requests targeting `dev`.
- Do not force-push shared branches or rewrite the stable baseline.
- Changes to frozen architecture contracts require a design review before implementation changes.

## Engineering expectations

- Keep changes within the active work package.
- Add focused tests for state transitions, error paths, and invariants.
- Keep unsafe Rust blocks small and document their safety requirements.
- Do not add dependencies without a concrete need and review.
- Keep documentation close to the subsystem it describes.
- Never claim a build, test, or hardware result that has not actually been run.

## Before opening a pull request

Run:

```sh
bash scripts/test.sh
bash scripts/build-kernel.sh
```

Include the commands executed, their results, relevant invariant identifiers, and known limitations in the pull request description.
