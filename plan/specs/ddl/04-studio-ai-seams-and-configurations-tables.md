# DDL 04: Конструктор `aifina-studio` (`Studio 2.0`: `cst_record` + `cst_module_link`) & `RegHub` MoR, Ядро AI/MCP L3 (`rmcp`), Швы `aifina-bridges`, Склад `aifina-stock` (`P10.1`) и Конфигурации `configs/*` (Селлеры, ЗУП, Стройка ПБУ 2, Холдинг ВГО)

> **Ось спецификации:** [S01 — Матрица паритета схем БД и RLS](../S01-database-schema-parity-and-rls-matrix.md) · [**Оверрайд 2.0**](../../00-ARCHITECTURE-OVERRIDE.md) · [**Rust ERP SDK & Pins `v2/01`**](../v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [**Studio 2.0 & 3-Level SDK `v2/03`**](../v2/03-studio-managed-forms-and-3level-sdk.md)
> **Эталонные схемы:** [axioma-ir-v2.schema.json](../../examples/schemas/axioma-ir-v2.schema.json) · [mcp-tool-descriptor.v1.schema.json](../../examples/schemas/mcp-tool-descriptor.v1.schema.json) · [finbridge-accounting-fact.v1.schema.json](../../examples/schemas/finbridge-accounting-fact.v1.schema.json)
> **Нормативные источники:** [DECISIONS.md](../../DECISIONS.md), [Кластер 02 (`ADR-016`)](../../decisions/02-tenancy-access-licensing-and-whitelabel.md), [Кластер 03 (`ADR-017`)](../../decisions/03-metadata-ledger-and-zero-reposting.md), [Кластер 06 (`ADR-041..046`)](../../decisions/06-trade-inventory-and-marketplace-sellers.md), [Кластер 07 (`ADR-047..051`)](../../decisions/07-payroll-hr-zup-and-ndfl.md), [Кластер 09 (`ADR-058..065`)](../../decisions/09-studio-sdk-agentools-and-ai.md), [Кластер 10 (`ADR-066..070`)](../../decisions/10-ecosystem-reghub-verification-and-swarm.md).

---

## 1. Конструктор `crates/aifina-rs/crates/aifina-studio` (`Studio 2.0`: `cst_record` + `cst_module_link` -> `plg_<short>_<uid8>`) и Маркетплейс `RegHub` (DB Kill-Switch + MoR + 3-OS Sandbox, `v2/03 §2.2`, `OPUS-Z5-01..07`, `OPUS-Z8-08..11`)

Таблицы `cst_*` и `studio_*` управляются крейтом **`crates/aifina-rs/crates/aifina-studio`** через `aifina-store-pg` (`sqlx 0.9`, PG 19 `FORCE RLS`) и `aifina-store-sqlite` (`rusqlite + sqlite3mc 2.7.1`, SQLite `>= 3.54`, `STRICT`, `length(id) BETWEEN 30 AND 31`): публикация пользовательских сущностей и связей (`cst_record` + **`cst_module_link`**) занимает `< 10 мс` с **`0` вызовов `ALTER TABLE` на таблицах ядра**, физические имена promoted-таблиц детерминированно выводятся из неизменяемого UUIDv7 `irUid` (`plg_<short>_<uid8>`, `<= 63` байт в PG 19 без коллизий переименования `key`, `OPUS-Z5-04`), а в песочнице `cst_record` и `cst_module_link` устанавливается `p_allow_in_sandbox = TRUE` с жёстким `RESTRICTIVE`-разделением `is_sandbox = (SELECT axioma.is_sandbox())` (`OPUS-Z1-14`). Все внутренние PK/FK — **Префиксные ULID** (`cst_`, `org_`, `ext_`, `stk_`, `pay_`, `^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$`).

Матрица песочниц (`crates/aifina-wasm-host` и `crates/aifina-parser-sandbox`, `v2/03 §3.1`, `ADR-070`):
- **`third_party_wasm` (`Wasmtime >= 49.0.3 / 51.x`, WASI 0.2 sync, `wasm32-wasip2` — Rust или Javy dynamic linking; `componentize-js`/`componentize-py` запрещены):** идентично исполняется на **Windows, macOS и Linux** (AOT `.cwasm`, `PoolingAllocationConfig`, `Fuel <= 10M`, `RAM <= 16 MiB` / до `64 MiB` пакетно, `epochTimeoutMs <= 15` -> `INFRA_RETRYABLE`, внутри `SAVEPOINT` БД без частичного коммита, `OPUS-Z5-07`, `OPUS-Z8-11b`);
- **`aifina-parser-sandbox` (для парсинга `libxml2`/`calamine`/`.afmig`) и `third_party_isolated_proc`:** `bwrap` (Linux) / `sandbox-exec` (macOS) / Windows `JobObject` для парсеров; внешние приложения уровня 2B исполняются out-of-process по OpenAPI 3.1 + Standard Webhooks + Outbox + Circuit Breaker (`35%` при `>= 100` событиях / 5 мин).

```sql
-- =============================================================================
-- 1. Метаданные пользовательской сущности Studio (неизменяемый kind на ir_uid_uuidv7 + фаза dual_write_promoting, OPUS-Z5-01..04)
-- =============================================================================
CREATE TABLE cst_entity_def (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    package_key                 TEXT COLLATE "C" NOT NULL,
    entity_key                  TEXT COLLATE "C" NOT NULL,
    ir_uid_uuidv7               TEXT COLLATE "C" NOT NULL,
    entity_kind                 TEXT COLLATE "C" NOT NULL
        CHECK (entity_kind IN ('CATALOG', 'DOCUMENT', 'ACCUM_BALANCES', 'ACCUM_TURNOVERS', 'INFO_BITEMPORAL')),
    storage_tier                TEXT COLLATE "C" NOT NULL DEFAULT 'zero_ddl_cst'
        CHECK (storage_tier IN ('zero_ddl_cst', 'dual_write_promoting', 'plugin_physical')),
    physical_table_name         TEXT COLLATE "C" CHECK (physical_table_name IS NULL OR (length(physical_table_name) <= 63 AND physical_table_name ~ '^plg_[a-z0-9_]{1,46}_[0-9a-f]{8}$')),
    backfill_watermark_ulid     TEXT COLLATE "C",
    wasm_hook_export_ref        TEXT COLLATE "C",
    status                      TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE'
        CHECK (status IN ('ACTIVE', 'DUAL_WRITE_PROMOTING', 'DEPRECATED_READONLY', 'RETIRED_TOMBSTONE')),
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, entity_key),
    UNIQUE (org_id, ir_uid_uuidv7)
);

-- =============================================================================
-- 2. Поля пользовательской сущности и статус фоновых CONCURRENTLY-индексов (с проверкой ведущего org_id по EXPLAIN)
-- =============================================================================
CREATE TABLE cst_field_def (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    entity_def_id               TEXT COLLATE "C" NOT NULL,
    field_key                   TEXT COLLATE "C" NOT NULL,
    ir_uid_uuidv7               TEXT COLLATE "C" NOT NULL,
    value_type                  TEXT COLLATE "C" NOT NULL
        CHECK (value_type IN ('TEXT', 'MONEY_MINOR', 'QTY_SCALED11', 'RATE_NANO', 'BOOLEAN', 'BUSINESS_DATE', 'ENTITY_REF')),
    ref_target_entity_key       TEXT COLLATE "C",
    is_required                 BOOLEAN          NOT NULL DEFAULT FALSE,
    is_indexed                  BOOLEAN          NOT NULL DEFAULT FALSE,
    is_sensitive                BOOLEAN          NOT NULL DEFAULT FALSE,
    index_build_state           TEXT COLLATE "C" NOT NULL DEFAULT 'NONE'
        CHECK (index_build_state IN ('NONE', 'QUEUED_CONCURRENTLY', 'ACTIVE_READY', 'FAILED_RETRY')),
    status                      TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE'
        CHECK (status IN ('ACTIVE', 'DEPRECATED_READONLY', 'RETIRED_TOMBSTONE')),
    created_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, entity_def_id, field_key),
    UNIQUE (org_id, ir_uid_uuidv7),
    FOREIGN KEY (org_id, entity_def_id) REFERENCES cst_entity_def (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 3. Универсальное Zero-DDL хранилище cst_record (p_allow_in_sandbox = TRUE + RESTRICTIVE is_sandbox = axioma.is_sandbox())
-- =============================================================================
CREATE TABLE cst_record (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    entity_key                  TEXT COLLATE "C" NOT NULL,
    is_sandbox                  BOOLEAN          NOT NULL DEFAULT FALSE,
    code                        TEXT COLLATE "C",
    doc_number                  TEXT COLLATE "C",
    business_date               TEXT COLLATE "C" CHECK (business_date IS NULL OR axioma.is_valid_iso_date(business_date)),
    status                      TEXT COLLATE "C" NOT NULL DEFAULT 'DRAFT',
    direction_id                TEXT COLLATE "C",
    is_sensitive                BOOLEAN          NOT NULL DEFAULT FALSE,
    amount_minor                BIGINT           NOT NULL DEFAULT 0,
    valid_from                  BIGINT           NOT NULL DEFAULT 0,
    valid_to                    BIGINT,
    superseded_at               BIGINT,
    superseded_by_id            TEXT COLLATE "C",
    data_json                   JSONB            NOT NULL DEFAULT '{}'::jsonb,
    created_at                  BIGINT           NOT NULL,
    updated_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, direction_id) REFERENCES ref_direction (org_id, id) ON DELETE RESTRICT,
    CHECK ((superseded_by_id IS NULL) = (superseded_at IS NULL))
);
CREATE INDEX cst_record_hot_lookup_idx ON cst_record (org_id, is_sandbox, entity_key, business_date, id);
CREATE INDEX cst_record_gin_path_idx   ON cst_record USING gin (data_json jsonb_path_ops);

-- =============================================================================
-- 3a. Zero-DDL связи расширения системных сущностей cst_module_link (Module Links v2/03 §2.2: 0 ALTER TABLE ядра!)
-- Автоматически отражается в OpenAPI 3.1 (aifina-api), DocEvent.ext (WASM hooks) и UiSchemaV2 (Flutter + React 19).
-- =============================================================================
CREATE TABLE cst_module_link (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    is_sandbox                  BOOLEAN          NOT NULL DEFAULT FALSE,
    source_entity               TEXT COLLATE "C" NOT NULL, -- Напр. 'docs.sales_invoice', 'parties.party'
    source_id                   TEXT COLLATE "C" NOT NULL CHECK (source_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    link_name                   TEXT COLLATE "C" NOT NULL, -- Напр. 'acme.construction.site_id'
    target_entity               TEXT COLLATE "C" NOT NULL, -- Напр. 'acme.construction.site'
    target_id                   TEXT COLLATE "C" NOT NULL CHECK (target_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    ext_json                    JSONB            NOT NULL DEFAULT '{}'::jsonb,
    created_at                  BIGINT           NOT NULL,
    updated_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, is_sandbox, source_entity, source_id, link_name)
);
CREATE INDEX cst_module_link_source_idx ON cst_module_link (org_id, is_sandbox, source_entity, source_id);
CREATE INDEX cst_module_link_target_idx ON cst_module_link (org_id, is_sandbox, target_entity, target_id);

-- =============================================================================
-- 4. Граф ссылок Studio cst_ref_edges и 5. Ревизии AxiomaIR v2 с подписанной квитанцией PublishAttestation (OPUS-Z5-05)
-- =============================================================================
CREATE TABLE cst_ref_edges (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    from_entity_key             TEXT COLLATE "C" NOT NULL,
    from_record_id              TEXT COLLATE "C" NOT NULL,
    field_key                   TEXT COLLATE "C" NOT NULL,
    to_entity_key               TEXT COLLATE "C" NOT NULL,
    to_record_id                TEXT COLLATE "C" NOT NULL,
    is_posted_lock              BOOLEAN          NOT NULL DEFAULT FALSE,
    created_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, from_record_id, field_key, to_record_id)
);
CREATE INDEX cst_ref_edges_target_lock_idx ON cst_ref_edges (org_id, to_entity_key, to_record_id, is_posted_lock);

CREATE TABLE studio_ir_revision (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    package_key                 TEXT COLLATE "C" NOT NULL,
    revision_no                 BIGINT           NOT NULL CHECK (revision_no >= 1),
    ir_bundle_jcs               TEXT COLLATE "C" NOT NULL,
    ir_keys_ledger_jcs          TEXT COLLATE "C" NOT NULL,
    publish_attestation_jcs     TEXT COLLATE "C" NOT NULL, -- Подписанная Ed25519 квитанция PublishGatekeeper с дайджестом EXPLAIN-планов!
    wasm_module_sha256          TEXT COLLATE "C",
    is_active_published         BOOLEAN          NOT NULL DEFAULT FALSE,
    published_by                TEXT COLLATE "C" NOT NULL,
    created_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, package_key, revision_no)
);
CREATE UNIQUE INDEX studio_ir_one_active_rev_uq ON studio_ir_revision (org_id, package_key) WHERE is_active_published = TRUE;

-- =============================================================================
-- 6. DB-фенсинг Kill-Switch плагинов plg_module_epoch и Биллинг RegHub MoR (CumulativeTargetPoster + LIFO УКД, OPUS-Z8-08..11)
-- =============================================================================
CREATE TABLE plg_module_epoch (
    plugin_key                  TEXT COLLATE "C" PRIMARY KEY,
    generation                  BIGINT           NOT NULL DEFAULT 1 CHECK (generation >= 1),
    execution_tier              TEXT COLLATE "C" NOT NULL
        CHECK (execution_tier IN ('first_party', 'third_party_wasm', 'third_party_isolated_proc_linux')),
    kill_switch_state           TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE'
        CHECK (kill_switch_state IN ('ACTIVE', 'SECURITY_REVOKED', 'COMPAT_GATE_PARKED', 'ADMIN_PARK')),
    revoked_release_sha256      TEXT COLLATE "C",
    updated_at                  BIGINT           NOT NULL
);
-- Триггер на всех plg_* отклоняет запись при kill_switch_state <> 'ACTIVE' или отставании поколения узла (< 5 мс RAM + 0 с окна меж-узловой гонки!).

CREATE TABLE reghub_payout_ledger (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    vendor_party_id             TEXT COLLATE "C" NOT NULL,
    vendor_inn                  TEXT COLLATE "C" NOT NULL,
    order_id                    TEXT COLLATE "C" NOT NULL,
    op_kind                     TEXT COLLATE "C" NOT NULL
        CHECK (op_kind IN ('ORDER_SALE', 'BUYER_REFUND', 'HOLDBACK_RELEASE', 'CHARGEBACK_CLAWBACK', 'PAYOUT_SETTLEMENT')),
    gross_buyer_minor           BIGINT           NOT NULL DEFAULT 0, -- Брутто-расчёт агента MoR (транзит 76.ВЕНДОР)
    cum_taxable_15pct_base_minor BIGINT          NOT NULL DEFAULT 0,
    -- Кумулятивная цель комиссии CumulativeTargetPoster: fee_delta = divRounded(cum_base * 1500, 10000, halfUp) - prev_fee_charged_cum (0 дрейфа на 10k заказов, OPUS-Z8-08)!
    fee_charged_cum_minor       BIGINT           NOT NULL DEFAULT 0 CHECK (fee_charged_cum_minor >= 0),
    platform_fee_delta_minor    BIGINT           NOT NULL DEFAULT 0, -- Включая НДС 22% на вознаграждение платформы!
    platform_fee_vat_minor      BIGINT           NOT NULL DEFAULT 0,
    holdback_reserve_delta_minor BIGINT          NOT NULL DEFAULT 0, -- Резерв clawback под возвраты и чарджбэки
    vendor_balance_after_minor  BIGINT           NOT NULL,           -- Знаковый баланс (допускает < 0 при возврате после раскрытия holdback -> зачёт из будущих выплат, OPUS-Z8-10)!
    agent_upd_or_ukd_id         TEXT COLLATE "C",                    -- При возврате в новом квартале выпускается УКД 5.02 КВО 18 по слоям LIFO без правки Q1 (OPUS-Z8-09)
    npd_receipt_uuid            TEXT COLLATE "C",
    npd_receipt_status          TEXT COLLATE "C" CHECK (npd_receipt_status IS NULL OR npd_receipt_status IN ('VALID', 'ANNULLED_BY_REFUND', 'ANNULLED_UNLAWFUL_HOLD')),
    journal_entry_id            TEXT COLLATE "C" NOT NULL,
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, vendor_party_id)  REFERENCES party_party       (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, journal_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX reghub_payout_vendor_idx ON reghub_payout_ledger (org_id, vendor_inn, created_at, id);
```

---

## 2. Транзакционное AI / MCP ядро L3 (`crates/aifina-api` на `rmcp >= 3.12.1` + `crates/aifina-authz`: канон блокировок `TX2`, `lease_token`, `pivot`-саги, `OPUS-Z5-08..12, 22`, `OPUS-Z8-14`)

```mermaid
erDiagram
    agt_session ||--o{ agt_run : "bounds writeTools & ControLLM window"
    agt_session ||--o{ agt_taint_envelope : "isolates XPIA PUA-Spotlighting & PII surrogates"
    agt_run ||--o{ agt_events : "logs WORM ActionJournal (<=2MiB)"
    agt_run ||--o{ agt_confirmation_tokens : "binds epochs + schemaPin -> TX2 Co-Commit"
    agt_idempotency_records ||--o| agt_events : "fences TX1/TX2 via lease_token"
    agt_scenario_runs ||--o{ agt_events : "compensable -> pivot -> retriable"
```

```sql
CREATE TABLE agt_session (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    initiator_user_id           TEXT COLLATE "C" NOT NULL,
    active_persona              TEXT COLLATE "C" NOT NULL,
    is_tainted                  BOOLEAN          NOT NULL DEFAULT FALSE, -- Монотонный FALSE -> TRUE + поаргументный x-provenance контроль (OPUS-Z5-11)
    frozen_write_tools_jcs      TEXT COLLATE "C" NOT NULL DEFAULT '[]',
    allowed_party_ids_jcs       TEXT COLLATE "C" NOT NULL DEFAULT '[]',
    created_at                  BIGINT           NOT NULL,
    updated_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id)
);

CREATE TABLE agt_run (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    session_id                  TEXT COLLATE "C" NOT NULL,
    disclosed_tools_count       INTEGER          NOT NULL CHECK (disclosed_tools_count BETWEEN 0 AND 20),
    catalog_merkle_root         TEXT COLLATE "C" NOT NULL,
    controllm_reservation_id    TEXT COLLATE "C",
    reserved_credits_minor      BIGINT           NOT NULL DEFAULT 0,
    captured_credits_minor      BIGINT           NOT NULL DEFAULT 0,
    run_state                   TEXT COLLATE "C" NOT NULL
        CHECK (run_state IN ('RUNNING', 'INPUT_REQUIRED_MRTR', 'COMPLETED', 'CANCELLED', 'FAILED')),
    created_at                  BIGINT           NOT NULL,
    completed_at                BIGINT,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, session_id) REFERENCES agt_session (org_id, id) ON DELETE RESTRICT
);

CREATE TABLE agt_events (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    run_id                      TEXT COLLATE "C" NOT NULL,
    seq_no                      BIGINT           NOT NULL CHECK (seq_no >= 1),
    event_kind                  TEXT COLLATE "C" NOT NULL
        CHECK (event_kind IN ('PROPOSAL_PREPARED', 'PROPOSAL_EDITED_BY_HUMAN', 'ACTION_COMMITTED', 'ACTION_REJECTED', 'TIER3_AUTO_APPROVED')),
    tool_name                   TEXT COLLATE "C" NOT NULL CHECK (length(tool_name) <= 64),
    descriptor_digest_sha256    TEXT COLLATE "C" NOT NULL,
    args_fingerprint_sha256     TEXT COLLATE "C" NOT NULL,
    args_jcs                    TEXT COLLATE "C" NOT NULL CHECK (octet_length(args_jcs) <= 262144),
    result_jcs                  TEXT COLLATE "C" CHECK (result_jcs IS NULL OR octet_length(result_jcs) <= 1048576),
    cmd_receipt_id              TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, run_id, seq_no),
    FOREIGN KEY (org_id, run_id)         REFERENCES agt_run     (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, cmd_receipt_id) REFERENCES cmd_receipt (org_id, id) ON DELETE RESTRICT
);

-- Внутри TX2 проверяет канонический порядок блокировок: fin_period_lock FOR SHARE -> authz_policy_epoch -> engagement_epoch -> лимит -> CAS lease_token (OPUS-Z5-12):
CREATE TABLE agt_confirmation_tokens (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    run_id                      TEXT COLLATE "C" NOT NULL,
    principal_user_id           TEXT COLLATE "C" NOT NULL,
    tool_name                   TEXT COLLATE "C" NOT NULL,
    token_sha256_hex            TEXT COLLATE "C" NOT NULL,
    schema_pin_sha256           TEXT COLLATE "C" NOT NULL,
    descriptor_digest_sha256    TEXT COLLATE "C" NOT NULL,
    args_fingerprint_sha256     TEXT COLLATE "C" NOT NULL,
    bound_policy_epoch          BIGINT           NOT NULL DEFAULT 1,
    bound_engagement_epoch      BIGINT           NOT NULL DEFAULT 1, -- Гасится при Client Handover (OPUS-Z5-22)!
    expected_resource_revision  BIGINT,
    facts_hash                  TEXT COLLATE "C",
    structured_diff_preview_jcs TEXT COLLATE "C" NOT NULL,
    superseded_by_proposal_id   TEXT COLLATE "C",
    status                      TEXT COLLATE "C" NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'superseded', 'committed', 'rejected', 'expired')),
    expires_at                  BIGINT           NOT NULL,
    created_at                  BIGINT           NOT NULL,
    decided_at                  BIGINT,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, token_sha256_hex),
    FOREIGN KEY (org_id, run_id) REFERENCES agt_run (org_id, id) ON DELETE RESTRICT
);

CREATE TABLE agt_scenario_runs (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    scenario_id                 TEXT COLLATE "C" NOT NULL,
    total_steps                 INTEGER          NOT NULL CHECK (total_steps BETWEEN 1 AND 64),
    pivot_step_idx              INTEGER          NOT NULL CHECK (pivot_step_idx >= 0 AND pivot_step_idx < total_steps), -- До pivot: compensable (с маршрутизацией сторно/ПБУ22), после: retriable (OPUS-Z5-08)!
    current_step_idx            INTEGER          NOT NULL DEFAULT 0,
    saga_status                 TEXT COLLATE "C" NOT NULL
        CHECK (saga_status IN ('EXECUTING', 'AWAITING_APPROVAL', 'COMPENSATING_REVERSE', 'COMPENSATED', 'COMPENSATION_FAILED', 'SUCCEEDED')),
    context_bag_jcs             TEXT COLLATE "C" NOT NULL DEFAULT '{}',
    step_receipts_jcs           TEXT COLLATE "C" NOT NULL DEFAULT '[]',
    created_at                  BIGINT           NOT NULL,
    updated_at                  BIGINT           NOT NULL
);

CREATE TABLE agt_idempotency_records (
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    idempotency_key             TEXT COLLATE "C" NOT NULL,
    tool_name                   TEXT COLLATE "C" NOT NULL,
    descriptor_digest_sha256    TEXT COLLATE "C" NOT NULL,
    args_fingerprint_sha256     TEXT COLLATE "C" NOT NULL,
    lease_token                 TEXT COLLATE "C" NOT NULL, -- Уникальный токен захвата лиза: блокирует двойной коммит после истечения lease_expires_at (OPUS-Z8-14)!
    lease_status                TEXT COLLATE "C" NOT NULL
        CHECK (lease_status IN ('in_progress', 'completed', 'failed_terminal', 'compensated_tombstone')),
    cmd_receipt_id              TEXT COLLATE "C",
    replay_result_jcs           TEXT COLLATE "C" CHECK (replay_result_jcs IS NULL OR octet_length(replay_result_jcs) <= 1048576),
    lease_expires_at            BIGINT           NOT NULL,
    created_at                  BIGINT           NOT NULL,
    updated_at                  BIGINT           NOT NULL,
    PRIMARY KEY (org_id, idempotency_key)
);

CREATE TABLE agt_autonomy_grants (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    granted_by_user_id          TEXT COLLATE "C" NOT NULL,
    issuer_engagement_epoch     BIGINT           NOT NULL DEFAULT 1, -- Автоматически отзывает гранты бухфирмы при Client Handover (OPUS-Z5-22)!
    tool_name                   TEXT COLLATE "C" NOT NULL,
    pattern_scope_jcs           TEXT COLLATE "C" NOT NULL DEFAULT '{}',
    max_auto_minor              BIGINT           NOT NULL CHECK (max_auto_minor >= 0),
    consecutive_confirm_streak  INTEGER          NOT NULL DEFAULT 0 CHECK (consecutive_confirm_streak >= 0),
    is_active                   BOOLEAN          NOT NULL DEFAULT TRUE,
    revoked_at                  BIGINT,
    created_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, id)
);

CREATE TABLE agt_taint_envelope (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    session_id                  TEXT COLLATE "C" NOT NULL,
    source_surface              TEXT COLLATE "C" NOT NULL CHECK (source_surface IN ('PDF_OCR', 'EDO_XML', 'BANK_MEMO', 'EMAIL_BODY')),
    pua_codepoint_hex           TEXT COLLATE "C" NOT NULL,
    spotlighting_nonce_hex      TEXT COLLATE "C" NOT NULL,
    stripped_hidden_spans_count INTEGER          NOT NULL DEFAULT 0,
    pii_surrogate_vault_cipher  BYTEA,
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, session_id) REFERENCES agt_session (org_id, id) ON DELETE CASCADE
);
```

---

## 3. Межсистемный шов `FinBridge` (`crates/aifina-bridges`: `Billium AR -> AiFina GL`, нормализованный `economic_content_sha256`, `ADR-066`, `OPUS-Z5-16`)

```sql
CREATE TABLE finbridge_inbox_fact (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    source_fact_ref             TEXT COLLATE "C" NOT NULL CHECK (source_fact_ref ~ '^sha256:[0-9a-f]{64}$'),
    -- Нормализованный белый список экономических полей (суммы в минорных единицах ISO 4217, даты YYYY-MM-DD, без specRevision/occurredAt):
    economic_content_sha256     TEXT COLLATE "C" NOT NULL CHECK (economic_content_sha256 ~ '^sha256:[0-9a-f]{64}$'),
    cursor_seq                  BIGINT           NOT NULL,
    fact_kind                   TEXT COLLATE "C" NOT NULL
        CHECK (fact_kind IN (
            'payment.captured', 'refund.succeeded', 'invoice.issued', 'credit_note.issued',
            'write_off.recorded', 'allocation.applied', 'allocation.reversed',
            'exposure.over_refund', 'exposure.over_capture', 'exposure.discrepancy'
        )),
    schema_version              TEXT COLLATE "C" NOT NULL,
    payload_jcs                 TEXT COLLATE "C" NOT NULL,
    posting_group_id            TEXT COLLATE "C",
    processing_state            TEXT COLLATE "C" NOT NULL CHECK (processing_state IN ('RECEIVED', 'POSTED_GL', 'QUARANTINED')),
    received_at                 BIGINT           NOT NULL,
    UNIQUE (org_id, source_fact_ref)
);

CREATE TABLE finbridge_quarantine (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    source_fact_ref             TEXT COLLATE "C" NOT NULL,
    economic_content_sha256     TEXT COLLATE "C" NOT NULL CHECK (economic_content_sha256 ~ '^sha256:[0-9a-f]{64}$'),
    cursor_seq                  BIGINT           NOT NULL,
    raw_envelope_jcs            TEXT COLLATE "C" NOT NULL,
    quarantine_reason_code      TEXT COLLATE "C" NOT NULL, -- 'PAYLOAD_CONFLICT_SAME_FACT_REF' | 'VAT_HINT_MISMATCH' | 'UNKNOWN_SCHEMA_V2' | 'MISSING_ORIGINAL_FACT_REF'
    status                      TEXT COLLATE "C" NOT NULL DEFAULT 'OPEN' CHECK (status IN ('OPEN', 'REPLAYED_RESOLVED')),
    created_at                  BIGINT           NOT NULL,
    resolved_at                 BIGINT,
    UNIQUE (org_id, source_fact_ref, economic_content_sha256)
);
CREATE INDEX finbridge_quarantine_open_idx ON finbridge_quarantine (org_id, status) WHERE status = 'OPEN';

CREATE TABLE finbridge_acc62_recon (
    id                           TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                       TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    cursor_seq                   BIGINT           NOT NULL,
    billium_open_ar_minor        BIGINT           NOT NULL,
    gl_saldo_dt_6201_minor       BIGINT           NOT NULL,
    gl_net_fx_reval_6201_minor   BIGINT           NOT NULL DEFAULT 0,
    delta_6201_minor             BIGINT           NOT NULL
        CHECK (delta_6201_minor = billium_open_ar_minor - (gl_saldo_dt_6201_minor - gl_net_fx_reval_6201_minor)),
    billium_unapplied_cash_minor BIGINT           NOT NULL,
    gl_saldo_kt_6202_minor       BIGINT           NOT NULL,
    delta_6202_minor             BIGINT           NOT NULL
        CHECK (delta_6202_minor = billium_unapplied_cash_minor - gl_saldo_kt_6202_minor),
    is_zero_delta_verified       BOOLEAN          NOT NULL
        CHECK (is_zero_delta_verified = (delta_6201_minor = 0 AND delta_6202_minor = 0)),
    checked_at                   BIGINT           NOT NULL
);
```

---

## 4. Выделенный Core SDK Склад `crates/aifina-stock` (`P10.1`: `FIFO / AVCO`, `inv_cost_lot` / `inv_cost_layer`, каскад ТЗР, покрытия дефицита) и Селлеры Маркетплейсов `configs/marketplaces` (`OPUS-Z4-01..07`)

> **Ацикличность DAG (`v2/01 §1`, `v2/04 Волна 10`):** таблицы `inv_*` принадлежат выделенному Core SDK крейту Уровня 3 **`crates/aifina-stock`** (внедряется в `P10.1`), что полностью избавляет `configs/construction` (`P12.1`) и `configs/marketplaces` от зависимости от `configs/trade`.

```sql
-- =============================================================================
-- 1. Шардированный сторож остатков на K = 16 слотов (при нехватке в 1 слоте захватывает все 16 по slot_no ASC без ложного дефицита, OPUS-Z4-03)
-- =============================================================================
CREATE TABLE inv_availability_slot (
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    warehouse_id                TEXT COLLATE "C" NOT NULL,
    item_variant_id             TEXT COLLATE "C" NOT NULL,
    slot_no                     INTEGER          NOT NULL CHECK (slot_no BETWEEN 0 AND 15),
    available_qty_micro         BIGINT           NOT NULL DEFAULT 0 CHECK (available_qty_micro >= 0),
    updated_at                  BIGINT           NOT NULL,
    PRIMARY KEY (org_id, warehouse_id, item_variant_id, slot_no)
);

-- =============================================================================
-- 2. Стоимостной слой партии inv_cost_lot (+ алиас VIEW inv_cost_layer): FBO 45, комиссия 004, давальческое 003, неотфактурованные поставки и ZQC-01
-- =============================================================================
CREATE TABLE inv_cost_lot (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    lot_seq                     BIGINT           NOT NULL,
    root_lot_id                 TEXT COLLATE "C" NOT NULL,
    custody_scope               TEXT COLLATE "C" NOT NULL DEFAULT 'OWN_STOCK_10_41_43'
        CHECK (custody_scope IN (
            'OWN_STOCK_10_41_43', 'IN_TRANSIT_45_FBO', 'GOODS_IN_TRANSIT_UNBILLED',
            'CONSIGNMENT_004', 'CUSTOMER_MATERIALS_003'
        )),
    gl_account_code             TEXT COLLATE "C" NOT NULL, -- '10.01' | '41.01' | '41.ТП' | '43' | '45.01' | '003.01' | '004.01'
    warehouse_id                TEXT COLLATE "C" NOT NULL,
    item_variant_id             TEXT COLLATE "C" NOT NULL,
    orig_acquisition_date       TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(orig_acquisition_date)),
    is_unbilled_receipt         BOOLEAN          NOT NULL DEFAULT FALSE,
    customs_rnpt_code           TEXT COLLATE "C",
    initial_qty_micro           BIGINT           NOT NULL CHECK (initial_qty_micro > 0),
    initial_cost_minor          BIGINT           NOT NULL CHECK (initial_cost_minor >= 0),
    remaining_qty_micro         BIGINT           NOT NULL CHECK (remaining_qty_micro >= 0),
    remaining_cost_minor        BIGINT           NOT NULL CHECK (remaining_cost_minor >= 0),
    impairment_14_minor         BIGINT           NOT NULL DEFAULT 0 CHECK (impairment_14_minor >= 0), -- Резерв ФСБУ 5/2019 (обнуляется при списании партии, OPUS-Z4-16)
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, lot_seq),
    UNIQUE (org_id, id, lot_seq), -- Обеспечивает крипто-жёсткий FK в inv_lot_lineage (OPUS-Z4-18b)!
    -- Терминальный инвариант ZQC-01 (включая резерв 14):
    CHECK ((remaining_qty_micro = 0 AND remaining_cost_minor = 0 AND impairment_14_minor = 0) OR remaining_qty_micro > 0)
);
CREATE INDEX inv_cost_lot_fifo_open_idx
    ON inv_cost_lot (org_id, gl_account_code, warehouse_id, item_variant_id, orig_acquisition_date, lot_seq)
    WHERE remaining_qty_micro > 0;

CREATE OR REPLACE VIEW inv_cost_layer WITH (security_invoker = true) AS SELECT * FROM inv_cost_lot;

-- =============================================================================
-- 3. WORM-журнал партионных списаний inv_cost_consumption (с учётом возвратов покупателей returned_qty_micro, OPUS-Z4-05)
-- =============================================================================
CREATE TABLE inv_cost_consumption (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    cost_lot_id                 TEXT COLLATE "C" NOT NULL,
    movement_doc_id             TEXT COLLATE "C" NOT NULL,
    take_qty_micro              BIGINT           NOT NULL CHECK (take_qty_micro > 0),
    returned_qty_micro          BIGINT           NOT NULL DEFAULT 0 CHECK (returned_qty_micro >= 0 AND returned_qty_micro <= take_qty_micro),
    consumed_cost_minor         BIGINT           NOT NULL CHECK (consumed_cost_minor >= 0),
    journal_entry_id            TEXT COLLATE "C" NOT NULL,
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, cost_lot_id)      REFERENCES inv_cost_lot      (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, journal_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX inv_cost_cons_lot_idx ON inv_cost_consumption (org_id, cost_lot_id);

-- =============================================================================
-- 4. WORM-каскад стоимостных поправок inv_cost_adjustment (постфактум ТЗР и УКД между остатком 41/45, COGS 90.02 и lineage, OPUS-Z4-01)
-- =============================================================================
CREATE TABLE inv_cost_adjustment (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    cost_lot_id                 TEXT COLLATE "C" NOT NULL,
    parent_adjustment_id        TEXT COLLATE "C",
    adjustment_kind             TEXT COLLATE "C" NOT NULL
        CHECK (adjustment_kind IN (
            'AVCO_POOL_REBALANCE', 'LANDED_COST_DELTA', 'SUPPLIER_UKD_DELTA',
            'UNBILLED_INVOICE_TRUEUP', 'SEPARATE_VAT_170', 'KIT_BOM_ALLOCATION'
        )),
    alloc_target                TEXT COLLATE "C" NOT NULL
        CHECK (alloc_target IN ('REMAINING_STOCK_41_45', 'CONSUMED_COGS_9002', 'LINEAGE_CHILD', 'SHORT_COVER')),
    consumption_id              TEXT COLLATE "C",
    child_lot_id                TEXT COLLATE "C",
    delta_cost_minor            BIGINT           NOT NULL CHECK (delta_cost_minor <> 0), -- Распределяется методом Largest-Remainder (MoneyAllocation): Σ детей === Δ родителя!
    journal_entry_id            TEXT COLLATE "C" NOT NULL,
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, cost_lot_id)      REFERENCES inv_cost_lot      (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, journal_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX inv_cost_adj_lot_idx ON inv_cost_adjustment (org_id, cost_lot_id, created_at);

-- =============================================================================
-- 5. Ациклический граф партий DAG-02 inv_lot_lineage (перемещения FBO 41->45, сборка/разборка комплектов BOM, возвраты)
-- =============================================================================
CREATE TABLE inv_lot_lineage (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    parent_lot_id               TEXT COLLATE "C" NOT NULL,
    parent_lot_seq              BIGINT           NOT NULL,
    child_lot_id                TEXT COLLATE "C" NOT NULL,
    child_lot_seq               BIGINT           NOT NULL,
    edge_kind                   TEXT COLLATE "C" NOT NULL
        CHECK (edge_kind IN ('TRANSFER_FBO_45', 'WAREHOUSE_TRANSFER', 'KIT_ASSEMBLY', 'KIT_DISASSEMBLY', 'BUYER_RETURN')),
    origin_consumption_id       TEXT COLLATE "C",
    bom_weight_nano             BIGINT           NOT NULL DEFAULT 1000000000 CHECK (bom_weight_nano BETWEEN 1 AND 1000000000),
    moved_qty_micro             BIGINT           NOT NULL CHECK (moved_qty_micro > 0),
    created_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, parent_lot_id, child_lot_id),
    FOREIGN KEY (org_id, parent_lot_id, parent_lot_seq) REFERENCES inv_cost_lot (org_id, id, lot_seq) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, child_lot_id,  child_lot_seq)  REFERENCES inv_cost_lot (org_id, id, lot_seq) ON DELETE RESTRICT,
    CHECK (parent_lot_seq < child_lot_seq)
);

-- =============================================================================
-- 6. Дефицитный мост inv_short_position + журнал покрытий inv_short_position_cover (раздельно 41.01 vs 45.01 FBO + пересорт, OPUS-Z4-02..04)
-- =============================================================================
CREATE TABLE inv_short_position (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    gl_account_code             TEXT COLLATE "C" NOT NULL CHECK (gl_account_code IN ('41.01', '45.01', '43', '10.01')), -- Исключает закрытие дефицита FBO 45.01 приходом на собственный склад 41.01!
    warehouse_id                TEXT COLLATE "C" NOT NULL,
    item_variant_id             TEXT COLLATE "C" NOT NULL,
    sale_economic_date          TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(sale_economic_date)),
    initial_short_qty_micro     BIGINT           NOT NULL CHECK (initial_short_qty_micro > 0),
    open_short_qty_micro        BIGINT           NOT NULL CHECK (open_short_qty_micro >= 0 AND open_short_qty_micro <= initial_short_qty_micro),
    open_prov_cost_minor        BIGINT           NOT NULL CHECK (open_prov_cost_minor >= 0),
    status                      TEXT COLLATE "C" NOT NULL DEFAULT 'OPEN' CHECK (status IN ('OPEN', 'COVERED', 'COVERED_FBO_REGRADE')),
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    CHECK ((open_short_qty_micro = 0 AND open_prov_cost_minor = 0 AND status <> 'OPEN') OR (open_short_qty_micro > 0 AND status = 'OPEN'))
);
CREATE INDEX inv_short_pos_fifo_open_idx
    ON inv_short_position (org_id, gl_account_code, warehouse_id, item_variant_id, sale_economic_date, id)
    WHERE status = 'OPEN';

CREATE TABLE inv_short_position_cover (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    short_position_id           TEXT COLLATE "C" NOT NULL,
    cost_lot_id                 TEXT COLLATE "C" NOT NULL, -- Наследует фактический root_lot_id в КУДиР УСН 15% (провизорная стоимость в КУДиР не идёт!)
    cover_kind                  TEXT COLLATE "C" NOT NULL DEFAULT 'RECEIPT_LOT' CHECK (cover_kind IN ('RECEIPT_LOT', 'FBO_SURPLUS_REGRADE')),
    cover_qty_micro             BIGINT           NOT NULL CHECK (cover_qty_micro > 0),
    actual_cost_minor           BIGINT           NOT NULL CHECK (actual_cost_minor >= 0),
    prov_released_minor         BIGINT           NOT NULL CHECK (prov_released_minor >= 0),
    delta_cogs_minor            BIGINT           NOT NULL CHECK (delta_cogs_minor = actual_cost_minor - prov_released_minor),
    journal_entry_id            TEXT COLLATE "C" NOT NULL,
    created_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, short_position_id, cost_lot_id),
    FOREIGN KEY (org_id, short_position_id) REFERENCES inv_short_position (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, cost_lot_id)       REFERENCES inv_cost_lot       (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, journal_entry_id)  REFERENCES fin_journal_entry  (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 7. Маркировка ГИС МТ «Честный ЗНАК» (с привязкой к складу/партии и статусом пересорта FBO REGRADE_KIZ_MISMATCH, OPUS-Z4-04)
-- =============================================================================
CREATE TABLE inv_marking_unit (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    warehouse_id                TEXT COLLATE "C",
    cost_lot_id                 TEXT COLLATE "C",
    item_variant_id             TEXT COLLATE "C" NOT NULL,
    kiz_sgtin                   TEXT COLLATE "C" NOT NULL,
    kiz_full_gs1_crypto         TEXT COLLATE "C" NOT NULL,
    sscc_18_container           TEXT COLLATE "C",
    kiz_state                   TEXT COLLATE "C" NOT NULL
        CHECK (kiz_state IN (
            'IN_STOCK', 'FBO_AGENT_00005', 'FBS_WITHDRAWAL_PENDING',
            'WITHDRAWN_SOLD', 'WITHDRAWN_SHORTAGE', 'REGRADE_KIZ_MISMATCH', 'QUARANTINE_DAMAGED_KIZ'
        )),
    withdrawal_sla_date         TEXT COLLATE "C",
    updated_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, kiz_sgtin),
    FOREIGN KEY (org_id, cost_lot_id) REFERENCES inv_cost_lot (org_id, id) ON DELETE RESTRICT,
    CHECK (kiz_state <> 'FBS_WITHDRAWAL_PENDING' OR withdrawal_sla_date IS NOT NULL)
);

-- =============================================================================
-- 8. Шапка и 9. Строки отчёта селлера mkt_seller_report + mkt_seller_report_line (+ VIEW mkt_report_line)
--    + Помесячное сальдирование вознаграждения mkt_reward_netting_period и Двухтрековый ЕАЭС (КНД 1151088 + ФТС статформа, OPUS-Z4-05..07)
-- =============================================================================
CREATE TABLE mkt_seller_report (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    marketplace_code            TEXT COLLATE "C" NOT NULL CHECK (marketplace_code IN ('WB', 'OZON', 'YANDEX_MARKET')),
    seller_cabinet_id           TEXT COLLATE "C" NOT NULL,
    external_report_id          TEXT COLLATE "C" NOT NULL,
    wb_report_type              INTEGER          CHECK (wb_report_type IS NULL OR wb_report_type IN (1, 2)),
    period_start                TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(period_start)),
    period_end                  TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(period_end)),
    control_for_pay_minor       BIGINT           NOT NULL,
    calculated_lines_net_minor  BIGINT           NOT NULL,
    reconciliation_delta_minor  BIGINT           NOT NULL
        CHECK (reconciliation_delta_minor = control_for_pay_minor - calculated_lines_net_minor),
    posting_status              TEXT COLLATE "C" NOT NULL DEFAULT 'INGESTED'
        CHECK (posting_status IN ('INGESTED', 'POSTED', 'BLOCKED_DELTA_MISMATCH')),
    raw_vaulter_archive_ref     TEXT COLLATE "C" NOT NULL,
    journal_entry_id            TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, seller_cabinet_id, external_report_id),
    CHECK (posting_status <> 'POSTED' OR reconciliation_delta_minor = 0)
);

CREATE TABLE mkt_seller_report_line (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    report_id                   TEXT COLLATE "C" NOT NULL,
    seller_cabinet_id           TEXT COLLATE "C" NOT NULL,
    line_fingerprint_blake3     TEXT COLLATE "C" NOT NULL,
    origin_line_id              TEXT COLLATE "C",          -- Для возврата прошлого квартала сохраняет ставку и режим продажи (5% vs 22%, OPUS-Z4-05)!
    sale_economic_date          TEXT COLLATE "C" CHECK (sale_economic_date IS NULL OR axioma.is_valid_iso_date(sale_economic_date)),
    vat_rate_code               TEXT COLLATE "C",
    item_variant_id             TEXT COLLATE "C",
    buyer_segment               TEXT COLLATE "C" NOT NULL
        CHECK (buyer_segment IN ('B2C_KVO26', 'B2B_UPD_KVO01', 'EAEU_BUYOUT_MP', 'EAEU_DIRECT_EXPORT')),
    op_kind                     TEXT COLLATE "C" NOT NULL
        CHECK (op_kind IN (
            'SALE', 'RETURN', 'SPP_LOYALTY_COMP', 'MP_REWARD_NEGATIVE_COMP', 'OZON_POINTS_PREMIUM',
            'COMMISSION', 'LOGISTICS', 'STORAGE', 'ACQUIRING', 'PENALTY', 'CHARGEBACK', 'CARRY_FORWARD'
        )),
    qty_micro                   BIGINT           NOT NULL DEFAULT 0,
    gross_buyer_price_minor     BIGINT           NOT NULL DEFAULT 0,
    loyalty_points_comp_minor   BIGINT           NOT NULL DEFAULT 0,
    mp_commission_minor         BIGINT           NOT NULL DEFAULT 0,
    mp_services_deducted_minor  BIGINT           NOT NULL DEFAULT 0,
    net_for_pay_minor           BIGINT           NOT NULL,
    vat_kvo_code                TEXT COLLATE "C",          -- B2C и отрицательное ВВ ст. 162 НК -> '26'; B2B и выкуп РВБ -> '01'
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, seller_cabinet_id, line_fingerprint_blake3),
    FOREIGN KEY (org_id, report_id)      REFERENCES mkt_seller_report      (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, origin_line_id) REFERENCES mkt_seller_report_line (org_id, id) ON DELETE RESTRICT
);

CREATE OR REPLACE VIEW mkt_report_line WITH (security_invoker = true) AS SELECT * FROM mkt_seller_report_line;

-- Помесячная сверка вознаграждения площадки (недельные отчёты WB против месячного УПД / акт премии баллов Ozon из .atcp, OPUS-Z4-06):
CREATE TABLE mkt_reward_netting_period (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    seller_cabinet_id           TEXT COLLATE "C" NOT NULL,
    upd_period_month            TEXT COLLATE "C" NOT NULL CHECK (upd_period_month ~ '^[0-9]{4}-(0[1-9]|1[0-2])$'),
    vat_rate_code               TEXT COLLATE "C" NOT NULL,
    gross_positive_fee_minor    BIGINT           NOT NULL DEFAULT 0,
    gross_negative_comp_minor   BIGINT           NOT NULL DEFAULT 0,
    net_monthly_reward_minor    BIGINT           NOT NULL,
    statutory_treatment         TEXT COLLATE "C" NOT NULL
        CHECK (statutory_treatment IN ('UPD_EXPENSE', 'ART162_INCOME_KVO26', 'OZON_PREMIUM_ACT')),
    trueup_entry_id             TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, seller_cabinet_id, upd_period_month, vat_rate_code),
    FOREIGN KEY (org_id, trueup_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT
);

-- Двухтрековый комплаенс ЕАЭС: выкуп МП (УПД <=7 дн.) vs прямая отгрузка/импорт (КНД 1151088 косвенные налоги + Статформа ФТС, OPUS-Z4-07):
CREATE TABLE mkt_eaeu_customs_stat_queue (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    report_line_id              TEXT COLLATE "C" NOT NULL,
    eaeu_country_code           TEXT COLLATE "C" NOT NULL CHECK (eaeu_country_code IN ('BY', 'KZ', 'AM', 'KG')),
    compliance_track            TEXT COLLATE "C" NOT NULL
        CHECK (compliance_track IN (
            'MP_BUYOUT_DOMESTIC_UPD', 'DIRECT_EXPORT_FTS_STATFORM_0VAT',
            'DIRECT_EXPORT_B2C_ART147', 'EAEU_IMPORT_INDIRECT_TAX_1151088'
        )),
    tnved_10_code               TEXT COLLATE "C" NOT NULL,
    sla_due_on                  TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(sla_due_on)), -- УПД <=7 дн. / Статформа ФТС 10 р.д. / КНД 1151088 20-е число
    vat_0pct_180d_confirm_due   TEXT COLLATE "C" CHECK (vat_0pct_180d_confirm_due IS NULL OR axioma.is_valid_iso_date(vat_0pct_180d_confirm_due)),
    fts_or_knd1151088_reg_no    TEXT COLLATE "C",
    status                      TEXT COLLATE "C" NOT NULL
        CHECK (status IN ('PENDING', 'EXEMPT_FILED_BY_MP', 'SUBMITTED', 'CONFIRMED_0VAT', 'PENDING_CANCELLATION_ON_RETURN', 'EXPIRED_RECALC_22VAT')),
    created_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, report_line_id),
    FOREIGN KEY (org_id, report_line_id) REFERENCES mkt_seller_report_line (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX mkt_eaeu_stat_due_idx ON mkt_eaeu_customs_stat_queue (org_id, status, sla_due_on);
```

---

## 5. Зарплата и Кадры `configs/payroll` (ЗУП, Транши месяца, Потолки ст. 138 ТК РФ, Кассовый НДФЛ и Журнал ФССП, `OPUS-Z4-08..14`, `OPUS-Z5-21`)

Защита зарплатной тайны на счёте `70` и `26` (`ADR-051`, `OPUS-Z5-21`) обеспечивается конъюнкцией **3 правил анонимизации**: (1) когорта `(direction_id, cost_account)` содержит строго **`k >= 3`** сотрудников; (2) правило доминирования **`p% <= 50%`** (ни один оклад не превышает `50%` суммы ячейки); (3) **«липкая» маршрутизация до конца финансового года** (переход в сводный `26` сохраняется до 31 декабря, блокируя временную атаку вычитанием соседних месяцев).

```sql
-- =============================================================================
-- 1. Физическое лицо hr_person (строгий дедуп по hr_pii_vault_id, СНИЛС и ИНН против сброса годовых лимитов при повторном приёме, OPUS-Z4-08)
-- =============================================================================
CREATE TABLE hr_pii_vault (
    id                              TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                          TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    subject_id                      TEXT COLLATE "C" NOT NULL,
    snils_hmac_sha256_hex           TEXT COLLATE "C" NOT NULL,
    inn_hmac_sha256_hex             TEXT COLLATE "C",
    operational_pii_ciphertext      BYTEA,
    statutory_archive_ciphertext    BYTEA            NOT NULL,
    archive_lock_state              TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE_HR'
        CHECK (archive_lock_state IN ('ACTIVE_HR', 'ARCHIVED_LOCKED_125FZ_50Y', 'ARCHIVED_LOCKED_125FZ_75Y')),
    updated_at                      BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, snils_hmac_sha256_hex),
    FOREIGN KEY (org_id, subject_id) REFERENCES pii_vault_subject (org_id, id) ON DELETE RESTRICT
);

CREATE TABLE hr_person (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    hr_pii_vault_id             TEXT COLLATE "C" NOT NULL,
    snils_blind_idx             TEXT COLLATE "C" NOT NULL,
    inn_blind_idx               TEXT COLLATE "C",
    tax_residency_kind          TEXT COLLATE "C" NOT NULL DEFAULT 'RESIDENT_RF'
        CHECK (tax_residency_kind IN ('RESIDENT_RF', 'NONRES_EAEU_PRIV', 'NONRES_REMOTE_TD', 'NONRES_VKS', 'NONRES_FLAT30', 'FOREIGN_AGENT_30')),
    is_eio_director             BOOLEAN          NOT NULL DEFAULT FALSE,
    children_deduction_spec_jcs TEXT COLLATE "C" NOT NULL DEFAULT '[]',
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, hr_pii_vault_id),
    UNIQUE (org_id, snils_blind_idx),
    FOREIGN KEY (org_id, hr_pii_vault_id) REFERENCES hr_pii_vault (org_id, id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX hr_person_inn_dedup_uq ON hr_person (org_id, inn_blind_idx) WHERE inn_blind_idx IS NOT NULL;

CREATE TABLE hr_staffing_slot (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    direction_id                TEXT COLLATE "C" NOT NULL,
    position_title              TEXT             NOT NULL,
    okz_code_5                  TEXT COLLATE "C" NOT NULL,
    sout_hazard_class           TEXT COLLATE "C" NOT NULL DEFAULT 'CLASS_2_PERMISSIBLE'
        CHECK (sout_hazard_class IN ('CLASS_1_OPTIMAL', 'CLASS_2_PERMISSIBLE', 'CLASS_3_1', 'CLASS_3_2', 'CLASS_3_3', 'CLASS_3_4', 'CLASS_4_DANGEROUS')),
    fte_limit_bps               INTEGER          NOT NULL CHECK (fte_limit_bps > 0),
    base_salary_minor           BIGINT           NOT NULL CHECK (base_salary_minor >= 0),
    is_active                   BOOLEAN          NOT NULL DEFAULT TRUE,
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, direction_id) REFERENCES ref_direction (org_id, id) ON DELETE RESTRICT
);

CREATE TABLE hr_employment (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    person_id                   TEXT COLLATE "C" NOT NULL,
    staffing_slot_id            TEXT COLLATE "C",
    direction_id                TEXT COLLATE "C" NOT NULL,
    employment_kind             TEXT COLLATE "C" NOT NULL
        CHECK (employment_kind IN ('PRIMARY_TD', 'INTERNAL_CONCURRENT', 'EXTERNAL_CONCURRENT', 'GPH_SERVICE', 'NPD_SELF_EMPLOYED', 'EIO_NO_CONTRACT')),
    fte_fraction_bps            INTEGER          NOT NULL DEFAULT 10000 CHECK (fte_fraction_bps BETWEEN 0 AND 10000),
    rk_statutory_bps            INTEGER          NOT NULL DEFAULT 10000,
    sn_statutory_bps            INTEGER          NOT NULL DEFAULT 0,
    is_executive_secret         BOOLEAN          NOT NULL DEFAULT FALSE, -- k >= 3 + <= 50% dominance + sticky routing до конца года!
    hired_on                    TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(hired_on)),
    terminated_on               TEXT COLLATE "C" CHECK (terminated_on IS NULL OR axioma.is_valid_iso_date(terminated_on)),
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, id, person_id),
    FOREIGN KEY (org_id, person_id)        REFERENCES hr_person        (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, staffing_slot_id) REFERENCES hr_staffing_slot (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, direction_id)     REFERENCES ref_direction    (org_id, id) ON DELETE RESTRICT
);

-- Баланс отпусков по рабочим годам сотрудника (годовщина приёма + сдвиги ст. 121 ТК РФ + резерв 96.01 со взносами, OPUS-Z4-18а):
CREATE TABLE hr_leave_balance (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    employment_id               TEXT COLLATE "C" NOT NULL,
    work_year_start             TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(work_year_start)),
    work_year_end               TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(work_year_end)),
    accrued_days_centi          INTEGER          NOT NULL DEFAULT 0 CHECK (accrued_days_centi >= 0), -- 28.00 дн. = 2800 (2.33 дн./мес.)
    used_days_centi             INTEGER          NOT NULL DEFAULT 0 CHECK (used_days_centi >= 0),
    provision_9601_pay_minor    BIGINT           NOT NULL DEFAULT 0 CHECK (provision_9601_pay_minor >= 0),
    provision_9601_contrib_minor BIGINT          NOT NULL DEFAULT 0 CHECK (provision_9601_contrib_minor >= 0), -- Списание взносов отпускных идёт Дт 96.01 Кт 69.09 без задвоения на 20/26!
    updated_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, employment_id, work_year_start),
    FOREIGN KEY (org_id, employment_id) REFERENCES hr_employment (org_id, id) ON DELETE RESTRICT
);

CREATE TABLE hr_efs1_outbox (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    employment_id               TEXT COLLATE "C" NOT NULL,
    signed_event_id             TEXT COLLATE "C" NOT NULL,
    event_code                  TEXT COLLATE "C" NOT NULL
        CHECK (event_code IN ('HIRE', 'TERMINATION', 'TRANSFER', 'SUSPEND', 'RESUME', 'GPH_START', 'GPH_END', 'ETK_CHOICE')),
    gph_trauma_insured          BOOLEAN          NOT NULL DEFAULT FALSE,
    event_date                  TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(event_date)),
    statutory_deadline_ts       BIGINT           NOT NULL,
    status                      TEXT COLLATE "C" NOT NULL CHECK (status IN ('QUEUED', 'SIGNED_SENT', 'ACCEPTED_SFR', 'REJECTED')),
    xml_vaulter_ref             TEXT COLLATE "C",
    UNIQUE (org_id, signed_event_id, employment_id, event_code),
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, employment_id) REFERENCES hr_employment (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 6. Регистр расчёта ЗП pay_calc_register (с защитой от двойного вытеснения пересекающихся дней)
--    + Помесячные транши hr_pay_period_tranche (5 ступеней НДФЛ & взносы МСП > 1.5 * МРОТ по календарному месяцу, OPUS-Z4-09, 12, 14)
-- =============================================================================
CREATE TABLE pay_calc_register (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    person_id                   TEXT COLLATE "C" NOT NULL,
    employment_id               TEXT COLLATE "C" NOT NULL,
    in_period_month             TEXT COLLATE "C" NOT NULL CHECK (in_period_month ~ '^[0-9]{4}-(0[1-9]|1[0-2])$'),
    for_period_month            TEXT COLLATE "C" NOT NULL CHECK (for_period_month ~ '^[0-9]{4}-(0[1-9]|1[0-2])$'),
    for_start_date              TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(for_start_date)),
    for_end_date                TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(for_end_date)),
    component_class             TEXT COLLATE "C" NOT NULL DEFAULT 'TIME_BASED' CHECK (component_class IN ('TIME_BASED', 'LUMP_SUM', 'DEDUCTION')),
    component_code              TEXT COLLATE "C" NOT NULL,
    priority_band               INTEGER NOT NULL, -- из версии правила, используется для временных начислений
    pit_income_code             TEXT COLLATE "C" NOT NULL,
    pit_base_group              TEXT COLLATE "C" NOT NULL
        CHECK (pit_base_group IN ('RES_MAIN_5STEP', 'RES_RKSN_2STEP', 'RES_DIV_2STEP', 'NONRES_PRIV_5STEP', 'NONRES_30', 'EXEMPT')),
    is_retro_delta              BOOLEAN          NOT NULL DEFAULT FALSE,
    retro_reason                TEXT COLLATE "C" CHECK (retro_reason IS NULL OR retro_reason IN ('ERROR_CORRECTION', 'RECALC_CURRENT')),
    is_superseded               BOOLEAN          NOT NULL DEFAULT FALSE,
    displaces_entry_id          TEXT COLLATE "C",
    worked_days_milli           BIGINT           NOT NULL DEFAULT 0,
    amount_minor                BIGINT           NOT NULL,
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, person_id)          REFERENCES hr_person         (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, employment_id, person_id) REFERENCES hr_employment (org_id, id, person_id) ON DELETE RESTRICT,
    CHECK (for_start_date <= for_end_date),
    UNIQUE (org_id, displaces_entry_id, in_period_month),
    FOREIGN KEY (org_id, displaces_entry_id) REFERENCES pay_calc_register (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX pay_calc_person_periods_idx ON pay_calc_register (org_id, person_id, in_period_month, for_period_month);

-- Для активных TIME_BASED без ретро ограничить пересечение включительных
-- интервалов по (org_id, employment_id, priority_band): PG GiST EXCLUDE с
-- календарным диапазоном DATE, SQLite BEFORE INSERT/UPDATE под BEGIN IMMEDIATE.
-- Разовые премии и удержания могут относиться к тем же дням. Писатель проверяет
-- режим M1 и замок in_period_month в той же TX, что и запись ФОТ/журнала.

CREATE TABLE hr_pay_period_tranche (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    person_id                   TEXT COLLATE "C" NOT NULL,
    calendar_month              TEXT COLLATE "C" NOT NULL CHECK (calendar_month ~ '^[0-9]{4}-(0[1-9]|1[0-2])$'),
    sv_taxable_mtd_minor        BIGINT           NOT NULL DEFAULT 0 CHECK (sv_taxable_mtd_minor >= 0), -- База взносов за календарный месяц (после сальдирования sv_carry_neg_minor >= 0!)
    sv_slice_le_15mrot_minor    BIGINT           NOT NULL DEFAULT 0 CHECK (sv_slice_le_15mrot_minor >= 0),
    sv_slice_gt_15mrot_minor    BIGINT           NOT NULL DEFAULT 0 CHECK (sv_slice_gt_15mrot_minor >= 0), -- Срез МСП > 1.5 * МРОТ на каждый календарный месяц!
    sv_carry_neg_minor          BIGINT           NOT NULL DEFAULT 0 CHECK (sv_carry_neg_minor <= 0),      -- Отрицательная ретро-дельта не уводит B_01 + B_32 < 0 (КС СВ 1.152)
    pit_carry_neg_jcs           TEXT COLLATE "C" NOT NULL DEFAULT '{}',                                   -- Знаковый перенос отрицательных групп до масштабирования k = P_actual/P_planned (КС 7.5 6-НДФЛ)
    updated_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, person_id, calendar_month),
    FOREIGN KEY (org_id, person_id) REFERENCES hr_person (org_id, id) ON DELETE RESTRICT,
    CHECK (sv_slice_le_15mrot_minor + sv_slice_gt_15mrot_minor = sv_taxable_mtd_minor)
);

-- =============================================================================
-- 7. Кассовое событие выплаты и потолки удержаний ст. 138 ТК РФ (20% / 50% / 70%) + п. 4 ст. 226 НК РФ (50% натдоход)
--    + Кассовый регистр НДФЛ pay_ndfl_ledger (знаковые корректировки вычетов 450k) + Водопад ФССП pay_fssp_withholding_log (OPUS-Z4-10, 11, 13)
-- =============================================================================
CREATE TABLE hr_advance_withholding (
    id                              TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                          TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    person_id                       TEXT COLLATE "C" NOT NULL,
    payout_date                     TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(payout_date)),
    payout_kind                     TEXT COLLATE "C" NOT NULL CHECK (payout_kind IN ('ADVANCE_1H', 'FINAL_SETTLEMENT', 'VACATION_INTERIM', 'TERMINATION')),
    cash_gross_minor                BIGINT           NOT NULL CHECK (cash_gross_minor >= 0),
    current_pit_withheld_minor      BIGINT           NOT NULL DEFAULT 0 CHECK (current_pit_withheld_minor >= 0),
    deferred_nat_pit_withheld_minor BIGINT           NOT NULL DEFAULT 0 CHECK (deferred_nat_pit_withheld_minor >= 0), -- Строго <= floor(cash_gross_minor / 2) по п. 4 ст. 226 НК РФ!
    net_after_pit_minor             BIGINT           NOT NULL CHECK (net_after_pit_minor = cash_gross_minor - current_pit_withheld_minor - deferred_nat_pit_withheld_minor),
    statutory_cap_tier_bps          INTEGER          NOT NULL CHECK (statutory_cap_tier_bps IN (2000, 5000, 7000)), -- Ст. 138 ТК РФ: 20% работодатель / 50% общие ИЛ / 70% алименты и вред здоровью!
    fssp_q1_withheld_minor          BIGINT           NOT NULL DEFAULT 0 CHECK (fssp_q1_withheld_minor >= 0),
    fssp_q2_q4_withheld_minor       BIGINT           NOT NULL DEFAULT 0 CHECK (fssp_q2_q4_withheld_minor >= 0),
    employer_20pct_withheld_minor   BIGINT           NOT NULL DEFAULT 0 CHECK (employer_20pct_withheld_minor >= 0),
    take_home_paid_minor            BIGINT           NOT NULL CHECK (take_home_paid_minor >= 0),
    created_at                      BIGINT           NOT NULL,
    FOREIGN KEY (org_id, person_id) REFERENCES hr_person (org_id, id) ON DELETE RESTRICT,
    CHECK (deferred_nat_pit_withheld_minor * 2 <= cash_gross_minor),
    CHECK ((fssp_q1_withheld_minor + fssp_q2_q4_withheld_minor + employer_20pct_withheld_minor) * 10000 <= net_after_pit_minor * statutory_cap_tier_bps)
);

CREATE TABLE pay_ndfl_ledger (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    person_id                   TEXT COLLATE "C" NOT NULL,
    payout_event_id             TEXT COLLATE "C" NOT NULL,
    payout_date                 TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(payout_date)),
    pit_base_group              TEXT COLLATE "C" NOT NULL,
    kbk_20                      TEXT COLLATE "C" NOT NULL,
    kpp                         TEXT COLLATE "C" NOT NULL,
    oktmo                       TEXT COLLATE "C" NOT NULL,
    ens_window_code             TEXT COLLATE "C" NOT NULL,
    gross_paid_minor            BIGINT           NOT NULL CHECK (gross_paid_minor >= 0),
    deduction_delta_minor       BIGINT           NOT NULL DEFAULT 0, -- Знаковая дельта вычета: допускает отзыв (-140000) при пробое 450 000 ₽ на второй выплате месяца и перенос между базами (OPUS-Z4-10)!
    calculated_tax_minor        BIGINT           NOT NULL,
    withheld_tax_minor          BIGINT           NOT NULL CHECK (withheld_tax_minor >= 0),
    overwithheld_231nk_minor    BIGINT           NOT NULL DEFAULT 0 CHECK (overwithheld_231nk_minor >= 0),
    source_entry_id             TEXT COLLATE "C" NOT NULL,
    created_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, payout_event_id, kbk_20, oktmo, kpp),
    FOREIGN KEY (org_id, person_id)       REFERENCES hr_person              (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, payout_event_id) REFERENCES hr_advance_withholding (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, source_entry_id) REFERENCES fin_journal_entry      (org_id, id) ON DELETE RESTRICT
);

CREATE TABLE pay_garnishment_order (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    person_id                   TEXT COLLATE "C" NOT NULL,
    writ_number                 TEXT COLLATE "C" NOT NULL,
    priority_queue              INTEGER          NOT NULL CHECK (priority_queue BETWEEN 1 AND 4),
    preserve_subsistence_pm     BOOLEAN          NOT NULL DEFAULT FALSE,
    share_bps                   INTEGER          CHECK (share_bps IS NULL OR share_bps BETWEEN 1 AND 7000),
    fixed_pm_multiple_nano      BIGINT,
    remaining_debt_minor        BIGINT           CHECK (remaining_debt_minor IS NULL OR remaining_debt_minor >= 0),
    recipient_party_id          TEXT COLLATE "C" NOT NULL,
    status                      TEXT COLLATE "C" NOT NULL CHECK (status IN ('ACTIVE', 'COMPLETED', 'REVOKED')),
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, person_id)          REFERENCES hr_person   (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, recipient_party_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT,
    CHECK ((share_bps IS NULL) <> (fixed_pm_multiple_nano IS NULL)),
    CHECK (priority_queue > 1 OR NOT preserve_subsistence_pm)
);

-- Сериализованный под pg_advisory_xact_lock(org||person) журнал водопада удержаний ФССП (исключает двойное погашение остатка долга и учитывает перебор ретро-больничного, OPUS-Z4-13):
CREATE TABLE pay_fssp_withholding_log (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    person_id                   TEXT COLLATE "C" NOT NULL,
    garnishment_order_id        TEXT COLLATE "C" NOT NULL,
    payout_event_id             TEXT COLLATE "C" NOT NULL,
    calendar_month              TEXT COLLATE "C" NOT NULL CHECK (calendar_month ~ '^[0-9]{4}-(0[1-9]|1[0-2])$'),
    withheld_minor              BIGINT           NOT NULL CHECK (withheld_minor >= 0),
    over_withheld_carry_minor   BIGINT           NOT NULL DEFAULT 0 CHECK (over_withheld_carry_minor >= 0),
    remitted_payment_order_id   TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, garnishment_order_id, payout_event_id),
    FOREIGN KEY (org_id, person_id)            REFERENCES hr_person              (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, garnishment_order_id) REFERENCES pay_garnishment_order  (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, payout_event_id)      REFERENCES hr_advance_withholding (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX pay_fssp_log_person_month_idx ON pay_fssp_withholding_log (org_id, person_id, calendar_month);
```

---

## 6. Строительство `configs/construction` (ПБУ 2/2008 `con_contract`, резерв убытка, `46.02` vs `62.02`, `con_m15_transfer`) и Холдинг ВГО `configs/holding` (`icmr_pair`, теневой URP + NRV ФСБУ 5, NCI, `OPUS-Z4-15..17`, `OPUS-Z8-01..07`)

*(Примечание: кубы СКД 2.0 `rpt_rollup_account_day`, `rpt_rollup_analytic_month`, `rpt_rollup_corr_month`, питающиеся от `fin_journal_corr_pair`, и бездырочный водяной знак `rpt_rollup_watermark` (`xid8` / `pg_snapshot_xmin` + XOR-хеш) специфицированы в [DDL 02 §2.3 п. 6](./02-core-org-parties-pii-and-ledger-tables.md).)*

```sql
-- =============================================================================
-- 1. Строительный подряд ПБУ 2/2008 con_contract (+ VIEW cns_contract_pbu2):
--    (a) резерв ожидаемого убытка п. 19/22 ПБУ 2 через CumulativeTargetPoster: max(0, B - R) * (1 - C / B) без двойного вычитания (OPUS-Z8-01)!
--    (b) развёрнутое отражение актива 46.02 vs обязательства 62.02 строго по каждому договору без междоговорного зачёта (OPUS-Z8-02)!
-- =============================================================================
CREATE TABLE con_contract (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    contract_id                 TEXT COLLATE "C" NOT NULL,
    contractor_role             TEXT COLLATE "C" NOT NULL
        CHECK (contractor_role IN ('GEN_CONTRACTOR', 'SUBCONTRACTOR', 'DEVELOPER_0803')),
    progress_method             TEXT COLLATE "C" NOT NULL DEFAULT 'COST_TO_COST_2001',
    wip_nu_alloc_method         TEXT COLLATE "C" NOT NULL DEFAULT 'SMETA_SHARE_319NK'
        CHECK (wip_nu_alloc_method IN ('SMETA_SHARE_319NK', 'DIRECT_STAGE_319NK')),
    estimate_rev_no             INTEGER          NOT NULL DEFAULT 1 CHECK (estimate_rev_no >= 1), -- Темпоральные ревизии сметы ПБУ 21/2008 (OPUS-Z8-04)
    total_contract_rev_net_minor BIGINT          NOT NULL CHECK (total_contract_rev_net_minor > 0),
    expected_total_cost_minor   BIGINT           NOT NULL CHECK (expected_total_cost_minor > 0),
    loss_provision_minor        BIGINT           NOT NULL DEFAULT 0 CHECK (loss_provision_minor >= 0), -- Целевое сальдо 96.02.PBU2 (= 0 на 100% готовности!)
    unbilled_asset_4602_minor   BIGINT           NOT NULL DEFAULT 0 CHECK (unbilled_asset_4602_minor >= 0), -- Актив по договору (стр. 1230 БФО)
    overbilled_liab_6202_minor  BIGINT           NOT NULL DEFAULT 0 CHECK (overbilled_liab_6202_minor >= 0), -- Обязательство по договору при превышении КС-2 над готовностью (стр. 1520 БФО, 0 сальдирования между договорами!)
    deferred_vat_76n_minor      BIGINT           NOT NULL DEFAULT 0 CHECK (deferred_vat_76n_minor >= 0), -- Отложенный НДС: момент налоговой базы наступает строго при подписании КС-2/КС-3!
    retainage_rate_bps          INTEGER          NOT NULL DEFAULT 0 CHECK (retainage_rate_bps BETWEEN 0 AND 3000),
    gen_service_fee_bps         INTEGER          NOT NULL DEFAULT 0,
    status                      TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE' CHECK (status IN ('ACTIVE', 'COMPLETED_CLOSED')),
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, contract_id),
    FOREIGN KEY (org_id, contract_id) REFERENCES cat_contract (org_id, id) ON DELETE RESTRICT,
    CHECK (unbilled_asset_4602_minor = 0 OR overbilled_liab_6202_minor = 0)
);

CREATE OR REPLACE VIEW cns_contract_pbu2 WITH (security_invoker = true) AS SELECT * FROM con_contract;

-- =============================================================================
-- 2. Акт КС-2 и Справка КС-3 cns_ks2_act (момент НДС 22% при подписанной приёмке accepted_net_minor + пропорциональный выпуск НЗП НУ, OPUS-Z8-03/05)
-- =============================================================================
CREATE TABLE cns_ks2_act (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    pbu2_contract_id            TEXT COLLATE "C" NOT NULL,
    stage_id                    TEXT COLLATE "C" NOT NULL DEFAULT 'MAIN_STAGE',
    act_number                  TEXT COLLATE "C" NOT NULL,
    signed_on                   TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(signed_on)),
    acceptance_mode             TEXT COLLATE "C" NOT NULL DEFAULT 'BILATERAL_SIGNED'
        CHECK (acceptance_mode IN ('BILATERAL_SIGNED', 'PARTIAL_ACCEPTED_WITH_DISPUTE', 'UNILATERAL_ART753_P4')),
    claimed_net_minor           BIGINT           NOT NULL CHECK (claimed_net_minor > 0),
    accepted_net_minor          BIGINT           NOT NULL CHECK (accepted_net_minor >= 0 AND accepted_net_minor <= claimed_net_minor),
    vat_22_full_minor           BIGINT           NOT NULL CHECK (vat_22_full_minor >= 0), -- Начисляется строго с принятого объёма accepted_net_minor (со 100% принятого КС-2 без вычета ГУ)!
    works_gross_minor           BIGINT           NOT NULL CHECK (accepted_net_minor + vat_22_full_minor = works_gross_minor),
    released_nu_wip_2001_minor  BIGINT           NOT NULL DEFAULT 0 CHECK (released_nu_wip_2001_minor >= 0), -- Пропорциональная доля НЗП НУ ст. 319 НК РФ!
    withheld_retainage_minor    BIGINT           NOT NULL DEFAULT 0 CHECK (withheld_retainage_minor >= 0),
    payable_ks3_minor           BIGINT           NOT NULL CHECK (payable_ks3_minor = works_gross_minor - withheld_retainage_minor),
    journal_entry_id            TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, pbu2_contract_id) REFERENCES con_contract      (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, journal_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 3. Гарантийные удержания 62.ГУ / 60.ГУ (разделяет снижение цены УКД КВО 18, зачёт убытков без НДС и списание давности, OPUS-Z8-06)
-- =============================================================================
CREATE TABLE cns_retentions (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    ks2_act_id                  TEXT COLLATE "C" NOT NULL,
    subaccount_code             TEXT COLLATE "C" NOT NULL CHECK (subaccount_code IN ('62.ГУ', '60.ГУ')),
    retained_amount_minor       BIGINT           NOT NULL CHECK (retained_amount_minor > 0),
    open_retained_minor         BIGINT           NOT NULL CHECK (open_retained_minor >= 0 AND open_retained_minor <= retained_amount_minor),
    retainage_release_date      TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(retainage_release_date)),
    ukd_doc_id                  TEXT COLLATE "C",
    status                      TEXT COLLATE "C" NOT NULL
        CHECK (status IN ('HELD_WARRANTY', 'PARTIALLY_RELEASED', 'RELEASED_TO_AR_AP', 'PRICE_REDUCED_UKD', 'OFFSET_DAMAGES_NO_VAT', 'WRITTEN_OFF_LIMITATION')),
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, ks2_act_id) REFERENCES cns_ks2_act (org_id, id) ON DELETE RESTRICT,
    CHECK (status <> 'PRICE_REDUCED_UKD' OR ukd_doc_id IS NOT NULL)
);

-- =============================================================================
-- 4. Давальческое сырьё заказчика по М-15 con_m15_transfer (+ VIEW cns_davalsky_m15):
--    забаланс 003 у подрядчика (0 выручки и 0 НДС!), возврат остатка, выкуп экономии и перерасход (OPUS-Z8-07)
-- =============================================================================
CREATE TABLE con_m15_transfer (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    pbu2_contract_id            TEXT COLLATE "C" NOT NULL,
    accounting_side             TEXT COLLATE "C" NOT NULL
        CHECK (accounting_side IN ('CONTRACTOR_OFFBALANCE_003', 'CUSTOMER_TOLLING_1007')),
    m15_number                  TEXT COLLATE "C" NOT NULL,
    transfer_date               TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(transfer_date)),
    item_variant_id             TEXT COLLATE "C" NOT NULL,
    transferred_qty_micro       BIGINT           NOT NULL CHECK (transferred_qty_micro > 0),
    consumed_in_ks2_qty_micro   BIGINT           NOT NULL DEFAULT 0 CHECK (consumed_in_ks2_qty_micro >= 0),
    returned_qty_micro          BIGINT           NOT NULL DEFAULT 0 CHECK (returned_qty_micro >= 0),
    bought_out_qty_micro        BIGINT           NOT NULL DEFAULT 0 CHECK (bought_out_qty_micro >= 0),
    overrun_own_mat_qty_micro   BIGINT           NOT NULL DEFAULT 0 CHECK (overrun_own_mat_qty_micro >= 0),
    collateral_value_minor      BIGINT           NOT NULL CHECK (collateral_value_minor >= 0),
    journal_entry_id            TEXT COLLATE "C" NOT NULL,
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, pbu2_contract_id) REFERENCES con_contract      (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, journal_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT,
    CHECK (consumed_in_ks2_qty_micro + returned_qty_micro + bought_out_qty_micro <= transferred_qty_micro)
);

CREATE OR REPLACE VIEW cns_davalsky_m15 WITH (security_invoker = true) AS SELECT * FROM con_m15_transfer;

-- =============================================================================
-- 5. Сверка ВГО Холдинга icmr_pair (+ VIEW grp_intercompany_pair), Теневой слой партий grp_lot_group_cost (URP + NRV ФСБУ 5)
--    и Элиминации grp_vgo_elimination (асимметричный FX cut-off 000.IC_TRANSIT vs 91, частичный вычет ст. 170 и upstream NCI, OPUS-Z4-15..17)
-- =============================================================================
CREATE TABLE icmr_pair (
    id                              TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                          TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT, -- Virtual Elimination_Entity!
    posting_period                  TEXT COLLATE "C" NOT NULL CHECK (posting_period ~ '^[0-9]{4}-(0[1-9]|1[0-2])$'),
    ic_link_ulid                    TEXT COLLATE "C" NOT NULL,
    seller_org_id                   TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    buyer_org_id                    TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    vgo_class                       TEXT COLLATE "C" NOT NULL
        CHECK (vgo_class IN (
            'CLASS1_REV_ASYMMETRIC_VAT', 'CLASS2_INVENTORY_URP_FIFO',
            'CLASS3_LOANS_INTEREST', 'CLASS4_LEASE_FSBU25_UNWIND', 'CLASS5_FX_CTA_DIV_NCI'
        )),
    seller_gross_minor              BIGINT           NOT NULL,
    seller_vat_minor                BIGINT           NOT NULL DEFAULT 0,
    buyer_recorded_net_minor        BIGINT           NOT NULL DEFAULT 0,
    buyer_deducted_vat_minor        BIGINT           NOT NULL DEFAULT 0, -- Поддержка частичного вычета п. 4 ст. 170 НК РФ!
    buyer_capitalized_vat_minor     BIGINT           NOT NULL DEFAULT 0,
    fx_cutoff_transit_minor         BIGINT           NOT NULL DEFAULT 0, -- Временной разрыв курса на стыке дат -> 000.IC_TRANSIT, курсовая разница -> 91!
    match_status                    TEXT COLLATE "C" NOT NULL
        CHECK (match_status IN (
            'MATCHED_EXACT', 'MATCHED_ASYMMETRIC_VAT_OSNO_USN', 'MATCHED_PARTIAL_VAT_170',
            'TIMING_CASH_TRANSIT_57', 'TIMING_GOODS_TRANSIT_45', 'TIMING_FX_CUTOFF_TRANSIT', 'UNRESOLVED_DIFF'
        )),
    created_at                      BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, posting_period, ic_link_ulid, vgo_class),
    CHECK (seller_org_id <> buyer_org_id)
);

CREATE OR REPLACE VIEW grp_intercompany_pair WITH (security_invoker = true) AS SELECT * FROM icmr_pair;

-- Попартийная групповая тень стоимости ТМЦ: исключает «вечную копейку» URP при частичной внешней продаже и двойную уценку с резервом 14 ФСБУ 5 (OPUS-Z4-15/16)!
CREATE TABLE grp_lot_group_cost (
    elim_org_id                     TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    member_org_id                   TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    cost_lot_id                     TEXT COLLATE "C" NOT NULL,
    c_ext_rem_minor                 BIGINT           NOT NULL CHECK (c_ext_rem_minor >= 0),
    vat_cap_rem_minor               BIGINT           NOT NULL CHECK (vat_cap_rem_minor >= 0),
    urp_rem_minor                   BIGINT           NOT NULL CHECK (urp_rem_minor >= 0),
    entity_impairment_14_minor      BIGINT           NOT NULL DEFAULT 0 CHECK (entity_impairment_14_minor >= 0),
    group_nrv_floor_minor           BIGINT,          -- Оценка запаса группы = min(c_ext_rem_minor, NRV_rem): избыточный резерв 14 ЮЛ сторнируется в MGMT_ELIM!
    upstream_seller_org_id          TEXT COLLATE "C",
    upstream_nci_share_bps          INTEGER          NOT NULL DEFAULT 0 CHECK (upstream_nci_share_bps BETWEEN 0 AND 9999), -- Доля неконтролирующих участников при продаже «дочка -> мама» (IFRS 10 B86)
    origin_ic_chain_jcs             TEXT COLLATE "C" NOT NULL DEFAULT '[]',
    updated_at                      BIGINT           NOT NULL,
    PRIMARY KEY (elim_org_id, member_org_id, cost_lot_id),
    FOREIGN KEY (member_org_id, cost_lot_id) REFERENCES inv_cost_lot (org_id, id) ON DELETE RESTRICT
);

CREATE TABLE grp_vgo_elimination (
    id                              TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                          TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    ic_pair_id                      TEXT COLLATE "C" NOT NULL,
    posting_period                  TEXT COLLATE "C" NOT NULL CHECK (posting_period ~ '^[0-9]{4}-(0[1-9]|1[0-2])$'),
    book_code                       TEXT COLLATE "C" NOT NULL DEFAULT 'MGMT_ELIM' CHECK (book_code = 'MGMT_ELIM'),
    eliminated_revenue_minor        BIGINT           NOT NULL DEFAULT 0,
    irrecoverable_vat_9102_minor    BIGINT           NOT NULL DEFAULT 0,
    inventory_urp_41_45_minor       BIGINT           NOT NULL DEFAULT 0,
    realized_urp_cogs_minor         BIGINT           NOT NULL DEFAULT 0, -- Признанная при частичной внешней продаже доля маржи
    impairment_14_reversal_minor    BIGINT           NOT NULL DEFAULT 0, -- Устранение двойного списания URP и резерва 14 ФСБУ 5
    nci_attributed_urp_minor        BIGINT           NOT NULL DEFAULT 0, -- Аллокация части нереализованной прибыли upstream-продажи на ДНУ (NCI)
    eliminated_entry_id             TEXT COLLATE "C" NOT NULL,
    auto_reverse_next_day_id        TEXT COLLATE "C",
    created_at                      BIGINT           NOT NULL,
    FOREIGN KEY (org_id, ic_pair_id)                     REFERENCES icmr_pair         (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, eliminated_entry_id, book_code) REFERENCES fin_journal_entry (org_id, id, book_code) ON DELETE RESTRICT
);
```
