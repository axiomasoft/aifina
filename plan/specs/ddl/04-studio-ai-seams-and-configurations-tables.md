# DDL 04: Конструктор `AiFina Studio`, Ядро `axioma_agentools` L3, Швы `FinBridge` и Конфигурации (Склад, Селлеры, ЗУП, Стройка, Холдинг)

> **Ось спецификации:** [S01 — Матрица паритета схем БД и RLS](../S01-database-schema-parity-and-rls-matrix.md)
> **Нормативные источники:** [DECISIONS.md](../../DECISIONS.md), [Кластер 02 (`ADR-016`)](../../decisions/02-tenancy-access-licensing-and-whitelabel.md), [Кластер 03 (`ADR-017`)](../../decisions/03-metadata-ledger-and-zero-reposting.md), [Кластер 06 (`ADR-041..046`)](../../decisions/06-trade-inventory-and-marketplace-sellers.md), [Кластер 07 (`ADR-047..051`)](../../decisions/07-payroll-hr-zup-and-ndfl.md), [Кластер 09 (`ADR-058..065`)](../../decisions/09-studio-sdk-agentools-and-ai.md), [Кластер 10 (`ADR-066..069`)](../../decisions/10-ecosystem-reghub-verification-and-swarm.md).

---

## 1. Конструктор `AiFina Studio` (`Zero-DDL cst_*` ↔ `Promote to plg_*`, `ADR-058`, `ADR-061`)

Все таблицы `cst_*` и `studio_*` предсозданы в `CstSchemaModule` (`packages/axioma_data`): публикация пользовательских справочников и документов работает за `< 10 мс` с **`0` вызовов `ALTER TABLE`**, изолирует тестовые прогоны флагом `is_sandbox` и строит пользовательские индексы в PostgreSQL 19 асинхронно через `CREATE INDEX CONCURRENTLY` с `lock_timeout = '2s'`.

```sql
-- =============================================================================
-- 1. Метаданные пользовательской сущности Studio (справочник / документ / регистр)
-- =============================================================================
CREATE TABLE cst_entity_def (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    package_key                 TEXT COLLATE "C" NOT NULL,
    entity_key                  TEXT COLLATE "C" NOT NULL,
    ir_uid_uuidv7               TEXT COLLATE "C" NOT NULL, -- Стабильный ключ из ir_keys.json (RENAME vs DELETE)
    entity_kind                 TEXT COLLATE "C" NOT NULL
        CHECK (entity_kind IN ('CATALOG', 'DOCUMENT', 'ACCUM_BALANCES', 'ACCUM_TURNOVERS', 'INFO_BITEMPORAL')),
    storage_tier                TEXT COLLATE "C" NOT NULL DEFAULT 'zero_ddl_cst'
        CHECK (storage_tier IN ('zero_ddl_cst', 'dual_write_promoting', 'plugin_physical')),
    wasm_hook_export_ref        TEXT COLLATE "C",          -- Ссылка на module_hooks.wasm (<=10M fuel в SAVEPOINT)
    status                      TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE'
        CHECK (status IN ('ACTIVE', 'DEPRECATED_READONLY')),
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, entity_key),
    UNIQUE (org_id, ir_uid_uuidv7)
);

-- =============================================================================
-- 2. Поля пользовательской сущности и статус фоновых CONCURRENTLY-индексов
-- =============================================================================
CREATE TABLE cst_field_def (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    entity_def_id               TEXT COLLATE "C" NOT NULL,
    field_key                   TEXT COLLATE "C" NOT NULL,
    ir_uid_uuidv7               TEXT COLLATE "C" NOT NULL,
    value_type                  TEXT COLLATE "C" NOT NULL
        CHECK (value_type IN ('TEXT', 'MONEY_MINOR', 'QTY_MICRO', 'RATE_NANO', 'BOOLEAN', 'BUSINESS_DATE', 'ENTITY_REF')),
    ref_target_entity_key       TEXT COLLATE "C",
    is_required                 BOOLEAN          NOT NULL DEFAULT FALSE,
    is_indexed                  BOOLEAN          NOT NULL DEFAULT FALSE,
    is_sensitive                BOOLEAN          NOT NULL DEFAULT FALSE,
    index_build_state           TEXT COLLATE "C" NOT NULL DEFAULT 'NONE'
        CHECK (index_build_state IN ('NONE', 'QUEUED_CONCURRENTLY', 'ACTIVE_READY', 'FAILED_RETRY')),
    status                      TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE'
        CHECK (status IN ('ACTIVE', 'DEPRECATED_READONLY')),
    created_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, entity_def_id, field_key),
    FOREIGN KEY (org_id, entity_def_id) REFERENCES cst_entity_def (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 3. Универсальное Zero-DDL хранилище записей Studio (сохраняет ULID при Promote -> plg_*)
-- =============================================================================
CREATE TABLE cst_record (
    id                          TEXT COLLATE "C" NOT NULL, -- 26-char ULID (переносится 1-в-1 в plg_<key>_*!)
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    entity_key                  TEXT COLLATE "C" NOT NULL,
    is_sandbox                  BOOLEAN          NOT NULL DEFAULT FALSE, -- OverlaySandbox (0 влияния на боевую ГК!)
    code                        TEXT COLLATE "C",
    doc_number                  TEXT COLLATE "C",
    business_date               TEXT COLLATE "C",          -- 'YYYY-MM-DD'
    status                      TEXT COLLATE "C" NOT NULL DEFAULT 'DRAFT',
    direction_id                TEXT COLLATE "C",
    is_sensitive                BOOLEAN          NOT NULL DEFAULT FALSE,
    amount_minor                BIGINT           NOT NULL DEFAULT 0,
    valid_from                  BIGINT           NOT NULL DEFAULT 0,
    valid_to                    BIGINT,
    superseded_by_id            TEXT COLLATE "C",
    -- В PG 19: JSONB (default_toast_compression=lz4 + GIN jsonb_path_ops); в SQLite STRICT: TEXT JSON
    data_json                   JSONB            NOT NULL DEFAULT '{}'::jsonb,
    created_at                  BIGINT           NOT NULL,
    updated_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, direction_id) REFERENCES ref_direction (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX cst_record_hot_lookup_idx
    ON cst_record (org_id, is_sandbox, entity_key, business_date, id);
CREATE INDEX cst_record_gin_path_idx
    ON cst_record USING gin (data_json jsonb_path_ops);

-- =============================================================================
-- 4. Граф ссылок Studio для защиты от удаления проведённых объектов (PublishGatekeeper)
-- =============================================================================
CREATE TABLE cst_ref_edges (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    from_entity_key             TEXT COLLATE "C" NOT NULL,
    from_record_id              TEXT COLLATE "C" NOT NULL,
    field_key                   TEXT COLLATE "C" NOT NULL,
    to_entity_key               TEXT COLLATE "C" NOT NULL,
    to_record_id                TEXT COLLATE "C" NOT NULL,
    is_posted_lock              BOOLEAN          NOT NULL DEFAULT FALSE, -- Блокирует физический DELETE цели и поля!
    created_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, from_record_id, field_key, to_record_id)
);
CREATE INDEX cst_ref_edges_target_lock_idx
    ON cst_ref_edges (org_id, to_entity_key, to_record_id, is_posted_lock);

-- =============================================================================
-- 5. Журнал ревизий AxiomaIR v2.0 (атомарный Publish / Rollback за < 10 мс)
-- =============================================================================
CREATE TABLE studio_ir_revision (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    package_key                 TEXT COLLATE "C" NOT NULL,
    revision_no                 BIGINT           NOT NULL CHECK (revision_no >= 1),
    ir_bundle_jcs               TEXT COLLATE "C" NOT NULL, -- Прошёл 4 гейта: AXF Budget + Ref Lock + GL Balance + QueryCostGuard
    ir_keys_ledger_jcs          TEXT COLLATE "C" NOT NULL,
    wasm_module_sha256          TEXT COLLATE "C",
    is_active_published         BOOLEAN          NOT NULL DEFAULT FALSE,
    published_by                TEXT COLLATE "C" NOT NULL,
    created_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, package_key, revision_no)
);
CREATE UNIQUE INDEX studio_ir_one_active_rev_uq
    ON studio_ir_revision (org_id, package_key)
    WHERE is_active_published = TRUE;
```

