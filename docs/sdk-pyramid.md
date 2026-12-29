# AiFina SDK Pyramid Architecture (`docs/sdk-pyramid.md`)

`aifina` is built on a strict, acyclic 3-layer platform pyramid where dependencies flow strictly upward:

```text
Layer 1: axiomasoft/erp-sdk (universal platform: shared by aifina & airesto, 0% product/country tokens)
  kernel/        core, ports, authz, runtime, schema-gen, libsqlite3-sys, store-pg, store-sqlite,
                 mode-migration, wasm-host, api, client-bridge, oem-runtime, launcher
  platform/      metadata, workflow, studio, org, parties, stock, analytics, olap, render, licensing
  integrations/  edo, banking, integrations, submission, ocr, archive, content-watch, xml-xsd,
                 parser-sandbox, partners, marketplace
  tooling/       ci, ctx, cli, testkit, vopr, chaos, release-gate
        ▲
Layer 2: axiomasoft/aifina-sdk (pure applied ERP SDK: 0 DB/PG/SQLite/Axum/Tokio/product/country deps)
  Existing:      contracts, metadata, domain, forms, workflow, sdk, testing, kit, client
  Target new:    accounting, inventory, documents, treasury, tax-core, reporting, wasm-guest (opt)
        ▲
Layer 3: axiomasoft/aifina (host runtime & product compositions)
  Host runtime:  store-pg, store-sqlite, api, server, render, olap, studio, schema-gen, wasm-host,
                 app-mcp, cloud-mcp, org (pii_vault), docs (archive/ocr), migration, bridges,
                 licensing, partners, reghub, crypto-gost, launcher, client-bridge, oem-uniffi,
                 host-deployer, parser-sandbox, parser-worker, tax-host, xml-xsd, apps/aifina-web
  Configs:       configs/{enterprise,trade,marketplaces,construction,holding,payroll}
  Country packs: packs/{ru,ae} (tax & transport plugins over TaxPackHook / transport registries)
```

## Baseline & Overhaul Direction

- **Start baseline (`origin/main`)**:
  - `erp-sdk`: `96b3dfade4f550abc475748fdf01e7e0c582e63c`
  - `aifina-sdk`: `fc1adb70d93bf3b885bfe82588930d4fafab7ea0`
  - `aifina`: `011f3596000739f30a6fa3241135d65f6f625ee3`
- **Core platform invariants**:
  1. Single ownership: pure domain engines live once in `aifina-sdk-*`; `aifina` crates retain transparent re-exports and thin DB/HTTP/country-pack adapters.
  2. Dual-DB persistence: all domain ports run identically over `aifina-sdk-testing`, encrypted SQLite 3.54 `STRICT` (`SqliteLifecycleHost`), and PostgreSQL 19 with 8-GUC tenant prologue and paired `ENABLE + FORCE ROW LEVEL SECURITY`.
  3. Zero in-memory production stubs: business entities live in real DB tables; in-memory stores exist only inside `aifina-sdk-testing` and unit tests.
  4. Zero-trust, zero-float, zero-panic: `#![forbid(unsafe_code)]`, checked integer/rational money (`Money`, `QtyMicro`, `RationalRate`), fail-closed authz/RLS/FLS/`policy_epoch`/`ModuleEpoch`, TX1/TX2 CAS idempotency.
  5. Dynamic extensibility: metadata bundles compile via `erp-sdk-schema-gen` and `erp-sdk-studio` into Dual-DB DDL and `axioma.ui/v2` schemas; modules extend via `ExtensionPatch` / `OverrideChain` or ship as 0-float `.wasm` plugins (`erp-sdk:plugin@1.0.0`).
  6. Ecosystem reach: AI/MCP tools (`McpToolSpec`), HITL approvals, PII Vault, WORM archive, signing, data import/opening balances, inbound/outbound webhooks, command-palette search, WebSocket intents, and holding consolidation hooks.

## Extraction Blueprint & Cross-Product Parity

- Detailed module-by-module transfer matrix: `packages/aifina-sdk/docs/extraction-matrix.md`.
- `airesto` / `airesto-sdk` compatibility and migration guide: `packages/erp-sdk/docs/airesto-migration.md`.

## Configurations Dogfooding & Replaceability (Раздел 8)

- **SDK-pure configurations** (`0` forbidden internal deps: no `store-pg`, `store-sqlite`, `schema-gen`, `studio`, `wasm-host`, `ledger`, `docs`, `stock`, `tax`, `authz`):
  - `configs/enterprise` (`aifina.config.enterprise`): `sdk_module::enterprise_module()`, pure `aifina-sdk` + `aifina-sdk-contracts` (`legacy_host.rs` lives in `crates/api/tests/enterprise_vertical_dual_db/`).
  - `configs/trade` (`aifina.config.trade`): `sdk_module::trade_module()`, `register_default_costing_strategies()`, pure `DatedTaxRateRule` and `enforce_count_sod` (`aifina-sdk-inventory`).
  - `configs/marketplaces` (`aifina.config.marketplaces`): `sdk_module::marketplaces_module()`, seller cabinets, orders, bitemporal commission tariffs, settlement ledger, payout reconciliation report & print template.
