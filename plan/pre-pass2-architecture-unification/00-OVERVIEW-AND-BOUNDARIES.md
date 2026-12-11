# Pre-Pass2 Architecture Unification — Overview, 4-Layer Decomposition & Ecosystem Boundaries

> **Status:** Architecture & Refactoring Design Package (Pre-Pass2 — Design Only, Zero Code Modified)  
> **Scope:** Unification of `packs/ru/connector` (`186` `.rs` files / `37,235` LOC across `src/`, `bank/src/`, `worker/src/`, `tests/`) with `erp-sdk` v2 (`axioma-*`) and `aifina` Core  
> **Normative Alignment:** `AGENTS.md` (L0 Agent Laws & Clean Core), `plan/00-ARCHITECTURE-OVERRIDE.md`, `/home/vostrikov/projects/packages/erp-sdk/docs/REFACTORING-PLAN-V2.md`

---

## 1. Executive Diagnosis: Why Pre-Pass2 Unification Is Mandatory

An exhaustive live-code audit of `packs/ru/connector/` (`aifina-pack-ru-connector`, `aifina-pack-ru-bank`, `law_watch_worker`) and the `crates/aifina-rs/Cargo.toml` dependency graph exposes **four structural inversions** that accumulated during PASS-1 velocity and would compound catastrophically in PASS-2 (multi-country expansion + multi-product `erp-sdk` extraction):

1. **Country Pack Turned Into a 37.2k-LOC God-Orchestrator:**  
   `packs/ru/connector/` currently holds **186 Rust files (37,235 LOC)**:
   - `packs/ru/connector/src/`: **136 files / 29,066 LOC**
   - `packs/ru/connector/bank/src/`: **37 files / 6,094 LOC**
   - `packs/ru/connector/worker/src/`: **5 files / 766 LOC**
   - `packs/ru/connector/{tests,examples,release}/`: **8 files / 1,309 LOC**
   Only **~11–13%** of this code (~4,100 LOC) is genuinely country-specific transport/SKZI glue. The remaining **~87%** mixes universal platform engines (`edo_commands`, `edo_sync_worker`, `archive`, `ocr`, `law_watch`, `tks/delivery`, `bank/storage`, `bank/statement`, `bank/treasury_requests`, `bank/acquiring`), product-level accounting repositories (`assets_repo`, `bfo`, `primary_print`, `payroll_*`, `earnings`, `procurement`, `holding`, `construction`, `catering`, `marketplaces`), and deterministic RU tax/statutory logic (`vat/`, `usn/`, `regimes/`, XML builders) that belongs in `.atcp` data + `.atcp` WASM.
2. **Inverted Dependency Graph (Core Depends on Country Pack):**  
   Live `Cargo.toml` audit confirms that **5 core/host crates depend directly on `aifina-pack-ru-connector` and `aifina-pack-ru-bank`**:
   - `crates/aifina-rs/crates/aifina-store-pg/Cargo.toml`
   - `crates/aifina-rs/crates/aifina-store-sqlite/Cargo.toml`
   - `crates/aifina-rs/crates/aifina-api/Cargo.toml`
   - `crates/aifina-rs/crates/aifina-client-bridge/Cargo.toml`
   - `crates/aifina-rs/crates/aifina-testkit/Cargo.toml`
   This makes it impossible to build a non-RU deployment (`packs/ae`, `packs/kz`) or extract `axioma-store-{pg,sqlite}` / `axioma-api` into `erp-sdk` without dragging Russian statutory packs into Layer 0.
3. **Missing Universal `DualDbSqlPort` (Abuse of `aifina_tax::ports::TaxStorePort`):**  
   Non-tax subsystems inside `packs/ru/connector` (`edo_commands.rs`, `archive/mod.rs`, `assets_repo/mod.rs`, `ocr/storage.rs`, `bank/storage.rs`, `bank/statement/mod.rs`, `tks/delivery.rs`) import `aifina_tax::ports::{Param, TaxStorePort}` and `aifina_tax::adapters::dispatch::verify_org` solely because `aifina-ports` lacks a domain-neutral Dual-DB SQL transaction port (`DualDbSqlTx`). Lifting that single port into `axioma-ports` breaks dozens of artificial dependencies on `aifina-tax`.
