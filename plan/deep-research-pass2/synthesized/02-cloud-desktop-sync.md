# 02 — AiFina 2.0 Cloud ↔ Desktop Sync: Hybrid Command-Log, Server-Authoritative Sealing & Local-First

> **Source synthesis**: `Архитектура синхронизации AiFina - Google Gemini.html`.
> **Core architecture**: **Hybrid Dual-Zone Sync** — `CommandBus` business-intent replay + server-authoritative sealing (Replicache/Zero + TigerBeetle 2-phase semantics) for accounting/stock/fiscal ("Red Zone"), combined with field-level HLC LWW + conflict guards for master data & drafts ("Blue Zone"). Same Rust core (`crates/aifina-rs`) executes `CommandBus` on both `SQLite3MC` (Desktop) and `PG 19` (`aifina-api`).
> **Modelled performance & budget**: Per-tenant throughput **1,000–3,333 tx/s** (0.3–1.0 ms `sync_tenant_seq` lock); ~1.78 KiB `zstd-3` per posted doc; 500k-row SMB/mid-market Initial Sync in **~18.2 s** (bottleneck = local `SQLite3MC` insert @ 30k rows/s, not network). Full PASS-2 effort: **23.5–31.5 person-weeks** (**2.3–3.0 calendar months**, 2 senior Rust/PG + 1 senior Flutter/React, 0.8 parallelism). *(Latency/throughput figures are analytical models to be calibrated in Phase 9).*

---

## 1. Sync Model, 353-Table Classification & Fiscal Lifecycle

### 1.1. Why Naive Row-Level CRDT / LWW Fails L0 Invariants (I-Confluence Limit)
Row-level CRDTs (`cr-sqlite`, etc.) / global LWW break all 5 accounting L0 laws:
1. **Double-entry (`SUM(debit) == SUM(credit)`)**: Concurrent line edits merge stale credits with new debits or break FK integrity on parent delete + child insert.
2. **FIFO Stock & COGS (`aifina-stock`)**: Cost depends on strict posting chronology; two offline `-8` issues against `10` yield `-6` and bogus COGS (Escrow/Bounded Counter CRDTs only guard `qty >= 0`, not multi-table FIFO lot matching).
3. **Gapless Fiscal Numbering**: Concurrent offline nodes issue duplicate `INV-2026-00412` (silent overwrite or illegal gap).
4. **Period Lock (`fin_period_lock`)**: Offline posting backdated into a cloud-closed period corrupts filed returns.
5. **WORM Hash Chain**: `H(n) = SHA-256(payload_n || H(n-1))` forks on parallel offline writes; LWW destroys audit history.

### 1.2. Reference Engine Synthesis
- **Replicache / Zero**: Adopt `CommandBus` intent push, `last_mutation_id`, idempotency, outbox rebase, empty WS Poke, and advancing `last_acked_mutation_id` on permanent errors (prevents HoL blocking). Reject `zero-cache`/ZQL/IndexedDB KV (incompatible with 353-table `SQLite3MC` + `Paired FORCE RLS`).
- **Linear Sync Engine (LSE)**: Adopt monotonic `sync_seq` cursor + returning server side-effects (postings, hashes, numbers) in deltas. Reject global `syncId` (need per-tenant `sync_seq`).
- **PowerSync / ElectricSQL v1.x**: Adopt read/write path separation & chunked immutable segments; reject YAML Sync Rules duplication & single-table Shapes (no multi-table atomic accounting transactions).
- **TigerBeetle**: Adopt 2-phase `pending` (`PROVISIONAL`) → `post`/`void` (`SEALED`/`QUARANTINED`), server timestamps, `i64` minor units, VOPR-style DST.
- **1C:RIB / Fresh ARM**: Adopt Hub-and-Spoke UX & node-prefixed offline numbering series; reject multi-GB XML/ZIP queues & blind master-wins overwrite.

