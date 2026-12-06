# P8.2 · Материал #27 — Локальный `aifina-dev-mcp` (12 тулов), `crates/aifina-cli` (`<= 2 s`), 2-TX Co-Commit и RFC 9457 `hint`

> **Карточка задачи:** [`P8.2-prepare-edit-approve-commit-2tx-cocommit-and-dev-mcp.md`](../../P8.2-prepare-edit-approve-commit-2tx-cocommit-and-dev-mcp.md)  
> **Нормативные спеки:** [`v2/01 Rust ERP SDK & Pins`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`v2/03 Studio 2.0 & AI-First AX §5`](../../../../specs/v2/03-studio-managed-forms-and-3level-sdk.md) · [`aifina-dev-mcp-tools.v1.schema.json`](../../../../examples/schemas/aifina-dev-mcp-tools.v1.schema.json) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)  
> **Источники синтеза:** W27 Carbon + Neon (12 Poka-Yoke тулов `aifina-dev-mcp`, `aifina check --json <= 2s`, `aifina dev < 1s`, RFC 9727 `/.well-known/api-catalog`, `llms.txt`, `SKILL.md`, 2-TX `Prepare → Edit → Approve → Commit` + `HumanActorProof` + `409 Conflict` с `changed_fields` и `hint`).

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1. Синхронизация с `§2 Locked Write Set` (`P8.2`)
| Операция | Путь файла | Роль модуля |
|---|---|---|
| Create | `crates/aifina-rs/crates/aifina-api/src/mcp/hitl/{mod,structured_diff_preview,aead_mrtr_state_codec,two_tx_cocommit,pdp_period_commit_authorizer}.rs` | Раунд 1 `Prepare`, AEAD `XChaCha20-Poly1305` `requestState`, `edit_and_commit < 10 ms` (0 LLM), `TX1 Lease Claim + TX2 Atomic Co-Commit` с каноном блокировок |
| Create | `crates/aifina-rs/crates/aifina-api/src/ax_discovery.rs` | `GET /llms.txt`, `GET /llms-full.txt`, `.md` суффиксы, `GET /.well-known/api-catalog` (RFC 9727) |
| Create | `crates/aifina-rs/crates/aifina-authz/src/xpia/{mod,three_layer_xpia_barrier}.rs` | `SpotlightingEncoder` + HMAC `x-provenance`, `FrozenPlanBounds` (`plan_sha256` JCS), `TwoSessionTaintAirlock` |
| Create | `crates/aifina-rs/crates/aifina-cli/Cargo.toml` + `src/main.rs` + `src/commands/{mod,init,add,dev,check,test,replay,inspect,pack,publish,upgrade}.rs` | Единый нативный Rust CLI `aifina` (0 подпроцессов Node/Python/JVM) |
| Create | `crates/aifina-rs/crates/aifina-cli/src/dev_mcp/{mod,tools_12}.rs` | Локальный `aifina-dev-mcp` (`aifina mcp dev` по `stdio`, 0 auth, ровно 12 тулов) |
| Create | `docs/llms.txt`, `docs/llms-full.txt`, `docs/skills/aifina-sdk/SKILL.md` | AI-First поверхности обнаружения (`llms.txt <= 50 000` симв.) |
| Create | `apps/aifina-client/lib/src/renderers/af_hitl_approval_drawer.dart`, `apps/aifina-web/src/components/AfHitlApprovalDrawer.tsx` | Тонкие рендереры `StructuredDiffPreview` (0% бизнес-логики, строковый `minor`) |
| Modify | `crates/aifina-rs/Cargo.toml`, `aifina-api/src/{mcp/stateless_handler,router}.rs`, `aifina-authz/src/lib.rs`, `aifina-studio/src/builtin_schemas.rs` | Подключение `aifina-cli`, `TwoTxCoCommitOrchestrator`, `hitl.approval_drawer` |

