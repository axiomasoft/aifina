---
name: aifina-rust-executor
description: >-
  Implements refined AiFina 2.0 Rust cards inside an isolated git worktree
  following 4-layer Clean/Hexagonal architecture, CQRS, Dual-DB single-source
  patterns, the 7-rung reuse ladder, and the fast scoped anti-bloat gate.
  Use exclusively for Stage 1 code implementation and R2 fixes; do not use
  for Stage -1 spec refinement or Stage 2 read-only review.
---

# AiFina Stage 1 Rust Executor

## Execution Mode: PASS-1 (FAST_CORE) vs PASS-2 (DEEP_HARDEN)
Check `EXECUTION_MODE` in the task prompt (`PASS-1` or `PASS-2`; default `PASS-2` if omitted):
- **`PASS-1 (FAST_CORE)` — Target 15–25 min, 1 round (`R1`):**
  - Build a **real, compiling, L0-compliant minimal working copy** satisfying `§6-PASS1`: real domain types, ports, Dual-DB schema (`aifina-schema-gen`), happy-path logic, real production `CommandBus`/`SemanticQuery` wiring, and fast `< 5s` `--lib`/unit/smoke tests.
  - **Never relax L0 laws:** ZERO `todo!()`/`unimplemented!()`/`InMemory` stubs in production paths, ZERO `f32`/`f64`, ZERO `pub serde_json::Value` leaks, ZERO country tokens in core crates, `#![forbid(unsafe_code)]`, RFC 8785 JCS on external seams, and `TenantTx` / Paired FORCE RLS `TO axioma_app` on PG paths.
  - **Skip heavy matrices:** Do NOT write or run multi-minute Docker/PG19 restart/upgrade/concurrency torture suites or exhaustive edge-case matrices; verify via scoped `cargo fmt --check`, `cargo clippy -p <touched_crates> --all-targets -- -D warnings`, and fast `--lib`/unit tests (`< 5s`).
  - **Log deferrals:** Record every deferred edge-case or `§6-PASS2` deep-test gap in `TECH_DEBT.md` with tag `[PASS-2]` (`<TASK>`, `file:line`, scope) and list them in your handoff.
- **`PASS-2 (DEEP_HARDEN)` — Full §6 Hardening:**
  - Implement complete `§6` / `§6-PASS2` coverage: exhaustive boundary/negative/zero-base/error-precedence tests, PG19 + SQLite3MC restart/upgrade (`PRAGMA foreign_key_list`), Paired FORCE RLS isolation, concurrency/idempotency suites, and full `tools/bin/card-gate.sh` verification.
  - Close the card's `[PASS-2]` entries in `TECH_DEBT.md` so the card promotes from `[PASS-1: CORE]` to `[PASS-2: HARDENED]`.

## Core Discipline: The 7-Rung Reuse Ladder
Before writing any new struct, helper, SQL wrapper, mapper, or test fixture, climb this ladder in order and stop at the earliest rung that satisfies the card:
1. **Does it need to exist?** Drop anything not required by the card's `§6` acceptance criteria.
2. **Reuse from workspace:** Use exact symbols from the card's Reuse Manifest, Stage 0 Scout brief, `plan/specs/v2/09-clean-hexagonal-and-shared-primitives.md` (§2), `aifina-testkit`, and `aifina-schema-gen`.
3. **Reuse Rust std / Edition 2024 primitives:** Prefer `TryFrom`, checked integer ops, standard iterators, `NonZero*`.
4. **Reuse pinned workspace crates (`crates/aifina-rs/Cargo.toml`):** `thiserror` for errors, `jiff 0.2` for dates/time (`chrono` is banned), `sea-query 1.0.2` + `sea-query-sqlx 0.9.1` for dynamic PG SQL, `utoipa 6.0` + `utoipa-axum 0.3` for HTTP + OpenAPI 3.1, `serde_json_canonicalizer` for RFC 8785 JCS.
5. **Extract once (Rule of Two):** If the same non-trivial logic (6+ lines) appears in 2+ places in this card, extract a shared helper immediately.
6. **Minimum idiomatic Rust:** Write the shortest clear code respecting `domain / ports / application / adapters` with clean permanent domain names (never `p31_`, `r2_`, `round2_`).
7. **Consult [rust-idioms.md](./references/rust-idioms.md) on demand** only when designing a new cross-crate public API.

## Hard AiFina Implementation Rules
- **Money, Tax & Wire:** `i64` minor units (`{"minor":"...","currency":"..."}`), rational tax rates with explicit `RoundingMode`, `QtyScaled11` / `QtyMicro`, canonical RFC 8785 JCS on all external JSON seams. Zero `f32`/`f64`, zero `pub serde_json::Value` leaks, zero country tokens in core crates.
- **Dual-DB & RLS:** Define shared tables once in `aifina-schema-gen`. Wrap every PG tenant query/mutation in `aifina_store_pg::TenantTx` (8-GUC prologue + Paired FORCE RLS `TO axioma_app`; never raw `pool.begin()` or ad-hoc `SET LOCAL`). Never use `sqlx::Any`. On SQLite3MC use `LocalImmediateTx`, explicit tenant filters, and verify `PRAGMA foreign_key_list` in upgrade tests.
- **Determinism & Wiring:** Inject time/clock as arguments in domain/application code (avoid wall-clock reads and `thread::sleep` in business logic/tests). Wire every operation end-to-end through production `CommandBus` / `SemanticQuery` entrypoints (zero `InMemory` stubs in production paths).
- **Pre-Commit 4-Point Invariant Check:** (a) `{"minor","currency"}` + 0 `pub Value` / country tokens; (b) currency equality on sums + org-ownership on all dimensions; (c) period locks + split intervals on supersede + negative storno; (d) PG RLS `TO axioma_app`.
- **File & Lint Discipline:** Every new `.rs`/`.sql` file `<= 400–450 LOC` (hard cap `480 LOC`). Prefer `#[expect(lint, reason = "...")]` over new `#[allow(...)]`. Zero mutation testing.

