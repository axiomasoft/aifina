# 03 — Pre-PASS-2 Architectural Audit: Blindspots, Risks & Freeze Contracts

> **Source synthesis**: `Аудит архитектуры AiFina - Google Gemini.html` (as of **December 2026**; accounts for PG 19.0 released 2026-11-19, 152-FZ 2025–2026 amendments, RU VAT 22% / UPD 5.03, KZ Tax Code VAT 16%, AE PINT AE starting 2027-01-01).
> **Core verdict**: Before launching parallel PASS-2 streams over the PASS-1 (`FAST_CORE`, ~353 tables) baseline, freeze **8 P0 contracts** in a sequential **Wave 0** (1–1.5 wks, 2–3 tech leads) to prevent cascading schema rewrites and merge bottlenecks.

---

## 1. Multi-Country & Multi-Currency Holding Blindspots (`RU`, `AE`, `KZ`, `BY`)

### 1.1. Money Arithmetic, FX Precision & JS Number Trap
- **Hidden assumptions broken**: `BHD`/`KWD` use **3 decimal places** (`10 BHD = 10,000` minor units); `JPY` uses **0**. SQLite `REAL` (`f64`) causes binary float drift; PG `money` depends on `lc_monetary` and lacks currency code; single fixed `10^-8` `i64` overflows on `KZT` holdings; JS `Number` (`IEEE-754 f64`) loses precision above `2^53 = 9.007 × 10^15`.
- **3-Tier Money Contract**:
  1. **Compute**: All intermediates (`price × qty × fx_rate × tax_rate`) in `i128` (checked) or high-precision decimal until final doc/currency rounding.
  2. **Storage**: PG19 uses `NUMERIC(28, 8)` + `currency_code CHAR(3)` (`FxRate` min `NUMERIC(20, 10)`); `SQLite3MC STRICT` stores posting amounts as `INTEGER` in **native currency minor units** (`10^-3` for `BHD`/`KWD` → headroom `9.22 × 10^15`, keeps native `SUM()`), and unit prices/high-precision FX rates as canonical decimal `TEXT`.
  3. **Wire (OpenAPI / REST / WS / React 19)**: **Every** `Money`, `Decimal`, `Quantity`, and `FxRate` serialized strictly as **canonical string** (`"1234.560"`, `"3.672500"`).

### 1.2. Jurisdiction Divergence Matrix
| Aspect | RU (`packs/ru`) Hidden Assumption | AE (`packs/ae`) | KZ (`packs/kz`) | BY (`packs/by`) | Pre-PASS-2 Contract Requirement |
|---|---|---|---|---|---|
| **Tax IDs & Groups** | INN + KPP (1:1 per org) | **TIN ≠ TRN**: each LE has own TIN & Peppol endpoint, but **VAT Tax Group** shares **1 TRN across N LEs** | BIN/IIN (12 digits, 2-stage mod-11); foreign LE can get BIN without tax residency | **UNP (9 chars)**; individuals can have Latin letters (`MA1953684`); branches have own UNP; no public MNS checksum formula | Drop `UNIQUE(tax_id)` on `organizations`; add `party_identifiers(scheme, value, is_group_shared)` + temporal `tax_group_memberships`; soft-warn UNP against MNS registry |
| **Bank Details** | BIK + settlement account | Mandatory IBAN & bank account per exact LE for EmaraTax | IIK = **20-char IBAN** (`KZ` + 2 MOD97 + 3 bank + 13 acct) + BIK | IBAN (ISO 13616: 15–34 chars globally) | Polymorphic `BankAccountScheme` (`RU_BIK_ACC`, `IBAN_ISO13616`, `SWIFT_CORR`) |
| **Fiscal Year & TZ** | Fixed Jan 1 – Dec 31 (12 mo) | Any 12-mo FY; **first Corporate Tax period for new LE is 6–18 months** (Art. 57 Law 47/2022, CTP003) | Jan 1 – Dec 31; **single UTC+5** (since 2024-03-01) — `31st 23:59 UTC` shifts to next month in IS ESF | Jan 1 – Dec 31 (UTC+3) | Remove hardcoded `year/quarter` in `aifina-ledger`; add `FiscalCalendar`, `AccountingPeriod(start, end, kind)`, `entity_timezone` |
| **VAT (2026), FX & Rounding** | From 2026-01-01 (425-FZ): **22%** (`22/122`), 10%, 0%, USN 5/7% (20M ₽ threshold); return = whole rubles (Art. 52 §6), SF/UPD = kopeks | 5%, 0%, Exempt; fils (2 dec, half-up); **FX invoices require AED totals & VAT using full 6-dec CBUAE rate unrounded** (`3.672500`, `0.003486`, 18:00 cutoff) | From 2026-01-01: **16%** (`16/116`), 5% med (10% in 2027), 10% print, 0%; 10k MRP = 43.25M ₸; NB RK rate on `D` reflects `D-1` trading | **20%** std, 10%, 0%, 25/26% telecom/data | All thresholds/rates strictly in bitemporal `.atcp`; `FxRate(NUMERIC(20,10), source, published_at)`; `RoundingPolicy` per doc type |
| **Books & Reporting** | Paired `Dr↔Cr` + negative storno; **FSBU 4/2023** (no asset/liability netting; split ≤12 mo debt) | IFRS; **issued e-Invoice cannot be cancelled** (Credit Note only); USD books convert to AED for CT per FTA Decision 13/2023 | Mandatory ESF XML v2.0 clearing (`esf.gov.kz`) + Virtual Warehouse + EI classifier; VAT offset flag before FNO 300.00 | Mandatory ESChF + traceability (`BLRSPT`, updated 2026) | `JournalEntry` supports both paired (`correspondence_group_id`, `is_storno`) & compound M:N IFRS entries; maturity buckets on balances for FSBU 4/2023 |

