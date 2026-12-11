# 01 — AiFina 2.0 Localization Architecture: 3-Layer Decomposition, `.atcp` v2, Time-Travel Pack Pinning & `packs/ru` Refactoring

> **Source synthesis**: `Архитектура локализации AiFina - Google Gemini.html` (pre-PASS-2 engineering model).
> **Core goal**: Eliminate static compilation of country connectors into `aifina-server` / `aifina-client-bridge`, reducing country-specific Rust inside `crates/aifina-rs` to **0 LOC**.
> **Modelled impact (5 jurisdictions: `RU`, `BY`, `KZ`, `AE`, `UZ`)**: Country Rust LOC drops **81.9%** (130,000 → 23,550 LOC, all external WASM); 5-year daily RegCloud CAS storage drops **4.66 GB → 12.1 MB** (+ ≤30 MB local `.cwasm` LRU); daily traffic drops **2.61 MB → 47.3 KB/day**. *(Note: LOC, 5-yr CAS size, and 50k-row batch latency figures are analytical engineering models to be verified via `criterion` microbenchmarks in Phase 0).*

---

## 1. Three-Layer Decomposition & Trust Boundaries

Universal orchestration (`law_watch`, `archive`, `submission_orchestrator`, `release_candidate`, ~15% of `packs/ru/connector`) moves once into `crates/aifina-platform/bridges` and `crates/aifina-core`. Country logic splits into 3 isolated layers:

```mermaid
flowchart LR
    subgraph Host["AiFina Host (aifina-server / aifina-client-bridge)"]
        Doc["Core Doc\n(org/stock/docs/payroll)"]
        Pin["Time-Travel Resolver\n(pack_sha256 by period/doc)"]

        subgraph L1["Layer 1: Core Universal Declarative Engine (Native Rust)"]
            OBYC["AccountDeterminationMatrix\n(EventKey + Modifier + ValClass + Regime)"]
            RuleEng["PostingRuleEngine\n(Prioritized Default + Typed CEL/KS)"]
            Grid["TaxGridAggregator\n(Account/Tax Tags -> Report Lines)"]
            Typst["Embedded Typst World\n(Virtual FS, JSON-only input, Worker Pool)"]
            FSM["ComplianceWorkflowFSM\n(Declarative state graph)"]
        end

        subgraph L2["Layer 2: Wasmtime 51.0.1 Compute Sandbox"]
            CalcWASM["calc.wasm (no_std Rust)\nPoolingAllocator + InstancePre\nFuel + NaN Canon + 0 Network"]
        end

        subgraph L3["Layer 3: Transport Plugins & Host Security Gate"]
            TransWASM["transport_*.wasm\n(Diadoc / SBIS / IS ESF / Peppol)\nWIT aifina:transport@2.0"]
            HttpGate["Host HTTP/TLS Proxy\n(Domain Allow-List + Size Limits)"]
            CryptoBridge["Host Crypto/TLS Bridge\n(bwrap/Seatbelt/Restricted Token)\nPKCS#11 | GOST TLS | WS Relay"]
        end
    end

    Doc --> Pin
    Pin -->|"Policies, CoA, Rules"| L1
    Pin -->|"Pinned calc.wasm"| L2
    RuleEng -->|"80-85% standard postings (native)"| Ledger[("Dual-DB Ledger\nPG 19 / SQLite3MC STRICT")]
    RuleEng -->|"Complex stateful batch calc"| CalcWASM
    CalcWASM -->|"Typed i64 postings + calc_trace"| RuleEng
    Grid --> Typst
    Grid -->|"XML Payload + XSD bwrap/libxml2"| FSM
    FSM -->|"WIT Envelope"| TransWASM
    TransWASM -->|"HTTP Request"| HttpGate
    TransWASM -->|"Sign(key_handle, digest/xml)"| CryptoBridge
    HttpGate -->|"HTTPS / GOST TLS"| ExtGov["Gov APIs / EDO / Banks"]
    CryptoBridge -->|"Token / Local Daemon"| SKZI["Client OS:\nCryptoPro / Avest / NCALayer / E-IMZO"]
```

