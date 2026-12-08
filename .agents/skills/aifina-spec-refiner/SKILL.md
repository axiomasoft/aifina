---
name: aifina-spec-refiner
description: >-
  Refines raw AiFina 2.0 task cards during Stage -1 before coding begins.
  Produces a verified Reuse Manifest from architecture/generated/ast-facts.json
  and plan/specs/v2/09-clean-hexagonal-and-shared-primitives.md, a 4-layer
  Clean/Hexagonal and Dual-DB delta plan, a hard Rust LOC budget, and numbered
  section-6 acceptance checks. Use exclusively for Stage -1 spec refinement;
  do not use for Stage 1 code implementation or Stage 2 read-only review.
---

# AiFina Stage -1 Deep Card Detailing Refiner

## Objective
Eliminate ambiguity and code bloat **before** `Stage 1 Executor` writes a line of Rust. Every refined card must be implementable within 20–35 minutes and reach `R1 APPROVED`.

## PASS-1 Fast-Refinement Option (`P4.3+`)
- When `EXECUTION_MODE=PASS-1`, run a compact 5–10 min refinement targeting a 15–25 min `R1` `FAST_CORE` implementation.
- Emit a compact **Reuse Manifest** (key workspace `crate::Symbol` / `aifina-schema-gen` / `aifina-testkit` hooks + "Do NOT Re-Implement") and minimal file plan (`<= 480 LOC`/file).
- Emit minimal **`§6-PASS1` (Core Checks)**: real types, ports, Dual-DB DDL, happy-path logic, prod wiring, L0 laws, and fast `< 5s` `--lib`/unit smoke tests (`0` stubs, `0` Docker).
- Park deep edge-cases, PG19/SQLite restart/upgrade/RLS/concurrency suites, and torture tests in **`§6-PASS2` (Deferred Hardening)** for `PASS-2` (`TECH_DEBT.md` `[PASS-2]`).

## Mandatory Procedure (Execute in Order)
0. **Classify `SINGLE` vs `SLICE (a, b[, c])` (P4.2+):** Check if the card exceeds `<= 3,500` total LOC (`<= 2,200` Rust LOC), bundles `>= 3` subsystems, mixes heavy pure domain/WASM with Dual-DB/API/restart E2E, or spans Rust core + Thin Flutter/React UI.
   - If `SINGLE`: proceed with unified `§2`, `§5`, `§6` (`--max-added-loc <= 2200`).
   - If `SLICE`: keep ONE card `.md` file on disk, pick the exact pattern (`Pattern 1: Horizontal`, `Pattern 2: Vertical`, or `Pattern 3: UI/Platform`), and emit a machine-readable `## Slice Manifest` table (`Slice | Pattern | Executor | Reviewer | Max Added Rust LOC | Scope | Gate Cmd`) with `1,000–2,200` Rust LOC per slice.
   - Partition `§2`, `§5`, and `§6` into `§2a/§2b[/§2c]`, `§5a/§5b[/§5c]`, and numbered `§6a` (`6a.1..6a.N`) / `§6b` (`6b.1..6b.M`) [/ `§6c`] such that `union(§6a, §6b[, §6c]) == §6`, every slice compiles/merges green with **zero production stubs**, and slice `a` explicitly lists deferred `b`/`c` items as `DEFERRED_TO_SLICE(b|c)`.
1. **Verify Ground Truth at `HEAD`:** Read `plan/00-ARCHITECTURE-OVERRIDE.md`, the raw card, `architecture/generated/ast-facts.json` (via `aifina-ctx locate|slice`), and `plan/specs/v2/09-clean-hexagonal-and-shared-primitives.md` (§2). For version-sensitive crates (`sqlx 0.9`, `sea-query 1.0.2`, `axum 0.8.9`, `utoipa 6.0`, `wasmtime =51.0.1`, `typst 0.15.1`, `jiff 0.2`), verify exact live signatures via `docs-rs-mcp` or `crates/aifina-rs/Cargo.lock` so Stage 1 never guesses.
2. **Compile the Mandatory Reuse Manifest:** List exact existing workspace symbols Stage 1 MUST reuse (`crate::path::Symbol` — why), shared fixtures in `aifina-testkit`, and an explicit "Do NOT Re-Implement" list (never duplicate `Money`, `PrefixedUlid`, `TenantTx`, `LocalImmediateTx`, `TemporalRepository`, or `TestPg19`).
3. **Define the 4-Layer & Dual-DB Delta (if persistence is touched):** Map exact owners across `domain / ports / application / adapters`:
   - Shared DDL: `aifina-schema-gen` (`TableSpec`, `MutabilityPolicy`, `DualDbDdlCompiler`).
   - PG 19 (`aifina-store-pg`): `TenantTx` (8-GUC prologue), Paired FORCE RLS `TO axioma_app`, `sea-query` / `sql/**/*.sql`.
   - SQLite3MC (`aifina-store-sqlite`): `LocalImmediateTx`, `PRAGMA foreign_key_list` upgrade verification, explicit tenant/org filter.
4. **Lock File Plan & Hard LOC Budget:** List exact files to modify/create (every new `.rs`/`.sql` file `<= 400–450 LOC`, absolute cap `480 LOC`, zero phase/round prefixes like `p31_`/`r2_`) and set `--max-added-loc` (typical card `600–1400` added Rust LOC; split if genuinely `> 2200`).
5. **Lock Numbered `§6 Shared Verification Checklist` & Gate Command:** Map each invariant (integer `Money` + `RoundingMode`, RFC 8785 JCS, RLS `TO axioma_app`, Dual-DB parity, prod-path restart test, zero `InMemory` stubs) to a numbered item and exact `tools/bin/card-gate.sh -p <crates> --max-added-loc <N>` command.

## Anti-Rationalization Rules
| Excuse | Required Action |
| :--- | :--- |
| "Stage 1 will find existing helpers on its own." | False — agents duplicate helpers under context pressure. Put exact `crate::path` entries in the Reuse Manifest. |
| "The card naturally needs 5k+ LOC." | Emit a `## Slice Manifest` (Pattern 1/2/3) with per-slice `§2a/§2b`, `§5a/§5b`, `§6a/§6b` budgets (`1,000–2,200` Rust LOC each) inside the same card file. |
| "Edge cases can be decided during coding." | Stage 1 runs autonomously. Resolve rounding, nullability, RLS, and error-code ambiguities now. |

## Required Output Structure
Start with `Skill invoked: aifina-spec-refiner`, followed by:
0. `Slice Classification & ## Slice Manifest` (if `SLICE`)
1. `Scope & Affected Crates` (with verified `BASE_SHA`)
2. `Reuse Manifest (Mandatory)`
3. `4-Layer & Dual-DB / RLS Delta`
4. `File Plan & LOC Budget` (`--max-added-loc`, partitioned into `a/b[/c]` when `SLICE`)
5. `§6 Shared Verification Checklist & Exact Gate Command` (partitioned into `a/b[/c]` when `SLICE`)