### 1.2. Точные зависимости (`crates/aifina-rs/crates/aifina-cli/Cargo.toml`)
```toml
[package]
name = "aifina-cli"
version.workspace = true
edition = "2024"
rust-version = "1.99.1"

[lints]
workspace = true # unsafe_code = "forbid", unwrap_used = "deny", clippy::float_arithmetic = "deny"

[dependencies]
aifina-core.workspace = true
aifina-ports.workspace = true
aifina-studio.workspace = true
aifina-ledger.workspace = true
aifina-tax.workspace = true
aifina-store-sqlite.workspace = true
aifina-store-pg.workspace = true
aifina-wasm-host.workspace = true
clap = { version = "4.5", features = ["derive"] }
# КРИТИЧНО: default-features = false, без chrono и без auth!
rmcp = { version = "=3.12.1", default-features = false, features = ["base64", "macros", "server", "transport-io"] }
cel = { workspace = true } # =0.16.1, default-features = false (0 cel-interpreter!)
serde-saphyr = { workspace = true } # YAML 1.2 (0 serde_yaml!)
oneyaml = { workspace = true }      # 1.2.0
jsonschema = { workspace = true }   # Draft 2020-12
serde_json_canonicalizer = { workspace = true } # =0.4.1
wasmparser = { workspace = true }   # 0.228 (WasmFeatures::FLOATS = false)
wit-parser = "0.228"
rayon = "1.10"
blake3 = { workspace = true }
jiff = { workspace = true, features = ["serde"] }
tokio = { workspace = true }
tracing = { workspace = true }
tracing-subscriber = { workspace = true }
```

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1. Локальный `aifina-dev-mcp` (`aifina mcp dev`, ровно 12 Poka-Yoke тулов)
Имена тулов и входные аргументы **1-в-1 соответствуют** [`aifina-dev-mcp-tools.v1.schema.json`](../../../../examples/schemas/aifina-dev-mcp-tools.v1.schema.json) (`additionalProperties: false`). `inputSchema` каждого тула в `tools/list` = подсхема `oneOf[i].properties.arguments` этого файла (с `"type": "object"` на корне, как требует MCP), а входящий `tools/call` валидируется `jsonschema` (Draft 2020-12) по всей обёртке `{toolName, arguments}` до исполнения (ровно одна ветка `oneOf`). Весь лог-поток `tracing` строго направляется в `std::io::stderr` — любой байт в `stdout` разрушает JSON-RPC поток по `stdio`.

| # | Имя тула (`toolName`) | Обязательные аргументы (`v1.schema.json`) | Ключевые поля `outputSchema` (`structuredContent`) |
|---|---|---|---|
| 1 | `aifina_search_docs` | `query` (`2..256`), опц. `section` (`all\|studio\|tax\|ledger\|wasm\|mcp\|oem\|ddl`), `limit` (`1..20`) | `index_version`, `hits[{doc_uri, section_title, bm25_score_milli: u32, snippet_markdown}]` |
| 2 | `aifina_get_schema` | `schemaName` (`ui-schema-v2\|atcp-v2-manifest\|atcp-v2-xsd-mapping\|axioma-ir-v2\|af-app-bridge-sep1865\|amendment-proposal-v2\|openapi-v1`) | `schema_id`, `format`, `sha256`, `content`, `invariants[]` |
| 3 | `aifina_inspect_sdk` | `target` (`^[a-z][a-z0-9_.:/-]{1,127}$`), опц. `includeSlots`, `includeCommands` | `aifina_version`, `uniffi_abi_version: "0.31.0"`, `symbols[]`, `constraints{chrono_forbidden: true, float_money_forbidden: true, country_tokens_in_core_forbidden: true}` |
| 4 | `aifina_plan_extension` | `goal` (`10..2000`), `preferredLevel` (`L1_STUDIO\|L2A_WASM\|L2B_APP\|L3_OEM`), опц. `targetEntities` (`<=16`) | `recommended_level`, `ai_forbidden`, `scaffold_command`, `required_files[]`, `verification_steps[]` |
| 5 | `aifina_validate_studio_yaml` | `yamlPath` (`*.aifina.yaml`), опц. `checkCelZeroFloat` | `valid`, `elapsed_ms`, `compiled_cel_rules`, `country_tokens_found`, `problems[]` (RFC 9457) |
| 6 | `aifina_validate_ui_schema` | `schemaJson` (`2..262144`), опц. `enforceAxfBudget` | `valid`, `verified_bindings_count`, `float_inputs_detected`, `catalog_guard_violations[]`, `problems[]` |
| 7 | `aifina_validate_wit` | `witPath` (`*.wit`), `wasmPath` (`*.wasm`), опц. `forbidFloatOpcodes` (`const: true`; при отсутствии сервер всё равно запрещает float-опкоды) | `valid`, `resolved_package`, `imports[]`, `exports[]`, `float_instructions_found`, `forbidden_wasi_imports[]`, `problems[]` |
| 8 | `aifina_check_double_entry` | `lines[2..500]` (`{side: DEBIT\|CREDIT, accountCode, amount: {minor: "^(?:0\|-?[1-9][0-9]{0,18})$", currency: "^[A-Z]{3}$"}}`) | `balanced`, `currency_buckets[{currency, debit_minor, credit_minor, imbalance_minor}]`, `problems[]` |
| 9 | `aifina_run_tests` | `scope` (`studio\|wasm\|tax\|ledger\|all`), опц. `filter`, `measureWasmMetrics` | `passed`, `total`, `passed_count`, `failed_count`, `instruction_count`, `memory_usage_kib`, `module_size_kib`, `rls_verified`, `failures[]` |
| 10 | `aifina_replay_hook` | `docId` (`^doc_[0-7][0-9A-HJKMNP-TV-Z]{25}$`), `wasmPath` (`*.wasm`), опц. `disableMemoryCow` (`const: true`) | `outcome` (`SUCCESS\|TRAP_OUT_OF_FUEL\|DOUBLE_ENTRY_IMBALANCE\|SNAPSHOT_MISMATCH`), `instruction_count`, `peak_memory_kib`, `output_sha256`, `emitted_lines[]` |
| 11 | `aifina_explain_error` | `problemCode` (`^aifina\.[a-z0-9_]+\.[a-z0-9_]+$`), опц. `problemTypeUri` (`^urn:aifina:problem:...$`) | `problem_code`, `type_uri`, `category`, `invariant_rule`, `root_cause`, `fix_steps[]`, `minimal_patch_example`, `doc_uri` |
| 12 | `aifina_generate_fixture` | `fixtureKind` (`sales_invoice\|advance_receipt\|upd_503\|tax_quote_ru\|tax_quote_ae\|studio_record`), `currency`, опц. `seed` | `fixture_id`, `seed`, `minted_ulids[]`, `canonical_json`, `sha256`, `expected_invariants[]` |

