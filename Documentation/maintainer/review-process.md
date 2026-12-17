# Review Process

Every work package is a reviewable unit.

A review should establish:
- scope and dependency alignment with the implementation plan;
- affected architecture contract identifiers;
- correctness of authority, lifecycle, and reclamation behavior;
- tests for positive, negative, race, exhaustion, and failure paths where applicable;
- reproducible commands and actual results;
- explicit deferred work and known limitations.

Changes to frozen semantics require a design change proposal before code changes. A successful CI run is necessary evidence for the checks it executes, not proof of untested behavior or hardware correctness.