4. **Universal External Integrations (EDO, Banking, Hub) Trapped in One Product:**  
   Every ERP vertical serving the same physical business or venue (Accounting, Hospitality/POS, Retail/Trade, WMS, CRM, Construction, HR) needs the **same** EDO mailbox, **same** bank connections & acquiring reconciliation, **same** WORM custody archive, **same** sandboxed OCR intake, and **same** cross-vertical integration bus. Keeping EDO and Banking inside `packs/ru/connector` forces every new vertical product to either duplicate external integrations or depend on the Accounting repo.

---

## 2. The 4-Layer Decomposition of `packs/ru/connector`

Every module currently inside `packs/ru/connector/` is reclassified into one of **four strict architectural layers** (plus a clean boundary distinguishing **Layer 0 ERP SDK `axioma-*`** from **Layer 1 Product Core `aifina-*`** using the 5-Question Boundary Law from `erp-sdk/docs/REFACTORING-PLAN-V2.md` §2.2):

```mermaid
flowchart TB
    subgraph L0["Layer A1: Universal ERP SDK (erp-sdk / axioma-*, 0% product names, 0% country tokens)"]
        PORTS["axioma-ports: DualDbSqlTx, EgressPort, FileCustodyPort, DocumentSigningPort, OcrPort"]
        EDO["axioma-edo: Envelope FSM, Roaming Planner, Lossless Sync Worker, Outbox"]
        BANK["axioma-banking: Statement Dedup & OAuth Fence, Draft-Only + HumanActorProof, Acquiring Recon"]
        HUB["axioma-integrations: Webhook Ingress, Sibling Launch/JTI, Canonical Fact Bus, Fenced Outbox Relay"]
        PIPE["axioma-archive (WORM/Restamp) · axioma-ocr (ClamAV+Docling) · axioma-content-watch (Clean-Room+TUF) · axioma-submission (Generic Claim/Ack FSM)"]
    end

    subgraph L1["Layer A2: Product Vertical Core (aifina-*, 0% country tokens)"]
        AIF["aifina-assets (assets_repo) · aifina-docs (primary_print) · aifina-ledger · aifina-tax · aifina-treasury (GL/forecast/budget) · aifina-analytics (BFO engine) · aifina-config-{payroll,construction,holding,trade,marketplaces}"]
    end

    subgraph L2B["Layer B: Declarative .atcp Data / Rules (packs/<iso>/atcp/ — Signed JCS + Ed25519)"]
        DATA["CoA Role Maps · Posting Templates · XSD Schemas · Typst Print Templates · Zero-Float CEL & KS AST · Statutory Calendars/Limits · 58n/IBAN Rule Catalogs · Official Feed Allowlists"]
    end

    subgraph L2C["Layer C: Pure .atcp WASM (packs/<iso>/wasm/ — no_std, 0 I/O, 0 floats, Fuel+Mem+Epoch)"]
        WASM["VAT 76.AV / Books 1137 / Art. 170 · USN KUDIR · OSNO/PBU18 · PSN/AUSN · Payroll 6-NDFL/RSV/EFS-1/Garnishment · Formal XML Compilers (UPD 5.03, BFO 5.11, StatForm, KND) · National Checksums (BIC/INN/UIN)"]
    end

    subgraph L2D["Layer D: Country Transport Plugins (packs/<iso>/transport-* — Thin Outbox & Wire Adapters)"]
        TRANS["FNS TKS (Astral/Kontur) · SFR SEDO · EDO Operators (Diadoc V8, Saby 4-Tuple, GIS EPD, Offline ZIP) · Local Banks (Proxyma, Tochka, T-Bank, Alfa, Modulbank, Sber GOST, VTB FAPI) · SKZI/UKEP (CryptoPro/ViPNet/MChD CPRR) · Art. 54.1 Registry Gateway"]
    end

    L2D --> L0
    L2D --> L1
    L2C -. "WIT ABI (batch prefetch)" .-> L1
    L2B -. "Signed PackData / Catalogs" .-> L0
    L2B -. "Signed PackData / Catalogs" .-> L1
    L1 --> L0
```