---

## 2. Транзакционное AI / MCP ядро `axioma_agentools` L3 (`213/213` векторов, `ADR-062..065`)

```mermaid
erDiagram
    agt_session ||--o{ agt_run : "bounds writeTools & ControLLM window"
    agt_session ||--o{ agt_taint_envelope : "isolates XPIA PUA-Spotlighting & PII surrogates"
    agt_run ||--o{ agt_tool_call : "logs WORM ActionJournal (<=2MiB)"
    agt_run ||--o{ agt_pending_approval : "prepare -> editAndCommit -> TX2 Co-Commit"
    agt_cmd_receipt ||--o| agt_tool_call : "claims TX1 idempotency lease"
    agt_scenario_state ||--o{ agt_tool_call : "orchestrates <=64 steps & Ledger.reverse saga"
```

```sql
-- =============================================================================
-- 1. Сессия ИИ и монотонный замок заражения недоверенным вводом (is_tainted, ADR-065)
-- =============================================================================
CREATE TABLE agt_session (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    initiator_user_id           TEXT COLLATE "C" NOT NULL,
    active_persona              TEXT COLLATE "C" NOT NULL,
    is_tainted                  BOOLEAN          NOT NULL DEFAULT FALSE, -- Монотонный переход FALSE -> TRUE (обратно запрещён триггером!)
    frozen_write_tools_jcs      TEXT COLLATE "C" NOT NULL DEFAULT '[]',  -- Замораживается ДО чтения первички (Privileged Planner)
    allowed_party_ids_jcs       TEXT COLLATE "C" NOT NULL DEFAULT '[]',
    created_at                  BIGINT           NOT NULL,
    updated_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id)
);

-- =============================================================================
-- 2. Раунд исполнения модели и двухфазный оконный биллинг токенов ControLLM
-- =============================================================================
CREATE TABLE agt_run (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    session_id                  TEXT COLLATE "C" NOT NULL,
    disclosed_tools_count       INTEGER          NOT NULL CHECK (disclosed_tools_count BETWEEN 0 AND 20), -- Срез 8-15 тулов!
    catalog_merkle_root         TEXT COLLATE "C" NOT NULL,
    controllm_reservation_id    TEXT COLLATE "C",          -- Скользящее окно по 2 раунда (reserve_v2 -> capture_v2 / release_v2)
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

-- =============================================================================
-- 3. Неизменяемый WORM-журнал событий и вызовов инструментов (AgtSchemaModule: agt_events)
-- =============================================================================
CREATE TABLE agt_events (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    run_id                      TEXT COLLATE "C" NOT NULL,
    seq_no                      BIGINT           NOT NULL CHECK (seq_no >= 1),
    event_kind                  TEXT COLLATE "C" NOT NULL
        CHECK (event_kind IN ('PROPOSAL_PREPARED', 'PROPOSAL_EDITED_BY_HUMAN', 'ACTION_COMMITTED', 'ACTION_REJECTED', 'TIER3_AUTO_APPROVED')),
    tool_name                   TEXT COLLATE "C" NOT NULL CHECK (length(tool_name) <= 64),
    descriptor_digest_sha256    TEXT COLLATE "C" NOT NULL,
    args_fingerprint_sha256     TEXT COLLATE "C" NOT NULL,
    -- Байтовые бюджеты agentools spec/v1: args <= 256 KiB, result <= 1 MiB, event <= 2 MiB:
    args_jcs                    TEXT COLLATE "C" NOT NULL CHECK (octet_length(args_jcs) <= 262144),
    result_jcs                  TEXT COLLATE "C" CHECK (result_jcs IS NULL OR octet_length(result_jcs) <= 1048576),
    cmd_receipt_id              TEXT COLLATE "C",          -- Атомарно фиксируется в TX2 Co-Commit вместе с проводкой!
    created_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, run_id, seq_no),
    FOREIGN KEY (org_id, run_id)         REFERENCES agt_run     (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, cmd_receipt_id) REFERENCES cmd_receipt (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 4. Токены двухфазного подтверждения HITL (AgtSchemaModule: agt_confirmation_tokens, ADR-062/063)
-- =============================================================================
CREATE TABLE agt_confirmation_tokens (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    run_id                      TEXT COLLATE "C" NOT NULL,
    principal_user_id           TEXT COLLATE "C" NOT NULL,
    tool_name                   TEXT COLLATE "C" NOT NULL,
    token_sha256_hex            TEXT COLLATE "C" NOT NULL, -- SHA256(pepper || raw_token); 0 сырых токенов в БД и RAM!
    descriptor_digest_sha256    TEXT COLLATE "C" NOT NULL,
    args_fingerprint_sha256     TEXT COLLATE "C" NOT NULL,
    expected_resource_revision  BIGINT,                    -- Защита от гонок TOCTOU (-32009 RevisionMismatch)
    facts_hash                  TEXT COLLATE "C",
    structured_diff_preview_jcs TEXT COLLATE "C" NOT NULL, -- Проекция Дт/Кт, НДС 22%/5%/7%, строка 5б
    superseded_by_proposal_id   TEXT COLLATE "C",          -- Заполняется в editAndCommit() за <10 мс без вызова LLM!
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

-- =============================================================================
-- 5. Состояние компенсируемых саг ScenarioRunner (AgtSchemaModule: agt_scenario_runs, ADR-064)
-- =============================================================================
CREATE TABLE agt_scenario_runs (
    id                          TEXT COLLATE "C" PRIMARY KEY, -- run_id саги
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    scenario_id                 TEXT COLLATE "C" NOT NULL,    -- 'month_close_assisted_saga' | 'edo_incoming_upd_processing' ...
    total_steps                 INTEGER          NOT NULL CHECK (total_steps BETWEEN 1 AND 64),
    current_step_idx            INTEGER          NOT NULL DEFAULT 0,
    saga_status                 TEXT COLLATE "C" NOT NULL
        CHECK (saga_status IN ('EXECUTING', 'AWAITING_APPROVAL', 'COMPENSATING_REVERSE', 'COMPENSATED', 'COMPENSATION_FAILED', 'SUCCEEDED')),
    context_bag_jcs             TEXT COLLATE "C" NOT NULL DEFAULT '{}',
    step_receipts_jcs           TEXT COLLATE "C" NOT NULL DEFAULT '[]', -- Компенсация строго через Ledger.reverse (0 DELETE!)
    created_at                  BIGINT           NOT NULL,
    updated_at                  BIGINT           NOT NULL
);

-- =============================================================================
-- 6. Координатор идемпотентности TX1 Lease Claim (AgtSchemaModule: agt_idempotency_records, T14)
-- =============================================================================
CREATE TABLE agt_idempotency_records (
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    idempotency_key             TEXT COLLATE "C" NOT NULL, -- Для шагов саг: 'agt_step_' + sha256Hex(Rfc8785Jcs({5 полей JCS-05}))
    tool_name                   TEXT COLLATE "C" NOT NULL,
    descriptor_digest_sha256    TEXT COLLATE "C" NOT NULL,
    args_fingerprint_sha256     TEXT COLLATE "C" NOT NULL,
    lease_status                TEXT COLLATE "C" NOT NULL
        CHECK (lease_status IN ('in_progress', 'completed', 'failed_terminal', 'compensated_tombstone')),
    cmd_receipt_id              TEXT COLLATE "C",
    replay_result_jcs           TEXT COLLATE "C" CHECK (replay_result_jcs IS NULL OR octet_length(replay_result_jcs) <= 1048576),
    lease_expires_at            BIGINT           NOT NULL,
    created_at                  BIGINT           NOT NULL,
    updated_at                  BIGINT           NOT NULL,
    PRIMARY KEY (org_id, idempotency_key)
);

-- =============================================================================
-- 6a. Мандаты автопилота Tier 3 под 9 гейтами (AgtSchemaModule: agt_autonomy_grants, ADR-064)
-- =============================================================================
CREATE TABLE agt_autonomy_grants (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    granted_by_user_id          TEXT COLLATE "C" NOT NULL,
    tool_name                   TEXT COLLATE "C" NOT NULL,
    pattern_scope_jcs           TEXT COLLATE "C" NOT NULL DEFAULT '{}',
    max_auto_minor              BIGINT           NOT NULL CHECK (max_auto_minor >= 0),
    consecutive_confirm_streak  INTEGER          NOT NULL DEFAULT 0 CHECK (consecutive_confirm_streak >= 0),
    is_active                   BOOLEAN          NOT NULL DEFAULT TRUE,
    revoked_at                  BIGINT,
    created_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, id)
);

-- =============================================================================
-- 7. Конверт XPIA PUA-Spotlighting и обратимого маскирования PiiScrubber (ADR-065)
-- =============================================================================
CREATE TABLE agt_taint_envelope (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    session_id                  TEXT COLLATE "C" NOT NULL,
    source_surface              TEXT COLLATE "C" NOT NULL CHECK (source_surface IN ('PDF_OCR', 'EDO_XML', 'BANK_MEMO', 'EMAIL_BODY')),
    pua_codepoint_hex           TEXT COLLATE "C" NOT NULL, -- Одноразовый маркер из U+E100..U+E8FF
    spotlighting_nonce_hex      TEXT COLLATE "C" NOT NULL, -- 128-bit CSPRNG
    stripped_hidden_spans_count INTEGER          NOT NULL DEFAULT 0,
    pii_surrogate_vault_cipher  BYTEA,                     -- Зашифрованный локальный словарь [[PERSON_01]] -> subject_ulid
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, session_id) REFERENCES agt_session (org_id, id) ON DELETE CASCADE
);
```

