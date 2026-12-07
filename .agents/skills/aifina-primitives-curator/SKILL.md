---
name: aifina-primitives-curator
description: >-
  Reconciles the live reusable primitives catalog in
  plan/specs/v2/09-clean-hexagonal-and-shared-primitives.md (section 2)
  against architecture/generated/ast-facts.json and recent merged cards so
  Stage -1 and Stage 1 always see accurate workspace primitives without drift
  or bloat. Use post-merge or during Stage -1 housekeeping; do not use during
  Stage 1 feature coding or Stage 2 review.
---

# AiFina Living Primitives Catalog Curator

## Objective
Keep `plan/specs/v2/09-clean-hexagonal-and-shared-primitives.md` (§2) **100% synchronized with `HEAD`**, concise, and high-signal so agents reuse workspace primitives instead of re-inventing them.

## Procedure
1. **Reconcile Against `architecture/generated/ast-facts.json` (Zero Drift):** Verify every `crate::path::Symbol` in `plan/specs/v2/09-clean-hexagonal-and-shared-primitives.md` (§2) against `architecture/generated/ast-facts.json` (refresh first if stale via `cargo run --manifest-path crates/aifina-rs/Cargo.toml -p aifina-ctx -- verify-freshness`). Immediately prune renamed, privatized, or deleted symbols and update moved module paths.
2. **Harvest New High-Reuse Primitives:** Inspect `New Reusable Candidates` from recent card handoffs and high-fan-in exports (`>= 2` consuming crates or new shared fixtures in `aifina-testkit`, `aifina-core`, `aifina-ports`, `aifina-schema-gen`, `aifina-store-pg`, `aifina-store-sqlite`).
3. **Enforce Strict Signal-to-Noise Budget:** Never add single-module internal helpers, prose tutorials, or multi-line code dumps. Keep each entry to **1 compact table row** (`Назначение | Путь на HEAD | Контракт для потребителя`) and update the verified commit SHA in line 3.

## Exit Verification
- Confirm every `crate::Symbol` listed in §2 resolves cleanly at `HEAD` (`architecture/generated/ast-facts.json`).
- Output `Skill invoked: aifina-primitives-curator` followed by `Added / Updated / Pruned / Verified SHA`.
