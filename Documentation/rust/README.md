# Rust in Ferrum

Ferrum is Rust-first. Assembly is reserved for machine boundaries and C is permitted only where justified by a concrete integration requirement.

Unsafe Rust must be localized, documented, and reviewed. Keep the Kernel no_std and avoid dependencies without a concrete need.