```rust
// crates/aifina-rs/crates/aifina-cli/src/dev_mcp/mod.rs
#![forbid(unsafe_code)]

use rmcp::{ServerHandler, ServiceExt, transport::io::stdio};

pub const DEV_MCP_EXACT_TOOL_COUNT: usize = 12;

/// Запуск `aifina mcp dev` по stdio (0 auth, 0 логов в stdout).
pub async fn run_dev_mcp_stdio<H>(handler: H) -> Result<(), String>
where
    H: ServerHandler + Send + 'static,
{
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .try_init()
        .ok();

    let running = handler.serve(stdio()).await.map_err(|e| e.to_string())?;
    let _ = running.waiting().await.map_err(|e| e.to_string())?;
    Ok(())
}
```

### 2.2. Единый Rust CLI `crates/aifina-cli` и конвейер `aifina check --json` (`SLA <= 2 000 мс`)
Все 11 подкоманд CLI (`init`, `add page|hook`, `dev`, `check --json`, `test [--dual-db]`, `replay <doc_id>`, `inspect sdk`, `pack`, `publish`, `upgrade <from> <to> --explain`, `mcp dev`) работают без Node.js/Python/JVM. Команда `aifina check --json` исполняет 6 независимых фаз параллельно через `rayon` поверх контентно-адресуемого кэша `.aifina/cache/blake3/`:

| Параллельная фаза `aifina check --json` | Движок в `aifina-cli` | Проверяемые инварианты | Бюджет p99 (cold / warm) |
|---|---|---|---|
| **1. Schema & Manifest Pass** | `serde-saphyr` + `jsonschema` (Draft 2020-12 `.offline()`) | `aifina.toml`, `*.aifina.yaml`, `UiSchemaV2`, `CatalogGuard` (`UNALLOWED_PARENT`/`UNALLOWED_CHILD`, `AXF v1`) | `25 мс` / `4 мс` |
| **2. Zero-Float CEL Pass** | `cel = "=0.16.1"` (`default-features = false`) | 3-слойный Zero-Float гейт + `with_max_iterations(1_024)` + верификация переменных против схемы | `45 мс` / `8 мс` |
| **3. Core Neutrality & Zero-Float AST** | `aho-corasick` + токен-сканер | `0` `f32`/`f64`/`number` в денежных полях; `0` страновых токенов вне `packs/<iso>` | `55 мс` / `10 мс` |
| **4. WIT & WASM Determinism Pass** | `wit-parser` + `wasmparser` (`WasmFeatures::FLOATS = false`) | Совместимость с `aifina:docs@1.0.0`, `0` float-опкодов, запрет `wasi:sockets`/`wall-clock`/`random` | `140 мс` / `18 мс` |
| **5. Ephemeral SQLite STRICT + RLS** | `rusqlite = "=0.43.0"` (`sqlite3mc 2.7.1`, `:memory:`) | Прогон DDL, проверка `tenant_id`/`org_id`, `cst_record`/`cst_module_link` без `ALTER TABLE` ядра | `210 мс` / `20 мс` |
| **6. Double-Entry & Fuel Smoke Pass** | `aifina-ledger` + `aifina-wasm-host` (`Wasmtime =51.0.1`) | `SUM(debit) == SUM(credit)` в `i128` по валютам; `fuel <= 10_000_000`, `mem <= 16 MiB`, `epoch <= 15 ms` | `360 мс` / `25 мс` |
| **Критический путь (fan-in)** | `rayon::scope` + RFC 9457 JSON | **Итого: `<= 650 мс` cold / `< 90 мс` warm (SLA `<= 2 000 мс`)** | **SLA `<= 2 000 мс`** |

