# External Integrations, EDO Core & Banking Core in ERP SDK (`axioma-*`)

> **Status:** Architecture Specification (Pre-Pass2 Design — Zero Code Modified)  
> **Target Crates (`erp-sdk` v2 Tier 0 & Tier 2):** `axioma-ports` (extensions), `axioma-edo`, `axioma-banking`, `axioma-integrations`  
> **Non-Negotiable Laws:** `#![forbid(unsafe_code)]`, `0` product names, `0` country tokens, `i64` minor money (`WireMoney` on wire), RFC 8785 JCS, `HumanActorProof` for all external legal/bank mutations, **Money Execution Ban (0 auto-debit)**, `INV-NO-IO-IN-TX` (strictly 2 short DB transactions surrounding async network/custody I/O).

---

## 1. Architectural Rationale & Tier Placement

In `erp-sdk` v2 (`REFACTORING-PLAN-V2.md` §4.1), external business connectivity belongs to **Tier 2** (Universal ERP Platform Domains) backed by **Tier 0** traits in `axioma-ports`:

```text
Tier 0 (axioma-ports):
  DualDbSqlTx · EgressPort · FileCustodyPort · DocumentSigningPort · MandateVerifierPort · XsdValidator · OcrPort

Tier 2 (Universal External Connectivity Plane — 0% DB drivers, 0% HTTP servers, 0% country/product tokens):
  ├── axioma-integrations  (Inbound Webhooks, Polling Cursors, Fenced Outbox Delivery, Sibling JTI Admission, Canonical Fact Bus)
  ├── axioma-edo           (Generic EDO Envelope FSM, Roaming Planner, Cutoff Policy SPI, 2-TX Sync Worker, Offline ZIP)
  └── axioma-banking       (Statement Parser SPI, 5-Level Dedup, OAuth Refresh Fence, Draft-Only Payments, BEC Preflight, Acquiring Recon)

Layer 2 (Pluggable Country & Rail Plugins — Registered ONLY at Product Composition Root):
  ├── Global Rails:    axioma-edo-peppol-as4 · axioma-bank-iso20022 · axioma-bank-openbanking
  └── Local Packs:     packs/ru/transport-{edo,bank,gov,skzi} · packs/ae/transport-{peppol-ae,uae-bank} · packs/kz/...
```

### Shared Tier-0 Prerequisite: `axioma_ports::sql::DualDbSqlTx`

Lifted from live `aifina_tax::ports::TaxStorePort` + `packs/ru/connector/src/vat/row_codec.rs`, `DualDbSqlTx` lets `axioma-edo`, `axioma-banking`, `axioma-integrations`, `axioma-archive`, and `axioma-ocr` share **single-source Dual-DB SQL** across `axioma-store-pg` (`TenantTx` with 8-GUC + `FORCE RLS`) and `axioma-store-sqlite` (`LocalImmediateTx`) with zero dependency on `sqlx`, `rusqlite`, or `aifina-tax`:

```rust
pub trait DualDbSqlTx: Send {
    fn lock_entity<'a>(&'a mut self, org_id: &'a OrgId, entity_key: &'a str)
        -> BoxFuture<'a, Result<(), ProblemDetails>>;
    fn query_rows<'a>(&'a mut self, sql: &'a str, params: Vec<SqlParam>)
        -> BoxFuture<'a, Result<Vec<SqlRow>, ProblemDetails>>;
    fn execute<'a>(&'a mut self, sql: &'a str, params: Vec<SqlParam>)
        -> BoxFuture<'a, Result<u64, ProblemDetails>>;
}
```

---

## 2. `axioma-edo` — Generic Electronic Document Interchange Core

### 2.1 Domain Model & Envelope State Machine

`axioma-edo` generalizes the battle-tested mechanics currently inside `packs/ru/connector/src/{edo_commands,edo_sync_worker,universal_message_cutoff_policy,offline_zip_edo_adapter,ukep/mod}.rs` into a jurisdiction-agnostic EDO engine.