### 1.3. `aifina-schema-gen` 4-Class Partitioning of All 353 Tables
| `SyncClass` | Example Tables (of 353) | Offline Write Policy | Merge & Authority | Sync Metadata Fields |
|---|---|---|---|---|
| **`CLASS_A_LEDGER_WORM`** | `gl_journal_entries`, `gl_lines`, `stock_fifo_lots`, `stock_fifo_allocations`, `fin_period_lock`, `audit_merkle_chain`, `doc_num_counters` | **No direct CRUD.** Only via `CommandBus` posting → creates **`PROVISIONAL`** local rows | **Server-Authoritative Sealing only.** PG 19 replays command, emits canonical WORM rows; client replaces `PROVISIONAL` on rebase | `sync_seq`, `seal_status` (`PROVISIONAL`/`SEALED`), `canonical_hash`, `device_sig` |
| **`CLASS_B_DOCUMENTS`** | `fin_invoices`, `fin_invoice_lines`, `stock_waybills`, `bank_payments`, `payroll_docs` | Free edit in `DRAFT`; on local post → `POSTED_LOCAL_PENDING_SYNC` (locally immutable) | **2-phase:** `DRAFT` uses field-level HLC merge + 3-way line conflict guard; posted docs follow `CLASS_A` | `sync_seq`, `doc_state`, `row_version`, `hlc_ts`, `field_hlc_map` |
| **`CLASS_C_MASTER_DATA`** | `ref_counterparties`, `ref_items`, `ref_warehouses`, `ref_contracts`, `ref_employees`, `app_settings` | Local edit via `CommandBus` capturing `base_values` | **Field-Level HLC LWW** for descriptive fields (phone, email, notes) + **Strict Conflict Guard** for fiscal/legal fields (INN/KPP, IBAN, VAT rate, FIFO method) | `sync_seq`, `row_version`, `hlc_ts`, `field_hlc_map`, `is_deleted` (soft tombstone) |
| **`CLASS_D_LOCAL_DERIVED`** | FTS5 search indexes, local OSV/balance views, UI cache, `sync_*` client tables | Local compute only | **Not synced.** Deterministically rebuilt locally after delta apply | None |

### 1.4. Document State Machine, Gapless Numbering & Two-Tier Hash Chain
```mermaid
stateDiagram-v2
    [*] --> DRAFT_LOCAL : Create offline/online
    DRAFT_LOCAL --> DRAFT_SYNCED : Push/Pull draft (Blue Zone)
    DRAFT_SYNCED --> DRAFT_LOCAL : Offline draft edit
    DRAFT_LOCAL --> POSTED_LOCAL_PENDING_SYNC : Local post (offline) + Ed25519 sig + TMP-D01-...
    DRAFT_SYNCED --> POSTED_LOCAL_PENDING_SYNC : Local post (offline)
    DRAFT_SYNCED --> SEALED_CLOUD : Direct online post (PG19 atomic Seal)
    POSTED_LOCAL_PENDING_SYNC --> SEALED_CLOUD : Push -> PG19 Seal (official num + WORM Merkle + FIFO COGS)
    POSTED_LOCAL_PENDING_SYNC --> QUARANTINED_CONFLICT : Server Seal rejected (period closed / FIFO shortage / revoked)
    QUARANTINED_CONFLICT --> DRAFT_LOCAL : Accountant clicks Fix / Change Date
    QUARANTINED_CONFLICT --> VOIDED_LOCAL_REJECTED : Accountant rejects local post (audit kept)
    SEALED_CLOUD --> STORNO_REVERSED : Correction ONLY via red storno (new SEALED doc)
    STORNO_REVERSED --> [*]
    VOIDED_LOCAL_REJECTED --> [*]
```
- **Gapless Numbering (2 modes)**:
  1. *Default (Deferred Official Numbering)*: Offline docs get `TMP-{device_short_prefix}-{local_seq}`; EDO/tax export blocked until `SEALED_CLOUD`. PG 19 assigns gapless `INV-2026-000412` inside `TenantTx` (`UPDATE doc_num_counters SET last_num = last_num + 1 RETURNING last_num` — rolls back on tx abort).
  2. *Offline-Fiscal (Dedicated Node Series)*: Admin assigns registered node prefix (`INV-2026-N03-000001`); device maintains local gapless series, cloud verifies continuity & uniqueness.