- **`aifina dev` (`< 1 s`):** поднимает локальный SQLite `STRICT` WAL-стенд + file-watcher с hot-reload схем `UiSchemaV2` и WASM-хуков.
- **`aifina init`:** создаёт шаблон проекта + автогенерирует `AGENTS.md` и `CLAUDE.md` (`@AGENTS.md`).
- **`aifina add hook`:** генерит шаблон строго под Rust `wasm32-wasip2` или Javy v9.1.0 TS dynamic linking (`componentize-js` и `componentize-py` запрещены!).
- **`aifina test`:** печатает `instructionCount`, `memoryUsageKiB`, `moduleSizeKiB`; перед `aifina pack` обязателен зелёный прогон `--dual-db` (`SQLite STRICT` И `PostgreSQL 19 FORCE RLS` под `axioma_app`).

### 2.3. Протокол 2-TX Co-Commit (`Prepare → Edit → Approve → Commit`) и `two_tx_cocommit.rs`
На Раунде 1 (`Prepare`) генерируется одноразовый `raw_token` (`32 B` CSPRNG в `Zeroizing<Vec<u8>>`), в `agt_pending_approval` сохраняется **только** `token_sha256_hex = SHA256(server_pepper || raw_token)` (`0` сырых токенов в БД и памяти!), а клиенту возвращается `resultType: "input_required"` + AEAD `XChaCha20-Poly1305` `requestState` с AAD `(org_id, principal_user_id, active_persona, policy_epoch, engagement_epoch, schema_pin, tool_name, args_fingerprint_sha256)`.