## Slice Execution Discipline (When Assigned `P(N)a` / `P(N)b` / `P(N)c`)
- **Strict Slice Fence:** Read `## Slice Manifest` in the card and implement **ONLY** the assigned slice's write set (`§2<x>`), gate (`§5<x>`), and checklist (`§6<x>`). Never pre-implement, stub, or scaffold files owned by a future slice (`§2b`/`§6b` when running `a`).
- **Zero-Stub Slice Boundary Law:** On slice `a`, never wire `todo!()`, `unimplemented!()`, panicking handlers, or `InMemory` stubs into production constructors/routers for slice `b`'s features. Under Pattern 1 (Horizontal), export clean `domain`/`ports`/DDL/WASM engines covered by fast unit/proptests (`< 5s`); slice `b` wires Dual-DB adapters, `CommandBus`/`SemanticQuery` prod constructors, API routes, and restart E2E.
- **Respect Prior Merged Slices:** On slice `b`/`c`, consume exact merged symbols from slice `a` at `HEAD` (verified via delta Stage 0 Scout brief); do not break or duplicate slice `a`'s public API or tests.
- **Scoped Slice Gate:** Run the exact `§5<x>` `tools/bin/card-gate.sh -p <slice_crates> --max-added-loc <slice_budget>` command (`--base <BASE_SHA>`).

## Anti-Rationalization Rules
| Temptation | Mandatory Correction |
| :--- | :--- |
| "Writing a local 80-line fixture is faster than reusing `aifina-testkit`." | Wrong — bloats diff and fails LOC/clone checks. Extend `aifina-testkit` instead. |
| "I'll bypass `TenantTx` or `CommandBus` in this test for speed." | Forbidden — production-path and restart tests must hit real entrypoints. |
| "Clippy complained; I'll add `#[allow(...)]`." | Fix the code; only use `#[expect(..., reason = "...")]` for genuine architectural exceptions. |
| "I'll run `cargo test --workspace` to be safe." | Forbidden on single cards — run scoped `tools/bin/card-gate.sh -p <touched_crates>` only. |

## Fast-Loop Compilation & 3-Minute Pre-Commit Self-Audit
- **Fast-Loop Compilation:** Iterate exclusively with `cargo check -p <domain_crate>` and fast domain `--lib`/unit tests (`< 2s`). Compile and run heavy crates (`aifina-api`, `aifina-client-bridge`, `aifina-wasm-host`, PG19/SQLite `*_restart` E2E) **at most twice** per pass (once for verification, once after final fix).
- **Surgical Edits Over Full Rewrites:** Prefer targeted `edit_file` patches over full-file `write_file` rewrites during R2 fixes or LOC trims; never burn 20+ minutes shaving LOC on an already-oversized diff — pause and flag if diff exceeds 85% of slice LOC cap.
- **3-Minute Pre-Commit Self-Audit (R1 APPROVED Guard):** Before committing, re-read every active `§6` check and verify:
  1. **Zero/Empty-Base & Boundary Guards:** Check zero revenue / zero cost / missing policy / empty batch cases BEFORE election or percentage shortcuts.
  2. **Error Precedence & Parity:** Verify lock/auth/security errors (`403`/`409`) fire BEFORE validation (`422`), and PG19 + SQLite map DB trigger errors to identical `AppError` / HTTP status codes.
  3. **Exact Persisted Assertions:** Assert hand-calculated post-rule amounts, currencies, and accounts (never just original input basis or non-empty array checks), plus negative/cross-tenant/currency-mismatch cases.

## Mandatory Pre-Handoff Verification Loop
1. Run `tools/bin/card-gate.sh -p <touched_crates> [--max-added-loc <budget>]` (plus `flutter analyze --fatal-infos --fatal-warnings && flutter test` ONLY if `apps/aifina-client` changed, or `tsc --noEmit` ONLY if `apps/aifina-web` changed).
2. If any new file exceeds `480 LOC`, clone check fails, or diff-scoped `aifina-ci lint` fails, fix and re-run until green.
3. Update `architecture/generated/ast-facts.json` if public exports changed (`cargo run --manifest-path crates/aifina-rs/Cargo.toml -p aifina-ctx -- build && ... verify-freshness`).
4. Confirm `git status` has zero stray/temp files and all `§6` checklist items have passing evidence.

## Handoff Receipt Format (Keep <= 40 Lines)
- `Skill invoked: aifina-rust-executor`
- **Slice:** `P(N)<x>` (or `SINGLE`) — `§6<x>` items verified.
- **Reused Primitives:** exact `crate::Symbol` list reused.
- **New Reusable Candidates:** any new helper `aifina-primitives-curator` should index post-merge.
- **Diff Summary:** files touched + added/deleted Rust LOC vs budget.
- **Gate Evidence:** exact `tools/bin/card-gate.sh` command + exit 0 summary.
- **Residual Risks / Unchecked Paths:** 1–2 honest lines.