- **Two-Tier Cryptographic Chain (ISCA compliance without offline forks)**:
  - *Tier 1 (Device Provenance Chain)*: `local_chain_hash = SHA-256(jcs_cmd || prev_local_hash)` + `device_sig` (Ed25519).
  - *Tier 2 (Canonical Cloud Chain)*: PG 19 assigns monotonic `chain_index` and `canonical_hash = SHA-256(chain_index || server_utc || gl_entries_digest || device_id || local_chain_hash || device_sig || prev_canonical_hash)`. Hourly & on `fin_period_lock`, RFC 6962 Merkle tree `merkle_root` is KMS-signed and anchored to external WORM storage (S3 Object Lock) for `O(log n)` inclusion proofs.

---

## 2. Transport Protocol, Initial Sync & Security

### 2.1. Unified Tenant Changelog + Late-Locked `sync_seq` & Push/Pull/Rebase
- **Why not 353 table cursors or `BIGSERIAL` / `pg_snapshot_xmin`**: 353 tables exceed PG 19 default `max_locks_per_transaction` (128); `BIGSERIAL`/`now()` suffer out-of-order commit gaps; `pg_snapshot_xmin` is cluster-global (one slow tenant stalls all).
- **Solution**: Execute `CommandBus` in `TenantTx`, buffer delta rows in Rust, then **right before `COMMIT`** run `UPDATE sync_tenant_seq SET last_sync_seq = last_sync_seq + 1 ... RETURNING last_sync_seq` (sub-ms per-tenant row lock) + single bulk `INSERT INTO sync_changelog ... SELECT * FROM UNNEST(...)`. Pull (`POST /api/v2/sync/pull`) slices strictly on whole `sync_seq` boundaries (never half a posting).
- **PG 19 features used**:
  - `INSERT INTO sync_command_inbox ... ON CONFLICT (tenant_id, idempotency_key) DO SELECT FOR UPDATE RETURNING outcome_status, assigned_sync_seq, conflict_id` (1-pass idempotency without WAL bloat/UPDATE triggers; deduplicate batch in Rust before `INSERT` to avoid PG19 multi-row `DO SELECT` quirks).
  - Read-replica Pull routing with PG 19 `WAIT FOR LSN` (LSN returned in Push/Poke).
  - **WS Poke Hub**: Empty Poke `{"tenant_id":"...","head_sync_seq":48120,"policy_epoch":7}` via Redis Pub/Sub / NATS (or Tokio `broadcast` On-Prem), **not** `LISTEN/NOTIFY` (7,999-byte limit, fails with PgBouncer tx pooling, 9.83 ms vs 0.96 ms Redis p99 at 10k msg/s). Fallback: adaptive HTTP polling (30–60 s + window focus) with exponential backoff + jitter.
- **Client `SQLite3MC` + `flutter_rust_bridge` v2 Rules**:
  1. Single-Writer Rust Actor (1 write conn) with `BEGIN IMMEDIATE`, `WAL`, `synchronous = FULL`, `foreign_keys = ON`, `busy_timeout = 5000` (never `BEGIN DEFERRED` for R/W — upgrade to write bypasses `busy_timeout` and fails `SQLITE_BUSY` ~75% of the time under contention).
  2. Never mark DB/net ops `#[frb(sync)]`; run in Tokio `spawn_blocking`, emit `StreamSink<SyncUiEvent>` (Dart `sealed class`).
  3. Permanent business errors write to `sync_conflicts` and **still advance `last_acked_mutation_id`** (no HoL blocking).
  4. `zstd-3` compression + build-time 64–128 KiB static `zstd` dictionary trained by `aifina-schema-gen` on 353 table/column names (5–10× better compression on small messages).