```mermaid
stateDiagram-v2
    [*] --> Draft
    Draft --> Queued : stage_outbound (TX1 + sys_outbox)
    Queued --> Claimed : claim_for_dispatch (TX2a)
    Claimed --> Sent : operator_post_ok (TX2b)
    Claimed --> ReconcileUnknown : network_timeout / crash
    ReconcileUnknown --> Sent : lookup_delivery_receipt_found
    ReconcileUnknown --> FailedRetryable : confirmed_not_received
    Sent --> DeliveredOperator : operator_ack
    DeliveredOperator --> CounterpartyReceived : tech_receipt
    CounterpartyReceived --> Accepted : buyer_signed_accept
    CounterpartyReceived --> ClarificationRequested : clarify_ack
    CounterpartyReceived --> Rejected : reject_ack
    [*] --> InReceivedRaw : pull_event + custody_ok
    [*] --> QuarantinedByOperator : operator_410_or_malware_hold
    InReceivedRaw --> MandateHold : mandate_or_sig_check_failed
    InReceivedRaw --> RoutedToConsumers : emit_canonical_fact (edo.document.received)
```

### 2.2 Core Rust Contracts (Strictly Clean Core)

```rust
/// Opaque operator identifier registered at composition root (e.g. "diadoc", "saby", "peppol_as4", "offline_zip").
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct OperatorCode(pub String);

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MailboxId(pub String);

/// Generic technical acknowledgement kind (country plugins map to wire codes:
/// RU US1999/US2007/US2999/US3999, Peppol MLR/IMR, UAE ASP Ack/Reject).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum TechAckKind {
    DeliveryReceipt,
    MandateOrSignatureHold,
    ClarificationRequest,
    Rejection,
    Informational,
    StructuredCustom,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutingPreflight {
    pub counterparty_participant_id: String,
    pub operator_code: OperatorCode,
    pub is_roaming: bool,
    pub max_documents_per_envelope: usize, // e.g. 1 on RU roaming or Peppol single-invoice AS4
}

/// Pluggable jurisdiction/operator receipt cutoff policy (replaces hardcoded RU 2027-01-11 check).
pub trait ReceiptCutoffPolicy: Send + Sync {
    fn receipt_mode_on(&self, operator: &OperatorCode, date: BusinessDate) -> ReceiptMode;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReceiptMode {
    DualLegacyAndStandard,
    StandardOnly,
}

/// Pluggable cryptographic signing & detached signature verification port (Tier 0 in axioma-ports).
/// Country plugins implement this for GOST/CAdES-BES/EA, eIDAS XAdES/PAdES, UAE Pass/PKI, or AS4 XMLDSig.
pub trait DocumentSigningPort: Send + Sync {
    fn profile_id(&self) -> &'static str;
    fn verify_detached<'a>(
        &'a self,
        payload: &'a [u8],
        signature_bytes: &'a [u8],
    ) -> BoxFuture<'a, Result<SignatureVerificationVerdict, ProblemDetails>>;
    fn prepare_sign_challenge<'a>(
        &'a self,
        org_id: &'a OrgId,
        doc_id: &'a DocumentId,
        payload_digest_hex: &'a str,
    ) -> BoxFuture<'a, Result<SignChallenge, ProblemDetails>>;
}

/// SPI implemented by each country/network EDO operator plugin.
pub trait EdoOperatorPlugin: Send + Sync {
    fn operator_code(&self) -> &str;

    fn preflight_routing<'a>(
        &'a self,
        ctx: &'a EdoTransportCtx<'_>,
        mailbox: &'a MailboxId,
        counterparty_participant_id: &'a str,
    ) -> BoxFuture<'a, Result<RoutingPreflight, ProblemDetails>>;

    /// Lossless cursor-based pull. Implementations MUST replicate every payload blob
    /// into `ctx.custody` BEFORE returning `EdoPullBatch` so cursor advances atomically with custody.
    fn pull_events<'a>(
        &'a self,
        ctx: &'a EdoTransportCtx<'_>,
        mailbox: &'a MailboxId,
        cursor: &'a EdoCursor,
        limit: u32,
    ) -> BoxFuture<'a, Result<EdoPullBatch, ProblemDetails>>;

    /// Dispatches a human-approved signed outbound legal document (`ai_forbidden = true`).
    fn send_signed_document<'a>(
        &'a self,
        ctx: &'a EdoTransportCtx<'_>,
        idempotency_id: &'a PrefixedUlid,
        human_proof: &'a HumanActorProof,
        package: &'a OutboundDocumentPackage,
    ) -> BoxFuture<'a, Result<OperatorDispatchReceipt, ProblemDetails>>;

    /// Sends a technological receipt / acknowledgement for an existing envelope.
    fn send_tech_ack<'a>(
        &'a self,
        ctx: &'a EdoTransportCtx<'_>,
        idempotency_id: &'a PrefixedUlid,
        target: &'a EnvelopeRef,
        kind: TechAckKind,
        payload: &'a TechAckPayload,
    ) -> BoxFuture<'a, Result<OperatorDispatchReceipt, ProblemDetails>>;
}
```