### 1.3. Consolidation & Search Invariants (`configs/holding`, `aifina-analytics`)
- **IAS 21 Two-Step FX + Per-Entity CTA**: (1) *Remeasurement* (temporal method → P&L) if local book currency ≠ functional currency; (2) *Translation* to group presentation currency (`closing` for A/L, `average`/tx for P&L, `historical` for equity) → **CTA tracked per legal entity** (required for `CTA rollforward` and reclassification to P&L on subsidiary disposal).
- **IFRS 10 IC Isolation & Period Mapping**: Tag IC at entry `(entity_id, ic_partner_entity_id, ic_type)`; book eliminations strictly in separate **`IFRS_ELIMINATION` book** (leave statutory books untouched); link parent/subsidiary via period mapping table (supports up to 3-month reporting date gap per IFRS 10.B93).
- **SQLite vs PG19 Unicode Search Parity**: SQLite `LOWER()`, `UPPER()`, `LIKE`, `COLLATE NOCASE` are **ASCII-only** (break RU Cyrillic, KZ `ә, ғ, қ, ң, ө, ұ, ү, һ, і`, Arabic). Instead of bundling ~25 MB ICU into Desktop, ban `SQLite LOWER()/NOCASE` & `PG ILIKE`; compute deterministic Rust **`search_norm TEXT`** columns (Unicode NFC + case-fold) indexed by B-tree/FTS5 (SQLite) & `pg_trgm` (PG19).

---

## 2. Dual-DB Schema Evolution (`SQLite3MC` ↔ `PG 19`) & Version Skew

### 2.1. DDL Asymmetry & Engine Gotchas
- **PG 19 Zero-Downtime Migrator**:
  - Connect directly on port `5432` (**bypass PgBouncer `6432`** — tx pooling drops session timeouts/advisory locks).
  - Run each DDL in its own tx with `SET LOCAL lock_timeout = '50ms..2s'` + exponential retry/jitter (prevents `ACCESS EXCLUSIVE` lock queue pileups).
  - 2-phase constraints: `NOT VALID` → `VALIDATE CONSTRAINT` (`SHARE UPDATE EXCLUSIVE`, including `NOT NULL` in PG18/19); indexes strictly `CONCURRENTLY` + check `pg_index.indisvalid`.
  - **PG 19.0 specifics**: `JIT` is **off by default** (profile `aifina-analytics`); `max_locks_per_transaction` default doubled to 128 (still double custom limits for 353 tables + partitions); `json_array()` returns `[]` instead of `NULL`; **`UPDATE/DELETE ... FOR PORTION OF` did NOT ship in PG 19.0** (deferred for stability); `REPACK (CONCURRENTLY)` final swap still takes `ACCESS EXCLUSIVE` and requires PK/replica identity.