```mermaid
sequenceDiagram
    autonumber
    participant UI as Flutter UI
    participant Core as Rust Core (CommandBus + Rebaser)
    participant DB as SQLite3MC (WAL + STRICT)
    participant API as aifina-api (HTTP/2 + zstd)
    participant PG as PG 19 (FORCE RLS)
    participant Hub as WS Poke Hub (Redis/Tokio)

    UI->>Core: PostInvoiceCmd (offline/online)
    Core->>DB: BEGIN IMMEDIATE -> save pre-image in sync_base_shadow
    Core->>DB: Execute CommandBus (PROVISIONAL) + append sync_command_outbox (M) -> COMMIT
    Core-->>UI: StreamSink: render ("Pending cloud seal")

    Core->>API: POST /sync/push {device_id, commands: [M..M+k]} (zstd-3)
    API->>PG: BEGIN TenantTx (SET LOCAL 8 GUCs + staff_epoch) + ON CONFLICT DO SELECT
    alt L0 invariants pass
        API->>PG: Replay CommandBus (FIFO + Gapless Num + Merkle) + late sync_tenant_seq (S) + bulk sync_changelog
        API->>PG: sync_devices.last_acked_mutation_id = M
    else L0 invariant conflict
        API->>PG: Insert sync_conflicts + sync_changelog (S) + STILL advance last_acked_mutation_id = M
    end
    API->>PG: COMMIT
    API-->>Hub: Async Poke {tenant_id, head_sync_seq: S}
    Hub-->>Core: WS Poke {head_sync_seq: S}
    Core->>API: POST /sync/pull {since_seq: C, limit_bytes: 2MiB}
    API-->>Core: zstd-3 {deltas: (C..S], last_acked_mutation_id: M}
    Core->>DB: BEGIN IMMEDIATE: rollback dirty rows via sync_base_shadow -> apply (C..S] -> prune outbox <= M -> replay > M -> COMMIT
    Core-->>UI: StreamSink: update ("Sealed 🔒" or Conflict)
```