### 2.3 Two-Short-TX Custody & Outbox Protocol (`INV-NO-IO-IN-TX`)

Inherited directly from `edo_sync_worker.rs` and hardened as a platform invariant:
1. **TX 1 (Short Read/Claim):** Load `MailboxConfig`, active `EdoCursor` (`expected`), and pending `sys_outbox` work item under org-scoped lock. Release DB connection immediately.
2. **Async Network + WORM Custody (0 DB lock held):**
   - Enforce `HumanActorProofVerifier::verify` + `ActorKind::Human` before `send_signed_document`.
   - Call `EdoOperatorPlugin::pull_events` / `send_signed_document` strictly through `EgressPort` (HTTPS-only, origin-pinned, SHA-256 SPKI pin, RFC 1918 blocked).
   - Write every fetched XML/signature/quarantine receipt into `FileCustodyPort::put_immutable_blob` (WORM) and collect `CustodyBlobRef`s.
3. **TX 2 (Short Atomic Commit):** CAS-verify `cursor == expected`, upsert `edo_envelope` rows referencing durable `CustodyBlobRef`s, advance `edo_mailbox.cursor_jcs`, mark `sys_outbox` event `SENT`, and emit canonical `edo.document.received` / `edo.envelope.status_changed` fact events into `sys_outbox`.

### 2.4 Country Operator Plugin Matrix

| Operator / Network | Plugin Crate | Cursor Model | Roaming / Split Rule | Signing / Validation | Tech Ack Mapping |
|---|---|---|---|---|---|
| **RU Diadoc V8** | `packs/ru/transport-edo` | `{"afterIndexKey": "..."}` | `is_roaming -> 1 doc/envelope` | `packs/ru/transport-skzi` (GOST CAdES + MChD 003) + `packs/ru/wasm` UPD 5.03 | `US1999 / US2007 / US2999 / US3999` + `.atcp` cutoff `2027-01-11` |
| **RU Saby (SBIS)** | `packs/ru/transport-edo` | 4-tuple JSON-RPC cursor | `is_roaming -> 1 doc/envelope` | Same RU SKZI + WASM | Same RU US policy |
| **RU GIS EPD** | `packs/ru/transport-edo` | Event-page cursor | Electronic waybill T1–T6 | RU SKZI + GIS EPD XSD | GIS EPD title acks |
| **Universal Offline ZIP** | `axioma-edo` *(built-in)* | Ordered spool filename cursor | Atomic temp-write + rename | Configurable `DocumentSigningPort` | Detached ack files |
| **EU Peppol AS4** | `packs/eu/transport-peppol` | Access Point message sequence | 1 UBL 2.1 / CII invoice per AS4 SBDH | AS4 WS-Security + EN 16931 Schematron (WASM) | Peppol MLR (`DeliveryReceipt`) / IMR (`Accepted`/`Rejected`) |
| **UAE e-Invoicing (ASP)** | `packs/ae/transport-peppol-ae` | ASP webhook + cursor fallback | 1 PINT AE UBL invoice per envelope | Accredited Service Provider TLS + PINT AE rules (WASM) | Peppol PINT AE MLR/IMR + FTA clearance status |

---

## 3. `axioma-banking` — Generic Banking, Statements, Payments & Acquiring Core

### 3.1 Core Responsibilities & Non-Negotiable Safety Invariants

`axioma-banking` consolidates the universal parts of `aifina-treasury` (`dedup.rs`, `oauth_fencing.rs`, `sync_worker.rs`, `payments/draft_only_enforcer.rs`, `acquiring/{reconciliation_engine,subset_sum_solver}.rs`) and `packs/ru/connector/bank/src/{storage,statement,payment_orders,payment_preflight,acquiring,webhook_verifier}.rs`:

1. **Money Execution Ban (Structural, Compile-Time + Runtime):**
   - `BankProviderPlugin` **never** defines `sign_payment`, `execute_transfer`, or `auto_debit`.
   - The **only** outbound payment mutation is `push_unsigned_payment_draft`, which requires `&HumanActorProof` (`ActorKind::Human`, `ai_forbidden = true`) bound via `OperationProofBinding { org_id, payment_id, ability_key, amount_minor, payee_account }`.
   - Every outbound bank request sets `EgressRequest.enforce_draft_only_payload_guard = true`, stripping any forbidden signature/execution fields at the egress boundary.