- **SQLite3MC 4 Traps**:
  1. **12-Step Table Rebuild Cascade**: Changing column type requires 12-step rebuild (`DROP TABLE old`). **`PRAGMA foreign_keys = OFF` is silently ignored inside `BEGIN`** — if still `ON`, `DROP TABLE` triggers `ON DELETE CASCADE` and wipes child ledger tables! Must set `OFF` *before* `BEGIN`, save/recreate indexes & triggers from `sqlite_schema`, check `typeof()` + `PRAGMA foreign_key_check` before `COMMIT`.
  2. **WAL Backup & Windows Locks**: Raw `.db` file copy silently drops `-wal` transactions! Always pre-backup via `VACUUM INTO` (or Online Backup API) + `PRAGMA integrity_check`. Block opening DBs from synced/network folders (OneDrive, Dropbox, SMB/NFS).
  3. **`SQLite3MC` Rekey & Symbol Collision**: `2.4.0+` allows `PRAGMA rekey` in WAL but **reuses `cipher_salt`**; initial encryption still requires non-WAL (`DELETE` mode or `VACUUM INTO`). Guard against transitive `libsqlite3` symbol collision (silently breaks `PRAGMA key`).
  4. **`JSONB` Binary Incompatibility**: SQLite `3.45+` `JSONB` (`BLOB`) is **byte-incompatible** with PG `JSONB`. Sync wire must use RFC 8259 text JSON (`json(col)`).

### 2.2. Version Skew (`Desktop v2.1` ↔ `Cloud v2.2`, N-2 Window)
1. **Expand-Contract across 3 minor releases**: No destructive rename/type-change in 1 release (`Expand` `v2.2` → dual-write/backfill `v2.2–v2.3` → `Contract` `v2.4+` after handshake telemetry confirms 0 `v2.1` nodes).
2. **`_unknown_fields TEXT` + Sparse Deltas**: Prevents `v2.1` clients from stripping new `v2.2` columns (e.g., `ae_peppol_id`) on round-trip.
3. **Append-Only Ledger + `UUIDv7` PKs (`UUIDv4` for secret tokens)**: PG 18/19 native 16-byte `UUIDv7` (SQLite `BLOB(16)`) eliminates B-Tree fragmentation (blog benchmark on 10M rows PG18: `37.3s` vs `84.2s` UUIDv4, **2.2× less WAL**, **90% vs 70%** index leaf density).
4. **No DB Cascades / Suppress Business Triggers on `sync_replay`**: Replace `ON DELETE CASCADE` with soft tombstones; disable balance-recalc triggers during replication replay.

---

## 3. Crypto, E-Signatures & `HumanActorProof` in Hybrid Web/Desktop