```rust
// crates/aifina-rs/crates/aifina-api/src/mcp/hitl/two_tx_cocommit.rs
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PlanState {
    Prepared,
    Edited,
    Approved,
    Committed,
    Conflicted,
    Rejected,
    Superseded,
    Expired,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HumanActorProof {
    pub proof_id: String,
    pub human_actor_id: String,     // MUST != record.initiator_actor_id (SoD; actor = инициатор prepare())
    pub signed_plan_sha256: String, // MUST == plan.plan_sha256 (plan_sha256 уже связывает plan_id + prepare_nonce_hex)
    pub auth_method: String,        // "webauthn_passkey" | "oidc_hwk_mfa" | "ukep_ed25519"
    // Подпись над NUL-разделённым preimage (ни одно поле не содержит \0):
    // "aifina:approve:v1\0" org_id \0 plan_id \0 plan_sha256 \0 facts_hash \0 human_actor_id \0 proof_id \0 expires_at_unix_ms(decimal)
    pub signature_b64: String,
    pub expires_at_unix_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TwoTxPlanRecord {
    pub plan_id: String,
    pub prepare_nonce_hex: String, // 128-бит CSPRNG, входит в CanonicalFrozenPlan -> уникальный plan_sha256
    pub tenant_id: String,
    pub org_id: String,
    pub initiator_actor_id: String, // actor, вызвавший prepare() (ИИ или человек); база SoD-проверки
    pub operation_id: String,
    pub target_entity_id: String,
    pub state: PlanState,
    pub plan_sha256: String,
    pub facts_hash: String,
    pub schema_pin: String,
    pub total_minor: i64,
    pub derived_from_untrusted: bool,
    pub op_ai_forbidden: bool,
    pub op_requires_human_approval: bool,
    pub source_revisions: BTreeMap<String, u64>,
    pub approval: Option<HumanActorProof>,
    pub expires_at_unix_ms: i64,
    pub committed_idempotency_key: Option<String>,
    pub committed_cmd_receipt_id: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Rfc9457Problem {
    #[serde(rename = "type")]
    pub type_uri: String,
    pub code: String,
    pub status: u16,
    pub title: String,
    pub detail: String,
    pub instance: String,
    pub category: &'static str,
    pub retryable: bool,
    #[serde(rename = "retryAfter", skip_serializing_if = "Option::is_none")]
    pub retry_after: Option<u32>,
    #[serde(rename = "ownerActionRequired")]
    pub owner_action_required: bool,
    pub hint: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changed_fields: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CoCommitDecision {
    ExecuteInTx2,
    IdempotentReplay { cmd_receipt_id: String },
}

/// Детерминированный верификатор фазы `TX2 Atomic Co-Commit` (выполняется ВНУТРИ SQL-транзакции
/// после строгого канона блокировок: period_lock -> placement_epoch -> autonomy_limit -> confirmation_lease).
/// `record` читается `FOR UPDATE` в Замке 4; `tx_now_unix_ms` — ТОТ ЖЕ `$now`, что в CAS `expires_at > $now`
/// (0 обращений к часам приложения -> 0 расхождения TTL между Rust и СУБД);
/// `live_facts_hash` и `live_revisions` вычислены сервером из строк, заблокированных `FOR UPDATE` в этой же TX2;
/// `verify_human_sig(proof, org_id, plan_id, facts_hash)` резолвит ключ строго по `human_actor_id`
/// с `actor_kind = human` (не AI/service) и проверяет подпись над preimage из `HumanActorProof`.
#[allow(clippy::too_many_arguments)]
pub fn verify_tx2_commit_gate(
    record: &TwoTxPlanRecord,
    caller_tenant_id: &str,
    caller_org_id: &str,
    caller_is_ai: bool,
    supplied_plan_sha256: &str,
    supplied_facts_hash: &str,
    live_facts_hash: &str,
    idempotency_key: &str,
    auto_approve_limit_minor: i64,
    tx_now_unix_ms: i64,
    live_revisions: &BTreeMap<String, (u64, Vec<String>)>,
    verify_human_sig: impl Fn(&HumanActorProof, &str, &str, &str) -> bool,
) -> Result<CoCommitDecision, Box<Rfc9457Problem>> {
    // 0. Zero-Trust Tenant/Org isolation
    if record.tenant_id != caller_tenant_id || record.org_id != caller_org_id {
        return Err(Box::new(Rfc9457Problem {
            type_uri: "urn:aifina:problem:tx2:plan-not-found".into(),
            code: "aifina.tx2.plan_not_found".into(),
            status: 404,
            title: "Prepared plan not found".into(),
            detail: "Plan does not exist in active organization scope.".into(),
            instance: format!("urn:aifina:plan:{}", record.plan_id),
            category: "authz",
            retryable: false,
            retry_after: None,
            owner_action_required: false,
            hint: "Call prepare() inside the active organization to mint a fresh plan_id.".into(),
            changed_fields: None,
        }));
    }

    // 1. Hard ban ai_forbidden (payments, UKEP, TKS)
    if record.op_ai_forbidden && caller_is_ai {
        return Err(Box::new(Rfc9457Problem {
            type_uri: "urn:aifina:problem:authz:ai-forbidden".into(),
            code: "aifina.authz.ai_forbidden".into(),
            status: 403,
            title: "Operation forbidden for AI actors".into(),
            detail: format!("Operation '{}' has ai_forbidden=true.", record.operation_id),
            instance: format!("urn:aifina:plan:{}", record.plan_id),
            category: "security",
            retryable: false,
            retry_after: None,
            owner_action_required: true,
            hint: "Do not retry via MCP. Leave draft in human approval queue for Treasury/UKEP UI.".into(),
            changed_fields: None,
        }));
    }

    // 2. Idempotent replay or terminal state check
    match record.state {
        PlanState::Committed => {
            if record.committed_idempotency_key.as_deref() == Some(idempotency_key)
                && bool::from(record.plan_sha256.as_bytes().ct_eq(supplied_plan_sha256.as_bytes()))
            {
                if let Some(ref receipt) = record.committed_cmd_receipt_id {
                    return Ok(CoCommitDecision::IdempotentReplay {
                        cmd_receipt_id: receipt.clone(),
                    });
                }
            }
            return Err(Box::new(Rfc9457Problem {
                type_uri: "urn:aifina:problem:idempotency:fingerprint-mismatch".into(),
                code: "aifina.idempotency.fingerprint_mismatch".into(),
                status: 409,
                title: "Idempotency key or plan hash conflict".into(),
                detail: "Plan is already committed with a different idempotency_key or plan_sha256.".into(),
                instance: format!("urn:aifina:plan:{}", record.plan_id),
                category: "concurrency",
                retryable: false,
                retry_after: None,
                owner_action_required: false,
                hint: "Inspect plan status before creating a new operation.".into(),
                changed_fields: None,
            }));
        }
        PlanState::Conflicted | PlanState::Rejected | PlanState::Superseded | PlanState::Expired => {
            return Err(Box::new(Rfc9457Problem {
                type_uri: "urn:aifina:problem:tx2:plan-terminal".into(),
                code: "aifina.tx2.plan_terminal".into(),
                status: 410,
                title: "Prepared plan is no longer committable".into(),
                detail: format!("Plan is in terminal state {:?}.", record.state),
                instance: format!("urn:aifina:plan:{}", record.plan_id),
                category: "state",
                retryable: true,
                retry_after: None,
                owner_action_required: false,
                hint: "Fetch latest entity state and invoke prepare() to obtain a new plan_id.".into(),
                changed_fields: None,
            }));
        }
        PlanState::Prepared | PlanState::Edited | PlanState::Approved => {}
    }

    // 3. TTL check against the single transaction-pinned clock (0 chrono, 0 app-clock TOCTOU)
    let now_ms = tx_now_unix_ms;
    if now_ms >= record.expires_at_unix_ms {
        return Err(Box::new(Rfc9457Problem {
            type_uri: "urn:aifina:problem:tx2:plan-expired".into(),
            code: "aifina.tx2.plan_expired".into(),
            status: 410,
            title: "Prepared plan TTL expired".into(),
            detail: "Plan exceeded its 15-minute validity window before Commit.".into(),
            instance: format!("urn:aifina:plan:{}", record.plan_id),
            category: "state",
            retryable: true,
            retry_after: None,
            owner_action_required: false,
            hint: "Re-run prepare() to refresh plan_sha256 and TTL.".into(),
            changed_fields: None,
        }));
    }

    // 4. Constant-time FrozenPlanBounds `plan_sha256` & `facts_hash` verification
    let plan_ok = bool::from(record.plan_sha256.as_bytes().ct_eq(supplied_plan_sha256.as_bytes()));
    // facts_hash: эхо клиента И живой пересчёт из заблокированных строк (закрывает TOCTOU Prepare -> Commit)
    let facts_ok = bool::from(record.facts_hash.as_bytes().ct_eq(supplied_facts_hash.as_bytes()))
        & bool::from(record.facts_hash.as_bytes().ct_eq(live_facts_hash.as_bytes()));
    if !plan_ok || !facts_ok {
        return Err(Box::new(Rfc9457Problem {
            type_uri: "urn:aifina:problem:tx2:plan-bounds-mismatch".into(),
            code: "aifina.tx2.plan_bounds_mismatch".into(),
            status: 409,
            title: "FrozenPlanBounds or facts_hash mismatch".into(),
            detail: "Supplied plan_sha256/facts_hash diverges from server-frozen Prepare snapshot.".into(),
            instance: format!("urn:aifina:plan:{}", record.plan_id),
            category: "security",
            retryable: false,
            retry_after: None,
            owner_action_required: true,
            hint: "Pass exact plan_sha256 and facts_hash from Prepare/Edit; never mutate payload at Commit.".into(),
            changed_fields: None,
        }));
    }

    // 5. Mandatory HumanActorProof gate (strict SoD: proof.human_actor_id != record.initiator_actor_id)
    //    op_ai_forbidden (платежи/УКЭП/ТКС) ВСЕГДА требует proof — даже для не-AI service/autopilot акторов (0 авто-списаний).
    let needs_human = record.op_requires_human_approval
        || record.op_ai_forbidden
        || record.derived_from_untrusted
        || record.total_minor > auto_approve_limit_minor;
    if needs_human {
        let valid_human = record.state == PlanState::Approved
            && record.approval.as_ref().is_some_and(|p| {
                now_ms <= p.expires_at_unix_ms
                    && p.human_actor_id != record.initiator_actor_id
                    && bool::from(p.signed_plan_sha256.as_bytes().ct_eq(record.plan_sha256.as_bytes()))
                    && verify_human_sig(p, &record.org_id, &record.plan_id, &record.facts_hash)
            });
        if !valid_human {
            return Err(Box::new(Rfc9457Problem {
                type_uri: "urn:aifina:problem:authz:human-approval-required".into(),
                code: "aifina.authz.human_approval_required".into(),
                status: 403,
                title: "Valid HumanActorProof required".into(),
                detail: "Plan is tainted, exceeds auto_approve_limit_minor, or requires human sign-off (SoD: approver != initiator).".into(),
                instance: format!("urn:aifina:plan:{}", record.plan_id),
                category: "security",
                retryable: false,
                retry_after: None,
                owner_action_required: true,
                hint: "Request an authorized human accountant to inspect server-rendered StructuredDiffPreview and sign plan_sha256.".into(),
                changed_fields: None,
            }));
        }
    }

    // 6. Optimistic concurrency check under SELECT ... FOR UPDATE (409 Conflict + changed_fields + hint)
    // Fail-closed: сущность, удалённая/не заблокированная в TX2, трактуется как конфликт (а не молча пропускается).
    for (entity_id, &frozen_rev) in &record.source_revisions {
        let Some((actual_rev, changed)) = live_revisions.get(entity_id) else {
            return Err(Box::new(Rfc9457Problem {
                type_uri: "urn:aifina:problem:tx2:revision-conflict".into(),
                code: "aifina.tx2.revision_conflict".into(),
                status: 409,
                title: "Source document deleted or not locked between Prepare and Commit".into(),
                detail: format!("Entity '{entity_id}' is absent from the TX2 FOR UPDATE snapshot."),
                instance: format!("urn:aifina:plan:{}", record.plan_id),
                category: "concurrency",
                retryable: true,
                retry_after: None,
                owner_action_required: needs_human,
                hint: format!("Verify '{entity_id}' still exists, then call prepare() again."),
                changed_fields: Some(vec!["*".into()]),
            }));
        };
        {
            if *actual_rev != frozen_rev {
                return Err(Box::new(Rfc9457Problem {
                    type_uri: "urn:aifina:problem:tx2:revision-conflict".into(),
                    code: "aifina.tx2.revision_conflict".into(),
                    status: 409,
                    title: "Source document modified between Prepare and Commit".into(),
                    detail: format!(
                        "Entity '{entity_id}' changed from revision {frozen_rev} to {actual_rev}."
                    ),
                    instance: format!("urn:aifina:plan:{}", record.plan_id),
                    category: "concurrency",
                    retryable: true,
                    retry_after: None,
                    owner_action_required: needs_human,
                    hint: format!(
                        "Fetch latest '{entity_id}' (rev {actual_rev}), call prepare() to recompute plan_sha256, and re-obtain approval if needed."
                    ),
                    changed_fields: Some(changed.clone()),
                }));
            }
        }
    }

    Ok(CoCommitDecision::ExecuteInTx2)
}

/// Вычисление `token_sha256_hex = SHA256(server_pepper || raw_token)` (0 хранения `raw_token`).
pub fn hash_confirmation_token(server_pepper: &[u8; 32], raw_token: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(server_pepper);
    h.update(raw_token);
    hex::encode(h.finalize())
}
```