2. **BEC (Business Email Compromise) Payee Preflight Quarantine:**
   - Before uploading any draft, `PayeePreflightPort` verifies payee account + routing code against a deployment-managed/independently confirmed snapshot (`RegistryEvidence`). Any mismatch transitions the draft to `BEC_HOLD` (`409` / `axioma.bank.bec_account_quarantined`) requiring out-of-band confirmation.
3. **Single-Writer OAuth Refresh Fencing (`OAuthRefreshFencingCoordinator`):**
   - Because one `OrgId` shares its bank connections across all verticals (POS + Accounting + Treasury), token refresh uses a leased CAS lock (`RefreshLease`) in `bank_connection` so concurrent sync workers never invalidate each other's rotating refresh tokens.
4. **5-Level Deterministic Statement Deduplication:**
   - Handles intraday `PendingHold` entries with `provider_tx_id_mutable = true` (e.g., T-Bank nightly windows or EU Open Banking pending authorizations) promoting cleanly into `PostedSettled` entries without double-counting, keyed by `(connection_id, account_ref, booking_date, amount, direction, external_entry_id / rail_ref / occurrence_seq)`.

### 3.2 Core Rust Contracts (`axioma-banking`)

```rust
/// Jurisdiction-agnostic bank account reference (IBAN, 20-digit domestic, ABA+acct, etc.).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BankAccountRef {
    pub scheme: String,     // e.g. "iban", "ru_acct20_bik9", "us_aba", "ae_iban"
    pub account_no: String, // exact string preserving leading zeroes
    pub routing_code: Option<String>,
}

/// Normalized bank statement line emitted by any global or local bank parser/adapter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedStatementEntry {
    pub external_entry_id: String,
    pub provider_tx_id_mutable: bool,
    pub rail_code: Option<String>,          // e.g. "card_acquiring", "sbp", "sepa_inst", "fps", "swift"
    pub rail_reference: Option<String>,     // RRN / SBP TrxId / EndToEndId / UETR
    pub status: StatementEntryStatus,       // PendingHold | PostedSettled
    pub booking_date: BusinessDate,
    pub amount: Money,                      // unsigned exact i64 minor units
    pub is_credit: bool,
    pub counterparty_name: String,
    pub counterparty_tax_id: Option<String>,
    pub counterparty_account: Option<BankAccountRef>,
    pub purpose: String,
    pub occurrence_seq: u64,
    pub country_ext_jcs: Option<String>,    // opaque JCS for country-specific fields (e.g. RU 58n KBK/OKTMO)
}

/// Pluggable parser for file-based or wire statement formats (ISO 20022 camt.053/054, MT940, 1C, CSV).
pub trait StatementParserPort: Send + Sync {
    fn format_code(&self) -> &str;
    fn parse_batch(&self, raw_bytes: &[u8]) -> Result<NormalizedStatementBatch, ProblemDetails>;
}

/// Pluggable country payment rules & destination validator (RU 58n + 515-P, SEPA pain.001, UAE WPS/IBAN).
pub trait CountryPaymentRulesPort: Send + Sync {
    fn country_code(&self) -> &str;
    fn validate_destination(&self, dest: &BankAccountRef, tax_id: Option<&str>) -> Result<(), ProblemDetails>;
    fn validate_and_enrich_draft(&self, draft: &mut UnsignedPaymentDraft) -> Result<(), ProblemDetails>;
}

/// Pluggable bank / Open Banking / aggregator connector (ZERO auto-debit methods).
pub trait BankProviderPlugin: Send + Sync {
    fn provider_code(&self) -> &str;

    fn fetch_statement<'a>(
        &'a self,
        ctx: &'a BankTransportCtx<'_>,
        connection_id: &'a BankConnectionId,
        account: &'a BankAccountRef,
        period: DateRange,
    ) -> BoxFuture<'a, Result<NormalizedStatementBatch, ProblemDetails>>;

    fn fetch_acquiring_registry<'a>(
        &'a self,
        ctx: &'a BankTransportCtx<'_>,
        connection_id: &'a BankConnectionId,
        settlement_date: BusinessDate,
    ) -> BoxFuture<'a, Result<AcquiringSlipBatch, ProblemDetails>>;

    /// Strictly uploads an unsigned draft (`for-sign` / `CREATED` / `INITIATED`).
    fn push_unsigned_payment_draft<'a>(
        &'a self,
        ctx: &'a BankTransportCtx<'_>,
        connection_id: &'a BankConnectionId,
        human_proof: &'a HumanActorProof,
        draft: &'a ValidatedPaymentDraft,
    ) -> BoxFuture<'a, Result<BankDraftReceipt, ProblemDetails>>;

    /// Optional dynamic instant-pay QR registration (SBP, EMVCo QR, UPI, Pix).
    fn create_dynamic_qr<'a>(
        &'a self,
        _ctx: &'a BankTransportCtx<'_>,
        _connection_id: &'a BankConnectionId,
        _req: &'a DynamicQrRequest,
    ) -> BoxFuture<'a, Result<DynamicQrTicket, ProblemDetails>> {
        Box::pin(async { Err(ProblemDetails::from_code("axioma.bank.capability_unsupported", "dynamic QR unsupported").with_status(501)) })
    }
}
```

