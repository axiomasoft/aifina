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

## Mandatory Procedure (Execute in Order)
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
| "The card naturally needs 5k+ LOC." | Split into atomic cards or extract shared primitives into `aifina-core` / `aifina-testkit` first. |
| "Edge cases can be decided during coding." | Stage 1 runs autonomously. Resolve rounding, nullability, RLS, and error-code ambiguities now. |

## Required Output Structure
Start with `Skill invoked: aifina-spec-refiner`, followed by:
1. `Scope & Affected Crates` (with verified `BASE_SHA`)
2. `Reuse Manifest (Mandatory)`
3. `4-Layer & Dual-DB / RLS Delta`
4. `File Plan & LOC Budget` (`--max-added-loc`)
5. `§6 Shared Verification Checklist & Exact Gate Command`
