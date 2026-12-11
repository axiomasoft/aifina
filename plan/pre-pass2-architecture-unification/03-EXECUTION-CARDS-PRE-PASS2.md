# Pre-PASS-2 Architecture Unification & ERP SDK v2 — Master Execution Cards

> **Status:** Execution-Ready Master Plan (Pre-PASS-2 Structural & Architectural Hardening — Zero PASS-2 Feature Logic, Zero Portal Implementation)  
> **Repositories:**
> - **AiFina Core:** `/home/vostrikov/projects/aifina` (flattened Rust workspace at root `Cargo.toml`, `crates/aifina-*`, `configs/*`, `packs/*`)
> - **ERP SDK v2:** `/home/vostrikov/projects/packages/erp-sdk` (target Layer 0 `axioma-*` Rust workspace + Thin UI renderer kits)
> **Sources Synthesized:** Deep Research Reports `01-localization-and-atcp.md`, `02-cloud-desktop-sync.md`, `03-pre-pass2-blindspots-audit.md`, Pre-PASS-2 Design Docs `00..02`, and `erp-sdk/docs/REFACTORING-PLAN-V2.md`.

---

## 1. Normative L0 Laws & Cross-Report Reconciliations

All 18 cards strictly obey `AGENTS.md` L0 laws and lock these 5 cross-report reconciliations before any coding starts:

1. **Identifiers (L0 Law #2 vs Report 03):** Keep **Prefixed ULID** (`org_01J...`, `pty_01J...`, `doc_01J...`, monotonic timestamp-ordered `TEXT`) as the universal entity PK across all domain & sync tables (already provides B-tree insert locality without violating L0 Law #2). Reserve cryptographic random `UUIDv4` / 256-bit CSPRNG values strictly for secret tokens, nonces, and `cas_salt`.
2. **Money, FX & Rounding (L0 Law #1 + Report 03):**
   - **Compute:** `i128` checked intermediate arithmetic (`price * qty * fx_rate * tax_rate`) until explicit document/currency `RoundingMode` (0 hidden defaults, `#![deny(clippy::float_arithmetic)]`).
   - **Storage:** Native ISO 4217 currency minor units in `i64` (`INTEGER` in SQLite3MC `STRICT`: 0 dec `JPY`, 2 dec `RUB`/`AED`/`KZT`/`BYN`, 3 dec `BHD`/`KWD`); PG uses `NUMERIC(28,8)` + `CHAR(3)` where needed; `FxRate` uses `NUMERIC(20,10)` (PG) / canonical decimal `TEXT` (SQLite3MC, preserving unrounded 6-dec CBUAE rates).
   - **Wire (REST / OpenAPI 3.1 / WS / FRB / React 19):** Strictly canonical decimal strings (`{"minor":"1250050","currency":"RUB"}`, `"3.672500"`). Zero JS `Number` / `f64` on wire.
3. **PG 19.0 & Domestic DB Reality (Report 01 vs Report 03):** `UPDATE/DELETE ... FOR PORTION OF` **did not ship in PG 19.0**, and RU enterprise/gov DBs (`Postgres Pro 18` / `Tantor 18`) require **`Pg18Compat`**. Bitemporal pinning uses `PRIMARY KEY (... valid_period WITHOUT OVERLAPS)` / `btree_gist` `EXCLUDE USING gist` with explicit transactional slice splitting (zero `FOR PORTION OF`), plus symmetric `BEFORE INSERT`/`BEFORE UPDATE` overlap triggers on SQLite3MC `STRICT`. PG 19 features (`ON CONFLICT ... DO SELECT`, `WAIT FOR LSN`) stay optional behind `Pg18Compat` fallbacks.
4. **Wasmtime, ATCP v2 & TUF Security (Reports 01 & 03):**
   - Pin `Wasmtime =51.0.1` (`cranelift_nan_canonicalization(true)`, `consume_fuel(true)`, `wasm_relaxed_simd(false)`, `memory_init_cow(false)`, `Pooling` + `InstancePre` + `release_idle_pool_memory()`).
   - Ban direct `wasmtime-wasi-http` in plugins; transport plugins use narrow WIT `aifina:transport@2.0.0` (`http-proxy` with `network_allowlist` + `crypto-signer` with opaque `key_handle`).
   - Distribute only portable TUF-signed `.wasm` (never `.cwasm`); precompile locally to `.cwasm` guarded by a local HMAC tag before `deserialize_file`.
   - Upgrade `tough >= 0.24.1` (delegated-role signature uniqueness CVE fix + duplicate key-uniqueness guard) and prepare `rustls-platform-verifier` for OS/sovereign Root CAs.
5. **Scope, Clean Core & Gate Discipline:**
   - **Zero Portal implementation** (expose clean contracts/seams only) and **zero PASS-2 feature bloat** (no full AE/KZ/BY pack logic, no 10k-seed VOPR campaign, no React/Flutter sync UIs).
   - **Zero external product names** (`flexcrm`, `airesto`, `agelto`, `billium`) or country tokens inside core/SDK crates (`tools/bin/check-clean-core.sh`).
   - **Scoped Card Gate Only:** `cargo fmt --all -- --check`, `cargo clippy -p <crates> --all-targets -- -D warnings`, `cargo test -p <crates> --lib` (NO Docker PG19 E2E, NO `--workspace` per card, NO mutation testing, NO GitHub Actions CI runs).

---

## 2. Locked Design Decisions (Superseding Prior `MP-1..MP-4` Placeholders)

All four prior Gemini Deep Research merge-points are **resolved and frozen** by Reports `01`, `02`, and `03`:

| Former Gate | Locked Architecture Decision (Frozen Before Coding) | Enforcing Cards |
|---|---|---|
| **`MP-1` (EDO & Signing)** | `EdoOperatorPlugin`, `ReceiptCutoffPolicy`, `DocumentSigningPort`, `MandateVerifierPort`, plus `SigningIntentEnvelope` (120s TTL, server Ed25519 sig, WYSIWYS native confirmation via Browser Native Messaging / `127.0.0.1` fallback — never `navigator.permissions.query('local-network-access')`), server-side `CAdES-BES` → `CAdES-X Long Type 1` upgrade seam, and 3-driver Host Crypto/TLS Bridge (`PKCS#11`, `GOST TLS Proxy`, `Local WS Relay`) under `OsSandboxRunner`. | `P0.2`, `U2.1`, `E2.1` |
| **`MP-2` (Banking & Acquiring)** | Polymorphic `BankAccountRef` (`RU_BIK_ACC`, `IBAN_ISO13616`, `SWIFT_CORR`), compile-time **Money Execution Ban** (`0` auto-debit methods on `BankProviderPlugin`), mandatory `HumanActorProof` + `enforce_draft_only_payload_guard`, BEC `PayeePreflightPort`, `OAuthRefreshFencingCoordinator`, 5-level `StatementDedup`, integer subset-sum acquiring matcher. | `P0.3`, `U2.2`, `E3.1` |
| **`MP-3` (Shared-Venue Fabric & Sync)** | `urn:axioma:fact:*@v1` JCS fact bus over `sys_outbox`, `SiblingAdmission` (60s single-use JTI + live `staff_epoch`), Hybrid Dual-Zone Sync seams (`SyncClass` A/B/C/D on all tables, late-locked `sync_tenant_seq`, `sync_base_shadow` rebase, `_unknown_fields` N-2 Expand-Contract, `HMAC-SHA256(tenant_cas_salt, bytes)` Leak-Free CAS, 3-Tier HR PII Vault `dek_version`/`pii_bidx`). | `P0.2`, `P0.3`, `U2.3`, `E3.1` |
| **`MP-4` (`.atcp` v2 & WIT ABI)** | Signed content-addressed `atcp/2.0` manifest + CAS blobs + 64-chunk dictionaries; Layer 1 native engines (`AccountDeterminationMatrix`, Zero-Float CEL `PostingRuleEngine`, `TaxGridAggregator`, `ComplianceWorkflowFSM`, isolated `Typst World` pool); Layer 2 `no_std` `calc.wasm` on `aifina:localization@2.0.0` `evaluate-batch` (OpenFisca `policy_snapshot_json`, 0 hardcoded rates); Layer 3 `transport_*.wasm` on `aifina:transport@2.0.0`. | `P0.4`, `U3.1..U3.4` |

---

## 3. Portal-Ready Contract Matrix (Zero Core Refactoring When Portal Arrives)

| Future AiFina Portal Capability | Seam Frozen in Pre-PASS-2 (Core / ERP SDK) | Cards |
|---|---|---|
| **1. Licensing, Entitlements & Instant Revocation** | `EntitlementPort` + `OperationClassifier` SPI, 3-plane `.axlic` open string `delivery_channel`, 4-layer clock-rollback `sync_license_hwm` (`Ed25519` + dual HWM + `boot_uptime` + `sticky_expired`), `staff_epoch` / `policy_epoch` token validation, signed `403 DEVICE_REVOKED_WIPE` crypto-shredding contract. | `P0.2`, `P0.3`, `P0.4`, `E1.1`, `E3.1` |
| **2. Signed `.atcp` v2 Cloud Pack & Delta Delivery** | `AtcpV2Manifest` (`schema_version = "atcp/2.0"`, `pack_sha256`, `effective_period`, `retroactive_amendment_of`, `network_allowlist`, `slot_required`), CAS blob/64-chunk dictionary store, `tough >= 0.24.1` 4-role TUF + offline attestation cache + 4-barrier kill-switch, bitemporal `reg_period_pack_pins` + immutable `pinned_pack_sha256` provenance. | `P0.2`, `P0.3`, `P0.4`, `U3.1`, `U3.4` |
| **3. Hybrid Cloud ↔ Desktop Sync Primitives** | `SyncClass` (A/B/C/D) table tags in `aifina-schema-gen`, `AxiomaSyncSchema` PG/SQLite baseline tables (`sync_tenant_seq`, `sync_devices`, `sync_command_inbox`, `sync_changelog`, `sync_conflicts`, `sync_snapshots`, `sync_merkle_anchors`, `sync_state`, `sync_command_outbox`, `sync_base_shadow`), `SyncPokeEvent` empty WS poke contract, `SchemaEpoch` N-2 handshake + `_unknown_fields`, Leak-Free `HMAC` CAS. | `P0.2`, `P0.3`, `P0.4`, `E1.1`, `E2.1` |
| **4. Device, Tenant, Multi-Org & Residency Identity** | `TenantId`/`OrgId`/`RefDirection`/`ExtIdentityLink`, `party_identifiers` + `tax_group_memberships` (no `UNIQUE(tax_id)`), `sync_devices` (`device_id`, `device_short_prefix`, `device_pubkey_ed25519`), `tenant_genesis_id` split-brain guard, `SiblingAdmission` (`X-Axioma-Sibling-Token`, 60s JTI), Multi-Cell Data Residency Pod metadata (`region_pod`, `entity_timezone`). | `P0.2`, `P0.3`, `U2.3`, `E1.1`, `E3.1` |

---

## 4. Master Execution Dependency DAG (`AiFina Core` → `ERP SDK v2`)

```mermaid
flowchart TB
    subgraph WP0["Wave P0: Contract Freeze & Blindspot Seams (AiFina Core)"]
        P01["P0.1 [Neon High]<br/>Core Money/FX, search_norm,<br/>Redacted&lt;T&gt;, ProblemCatalog"]
        P02["P0.2 [Neon High]<br/>DualDbSqlTx, SanitizedDbError,<br/>Signing & Portal-Ready Ports"]
        P03["P0.3 [Neon High]<br/>SchemaModule, SyncClass/sync_*,<br/>Multi-Country, Bitemporal, CAS"]
        P04["P0.4 [Neon High]<br/>Wasmtime/WIT v2, tough 0.24.1,<br/>OpenApiRouter, SPI & Kernel Split"]
        P01 --> P02
        P02 --> P03
        P02 --> P04
    end

    subgraph WU1["Wave U1: Core & Vertical Re-Homing (Parallel — AiFina Core)"]
        U11["U1.1 [Hydrogen Medium]<br/>Re-home Core Accounting &<br/>Treasury SQL Modules"]
        U12["U1.2 [Hydrogen Medium]<br/>Re-home Vertical & Payroll<br/>Coordinators + VAT Repos"]
        P03 --> U11
        P03 --> U12
    end

    subgraph WU2["Wave U2: Universal Platform Connectivity (4 Parallel — AiFina Core)"]
        U21["U2.1 [Neon High]<br/>axioma-edo + packs/ru/<br/>transport-{edo,skzi}"]
        U22["U2.2 [Neon High]<br/>axioma-banking + packs/ru/<br/>transport-bank"]
        U23["U2.3 [Neon High]<br/>axioma-integrations + Fact Bus<br/>+ Slim aifina-bridges"]
        U24["U2.4 [Hydrogen Medium]<br/>axioma-{archive,ocr,content-watch,<br/>submission} + transport-gov"]
        P03 & P04 --> U21
        P03 & U11 --> U22
        P03 & U12 --> U23
        P03 --> U24
    end

    subgraph WU3["Wave U3: ATCP v2 Declarative Engine & packs/ru WASM (AiFina Core)"]
        U31["U3.1 [Neon High]<br/>Layer-1 Declarative Engines<br/>(OBYC, CEL, TaxGrid, Typst, Time-Travel)"]
        U32["U3.2 [Hydrogen Medium]<br/>RU VAT & USN/Regimes<br/>to packs/ru/{wasm,atcp}"]
        U33["U3.3 [Hydrogen Medium]<br/>RU XML Compilers & 58n/BIC<br/>to packs/ru/{wasm,atcp}"]
        U34["U3.4 [Hydrogen Medium]<br/>Offline packs/ru/pack-builder<br/>& aifina-cli pack build"]
        P03 & P04 --> U31
        U12 & U31 --> U32
        U21 & U22 & U31 --> U33
        U24 & U32 & U33 --> U34
    end

    subgraph WU4["Wave U4: Dependency Inversion Cutover (AiFina Core)"]
        U41["U4.1 [Neon High]<br/>Sever Core->Pack Deps, Wire<br/>Composition Root, Delete Monolith"]
        U42["U4.2 [Hydrogen Medium]<br/>Clean Core CI Gate, Zero-PII Test,<br/>ast-facts & Catalog Sync"]
        U21 & U22 & U23 & U24 & U32 & U33 & U34 --> U41 --> U42
    end

    subgraph WE["Waves E1–E3: ERP SDK v2 Workspace Bootstrap & Crate Lifts (erp-sdk + aifina Facades)"]
        E11["E1.1 [Neon High]<br/>Freeze Dart v1, Init erp-sdk,<br/>Lift Tier 0 + axioma-ci/ctx"]
        E21["E2.1 [Neon High]<br/>Lift Tier 1 Storage Kernels<br/>& Hardened Sandboxes"]
        E31["E3.1 [Hydrogen Medium]<br/>Lift Tier 2 Domains &<br/>Connectivity (edo/bank/integ/...)"]
        E32["E3.2 [Hydrogen Medium]<br/>Lift Tier 3–4 Host, Tooling &<br/>Thin UI Kits -> PASS-2 READY"]
        U42 --> E11 --> E21 --> E31 --> E32
    end
```

---

## 5. Ordered Execution Cards (`P0.1` .. `E3.2`)

### Wave P0 — Contract Freeze & Pre-PASS-2 Blindspot Seams (`aifina`)

#### Card `P0.1`: Core Primitives, 3-Tier Money/FX, `search_norm`, `Redacted<T>` & `ProblemCatalog` Split
- **Repo:** `/home/vostrikov/projects/aifina`
- **Executor Tier:** `[Neon High]`
- **Depends On:** None | **Parallel With:** None (root unlock)
- **Scope:**
  1. Export `#[macro_export] macro_rules! define_typed_id!` in `crates/aifina-core/src/ulid/typed_ids.rs`; separate universal platform IDs (`TenantId`, `OrgId`, `PartyId`, `ActorId`, `DocumentId`, `StockId`, `CommandReceiptId`, `CustomRecordId`, `ExtensionId`, `SessionId`, `DecisionRefId`, `DeviceId`) from accounting IDs (re-exported in `aifina-core` facade). Keep **Prefixed ULID** for all domain PKs; add explicit CSPRNG secret-token helper (`SecretToken`, never ULID).
  2. Harden 3-tier Money & FX contract in `aifina-core`: rename `MAX_GL_MINOR` → `MAX_SAFE_MONEY_MINOR` (keep alias); add ISO 4217 `CurrencyScale` (0/2/3 minor units for `JPY`/`RUB`/`BHD`/`KWD`); checked `i128` intermediate math helpers (`mul_ratio_i128`, `convert_fx_i128`); canonical string-serialized `FxRate` (`10^-10` fixed scale / `NUMERIC(20,10)`) + explicit `RoundingPolicy` (0 `Default`).
  3. Add deterministic Unicode NFC + case-fold `search_norm(input: &str) -> String` helper (eliminates SQLite ASCII-only `LOWER()`/`NOCASE` vs PG `ILIKE` divergence without bundling 25 MB ICU).
  4. Add `Redacted<T>` (`Debug`/`Display` always prints `"[REDACTED]"`, `#[pii]` schema metadata hook) for 4-echelon Zero-PII logging.
  5. Split `problem/catalog.rs` into `platform_catalog.rs` (`urn:axioma:problem:*`) and `product_catalog.rs` (`urn:aifina:problem:*`) behind `ProblemDetails::from_spec(&ProblemCodeSpec)`; neutralize RU doc comments on `RoundingMode::WholeUnitHalfUp`.
- **Portal-Ready Contract:** Universal `DeviceId`, `TenantId`/`OrgId` identity types, string-only wire money/FX DTOs, and `Redacted<T>` PII safety across all future Portal APIs.
- **Verification Gate:**
  ```bash
  tools/bin/check-clean-core.sh
  cargo fmt --all -- --check
  cargo clippy -p aifina-core --all-targets -- -D warnings
  cargo test -p aifina-core --lib
  ```

#### Card `P0.2`: Universal Ports, `DualDbSqlTx`, `SanitizedDbError` & Portal-Ready Contract Seams
- **Repo:** `/home/vostrikov/projects/aifina`
- **Executor Tier:** `[Neon High]`
- **Depends On:** `P0.1` | **Parallel With:** None (unblocks `P0.3` and `P0.4`)
- **Scope:**
  1. Lift `SqlParam`, `SqlCell`, `SqlRow`, and `DualDbSqlTx` (`lock_entity`, `query_rows`, `execute`, `verify_org`) from `aifina-tax::ports::TaxStorePort` + `packs/ru/connector/src/vat/row_codec.rs` into `crates/aifina-ports/src/sql.rs` (**0** `sqlx`/`rusqlite`/`tokio`/`axum` deps); make `TaxStorePort` a supertrait/alias over `DualDbSqlTx`. Implement `DualDbSqlTx` in `aifina-store-pg` (`TenantTx`) and `aifina-store-sqlite` (`LocalImmediateTx`).
  2. Add `SanitizedDbError { sqlstate, constraint_name, table, query_fingerprint }` in `crates/aifina-ports/src/db_error.rs` (strips PG `DETAIL`/`HINT` and raw driver text to block PII log leaks).
  3. Add domain-neutral signing & WYSIWYS contracts in `crates/aifina-ports/src/signing.rs`: `DocumentSigningPort`, `SignatureRestampPort`, `MandateVerifierPort`, `SigningIntentEnvelope` (canonical payload + metadata + 120s TTL + server Ed25519 sig + 4-digit SAS WYSIWYS confirmation contract for Native Messaging / `127.0.0.1` fallback) and `SignatureUpgradePort` (`CAdES-BES` → `CAdES-X Long Type 1` server seam). Rename `StatutoryPdfRenderRequest` → `PdfRenderRequest` (keep alias).
  4. Freeze **Portal-Ready Port Contracts** in `crates/aifina-ports/src/{sync_contract,pack_catalog,entitlement}.rs` (traits & JCS DTOs only, 0 Portal logic):
     - `AtcpV2Manifest` (`atcp/2.0`, `pack_sha256`, `effective_period`, `retroactive_amendment_of`, `network_allowlist`, `slot_required`, `cas_blobs`, `chunked_dict_index`) + `PackCatalogPort`.
     - `SyncEnvelopePort` (`SyncClass::{ClassALedgerWorm, ClassBDocuments, ClassCMasterData, ClassDLocalDerived}`, `SyncCursor { tenant_id, confirmed_sync_seq, tenant_genesis_id, schema_epoch }`, `SyncPokeEvent { tenant_id, head_sync_seq, policy_epoch }`, `_unknown_fields` sparse delta metadata).
     - `LicenseHwmState` (`last_seen_utc_ms`, `last_boot_uptime_sec`, `sticky_expired`, `hmac_seal`), `EpochRevocationNotice` (`staff_epoch`, `policy_epoch`, `REVOKED_WIPE` Ed25519-signed wipe signal).
- **Portal-Ready Contract:** Freezes the 4 core traits/DTO seams (Licensing/Revocation, ATCP v2 Pack Catalog, Hybrid Sync Envelope, WYSIWYS Signing) in Tier 0 `aifina-ports` (future `axioma-ports`).
- **Verification Gate:**
  ```bash
  tools/bin/check-clean-core.sh
  cargo fmt --all -- --check
  cargo clippy -p aifina-ports -p aifina-tax -p aifina-store-pg -p aifina-store-sqlite -p aifina-pack-ru-connector --all-targets -- -D warnings
  cargo test -p aifina-ports -p aifina-tax --lib
  ```

#### Card `P0.3`: Dual-DB Schema Engine Hardening, Clean Core Namespaces, `SyncClass`/`sync_*` & Multi-Country Seams
- **Repo:** `/home/vostrikov/projects/aifina`
- **Executor Tier:** `[Neon High]`
- **Depends On:** `P0.2` | **Parallel With:** `P0.4`
- **Scope:**
  1. Refactor `crates/aifina-schema-gen`: remove hidden `include_str!("../../aifina-store-{pg,sqlite}/...")` back-edges (move SQL guards inside `crates/aifina-schema-gen/sql/`); split monolithic table catalog into composable domain `SchemaModule`s (`schemas/core`, `schemas/holding`, `schemas/packs/*`); replace `MutabilityPolicy::LedgerSealedHeader` with generic `DeferredSealHeader { seal_table, key_columns }`.
  2. Enforce **Clean Core & Dual-DB Parity** rules in `DualDbDdlCompiler`:
     - Validate 4 strict table namespaces (`core_*`, `atcp_<cc>_*`, `ext_*`, `plg_<vendor>_<slug>_*`) and ban plugin DDL on `core_*`/`atcp_*`.
     - Require `SyncClass` (`A`/`B`/`C`/`D`) annotation on every `TableSpec`; enforce explicit named constraints, ban `ON DELETE CASCADE` on synced tables (soft tombstones `is_deleted`), support `search_norm TEXT`, `_unknown_fields TEXT` (N-2 Expand-Contract), `#[pii]` column metadata + `dek_version`/`pii_bidx` 3-Tier HR PII Vault hooks, text-only JSON wire (no raw SQLite binary `JSONB`), and `Pg18Compat` SQL baseline (no `FOR PORTION OF`).
  3. Add baseline `SchemaModule` definitions (DDL parity verified on PG + SQLite3MC `STRICT`):
     - **`AxiomaSyncSchema`:** PG (`sync_tenant_seq`, `sync_devices`, `sync_command_inbox`, `sync_changelog`, `sync_conflicts`, `sync_snapshots`, `sync_merkle_anchors`) with `FORCE RLS` + InitPlan scalar subquery; SQLite3MC (`sync_state`, `sync_command_outbox`, `sync_base_shadow`, `sync_conflicts_local`, `sync_snapshot_progress`, `sync_license_hwm`).
     - **Bitemporal Pack Pinning:** `reg_period_pack_pins` (`btree_gist` `WITHOUT OVERLAPS` / `EXCLUDE USING gist` on PG + symmetric `BEFORE INSERT/UPDATE` overlap triggers on SQLite3MC `STRICT`) + immutable `pinned_pack_sha256` / `calc_wasm_sha256` / `rule_trace_sha256` columns on journals/filings.
     - **Leak-Free CAS:** `cas_salt_enc` in `sync_tenant_seq` + `FORCE RLS` on `cas_objects` keyed by `cas_oid = HMAC-SHA256(tenant_cas_salt, content_bytes)` under `t/{tenant_id}/...`.
     - **Multi-Country & Holding Seams (`aifina-org`, `aifina-parties`, `aifina-ledger`, `aifina-stock`):** drop `UNIQUE(tax_id)` on `organizations`, add `party_identifiers(scheme, value, is_group_shared)` + `tax_group_memberships`, polymorphic `BankAccountScheme`, `FiscalCalendar`/`AccountingPeriod(start, end, kind)` + `entity_timezone` + `region_pod` (Data Residency Pod metadata), Multi-Book (`IFRS_ELIMINATION`) + 3-currency IAS 21 (`Remeasurement`/`Translation`, per-entity `CTA`) + paired/M:N `JournalEntry` + maturity buckets; decouple `aifina-stock` `Pool.account: AccountId` → `Option<CostPoolKey>`.
- **Portal-Ready Contract:** Complete PG/SQLite Dual-DB schema foundation for Portal device sync, bitemporal `.atcp` v2 pinning, multi-cell Data Residency Pods, Leak-Free CAS, and `sync_license_hwm`.
- **Verification Gate:**
  ```bash
  tools/bin/check-clean-core.sh
  cargo fmt --all -- --check
  cargo clippy -p aifina-schema-gen -p aifina-org -p aifina-parties -p aifina-ledger -p aifina-stock --all-targets -- -D warnings
  cargo test -p aifina-schema-gen -p aifina-org -p aifina-parties -p aifina-ledger -p aifina-stock --lib
  cargo run -p aifina-schema-gen -- --check
  ```

#### Card `P0.4`: Wasmtime/WIT v2.0, `tough >= 0.24.1`, `OpenApiRouter` Split, SPI Decoupling & Storage Kernel Hardening
- **Repo:** `/home/vostrikov/projects/aifina`
- **Executor Tier:** `[Neon High]`
- **Depends On:** `P0.2` | **Parallel With:** `P0.3`
- **Scope:**
  1. **Wasmtime & WIT v2.0 (`aifina-wasm-host`, `aifina-tax-host`, `aifina-docs`):** Break `aifina-wasm-host -> aifina-studio` and `aifina-wasm-host -> aifina-tax.wit` (move `tax_pack_host.rs` → `aifina-tax-host`, `posting_sandbox.rs` → `aifina-docs`). Lock Wasmtime `51.0.1` determinism flags (`cranelift_nan_canonicalization(true)`, `consume_fuel(true)`, `wasm_relaxed_simd(false)`, `memory_init_cow(false)`, `Pooling` + `InstancePre` + `release_idle_pool_memory()`). Add `contracts/wit/aifina-localization-2.0.wit` (`evaluate-batch`) & `contracts/wit/aifina-transport-2.0.wit` (`http-proxy` + `crypto-signer` + `adapter`; explicitly ban `wasmtime-wasi-http`). Enforce local HMAC verification on cached `.cwasm` (30 MB LRU quota) before `deserialize_file`.
  2. **TUF, CAS & Sovereign TLS (`aifina-reghub`, `aifina-launcher`, `aifina-parser-sandbox`):** Upgrade `tough >= 0.24.1` + add duplicate key-uniqueness check; implement offline-safe TUF attestation cache + CAS layout (`blobs/sha256/<first2>/<sha256>.zst`, 64-chunk dictionary index, period-pinning GC trait); wire `rustls-platform-verifier` readiness & `OsSandboxRunner` (`bwrap`+Landlock+seccomp / Seatbelt / Win JobObject+WFP) + `WorkerDispatchRegistry` in `aifina-parser-sandbox` (move `bank_statement_worker`/`atcp_archive` out of generic sandbox).
  3. **In-Place SPI Decoupling (`aifina-authz`, `aifina-licensing`, `aifina-studio`, `aifina-api`):**
     - `aifina-authz`: invert static catalogs into `AbilityCatalog`, `PersonaCatalog`, `SodRuleCatalog`, `PiiPatternDetector`, `KAnonymityGuard` traits (keep AiFina catalogs in product module).
     - `aifina-licensing`: extract `OperationClassifier` trait, replace `TksSubmissionProvider` with open `delivery_channel: String`, wire 4-layer `sync_license_hwm` clock-rollback & `staff_epoch`/`policy_epoch` revocation hook.
     - `aifina-studio`: move `personas/*` schemas out of studio core; add Semantic UI Slot `deprecated` demotion guard.
     - `aifina-api`: split monolithic `router.rs` → composable per-crate `OpenApiRouter` (`utoipa-axum` `.merge()`/`.nest()` + `split_for_parts()`) + `AxiomaRouterBuilder` preserving 9-barrier Tower order (`IdempotencyReplayProbe` before `KillSwitchAndLicenseGate`).
  4. **Storage Kernel Split & Safe Migrator Guards (`aifina-store-pg`, `aifina-store-sqlite`):** Separate `src/kernel/` from `src/adapters/` internally; wrap driver errors in `SanitizedDbError` (zero raw PG `DETAIL` leak); fix `cas_sync_routes.rs` to use per-tenant `HMAC-SHA256` CAS OID; enforce SQLite `BEGIN IMMEDIATE` single-writer rule, `VACUUM INTO` pre-backup, and `PRAGMA foreign_keys = OFF` outside `BEGIN` for 12-step rebuilds; enforce PG direct-port `lock_timeout` + `NOT VALID` migrator helper.
- **Portal-Ready Contract:** Offline-safe TUF `>= 0.24.1` + CAS pack receiver, local `.cwasm` HMAC cache, `OperationClassifier` + 4-layer HWM/epoch revocation, Leak-Free HMAC CAS routes, and `OpenApiRouter` composition.
- **Verification Gate:**
  ```bash
  tools/bin/check-clean-core.sh
  cargo fmt --all -- --check
  cargo clippy -p aifina-wasm-host -p aifina-tax-host -p aifina-reghub -p aifina-launcher -p aifina-parser-sandbox -p aifina-authz -p aifina-licensing -p aifina-studio -p aifina-api -p aifina-store-pg -p aifina-store-sqlite --all-targets -- -D warnings
  cargo test -p aifina-wasm-host -p aifina-reghub -p aifina-launcher -p aifina-authz -p aifina-licensing -p aifina-studio --lib
  ```

---

### Wave U1 — Misplaced Core & Vertical Coordinator Re-Homing (`aifina`, Parallel)

#### Card `U1.1`: Re-Home Misplaced AiFina Core Accounting & Treasury Storage Modules
- **Repo:** `/home/vostrikov/projects/aifina`
- **Executor Tier:** `[Hydrogen Medium]`
- **Depends On:** `P0.2`, `P0.3` | **Parallel With:** `U1.2`, `U2.4`
- **Scope:**
  1. Move `packs/ru/connector/src/assets_repo/*` (5 files, 1,153 LOC) → `crates/aifina-assets/src/adapters/sql/` over `DualDbSqlTx`; parameterize `book_code` from org policy (eliminate hardcoded `'RSBU'` and `aifina-pack-ru-bank` dep).
  2. Move `packs/ru/connector/src/primary_print.rs` (168 LOC) → `crates/aifina-docs/src/application/primary_print.rs`.
  3. Move `packs/ru/connector/src/bfo/{mod,projection}.rs` (609 LOC) → `crates/aifina-analytics/src/statements/` parameterized by `.atcp` `report_mappings.json`.
  4. Move `packs/ru/connector/bank/src/{forecast/*,treasury_requests*,treasury_shield.rs,statement/balance.rs,acquiring/journal.rs}` (11 files, ~2,226 LOC) → `crates/aifina-treasury/src/adapters/sql/` over `DualDbSqlTx`.
  5. Keep temporary `pub use` re-exports in `packs/ru/connector/src/lib.rs` & `packs/ru/connector/bank/src/lib.rs` until `U4.1`. Keep every moved file `<= 480` LOC.
- **Portal-Ready Contract:** N/A — internal structural re-homing.
- **Verification Gate:**
  ```bash
  tools/bin/card-gate.sh -p aifina-assets -p aifina-docs -p aifina-analytics -p aifina-treasury -p aifina-pack-ru-bank -p aifina-pack-ru-connector --skip-tests
  cargo test -p aifina-assets -p aifina-docs -p aifina-analytics -p aifina-treasury --lib
  ```

#### Card `U1.2`: Re-Home Vertical & Payroll Coordinators Into `configs/*` and `aifina-tax`
- **Repo:** `/home/vostrikov/projects/aifina`
- **Executor Tier:** `[Hydrogen Medium]`
- **Depends On:** `P0.2`, `P0.3` | **Parallel With:** `U1.1`, `U2.4`
- **Scope:**
  1. Move `construction/*` (763 LOC) → `configs/construction`; `holding/*` (491 LOC) → `configs/holding`; `procurement/*` (586 LOC) → `configs/trade`; `earnings/*` + `payroll_{adjustment,attendance,settlement,tax,statutory}*` (~4,530 LOC; split `prefetch.rs` 601L → 2 files `<= 350L`) → `configs/payroll`; `catering/{posting,smoke}.rs` → `configs/catering` (or hospitality profile).
  2. Lift `payroll_statutory/precheck.rs` (215 LOC) and generic VAT repo/dispatch files (`vat/{pack_storage,committed_source,settlement_pins,gross_clearing,purchase_valuation,sql_repo,sql_dispatch,dispatch,dispatch_books,dispatch_dto}.rs`, ~2,340 LOC) into `crates/aifina-tax` over `DualDbSqlTx`.
  3. Replace direct `aifina-pack-ru-wasm` imports in `configs/payroll` and `configs/marketplaces` with `PackHost` trait invocation.
  4. Extract `k >= 3` / `<= 50%` dominance guard from `payroll_settlement/summary.rs` into `aifina-authz::k_anonymity`.
- **Portal-Ready Contract:** N/A — internal structural re-homing.
- **Verification Gate:**
  ```bash
  tools/bin/check-clean-core.sh
  cargo fmt --all -- --check
  cargo clippy -p aifina-tax -p aifina-authz -p aifina-config-construction -p aifina-config-holding -p aifina-config-trade -p aifina-config-payroll -p aifina-config-marketplaces -p aifina-pack-ru-connector --all-targets -- -D warnings
  cargo test -p aifina-tax -p aifina-authz -p aifina-config-construction -p aifina-config-holding -p aifina-config-trade -p aifina-config-payroll -p aifina-config-marketplaces --lib
  ```

---

### Wave U2 — Universal Platform Connectivity & Pipeline Crates (`aifina`, 4 Parallel Tracks)

#### Card `U2.1`: Universal EDO Core (`axioma-edo` Staging) + `packs/ru/transport-{edo,skzi}` + Host Crypto Bridge
- **Repo:** `/home/vostrikov/projects/aifina`
- **Executor Tier:** `[Neon High]`
- **Depends On:** `P0.2`, `P0.3`, `P0.4` | **Parallel With:** `U2.2`, `U2.3`, `U2.4`, `U3.1`
- **Scope:**
  1. Create `crates/axioma-edo` (0 product/country tokens) implementing `EdoOperatorPlugin`, `ReceiptCutoffPolicy`, `RoamingEnvelopePlanner`, 2-short-TX `EdoSyncWorker` (`INV-NO-IO-IN-TX`), `EdoWorkStore` over `DualDbSqlTx`, split-signature challenge orchestrator (`SigningIntentEnvelope` WYSIWYS + server `CAdES-X Long Type 1` upgrade hook), and built-in `OfflineZipPlugin`.
  2. Create `packs/ru/transport-edo` (`DiadocV8Plugin`, `Saby4TuplePlugin`, `GisEpdPlugin`, `RuUsCutoffPolicy` loading cutoff from `packs/ru/atcp/catalogs/edo_policy.json`).
  3. Create `packs/ru/transport-skzi` (`mchd_003_validator`, `tks/mchd_envelope`, `ukep/{runtime,mandate}` implementing `DocumentSigningPort` + `MandateVerifierPort` + 3-driver Host Crypto/TLS Bridge interface `PKCS#11` / `GOST TLS Proxy` / `Local WS Relay` over `OsSandboxRunner`).
  4. Register `AxiomaEdoSchema` (`edo_mailbox`, `edo_envelope`, `edo_sign_challenge`) in `aifina-schema-gen`.
- **Portal-Ready Contract:** Multi-country EDO operator registry + WYSIWYS `SigningIntentEnvelope` + server-side signature upgrade seam usable directly by future Portal Web UI & Desktop Launcher.
- **Verification Gate:**
  ```bash
  tools/bin/check-clean-core.sh
  cargo fmt --all -- --check
  cargo clippy -p axioma-edo -p aifina-pack-ru-transport-edo -p aifina-pack-ru-transport-skzi -p aifina-schema-gen --all-targets -- -D warnings
  cargo test -p axioma-edo -p aifina-pack-ru-transport-edo -p aifina-pack-ru-transport-skzi --lib
  cargo run -p aifina-schema-gen -- --check
  ```

#### Card `U2.2`: Universal Banking Core (`axioma-banking` Staging) + `packs/ru/transport-bank`
- **Repo:** `/home/vostrikov/projects/aifina`
- **Executor Tier:** `[Neon High]`
- **Depends On:** `P0.2`, `P0.3`, `U1.1` | **Parallel With:** `U2.1`, `U2.3`, `U2.4`, `U3.1`
- **Scope:**
  1. Create `crates/axioma-banking` (0 product/country tokens) consolidating `packs/ru/connector/bank/src/{storage,statement/{mod,rows,draft,model},payment_orders,payment_preflight,acquiring/{mod,evidence,settlement},proxyma (generic deliver),webhook_verifier}` + `catering/bank.rs` + universal `aifina-treasury` primitives (`dedup`, `oauth_fencing`, `draft_only_enforcer`, `subset_sum_solver`, `reconciliation_engine`).
  2. Enforce compile-time **Money Execution Ban** (`0` auto-debit/sign-payment methods on `BankProviderPlugin`), mandatory `HumanActorProof` + `OperationProofBinding`, `enforce_draft_only_payload_guard = true`, polymorphic `BankAccountRef` (`RU_BIK_ACC`, `IBAN_ISO13616`, `SWIFT_CORR`), and BEC `PayeePreflightPort`.
  3. Create `packs/ru/transport-bank` (`Proxyma`, `Tochka`, `T-Bank`, `Alfa`, `Modulbank`, `SberGost`, `VtbCbrFapi`, NSPK dynamic QR implementing `BankProviderPlugin`).
  4. Register `AxiomaBankingSchema` (`bank_connection`, `bank_statement_entry`, `bank_payment_draft`, `bank_acquiring_match`) in `aifina-schema-gen`.
- **Portal-Ready Contract:** Shared per-`OrgId` bank connection/OAuth-fenced pool & draft-only payment approval seam for future Portal + multi-vertical venues.
- **Verification Gate:**
  ```bash
  tools/bin/check-clean-core.sh
  cargo fmt --all -- --check
  cargo clippy -p axioma-banking -p aifina-pack-ru-transport-bank -p aifina-treasury -p aifina-schema-gen --all-targets -- -D warnings
  cargo test -p axioma-banking -p aifina-pack-ru-transport-bank -p aifina-treasury --lib
  cargo run -p aifina-schema-gen -- --check
  ```

#### Card `U2.3`: External Integrations Hub (`axioma-integrations` Staging) & Canonical Fact Bus
- **Repo:** `/home/vostrikov/projects/aifina`
- **Executor Tier:** `[Neon High]`
- **Depends On:** `P0.2`, `P0.3`, `U1.2` | **Parallel With:** `U2.1`, `U2.2`, `U2.4`, `U3.1`
- **Scope:**
  1. Create `crates/axioma-integrations` (0 product/country tokens) containing:
     - `webhooks`: unified Standard Webhooks HMAC/Ed25519 verifier + replay guard.
     - `polling`: generic cursor-based polling & rate-limit backoff (from `marketplaces/intake.rs`).
     - `sibling`: generic `SiblingAdmission`, `Placement`, `X-Axioma-Sibling-Token`, 60s single-use JTI replay guard + live `staff_epoch` check (from `aifina-bridges/src/sibling/*` with 0 product names).
     - `facts`: schema-versioned RFC 8785 JCS canonical fact envelopes (`urn:axioma:fact:*@v1` for `operational.shift.closed`, `inventory.consumption.committed`, `edo.document.received`, `bank.statement.settled`, `bank.acquiring.reconciled`, `commerce.settlement_report.ingested`, `billing.capture.admitted`, `hr.attendance.approved`, `crm.deal.milestone_reached`) over `sys_outbox` + `DualDbSqlTx`.
     - `outbox`: crash-safe `FencedDeliveryEngine` (`Inspect -> Claim -> Send/Lookup -> Acknowledge`).
  2. Slim `crates/aifina-bridges` so external vertical profiles act strictly as thin Layer-1 adapters subscribing to/emitting `axioma-integrations` facts.
  3. Register `AxiomaIntegrationsSchema` (`integ_webhook_receipt`, `integ_poll_cursor`, `integ_sibling_jti_claim`, `integ_fact_subscription`) in `aifina-schema-gen`.
- **Portal-Ready Contract:** `SiblingAdmission` (`X-Axioma-Sibling-Token` + 60s JTI + live `staff_epoch`) and canonical JCS fact bus ready for future Portal SSO/handover and cross-vertical integration.
- **Verification Gate:**
  ```bash
  tools/bin/check-clean-core.sh
  cargo fmt --all -- --check
  cargo clippy -p axioma-integrations -p aifina-bridges -p aifina-schema-gen --all-targets -- -D warnings
  cargo test -p axioma-integrations -p aifina-bridges --lib
  cargo run -p aifina-schema-gen -- --check
  ```

#### Card `U2.4`: Shared Pipeline Engines (`archive`, `ocr`, `content-watch`, `submission`) + `packs/ru/transport-gov`
- **Repo:** `/home/vostrikov/projects/aifina`
- **Executor Tier:** `[Hydrogen Medium]`
- **Depends On:** `P0.2`, `P0.3` | **Parallel With:** `U1.1`, `U1.2`, `U2.1`, `U2.2`, `U2.3`, `U3.1`
- **Scope:**
  1. Create `crates/axioma-archive` (WORM sealing, retention horizon calculator, detached restamp outbox drainer over `DualDbSqlTx` + `FileCustodyPort` + `SignatureRestampPort`).
  2. Create `crates/axioma-ocr` (ClamAV CLEAN receipt check, `AXIOMA_OCR_SCAN_RECEIPTS` with `AIFINA_*` fallback, isolated Docling runner over `aifina-parser-sandbox`, XPIA sanitization).
  3. Create `crates/axioma-content-watch` + `crates/axioma-content-watch-worker` (clean-room verifier, dual-reader disagreement hold, TUF release breaker parameterized by `allowlisted_hosts` from pack policy); move `law_watch_polygon.rs` → `crates/aifina-tax/src/bin/tax_watch_polygon.rs`.
  4. Create `crates/axioma-submission` (`SubmissionApprovalGuard`, crash-safe `deliver()` FSM, `ComplianceWorkflowFSM` declarative workflow executor, pluggable business-day deadline calculator using `calendar_<year>.json`).
  5. Create `packs/ru/transport-gov` (`tks/{mod,operator}`, `sedo/*`, `eaeu/submitter`, `ausn_bank_markup_outbox`, `art54_1_ru_registries`, `trade_traceability` CRPT/RNPT gateway).
- **Portal-Ready Contract:** Generic `ComplianceWorkflowFSM` + WORM custody archive + clean-room `axioma-content-watch` TUF publisher pipeline.
- **Verification Gate:**
  ```bash
  tools/bin/check-clean-core.sh
  cargo fmt --all -- --check
  cargo clippy -p axioma-archive -p axioma-ocr -p axioma-content-watch -p axioma-submission -p aifina-pack-ru-transport-gov -p aifina-tax --all-targets -- -D warnings
  cargo test -p axioma-archive -p axioma-ocr -p axioma-content-watch -p axioma-submission -p aifina-pack-ru-transport-gov --lib
  ```

---

### Wave U3 — ATCP v2 Core Declarative Engine & `packs/ru` WASM/Data Consolidation (`aifina`)

#### Card `U3.1`: Core Layer-1 Declarative Localization Engines & Time-Travel Pack Pinning
- **Repo:** `/home/vostrikov/projects/aifina`
- **Executor Tier:** `[Neon High]`
- **Depends On:** `P0.3`, `P0.4` | **Parallel With:** Wave U2 (`U2.1`..`U2.4`)
- **Scope:**
  1. Implement Layer-1 universal native Rust localization engines in `crates/aifina-tax` / `crates/aifina-ledger` (0 country tokens, 0 `f64`):
     - `AccountDeterminationMatrix` (5-axis SAP OBYC/VKOA: `event`, `account_role`, `valuation_class`, `tax_regime`, `counterparty_class` with prioritized default overrides + wildcard fallbacks).
     - `PostingRuleEngine` (compile `.atcp` JSON rules to Turing-incomplete typed CEL AST at load time; `money_mul_ratio(amount_i64, num, den, RoundingMode)` only; `aifina-ledger` enforces `sum(debit) == sum(credit)`).
     - `TaxGridAggregator` (Odoo `account.tag` / `tax grids` → report lines feeding existing `KsRuleAst` cross-line invariants).
  2. Harden `crates/aifina-render` embedded `Typst World`: zero FS/network/external packages, data strictly via `json("/__data/request.json")`, worker pool with hard timeout against infinite template loops.
  3. Implement **Time-Travel Pack Pinning Resolver** in `crates/aifina-tax`: resolves `reg_period_pack_pins` by `(tenant_id, iso, valid_date)`, supports `StrictHistoricalReplay` (default for closed periods) vs explicit audited `ApplyRetroactivePatch`, and stamps immutable `pinned_pack_sha256`, `calc_wasm_sha256`, `rule_trace_sha256` on postings/filings.
  4. Add explicit calendar math primitives (`add_months_clamp_end`, `next_business_day`, `business_days_between`) consuming `.atcp` `calendar_<year>.json`.
- **Portal-Ready Contract:** Full `.atcp` v2 declarative runtime & time-travel provenance resolver ready to receive TUF-signed pack updates from future Portal / RegCloud.
- **Verification Gate:**
  ```bash
  tools/bin/check-clean-core.sh
  cargo fmt --all -- --check
  cargo clippy -p aifina-tax -p aifina-ledger -p aifina-render --all-targets -- -D warnings
  cargo test -p aifina-tax -p aifina-ledger -p aifina-render --lib
  ```

#### Card `U3.2`: Migrate Pure RU VAT 2026 & USN/Regimes Planners to `packs/ru/wasm` + `packs/ru/atcp` v2
- **Repo:** `/home/vostrikov/projects/aifina`
- **Executor Tier:** `[Hydrogen Medium]`
- **Depends On:** `U1.2`, `U3.1` | **Parallel With:** `U3.3`
- **Scope:**
  1. Move pure RU VAT planners (`vat/{advance_book_planner,advance_clearing,advance_rebooking,advance_reclassification,advance_unallocation,advance_vat_76_coordinator,rounded_advance,vat_books_1137_service,stage_6v_bridge (math),codec (rules)}.rs`) into `#![no_std]` `packs/ru/wasm/src/vat/` implementing `aifina:localization@2.0.0` `evaluate-batch`.
  2. Move pure USN & regime rules (`usn/{onboarding,cash,lot,asset_quarter}.rs`, `regimes/{osno_close_adapter,psn_and_local_coordinator}.rs`) into `packs/ru/wasm/src/{usn,osno,psn}/`.
  3. Enforce **OpenFisca Parameter/Formula Separation**: 0 hardcoded RU rates/thresholds in `calc.wasm` — pass all rates/thresholds/cutoffs/calendars via `policy_snapshot_json` from `packs/ru/atcp/` (`manifest.json` `atcp/2.0` + `edo_policy.json`, `demand_deadlines.json`, `official_feeds.json`, `retention_policy.json`, `tax_policies.json`).
  4. Run Native-vs-WASM Golden Parity Suite (0 minor-unit tolerance) before removing legacy native duplicates.
- **Portal-Ready Contract:** Produces `atcp/2.0` content-addressed RU tax pack artifacts compatible with future Portal RegCloud delta delivery.
- **Verification Gate:**
  ```bash
  tools/bin/check-clean-core.sh
  cargo fmt --all -- --check
  cargo clippy -p aifina-pack-ru-wasm -p aifina-tax -p aifina-tax-host --all-targets -- -D warnings
  cargo test -p aifina-pack-ru-wasm -p aifina-tax -p aifina-tax-host --lib
  ```

#### Card `U3.3`: Migrate Pure RU XML Compilers, 58n & BIC-515 Validators to `packs/ru/wasm` + `packs/ru/atcp` v2
- **Repo:** `/home/vostrikov/projects/aifina`
- **Executor Tier:** `[Hydrogen Medium]`
- **Depends On:** `U2.1`, `U2.2`, `U3.1` | **Parallel With:** `U3.2`
- **Scope:**
  1. Move pure formal XML emitters (`upd_503_ukd_502*`, `universal_messages_us`, `bfo_0710099_v511`, `eaeu/{mod,statform_xml}`, `on_docnpno_503_knd1184076`, `reports/reconciliation_act_501`, `tks/demand_504_builder`) into `packs/ru/wasm/src/{edo,declarations,eaeu}/` exposed via `aifina:localization@2.0.0`.
  2. Move pure RU banking/acquiring/catering validators (`bic_key_515`, `order_58n_builder`, `order_58n_loader`, `ru_categorizer_rules`, `ru_ens_piggy_bank`, `ru_preflight_checks`, `ru_acquiring_5703`, `catering/eligibility`) into `packs/ru/wasm/src/{bank,catering}/`.
  3. Keep all XSDs and Typst templates strictly inside `packs/ru/atcp/{schemas,assets}/`; validate emitted XML bytes offline via `axioma_ports::XsdValidator` (`libxml2` in `aifina-parser-sandbox`).
- **Portal-Ready Contract:** Zero country XML/checksum code in core binaries; updatable via signed `.atcp` v2 blobs.
- **Verification Gate:**
  ```bash
  tools/bin/check-clean-core.sh
  cargo fmt --all -- --check
  cargo clippy -p aifina-pack-ru-wasm -p aifina-pack-ru-transport-edo -p aifina-pack-ru-transport-bank -p aifina-pack-ru-transport-gov --all-targets -- -D warnings
  cargo test -p aifina-pack-ru-wasm -p aifina-pack-ru-transport-edo -p aifina-pack-ru-transport-bank -p aifina-pack-ru-transport-gov --lib
  ```

#### Card `U3.4`: Extract Offline `.atcp` v2 Pack Builder & 3-Level Verification CLI
- **Repo:** `/home/vostrikov/projects/aifina`
- **Executor Tier:** `[Hydrogen Medium]`
- **Depends On:** `U2.4`, `U3.2`, `U3.3` | **Parallel With:** None
- **Scope:**
  1. Move `build_atcp_pack.rs`, `release_candidate*`, `release/verification.rs`, `examples/{prepare,verify}_vat_release.rs`, and `tests/baseline_pack/baseline.rs` into dedicated dev/release crate `packs/ru/pack-builder`; generalize `aifina-cli pack build --pack <iso> --verify-golden --check-wit-semver`.
  2. Implement 3-level pre-TUF gate in `aifina-cli pack build`: (L1) JSON/CEL/OBYC static check + `wasmparser` zero-float check, (L2) golden vector replay at 0 minor-unit tolerance, (L3) WIT semver compatibility + Typst fixture build + `libxml2` XSD check + 64-chunk dictionary sharding & CAS manifest emission (`atcp/2.0`).
  3. Remove all `include_str!("../../atcp/...")` pack embeddings from production server/client crates (prod reads strictly from DB `tax_pack_install` + local CAS + TUF verifier).
- **Portal-Ready Contract:** Standardized reproducible `.atcp` v2 build & verification toolchain feeding future Portal RegCloud publication.
- **Verification Gate:**
  ```bash
  tools/bin/check-clean-core.sh
  cargo fmt --all -- --check
  cargo clippy -p aifina-pack-ru-pack-builder -p aifina-cli --all-targets -- -D warnings
  cargo test -p aifina-pack-ru-pack-builder -p aifina-cli --lib
  ```

---

### Wave U4 — Dependency Inversion Cutover & Clean Core Lock (`aifina`)

#### Card `U4.1`: Sever Core-to-Pack Dependencies, Wire Composition Root & Delete Monolith
- **Repo:** `/home/vostrikov/projects/aifina`
- **Executor Tier:** `[Neon High]`
- **Depends On:** `U2.1`, `U2.2`, `U2.3`, `U2.4`, `U3.2`, `U3.3`, `U3.4` | **Parallel With:** None
- **Scope:**
  1. Remove `aifina-pack-ru-connector` and `aifina-pack-ru-bank` from `[dependencies]` of `crates/aifina-store-pg/Cargo.toml`, `crates/aifina-store-sqlite/Cargo.toml`, `crates/aifina-api/Cargo.toml`, and `crates/aifina-client-bridge/Cargo.toml`.
  2. Wire `axioma-{edo,banking,integrations,archive,ocr,submission}` via trait registries (`EdoOperatorRegistry`, `BankProviderRegistry`, `SubmissionGatewayRegistry`) in `aifina-api` & `aifina-store-*`.
  3. Register `packs/ru/transport-{edo,bank,gov,skzi}` strictly inside composition roots (`crates/aifina-server`, desktop shell bootstrap, `aifina-testkit` RU harness) gated by Cargo features / runtime pack config.
  4. Delete dissolved `packs/ru/connector` and `packs/ru/connector/bank` monolith facades from root `Cargo.toml` and verify non-RU build (`cargo check -p aifina-server --no-default-features`) succeeds with **0** `packs/ru/*` crates in `cargo tree`.
- **Portal-Ready Contract:** Core binary is 100% jurisdiction-agnostic and ready for dynamic `.atcp` v2 + country pack composition from Portal.
- **Verification Gate:**
  ```bash
  tools/bin/check-clean-core.sh
  cargo fmt --all -- --check
  cargo check -p aifina-server --no-default-features
  cargo clippy -p aifina-store-pg -p aifina-store-sqlite -p aifina-api -p aifina-client-bridge -p aifina-server --all-targets -- -D warnings
  cargo test -p aifina-store-pg -p aifina-store-sqlite -p aifina-api -p aifina-client-bridge -p aifina-server --lib
  ```

#### Card `U4.2`: Clean Core CI Gate, Zero-PII Negative Test, `ast-facts` & Primitives Catalog Sync
- **Repo:** `/home/vostrikov/projects/aifina`
- **Executor Tier:** `[Hydrogen Medium]`
- **Depends On:** `U4.1` | **Parallel With:** None
- **Scope:**
  1. Extend `crates/aifina-ci` & `tools/bin/check-clean-core.sh` with permanent blocking rules:
     - **Core-to-Pack Ban:** Fail if any `axioma-*` or core `aifina-*` crate (excluding `aifina-server`/`aifina-testkit`) depends on `packs/*`.
     - **Clean Core Token Ban:** Fail on any product name or country token (`fns`, `knd`, `mchd`, `58n`, `54fz`, `63fz`, `402fz`, `rsbu`, `inn`, `snils`, `bik`, `usn`, `osno`, `kudir`, `pbu18`, `egais`, `diadoc`, `saby`, `proxyma`, `astral`, `kontur`) inside `axioma-*` crates.
     - **No Cross-Store / Relative Include Ban:** Fail if `store-pg` depends on `store-sqlite` (or vice versa), if `TaxStorePort` is imported outside `aifina-tax`, or if `include_str!("../..` crosses crate boundaries.
     - **Zero-PII Negative Test:** Assert `SanitizedDbError` strips simulated PG `DETAIL` PII payloads and `Redacted<T>` never leaks raw strings in `Debug`/`Display`.
  2. Regenerate `architecture/generated/ast-facts.json` (`cargo run -p aifina-ctx -- build`) and verify freshness (`verify-freshness`).
  3. Sync `plan/specs/v2/09-clean-hexagonal-and-shared-primitives.md` §2 primitives catalog to reflect all new `axioma-*` and Layer-1 primitives.
- **Portal-Ready Contract:** Machine-enforced Zero-PII & Clean Core guardrails protecting all future Portal/PASS-2 streams.
- **Verification Gate:**
  ```bash
  tools/bin/check-clean-core.sh
  cargo fmt --all -- --check
  cargo clippy -p aifina-ci -p aifina-ctx --all-targets -- -D warnings
  cargo test -p aifina-ci -p aifina-ctx --lib
  cargo run -p aifina-schema-gen -- --check
  cargo run -p aifina-ctx -- build
  cargo run -p aifina-ctx -- verify-freshness
  ```

---

### Waves E1–E3 — ERP SDK v2 Bootstrap & Crate Lifts (`/home/vostrikov/projects/packages/erp-sdk` + `aifina` Facades)

> **Why Wave E starts immediately after `U4.2`:** By landing Waves `P0` + `U1..U4` in `aifina` first, every Tier 0–2 crate (`axioma-{core,ports,authz,schema-gen,edo,banking,integrations,archive,ocr,content-watch,submission}`) is already cleanly decoupled with zero country/product tokens and full Portal-ready seams — eliminating double-churn across repositories.

#### Card `E1.1`: Freeze Dart v1, Bootstrap `erp-sdk` v2 Rust Workspace & Lift Tier 0 + CI/Ctx
- **Repo:** `/home/vostrikov/projects/packages/erp-sdk` + `/home/vostrikov/projects/aifina`
- **Executor Tier:** `[Neon High]`
- **Depends On:** `U4.2` | **Parallel With:** None (unlocks `E2.1`)
- **Scope:**
  1. In `erp-sdk`: tag `v1.0-dart-final`, move legacy Dart `packages/axioma_*`, `contracts/axioma_*`, `tools/*`, `spikes/*` → `legacy/dart-v1/` (read-only); copy golden vectors (JCS 440, Hamilton, CumulativeTargetPoster) → `golden-vectors/`; update root `README.md`/`CLAUDE.md` to Rust v2.
  2. Initialize flattened `erp-sdk/Cargo.toml` (Rust Edition 2024, `resolver = "3"`, `rustc >= 1.99.1`, `default-features = false` everywhere), `deny.toml` (ban `chrono`, `serde_jcs 0.1`, `duckdb`, `sea-orm`), and `versions.toml` (8 compatibility lanes from `versions.yaml`).
  3. Lift **Tier 0 + Tooling** into `erp-sdk/crates/`: `axioma-core`, `axioma-ports` (incl. `DualDbSqlTx`, `SanitizedDbError`, `SigningIntentEnvelope`, `AtcpV2Manifest`, `SyncEnvelopePort`, `LicenseHwmState`), `axioma-authz`, `axioma-schema-gen` (engine + `Axioma{Core,Sync,Edo,Banking,Integrations}Schema`), `axioma-ci` (Kahn DAG + Clean Core Ban + JCS 440), and `axioma-ctx`.
  4. In `aifina`: point root `Cargo.toml` to `erp-sdk` (path or locked Git tag `v2.0.0-alpha.0`) and convert `aifina-{core,ports,authz,schema-gen}` to thin re-export facades (`pub use axioma_*::*;` + AiFina-only IDs/catalogs/tables).
- **Portal-Ready Contract:** All Layer-0 Portal contracts live cleanly in `erp-sdk` (`axioma-{core,ports,authz,schema-gen}`), consumable identically by future AiFina Portal, AiFina Core, and other verticals.
- **Verification Gate:**
  ```bash
  # In /home/vostrikov/projects/packages/erp-sdk
  cargo fmt --all -- --check
  cargo clippy -p axioma-core -p axioma-ports -p axioma-authz -p axioma-schema-gen -p axioma-ci -p axioma-ctx --all-targets -- -D warnings
  cargo test -p axioma-core -p axioma-ports -p axioma-authz -p axioma-schema-gen -p axioma-ci -p axioma-ctx --lib
  # In /home/vostrikov/projects/aifina
  tools/bin/check-clean-core.sh
  cargo clippy -p aifina-core -p aifina-ports -p aifina-authz -p aifina-schema-gen --all-targets -- -D warnings
  cargo test -p aifina-core -p aifina-ports -p aifina-authz -p aifina-schema-gen --lib
  cargo run -p aifina-schema-gen -- --check
  ```

#### Card `E2.1`: Lift Tier 1 Storage Kernels & Hardened Sandboxes Into `erp-sdk`
- **Repo:** `/home/vostrikov/projects/packages/erp-sdk` + `/home/vostrikov/projects/aifina`
- **Executor Tier:** `[Neon High]`
- **Depends On:** `E1.1` | **Parallel With:** None (unlocks `E3.1`)
- **Scope:**
  1. Lift **Tier 1** crates into `erp-sdk/crates/`: `axioma-libsqlite3-sys` (`[package] name = "libsqlite3-sys"`), `axioma-store-pg` (kernel only: `TenantTx`, PoolFactory, PlacementRouter, Outbox/CAS, `SanitizedDbError`, Leak-Free HMAC CAS, sync kernel), `axioma-store-sqlite` (11 kernel modules + `StorageBranding` + `BEGIN IMMEDIATE` / `VACUUM INTO` / 12-step guard), `axioma-mode-migration` (isolating `store-pg` + `store-sqlite` behind `MigrationTableCatalog` SPI), `axioma-wasm-host` (Wasmtime `51.0.1` deterministic pooling + local `.cwasm` HMAC), `axioma-xml-xsd`, `axioma-parser-sandbox` (`OsSandboxRunner` + `WorkerDispatchRegistry`), `axioma-render` (isolated `Typst World` pool + `rust_xlsxwriter`), `axioma-olap`, and `axioma-launcher` (`tough >= 0.24.1` + Slot A/B + WYSIWYS Native Messaging seam).
  2. In `aifina`: point `[patch.crates-io] libsqlite3-sys` to `axioma-libsqlite3-sys`; remove duplicated kernel files from `aifina-store-{pg,sqlite}` (re-export `axioma_store_*::*`); permanently delete `aifina-store-pg -> aifina-store-sqlite` dependency.
- **Portal-Ready Contract:** Tier-1 sync/CAS/TUF/Wasmtime/Launcher primitives hardened and reusable across Cloud, Desktop, and future Portal agents.
- **Verification Gate:**
  ```bash
  # In /home/vostrikov/projects/packages/erp-sdk
  cargo fmt --all -- --check
  cargo clippy -p axioma-store-pg -p axioma-store-sqlite -p axioma-mode-migration -p axioma-wasm-host -p axioma-xml-xsd -p axioma-parser-sandbox -p axioma-render -p axioma-olap -p axioma-launcher --all-targets -- -D warnings
  cargo test -p axioma-store-pg -p axioma-store-sqlite -p axioma-mode-migration -p axioma-wasm-host -p axioma-xml-xsd -p axioma-parser-sandbox -p axioma-render -p axioma-olap -p axioma-launcher --lib
  # In /home/vostrikov/projects/aifina
  tools/bin/check-clean-core.sh
  cargo clippy -p aifina-store-pg -p aifina-store-sqlite -p aifina-wasm-host -p aifina-launcher --all-targets -- -D warnings
  cargo test -p aifina-store-pg -p aifina-store-sqlite -p aifina-wasm-host -p aifina-launcher --lib
  ```

#### Card `E3.1`: Lift Tier 2 Platform Domains & Universal Connectivity Crates Into `erp-sdk`
- **Repo:** `/home/vostrikov/projects/packages/erp-sdk` + `/home/vostrikov/projects/aifina`
- **Executor Tier:** `[Hydrogen Medium]` *(with `[Neon High]` final diff check on `licensing`/`marketplace`)*
- **Depends On:** `E2.1` | **Parallel With:** None
- **Scope:**
  1. Lift **Tier 2** crates into `erp-sdk/crates/`:
     - Platform Domains: `axioma-org` (multi-country `party_identifiers` + `tax_group_memberships` + Data Residency Pod metadata), `axioma-parties`, `axioma-stock` (0 `AccountId` coupling), `axioma-studio` (Managed Forms 2.0 + Semantic UI Slots), `axioma-licensing` (3-plane `.axlic`, 4-layer HWM, `OperationClassifier`), `axioma-partners` (multi-org + `StaffEpochRevoker` + OKLCH tokens), `axioma-marketplace` (4-role TUF + 4-barrier Kill-Switch + Apps 2B webhooks/CB), `axioma-analytics` (`SemanticQuery` engine).
     - Connectivity & Pipelines (staged in Wave U2): `axioma-edo`, `axioma-banking`, `axioma-integrations`, `axioma-archive`, `axioma-ocr`, `axioma-content-watch`, `axioma-submission`.
  2. In `aifina`: replace staged `crates/axioma-*` and platform internals of `aifina-{org,parties,stock,studio,licensing,partners,reghub}` with thin product facades/catalogs depending on `erp-sdk`.
- **Portal-Ready Contract:** Complete Tier-2 Licensing, Marketplace/Kill-Switch, Partners/StaffEpoch, EDO, Banking, and Integrations fabric in `erp-sdk` ready for Portal & multi-vertical consumption.
- **Verification Gate:**
  ```bash
  # In /home/vostrikov/projects/packages/erp-sdk
  cargo fmt --all -- --check
  cargo clippy -p axioma-org -p axioma-parties -p axioma-stock -p axioma-studio -p axioma-licensing -p axioma-partners -p axioma-marketplace -p axioma-analytics -p axioma-edo -p axioma-banking -p axioma-integrations -p axioma-archive -p axioma-ocr -p axioma-content-watch -p axioma-submission --all-targets -- -D warnings
  cargo test -p axioma-org -p axioma-parties -p axioma-stock -p axioma-studio -p axioma-licensing -p axioma-partners -p axioma-marketplace -p axioma-analytics -p axioma-edo -p axioma-banking -p axioma-integrations -p axioma-archive -p axioma-ocr -p axioma-content-watch -p axioma-submission --lib
  # In /home/vostrikov/projects/aifina
  tools/bin/check-clean-core.sh
  cargo clippy -p aifina-org -p aifina-parties -p aifina-stock -p aifina-studio -p aifina-licensing -p aifina-partners -p aifina-reghub --all-targets -- -D warnings
  cargo test -p aifina-org -p aifina-parties -p aifina-stock -p aifina-studio -p aifina-licensing -p aifina-partners -p aifina-reghub --lib
  ```

#### Card `E3.2`: Lift Tier 3–4 Host Transports, Verification Toolkits & Thin UI Kits → Pre-PASS-2 Ready Gate
- **Repo:** `/home/vostrikov/projects/packages/erp-sdk` + `/home/vostrikov/projects/aifina`
- **Executor Tier:** `[Hydrogen Medium]` *(with `[Neon High]` audit of `axioma-api` 9-barrier Tower order)*
- **Depends On:** `E3.1` | **Parallel With:** None
- **Scope:**
  1. Lift **Tier 3–4** into `erp-sdk/crates/`: `axioma-api` (`AxiomaRouterBuilder` + `OpenApiRouter` + 9-barrier Tower + `rmcp` + WS Poke Hub seam + `server-kit`), `axioma-client-bridge` (FRB v2 kernel + `StreamSink` non-blocking sync event seam), `axioma-oem-runtime`, `axioma-testkit`, `axioma-vopr` (DST kernel + SPI traits), `axioma-chaos` (open `ChaosSuiteBuilder` + 9 platform probes), `axioma-cli`, `axioma-release-gate`.
  2. Lift Thin UI Renderer Kits into `erp-sdk/ui/`: `ui/flutter/axioma_flutter_ui` (`Ax*` components, 0% Web, 0% business logic) and `ui/web/axioma-web-ui` (`@axioma/web-ui`, React 19 `tsc --strict`, 0 `any`, string-only money DTOs).
  3. Update `aifina-api`, `aifina-client-bridge`, `apps/aifina-client`, and `apps/aifina-web` to consume `erp-sdk` Tier 3 & UI kits; refresh `aifina` `ast-facts.json` and tag `erp-sdk v2.0.0-alpha.1` (**Pre-PASS-2 Ready Gate**). *(Wave 5 external vertical bootstrap remains the post-Pre-PASS-2 `v2.0.0` GA validation milestone.)*
- **Portal-Ready Contract:** Shared `@axioma/web-ui` + `AxiomaRouterBuilder`/`OpenApiRouter` + WS Poke Hub ready for future AiFina Portal frontend/backend without duplicating UI or transport middleware.
- **Verification Gate:**
  ```bash
  # In /home/vostrikov/projects/packages/erp-sdk
  cargo fmt --all -- --check
  cargo clippy -p axioma-api -p axioma-client-bridge -p axioma-oem-runtime -p axioma-testkit -p axioma-vopr -p axioma-chaos -p axioma-cli -p axioma-release-gate --all-targets -- -D warnings
  cargo test -p axioma-api -p axioma-client-bridge -p axioma-vopr -p axioma-chaos -p axioma-cli -p axioma-release-gate --lib
  # In /home/vostrikov/projects/aifina
  tools/bin/check-clean-core.sh
  cargo clippy -p aifina-api -p aifina-client-bridge -p aifina-server --all-targets -- -D warnings
  cargo test -p aifina-api -p aifina-client-bridge -p aifina-server --lib
  cargo run -p aifina-schema-gen -- --check
  cargo run -p aifina-ctx -- build && cargo run -p aifina-ctx -- verify-freshness
  # Only if apps/aifina-web or apps/aifina-client touched:
  (cd apps/aifina-web && npx tsc --noEmit)
  ```

---

## 6. Executor Tier Rollup & Parallelism Guide

| Executor Tier | Cards Owned | Total |
|---|---|---:|
| **`[Neon High]`** *(Architectural seams, traits, crypto/TUF/Wasmtime, DB kernels, cutovers)* | `P0.1`, `P0.2`, `P0.3`, `P0.4`, `U2.1`, `U2.2`, `U2.3`, `U3.1`, `U4.1`, `E1.1`, `E2.1` *(+ security review on `E3.1`/`E3.2`)* | **11** |
| **`[Hydrogen Medium]`** *(Mechanical moves, vertical re-homing, WASM/XML migrations, CLI/CI/catalog/lift boilerplate)* | `U1.1`, `U1.2`, `U2.4`, `U3.2`, `U3.3`, `U3.4`, `U4.2`, `E3.1`, `E3.2` | **7** |

- **Max Safe Parallel Windows (zero overlapping files):**
  - Window 1: `P0.3` ∥ `P0.4` (after `P0.2`)
  - Window 2: `U1.1` ∥ `U1.2` ∥ `U2.4` ∥ `U3.1` (after `P0.3`/`P0.4`)
  - Window 3: `U2.1` ∥ `U2.2` ∥ `U2.3` (after `U1.1`/`U1.2`)
  - Window 4: `U3.2` ∥ `U3.3` (after `U1.2`/`U2.1`/`U2.2`/`U3.1`)