### 3.3 Global Rails vs Local Country Banks Composition

| Category | Connector / Parser | Where It Lives | How It Plugs Into `axioma-banking` |
|---|---|---|---|
| **Global Standard Formats** | ISO 20022 `camt.053` / `camt.054` / `pain.001` (draft export), MT940 | `axioma-banking-iso20022` *(optional SDK adapter crate)* | Implements `StatementParserPort` (parsed via `axioma-parser-sandbox` + `axioma-xml-xsd`) & offline draft export. |
| **Global Open Banking Aggregators** | EU PSD2 (Berlin Group / Tink / Yapily), UK Open Banking, US FDX/Plaid | `packs/eu/transport-openbanking`, `packs/us/...` | Implements `BankProviderPlugin` with OAuth2/FAPI PKCE S256 (`axioma-banking::oauth`) + Standard Webhooks ingress. |
| **Local RU Banks & Aggregator** | `Proxyma`, `Tochka`, `T-Bank`, `Alfa`, `Modulbank`, `Sber GOST`, `VTB CBR FAPI` | `packs/ru/transport-bank` | Implements `BankProviderPlugin` + `packs/ru/wasm` (`CountryPaymentRulesPort` for 58n/BIC-515) + NSPK dynamic QR. |
| **Local UAE / MENA Banks** | Lean Technologies, Tarabut, Wio/FAB Open Finance | `packs/ae/transport-bank` | Implements `BankProviderPlugin` + UAE IBAN/WPS rules in `packs/ae/wasm`. |
| **Acquiring & Card/QR Rails** | Card terminals (RRN/AuthCode), Instant QR (SBP/EMVCo), Payment Gateways | `axioma-banking::acquiring` (engine) + rail parsers | `AcquiringReconciliationEngine` matches `AcquiringSlipBatch` (from bank) against `OperationalShiftEvidence` (from POS/e-commerce) using deterministic integer subset-sum solver, then emits `bank.acquiring.reconciled` for Accounting GL posting (`aifina-treasury`). |

---

## 4. `axioma-integrations` — Generic External Integrations Hub & Cross-Product Fabric

### 4.1 The Problem Solved: One Business, Many Verticals, Zero Point-to-Point Spaghetti