---

## 3. Межсистемный шов `FinBridge` (`Billium AR -> AiFina GL`, `ADR-066`)

```sql
-- =============================================================================
-- 1. Входящий журнал 10 видов фактов billium.accounting.fact.v1 (0 номеров счетов от источника!)
-- =============================================================================
CREATE TABLE finbridge_inbox_fact (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    source_fact_ref             TEXT COLLATE "C" NOT NULL CHECK (source_fact_ref ~ '^sha256:[0-9a-f]{64}$'), -- sha256(Rfc8785Jcs({aggregateRef, environment, factType, installationRef, revision, sellerRef}))
    economic_content_sha256     TEXT COLLATE "C" NOT NULL CHECK (economic_content_sha256 ~ '^sha256:[0-9a-f]{64}$'), -- sha256(Rfc8785Jcs(envelope \ {cursorSeq, digest})): отличает легитимный ретрай (== -> noopAlreadyApplied) от конфликта (!= -> PAYLOAD_CONFLICT_SAME_FACT_REF)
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
    processing_state            TEXT COLLATE "C" NOT NULL
        CHECK (processing_state IN ('RECEIVED', 'POSTED_GL', 'QUARANTINED')),
    received_at                 BIGINT           NOT NULL,
    UNIQUE (org_id, source_fact_ref)
);

-- =============================================================================
-- 2. Неблокирующий карантин аномальных и конфликтующих фактов (курсор идёт дальше, но Hard Close блокируется!)
-- =============================================================================
CREATE TABLE finbridge_quarantine (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    source_fact_ref             TEXT COLLATE "C" NOT NULL,
    economic_content_sha256     TEXT COLLATE "C" NOT NULL CHECK (economic_content_sha256 ~ '^sha256:[0-9a-f]{64}$'),
    cursor_seq                  BIGINT           NOT NULL,
    raw_envelope_jcs            TEXT COLLATE "C" NOT NULL,
    quarantine_reason_code      TEXT COLLATE "C" NOT NULL, -- 'PAYLOAD_CONFLICT_SAME_FACT_REF' | 'UNKNOWN_SCHEMA_V2' | 'MISSING_ORIGINAL_FACT_REF'
    status                      TEXT COLLATE "C" NOT NULL DEFAULT 'OPEN'
        CHECK (status IN ('OPEN', 'REPLAYED_RESOLVED')),   -- Пока есть хотя бы 1 строка 'OPEN', Hard Close периода запрещён!
    created_at                  BIGINT           NOT NULL,
    resolved_at                 BIGINT,
    UNIQUE (org_id, source_fact_ref, economic_content_sha256)
);
CREATE INDEX finbridge_quarantine_open_idx ON finbridge_quarantine (org_id, status) WHERE status = 'OPEN';

-- =============================================================================
-- 3. Математическая сверка счёта 62 на едином cursor_seq (Delta 62.01 === 0 & Delta 62.02 === 0)
-- =============================================================================
CREATE TABLE finbridge_acc62_recon (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    cursor_seq                  BIGINT           NOT NULL,
    billium_open_ar_minor       BIGINT           NOT NULL,
    gl_saldo_dt_6201_minor      BIGINT           NOT NULL,
    gl_net_fx_reval_6201_minor  BIGINT           NOT NULL DEFAULT 0,
    delta_6201_minor            BIGINT           NOT NULL
        CHECK (delta_6201_minor = billium_open_ar_minor - (gl_saldo_dt_6201_minor - gl_net_fx_reval_6201_minor)),
    billium_unapplied_cash_minor BIGINT          NOT NULL,
    gl_saldo_kt_6202_minor      BIGINT           NOT NULL,
    delta_6202_minor            BIGINT           NOT NULL
        CHECK (delta_6202_minor = billium_unapplied_cash_minor - gl_saldo_kt_6202_minor),
    is_zero_delta_verified      BOOLEAN          NOT NULL
        CHECK (is_zero_delta_verified = (delta_6201_minor = 0 AND delta_6202_minor = 0)),
    checked_at                  BIGINT           NOT NULL
);
```

