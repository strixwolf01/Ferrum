# ADR-40 — Layered Driver Trust and Kernel-mode Admission

**Status:** Accepted by owner.  
**Scope:** Trust evaluation for driver packages and admission of Kernel-mode Drivers.  
**Related:** ADR-04, ADR-26, ADR-32, ADR-34, ADR-35; AC-06, AC-07, proposed AC-11/AC-12.

## Decision

Ferrum uses a layered trust model. Package provenance/integrity, platform boot trust, policy authorization to execute a driver, and the exceptional admission of Kernel-mode code are separate decisions. No single signature, package-manager result, or Userspace approval is sufficient to establish all of them.

### 1. Package provenance and integrity

Driver packages must carry verifiable provenance and integrity metadata under a system trust policy. Signature verification may be performed by a trusted Userspace installation/update component, but the result is evidence supplied to the Kernel's admission path, not an unconditional grant of execution authority. Trust in a signer does not establish that every driver signed by that signer is safe.

The trust policy must support signer/key revocation and package/version identity. Exact formats, algorithms, repository policy, update protocol, and offline behavior remain open to a dedicated package/update contract.

### 2. Boot trust

Where platform Secure Boot or an equivalent verified boot facility is available and enabled, Ferrum should preserve and consume its authenticated boot state as an input to system trust policy. Secure Boot is not a mandatory hardware prerequisite for the Kernel's architecture, and its presence alone does not establish driver safety.

The platform/boot contract must distinguish verified, unverified, unavailable, and invalid/failed trust states. The system must not silently treat unavailable verification as verified. Exact root-of-trust, key enrollment, measurement, recovery, and supported-platform policy remain open.

### 3. Driver execution authorization

A valid package is eligible for policy evaluation, not automatically authorized to execute. The system's security policy determines whether a specific package/version may be launched in a particular execution mode. Device Management may coordinate selection and launch but cannot independently override Kernel admission checks.

### 4. Kernel-mode admission

User-mode remains the default under ADR-34. Kernel-mode execution is an exception and requires both:
- a documented technical case demonstrating why a user-mode driver using existing Kernel interfaces/grants is unsuitable; and
- explicit approval by the system's designated Kernel security/architecture admission authority under a recorded policy.

The review must assess the smallest privileged code surface, memory-safety/unsafe exposure, audit and maintenance evidence, failure containment, recovery and revocation, resource/Capability scope, and a measurable hardware/performance constraint. A valid package signature is necessary evidence of provenance where the trust policy requires it, but is never sufficient for Kernel-mode admission.

The Kernel enforces the resulting admission policy at load/activation boundaries. Device Management, the Service Supervisor, a package signer, and a driver author cannot grant themselves Kernel-mode admission.

## Revocation and failure

Package/signer trust revocation prevents future admission according to policy. It does not by itself prove that an already-running driver has stopped or that its hardware grants are safe to release. Active instances must follow ADR-36/37 and AC-12: close authority, withdraw access paths, establish resource-specific quiescence, or retain/quarantine uncertain resources.

A system without verified boot may still boot and operate under an explicitly weaker trust state, but must not claim verified boot assurance. The exact reduced-function policy is intentionally left to platform/security policy rather than making Secure Boot a universal boot requirement.

## Rationale

The layers prevent common category errors: signed does not mean safe; installed does not mean authorized; authorized user-mode execution does not imply Kernel-mode admission; and revoking a package does not quiesce hardware. This preserves ADR-34's user-mode default without prematurely choosing a package format or Secure Boot implementation.

## Rejected alternatives

- Signature-only trust: rejected because provenance is not a safety or privilege decision.
- Package-manager-only authority: rejected because Userspace installation policy cannot replace Kernel admission enforcement.
- Mandatory Secure Boot: rejected because it would make one platform trust facility a universal hardware prerequisite.
- Automatic Kernel-mode admission for signed packages: rejected because it collapses package trust and privileged-code admission.