### 2.4. RFC 9727 `GET /.well-known/api-catalog` (`ax_discovery.rs`)
Отвечает `Content-Type: application/linkset+json; profile="https://www.rfc-editor.org/info/rfc9727"` (на `HEAD` — заголовок `Link: </.well-known/api-catalog>; rel="api-catalog"`):
```json
{
  "linkset": [
    {
      "anchor": "https://api.aifina.io/.well-known/api-catalog",
      "item": [
        { "href": "https://api.aifina.io/api/v1", "title": "AiFina Core ERP REST API v1" },
        { "href": "https://api.aifina.io/mcp/v1", "title": "AiFina Production Stateless MCP (2026-07-28)" }
      ]
    },
    {
      "anchor": "https://api.aifina.io/api/v1",
      "service-desc": [{ "href": "https://api.aifina.io/contracts/openapi/aifina-v1.openapi.json", "type": "application/openapi+json;version=3.1" }],
      "service-doc": [{ "href": "https://api.aifina.io/llms.txt", "type": "text/markdown" }]
    },
    {
      "anchor": "https://api.aifina.io/mcp/v1",
      "service-desc": [{ "href": "https://api.aifina.io/.well-known/mcp-server-card.json", "type": "application/json" }],
      "service-doc": [{ "href": "https://api.aifina.io/llms-full.txt", "type": "text/markdown" }]
    }
  ]
}
```

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1. Канонический порядок блокировок `TX1` и `TX2` (Dual-DB: PG 19 + SQLite `STRICT`)
1. **`TX1` (`Lease Claim` в `agt_cmd_receipt`):**
   - `lease_token` (`PrefixedUlid` `cmd_...`), `lease_until = now + 30s`, `transaction_timeout <= 25s`.
   - PG 19 (единственный вариант, синхронно с карточкой): `INSERT INTO agt_cmd_receipt (...) VALUES (...) ON CONFLICT (org_id, idempotency_key) DO SELECT FOR UPDATE RETURNING *`; затем по возвращённой строке: `completed | failed_terminal` → replay/`-32021`; `in_flight` и `lease_until > now()` → `409 aifina.idempotency.in_flight` (`retryAfter`); `in_flight` и `lease_until <= now()` → фенсинг-CAS `UPDATE agt_cmd_receipt SET lease_token = $new, lease_until = now() + interval '30 s' WHERE org_id = $1 AND idempotency_key = $2 AND lease_token = $observed AND lease_status = 'in_flight'` (`rows != 1` → `409`). SQLite: `BEGIN IMMEDIATE` + `SELECT` + та же ветвь + `INSERT`/CAS-`UPDATE`.