---

## 4. Склад `FIFO / AVCO`, Маркировка «Честный ЗНАК» и Селлеры Маркетплейсов (`ADR-017`, `ADR-041..046`)

```sql
-- =============================================================================
-- 1. Шардированный сторож неотрицательных остатков на K = 16 слотов (0 дедлоков на хитах!)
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
-- 2. Стоимостной слой партии FIFO/AVCO с железным замком ZQC-01 (0 зависших копеек!)
-- =============================================================================
CREATE TABLE inv_cost_lot (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    lot_seq                     BIGINT           NOT NULL,
    root_lot_id                 TEXT COLLATE "C" NOT NULL, -- Наследуется на склад FBO 45.01 для 3 условий КУДиР УСН 15%!
    gl_account_code             TEXT COLLATE "C" NOT NULL, -- '10.01' | '41.01' | '43' | '45.01'
    warehouse_id                TEXT COLLATE "C" NOT NULL,
    item_variant_id             TEXT COLLATE "C" NOT NULL,
    orig_acquisition_date       TEXT COLLATE "C" NOT NULL,
    is_unbilled_receipt         BOOLEAN          NOT NULL DEFAULT FALSE, -- Неотфактурованная поставка через 60.неотф
    customs_rnpt_code           TEXT COLLATE "C",
    initial_qty_micro           BIGINT           NOT NULL CHECK (initial_qty_micro > 0),
    initial_cost_minor          BIGINT           NOT NULL CHECK (initial_cost_minor >= 0),
    remaining_qty_micro         BIGINT           NOT NULL CHECK (remaining_qty_micro >= 0),
    remaining_cost_minor        BIGINT           NOT NULL CHECK (remaining_cost_minor >= 0),
    impairment_14_minor         BIGINT           NOT NULL DEFAULT 0 CHECK (impairment_14_minor >= 0), -- Резерв счёта 14 ФСБУ 5/2019
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, lot_seq),
    -- Терминальный инвариант ZQC-01: при нулевом остатке штуки стоимость обязана быть строго 0 копеек!
    CHECK ((remaining_qty_micro = 0 AND remaining_cost_minor = 0) OR remaining_qty_micro > 0)
);
CREATE INDEX inv_cost_lot_fifo_open_idx
    ON inv_cost_lot (org_id, gl_account_code, warehouse_id, item_variant_id, orig_acquisition_date, lot_seq)
    WHERE remaining_qty_micro > 0;

-- =============================================================================
-- 3. WORM-журнал партионных списаний (FIFO / AVCO)
-- =============================================================================
CREATE TABLE inv_cost_consumption (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    cost_lot_id                 TEXT COLLATE "C" NOT NULL,
    movement_doc_id             TEXT COLLATE "C" NOT NULL,
    take_qty_micro              BIGINT           NOT NULL CHECK (take_qty_micro > 0),
    consumed_cost_minor         BIGINT           NOT NULL CHECK (consumed_cost_minor >= 0),
    journal_entry_id            TEXT COLLATE "C" NOT NULL,
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, cost_lot_id)      REFERENCES inv_cost_lot      (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, journal_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 4. WORM-журнал стоимостных поправок без перепроведения (ТЗР, УКД, ребаланс AVCO)
-- =============================================================================
CREATE TABLE inv_cost_adjustment (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    cost_lot_id                 TEXT COLLATE "C" NOT NULL,
    adjustment_kind             TEXT COLLATE "C" NOT NULL
        CHECK (adjustment_kind IN ('AVCO_POOL_REBALANCE', 'LANDED_COST_DELTA', 'SUPPLIER_UKD_DELTA', 'UNBILLED_INVOICE_TRUEUP', 'SEPARATE_VAT_170')),
    delta_cost_minor            BIGINT           NOT NULL CHECK (delta_cost_minor <> 0),
    journal_entry_id            TEXT COLLATE "C" NOT NULL,
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, cost_lot_id)      REFERENCES inv_cost_lot      (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, journal_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 5. Ациклический граф происхождения партий DAG-02 (41.01 -> 45.01 FBO, сборка, возвраты)
-- =============================================================================
CREATE TABLE inv_lot_lineage (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    parent_lot_id               TEXT COLLATE "C" NOT NULL,
    parent_lot_seq              BIGINT           NOT NULL,
    child_lot_id                TEXT COLLATE "C" NOT NULL,
    child_lot_seq               BIGINT           NOT NULL,
    edge_kind                   TEXT COLLATE "C" NOT NULL
        CHECK (edge_kind IN ('TRANSFER_FBO_45', 'WAREHOUSE_TRANSFER', 'KIT_ASSEMBLY', 'KIT_DISASSEMBLY', 'BUYER_RETURN')),
    moved_qty_micro             BIGINT           NOT NULL CHECK (moved_qty_micro > 0),
    created_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, parent_lot_id, child_lot_id),
    FOREIGN KEY (org_id, parent_lot_id) REFERENCES inv_cost_lot (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, child_lot_id)  REFERENCES inv_cost_lot (org_id, id) ON DELETE RESTRICT,
    -- Математическая гарантия отсутствия циклов (отказ от вырожденных СЛАУ РАУЗ!):
    CHECK (parent_lot_seq < child_lot_seq)
);

-- =============================================================================
-- 6. Дефицитный мост отрицательных остатков inv_short_position (ADR-042)
-- =============================================================================
CREATE TABLE inv_short_position (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    warehouse_id                TEXT COLLATE "C" NOT NULL,
    item_variant_id             TEXT COLLATE "C" NOT NULL,
    sale_economic_date          TEXT COLLATE "C" NOT NULL,
    open_short_qty_micro        BIGINT           NOT NULL CHECK (open_short_qty_micro >= 0),
    open_prov_cost_minor        BIGINT           NOT NULL CHECK (open_prov_cost_minor >= 0),
    status                      TEXT COLLATE "C" NOT NULL DEFAULT 'OPEN'
        CHECK (status IN ('OPEN', 'COVERED')),
    cover_adjustment_entry_id   TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    CHECK ((open_short_qty_micro = 0 AND open_prov_cost_minor = 0 AND status = 'COVERED') OR (open_short_qty_micro > 0 AND status = 'OPEN'))
);

-- =============================================================================
-- 7. Конечный автомат маркировки ГИС МТ «Честный ЗНАК» (FBO 00005 vs FBS вывод селлером!)
-- =============================================================================
CREATE TABLE inv_marking_unit (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    item_variant_id             TEXT COLLATE "C" NOT NULL,
    kiz_sgtin                   TEXT COLLATE "C" NOT NULL,
    kiz_full_gs1_crypto         TEXT COLLATE "C" NOT NULL,
    sscc_18_container           TEXT COLLATE "C",
    kiz_state                   TEXT COLLATE "C" NOT NULL
        CHECK (kiz_state IN (
            'IN_STOCK', 'FBO_AGENT_00005', 'FBS_WITHDRAWAL_PENDING',
            'WITHDRAWN_SOLD', 'WITHDRAWN_SHORTAGE', 'QUARANTINE_DAMAGED_KIZ'
        )),
    withdrawal_sla_date         TEXT COLLATE "C",          -- Ozon FBS: до отгрузки; WB/ЯМ FBS: <= 3 р.д. с продажи!
    updated_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, kiz_sgtin),
    CHECK (kiz_state <> 'FBS_WITHDRAWAL_PENDING' OR withdrawal_sla_date IS NOT NULL)
);

-- =============================================================================
-- 8. Шапка финансового отчёта селлера WB / Ozon / ЯМ (замок нулевой дельты выплаты!)
-- =============================================================================
CREATE TABLE mkt_seller_report (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    marketplace_code            TEXT COLLATE "C" NOT NULL CHECK (marketplace_code IN ('WB', 'OZON', 'YANDEX_MARKET')),
    seller_cabinet_id           TEXT COLLATE "C" NOT NULL,
    external_report_id          TEXT COLLATE "C" NOT NULL,
    wb_report_type              INTEGER          CHECK (wb_report_type IS NULL OR wb_report_type IN (1, 2)),
    period_start                TEXT COLLATE "C" NOT NULL,
    period_end                  TEXT COLLATE "C" NOT NULL,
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
    -- Проведение в ГК физически заблокировано при невязке хотя бы в 1 копейку (ADR-044):
    CHECK (posting_status <> 'POSTED' OR reconciliation_delta_minor = 0)
);

-- =============================================================================
-- 9. Нормализованные строки отчёта селлера (BLAKE3 IDEMP-08, СПП ст.162, баллы Ozon, КВО 26 vs 01)
-- =============================================================================
CREATE TABLE mkt_seller_report_line (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    report_id                   TEXT COLLATE "C" NOT NULL,
    seller_cabinet_id           TEXT COLLATE "C" NOT NULL,
    line_fingerprint_blake3     TEXT COLLATE "C" NOT NULL, -- Без мутабельных paymentStatus/bankOrderDate Я.Маркета!
    item_variant_id             TEXT COLLATE "C",
    buyer_segment               TEXT COLLATE "C" NOT NULL CHECK (buyer_segment IN ('B2C_KVO26', 'B2B_UPD_KVO01', 'EAEU_BUYOUT_MP', 'EAEU_DIRECT_EXPORT')),
    op_kind                     TEXT COLLATE "C" NOT NULL
        CHECK (op_kind IN ('SALE', 'RETURN', 'SPP_LOYALTY_COMP', 'COMMISSION', 'LOGISTICS', 'STORAGE', 'ACQUIRING', 'PENALTY')),
    qty_micro                   BIGINT           NOT NULL DEFAULT 0,
    -- Брутто-база селлера (запрет расчёта налога от банковской нетто-выплаты MKT-TAX-03!):
    gross_buyer_price_minor     BIGINT           NOT NULL DEFAULT 0,
    loyalty_points_comp_minor   BIGINT           NOT NULL DEFAULT 0,
    mp_commission_minor         BIGINT           NOT NULL DEFAULT 0, -- При отрицательном ВВ WB учитывается доходом по ст. 162 НК!
    mp_services_deducted_minor  BIGINT           NOT NULL DEFAULT 0,
    net_for_pay_minor           BIGINT           NOT NULL,
    vat_kvo_code                TEXT COLLATE "C",          -- Дизъюнктность: '26' (B2C) либо '01' (B2B с индивидуальным УПД, без задвоения!)
    UNIQUE (org_id, seller_cabinet_id, line_fingerprint_blake3),
    FOREIGN KEY (org_id, report_id) REFERENCES mkt_seller_report (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 10. Двухтрековый комплаенс продаж селлера в страны ЕАЭС (УПД <=7 дн. vs Статформа ФТС + НДС 0%)
-- =============================================================================
CREATE TABLE mkt_eaeu_customs_stat_queue (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    report_line_id              TEXT COLLATE "C" NOT NULL REFERENCES mkt_seller_report_line (id) ON DELETE RESTRICT,
    dest_eaeu_country_code      TEXT COLLATE "C" NOT NULL CHECK (dest_eaeu_country_code IN ('BY', 'KZ', 'AM', 'KG')),
    compliance_track            TEXT COLLATE "C" NOT NULL
        CHECK (compliance_track IN ('MP_DOMESTIC_BUYOUT_UPD_7D', 'DIRECT_EXPORT_FTS_STATFORM_0VAT')),
    tnved_10_code               TEXT COLLATE "C" NOT NULL,
    upd_7d_due_on               TEXT COLLATE "C",          -- Для выкупа МП внутри РФ (ставка НДС РФ 22%/5%/7%)
    fts_statform_10wd_due_on    TEXT COLLATE "C",          -- До 10-го р.д. следующего месяца при прямом вывозе!
    vat_0pct_180d_confirm_due   TEXT COLLATE "C",          -- Контроль 180 дней подтверждения 0% по ст. 165 НК
    status                      TEXT COLLATE "C" NOT NULL CHECK (status IN ('PENDING', 'SUBMITTED', 'CONFIRMED_0VAT', 'EXPIRED_RECALC_22VAT')),
    created_at                  BIGINT           NOT NULL
);
```

