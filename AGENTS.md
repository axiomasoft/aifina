# AiFina Monorepo — L0 Agent Laws

> **Precedence & Live-Code Law:** (1) Always read `plan/00-ARCHITECTURE-OVERRIDE.md` first — it overrides legacy Dart-server/FFI/sidecar stack rules in older plan cards while preserving 100% of domain/accounting/security specs. (2) **Live Code Wins Over Stale Docs:** if this file, a card spec, or a catalog conflicts with live Rust code at `HEAD`, trust live code and report the discrepancy explicitly in your handoff.

1. **Money & Numbers (0 `double`/`num`/`float`):**
   - Money: `i64` minor units (ISO 4217); on all JSON/JCS/FRB boundaries strictly `{ "minor": "1250050", "currency": "RUB" }` (decimal string, never `double`/`num` or Web `Int64List`).
   - Tax rates: rational `(rate_num, rate_den)` in `aifina-tax` (`rate_nano` allowed for general shares/ratios) + **explicit `RoundingMode` in every rule** (0 hidden defaults).
   - Quantities: primary docs `i128` (`10^11`, decimal string on wire), warehouse `qty_micro` (`i64`, `10^6`, decimal string on wire).
2. **Identifiers & Wire:**
   - Internal & external PKs: **Prefixed ULID** (`org_01J...`, `pty_01J...`, `doc_01J...`, `acc_01J...`, `tax_01J...`, monotonic `TEXT`).
   - External JSON seams (REST, MCP, WS, hashes): strictly RFC 8785 JCS (verified on 440 test vectors; `serde_jcs 0.1` is banned).
3. **Thick Unified Rust Core + Two Ultra-Thin UI Renderers & CQRS:**
   - **100% business logic, server, DB, WASM, tax, Managed Forms 2.0 schemas in Rust** (`crates/aifina-*`, `#![forbid(unsafe_code)]` in domain crates). **0% Dart server** (no `Relic`, no `Serverpod`, no HTTP business sidecar).
   - **Thin Flutter UI (`>=3.50.3 <4.0.0`, Dart `^3.14.0`, no Material or Cupertino UI)** (`apps/aifina-client`): **Native Desktop & Mobile ONLY** (`WidgetsApp.router`, `aifina_ui` wrapping `naked_ui ^1.5.0`, `@themeply/flutter`, Impeller/Skia animations, Managed Forms 2.0 renderer, `AxDataGrid`, isolated WebView slot). **0% business logic, 0% direct SQLite/PG, 0% Flutter Web.**
   - **Thin Vue 3.5 / TypeScript 5.9 Web UI** (`apps/aifina-web`): **Cloud & On-Prem Browser** (lightweight Managed Forms 2.0 renderer over `aifina-api` OpenAPI 3.1, @tanstack/vue-table ^9.2.4 + @tanstack/vue-virtual ^3.13.48, `strict`, `noUncheckedIndexedAccess`, 0 `any`, 0 `number` for money, 0% business logic).
   - **Rust ↔ UI Transport:** `flutter_rust_bridge` v2 (**Native Desktop/Mobile offline ONLY**) + HTTPS/WS to `aifina-api` (**Cloud/On-Prem & `apps/aifina-web`**).
   - All writes go through `CommandBus`; all analytics/reads through `SemanticQuery`. `crates/aifina-ports` has 0 `axum`/`sqlx`/`rusqlite`/`tokio`.
   - External legal/bank actions (`submitSignedContainer`, `pushPaymentOrderDraft`) require `HumanActorProof`; 0 auto-debit methods.
4. **Build & Runtime:**
   - Core/Server/Launcher builds: Cargo workspace (root `Cargo.toml`, `crates/aifina-*`, Rust Edition 2024, `rustc >= 1.99.1`), `aifina-store-sqlite` (`rusqlite` + `sqlite3mc 2.8.0` on SQLite `>= 3.54`), `aifina-store-pg` (`sqlx 0.9` + PG 19 `FORCE RLS`).
   - Web client builds: `apps/aifina-web` (Vite + Vue 3.5 (3.5.44+) + Pinia 4 + Vue Router 5 + TanStack Vue Query v5 + Nuxt UI v4 (`@nuxt/ui ^4.13.1`, no `UTable`) + Tailwind CSS v4 + Themeply (`@themeply/vue`), never `dart2js` or Flutter Web).
   - Never add `serverpod`, `build_runner`, `freezed`, `json_serializable`, `duckdb` (on M1), `serde_jcs 0.1`, or hand-rolled infra >250 LOC without ADR.
