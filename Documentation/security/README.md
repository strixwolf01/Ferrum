# Security

Ferrum's first-slice security model is based on explicit authority, validated effect commits, isolated execution domains, and conservative resource reclamation.

- Handle is a local reference, not authority.
- Capability carries authority and is validated at sensitive effects.
- Unknown reclamation state is preserved or quarantined, never guessed free.
- User pointers are untrusted and require fault-contained access paths.

See the normative [architecture contracts](../architecture/docs/CONTRACTS/README.md) and the repository [security reporting policy](../../SECURITY.md).