---

## 5. Зарплата, Кадры (ЗУП), Кассовый НДФЛ 2026+ и Исполнительные листы ФССП (`ADR-047..051`)

```sql
-- =============================================================================
-- 1. Физическое лицо hr_person != hr_employment (консолидатор баз 450k, НДФЛ и МРОТ ЕИО)
-- =============================================================================
CREATE TABLE hr_person (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    hr_pii_vault_id             TEXT COLLATE "C" NOT NULL, -- 0 сырых ФИО/СНИЛС в hr_person и ГК!
    tax_residency_kind          TEXT COLLATE "C" NOT NULL DEFAULT 'RESIDENT_RF'
        CHECK (tax_residency_kind IN ('RESIDENT_RF', 'NONRES_EAEU_PRIV', 'NONRES_REMOTE_TD', 'NONRES_VKS', 'NONRES_FLAT30', 'FOREIGN_AGENT_30')),
    is_eio_director             BOOLEAN          NOT NULL DEFAULT FALSE, -- Доначисление вменённой базы взносов >= 1 МРОТ (27 093 ₽, абз.2 п.1 ст.421 НК)!
    children_deduction_spec_jcs TEXT COLLATE "C" NOT NULL DEFAULT '[]',  -- Порог 450 000 ₽ в pit.res.main.gross (без РК/СН!)
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id)
);

-- =============================================================================
-- 2. Штатная единица Т-3 (ОКЗ для ЕФС-1 и класс СОУТ для доптарифов СФР)
-- =============================================================================
CREATE TABLE hr_staffing_slot (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    direction_id                TEXT COLLATE "C" NOT NULL,
    position_title              TEXT             NOT NULL,
    okz_code_5                  TEXT COLLATE "C" NOT NULL, -- 5 знаков кода ОКЗ (обязателен для ЕФС-1 Подраздел 1.1)
    sout_hazard_class           TEXT COLLATE "C" NOT NULL DEFAULT 'CLASS_2_PERMISSIBLE'
        CHECK (sout_hazard_class IN ('CLASS_1_OPTIMAL', 'CLASS_2_PERMISSIBLE', 'CLASS_3_1', 'CLASS_3_2', 'CLASS_3_3', 'CLASS_3_4', 'CLASS_4_DANGEROUS')),
    fte_limit_bps               INTEGER          NOT NULL CHECK (fte_limit_bps > 0), -- 10000 = 1.00 ставки
    base_salary_minor           BIGINT           NOT NULL CHECK (base_salary_minor >= 0),
    is_active                   BOOLEAN          NOT NULL DEFAULT TRUE,
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, direction_id) REFERENCES ref_direction (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 3. Договор / Правоотношение сотрудника (ТД, совместительство, ГПХ, НПД, ЕИО без ТД)
-- =============================================================================
CREATE TABLE hr_employment (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    person_id                   TEXT COLLATE "C" NOT NULL,
    staffing_slot_id            TEXT COLLATE "C",
    direction_id                TEXT COLLATE "C" NOT NULL,
    employment_kind             TEXT COLLATE "C" NOT NULL
        CHECK (employment_kind IN ('PRIMARY_TD', 'INTERNAL_CONCURRENT', 'EXTERNAL_CONCURRENT', 'GPH_SERVICE', 'NPD_SELF_EMPLOYED', 'EIO_NO_CONTRACT')),
    fte_fraction_bps            INTEGER          NOT NULL DEFAULT 10000 CHECK (fte_fraction_bps BETWEEN 0 AND 10000),
    rk_statutory_bps            INTEGER          NOT NULL DEFAULT 10000, -- 10000 = 1.0 (для выделения кода 2006 п.6.2 ст.210 НК!)
    sn_statutory_bps            INTEGER          NOT NULL DEFAULT 0,
    is_executive_secret         BOOLEAN          NOT NULL DEFAULT FALSE, -- Форсирует k>=3 анонимизацию и укрупнение на счёт 26 (ADR-051)!
    hired_on                    TEXT COLLATE "C" NOT NULL,
    terminated_on               TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, person_id)        REFERENCES hr_person        (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, staffing_slot_id) REFERENCES hr_staffing_slot (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, direction_id)     REFERENCES ref_direction    (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 4. Очередь кадровых сведений СФР ЕФС-1 Подраздел 1.1 (дедлайн следующий р.д. vs 25-е число)
-- =============================================================================
CREATE TABLE hr_efs1_outbox (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    employment_id               TEXT COLLATE "C" NOT NULL,
    event_code                  TEXT COLLATE "C" NOT NULL
        CHECK (event_code IN ('HIRE', 'TERMINATION', 'TRANSFER', 'SUSPEND', 'RESUME', 'GPH_START', 'GPH_END', 'ETK_CHOICE')), -- Коды ДИСТ/НДОМ отменены с 2026 г.!
    gph_trauma_insured          BOOLEAN          NOT NULL DEFAULT FALSE,
    event_date                  TEXT COLLATE "C" NOT NULL,
    statutory_deadline_ts       BIGINT           NOT NULL, -- По ref_production_calendar из .atcp
    status                      TEXT COLLATE "C" NOT NULL CHECK (status IN ('QUEUED', 'SIGNED_SENT', 'ACCEPTED_SFR', 'REJECTED')),
    xml_vaulter_ref             TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, employment_id) REFERENCES hr_employment (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 5. Двухключевой кадровый сейф hr_pii_vault (DEK_OP 152-ФЗ vs DEK_ARCH 50/75 лет 125-ФЗ)
-- =============================================================================
CREATE TABLE hr_pii_vault (
    id                              TEXT COLLATE "C" NOT NULL,
    org_id                          TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    subject_id                      TEXT COLLATE "C" NOT NULL,
    snils_hmac_sha256_hex           TEXT COLLATE "C" NOT NULL, -- Слепой индекс для СЭДО СФР и детектора совместительства
    operational_pii_ciphertext      BYTEA,                     -- Телефон, карта 40817..., личный email (стирается DEK_OP по 152-ФЗ!)
    statutory_archive_ciphertext    BYTEA            NOT NULL, -- ФИО, СНИЛС, ТД (запечатывается на 50/75 лет по ст. 22.1 125-ФЗ!)
    archive_lock_state              TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE_HR'
        CHECK (archive_lock_state IN ('ACTIVE_HR', 'ARCHIVED_LOCKED_125FZ_50Y', 'ARCHIVED_LOCKED_125FZ_75Y')),
    updated_at                      BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, snils_hmac_sha256_hex),
    FOREIGN KEY (org_id, subject_id) REFERENCES pii_vault_subject (org_id, id) ON DELETE RESTRICT
);
-- Каждое чтение hr_pii_vault обязано синхронно писать строку в authz_read_audit ДО возврата данных (AuditReadObligation).

-- =============================================================================
-- 6. Единый двумерный регистр расчёта ЗП (0 миграций DDL M1 Lite -> Phase 11 ZUP, ст. 137 ТК)
-- =============================================================================
CREATE TABLE pay_calc_register (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    person_id                   TEXT COLLATE "C" NOT NULL,
    employment_id               TEXT COLLATE "C" NOT NULL,
    in_period_month             TEXT COLLATE "C" NOT NULL, -- 'YYYY-MM' (период регистрации: закрытые периоды неизменяемы!)
    for_period_month            TEXT COLLATE "C" NOT NULL, -- 'YYYY-MM' (фактический период действия начисления)
    for_start_date              TEXT COLLATE "C" NOT NULL,
    for_end_date                TEXT COLLATE "C" NOT NULL,
    component_code              TEXT COLLATE "C" NOT NULL, -- 'OKLAD', 'VACATION_MAIN', 'VACATION_RKSN_2006', 'ELN_3DAYS_EMP', ...
    pit_income_code             TEXT COLLATE "C" NOT NULL, -- '2000', '2012', '2300', выделенная доля РК/СН '2006'!
    pit_base_group              TEXT COLLATE "C" NOT NULL
        CHECK (pit_base_group IN ('RES_MAIN_5STEP', 'RES_RKSN_2STEP', 'RES_DIV_2STEP', 'NONRES_PRIV_5STEP', 'NONRES_30', 'EXEMPT')),
    is_retro_delta              BOOLEAN          NOT NULL DEFAULT FALSE,
    displaces_entry_id          TEXT COLLATE "C",          -- Вытесняемая запись прошлого периода (больничный поверх оклада)
    worked_days_milli           BIGINT           NOT NULL DEFAULT 0,
    amount_minor                BIGINT           NOT NULL, -- При отрицательной ретро-дельте без согласия уходит на 70.retro_advance (ст.137 ТК)!
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, person_id)          REFERENCES hr_person         (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, employment_id)      REFERENCES hr_employment     (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, displaces_entry_id) REFERENCES pay_calc_register (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX pay_calc_person_periods_idx
    ON pay_calc_register (org_id, person_id, in_period_month, for_period_month);

-- =============================================================================
-- 7. Строго кассовый регистр НДФЛ 2026+ (5 ступеней 13-22% + РК/СН 13-15% + окна 25/28, 3/5, 34/13)
-- =============================================================================
CREATE TABLE pay_ndfl_ledger (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    person_id                   TEXT COLLATE "C" NOT NULL,
    payout_date                 TEXT COLLATE "C" NOT NULL, -- Единственная дата дохода по оплате труда (п. 1 ст. 223 НК, 0 пересортицы!)
    pit_base_group              TEXT COLLATE "C" NOT NULL,
    kbk_20                      TEXT COLLATE "C" NOT NULL, -- '18210102010011000110' (13%), '...02080' (15%).. '...02170' (22%), '...02210/02230' (РК/СН)
    kpp                         TEXT COLLATE "C" NOT NULL,
    oktmo                       TEXT COLLATE "C" NOT NULL,
    ens_window_code             TEXT COLLATE "C" NOT NULL, -- '21/01..03', '21/11..13', особое декабрьское окно '34/13' (23.12-31.12)!
    gross_paid_minor            BIGINT           NOT NULL,
    deduction_applied_minor     BIGINT           NOT NULL DEFAULT 0 CHECK (deduction_applied_minor >= 0),
    calculated_tax_minor        BIGINT           NOT NULL, -- Кратен 100 коп. (п. 6 ст. 52 НК РФ, самостабилизация YTD)
    withheld_tax_minor          BIGINT           NOT NULL, -- Для натдоходов ограничен <= 50% денежной выплаты (п. 4 ст. 226 НК)!
    source_entry_id             TEXT COLLATE "C" NOT NULL,
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, person_id)       REFERENCES hr_person         (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, source_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 8. Исполнительные листы и водопад удержаний ФССП (ст. 99/101/111 229-ФЗ, Поле 20 и //ВЗС//)
-- =============================================================================
CREATE TABLE pay_garnishment_order (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    person_id                   TEXT COLLATE "C" NOT NULL,
    writ_number                 TEXT COLLATE "C" NOT NULL,
    priority_queue              INTEGER          NOT NULL CHECK (priority_queue BETWEEN 1 AND 4), -- Очередь 1: <=70% БЕЗ сохранения ПМ!
    preserve_subsistence_pm     BOOLEAN          NOT NULL DEFAULT FALSE, -- Применяется ТОЛЬКО к очередям 2..4 (ч. 3.1 ст. 99 229-ФЗ)!
    share_bps                   INTEGER          CHECK (share_bps IS NULL OR share_bps BETWEEN 1 AND 7000),
    fixed_pm_multiple_nano      BIGINT,                    -- Твёрдая сумма кратно ПМ с автоиндексацией ст. 117 СК РФ
    remaining_debt_minor        BIGINT           CHECK (remaining_debt_minor IS NULL OR remaining_debt_minor >= 0),
    recipient_party_id          TEXT COLLATE "C" NOT NULL,
    status                      TEXT COLLATE "C" NOT NULL CHECK (status IN ('ACTIVE', 'COMPLETED', 'REVOKED')),
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, person_id)          REFERENCES hr_person   (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, recipient_party_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT,
    -- Запрет применения защиты прожиточного минимума к алиментам и вреду здоровью 1-й очереди:
    CHECK (priority_queue > 1 OR NOT preserve_subsistence_pm)
);
```