5. **Reuse First, Universal Core & Clean Naming:**
   - **Reuse First:** Never hand-roll crypto primitives, CAdES, XSD validators, or XLSX/PDF writers (>250 LOC infra requires ADR). Use `CryptoProvider` (КриптоПро/СКЗИ + `cryptoki >= 0.12.1` + RustCrypto), `libxml2` in `aifina-parser-sandbox`, `rust_xlsxwriter >= 0.105`, `calamine >= 0.39`, `Typst 0.15.1`, `Wasmtime =51.0.1` pending the [LTS transition](plan/decisions/ADR-wasmtime-lts-transition.md).
   - **Universal & Clean Core:** Core modules are 100% jurisdiction-agnostic (`0` country tokens in `crates/aifina-tax`) and **100% product-agnostic (`0` hardcoded external project names/hacks like `flexcrm`, `airesto`, `agelto` inside core crates `aifina-core`/`aifina-ports`/`aifina-api`/`aifina-store-*`/`aifina-ledger`/etc.)**. Core exposes generic, config-driven contracts/ports/hooks only; store tax rules as signed `.atcp` data packs, isolate country WASM/connectors in `packs/<iso>`, and keep external ecosystem integrations strictly in dedicated bridge/package boundaries (`aifina-bridges` / external crates like `billium-rust`) without leaking project names into core.
   - **Clean Acyclic SDK Naming:** 9 Core (`org`, `parties`, `ledger`, `tax`, `stock`, `assets`, `treasury`, `docs`, `analytics`) + 5 Platform (`studio`, `licensing`, `partners`, `bridges`, `migration`).
6. **Verification:**
   - Context slicer: `aifina-ctx` (`crates/aifina-ctx`, replacing `tools/ctx/bin/ctx.dart` in `P1.7`)
   - Repo gate: `tools/bin/aifina-gate.sh`
   - **ZERO MUTATION TESTING:** Never write or run mutation tests (`cargo-mutants`, `rls-mutations`, mutant suites) anywhere in this plan unless explicitly instructed by the owner. The only sanctioned run is the `mutants` job of the on-demand `.github/workflows/deep-checks.yml`, dispatched by the owner or at his request; card gates and `ci.yml` never run mutants.
   - **SCOPED CARD GATE:** On each card, run `cargo fmt --all -- --check`, `cargo clippy -p <touched_crates> --all-targets -- -D warnings`, and `cargo test -p <touched_crates>` ONLY (plus `flutter analyze --fatal-infos --fatal-warnings && flutter test` ONLY if `apps/aifina-client` was touched, or `vue-tsc --noEmit` ONLY if `apps/aifina-web` was touched). Never run full `--workspace` or unrelated crate E2E tests on every card; full workspace check (`--workspace`) runs once at Phase GREEN.
   - **CLEAN DOMAIN NAMING (NO PHASE/ROUND PREFIXES):** Never name files, modules, structs, or tests after plan phases or review rounds (`p27_`, `p31_`, `r2_`, `round2_`). Always use clean, permanent domain names (e.g. `ledger_red_storno_test`, `metadata_gapless_num_test`).
   - **4-LAYER CLEAN/HEXAGONAL & FAST TESTS (Phase 03+):** Follow `plan/specs/v2/09-clean-hexagonal-and-shared-primitives.md` (`domain / ports / application / adapters`, `<= 400–500 LOC` per file, config-driven, reuse existing workspace primitives). Keep 90% of tests in fast domain crates (`< 2s`, no Docker); for PG19 tests share 1 `OnceLock` container per test file and debug single tests via `-- <test_name>`.
7. **Minimal-Change Discipline & Progressive Context (On-Demand Only):**
   - **Reuse before writing:** Check `architecture/generated/ast-facts.json` (`aifina-ctx locate|slice`), `plan/specs/v2/09-clean-hexagonal-and-shared-primitives.md` (§2), `aifina-testkit`, and `aifina-schema-gen` before writing helpers, fixtures, or DDL.
   - **Surgical diffs & zero bloat:** Touch only card-scoped files; no unrelated refactors, no single-use speculative abstractions, prefer `#[expect(..., reason = "...")]` over new `#[allow(...)]`, and verify via `tools/bin/card-gate.sh -p <touched_crates>`.
   - **Stage skills (`.agents/skills/`, invoke explicitly per stage):** `aifina-spec-refiner` (Stage -1), `aifina-rust-executor` (Stage 1), `aifina-pragmatic-reviewer` (Stage 2), `aifina-primitives-curator` (post-merge catalog sync).