2. **`TX2` (`Atomic Co-Commit`, единый порядок во избежание deadlock):**
   1. 1-RTT 8-GUC пролог `set_config(..., true)` + `pg_advisory_xact_lock_shared(hashtextextended('org:' || org_id, 0))`;
   2. **Замок 1 (`period_lock`):** `SELECT lock_status FROM fin_period_lock ... FOR SHARE` + `tax_period_lock ... FOR SHARE`;
   3. **Замок 2 (`placement_epoch` / `policy_epoch` / `engagement_epoch`):** `axioma.assert_write_admission(org_id)` + `SELECT epoch FROM authz_policy_epoch ... FOR SHARE` + проверка `Pdp::can(principal, ability)`, `schemaPin`; затем `SELECT id, revision FROM <сущности плана> WHERE org_id = $1 AND id = ANY($ids) ORDER BY id FOR UPDATE` → `live_revisions` + серверный пересчёт `live_facts_hash` (`sha256:` + `SHA256("aifina:facts:v1\0" || JCS{atcp_pack_sha256, fx_rate_ids, party_bank_account_rev, source_revisions, schema_pin})`);
   4. **Замок 3 (`autonomy_limit`):** `UPDATE agt_autonomy_grants SET used_minor = used_minor + $amt WHERE ... AND $amt > 0 AND used_minor <= cap_minor - $amt` (без переполнения `i64`, в SQLite — без неявного перехода в `REAL`; `rows == 0` → `409 aifina.autopilot.limit_exceeded`);
   5. **Замок 4 (`confirmation_lease`):** CAS `UPDATE agt_pending_approval SET status = 'committed', decided_at = $now WHERE org_id = $1 AND token_sha256_hex = $2 AND plan_id = $3 AND args_fingerprint_sha256 = $5 AND status = 'pending' AND expires_at > $now` (токен не переносится между планами; `$now` = `tx_now_unix_ms` верификатора) + проверка `lease_token = $mine AND lease_until > $now` в `agt_cmd_receipt`;
   6. `CommandBus::dispatch_within_tx(...)` + запись `ACTION_COMMITTED` в `agt_tool_call` + `agt_cmd_receipt.lease_status = 'completed'`.