---

## 6. Строительство (`conf-construction`, `ADR-068`) и Консолидация Холдинга (`conf-holding-vgo`, `ADR-016`)

```sql
-- =============================================================================
-- 1. Долгосрочный строительный подряд по ПБУ 2/2008 (счёт 46.02 + ОНО/ОНА 25%)
-- =============================================================================
CREATE TABLE cns_contract_pbu2 (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    contract_id                 TEXT COLLATE "C" NOT NULL,
    contractor_role             TEXT COLLATE "C" NOT NULL
        CHECK (contractor_role IN ('GEN_CONTRACTOR', 'SUBCONTRACTOR', 'DEVELOPER_0803')),
    progress_method             TEXT COLLATE "C" NOT NULL DEFAULT 'COST_TO_COST_2001',
    total_contract_rev_net_minor BIGINT          NOT NULL CHECK (total_contract_rev_net_minor > 0),
    total_budget_cost_minor     BIGINT           NOT NULL CHECK (total_budget_cost_minor > 0),
    unbilled_accrued_4602_minor BIGINT           NOT NULL DEFAULT 0 CHECK (unbilled_accrued_4602_minor >= 0),
    deferred_vat_76n_minor      BIGINT           NOT NULL DEFAULT 0 CHECK (deferred_vat_76n_minor >= 0),
    retainage_rate_bps          INTEGER          NOT NULL DEFAULT 0 CHECK (retainage_rate_bps BETWEEN 0 AND 3000),
    gen_service_fee_bps         INTEGER          NOT NULL DEFAULT 0, -- Услуги генподряда проводятся встречным УПД без сальдирования!
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, contract_id),
    FOREIGN KEY (org_id, contract_id) REFERENCES cat_contract (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 2. Акт КС-2 и Справка КС-3 по методике Минстроя 421/пр (НДС 22% со 100% КС-2!)
-- =============================================================================
CREATE TABLE cns_ks2_act (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    pbu2_contract_id            TEXT COLLATE "C" NOT NULL,
    act_number                  TEXT COLLATE "C" NOT NULL,
    signed_on                   TEXT COLLATE "C" NOT NULL,
    works_net_minor             BIGINT           NOT NULL CHECK (works_net_minor > 0),
    vat_22_full_minor           BIGINT           NOT NULL CHECK (vat_22_full_minor >= 0), -- Строго со 100% КС-2 (не уменьшается на ГУ)!
    works_gross_minor           BIGINT           NOT NULL CHECK (works_net_minor + vat_22_full_minor = works_gross_minor),
    settled_from_4602_minor     BIGINT           NOT NULL DEFAULT 0 CHECK (settled_from_4602_minor >= 0),
    withheld_retainage_minor    BIGINT           NOT NULL DEFAULT 0 CHECK (withheld_retainage_minor >= 0),
    payable_ks3_minor           BIGINT           NOT NULL CHECK (payable_ks3_minor = works_gross_minor - withheld_retainage_minor),
    journal_entry_id            TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, pbu2_contract_id) REFERENCES cns_contract_pbu2 (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, journal_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 3. Гарантийные удержания на субсчетах 62.ГУ и 60.ГУ (ADR-068)
-- =============================================================================
CREATE TABLE cns_retentions (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    ks2_act_id                  TEXT COLLATE "C" NOT NULL,
    subaccount_code             TEXT COLLATE "C" NOT NULL CHECK (subaccount_code IN ('62.ГУ', '60.ГУ')),
    retained_amount_minor       BIGINT           NOT NULL CHECK (retained_amount_minor > 0),
    open_retained_minor         BIGINT           NOT NULL CHECK (open_retained_minor >= 0 AND open_retained_minor <= retained_amount_minor),
    retainage_release_date      TEXT COLLATE "C" NOT NULL, -- Дата окончания гарантийного срока 12-36 мес.
    status                      TEXT COLLATE "C" NOT NULL CHECK (status IN ('HELD_WARRANTY', 'RELEASED_TO_AR_AP', 'OFFSET_DEFECT_CLAIM')),
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, ks2_act_id) REFERENCES cns_ks2_act (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 4. Давальческое сырьё по накладной М-15 (забаланс 003 у подрядчика vs 10.07 у заказчика)
-- =============================================================================
CREATE TABLE cns_davalsky_m15 (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    pbu2_contract_id            TEXT COLLATE "C" NOT NULL,
    accounting_side             TEXT COLLATE "C" NOT NULL
        CHECK (accounting_side IN ('CONTRACTOR_OFFBALANCE_003', 'CUSTOMER_TOLLING_1007')), -- 0 выручки и 0 НДС при передаче!
    m15_number                  TEXT COLLATE "C" NOT NULL,
    transfer_date               TEXT COLLATE "C" NOT NULL,
    item_variant_id             TEXT COLLATE "C" NOT NULL,
    transferred_qty_micro       BIGINT           NOT NULL CHECK (transferred_qty_micro > 0),
    consumed_in_ks2_qty_micro   BIGINT           NOT NULL DEFAULT 0 CHECK (consumed_in_ks2_qty_micro >= 0 AND consumed_in_ks2_qty_micro <= transferred_qty_micro),
    collateral_value_minor      BIGINT           NOT NULL CHECK (collateral_value_minor >= 0),
    journal_entry_id            TEXT COLLATE "C" NOT NULL,
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, pbu2_contract_id) REFERENCES cns_contract_pbu2 (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, journal_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 5. Матрица непрерывной сверки ВГО Холдинга ICMR (grp_intercompany_pair, ADR-016)
-- =============================================================================
CREATE TABLE grp_intercompany_pair (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT, -- Virtual Elimination_Entity!
    posting_period              TEXT COLLATE "C" NOT NULL,
    seller_org_id               TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    buyer_org_id                TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    vgo_class                   TEXT COLLATE "C" NOT NULL
        CHECK (vgo_class IN (
            'CLASS1_REV_ASYMMETRIC_VAT', 'CLASS2_INVENTORY_URP_FIFO',
            'CLASS3_LOANS_INTEREST', 'CLASS4_LEASE_FSBU25_UNWIND', 'CLASS5_FX_CTA_DIV_NCI'
        )),
    seller_gross_minor          BIGINT           NOT NULL,
    seller_vat_minor            BIGINT           NOT NULL DEFAULT 0,
    buyer_recorded_minor        BIGINT           NOT NULL DEFAULT 0,
    match_status                TEXT COLLATE "C" NOT NULL
        CHECK (match_status IN ('MATCHED_EXACT', 'MATCHED_ASYMMETRIC_VAT_OSNO_USN', 'TIMING_CASH_TRANSIT_57', 'TIMING_GOODS_TRANSIT_45', 'UNRESOLVED_DIFF')),
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    CHECK (seller_org_id <> buyer_org_id)
);

-- =============================================================================
-- 6. Элиминационные поправки 5 классов ВГО строго в книге MGMT_ELIM (INV-CONSOL-RSBU-IMMUTABLE!)
-- =============================================================================
CREATE TABLE grp_vgo_elimination (
    id                          TEXT COLLATE "C" PRIMARY KEY,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT, -- Строго org_kind = 'VIRTUAL_ELIMINATION'
    ic_pair_id                  TEXT COLLATE "C" NOT NULL,
    posting_period              TEXT COLLATE "C" NOT NULL,
    book_code                   TEXT COLLATE "C" NOT NULL DEFAULT 'MGMT_ELIM' CHECK (book_code = 'MGMT_ELIM'),
    eliminated_revenue_minor    BIGINT           NOT NULL DEFAULT 0,
    irrecoverable_vat_9102_minor BIGINT          NOT NULL DEFAULT 0, -- Налоговые потери группы на НДС 22% при продаже ОСНО -> УСН!
    inventory_urp_41_45_minor   BIGINT           NOT NULL DEFAULT 0, -- Очистка НПЗ по партиям FIFO до чистой внешней себестоимости C_ext
    eliminated_entry_id         TEXT COLLATE "C" NOT NULL,
    auto_reverse_next_day_id    TEXT COLLATE "C",          -- Автореверс транзитных поправок 57.VGO_CIT / 45.VGO_GIT на T_close + 1 день
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, ic_pair_id)          REFERENCES grp_intercompany_pair (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, eliminated_entry_id) REFERENCES fin_journal_entry     (org_id, id) ON DELETE RESTRICT
);
```