- **4 Crypto Landscapes (`SigningProvider`)**:
  - **RU**: CryptoPro CSP, Rutoken ECP, mandatory **MChD 003 (`EMCHD_1`)** delegation chains, cloud Gosklyuch & CryptoPro DSS.
  - **KZ**: NUC RK (GOST 34.10-2015), **NCALayer** (`https://localhost:13579`, updated 2026-09-02 with CAdES/XAdES/PAdES B/T/LT/LTA; Order #522/NK from 2026-09-11 bans sharing director keys).
  - **BY**: GosSUOK + **Avest (`AvCSP`)** + SIM mobile EDS (NCEU).
  - **AE**: ETTSL (Law 46/2021) **QES** via TDRA QTSP + **UAE PASS (SOP3)** (DIFC/ADGM separate).
- **2026 Browser Wall (Chrome LNA) & XSS Blind-Sign Threat**:
  - Chrome 2026 **Local Network Access (LNA)** gates `127.0.0.1` behind `loopback-network` permission (needs user gesture + `targetAddressSpace` in `fetch()`). **Never call `navigator.permissions.query({ name: 'local-network-access' })`** (crashes renderer even inside `try/catch` in some Chrome builds!).
  - `localhost` is not a trust boundary: cached PIN + blind hash signing lets XSS silently sign payment orders, breaking `HumanActorProof`.
- **Bridge Contract (`aifina-launcher`)**:
  1. **Primary Transport = Browser Extension Native Messaging (`stdin`/`stdout`)** (exempt from Chrome LNA, no open TCP port, OS manifest allowlist); **Fallback = `127.0.0.1` only** (never `localhost`), one-time pairing token, `Origin` check, per-request cryptographic nonce.
  2. **Signed `SigningIntentEnvelope` + Native WYSIWYS**: Cloud sends canonical XML/PDF + metadata + 120s TTL + server `Ed25519` sig. `aifina-launcher` verifies sig, **independently recomputes hash & parses amount/currency/counterparty from XML**, displays native OS confirmation window with 4-digit SAS code before token PIN. Use native CryptoPro/Rutoken PKCS#11 on Linux/macOS (avoid `opensc-pkcs11` for GOST).
  3. **Server-Side Signature Upgrade**: Client produces `CAdES-BES` (avoids corporate proxy blocks on TSP/OCSP); `aifina-edo-gateway` validates MChD 003 and upgrades on server to **`CAdES-X Long Type 1` / `CAdES-A`** (queued on reconnect for offline Desktop).

---

## 4. `.atcp` Updates vs `aifina-studio` Customizations

- **SAP Clean Core + Wasmtime Component Model (`WIT`)**:
  - **4 Strict Namespaces**: `core_*`, `atcp_<cc>_*`, `ext_*` (Zero-DDL JSON/satellite tables), `plg_<vendor>_<slug>_*` (Promote-to-Code WASM).
  - **Zero DDL on Core/ATCP**: Studio/plugins interact only via versioned **Data Projection Contract** (RO views) and **Semantic UI Slots** (e.g., `slot:ru.vat_decl.sec3.after_rate22`; removed slots stay `deprecated` for ≥N releases and auto-demote fields to "Additional Attributes").
  - **Wasmtime 46+ (WASI 0.3) Sandbox** (pin exact `wasmtime` + `wit-bindgen` versions — 43–45 vs 46+ mismatch breaks instantiation): `plg_*` guarded by **fuel metering**, **epoch interruption (20–50 ms)**, `ResourceLimiter`, AOT `Module::serialize` + `Pooling`.
  - **Shadow-Canary Gate + Circuit Breaker + Bitemporal `.atcp`**: `RegHub` preflights `.atcp` + active `ext_*`/`plg_*` against golden fixtures + XSD/Schematron. Failing `plg_*` trips Circuit Breaker → `QUARANTINED` (diagnostic diff generated, statutory filing proceeds unblocked on clean `.atcp`). Old `.atcp` versions (2025 20% VAT / 12% KZ) coexist bitemporally (`WITHOUT OVERLAPS` + `btree_gist`).

---

## 5. Zero-PII Observability & Regulatory Exposure (Dec 2026)

- **Regulatory Exposure**:
  - **RU (152-FZ Art. 18 §5 / 23-FZ from 2025-07-01; KoAP 13.11 / 420-FZ from 2025-05-30; UK Art. 272.1)**: Ban on primary collection of RU PII in foreign DBs (RKN treats telemetry metrics as PII); 24h breach notice / 72h report; fines 1–6M ₽ (repeat 6–18M ₽), leak 3–15M ₽, **repeat leak 1–3% annual revenue (20–500M ₽)**, UK 272.1 up to 8–10 yrs.
  - **KZ (Law #94-V, 2025–2026 amendments)**: Physical storage in KZ (anonymized/aggregated exempt); up to 2,000 MRP (8.65M ₸) + MCRIAP site block.
  - **AE (PDPL #45/2021)**: No "legitimate interest" basis — telemetry PII requires explicit consent (Art. 4); DIFC/ADGM separate.
  - **BY (Law #99-Z)**: 2-stage cross-border transfer control + NCPDP orders.
- **Hidden Leak Channel**: PG `ErrorResponse` `DETAIL` (`'D'`) embeds conflicting PII values (`Key (inn, email)=(7701234567, ...) already exists`), which `sqlx::Error::Display` prints to logs.
- **4-Echelon Zero-PII Architecture ("Mask at Ingestion")**:
  1. `#[pii]` in `aifina-schema-gen` → `Redacted<T>` (`Debug`/`Display` always prints `"[REDACTED]"`).
  2. `aifina-db` wraps `sqlx`/`rusqlite` errors in **`SanitizedDbError { sqlstate, constraint_name, table, query_fingerprint }`** — strips `detail`/`hint`/raw driver text; all constraints explicitly named; in-process AST SQL fingerprinting via `sqlparser-rs` (Desktop) & `pg_query.rs` (Server).
  3. Regional OTel Collectors (`telemetry.ru.*`, `telemetry.kz.*`, `telemetry.ae.*`) with `redaction` processor in **fail-closed `allow_all_keys: false`** + regex `blocked_values` + optional `hmac-sha256`.
  4. Offline/on-prem telemetry = strict **opt-in** (or anonymized aggregates without `user_id`/`device_id`); encrypted local ring log; user-initiated `.afdiag` support bundle with IB preview screen.

---

## 6. PASS-1 → PASS-2 Tech-Debt & Execution Wave Graph

- **Wave 0 (1–1.5 wks, sequential, 2–3 tech leads)**: Freeze 8 P0 contracts + eliminate 4 merge hotspots:
  1. Split `router.rs` → per-crate `OpenApiRouter` (`utoipa-axum` + `.merge()`/`.nest()` + `split_for_parts()` → OpenAPI 3.1 → TS client via `openapi-typescript`/`heyapi`).
  2. Split `aifina-schema-gen` into domain manifests (`schemas/core/`, `schemas/holding/`, `schemas/packs/*`) with deterministic output.
  3. Centralize `[workspace.dependencies]` (`resolver = "2"`) + **`cargo-hakari`** (`workspace-hack`) + `sccache`/`cargo-chef` + scoped Merge Queue.
  4. Split `packs/ru` into 5 sub-crates (`pack-ru-tax`, `accounting`, `edo`, `retail`, `payroll`); fix `> 450 LOC` files locally per stream (Boy Scout rule, no global refactor stream).
- **Wave 1 (4 parallel zero-overlap streams)**:
  - *Stream A (Data & Sync)*: `aifina-db`, `aifina-migrate`, `aifina-sync`, `tests/pg19-e2e`.
  - *Stream B (Portal & React 19 UI)*: `apps/web-portal`, `packages/ui-renderer`, `packages/api-client-gen`.
  - *Stream C (`.atcp` & Extensibility)*: `crates/aifina-reghub`, `crates/aifina-wasm-host`, `packs/*`, `wit/*`.
  - *Stream D (Crypto Bridge & Telemetry)*: `apps/aifina-launcher`, `crates/aifina-crypto`, `crates/aifina-telemetry`, `infra/otel`.
- **Wave 2**: `aifina-vopr` (DST) + `aifina-chaos` + multi-country consolidation integration.
- **Wave 3**: `aifina-release-gate` (Astra/ALT Linux builds, `Pg18Compat` on Postgres Pro 18 / Tantor, PG19 JIT profiling, trust/license audit).

---

## 7. Five External Product & Legal Blindspots

1. **Cross-Border PII Localization Deadlock**: Single cloud DB for `RU+KZ+BY+AE` violates RU 152-FZ & KZ 94-V simultaneously. **Fix**: **Multi-Cell Federated Consolidation (Data Residency Pods)** — PII stays in `RU-Pod`/`KZ-Pod`/`AE-Pod`/`BY-Pod`; `configs/holding` replicates only anonymized GL balances & pseudonymized IC IDs.
2. **PG 19 vs Postgres Pro 18 / Tantor 18 + Two-OS Rule**: RU enterprise/gov DBs lag at PG 18; Registry of Russian Software (PP #1236) mandates 2 domestic OSs (Astra/ALT/RED OS) from 2027-06-01 (classes 05/12) / 2028-01-01 (08/09). **Fix**: **`Pg18Compat`** baseline SQL profile in `aifina-db` (CI tests both PG18 & PG19; PG19 features optional with fallback) + Astra/ALT Linux CI builds in PASS-2.
3. **Offline vs CTC e-Invoicing (AE) & Chestny ZNAK Permissive Mode (RU)**:
   - *AE PINT AE*: Mandatory **2027-01-01** (≥AED 50M) / **2027-07-01** (all, ASP by 2027-03-31, even B2C receiving B2B); Cabinet Decision 173/2026 fines AED 5k + 5k/mo (cap 50k), >14 business days late = AED 100/doc (cap 5k/mo); no cancel (e-Credit Note only).
   - *RU Chestny ZNAK*: 1.5s online timeout → Local Module (LM ChZ), syncs every 2h, **blocks marked-goods sales after 72h offline** (1 LM per INN per PC).
   - **Fix**: Swappable 5-corner ASP + no-`CANCELLED` FSM in `packs/ae`; `MarkingVerificationPort` + 72h countdown in `pack-ru-retail`.
4. **Network Fragmentation (TSPU/RKN, Cloudflare blocks, Минцифры Root CAs)**: `webpki-roots` ignores OS store & Минцифры CAs; Cloudflare ECH blocks drop RU traffic up to 30%. **Fix**: Use **`rustls-platform-verifier`** (restart/reload hook on Linux after CA install), RU/CIS `.atcp` mirrors without Cloudflare/CloudFront, and offline signed `.atcp` USB install.
5. **1C Migration Barrier & `.atcp` Legal Liability**: **Fix**: `Opening Balances & Staging Importer` (`1C EnterpriseData` + bank statement parsers, `Dr == Cr` check) + **`.atcp` Provenance Ledger** (immutable `(atcp_pack_id, semver, sha256)` per return, stale-pack warning, explicit `HumanActorProof` sign-off).

---

## 8. Prioritized Action Checklist (8 P0, 7 P1, 4 P2)

- **P0 (Wave 0 — Strictly BEFORE parallel PASS-2)**:
  - `P0-01`: Canonical `Money`/`Decimal` (`i128` compute, PG `NUMERIC(28,8)`, SQLite `INTEGER` native minor units, OpenAPI string-only JSON).
  - `P0-02`: Polymorphic `party_identifiers`, `tax_group_memberships`, `BankAccountScheme`, `FiscalCalendar`/`AccountingPeriod`, `entity_timezone`.
  - `P0-03`: Multi-Book (`IFRS_ELIMINATION`) + 3-currency IAS 21 (`Remeasurement` vs `Translation`, per-entity `CTA`) + paired/M:N `JournalEntry` + FSBU 4/2023 maturity.
  - `P0-04`: Dual-DB Parity (no raw SQLite `JSONB` on wire, `search_norm` Rust column, `Pg18Compat`, named constraints, no `ON DELETE CASCADE` on sync tables).
  - `P0-05`: Expand-Contract N-2 + `_unknown_fields TEXT` + `UUIDv7` PKs (`UUIDv4` tokens) + `SchemaEpoch` handshake.
  - `P0-06`: `#[pii]` (`Redacted<T>`) + `SanitizedDbError` + AST SQL fingerprinting (`sqlparser-rs`/`pg_query.rs`) + zero-PII CI negative test.
  - `P0-07`: Anti-conflict monorepo prep (`OpenApiRouter`, domain `aifina-schema-gen`, `[workspace.dependencies]` + `cargo-hakari`, 5-crate `packs/ru`).
  - `P0-08`: Clean Core namespaces (`core_*`/`atcp_*`/`ext_*`/`plg_*`), zero plugin DDL, bitemporal `.atcp` (`WITHOUT OVERLAPS`), WIT ABI v2.0 & Semantic UI Slots.
- **P1 (PASS-2 Waves 1–3)**: `P1-01` Safe Dual-DB Migrator (`lock_timeout`, `NOT VALID`, `VACUUM INTO`, 12-step rebuild); `P1-02` Sync Engine v2 & Period Quarantine (`aifina-vopr` 10k+ seeds); `P1-03` Hybrid Signing Bridge (`Native Messaging` + `127.0.0.1` + WYSIWYS + `CAdES-X Long Type 1`); `P1-04` Wasmtime 46+ Sandbox & Shadow-Canary Gate; `P1-05` 2026–2027 Regulatory Packs (`AE` PINT AE, `RU` 22%/UPD 5.03/FSBU 4/ChZ, `KZ` 16%/ESF v2); `P1-06` Data Residency Pods & Edge OTel (`allow_all_keys: false`, `.afdiag`); `P1-07` Sovereign Networking (`rustls-platform-verifier`, non-CF mirrors) & Astra/ALT Linux builds + 1C/Bank importer.
- **P2 (Post-GA)**: `P2-01` PG19 Adaptive Ops (`REPACK`, `pg_stash_advice`, `WAIT`); `P2-02` Clean Core Maturity Dashboard & Partner WASM Marketplace; `P2-03` Full 1C `EnterpriseData` historical migrator; `P2-04` Formal Certifications (RU Registry PP #1236, Postgres Pro/Tantor cert, annual FSTEK PDn assessment reducing 152-FZ turnover fine to 1/10, AE ASP & 2029 VAT Tax Group readiness).