### 2.2. Bidirectional Resumable Initial Sync
- **Cloud → New Desktop (Ephemeral Chunked Snapshot + Delta Tail)**:
  - Short `REPEATABLE READ READ ONLY` `TenantTx` (1–60 s window; `max_locks_per_transaction >= 1024` or `2048` partitioned; pause PG 19 `REPACK (CONCURRENTLY)` during build since `REPACK` is **not MVCC-safe** for concurrent `REPEATABLE READ` queries that haven't touched the table yet).
  - Exports non-empty tables via `COPY (SELECT ...) TO STDOUT`: use **`FORMAT binary`** (or `text`) for tables with `jsonb`/`bytea` (PG 19 `FORMAT json` conflates SQL `NULL` and JSON `null`!), `FORMAT json` only for flat tables.
  - Cuts into ~4 MiB raw → `zstd-3` (~680 KiB) → AES-256-GCM chunks + SHA-256 staged in S3/NVMe (24h TTL), closes PG tx immediately (frees `xmin`).
  - Client downloads resumably (`sync_snapshot_progress`), inserts in 2,500-row `BEGIN IMMEDIATE` batches (`defer_foreign_keys = ON`), builds secondary/FTS5 indexes *after* bulk load, runs `PRAGMA foreign_key_check`, then pulls Delta Tail `(S_0 .. S_live]`.
  - **Modelled Initial Sync times (353 tables, excl. lazy CAS scans)**: SMB (50k rows, 4.0 MiB zstd, 6 chunks) = **3.2 s**; Mid-market (500k rows, 41.3 MiB zstd, 62 chunks) = **18.2 s**; Enterprise (5M rows, 437.1 MiB zstd, 656 chunks) = **168.2–176.3 s**.
- **Local `SQLite3MC` → Empty Cloud**: Client locks `INITIAL_UPLOAD_LOCK`, uploads FK-topological `zstd-3` chunks via `aifina-migration`. Because **PG `COPY FROM` is unsupported with RLS enabled**, `aifina-api` ingests via `INSERT INTO tbl ... SELECT * FROM UNNEST(...) ON CONFLICT DO NOTHING` inside `TenantTx`, then validates L0 invariants + Merkle root.
- **Split-Brain First Link** (both DBs have divergent `tenant_genesis_id`): Auto-merge strictly forbidden. Offer 3 paths: (1) upload local as separate org, (2) encrypted local backup (`VACUUM INTO` / Online Backup API + `PRAGMA integrity_check`) + clean Cloud Initial Sync, (3) import local docs to cloud as `DRAFT`s.
- **Expired Cursor (`410 CURSOR_EXPIRED_SNAPSHOT_REQUIRED`)**: Partitioned `sync_changelog` drops partitions >90 days (once active devices pass cutoff); stale laptop buffers unsent `sync_command_outbox`, runs Initial Sync, then replays buffered commands.

### 2.3. `Paired FORCE RLS`, Leak-Free CAS & 3-Tier HR PII Vault
- **`Paired FORCE RLS`**: Every `sync_*` table has `ENABLE` + `FORCE ROW LEVEL SECURITY`; `aifina_app` has `NOBYPASSRLS`. `TenantTx` sets 8 GUCs via `SET LOCAL` (PgBouncer tx-pool safe). Policies wrap GUC in InitPlan scalar subquery `(SELECT NULLIF(current_setting('app.tenant_id', true), '')::uuid)` to hit `(tenant_id, sync_seq)` B-tree index. Views use `WITH (security_invoker = true)`; FKs are composite `(tenant_id, id)`.
- **Leak-Free CAS (`cas_sync_routes.rs` fix)**: Bare `SHA-256(file_bytes)` leaks file existence across tenants (Pinkas side-channel oracle). Fix: per-tenant 256-bit `tenant_cas_salt` (KMS-encrypted `cas_salt_enc` in `sync_tenant_seq`); compute **`cas_oid = HMAC-SHA256(tenant_cas_salt, content_bytes)`**, enforce `FORCE RLS` on `cas_objects`, prefix object paths `t/{tenant_id}/...`, lazy-fetch binaries on Desktop.
- **3-Tier HR PII Vault**:
  1. *Tier 1 (Accounting Core)*: Docs, `i64` amounts, GL, FIFO, tax, counterparties — TLS 1.3 + `SQLite3MC` + PG TDE/LUKS (readable in `TenantTx` for L0 validation & React 19 Web UI).
  2. *Tier 2 (Standard Envelope)*: INN/SNILS, passports, employee bank accounts, addresses — envelope-encrypted in **Rust memory** (never `pgcrypto`) with per-tenant `HR_DEK` (AES-256-GCM wrapped by KMS/BYOK `KEK`) + separate `HR_BIDX_KEY` for `HMAC-SHA256` Blind Index (`pii_bidx` enables exact search in PG without decryption). Per-row `dek_version` enables zero-downtime key rotation/BYOK.
  3. *Tier 3 (Strict E2EE, Enterprise opt-in)*: `HR_KEK` stays off-server (OS keychain / browser prompt); PG relays opaque `BYTEA`; unauthorized accountants see `***-**-1234` while Tier 1 payroll GL remains verifiable.

---

## 3. `sync_*` Schema Specification

- **PG 19 Server (`FORCE RLS` + InitPlan)**:
  - `sync_tenant_seq(tenant_id PK, last_sync_seq, genesis_id, cas_salt_enc, policy_epoch, updated_at)`
  - `sync_devices(PK(tenant_id, device_id), user_id, device_short_prefix UNIQUE, device_pubkey_ed25519, platform, schema_version, last_acked_mutation_id, last_pulled_sync_seq, min_staff_epoch, status CHECK('ACTIVE','SUSPENDED','REVOKED_WIPE'), revoked_at, last_seen_at)`
  - `sync_command_inbox(PK(tenant_id, idempotency_key), UNIQUE(tenant_id, device_id, mutation_id), command_type, base_sync_seq, hlc_ts, local_chain_hash, device_sig, payload_cbor, outcome_status CHECK('APPLIED','CONFLICT_QUARANTINED','REJECTED_PERMANENT'), assigned_sync_seq, conflict_id, error_code)`
  - `sync_changelog(PK(tenant_id, sync_seq, op_index), table_id SMALLINT, entity_id, op_kind CHECK('I','U','D','S'), row_version, hlc_ts, payload_cbor, committed_at)` + `idx_sync_changelog_entity(tenant_id, table_id, entity_id, sync_seq DESC)`
  - `sync_conflicts(PK(tenant_id, conflict_id), idempotency_key, source_device_id, source_user_id, conflict_code, table_id, entity_id, client_command_cbor, server_snapshot_cbor, resolution_state CHECK('OPEN','RESOLVED_REAPPLIED','RESOLVED_DRAFTED','DISMISSED'), resolved_by, resolved_at)`
  - `sync_snapshots(PK(tenant_id, snapshot_id), base_sync_seq, schema_version, chunk_count, total_rows, total_zstd_bytes, manifest_json, status, expires_at)`
  - `sync_merkle_anchors(PK(tenant_id, anchor_id), period_key, from_chain_index, to_chain_index, merkle_root_sha256, kms_signature, external_anchor_uri)`
- **SQLite3MC `STRICT` Client**:
  - `sync_state(id=1, tenant_id, tenant_genesis_id, device_id, device_short_prefix, sync_mode, confirmed_sync_seq, next_local_mutation_id, last_acked_mutation_id, last_hlc_ts, local_chain_head_hash, local_chain_seq, known_policy_epoch, known_staff_epoch, schema_version)`
  - `sync_command_outbox(mutation_id PK, idempotency_key UNIQUE, command_type, target_table_id, target_entity_id, base_sync_seq, hlc_ts, payload_cbor, local_chain_hash, device_sig, push_state, retry_count, last_error, created_at_ms)`
  - `sync_base_shadow(PK(table_id, entity_id), existed_on_base, base_sync_seq, base_row_cbor)` — enables clean `replay(ConfirmedServerBase, PendingOutbox)` without custom CoW B-tree.
  - `sync_conflicts_local`, `sync_snapshot_progress`, `sync_license_hwm(id=1, license_jwt_ed25519, last_seen_utc_ms, last_boot_uptime_sec, sticky_expired, hmac_seal)`.

---

## 4. 10-Scenario Conflict Matrix & Zero-Loss UX

| # | Conflict Scenario | Class | PG 19 Detection | Deterministic Resolution |
|---|---|---|---|---|
| 1 | 2 PCs edit different fields of same `DRAFT` | `B` | `field_hlc_map` vs `base_values` | Auto **Field-LWW HLC** (tie-break: `device_id`) |
| 2 | 2 PCs edit same lines/amounts of `DRAFT` | `B` | `base_row_version < current` + field overlap | **First-Committer Wins** + **Auto-Fork** (`DRAFT_CONCURRENT_EDIT` in `sync_conflicts`) |
| 3 | Cloud closed period; offline PC posted doc in it | `A+B` | `doc_date <= period_lock.closed_until` | **Reject Seal (`PERIOD_CLOSED`)** → `QUARANTINED_CONFLICT`; rebase rolls back `PROVISIONAL` |
| 4 | 2 offline FIFO issues exceed lot balance | `A` | `SELECT ... FOR UPDATE` lot balance `< 0` | Auto-recalc COGS from next lot + notice; if negative & disallowed → **`FIFO_STOCK_SHORTAGE`** |
| 5 | Backdated offline receipt in open period before sealed issue | `A` | `receipt_date < MAX(sealed_issue_date)` | Keep WORM history; post **Cost Adjustment Entry** at current date or schedule open-period FIFO recalc |
| 6 | Concurrent edit of `ref_counterparties` | `C` | Compare `base_values` by field class | Descriptive (phone/email) → **Field-LWW HLC**; Fiscal (INN/KPP, IBAN, tax regime) → **`FISCAL_MASTER_DATA_CONFLICT`** |
| 7 | 2 offline PCs post docs claiming next number | `A+B` | Mode check + `UNIQUE(tenant_id, doc_series, doc_num)` | Default (`TMP-*`): no conflict (PG19 assigns at Seal); Node series (`N01-*`): disjoint; manual dup → `NUMBER_COLLISION` |
| 8 | Cloud `SEALED_CLOUD`/`STORNO`; offline PC edits draft | `B→A` | `current_state IN ('SEALED_CLOUD','STORNO_REVERSED')` | **Block (`DOC_ALREADY_SEALED`)** → save edit in `sync_conflicts` ("Create storno/correction") |
| 9 | Cloud soft-deletes (`is_deleted`) ref used by offline doc | `B+C` | Active ref check (no physical `DELETE`) | FK intact; draft allowed with `REFERENCED_ENTITY_ARCHIVED`; Seal blocked until ref replaced/restored |
| 10 | User rights reduced or device revoked before online sync | `A`/Auth | `user_roles` + `staff_epoch` in `TenantTx` | Revoked device → `403 DEVICE_REVOKED_WIPE`; reduced rights → `INSUFFICIENT_PERMISSIONS` quarantine |

- **UX**: Status badges (`Draft` / amber `Posted Locally (pending cloud)` + preliminary print stamp / green `Sealed 🔒` / red `Needs Resolution (N)`). Conflict Center shows semantic diff + 1-click actions (shift date to open period, partial ship + backorder, create storno+correction, pick canonical INN/IBAN). **Zero input loss** (`client_command_cbor` always preserved).

---

## 5. Licensing, Instant Revocation & PASS-2 Scope/DST

- **Graceful Subscription Degradation**: `ACTIVE` (Ed25519 offline lease 14–30d, auto-renewed on Pull) → `GRACE_PERIOD` (days 1–14, full sync) → `CLOUD_SUSPENDED` (>14d: Cloud = Read-Only Archive; Desktop = `LOCAL_AUTONOMOUS` if licensed or Local Read-Only; `402 SUBSCRIPTION_EXPIRED`, `sync_command_outbox` preserved).
- **4-Layer Clock-Rollback Defense**: (1) Compiled-in Ed25519 pubkey (`kid` rotation, finite `exp`); (2) Dual-stored High-Water Mark `last_seen_utc_ms` in HMAC-sealed `sync_license_hwm` + OS Keychain/DPAPI (`max` on boot); (3) Monotonic OS `boot_uptime` cross-check (`15 min` NTP drift tolerance); (4) `sticky_expired = 1` latches permanently on `exp` or rollback beyond tolerance.
- **Instant Revocation (`staff_epoch` / `policy_epoch`) & Crypto-Shredding**:
```mermaid
flowchart LR
    Admin["Admin on Portal: Revoke/Fire"] --> PG["PG19 Tx: staff_epoch += 1, status = REVOKED_WIPE"]
    PG --> Cache["Redis Pub/Sub: Invalidate Epoch Cache"]
    PG --> WS["WS Poke Hub: Send signed CONTROL: REVOKE_WIPE + drop socket"]
    Cache --> Gate["aifina-api + TenantTx: JWT.staff_epoch == DB.staff_epoch"]
    Gate -- "Mismatch / REVOKED_WIPE" --> Err["403 DEVICE_REVOKED_WIPE (Ed25519 signed)"]
    WS --> Laptop["Desktop (on reconnect)"]
    Err --> Laptop
    Laptop --> Shred["Rust Crypto-Shredding: Close SQLite3MC + zero RAM -> delete Keychain/DPAPI wrap key -> overwrite .db/-wal headers & unlink"]
```
  - *Threat-model boundary*: Network wipe cannot reach a permanently air-gapped stolen laptop with root; mitigate via OS full-disk encryption (BitLocker/FileVault), PIN/biometric SQLite3MC key lock, and 24–72h corporate offline leases.
- **PASS-2 Scope vs PASS-3**: PASS-2 = Hub-and-Spoke (`PG 19` center), 353-table `aifina-schema-gen`, full Desktop structured replica + lazy CAS, bidirectional Initial Sync, delta+Poke, Conflict Center, Ed25519 licensing, epoch revocation. **Deferred to PASS-3**: P2P/LAN sync, char-level text CRDTs (Yjs/Automerge), distributed FIFO Escrow quotas, Partial Sync for mobile.
- **9-Phase PASS-2 Plan (23.5–31.5 person-weeks)**:
  1. Schema & `aifina-schema-gen` (2.0–2.5 pw)
  2. Push/Pull core + `sync_seq` (3.5–4.5 pw)
  3. Accounting Sealing + 2-tier Merkle (3.0–4.0 pw)
  4. Conflict Engine & `sync_base_shadow` Rebase (3.0–4.0 pw)
  5. Bidirectional Initial Sync + Split-Brain wizard (2.5–3.5 pw)
  6. WS Poke Hub + `HMAC` CAS + HR PII Vault (2.0–3.0 pw)
  7. Ed25519 Licensing + Epoch Revocation + Crypto-Shredding (2.0–2.5 pw)
  8. Flutter & React 19 UI/UX (3.0–4.0 pw)
  9. **DST Verification (`turmoil` + `proptest`, VOPR-style, 10,000+ seeds)** + PG19 `pg_stat_lock` stress + 2-role `Paired FORCE RLS` audit (2.5–3.5 pw).
  - **7 DST Oracle Invariants**: (1) Bitwise convergence PG19 == SQLite3MC; (2) `SUM(debit) == SUM(credit)` before/during/after every Rebase; (3) Idempotency under duplicate/reordered Push; (4) Zero closed-period penetration & unbroken Merkle chain; (5) Zero input loss; (6) Gapless/unique numbering; (7) Zero cross-tenant leakage.