### Layer (A): Universal Core & ERP SDK Modules vs Product Core

| Sub-Layer | Target Home | What Moves Here | Strict Boundary Law |
|---|---|---|---|
| **A1 — ERP SDK (`axioma-*`)** | `/home/vostrikov/projects/packages/erp-sdk/crates/` *(staged via Wave 0 in-place decoupling first)* | - `axioma-ports`: `DualDbSqlTx`, `DocumentSigningPort`, `EdoOperatorPlugin`, `BankProviderPlugin`, `IntegrationWebhookPort`<br>- `axioma-edo`: envelope lifecycle, cursor sync worker, cutoff/roaming policy traits, custody replication<br>- `axioma-banking`: statement import/dedup/OAuth fence, draft-only `HumanActorProof` payment workflow, BEC payee preflight framework, acquiring reconciliation engine, webhook verifier<br>- `axioma-integrations`: unified external ingestion/outbox hub, sibling launch/JTI replay guard, canonical cross-product fact bus, cursor scheduler<br>- `axioma-archive`: WORM document sealing, retention horizon engine, restamp outbox drainer<br>- `axioma-ocr`: ClamAV receipt verification, isolated Docling/tabular intake, XPIA-sanitized draft persistence<br>- `axioma-content-watch`: clean-room dual-reader regulatory/rule watch (`law_watch` + `law_watch_worker` parameterized by allowlisted hosts & polygon binary)<br>- `axioma-submission`: generic `Queued -> Claimed/Sent -> Acknowledged` fenced submission orchestrator + deadline/demand tracking FSM | Passes all 5 Boundary Law tests: Rule of Three (`>= 3` verticals), `0` product names, `0` country tokens, `#![forbid(unsafe_code)]`, `0` direct DB driver deps in Tier 0/2. |
| **A2 — AiFina Product Core (`aifina-*`)** | `crates/aifina-rs/crates/` & `configs/*` | Accounting/vertical orchestration misplaced in `packs/ru/connector`:<br>- `assets_repo/*` → `aifina-assets` (storage adapter)<br>- `primary_print.rs` → `aifina-docs`<br>- `bfo/{mod,projection}.rs` → `aifina-analytics` / `aifina-ledger`<br>- `bank/{forecast,treasury_requests,treasury_shield,acquiring/journal}.rs` → `aifina-treasury` (GL/cashflow/budget domain)<br>- `procurement/`, `construction/`, `holding/`, `earnings/`, `payroll_*`, `marketplaces/intake.rs` → respective `aifina-config-*` / `aifina-bridges` crates (parameterized by `.atcp` policy payloads). | Accounting, GL, statutory payroll, and vertical financial logic. Strictly `0` country tokens in `aifina-*` core; country parameters load from signed `.atcp`. |

### Layer (B): Declarative `.atcp` Data / Rules (`packs/<iso>/atcp/`)

All static rules, mappings, schemas, calendars, and templates are **pure data** packaged inside Ed25519-signed RFC 8785 JCS `.atcp` archives (loaded from DB `tax_pack_install` / `pack_install`, never hardcoded in Rust):

- **CoA & Posting Templates:** account role maps (`coa_profile.json`, `rsbu_94n_baseline.jcs.json`), structured posting templates for VAT, USN, OSNO, payroll, acquiring (`57.03` / `425-FZ` commission rules), construction (`PBU 2/2008`), holding VGO, catering, and procurement.
- **Schemas & Print Assets:** official XSD schemas (`knd1151001_5_12.xsd`, `NO_BUHOTCH 5.11`, `UPD 5.03`, `UKD 5.02`, `US 1999..4003`, `FTS StatForm PP-891`, `6-NDFL`/`RSV`/`EFS-1`, `MChD 003`) and Typst `.typ` print templates (`invoice.typ`, `art54_1_due_diligence_dossier.typ`, `reconciliation_act_501.typ`).
- **Control Ratios & Policies:** Zero-Float Google CEL predicates & `KsRuleAst` (`control_ratios.json`, `payroll_statutory_ks_rules.json`), statutory production calendars & demand response deadlines (`93 NK`, `1165050`), receipt cutoff policy dates (`2027-01-11` US-only cutoff), 58n budget payment box catalogs (`payment_58n_rules.json`), bank statement categorizer KBK/account rule tables (`payroll_catalog.json`), official `law_watch` source host allowlists (`publication.pravo.gov.ru`, `nalog.gov.ru`, etc.) & TLS pins.
- **Release & Golden Verification:** `golden_tests/*.json`, `coverage_registry.json`, `onboarding_presets.json`, `regional_*.json`.