3. **SQLite-диалект `TX2`:** один `BEGIN IMMEDIATE` на все 4 замка; `FOR SHARE`/`FOR UPDATE`, `set_config`, `pg_advisory_xact_lock_shared` не генерируются (в SQLite это синтаксическая ошибка); CAS-`UPDATE` + `rows_affected` идентичны PG.

### 3.2. Инвариант `edit_and_commit < 10 мс` (0 LLM) и Тонкие UI-клиенты
- Главбух в `AfHitlApprovalDrawer` (Flutter Native / React 19 TS) редактирует счёт затрат (напр. `26 -> 44.01`) и жмёт подтвердить → `Proposal v1 -> superseded` (CAS `... WHERE proposal_id = $v1 AND status = 'pending'`, `rows != 1` → откат `410 aifina.tx2.plan_terminal`, в одной транзакции с `TX2` для `v2`; `HumanActorProof` подписывается над `plan_sha256` именно `v2`), `Proposal v2` перевалидируется по JSON Schema, `x-provenance`, `FrozenPlanBounds`, живому `Pdp` (`principal` без самоодобрения SoD) и сверке `expected_gross_minor`/`expected_vat_minor` с `FileCustodyPort` CAS → коммит за `< 10 мс`, `MockModelTransport::call_count() == 0`, `0` кредитов `ControLLM`.
- **`apps/aifina-client` и `apps/aifina-web`:** рендерят `hitl.approval_drawer` из `UiSchemaV2` (`aifina-studio`), **0%** расчёта НДС/проводок на клиенте, деньги строго `{ minor: string, currency: string }`.

---

## 4. Матрица верификации и тестов

| Тест-файл (`§2`) | Ключевые сценарии и ассерты |
|---|---|
| `aifina-api/tests/prepare_edit_commit_10ms_zero_llm.rs` | Цикл УПД `26 -> 44.01` на SQLite + PG 19: `call_count() == 0`, latency `< 10 ms`, `v1.status == superseded`, в `agt_pending_approval` нет `raw_token`, в `agt_tool_call` есть `PROPOSAL_EDITED_BY_HUMAN` + `ACTION_COMMITTED`. |
| `aifina-api/tests/two_tx_cocommit_sigkill_and_toctou.rs` | `213/213` векторов `agentools spec/v1` L1–L3 + `51/51` мутантов `p6.2-admission` на Dual-DB; гонка `fin_period_lock FOR UPDATE` vs `FOR SHARE`; две `TX2` по `100 000 ₽` при лимите `150 000 ₽` → ровно 1 коммит + 1 `409`; смена `policy_epoch`/`schemaPin` → откат; перехват истёкшего `lease_token` → ровно 1 коммит; `proof.human_actor_id == record.initiator_actor_id` → `403`; токен плана A с `plan_id` B → `-32008`; повтор proof на идентичном re-prepare → `403`; удалённая сущность → `409`. |
| `aifina-authz/tests/xpia_frozen_bounds_and_tainted_monotone.rs` | Сценарий `F15`: OCR-инъекция подмены р/с и `vat_minor` → Сессия 1 заперта в `stage_*` (`is_tainted = true` монотонен триггером БД), Сессия 2 отвергает подмену по CAS (`409 DOC_AMOUNT_MISMATCH`). |
| `aifina-cli/tests/cli_and_dev_mcp_12_tools.rs` | `aifina mcp dev` возвращает ровно **12** тулов по `aifina-dev-mcp-tools.v1.schema.json` (`0` бизнес-тулов `aifina_gl_*`); `aifina check --json` `<= 2 000 ms` и ловит `UNALLOWED_PARENT`/`UNALLOWED_CHILD`; `aifina test --dual-db` обязателен перед `aifina pack`; `docs/llms.txt <= 50 000` симв.; `GET /.well-known/api-catalog` возвращает RFC 9727 Linkset. |

### Исполняемые команды проверки
```bash
MANIFEST="crates/aifina-rs/Cargo.toml"
test "$(wc -m < docs/llms.txt)" -le 50000
test -f docs/skills/aifina-sdk/SKILL.md
! cargo tree --manifest-path "$MANIFEST" -p aifina-cli -e normal,build -i chrono >/dev/null 2>&1
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" -p aifina-api -p aifina-authz -p aifina-cli -p aifina-studio --all-targets -- -D warnings
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- zero-skip --package aifina-api --package aifina-authz --package aifina-cli
(cd apps/aifina-client && flutter analyze --fatal-infos --fatal-warnings && flutter test)
(cd apps/aifina-web && npx tsc --noEmit)
```
