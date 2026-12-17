# Security Policy

Ferrum is an experimental Kernel under active development. It is not a production security boundary and must not be used to protect sensitive workloads.

## Reporting a vulnerability

Do not publish details of an unpatched vulnerability in a public issue. Use GitHub's private vulnerability reporting feature for this repository when available. If that feature is unavailable, contact the repository owner privately through GitHub.

Please include affected revisions, impact, prerequisites, and a minimal safe reproduction where possible. Do not include private data or unrelated system information.

## Security-sensitive changes

Changes involving privilege transitions, memory safety, capability authority, resource reclamation, interrupt handling, or isolation require explicit review and tests tied to the relevant architecture contract.