### Layer (C): `.atcp` WASM (`packs/<iso>/wasm/`)

Pure `no_std` deterministic WebAssembly Component Model modules executed inside `axioma-wasm-host` (`Wasmtime =51.0.1`, WASI 0.2 `p2`, `0` network, `0` filesystem, `0` floats, `Fuel + Mem + Epoch` bounded) using **batch prefetch**:

- **Tax & Statutory Engines:** VAT 2026 (`76.AV` advance open/clear/rebook/reclassify/unallocate planners, Books 1137 / PP No. 26 4-date cutoff, 3-year deduction cap, Section 3 ruble rounding, Art. 170 5% proportion), USN KUDIR (`cash`, `lot`, `asset_quarter`, `vat_cut`, thresholds), OSNO 25% + PBU 18/02 + FIFO loss pools, PSN/AUSN/local taxes, Payroll (`cash_withholding`, `monthly_contributions`, `garnishment`, `6-NDFL`, `RSV`, `EFS-1`), Catering Art. 149 eligibility & turnover rules, EAEU country/TNVED classification.
- **Deterministic Formal Document & XML Compilers (Pure Bytes-In -> Bytes-Out):** `UPD 5.03` / `UKD 5.02` title XML encoder, `UniversalMessage` US XML codec, `BFO 0710099 v5.11` CP1251 XML builder, `FTS StatForm PP-891` UTF-8 XML builder, `ON_DOCNPNO 5.03 / KND 1184076` inventory XML builder, `KND 1165050 / 5.04` demand answer builder, `Reconciliation Act 5.01` XML builder.
- **National Checksum & Field Validators:** `bic_key_515` (20-digit account/corr-account, INN 10/12, UIN), `order_58n_builder` (ENP/VZS/withheld box validation), `ru_preflight_checks` destination validator, `ru_categorizer_rules` fact mapper.

### Layer (D): Country-Specific Transport Plugins (`packs/<iso>/transport-*`)

Strictly **thin, out-of-process or post-commit async wire adapters** implementing `axioma-ports` / `axioma-edo` / `axioma-banking` / `axioma-submission` plugin traits over `EgressPort` (SSRF-safe, TLS-pinned) and `FileCustodyPort`:

| Plugin Crate (`packs/ru/`) | Responsibilities (ONLY Wire/Protocol/SKZI Specifics) | Approx Target LOC |
|---|---|---:|
| `packs/ru/transport-edo` | `DiadocV8Plugin`, `Saby4TuplePlugin`, `GisEpdPlugin`, `OfflineZipPlugin`, `RuUsCutoffPolicy` (loads cutoff date from `.atcp`) | ~600 LOC |
| `packs/ru/transport-bank` | `ProxymaTransport`, `TochkaProfile`, `TBankProfile`, `AlfaProfile`, `ModulbankProfile`, `SberGostProfile`, `VtbCbrFapiPar`, NSPK SBP dynamic QR registration | ~750 LOC |
| `packs/ru/transport-gov` | FNS/Rosstat TKS (`Astral`/`Kontur` endpoints & PDO receipt parsing), SFR SEDO (`10110` insurance case transport), FTS/FNS EAEU submitter, AUSN bank-markup egress relay, Art. 54.1 FNS/EGRUL registry gateway | ~1,100 LOC |
| `packs/ru/transport-skzi` | CryptoPro/ViPNet `CryptoProvider` + `GostSignerPort` (wrapping `aifina-crypto-gost`), `MChD 003` CPRR registry request & mandate verification, `UkepRuntime` split-signature/challenge ceremony | ~1,000 LOC |
| `packs/ru/pack-builder` *(dev/CI tooling)* | `build_atcp_pack`, `release_candidate/*` candidate assembly, `verification.rs` offline TUF release verification | ~700 LOC |