Without a shared integration hub in Layer 0, connecting a **Hospitality/POS vertical** (registers, delivery aggregators, kitchen suppliers, fiscal printers) with an **Accounting vertical** (GL, VAT, treasury, payroll, marketplaces) produces fragile product-coupled bridges (like today's `aifina-bridges/src/{airesto,flexcrm,agelto,finbridge}.rs`).

`axioma-integrations` replaces product-named bridges in Layer 0 with **four universal building blocks**:

```mermaid
flowchart LR
    subgraph EXT["External World (Per OrgId / RefDirection)"]
        WH["External Webhooks<br/>(Banks, Delivery Aggregators, Marketplaces, CRM, Payment Gateways)"]
        POLL["Polling APIs<br/>(Seller Reports, Supplier Portals, Govt Registries)"]
        HW["Edge / Local Gateways<br/>(Fiscal KKT, Scales, Label Printers, EGAIS/Track&Trace)"]
    end

    subgraph HUB["axioma-integrations (Tier 2 ERP SDK — 0 Product Names)"]
        ING["1. Inbound Webhook & Quarantine Gateway<br/>HMAC/Ed25519 Verify · Replay Guard · Idempotency Key · ClamAV/Sandbox"]
        CUR["2. Cursor Polling Scheduler<br/>Per-Connection Cursor CAS · Rate-Limit Backoff · OAuth Fence"]
        BUS["3. Canonical Cross-Product Fact Bus<br/>sys_outbox · Schema-Versioned JCS Facts (urn:axioma:fact:*) · ExtIdentityLink"]
        OUT["4. Fenced Outbox Delivery & Circuit Breaker<br/>Inspect -> Claim -> Send/Lookup -> Ack · TLS-Pinned EgressPort"]
        SIB["5. Sibling Session & Authority Admission<br/>X-Axioma-Sibling-Token · 60s Single-Use JTI · Live staff_epoch Check"]
    end

    subgraph CONS["Vertical Subscribers (Same TenantId + OrgId + RefDirection)"]
        V1["Hospitality / POS Vertical"]
        V2["Accounting / Finance Vertical"]
        V3["WMS / CRM / HR / OEM Verticals"]
    end

    WH --> ING --> BUS
    POLL <--> CUR --> BUS
    HW --> ING
    BUS --> V1 & V2 & V3
    V1 & V2 & V3 --> BUS
    BUS --> OUT --> POLL
    V1 <-. "Sibling Launch" .-> SIB <-.-> V2
```

### 4.2 Canonical Cross-Product Fact Contracts (Replacing Hardcoded Product Names)

Every cross-vertical integration speaks **open, schema-versioned canonical facts** (`urn:axioma:fact:<domain>.<event>@v1`) serialized as RFC 8785 JCS with exact `WireMoney` (`{"minor":"...","currency":"..."}`), `QtyMicro` / `QtyScaled11` strings, `OrgId`, `RefDirection` (venue/branch), and `ExtIdentityLink`:

| Canonical Fact Topic (`urn:axioma:fact:*`) | Replaces Legacy Product-Coupled Module | Typical Producers | Typical Subscribers |
|---|---|---|---|
| `operational.shift.closed@v1` | `aifina-bridges/src/airesto/shift.rs` + `shift_close.rs` | POS / Hospitality / Retail register | `axioma-banking::acquiring` (matches slips), Accounting (posts shift revenue/VAT), Analytics |
| `inventory.consumption.committed@v1` | `aifina-bridges/src/airesto/kitchen.rs` | Hospitality TTK / Manufacturing / WMS | `axioma-stock` (FIFO lot write-off), Accounting (COGS journal) |
| `edo.document.received@v1` | Direct `edo_sync_worker` -> accounting coupling | `axioma-edo` | Hospitality/WMS (goods receipt intake), Accounting (AP & VAT purchase book), `axioma-archive` |
| `bank.statement.settled@v1` | Direct `bank/statement` -> ledger coupling | `axioma-banking` | Accounting (GL posting & AR/AP clearing), Treasury (cashflow forecast), Billing/CRM (invoice paid) |
| `bank.acquiring.reconciled@v1` | `packs/ru/connector/src/catering/bank.rs` | `axioma-banking::acquiring` | Accounting (`aifina-treasury` GL 57.03 / fee posting), Venue Cockpit (discrepancy alert) |
| `commerce.settlement_report.ingested@v1` | `packs/ru/connector/src/marketplaces/intake.rs` | Marketplace / Delivery Aggregator connectors | Accounting (`configs/marketplaces` seller tax), Hospitality (aggregator payout recon) |
| `billing.capture.admitted@v1` | `aifina-bridges/src/finbridge/*` | External Billing / SaaS / Payment Platforms | Accounting (deferred revenue, advances, credit notes) |
| `hr.attendance.approved@v1` | `aifina-bridges/src/sibling/attendance.rs` | POS Shift Timeclock / HR / Workforce | Accounting (`configs/payroll` accrual & payout) |
| `crm.deal.milestone_reached@v1` | `aifina-bridges/src/flexcrm/*` + `sibling/deal.rs` | CRM / Construction / Project Management | Accounting (invoicing, advance lock, PBU 2/2008 progress), Procurement |

### 4.3 Concrete End-to-End Walkthrough: One Restaurant / Venue Running POS + Accounting

Consider **LLC "Bistro North"** (`org_01J...`) operating **3 dining venues** (`dir_venue_1`, `dir_venue_2`, `dir_venue_3`) on the Axioma platform:

1. **Supplier Food Delivery via Shared EDO (`axioma-edo` + `axioma-stock` + `axioma-integrations`):**
   - Food supplier sends a signed e-invoice (UPD 5.03 in RU, or Peppol PINT AE in UAE) to `org_01J...`'s single registered EDO mailbox.
   - `axioma-edo` pulls it **once**, verifies signature & mandate via the active country plugin, stores raw XML + detached signature in WORM `FileCustodyPort`, and emits `edo.document.received@v1` tagged with `direction_id = dir_venue_1`.
   - **Hospitality/POS vertical** receives the fact, matches supplier SKU aliases (`ExtIdentityLink`), and books ingredient lots into shared **`axioma-stock`** FIFO inventory so kitchen TTK recipes immediately update real-time food cost.
   - **Accounting vertical** receives the **same** `CustodyBlobRef` and `DocumentId`, posts balanced AP + input VAT entries (`aifina-ledger` + `aifina-tax`), and schedules the supplier due date in treasury—**zero double entry, zero duplicate EDO sync**.
2. **Daily POS Shift + Delivery Aggregators + Acquiring (`axioma-integrations` + `axioma-banking`):**
   - Venue 1 closes its shift (cash + card terminals + instant QR + delivery aggregator orders). The offline-capable POS terminal syncs via `axioma-store-sqlite` Delta-Pull and publishes `operational.shift.closed@v1` containing exact integer tender totals, refunds (with original RRN), and acquiring/QR slips.
   - Next morning, `axioma-banking` pulls the venue's bank statement & acquiring slip registry **once** (fenced by `OAuthRefreshFencingCoordinator`, deduped by 5-level `StatementDedup`).
   - `axioma-banking::acquiring` reconciles the bank's net settlement deposit against the exact POS shift slips + aggregator commission reports using the integer subset-sum solver and publishes `bank.acquiring.reconciled@v1`.
   - **Accounting vertical** posts the exact revenue, funds-in-transit clearing, acquiring commission, and catering tax rules (`.atcp` + `.wasm`) automatically, while flagging any missing RRN slip in both the Venue Manager's and Accountant's shared `AxPersonaShell`.
3. **Supplier Invoice Payment (`axioma-banking` + `axioma-authz`):**
   - Venue manager approves the supplier delivery; Accounting stages a payment request against the venue budget.
   - `axioma-banking` runs `CountryPaymentRulesPort` + `PayeePreflightPort` (BEC quarantine check).
   - Finance director completes MFA (`HumanActorProof` bound to exact amount + payee account) -> `axioma-banking` pushes an **unsigned `for-sign` draft** via `packs/<iso>/transport-bank` -> director signs inside their bank app -> settled debit flows back on the next statement pull and closes AP automatically.
4. **Seamless Cross-Product UX (`axioma-integrations::sibling` + `axioma-studio`):**
   - Clicking *"Open Accounting Voucher"* inside the Venue Backoffice passes a `60s` single-use `X-Axioma-Sibling-Token` verified by `SiblingAdmission` against live `staff_epoch`, opening the exact Managed Forms 2.0 screen rendered by shared `@axioma/web-ui` / `axioma_flutter_ui` with zero re-login and full RLS/FLS enforcement.

---

## 5. Dual-DB Baseline Schema Additions (`axioma-schema-gen`)

`axioma-schema-gen` adds three small, clean, product-agnostic `SchemaModule`s (compiled to identical PG 19 Paired `FORCE RLS` + SQLite 3.54 `STRICT` DDL):

- **`AxiomaEdoSchema`:** `edo_mailbox`, `edo_envelope`, `edo_sign_challenge`
- **`AxiomaBankingSchema`:** `bank_connection` (with `refresh_lease_*` fencing columns), `bank_statement_entry` (with 5-level dedup unique key + `provider_tx_id_mutable`), `bank_payment_draft` (strictly unsigned statuses + `bec_hold_reason`), `bank_acquiring_match`
- **`AxiomaIntegrationsSchema`:** `integ_webhook_receipt` (replay/idempotency window), `integ_poll_cursor`, `integ_sibling_jti_claim`, `integ_fact_subscription` (all sharing existing `sys_outbox` + `cmd_receipt` + `ext_identity_link`).
