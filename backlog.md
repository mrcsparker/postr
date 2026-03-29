# Backlog

## Goal

Make `postr` feel like PostgreSQL has Ruby, while staying honest that it is an embedded, untrusted runtime inside the database backend.

## Project stance

This is not a production system with legacy users yet.

- backward compatibility is not a default requirement
- remove cruft when it gets in the way of the right design
- delete partial, awkward, or redundant paths instead of carrying them “just in case”
- prefer one sharp native `LANGUAGE ruby` model over multiple fallback models
- if a feature is incomplete and blocking a cleaner architecture, it is acceptable to redesign or replace it rather than preserve it

Explicit bar:

- no compatibility shims unless there is a current user or a concrete migration need
- no “temporary” path that survives without a clear reason
- no legacy wrapper or API kept alive only because it existed first
- the codebase should optimize for the best end state, not the least disruptive transition

Why:

- Beautiful early-stage systems get better by deleting weak ideas quickly.

## Priority 0

### Code Quality and Maintainability

- [ ] Split or reshape modules that are trending toward kitchen-sink ownership.
- [ ] Prefer small domain types over long pipelines of loosely related helper functions.
- [ ] Replace repeated raw PostgreSQL and Ruby FFI patterns with narrower safe wrappers.
- [ ] Audit `OnceLock`, backend-local state, and pointer invariants explicitly.
- [ ] Add regression tests for the invariants that unsafe code relies on.

### Documentation and API Clarity

- [ ] Fill in any remaining module and public-item docs so the public surface stays self-explanatory.
- [ ] Add `# Errors` and `# Safety` sections anywhere the public API still needs them.
- [ ] Add doc examples where the intended use of the API is easier to show than describe.

### Testing and Error Handling

- [ ] Add validator/runtime consistency regressions whenever a new feature lands.
- [ ] Add regression coverage for every bug found during development.
- [ ] Reduce panic-style control flow outside tests and true internal invariants.
- [ ] Keep error messages specific enough to tell PostgreSQL users what failed and what to change.

## Priority 1

### Runtime and planner hardening

- [ ] Replace the pinned local benchmark artifact with results from a quieter and more stable dedicated host before treating any number as a project baseline.
- [ ] Use the heavy workload suite as the default perf gate for runtime changes, not just the identity benchmark.
- [ ] Audit the embedded runtime for parallel-worker execution before relaxing the current `PARALLEL UNSAFE` contract.

Why:

- The feature set is now broad enough that the next risk is quality drift rather than missing capability.

### Security and deployment hardening

- [ ] Tighten deployment guidance for `postr.extra_load_paths`, `postr.allowed_requires`, `postr.gem_home`, and `postr.allowed_gems`.
- [ ] Decide whether any stronger isolation is realistic; if not, document that as a non-goal instead of implying future sandboxing.

Why:

- The current require policy is a load-surface control, not a security boundary.

## Priority 2

### Release and distribution expansion

- [ ] Expand the release matrix beyond PostgreSQL 17 on Linux.
- [ ] Add more PostgreSQL-version coverage in CI and release packaging.
- [ ] Decide whether published Docker images or packaged-artifact install docs are part of the supported distribution story.
- [ ] Decide whether macOS release artifacts are part of the supported story.

Why:

- The code now has enough shape that distribution quality matters.

## Non-goals unless direction changes

- Pretending `postr` is a trusted or sandboxed language
- Claiming multi-tenant safety without a real isolation model

## Product principle

If a PostgreSQL developer has to think about JSON shims, string casts, or Rust internals while writing Ruby, the design is still too low-level.