**Net Effect:** `packs/ru/connector` shrinks from **37,235 LOC** of entangled monolith down to **~4,150 LOC** across 5 single-purpose crates, while **zero core crates** (`aifina-store-{pg,sqlite}`, `aifina-api`, `aifina-client-bridge`) import `packs/ru/*` directly — only the top-level product binary composition root (`aifina-server`, `aifina-desktop-shell`) registers enabled country transport plugins at startup!

---

## 3. Shared Ecosystem Architecture: Multi-Product Business / Venue Topology

A single real-world business (for example, a restaurant group running a **Hospitality/POS vertical** for dining/kitchen/delivery AND an **Accounting/Tax vertical** for statutory ledger/VAT/payroll/reporting — plus 5–10 future verticals such as CRM, WMS, HR, Construction, Field Service) must operate as **one cohesive ERP workspace** on top of `erp-sdk` (`axioma-*`), with **zero product names inside Layer 0**.

```mermaid
flowchart TB
    subgraph VENUE["One Legal Entity / Venue Workspace (Same TenantId + OrgId + DirectionId)"]
        direction LR
        UI_FL["Thin Flutter Native Apps (POS / Desktop / Mobile)<br/>Shared axioma_flutter_ui (AxFormRenderer, AxDataGrid, AxPersonaShell)"]
        UI_WEB["Thin React 19 Web Apps (Backoffice / Portal / Studio)<br/>Shared @axioma/web-ui"]
    end

    subgraph PRODUCTS["Layer 1 Vertical Products (Zero Cross-Product Core Coupling)"]
        P_ACC["Accounting Vertical<br/>(Ledger, Tax/.atcp, Assets, Treasury GL, Statutory Reports)"]
        P_POS["Hospitality / POS Vertical<br/>(120 FPS Offline POS, KDS, Recipes/BOM, Hall, Delivery)"]
        P_OTH["Future Verticals (CRM / WMS / HR / Construction / OEMs)"]
    end

    subgraph SDK["Layer 0: Shared ERP SDK (axioma-* — 0 Product Names, 0 Country Tokens)"]
        ID["Identity, Tenancy & AuthZ<br/>axioma-org (TenantId/OrgId/RefDirection/ExtIdentityLink)<br/>axioma-parties · axioma-authz (Federated AbilityCatalog + StaffEpoch + Sibling JTI)"]
        DATA["Dual-DB & Shared Operational Core<br/>axioma-schema-gen (Composable SchemaModule) · axioma-store-{pg,sqlite} · axioma-stock (FIFO/AVCO)"]
        EXT["Shared External Integrations Plane<br/>axioma-edo · axioma-banking · axioma-integrations (Canonical Fact Bus + Webhooks + Outbox)<br/>axioma-archive (WORM) · axioma-ocr · axioma-content-watch"]
        PLAT["Shared Platform Plane<br/>axioma-studio (Managed Forms 2.0 + cst_* + Module Links)<br/>axioma-licensing (.axlic Multi-Product Slots + ControLLM)<br/>axioma-partners · axioma-marketplace · axioma-wasm-host · axioma-launcher"]
    end

    subgraph COUNTRY["Layer 2: Pluggable Country Packs (packs/<iso>/*)"]
        PK_RU["packs/ru: .atcp + .wasm + transport-{edo,bank,gov,skzi} + ru-horeca (KKT/EGAIS/Mercury)"]
        PK_AE["packs/ae: .atcp + .wasm + transport-{peppol-ae,uae-bank}"]
        PK_EU["packs/eu: .atcp + .wasm + transport-{peppol-as4,psd2-openbanking}"]
    end

    VENUE --> PRODUCTS
    PRODUCTS --> SDK
    EXT --> COUNTRY
    P_ACC -. "Tax .atcp/.wasm" .-> COUNTRY
    P_POS -. "Fiscal/Local HW Pack" .-> COUNTRY
```