### Layer 1: Core Universal Declarative Engines (Native Rust, 80–85% of accounting logic)
1. **`AccountDeterminationMatrix` (SAP OBYC/VKOA model)**: Core/configs emit semantic tuples (`event`, `account_role`, `valuation_class`, `tax_regime`, `counterparty_class`). `.atcp` `account_determination.json` resolves via prioritized overrides + wildcard fallbacks (Catala *prioritized default calculus*) to country CoA accounts (e.g., `68.02` RU, `18` BY, 4-digit Order #185 KZ, `0000–9000` NSBU #21 UZ, IFRS AE).
2. **`PostingRuleEngine` (Typed CEL, `cala-ledger` pattern)**: Compiles `.atcp` JSON rules to AST at load time. Turing-incomplete (no loops/recursion). **No `f64` in CEL env**; money math uses `money_mul_ratio(amount_i64, num, den, RoundingMode)`. `aifina-core/ledger` enforces `sum(debit) == sum(credit)`.
3. **`TaxGridAggregator` (Odoo `account.tag` / `tax grids` model)**: Aggregates tagged postings into report lines (RU Purchase/Sales Books, KZ 300.00, AE VAT 201, BFO), then runs existing KS AST cross-line invariants.
4. **`XmlProjector` + Embedded `Typst World`**: Projects `TaxGridAggregator` + doc attributes to XML validated in `aifina-parser-sandbox` (`bwrap` + `libxml2`). Typst renders PDFs via isolated custom `World` (0 FS/network/external packages); data injected strictly as `json("/__data/request.json")`; compiled in worker process pool with hard timeout (prevents uninterruptible infinite template loops).
5. **`ComplianceWorkflowFSM` (SAP DRC eDocument / AIF pattern)**: Executes declarative `workflows.json` for submission, polling, retries, WORM XML archive, and statutory deadlines (e.g., 14 business days PINT-AE, 10 calendar days KZ ESF rejection).

### Layer 1 vs Layer 2 Engineering Boundary
| Criterion | Layer 1: Declarative `.atcp` (JSON/CEL/KS/Typst/XSD) | Layer 2: Compute `no_std` WASM (`calc.wasm`) |
|---|---|---|
| **Complexity** | O(1) or O(N) per doc line: table mapping, prioritized branches, linear formulas, ready aggregates | Iterative algorithms, dependency graphs, dynamic base allocation, multi-pass recalculations |
| **Statefulness** | Stateless per doc or `TaxGrid` total | Stateful: YTD cumulative totals, mid-period threshold crossings, prior-month storno |
| **Calendar/Time** | Interval checks (`valid_from <= date < valid_to`), fixed deadlines | Tenure excluding unpaid leave, average earnings, multi-year VAT recovery schedules |
| **Change Freq** | Rates, thresholds, KVO/IKPU/TN VED codes, CoA names, KS formulas, XSD, Typst (80–90% of daily RegCloud updates) | New tax mechanics or structural algorithm reform |
| **Latency Profile** | Hot path bulk posting (~3 µs/line native Rust) | Medium-freq / batch (month close, payroll, tax, registers; 100–500 records per WIT call) |
| **Typical Domains** | CoA, OBYC mapping, VAT 22%/10%/5%/7%/16%/12%, trade/catering/procurement postings, UPD/ESF XML, KS, rate/limit policies | Separate VAT accounting & recovery, progressive YTD NDFL 13–22% + RSV cap, USN↔OSNO/VAT threshold transitions (20/272.5/490.5M ₽), KZ payroll/OPVR/IPN, AE EOSG 21/30 days, holding elimination |

- **OpenFisca Parameter/Formula Separation**: Zero hardcoded rates, thresholds, deflators, MRP, or BRV in `calc.wasm`. All numeric parameters (e.g., RU VAT 22%, USN 20M ₽ frozen by 228-FZ to 2028, deflator 1.090; KZ MRP 4,325 ₸, MZP 85,000 ₸; UZ BRV 412k→440k UZS) pass into WASM via `policy_snapshot_json` from `.atcp`.
- **Wasmtime 51.0.1 Determinism & Pooling Config (`aifina-wasm-host`)**:
  - `Config::cranelift_nan_canonicalization(true)`, `Config::consume_fuel(true)` (instead of non-deterministic epoch), `Config::wasm_relaxed_simd(false)`, `Config::memory_init_cow(false)` (required for bitwise-identical fuel counters across platforms).
  - 0 imports for wall clock, RNG, or FS; memory bounded via `StoreLimits` / `ResourceLimiter`.
  - `InstanceAllocationStrategy::Pooling` + `Component::instantiate_pre` (`InstancePre`) + `PoolingAllocationConfig::linear_memory_keep_resident` (uses `memset` instead of `madvise`; ~25–83 µs, typically ~45 µs per instantiation).
  - Idle desktop RSS reduction: background controller calls `Engine::release_idle_pool_memory()` using `PoolingAllocatorMetrics`.

### Layer 3: Dynamic Transport Plugins (3A) + Host Crypto/TLS Bridge (3B)
- **Why `wasmtime-wasi-http` is banned for direct plugin use**: Hardcodes `webpki-roots` in `rustls` (no GOST TLS / custom CAs / SKZI client certs), unstable `wasi:tls` draft, breaking API changes (48.0.0), and DoS CVEs (`RUSTSEC-2026-0631`).
- **3A (`transport_*.wasm`)**: TUF-verified, gated by `conf:*` license slots and 4-barrier kill-switch. No `wasi:sockets` or raw `wasi:http`. Uses narrow WIT imports `http-proxy` (enforces manifest `network_allowlist`, size/header limits, timeouts, `tls_profile`) and `crypto-signer` (opaque `key_handle` chosen in UI; private key never leaves SKZI).
- **3B (Host Crypto/TLS Bridge — 3 universal out-of-process drivers)**:
  1. `PKCS#11 / CAdES` (CryptoPro CSP 5.0 R3 `CAPILite`/`libcppkcs11.so`, Belarus Avest `AvCSP`, KZ `KalkanCrypt`)
  2. `GOST TLS Proxy` (`msspi`/`stunnel` for FNS TKS, SFR SEDO)
  3. `Local WS Relay` (KZ `NCALayer` `wss://127.0.0.1:13579` `knca.basics`, UZ `E-IMZO` `wss://127.0.0.1:64443` / HTTP `64646`)
- **Cross-platform `OsSandboxRunner`** (since `bwrap` 0.12.0+ is Linux-only and requires unprivileged user namespaces):
  - **Linux**: `bwrap --die-with-parent` + empty `tmpfs` `$HOME`/`/tmp` + RO mounts for SKZI & `pcscd` socket + `Landlock` + `seccomp-bpf` (blocks Unix-socket network bypass).
  - **macOS**: Minimal Seatbelt (`sandbox-exec`) profile.
  - **Windows**: Low-privilege / write-restricted token in Job Object + Windows Filtering Platform (WFP) egress filter allowing only specific loopback ports (`13579`, `64443`) or installed SKZI.

---

## 2. `.atcp` v2 Contracts: Manifest, WIT & Declarative Rules

`.atcp` v2 shifts from monolithic archive to **Signed Content-Addressed Bundle**: ~4 KB `manifest.json` identified by canonical `pack_sha256`; all blobs addressed by SHA-256 and fetched incrementally from `aifina-reghub`. Temporal applicability (`valid_from`, `valid_to`, `legal_basis`) is TUF-signed at target metadata level (TAF model).

### 2.1. `manifest.json` (`atcp/2.0`)
```json
{
  "schema_version": "atcp/2.0",
  "pack_id": "ru.tax-accounting",
  "jurisdiction_iso": "RU",
  "release_version": "2026.07.08+228fz",
  "published_at": "2026-07-08T06:00:00Z",
  "effective_period": {
    "valid_from": "2026-01-01",
    "valid_to": "2027-01-01",
    "retroactive_amendment_of": "sha256:9b14...e801",
    "legal_basis": "ФЗ от 04.07.2026 № 228-ФЗ (заморозка порога НДС на УСН 20 млн руб. на 2026–2028 гг.)"
  },
  "compatibility": {
    "core_engine_min": "2.2.0",
    "wit_world": "aifina:localization/country-pack@2.0.0",
    "currency_iso": "RUB",
    "currency_minor_units": 2
  },
  "layers": {
    "declarative": {
      "chart_of_accounts": "sha256:...", "account_determination": "sha256:...",
      "posting_rules": "sha256:...", "tax_policies": "sha256:...",
      "tax_grids": "sha256:...", "workflows": "sha256:...",
      "ks_rules_ast": "sha256:...", "xsd_bundle_index": "sha256:...",
      "typst_bundle_index": "sha256:...", "dictionaries_chunked_index": "sha256:..."
    },
    "wasm_compute": {
      "calc_component": {
        "sha256": "sha256:...",
        "max_linear_memory_bytes": 16777216,
        "fuel_limit_per_batch": 50000000,
        "exports": ["vat", "income-tax", "usn-regime", "payroll", "holding-elim"]
      }
    },
    "transport_plugins": [
      {
        "plugin_id": "ru.diadoc", "slot_required": "conf:ru:edo", "sha256": "sha256:...",
        "wit_world": "aifina:transport/adapter@2.0.0", "tls_profile": "standard_tls",
        "crypto_capabilities": ["pkcs11_cades_bes", "pkcs11_cades_t"],
        "network_allowlist": ["diadoc-api.kontur.ru:443"]
      },
      {
        "plugin_id": "ru.sfr-sedo", "slot_required": "conf:ru:payroll-reporting", "sha256": "sha256:...",
        "wit_world": "aifina:transport/adapter@2.0.0", "tls_profile": "gost_tls_client_auth",
        "crypto_capabilities": ["gost_tls_tunnel", "pkcs11_cms_sign"],
        "network_allowlist": ["sedo.sfr.gov.ru:443"]
      }
    ]
  },
  "verification": { "golden_vectors_sha256": "sha256:...", "golden_cases_count": 1840, "wit_semver_verified": true }
}
```

### 2.2. WIT Contracts (Offline CI-checked via `wasm-tools component semver-check` & `wit --json`)
```wit
package aifina:localization@2.0.0;
interface types {
    record money { minor: s64, currency: string }
    record exact-ratio { num: s64, den: s64 }
    enum rounding-mode { half-up, half-even, truncate, ceil, floor, art52-full-unit }
    record posting-line { debit-role: string, credit-role: string, amount: money, tax-grid-tags: list<string>, analytics-json: string }
    record calc-trace { rule-id: string, legal-ref: string, formula-applied: string, rounding-applied: rounding-mode }
}
interface calc-engine {
    use types.{money, exact-ratio, rounding-mode, posting-line, calc-trace};
    record calc-request { domain: string, operation: string, as-of-date: string, policy-snapshot-json: string, payload-json: string }
    record calc-response { postings: list<posting-line>, computed-fields-json: string, traces: list<calc-trace>, warnings: list<string> }
    evaluate-batch: func(reqs: list<calc-request>) -> result<list<calc-response>, string>;
}
world country-pack { export calc-engine; }
```
```wit
package aifina:transport@2.0.0;
interface http-proxy {
    record http-req { method: string, url: string, headers: list<tuple<string, string>>, body: list<u8>, timeout-ms: u32, tls-profile: string, client-cert-handle: option<string> }
    record http-resp { status: u16, headers: list<tuple<string, string>>, body: list<u8> }
    send: func(req: http-req) -> result<http-resp, string>;
}
interface crypto-signer {
    enum sign-format { cms-detached, cades-bes, cades-t, xmldsig-enveloped }
    sign: func(key-handle: string, format: sign-format, data: list<u8>) -> result<list<u8>, string>;
    decrypt-cms: func(key-handle: string, data: list<u8>) -> result<list<u8>, string>;
}
interface adapter {
    record envelope-cmd { action: string, document-xml: list<u8>, metadata-json: string, key-handle: option<string> }
    record envelope-result { external-id: string, next-fsm-state: string, receipt-blobs: list<tuple<string, list<u8>>>, retry-after-sec: option<u32> }
    execute: func(cmd: envelope-cmd) -> result<envelope-result, string>;
}
world transport-plugin { import http-proxy; import crypto-signer; export adapter; }
```

### 2.3. Declarative `PostingRule` Example (Same Engine for RU 22% & KZ 16%)
```json
{
  "rule_id": "sales.domestic.goods.standard_vat",
  "priority": 100,
  "overrides": "sales.domestic.goods.default",
  "when": "doc.type == 'SALES_INVOICE' && line.item_class == 'MERCHANDISE' && party.residency == 'DOMESTIC' && policy.vat_exempt == false",
  "calculations": [
    { "var": "vat_minor", "expr": "doc.price_behavior == 'INCLUSIVE' ? money_mul_ratio(line.gross_minor, policy.vat_std.num, policy.vat_std.num + policy.vat_std.den, 'HALF_UP') : money_mul_ratio(line.net_minor, policy.vat_std.num, policy.vat_std.den, 'HALF_UP')" },
    { "var": "net_minor", "expr": "doc.price_behavior == 'INCLUSIVE' ? (line.gross_minor - vat_minor) : line.net_minor" }
  ],
  "postings": [
    { "debit_role": "AR_CUSTOMER", "credit_role": "REVENUE_MERCHANDISE", "amount": "net_minor + vat_minor", "tax_grid_tags": ["+SALES_GROSS_STD"] },
    { "debit_role": "VAT_SALES_CLEARING", "credit_role": "OUTPUT_VAT_PAYABLE", "amount": "vat_minor", "tax_grid_tags": ["+VAT_OUTPUT_STD_BASE", "+VAT_OUTPUT_STD_TAX"] }
  ]
}
```
- **RU 2026**: `policy.vat_std = {22, 100}` (`22/122` inclusive) → OBYC maps to `62.01`, `90.01.1`, `90.03`, `68.02`.
- **KZ 2026**: `policy.vat_std = {16, 100}` (`16/116` inclusive) → OBYC maps to 4-digit Order #185 CoA.

---

## 3. Time-Travel Pack Pinning, Bitemporal Dual-DB & CAS Storage

### 3.1. Replay Flow & Invariants
```mermaid
sequenceDiagram
    autonumber
    participant User as Accountant (2027-01-15)
    participant Core as AiFina Core Engine
    participant DB as Dual-DB (PG 19 / SQLite3MC)
    participant Store as Local CAS + AOT Cache
    participant Wasm as Wasmtime 51 Pool

    User->>Core: Amended Q3 2026 VAT return (or repost 2026-08-18 doc)
    Core->>DB: Query period/doc pin (tenant_id, iso='RU', valid_date='2026-08-18')
    DB-->>Core: pinned_pack_sha256 = "sha256:pack_2026_q3" (+ check retroactive_amendment)
    alt StrictHistoricalReplay (default for closed periods)
        Core->>Store: Resolve manifest("sha256:pack_2026_q3")
    else ApplyRetroactivePatch (explicit user choice)
        Core->>Store: Resolve manifest("sha256:pack_2026_q3_rev2")
        Core->>DB: Write bitemporal slice (UPDATE FOR PORTION OF + history archive)
    end
    Store->>Store: Verify manifest/blob SHA-256 & TUF attestation (offline-safe)
    Store-->>Core: 2026 Policies + PostingRules + calc_2026.cwasm
    Core->>Wasm: InstantiatePre(calc_2026.cwasm) + evaluate_batch(docs, policies_2026)
    Wasm-->>Core: Deterministic result + trace_hash
    Core->>DB: Save return revision with pack_sha256 & trace_hash
```
- **3 Invariants**: (1) `reg_period_pack_pins` maps non-overlapping `[valid_from, valid_to)` → `pack_sha256` (2027 pack binds `[2027-01-01, ∞)` without touching 2026); (2) `ledger_journals` and `statutory_filings` immutably store `pinned_pack_sha256`, `calc_wasm_sha256`, `rule_trace_sha256`; (3) `retroactive_amendment_of` never silently overwrites — prompts `StrictHistoricalReplay` vs `ApplyRetroactivePatch` + audit log.

### 3.2. Bitemporal Dual-DB Schemas
- **PostgreSQL 19**: Current beliefs table uses `PRIMARY KEY (tenant_id, jurisdiction_iso, pack_id, valid_period WITHOUT OVERLAPS)` (requires `btree_gist`) + `UPDATE ... FOR PORTION OF`; history table uses 2D `EXCLUDE USING gist (... valid_period WITH &&, recorded_period WITH &&)`. Paired `FORCE ROW LEVEL SECURITY` (`app.current_tenant_id`).
  - **PG 19 `FOR PORTION OF` trigger pitfall**: PG 19's `FOR PORTION OF` creates leftover rows before/after the modified slice which **fire `INSERT` triggers** without requiring `INSERT` privilege. Therefore: archive trigger goes on `BEFORE UPDATE/DELETE` (closing `recorded_to = now()`), and `INSERT` audit trigger filters technical splits via `pin_revision_txid`.
- **SQLite3MC 3.54+ `STRICT`**: `PRAGMA foreign_keys = ON` required on open; `valid_from`/`valid_to` (`'9999-12-31'` for ∞) as `TEXT`, `recorded_from`/`recorded_to` (`9223372036854775807` for ∞) as `INTEGER` UTC epoch ms; symmetric `BEFORE INSERT` and `BEFORE UPDATE` (`p.rowid != NEW.rowid`) triggers enforce `NEW.valid_from < p.valid_to AND p.valid_from < NEW.valid_to` (`TEMPORAL_OVERLAP_VIOLATION`).

### 3.3. Local CAS, `.cwasm` AOT Cache & Offline-Fallback
- **CAS layout (`~/.aifina/regstore/`)**: `blobs/sha256/<first2>/<sha256>.zst`, `manifests/<pack_sha256>.json`, `attestations/<pack_sha256>.tuf.json`. Large dictionaries (KVO, OKTMO, IKPU/MXIK) sharded into **64 prefix chunks** (~8 KB delta vs 850 KB full file).
- **Period-Pinning GC**: Marks live roots (`SELECT DISTINCT pack_sha256` from periods, docs, filings + 30-day rolling rollback window) and sweeps unreachable manifests/blobs.
- **`.cwasm` AOT Cache**: `RegCloud` distributes **only portable TUF-signed `.wasm`** (never `.cwasm`, because `.cwasm` is Wasmtime-version-specific and `Component::deserialize_file` is `unsafe`). Host precompiles locally (`Engine::precompile_component`) to `aot_cache/<wasmtime_ver>/<target_triple>/<wasm_sha256>.cwasm` + local HMAC tag (keyed to install/SQLite3MC key), verified before every `deserialize_file`. **30 MB LRU quota** (~20 WASM versions); evicted/stale entries recompile transparently from CAS `.wasm`.
- **Offline-Fallback (`aifina-reghub` + `tough >= 0.24.1`)**: Upgrade `tough` to `>= 0.24.1` (fixes April 2026 delegated-role signature uniqueness CVE) + duplicate key-uniqueness check in `aifina-reghub`. **Online Sync** runs `ExpirationEnforcement::Safe` (4 TUF roles + 4-barrier kill-switch). **Offline Execution** never invokes network TUF for installed packs — verifies local `pack_sha256`, blob hashes, saved TUF attestation, and cached revocation list. When a kill-switch arrives on reconnect, new postings on the defective `pack_sha256` are blocked immediately and prior docs flagged for patch.

---

## 4. `packs/ru` Refactoring Plan & Zero-Core Scaling

### 4.1. `packs/ru` (~50 modules, ~20k LOC connector + ~6k LOC wasm) Migration Matrix
| Module Category (`packs/ru`) | Target Layer | Migration Design | Core Rust LOC After |
|---|---|---|---|
| `law_watch`, `archive`, `submission_orchestrator`, `release_candidate` (~15%) | **Core / Platform** (`aifina-platform/bridges`, `aifina-core/docs`) | Generalize once: `ComplianceWorkflowFSM`, WORM crypto-archive, polling/retry scheduler, `aifina-pack-cli` | **0** |
| `procurement`, `catering` | **Declarative `.atcp`** | `PostingRule` + `AccountDetermination` on `configs/trade` & `stock`; 3B ₽ catering VAT threshold in `tax_policies.json` | **0** |
| `construction` | **`.atcp` Data (85%) + WASM (15%)** | Act postings, CoA mapping, Typst → Data; PoC revenue recognition & indirect cost allocation → `configs/construction` + `calc.wasm` | **0** |
| `marketplaces` | **`.atcp` Data (80%) + WASM (20%)** | High-volume daily sales/commission lines → native `PostingRuleEngine`; YTD USN/VAT base & 20/272.5/490.5M ₽ transitions → batched `calc.wasm` | **0** |
| `holding` | **Core (`configs/holding`) + Data + WASM** | Country-neutral IC graph in `configs/holding`; IC CoA mapping → Data; local dividend/profit tax adjustments → `calc.wasm` | **0** |
| `vat` | **`.atcp` Data (65%) + WASM (35%)** | Rates (22%/22/122/5%/7%), KVO, postings, `TaxGrid`, XML/XSD/KS, kopek invoices → Data; separate VAT, recovery, Art. 52 §6 full-ruble rounding → `calc.wasm` | **0** |
| `payroll_*` | **WASM (70%) + `.atcp` Data (30%)** | Rates, thresholds, deductions (1M ₽ birth, 450k ₽ child), calendar, mappings, Typst, XSD/KS → Data; YTD NDFL 13–22% / RSV (2.979M ₽ base), avg earnings, prior-period recalcs → `calc.wasm` | **0** |
| `bfo` | **`.atcp` Data (85%) + WASM (15%)** | `TaxGridAggregator` line hierarchy, FNS XML/XSD/KS, Typst → Data; complex reclassifications / deferred taxes → `calc.wasm` | **0** |
| `eaeu` | **`.atcp` Data (70%) + WASM (30%)** | Indirect VAT postings, XML/XSD, TN VED/EAEU dicts → Data; FX diff & return tax base calc → `calc.wasm` | **0** |
| `edo_*` (Diadoc, SBIS), `tks`, `banks` | **Dynamic `transport_*.wasm` + `.atcp` Data** | Protocol clients → `transport_*.wasm` (`aifina:transport@2.0.0` + `network_allowlist`); bank statements → universal parser in `aifina-core/treasury` + `.atcp` mapping | **0** |
| `cryptopro_ukep` | **Host Crypto/TLS Bridge + `.atcp` Data** | MChD XML/XSD → Data; CAdES/CMS & GOST TLS → out-of-process `PKCS#11/CAdES` & `GOST TLS Proxy` workers in `OsSandboxRunner` | **0** |

### 4.2. Throughput & Latency Constraints (50,000-line Marketplace Batch Model)
- **Out-of-process `bwrap` per row**: ~9,000 ms (unacceptable for posting; use **only** for async EDO/SKZI/XSD/Typst).
- **Per-row Wasmtime instantiation**: ~2,750 ms (loses an order of magnitude).
- **Batched `evaluate-batch` (250 records/call, `InstancePre`)**: **~409 ms** (~0.4 µs/row amortization).
- **Pure declarative rules in native Rust**: **~150 ms** (~3 µs/row).

### 4.3. Zero-Core Country Onboarding (`aifina-pack-sdk` + `aifina-pack-cli`)
Each country pack lives in a separate Git repo importing only versioned `.wit` + `atcp/2.0` JSON schemas, built via `aifina-pack-cli build --verify-golden --check-wit-semver`:
- **BY (`aifina-pack-by`)**: CoA Resolution #50 (account `18` input VAT), VAT 20/10/25/0%, CIT 20% (25% >25M BYN), USN 6%, ESChF XSD Res. #14 (13.05.2026); `calc.wasm` (~2,800 LOC) for progressive PIT 13/25/30%, FSZN 34%+1%, marketplace buyouts; `transport_by.wasm` (~1,200 LOC) for `vat.gov.by` SOAP + EDI eTTN via Host `PKCS#11` (`AvCSP`).
- **KZ (`aifina-pack-kz`)**: Order #185 CoA, 2026 Tax Code (VAT 16% / `16/116`, pharma/med 5%→10%, reg threshold 10k MRP = 43.25M ₸, cash limit 1k MRP), ESF field 9, SNT Order #661, Form 300.00 `TaxGrid`; `calc.wasm` (~3,200 LOC) for IPN 10/15%, OPVR 3.5%→5%, OPV 10%, VOSMS 2%, SO 5%, OOSMS 3%, SN 6%; `transport_kz.wasm` (~1,500 LOC) for IS ESF SOAP (`esf.gov.kz:8443`) via Host `Local WS Relay` (`NCALayer` `wss://127.0.0.1:13579`) / `KalkanCrypt`.
- **AE (`aifina-pack-ae`)**: IFRS CoA, VAT 5% (`VAT 201`), CIT 9%, EOSG (21/30 days, 2-yr cap, DIFC DEWS 5.83%/8.33%, ADGM, Res. #96/2023), WPS/SIF Res. #340/2026, Peppol PINT-AE 5-corner ASP adapter.
- **UZ (`aifina-pack-uz`)**: NSBU #21 CoA (`0000–9000`), VAT 12% (+ optional 6% from 01.06.2026), CIT 15%, PIT 12% (incl. 0.1% INPS), social tax 12%, turnover 4%/1%, 12k BRV threshold (BRV 412k→440k UZS on 01.09.2026), 64-chunk IKPU/MXIK, Didox via Host `Local WS Relay` (`E-IMZO` `wss://127.0.0.1:64443`).

### 4.4. 4-Phase Refactoring Roadmap (12–16 weeks total)
1. **Phase 0 (3–4 wks)**: Core declarative engines (`AccountDeterminationMatrix`, CEL `PostingRuleEngine`, `TaxGridAggregator`, `ComplianceWorkflowFSM`, `Typst World` pool); PG 19 + SQLite3MC `STRICT` bitemporal migrations; CAS + `tough >= 0.24.1` in `aifina-reghub`; `wasm-tools component semver-check` CI gate; `criterion` batch benchmarks.
2. **Phase 1 (4–5 wks)**: Extract orchestration to `aifina-platform/bridges`; migrate `procurement`, `catering`, `construction`, `marketplaces`, `bfo`, `vat`, `eaeu` to `.atcp` v2; run **Shadow Differential Harness** against `packs/ru/connector` on ≥1,800 golden vectors + anonymized DBs with **0 kopeks tolerance**.
3. **Phase 2 (3–4 wks)**: Build 3 universal Host Crypto/TLS drivers under `OsSandboxRunner`; extract `edo_*`, `tks`, `sfr-sedo` to `transport_*.wasm`.
4. **Phase 3 (2–3 wks)**: Delete `packs/ru/connector` from `crates/aifina-rs`; enable CI static check banning country/tax-regime tokens in `crates/aifina-rs`; build external `packs/kz` (or `packs/by`) MVP against unmodified AiFina binary.

---

## 5. Industry Benchmarks & Five Anti-Pattern Barriers

- **Adopted patterns**: SAP S/4HANA (5-axis OBYC, DRC FSM/gateway split), Odoo (`account.tag` / `tax grids`), 1C (avoid `if date < ...` accumulation in single binary → immutable `pack_sha256`), Avalara/Vertex (idempotent commits + manual pre-submit gate), Stripe Tax (immutable line `tax_behavior`, line vs invoice rounding), OpenFisca (temporal YAML `Parameters` separated from `Formulas`), Catala (`overrides` prioritized default calculus, `calc_trace`, strict `Money` vs `ExactRatio`).
- **5 Anti-Pattern Barriers**:
  1. **No "Lisp in YAML"**: CEL is strictly Turing-incomplete; any loop/history traversal goes to `no_std` Rust `calc.wasm`.
  2. **No `float` / implicit rounding**: `i64` minor units + `i128` rational math + mandatory `RoundingMode` everywhere; `#![deny(clippy::float_arithmetic)]` in `packs/*/wasm`.
  3. **No unverified config**: `aifina-pack-cli` 3-level gate before TUF signing (JSON/CEL/OBYC static check + ≥1,840 golden vectors at 0 minor-unit tolerance + `wasm-tools component semver-check` + Typst fixture build + `libxml2` XSD check).
  4. **No implicit calendar math**: Versioned `calendar_<year>.json` per `.atcp`; only `add_months_clamp_end`, `next_business_day`, `business_days_between` allowed.
  5. **No isolation-boundary thrashing**: Native Rust hot path for linear postings, 100–500-record `evaluate-batch` on pooled `InstancePre` for WASM, out-of-process OS sandbox strictly for async I/O (EDO, SKZI, XSD, Typst).
