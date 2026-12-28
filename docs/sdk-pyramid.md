# AiFina SDK Pyramid Integration (`docs/sdk-pyramid.md`)

`aifina` consumes the 3-layer Axioma ERP SDK pyramid strictly upward:

1. **Layer 1 (`axiomasoft/erp-sdk` @ `96b3dfade4f550abc475748fdf01e7e0c582e63c`)**:
   - Reorganized into `kernel/` (14 crates), `platform/` (10 crates), `integrations/` (11 crates), and `tooling/` (7 crates) with unchanged package names (0 breaking changes).
   - Pure zero-runtime crates: `erp-sdk-core`, `erp-sdk-ports`, `erp-sdk-authz` (`ZeroTtlVersionedCache` with `u64` `rules_version` + manual `Default`), `erp-sdk-runtime` (`ModuleHost`, `ServiceContainer`, `Modular*Bus`, `UiExtensionRegistry`), `erp-sdk-metadata` (1C metadata + `UiFormDocument` + report/print specs), `erp-sdk-workflow` (acyclic `ApprovalGraph`, `OptionalCapabilityGuard`, `DocumentStatus`, multi-leg `PostingCommitPlan`, scheduler/period-close hooks).
2. **Layer 2 (`axiomasoft/aifina-sdk` @ `fc1adb70d93bf3b885bfe82588930d4fafab7ea0`)**:
   - 9 pure crates (0 DB/PG/SQLite/Axum/Tokio/`aifina` deps): `aifina-sdk-metadata`, `aifina-sdk-domain` (15 typed domain ports), `aifina-sdk-forms` (typed Managed Forms 2.0 + report/print builders), `aifina-sdk-workflow` (`DocumentLifecycleEngine`), `aifina-sdk` (unified facade, `AifinaModuleBuilder`, `AifinaHost`, flagship `procurement_solution` example), `aifina-sdk-testing` (full in-memory 1C sandbox), `aifina-sdk-contracts`, `aifina-sdk-client`, `aifina-sdk-kit`.
3. **Layer 3 (`axiomasoft/aifina`)**:
   - Deduplicated `crates/core`, `crates/ports` (`seat_lease`, `sql_batch`), `crates/authz` (`ZeroTtlSnapshotCache` over `ZeroTtlVersionedCache`), `crates/api/src/wire`, `crates/studio/src/ir_canonical.rs`, and `configs/enterprise/src/contracts.rs` (`ApprovalGraph`, `ApprovalInstance`, `OptionalCapabilityGuard` delegating to `erp-sdk-workflow`).
   - Bridge-boundary adapters: `crates/bridges/src/sdk_adapters.rs` (`FinBridgeBillingAdapter`, `SiblingFederationAdapter`) and `crates/licensing/src/sdk_adapters.rs` (`AxlicQuotaMeteringAdapter`).
   - Host-backed defaults for all 15 1C domain ports: `crates/api/src/sdk_domain_adapters.rs`.
   - First-party 1C vertical module: `configs/enterprise/src/sdk_module.rs` (`aifina.config.enterprise` — `enterprise.project` catalog, `enterprise.price_list` bitemporal info register, `enterprise.order_backlog` accumulation register, `enterprise.sales_order` document, typed Managed Form 2.0 + slot fragment, print template, report, and `ApprovalGraph`).
   - Embedded runtime: `crates/api/src/sdk_host.rs` (`ApiSdkRuntime`) mounted onto `ApiState`, exposing:
     - `GET /api/v1/sdk/modules` (health + DI diagnostics)
     - `GET /api/v1/sdk/metadata` (merged 1C metadata, typed forms, reports, print templates, approval routes)
     - `GET /api/v1/sdk/ui/navigation` (fail-closed authorized navigation)
     - `GET /api/v1/sdk/ui/slots/{slot_id}` (fail-closed epoch-fenced UI contributions)
     - Dynamic `POST /api/v1/metadata/commands/{key}` & `GET /api/v1/metadata/views/{key}` dispatch behind all 9 HTTP barriers
     - Additive command-palette search merge in `POST /api/v1/ui/command-palette/search` (v1) preserving exact `apps/aifina-web` wire contracts
     - `AIFINA_SDK_OVERRIDES` config-driven DI overrides in `crates/server/src/composition.rs`.
   - Checked money hygiene replacing `saturating_add`/`saturating_sub` on monetary and credit minor units across `treasury`, `ledger`, `store-sqlite`, `store-pg`, and `api`.

For `airesto` compatibility and the symmetric `airesto-sdk` migration blueprint, see `packages/erp-sdk/docs/airesto-migration.md`.