### 3.1 How Each Platform Pillar Is Shared Without Product-Name Leaks

| Shared Pillar | Layer 0 Mechanism (`axioma-*`) | How Multiple Products Share It for One Business / Venue | Clean Core Guarantee |
|---|---|---|---|
| **1. Tenancy & Org Topology** | `axioma-org` (`TenantId`, `OrgId`, `RefDirection` as venue/branch/cost-center, `ExtIdentityLink`), `axioma-parties` (shared Business Partner registry: suppliers, landlords, employees, B2B customers). | One restaurant legal entity = one `OrgId`; each physical outlet/kitchen/dark-kitchen = one `RefDirection`. Both POS and Accounting resolve the **exact same `OrgId`, `RefDirection`, `PartyId`, and `StockId`**. | Zero `resto_*` or `ledger_*` tables in `axioma-org`/`axioma-parties`; venues are generic `RefDirection` nodes with declarative attributes. |
| **2. AuthZ & Seamless Cross-Product Navigation** | `axioma-authz` (`Pdp`, `AbilityCatalog` registry namespaced by `<domain>.<resource>.<action>`, `StaffEpochRevoker <1s`, `HumanActorProof`, `DualControlStore`) + `axioma-integrations::sibling` (`X-Axioma-Sibling-Token`, signed JTI single-use replay table). | A venue manager or partner accountant authenticated in one vertical opens a screen or triggers a workflow in another vertical via a short-lived signed Sibling Token (`60s` JTI claim) mapped through `Placement` principals and live `staff_epoch`. Revoking a staff member propagates `< 1000 ms` across **all** verticals. | `axioma-authz` registers ability catalogs dynamically at composition root; zero hardcoded accounting or POS role enums in Layer 0. |
| **3. Dual-DB & Schema Composition** | `axioma-schema-gen` (`SchemaModule` trait + `DualDbDdlCompiler`) + `axioma-store-pg` (`TenantTx` 8-GUC + Paired `FORCE RLS`) + `axioma-store-sqlite` (`sqlite3mc 2.7.1`, `StorageSafetyGate`, `seal.jcs`, Delta-Pull). | **Deployment Flex:** Products can deploy **co-located in one PG cluster** (one `axioma.*` schema with registered `AxiomaCoreSchema + VerticalASchema + VerticalBSchema`, zero cross-product FK locks — linked via `PrefixedUlid` + `Module Links`) OR **as independent databases** connected through `axioma-integrations` Outbox/Webhook Fact Bus. Offline edge nodes (e.g., POS terminal or desktop workstation) compile only their registered `SchemaModule` slice into encrypted SQLite. | `axioma-schema-gen` ships only platform baseline tables (`core_*`, `authz_*`, `cmd_receipt`, `sys_outbox`, `cst_*`, `studio_*`, `edo_*`, `bank_*`, `integ_*`). |
| **4. Shared EDO (`axioma-edo`)** | Single per-`OrgId` mailbox registry, lossless sync worker, WORM `FileCustodyPort`, and `EdoOperatorPlugin` pool. | A single supplier e-invoice (e.g. food delivery UPD/e-invoice) arrives **once** in the venue's EDO box. `axioma-edo` stores the immutable raw XML + signature in `FileCustodyPort` and emits a canonical `edo.document.received` fact on `axioma-integrations`. The Hospitality vertical consumes it to create a kitchen goods receipt (`axioma-stock` FIFO lot); the Accounting vertical consumes the exact same `CustodyBlobRef` to book AP & VAT purchase book! | `axioma-edo` never imports accounting GL or kitchen recipe types; it speaks only envelopes, custody refs, and canonical outbox events. |
| **5. Shared Banking (`axioma-banking`)** | Single per-`OrgId` bank connection & OAuth refresh-fenced sync pool, 5-level `StatementDedup`, draft-only `HumanActorProof` payment queue, and acquiring reconciliation engine. | Bank statements and acquiring slip registries are fetched **once per bank account** (preventing OAuth refresh-token races and provider rate-limit bans). Acquiring slips match POS shift closures (`OperationalShiftClosed` fact); payment drafts created by procurement/venue managers enter the unified BEC-guarded `HumanActorProof` approval queue; Accounting consumes settled statements for GL posting and cashflow forecasting. | `axioma-banking` owns bank connections, statement normalization, draft upload guard, and generic matching; GL posting rules stay in the Accounting vertical. |
| **6. Shared External Integrations Hub (`axioma-integrations`)** | Unified inbound webhook verifier, cursor-based polling runtime, canonical cross-product fact bus (`sys_outbox` + typed schema contracts), circuit breaker, and `EgressPort`. | External channels (delivery aggregators, marketplaces, payment gateways, fiscal/EGAIS hardware gateways, CRM/billing) publish into one audited integration bus. Each vertical subscribes to canonical fact topics (`operational.shift.closed`, `inventory.goods_received`, `commerce.order.settled`, `hr.attendance.approved`) without point-to-point spaghetti. | Replaces hardcoded `aifina-bridges/{airesto,flexcrm,agelto,billium}` coupling with open, schema-versioned `IntegrationProfile` contracts (`urn:axioma:fact:*`). |
| **7. Studio 2.0 & Thin UIs** | `axioma-studio` (`UiSchemaV2`, `FormSession`, `cst_*`, `Module Links`, `PublishGatekeeper` SPI) + `axioma_flutter_ui` + `@axioma/web-ui`. | Custom fields (`cst_*`) added by a business to `Party` or `Item` appear automatically in both POS back-office and Accounting screens; `Module Links` correlate a POS shift or CRM deal to its Accounting invoice without cross-product DDL migrations. | `axioma-studio` exposes `DomainCalculator` and `PublishGateValidator` SPIs; zero hardcoded vertical screens. |
| **8. Licensing & Partners** | `axioma-licensing` (`.axlic` 3-plane envelope, `OperationClassifier` SPI, `ControLLM` credit leases) + `axioma-partners` (multi-org operator console, `OklchBrandCompiler`). | One `.axlic` envelope can grant multi-product module entitlements (`installed_modules: BTreeMap<String, ModuleGrant>`) and a shared `ControLLM` AI credit pool for the tenant. Franchise operators and outsourcing firms manage all verticals from one white-labeled Partner Console. | No closed product enum in `.axlic`; module keys and delivery channels are open strings validated by each vertical's `OperationClassifier`. |