- **SDK-projected configurations** (register `BuiltAifinaModule` descriptors and hooks; pure `ledger`/`assets`/`docs`/`tax` domain imports migrated onto `aifina-sdk`, remaining internal seams kept only for host SQL/XML/authz adapters):
  - `configs/construction` (`aifina.config.construction`): `sdk_module::construction_module()` (dropped `aifina-ledger`, `aifina-tax`; remaining seams: `aifina-bridges`, `aifina-stock`).
  - `configs/holding` (`aifina.config.holding`): `sdk_module::holding_module()` + `HoldingConsolidationHook` (dropped `aifina-assets`, `aifina-docs`, `aifina-ledger`, `aifina-tax`; remaining seams: `aifina-org`, `aifina-stock`).
  - `configs/payroll` (`aifina.config.payroll`): `sdk_module::payroll_module()` (dropped `aifina-ledger`; remaining seams: `aifina-authz`, `aifina-bridges`, `aifina-org`, `aifina-tax`, `aifina-xml-xsd` statutory XML & EFS-1 adapters).
- **Declarative replacement (`CompositionConfig` in `crates/server/src/composition.rs`)**:
  - `disabled_base_modules` (env `AIFINA_DISABLED_BASE_MODULES`): skips built-in modules by exact ID or short alias (e.g. `"enterprise"` → `"aifina.config.enterprise"`), fail-closed if another mounted module has a hard dependency on it (`400 aifina.composition.disabled_dependency_conflict`).
  - `service_overrides` (env `AIFINA_SERVICE_OVERRIDES` / legacy `AIFINA_SDK_OVERRIDES`): overrides DI bindings such as `inventory.costing_strategy`, `treasury.budget_limit_policy`, `domain.print_forms` fail-closed (`400 aifina.composition.unknown_service_override`).
  - `module_priority` (env `AIFINA_MODULE_PRIORITY`): deterministic `(priority, module_id)` load and `ExtensionPatch` ordering.
  - Also supports JSON configuration files via `CompositionConfig::from_file(path)`.

## Dynamic WASM Plugins (Раздел 9)

- **WIT contract**: `contracts/wit/aifina-sdk-plugin-1.0.wit` (`package aifina:sdk@1.0.0;`, zero floats, no FS/net/clock/random).
- **Guest SDK**: `aifina-sdk-wasm-guest` (`crates/wasm-guest` in `aifina-sdk`, `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`) with example plugin `examples/wasm_posting_plugin` (`wasm32-wasip2`).
- **Host bridge**:
  - `crates/wasm-host/src/plugin_bridge.rs` (`WasmPluginInstance`, `PluginCapabilityWhitelist`, strict `wasmparser` 0-float validator → `422 WASM_FLOAT_FORBIDDEN`, fuel/epoch limits → `422 aifina.wasm.fuel_exhausted`, banned WASI imports).
  - `crates/api/src/wasm_bridge.rs` (`WasmPostingHookAdapter`, `WasmCommandHandler`, `WasmEventSubscriber`, `build_wasm_sdk_module`) bound live to `FourBarrierKillSwitchCoordinator` (`403 aifina.wasm.module_revoked` on `SECURITY_REVOKED`).
  - Route: `POST /api/v1/sdk/plugins/wasm` (annotated in `contracts/openapi/aifina-v1.openapi.json`).

## Known Pre-Existing Untouched Issues

The following failures/errors exist in untouched files outside this overhaul and are intentionally left unmasked:
- `aifina-sdk-contracts --test sales_order_contract_test` (`axioma_core` vs `erp_sdk_core`).
- `aifina-api --test dual_mcp_security_and_j4` and `cp_entitlement_cas`.
- `apps/aifina-web/src/shell/shellRecoveryHelp.test.ts` (3/8: `L16B-02`, `L16B-03`, `L16B-04` in untouched `AfPersonaShell.vue`).
- `aifina-store-sqlite --lib` tests: 17 compile errors in 3 untouched files (`adapters/ru_tks/bfo.rs`, `adapters/tax/selected_cash_tests.rs`, `engines/bank/statement/selection_accept_tests.rs`).
- `aifina-ci --lib workspace_boundaries`: `infra_patterns_match_families` asserts `"store-sqlite"` against `"aifina-store-*"` (`graph.rs:171`).
- `aifina-server` bin test clippy (`-A deprecated`): `unfulfilled_lint_expectations` at untouched `crates/server/src/finbridge_config_tests.rs:404`.
- `check-clean-core.sh`: pre-existing untouched `billium`/`flexcrm` hits (`0` hits on all files added or modified by this overhaul).