---

## 4. Dependency Direction Invariants (Target State)

After executing the Pre-Pass2 Unification cards (`03-EXECUTION-CARDS-PRE-PASS2.md`), the workspace DAG obeys four machine-verified invariants (enforced by `axioma-ci` Kahn's algorithm + Clean Core token ban):

1. **Zero Core-to-Pack Edges:** Neither `axioma-*` nor `aifina-{core,ports,authz,schema-gen,store-pg,store-sqlite,api,client-bridge,ledger,tax,assets,treasury,docs}` may list `packs/*` in `[dependencies]`. Only composition binaries (`aifina-server`, `aifina-desktop-app`) and integration test harnesses compose `packs/<iso>/transport-*`.
2. **Zero Cross-Store Edges:** `axioma-store-pg` never depends on `axioma-store-sqlite` (and vice versa); Dual-DB SQL handlers depend strictly on `axioma_ports::DualDbSqlTx`.
3. **Zero Tax-Port Leakage:** Non-tax crates (`axioma-edo`, `axioma-banking`, `axioma-archive`, `axioma-ocr`, `aifina-assets`) never import `aifina-tax`; they use `axioma_ports::DualDbSqlTx` and `axioma_ports::PackCatalogPort`.
4. **Strict 4-Layer Pack Separation:** Inside `packs/<iso>/`:
   - `atcp/` contains **0** `.rs` runtime files (pure signed data/XSD/Typst/CEL/JSON).
   - `wasm/` is `#![no_std]` with **0** I/O, **0** floats, **0** `tokio`/`reqwest`/`sqlx`.
   - `transport-*` contains **0** tax-rate tables, **0** GL posting math, **0** direct SQLite/PG drivers (uses `axioma-edo`/`axioma-banking`/`axioma-submission` traits + `EgressPort` + `FileCustodyPort`).
