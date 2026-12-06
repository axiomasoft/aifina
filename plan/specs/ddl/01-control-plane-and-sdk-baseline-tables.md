# DDL 01: Схема Control Plane (`aifina_cp`) и полная карта baseline-таблиц единого Rust ERP SDK (`crates/aifina-*`)

> **Ось спецификации:** [S01 — Матрица паритета схем БД и RLS](../S01-database-schema-parity-and-rls-matrix.md) · [**Оверрайд 2.0**](../../00-ARCHITECTURE-OVERRIDE.md) · [**Rust ERP SDK & Pins `v2/01`**](../v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [**Universal Tax Engine `v2/02`**](../v2/02-universal-tax-engine-and-packs.md)
> **Нормативные источники:** [DECISIONS.md](../../DECISIONS.md), [Кластер 01 (`ADR-001..008`)](../../decisions/01-platform-stack-rust-and-3-contours.md), [Кластер 02 (`ADR-009..015`)](../../decisions/02-tenancy-access-licensing-and-whitelabel.md), [Кластер 03 (`ADR-017..024`)](../../decisions/03-metadata-ledger-and-zero-reposting.md), [Кластер 04 (`ADR-025..030`)](../../decisions/04-tax-fsbu-regcloud-and-ens.md), [Кластер 09 (`ADR-058..062`)](../../decisions/09-studio-sdk-agentools-and-ai.md).

---

## 1. Физическая схема `aifina_cp` (Cloud SaaS Control Plane, PostgreSQL 19.0, `crates/aifina-store-pg` на `sqlx 0.9`)

Кластер `aifina_cp` развёрнут на выделенной HA-паре PostgreSQL 19.0 и физически отделён как от подов Data Plane (`aifina_pod_0001..N` / `aifina_acc_<hex>`), так и от кластера `FlexCRM` (`0` кросс-базовых SQL-запросов, `ADR-009`). В контурах **Local Server On-Prem** и **Standalone Desktop & Mobile** (`crates/aifina-store-sqlite`: `rusqlite` + `sqlite3mc 2.7.1`, SQLite `>= 3.54`, резерв `sqlcipher-src v421`) схема `aifina_cp` не разворачивается: её функции исполняют локальные таблицы `lic_state`, `sys_runtime_lineage` + анкер `seal.jcs` в сейфе ОС (`ADR-014`, `ADR-015`). Все внутренние идентификаторы — **Префиксные ULID** (`ten_`, `org_`, `usr_`, `cmd_`, `30–31` симв., `^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$`, `TEXT COLLATE "C"`).

```mermaid
erDiagram
    cp_partner_firm ||--o{ cp_partner_staff : "employs (staff_epoch <1s revoke)"
    cp_partner_staff ||--o{ cp_partner_pool_assignment : "conveyor pools (assignment_epoch)"
    cp_partner_firm ||--o{ cp_partner_client_grant : "services (engagement_epoch handover)"
    cp_partner_firm ||--o{ cp_partner_client_radar : "aggregates 500 orgs (<80ms p95)"
    cp_tenant_account ||--|| cp_account_entitlement : "tracks .axlic seq & paid_through_period"
    cp_tenant_account ||--o{ cp_tenant_placement : "owns L2 orgs (placement_epoch)"
    cp_pod_catalog ||--o{ cp_tenant_placement : "hosts"
    cp_tenant_placement ||--o{ cp_mode_migration_job : "evacuates (WAL LSN + XOR digest <=4s)"
    cp_tenant_placement ||--|| cp_runtime_authority_ledger : "fences PITR & doc HWM"
```

### 1.1 DDL всех 11 таблиц схемы `aifina_cp` и монотонные триггеры эпох (`OPUS-Z7-01..18`)

```sql
CREATE SCHEMA IF NOT EXISTS aifina_cp AUTHORIZATION aifina_cp_owner;
GRANT USAGE ON SCHEMA aifina_cp TO aifina_cp_runtime;

-- =============================================================================
-- 1. L1 Client Account / Holding (граница владения бизнеса, квот и консолидации)
-- =============================================================================
CREATE TABLE aifina_cp.cp_tenant_account (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'), -- Prefixed ULID (ten_01J...)
    owner_identity_id           TEXT COLLATE "C" NOT NULL,    -- Неотчуждаемый субъект H1 собственника (INV-PARTNER-HANDOVER)
    external_flex_account_uuid  TEXT COLLATE "C" UNIQUE,      -- Связка с FlexCRM Global Identity (ADR-067)
    display_name                TEXT             NOT NULL,
    tier_plan                   TEXT COLLATE "C" NOT NULL
        CHECK (tier_plan IN ('START', 'STANDARD', 'PRO', 'HOLDING', 'ENTERPRISE')),
    holding_affinity_hex        TEXT COLLATE "C",             -- Ключ колокации всех ЮЛ холдинга в одной БД aifina_acc_<hex>
    created_at                  TIMESTAMPTZ      NOT NULL DEFAULT now(),
    updated_at                  TIMESTAMPTZ      NOT NULL DEFAULT now()
);

-- =============================================================================
-- 2. Каталог подов PG 19 (Shared Pods 2.5k-4k орг. и Dedicated DBs)
-- =============================================================================
CREATE TABLE aifina_cp.cp_pod_catalog (
    pod_id                      TEXT COLLATE "C" PRIMARY KEY, -- e.g. 'aifina_pod_0001' | 'aifina_acc_9f2a...'
    tier_kind                   TEXT COLLATE "C" NOT NULL
        CHECK (tier_kind IN ('SHARED_POD', 'DEDICATED_DB')),
    region_code                 TEXT COLLATE "C" NOT NULL DEFAULT 'ru-msk',
    odyssey_rw_endpoint         TEXT COLLATE "C" NOT NULL,
    odyssey_ro_endpoint         TEXT COLLATE "C" NOT NULL,
    direct_pg_migrator_dsn_ref  TEXT COLLATE "C" NOT NULL,    -- Vault SecretRef для прямого порта :5432
    capacity_max_orgs           INTEGER          NOT NULL CHECK (capacity_max_orgs > 0),
    active_orgs_count           INTEGER          NOT NULL DEFAULT 0 CHECK (active_orgs_count >= 0),
    approx_journal_lines        BIGINT           NOT NULL DEFAULT 0 CHECK (approx_journal_lines >= 0),
    status                      TEXT COLLATE "C" NOT NULL
        CHECK (status IN ('ONLINE_ACCEPTING', 'ONLINE_DRAINING', 'MAINTENANCE', 'DECOMMISSIONED')),
    created_at                  TIMESTAMPTZ      NOT NULL DEFAULT now(),
    updated_at                  TIMESTAMPTZ      NOT NULL DEFAULT now()
);

-- =============================================================================
-- 3. Маршрутизация и фенсинг организаций L2 (cp_tenant_placement + алиас cp_org_placement, OPUS-Z7-01..03, 17)
-- Единственная точка линеаризации переезда: CAS по placement_epoch через SECURITY DEFINER cp_cas_placement()!
-- =============================================================================
CREATE TABLE aifina_cp.cp_tenant_placement (
    org_id                      TEXT COLLATE "C" PRIMARY KEY CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'), -- Равен core_organization.id (org_01J...)
    tenant_account_id           TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_tenant_account (id) ON DELETE RESTRICT,
    pod_id                      TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_pod_catalog (pod_id) ON DELETE RESTRICT,
    db_name                     TEXT COLLATE "C" NOT NULL,
    affinity_bucket             INTEGER          NOT NULL DEFAULT 0 CHECK (affinity_bucket BETWEEN 0 AND 1023),
    quota_rank                  INTEGER          NOT NULL DEFAULT 100 CHECK (quota_rank >= 1), -- Детерминированный выбор при даунгрейде maxActiveOrgs (OPUS-Z7-17)
    placement_epoch             BIGINT           NOT NULL DEFAULT 1 CHECK (placement_epoch >= 1),
    freeze_state                TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE'
        CHECK (freeze_state IN ('ACTIVE', 'MIGRATING_FENCED', 'EVACUATED', 'ARCHIVED')),
    approx_fin_lines            BIGINT           NOT NULL DEFAULT 0,
    approx_storage_bytes        BIGINT           NOT NULL DEFAULT 0,
    updated_at                  TIMESTAMPTZ      NOT NULL DEFAULT now()
);
CREATE INDEX cp_tenant_placement_acct_idx ON aifina_cp.cp_tenant_placement (tenant_account_id, quota_rank, org_id);
CREATE INDEX cp_tenant_placement_pod_idx  ON aifina_cp.cp_tenant_placement (pod_id, freeze_state);

-- Представление совместимости cp_org_placement:
CREATE OR REPLACE VIEW aifina_cp.cp_org_placement AS
SELECT org_id, tenant_account_id, pod_id, db_name, affinity_bucket, quota_rank,
       placement_epoch, freeze_state AS placement_state, approx_fin_lines, approx_storage_bytes, updated_at
FROM aifina_cp.cp_tenant_placement;

-- =============================================================================
-- 4. Журнал онлайн-эвакуации тенантов (Online ModeMigration <= 4 с: WAL LSN + XOR digest, OPUS-Z7-01..03)
-- =============================================================================
CREATE TABLE aifina_cp.cp_mode_migration_job (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_tenant_placement (org_id) ON DELETE RESTRICT,
    migration_kind              TEXT COLLATE "C" NOT NULL
        CHECK (migration_kind IN (
            'SHARED_TO_DEDICATED', 'DEDICATED_TO_SHARED',
            'CLOUD_TO_ONPREM', 'ONPREM_TO_CLOUD', 'STANDALONE_TO_CLOUD'
        )),
    source_pod_id               TEXT COLLATE "C" REFERENCES aifina_cp.cp_pod_catalog (pod_id),
    target_pod_id               TEXT COLLATE "C" REFERENCES aifina_cp.cp_pod_catalog (pod_id),
    source_epoch                BIGINT           NOT NULL,
    target_epoch                BIGINT           NOT NULL CHECK (target_epoch = source_epoch + 1),
    snapshot_digest             TEXT COLLATE "C",             -- Инкрементальный XOR-коммутативный SHA-256 (O(1) сверка в окне <=4 с!)
    cutoff_wal_lsn              TEXT COLLATE "C",             -- pg_current_wal_insert_lsn() под эксклюзивным pg_advisory_xact_lock('org:'||org_id)
    cutoff_cdc_seq              BIGINT,
    ledger_dr_cr_verified       BOOLEAN          NOT NULL DEFAULT FALSE,
    state                       TEXT COLLATE "C" NOT NULL
        CHECK (state IN ('SEEDING', 'CDC_CATCHUP', 'WRITE_FENCED_CUTOVER', 'SUCCEEDED', 'ABORTED_ROLLED_BACK')),
    fence_duration_ms           INTEGER          CHECK (fence_duration_ms IS NULL OR fence_duration_ms >= 0),
    started_at                  TIMESTAMPTZ      NOT NULL DEFAULT now(),
    completed_at                TIMESTAMPTZ,
    error_detail                TEXT
);
-- Исключает запуск двух конкурирующих оркестраторов на одну организацию (OPUS-Z7-03):
CREATE UNIQUE INDEX cp_mode_migration_one_active_uq
    ON aifina_cp.cp_mode_migration_job (org_id)
    WHERE state IN ('SEEDING', 'CDC_CATCHUP', 'WRITE_FENCED_CUTOVER');
CREATE INDEX cp_mode_migration_org_idx ON aifina_cp.cp_mode_migration_job (org_id, started_at DESC);

-- =============================================================================
-- 5. L0 Partner Firm (Бухгалтерский аутсорсер / White-Label партнёр, ADR-011)
-- =============================================================================
CREATE TABLE aifina_cp.cp_partner_firm (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    owner_identity_id           TEXT COLLATE "C" NOT NULL,
    slug                        TEXT COLLATE "C" NOT NULL UNIQUE,
    brand_name                  TEXT             NOT NULL,
    custom_domain               TEXT COLLATE "C" UNIQUE,
    dtcg_brand_tokens_jcs       TEXT COLLATE "C" NOT NULL DEFAULT '{}', -- Проверенные WCAG AA oklch токены
    wholesale_tariffler_sub_id  TEXT COLLATE "C",
    affinity_bucket             INTEGER          NOT NULL CHECK (affinity_bucket BETWEEN 0 AND 1023),
    staff_epoch                 BIGINT           NOT NULL DEFAULT 1 CHECK (staff_epoch >= 1), -- Атомарный staff_epoch + 1 (< 1s глобальный отзыв)
    status                      TEXT COLLATE "C" NOT NULL
        CHECK (status IN ('ACTIVE', 'SUSPENDED', 'TERMINATED')),
    created_at                  TIMESTAMPTZ      NOT NULL DEFAULT now(),
    updated_at                  TIMESTAMPTZ      NOT NULL DEFAULT now()
);

-- =============================================================================
-- 5a. Штатные сотрудники L0 и пуловые назначения с assignment_epoch (OPUS-Z5-20, OPUS-Z7-08)
-- =============================================================================
CREATE TABLE aifina_cp.cp_partner_staff (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    partner_firm_id             TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_partner_firm (id) ON DELETE CASCADE,
    identity_id                 TEXT COLLATE "C" NOT NULL,
    conveyor_role               TEXT COLLATE "C" NOT NULL
        CHECK (conveyor_role IN ('PRIMARY_OPERATOR', 'PAYROLL_SPECIALIST', 'TAX_REVIEWER', 'LEAD_ACCOUNTANT')),
    assignment_epoch            BIGINT           NOT NULL DEFAULT 1 CHECK (assignment_epoch >= 1), -- Инкрементируется при переводе между пулами без увольнения!
    status                      TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE'
        CHECK (status IN ('ACTIVE', 'SUSPENDED', 'TERMINATED')),
    revoked_at                  TIMESTAMPTZ,
    created_at                  TIMESTAMPTZ      NOT NULL DEFAULT now(),
    UNIQUE (partner_firm_id, identity_id)
);
CREATE INDEX cp_partner_staff_active_idx
    ON aifina_cp.cp_partner_staff (partner_firm_id, status, identity_id);

CREATE TABLE aifina_cp.cp_partner_pool_assignment (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    partner_firm_id             TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_partner_firm (id) ON DELETE CASCADE,
    staff_id                    TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_partner_staff (id) ON DELETE CASCADE,
    pool_code                   TEXT COLLATE "C" NOT NULL, -- Пул клиентских баз (1..500 org_id) без дублирования в authz_user_role
    client_org_id               TEXT COLLATE "C"
        REFERENCES aifina_cp.cp_tenant_placement (org_id) ON DELETE CASCADE,
    conveyor_role               TEXT COLLATE "C" NOT NULL
        CHECK (conveyor_role IN ('PRIMARY_OPERATOR', 'PAYROLL_SPECIALIST', 'TAX_REVIEWER', 'LEAD_ACCOUNTANT')),
    assignment_epoch            BIGINT           NOT NULL DEFAULT 1 CHECK (assignment_epoch >= 1),
    engagement_epoch            BIGINT           NOT NULL DEFAULT 1 CHECK (engagement_epoch >= 1), -- Связка с cp_partner_client_grant для погашения прав при Handover
    is_active                   BOOLEAN          NOT NULL DEFAULT TRUE,
    created_at                  TIMESTAMPTZ      NOT NULL DEFAULT now()
);
CREATE INDEX cp_partner_pool_staff_org_idx
    ON aifina_cp.cp_partner_pool_assignment (partner_firm_id, staff_id, is_active, client_org_id);

-- =============================================================================
-- 6. Контракт обслуживания L0 -> L1/L2, МЧД и 1-клик Client Handover (engagement_epoch, OPUS-Z5-22)
-- =============================================================================
CREATE TABLE aifina_cp.cp_partner_client_grant (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    partner_firm_id             TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_partner_firm (id) ON DELETE RESTRICT,
    tenant_account_id           TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_tenant_account (id) ON DELETE RESTRICT,
    org_id                      TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_tenant_placement (org_id) ON DELETE RESTRICT,
    workspace_mode              TEXT COLLATE "C" NOT NULL
        CHECK (workspace_mode IN ('COLLABORATIVE', 'DIRECTOR_READONLY', 'OUTSOURCER_ONLY')),
    funding_mode                TEXT COLLATE "C" NOT NULL
        CHECK (funding_mode IN ('direct', 'self_pay')),
    mchd_registry_guid          TEXT COLLATE "C",             -- При Handover создаёт задачу MCHD_REVOKE_PENDING у владельца!
    conveyor_pools_json         JSONB            NOT NULL DEFAULT '{}'::jsonb,
    engagement_epoch            BIGINT           NOT NULL DEFAULT 1 CHECK (engagement_epoch >= 1), -- Инкремент при Handover мгновенно гасит agt_autonomy_grants и токены TX2!
    staff_epoch_snapshot        BIGINT           NOT NULL DEFAULT 1,
    status                      TEXT COLLATE "C" NOT NULL
        CHECK (status IN ('ACTIVE', 'TERMINATED_BY_CLIENT_HANDOVER', 'TERMINATED_BY_PARTNER')),
    handover_grace_until        TIMESTAMPTZ,                  -- +14 дней GRACE при одностороннем разрыве клиентом
    created_at                  TIMESTAMPTZ      NOT NULL DEFAULT now(),
    terminated_at               TIMESTAMPTZ
);
CREATE UNIQUE INDEX cp_partner_grant_active_org_uq
    ON aifina_cp.cp_partner_client_grant (org_id)
    WHERE (status = 'ACTIVE');
CREATE INDEX cp_partner_grant_firm_idx
    ON aifina_cp.cp_partner_client_grant (partner_firm_id, status, org_id);

-- =============================================================================
-- 7. Межбазовая Read-проекция «Радар 500 клиентов» (SLA p95 < 80 мс, 0 сырых ПДн)
-- =============================================================================
CREATE TABLE aifina_cp.cp_partner_client_radar (
    partner_firm_id             TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_partner_firm (id) ON DELETE CASCADE,
    org_id                      TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_tenant_placement (org_id) ON DELETE CASCADE,
    org_display_name            TEXT             NOT NULL,
    tax_regime_code             TEXT COLLATE "C" NOT NULL,
    is_archived                 BOOLEAN          NOT NULL DEFAULT FALSE,
    urgency_score               INTEGER          NOT NULL DEFAULT 0,
    source_hlc                  TEXT COLLATE "C" NOT NULL,
    bank_statement_lag_days     INTEGER          NOT NULL DEFAULT 0,
    ens_free_saldo_minor        BIGINT           NOT NULL DEFAULT 0,
    unposted_edo_ocr_count      INTEGER          NOT NULL DEFAULT 0,
    payroll_next_ens_due_on     TEXT COLLATE "C",
    fns_demand_min_workdays     INTEGER,
    usn_20m_threshold_bps       INTEGER          NOT NULL DEFAULT 0,
    preclose_light              TEXT COLLATE "C" NOT NULL DEFAULT 'GREEN'
        CHECK (preclose_light IN ('GREEN', 'YELLOW', 'RED')),
    mtd_uho_count               INTEGER          NOT NULL DEFAULT 0,
    updated_at                  TIMESTAMPTZ      NOT NULL DEFAULT now(),
    PRIMARY KEY (partner_firm_id, org_id)
);
CREATE INDEX cp_partner_radar_board_covering_idx
    ON aifina_cp.cp_partner_client_radar (partner_firm_id, is_archived, urgency_score DESC, org_id);

-- =============================================================================
-- 8. Внешний крипто-анкер RuntimeAuthority против PITR Split-Brain, фантомных подов и отката нумераторов (OPUS-Z7-04..06)
-- =============================================================================
CREATE TABLE aifina_cp.cp_runtime_authority_ledger (
    org_id                      TEXT COLLATE "C" PRIMARY KEY
        REFERENCES aifina_cp.cp_tenant_placement (org_id) ON DELETE RESTRICT,
    pod_id                      TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_pod_catalog (pod_id) ON DELETE RESTRICT,
    placement_epoch             BIGINT           NOT NULL DEFAULT 1 CHECK (placement_epoch >= 1), -- Блокирует выдачу токенов на PITR-восстановленном старом поде (OPUS-Z7-05)!
    active_writer_lineage_id    TEXT COLLATE "C" NOT NULL,
    previous_writer_lineage_id  TEXT COLLATE "C",
    expected_writer_epoch       BIGINT           NOT NULL DEFAULT 1 CHECK (expected_writer_epoch >= 1),
    effect_lease_epoch          BIGINT           NOT NULL DEFAULT 1 CHECK (effect_lease_epoch >= 1), -- Инкрементируется перед WRITE_FENCED_CUTOVER (OPUS-Z7-04)
    high_water_effect_seq       BIGINT           NOT NULL DEFAULT 0 CHECK (high_water_effect_seq >= 0),
    high_water_journal_seq      BIGINT           NOT NULL DEFAULT 0 CHECK (high_water_journal_seq >= 0),
    high_water_doc_number_jcs   TEXT COLLATE "C" NOT NULL DEFAULT '{}', -- Верхняя марка номеров УПД/СФ/ПП по (doc_type, fiscal_year) против дублей при DR (OPUS-Z7-06)!
    high_water_hlc              TEXT COLLATE "C" NOT NULL,
    fenced_pitr_quarantine      BOOLEAN          NOT NULL DEFAULT FALSE,
    last_dr_promoted_at         TIMESTAMPTZ,
    last_token_issued_at        TIMESTAMPTZ      NOT NULL DEFAULT now(),
    updated_at                  TIMESTAMPTZ      NOT NULL DEFAULT now()
);

-- =============================================================================
-- 9. Аккаунтный реестр лицензирования cp_account_entitlement (.axlic v1: paid_through_period + slot_paid_through_jcs, OPUS-Z7-14..18)
-- Уровень аккаунта L1 исключает обход envelopeSeq между организациями A и B!
-- =============================================================================
CREATE TABLE aifina_cp.cp_account_entitlement (
    tenant_account_id           TEXT COLLATE "C" PRIMARY KEY
        REFERENCES aifina_cp.cp_tenant_account (id) ON DELETE CASCADE,
    last_accepted_envelope_seq  BIGINT           NOT NULL DEFAULT 0 CHECK (last_accepted_envelope_seq >= 0), -- Монотонный анти-откат на уровне аккаунта (OPUS-Z7-16)
    payload_sha256              TEXT COLLATE "C" NOT NULL CHECK (payload_sha256 ~ '^[0-9a-f]{64}$'),
    envelope_jcs                TEXT COLLATE "C" NOT NULL,
    ed25519_signature_hex       TEXT COLLATE "C" NOT NULL,
    plane_a_state               TEXT COLLATE "C" NOT NULL
        CHECK (plane_a_state IN (
            'VALID', 'EXPIRING_WARN', 'GRACE', 'LEGACY_STATUTORY_COMPLETION',
            'READ_ONLY_EXPIRED', 'READ_ONLY_OVER_QUOTA', 'ENVELOPE_CONFLICT_QUARANTINE', 'TAMPER_FAIL_CLOSED'
        )),
    paid_through_period         TEXT COLLATE "C" CHECK (paid_through_period IS NULL OR paid_through_period ~ '^[0-9]{4}-(0[1-9]|1[0-2])$'), -- Разрешает закрытие/отчётность/УКД за оплаченные периоды <= paid_through_period (OPUS-Z7-14)!
    slot_paid_through_jcs       TEXT COLLATE "C" NOT NULL DEFAULT '{}' CHECK (slot_paid_through_jcs::jsonb IS NOT NULL), -- По-слотовый горизонт {"conf:trade_warehouse":"2026-03"}
    plane_b_updates_until       TEXT COLLATE "C",             -- YYYY-MM-DD (INV-REGC-9: установленные .atcp работают вечно)
    plane_c_active_slots_json   JSONB            NOT NULL DEFAULT '["app:accounting"]'::jsonb,
    tariffler_policy_epoch      BIGINT           NOT NULL DEFAULT 0 CHECK (tariffler_policy_epoch >= 0),
    max_active_orgs             INTEGER          NOT NULL DEFAULT 1 CHECK (max_active_orgs >= 1),
    max_concurrent_seats        INTEGER          NOT NULL DEFAULT 1 CHECK (max_concurrent_seats >= 1),
    monthly_ai_credits_minor    BIGINT           NOT NULL DEFAULT 0 CHECK (monthly_ai_credits_minor >= 0),
    grace_until                 TIMESTAMPTZ,
    verified_at                 TIMESTAMPTZ      NOT NULL DEFAULT now()
);

-- По-организационное представление совместимости cp_entitlement_cache:
CREATE OR REPLACE VIEW aifina_cp.cp_entitlement_cache AS
SELECT p.org_id, e.*
FROM aifina_cp.cp_tenant_placement p
JOIN aifina_cp.cp_account_entitlement e ON e.tenant_account_id = p.tenant_account_id;

-- Защита монотонности эпох в СУБД (OPUS-Z7-09): прямой UPDATE эпох отозван у aifina_cp_runtime,
-- переходы выполняются через SECURITY DEFINER функции cp_cas_placement / cp_bump_writer_epoch + триггер запрета отката!
GRANT SELECT, INSERT, UPDATE ON ALL TABLES IN SCHEMA aifina_cp TO aifina_cp_runtime;
REVOKE UPDATE (placement_epoch) ON aifina_cp.cp_tenant_placement FROM aifina_cp_runtime;
REVOKE UPDATE (staff_epoch)     ON aifina_cp.cp_partner_firm     FROM aifina_cp_runtime;
REVOKE UPDATE ON aifina_cp.cp_runtime_authority_ledger, aifina_cp.cp_account_entitlement FROM aifina_cp_runtime;
```

---

## 2. Полная карта переноса baseline-таблиц в единый Rust ERP SDK (`crates/aifina-*`, 0 runtime-зависимости от legacy Dart `erp-sdk`)

### 2.1 Архитектурная граница крейтов Rust ERP SDK (`v2/01 §1, §3` — Zero Dart Server, Zero Drift)

В соответствии с [`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md) и [`v2/01 §3`](../v2/01-rust-erp-sdk-structure-naming-and-pins.md) архивный набор Dart-пакетов `../packages/erp-sdk` **не подключается** в runtime AiFina 2.0 (0% Dart-сервера, 0 `Drift`/`drift_postgres`); его табличная модель перенесена начисто в единый Rust Cargo Workspace (`crates/aifina-rs`, Edition 2024, `rustc >= 1.99.1`) с Dual-DB хранилищами **`crates/aifina-store-pg` (`sqlx 0.9`)** и **`crates/aifina-store-sqlite` (`rusqlite` + `sqlite3mc 2.7.1`, SQLite `>= 3.54`)**:
1. **`crates/aifina-store-pg` + `crates/aifina-store-sqlite`** — владеют исполнением DDL/миграций, системными таблицами (`sys_*`, `org_setting`, `cmd_receipt`, `mode_migration_run`, `sync_*`, `imp_*`, `ext_*`, `ref_*`), Paired `FORCE RLS`, `TenantTx` (1-RTT 8-GUC + shared org lock) и `StorageSafetyGate` + 3 барьерами `sqlite3mc 2.7.1`.
2. **`crates/aifina-authz`** — владеет `12` таблицами `authz_*`, 8 персонами, PDP, Adaptive SoD, FLS и `Boundary-Free Payload Law`.
3. **`crates/aifina-org` + выделенный `crates/aifina-parties`** — владеют `core_*`, `ref_direction`, `ref_article`, `party_*` (`PartyId` `pty_...`) и 6-табличным `pii_vault_*` (выделение `aifina-parties` гарантирует строгую ацикличность DAG).
4. **`crates/aifina-ledger`** — владеет `fin_account`, `fin_account_version`, `fin_journal_entry`, `fin_journal_line`, `fin_entry_seal`, `fin_journal_corr_pair`, `fin_storno_ceiling`, `fin_posting_group`, `fin_period_close`, `fin_period_lock`.
5. **`crates/aifina-tax` + `packs/ru`** — legacy таблицы `#63..#72` (`tax_*`) заменены **10 универсальными таблицами `crates/aifina-tax`** ([`v2/02 §2`](../v2/02-universal-tax-engine-and-packs.md), `ddl/03 §0`: `0%` страновых колонок, рациональные `(rate_num, rate_den)`, обязательный `rounding_mode` **без `DEFAULT`**, `pack_sha256` и `rule_snapshot_hash`, Google CEL, `.atcp` v2 `regc_*`) + прикладными регистрами `packs/ru` (`ddl/03 §1`).
6. **`crates/aifina-stock` (`P10.1`)** — выделенный Core SDK крейт количественно-партионного склада (`inv_*`, `ddl/04 §4`), избавляющий `configs/construction` от зависимости от `configs/trade`.
7. **`crates/aifina-docs` + `crates/aifina-analytics` + `crates/aifina-studio` + `crates/aifina-licensing`** — владеют `doc_*`, `rpt_*` (PG 19 `ROLLUP/CUBE`, 0 `DuckDB` на M1), `cst_*` (`cst_record` + `cst_module_link`), `lic_state` и `plg_module_epoch`.
8. **AI / MCP L3 (`crates/aifina-api` `rmcp >= 3.12.1` + `crates/aifina-authz`):** устаревшие очереди `ai_pending_action*` удалены (`ADR-062`) и заменены таблицами `agt_*` (`ddl/04 §2`).

---

### 2.2 Реестр baseline-таблиц (`#01..#72`) и маппинг на Rust ERP SDK

> **Канон темпоральных колонок и Prefixed ULID (`v2/01 §2.2`, `OPUS-Z1-10..12`, `OPUS-Z3-18`):** все первичные и внешние ключи `id` / `*_id` используют **Префиксный ULID** (`30–31` симв., `^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$` в PG 19 `TEXT COLLATE "C"`, `length(id) BETWEEN 30 AND 31` в SQLite `STRICT`). Во всех темпоральных таблицах (`#21 party_identifier`, `#23 party_status`, `#24 party_registration`, `#29 ext_field_def`, `#55 fin_account_version`, `#56..#62 ref_*`, `F06..F09 rpt_*`) присутствует пара **`superseded_at:int64?`** + `superseded_by_id:text?` (`CHECK ((superseded_by_id IS NULL) = (superseded_at IS NULL))`), составной отложенный FK `FOREIGN KEY (org_id, superseded_by_id) REFERENCES <table> (org_id, id) DEFERRABLE INITIALLY DEFERRED`, без-сентинельный `EXCLUDE USING gist` в PG 19 и полноколонный `IS NOT` триггер `*_supersede_only` + `(valid_to IS NULL OR ...)` в SQLite `STRICT`.
> **Примечание по `#63..#72` (`tax_*`):** исторические таблицы `#63..#72` ниже сохранены для трассируемости; нормативный DDL ядра **`crates/aifina-tax`** зафиксирован в [`v2/02 §2`](../v2/02-universal-tax-engine-and-packs.md) и [`ddl/03 §0`](./03-tax-fsbu-ens-bank-and-edo-tables.md) (10 универсальных таблиц с `(rate_num, rate_den)` и явным `rounding_mode` без `DEFAULT`).

В таблице ниже перечислены все 72 baseline-сущности (`#01..#72`) с указанием целевого Rust-крейта AiFina 2.0 (позиции `#56..#62` — активные темпоральные версии для `#35, #37, #44..#48`):

| № | Каноническое имя таблицы | Целевой крейт AiFina 2.0 (legacy прототип) | `tenant` (PG RLS) | Базовые колонки (`i64` / `TEXT` / `BOOL`) | Расширения AiFina 2.0 (`v2/01..03`) |
|---|---|---|---|---|---|
| 01 | `authz_role` | `axioma_authz` (`AuthzSchemaModule`) | `false` (`org_id` nullable для builtin) | `id:text, created_at:int64, version:int64, org_id:text?, key:text, kind:text, title:text, cloned_from_role_id:text?, status:text` | `+ default_persona:text?` (`ADR-012`: маппинг на 8 персон сессии) |
| 02 | `authz_ability` | `axioma_authz` (`AuthzSchemaModule`) | `false` (global catalog) | `id:text, created_at:int64, version:int64, key:text, source:text, resource_type:text, action:text, sensitivity:text, risk_class:text, ai_forbidden:boolean, title:text, status:text` | Без изменений схемы (`ai_forbidden` и `sensitivity` уже в ядре!) |
| 03 | `authz_role_ability` | `axioma_authz` (`AuthzSchemaModule`) | `true` (`FORCE RLS`) | `id:text, created_at:int64, version:int64, org_id:text, role_id:text, ability_id:text, condition_axf:text?` | Без изменений схемы |
| 04 | `authz_user_role` | `axioma_authz` (`AuthzSchemaModule`) | `true` (`FORCE RLS`) | `id:text, created_at:int64, version:int64, org_id:text, user_id:text, role_id:text, valid_from:int64, valid_to:int64?, granted_by:text, grant_reason:text` | Без изменений схемы |
| 05 | `authz_policy` | `axioma_authz` (`AuthzSchemaModule`) | `false` (`org_id` nullable) | `id:text, created_at:int64, version:int64, org_id:text?, target_kind:text, target_key:text, condition_axf:text, effect:text, obligations:text, priority:int64, source:text` | Без изменений схемы |
| 06 | `authz_delegation` | `axioma_authz` (`AuthzSchemaModule`) | `true` (`FORCE RLS`) | `id:text, created_at:int64, version:int64, org_id:text, from_user_id:text, to_user_id:text, scope_kind:text, role_id:text?, ability_id:text?, resource_ref:text?, expires_at:int64, granted_at:int64, reason:text, revoked_at:int64?, revoked_by:text?` | `+ re_delegable:boolean DEFAULT false` (`max_depth = 1`), каскадное погашение по `(staff_epoch, assignment_epoch, engagement_epoch)` (`OPUS-Z5-20`) |
| 07 | `authz_resource_grant` | `axioma_authz` (`AuthzSchemaModule`) | `true` (`FORCE RLS`) | `id:text, created_at:int64, version:int64, org_id:text, subject_user_id:text, edge_kind:text, resource_type:text, resource_id:text, ability_id:text, granted_by:text, valid_to:int64?` | Используется для грантов `executive_payroll` (`ADR-051`) |
| 08 | `authz_sod_rule` | `axioma_authz` (`AuthzSchemaModule`) | `false` (`org_id` nullable) | `id:text, created_at:int64, version:int64, org_id:text?, ability_a_id:text, ability_b_id:text, severity:text, scope:text, rationale:text, source:text` | Статический SoD над `∪ abilities(user)`, динамический по `principal = coalesce(on_behalf_of, initiator, actor)` (`OPUS-Z5-19`) |
| 09 | `authz_role_review` | `axioma_authz` (`AuthzSchemaModule`) | `true` (`FORCE RLS`) | `id:text, created_at:int64, version:int64, org_id:text, role_id:text, user_role_id:text, reviewed_by:text, reviewed_at:int64, verdict:text, next_due:int64` | Без изменений схемы |
| 10 | `authz_read_audit` | `axioma_authz` (`AuthzSchemaModule`) | `true` (`FORCE RLS` + `WORM`) | `id:text, created_at:int64, version:int64, org_id:text, user_id:text, actor_kind:text, initiator_user_id:text?, resource_type:text, resource_id:text, sensitivity:text, occurred_at:int64, channel:text, count:int64` | WORM-триггер запрета `UPDATE/DELETE/TRUNCATE` (`ADR-013`, `ADR-051`) |
| 11 | `authz_approval` | `axioma_authz` (`AuthzSchemaModule`) | `true` (`FORCE RLS`) | `id:text, created_at:int64, version:int64, org_id:text, resource_type:text, resource_id:text, ability_id:text, first_approver_id:text, first_approved_at:int64, required_count:int64, status:text, reason:text?` | `+ first_approver_staff_epoch:int64?` (финальная подпись перепроверяет живость первого аппрувера против `REVOKED_BY_STAFF_EPOCH`, `OPUS-Z7-08`) |
| 12 | `authz_rules_version` | `axioma_authz` (`AuthzSchemaModule`) | `true` (`FORCE RLS`) | `id:text, created_at:int64, version:int64, org_id:text, subject_user_id:text?, bumped_at:int64, cause:text` | Разделение `crm_policy_epoch` и `aifina_epoch_min` на шве `FlexCRM` (`OPUS-Z5-14`) |
| 13 | `mode_migration_run` | `axioma_data` (`ModeMigrationSchemaModule`) | `false` (host ETL) | `id:text, created_at:int64, org_id:text, source_installation:text, snapshot_digest:text, snapshot:text, state:text, checkpoint:text` | `+ placement_epoch:int64?, pii_vault_bundle:text?, xor_table_digest:text?` (`Online ModeMigration` `ADR-009`, `OPUS-Z7-02`) |
| 14 | `sync_authority` | `axioma_data` (`RuntimeAuthoritySchemaModule`) | `true` (`FORCE RLS`) | `id:text, org_id:text, resource:text, node_id:text, token:text` | `+ writer_epoch:int64, placement_epoch:int64, high_water_effect_seq:int64` (сцепка с внешним анкером `ADR-015`, `OPUS-Z7-04..05`) |
| 15 | `cmd_receipt` | `axioma_data` (`CommandSchemaModule`) | `true` (`FORCE RLS`) | `id:text, org_id:text, created_at:int64, command_key:text, idempotency_key:text, fingerprint:text, receipt_version:int64, state:text, result:text?` | `+ lease_token:text?, lease_until:int64?` (CAS по `lease_token` при TX2 Co-Commit + fingerprint `{m,r,p,q,b,o}`, `OPUS-Z8-13..15`) |
| 16 | `core_organization` | `axioma_data` (`CoreSchemaModule`) | `false` (root entity; PG RLS по `id = current_org_id()`) | `id:text, created_at:int64, name:text, country_jurisdiction_id:text, functional_currency:text, self_party_id:text?, settings:text, period_locked_until:int64?, deleted_at:int64?` | `+ org_kind:text, tenant_account_id:text?, placement_epoch:int64 DEFAULT 1, write_fence_state:text DEFAULT 'ACTIVE'` + монотонный триггер `period_locked_until` и `placement_epoch` (`0001.sql`) |
| 17 | `core_user` | `axioma_data` (`CoreSchemaModule`) | `false` (instance user) | `id:text, created_at:int64, email:text, password_hash:text?, name:text, status:text` | `+ external_identity_uuid:text?` (связка с `H1` Global Identity `ADR-004`) |
| 18 | `core_membership` | `axioma_data` (`CoreSchemaModule`) | `true` (`FORCE RLS`) | `id:text, created_at:int64, org_id:text, user_id:text, role:text, direction_scope:text?` | `+ last_active_persona:text?` (`ADR-012`) |
| 19 | `party_party` | `axioma_data` (`CoreSchemaModule`) | `true` (`FORCE RLS`) | `id:text, created_at:int64, org_id:text, kind:text, name:text, name_sort_key:text, ext:text, is_active:boolean` | `+ is_folder:boolean, parent_id:text?, hierarchy_path:text, pii_subject_id:text?, dedup_fingerprint:text?` (`ADR-013`, `ADR-017`) |
| 20 | `party_identifier_scheme` | `axioma_data` (`CoreSchemaModule`) | `false` (global ISO 6523) | `id:text, created_at:int64, scheme_key:text, validation:text` | Сидирование `ru.inn`, `ru.kpp`, `ru.ogrn`, `ru.ogrnip`, `ru.snils`, `edo.participant_id`, `1c.guid` |
| 21 | `party_identifier` | `axioma_data` (`CoreSchemaModule`) | `true` (`FORCE RLS`) | `id:text, created_at:int64, org_id:text, party_id:text, scheme_id:text, value:text, source:text, valid_from:int64, valid_to:int64?, recorded_at:int64, superseded_by_id:text?` | `+ superseded_at:int64?`, составной отложенный FK `(org_id, superseded_by_id)`, без-сентинельный GiST `int8range` / SQLite `IS NULL OR <` + полноколонный `IS NOT` (`0003/0004.sql`) |
| 22 | `party_industry_code` | `axioma_data` (`CoreSchemaModule`) | `true` (`FORCE RLS`) | `id:text, created_at:int64, org_id:text, party_id:text, scheme_id:text, code:text` | `+ is_primary:boolean` (основной ОКВЭД2 для льготы МСП № 4125-р `ADR-050`) |
| 23 | `party_status` | `axioma_data` (`CoreSchemaModule`) | `true` (`FORCE RLS`) | `id:text, created_at:int64, org_id:text, party_id:text, status_kind_id:text, source:text, valid_from:int64, valid_to:int64?, recorded_at:int64, superseded_by_id:text?` | Светофор ст. 54.1 НК РФ (`GREEN / YELLOW / RED`, `ADR-064`) |
| 24 | `party_registration` | `axioma_data` (`CoreSchemaModule`) | `true` (`FORCE RLS`) | `id:text, created_at:int64, org_id:text, party_id:text, jurisdiction_id:text, valid_from:int64, valid_to:int64?, recorded_at:int64, superseded_by_id:text?` | Контроль 3-летнего антимиграционного карантина УСН п. 2 ст. 346.21 НК (`ADR-026`) |
| 25 | `doc_document` | `axioma_data` (`DocSchemaModule`) | `true` (`FORCE RLS`) | `id:text, created_at:int64, org_id:text, doc_type:text, number:text, doc_date:int64, party_id:text?, status:text, currency:text, total_minor:int64, total_tax_minor:int64, tax_calculation_id:text?, origin:text, ext:text, posted_at:int64?, posted_by:text?` | `number` становится nullable в `DRAFT` (`Late-Bound Gapless Numerator` `ADR-017`) + `economic_date:text, contract_id:text?, direction_id:text?` (`ddl/02` алиас `doc_header`) |
| 26 | `doc_line` | `axioma_data` (`DocSchemaModule`) | `true` (`FORCE RLS`) | `id:text, created_at:int64, org_id:text, document_id:text, line_no:int64, product_ref:text?, qty_nano:int64, price_minor:int64, amount_minor:int64, tax_rule_version_id:text?, tax_amount_minor:int64, ext:text` | Поддержка дифф-патчинга черновиков `PatchDocumentLinesDiffCommand` без `DELETE+INSERT` (`ADR-017`) |
| 27 | `doc_draft_entry` | `axioma_data` (`DocSchemaModule`) | `true` (`FORCE RLS`) | `id:text, created_at:int64, org_id:text, status:text, source:text, proposed_fields:text, revision:int64, journal_entry_id:text?` | `+ deal_fingerprint:text?, bec_quarantine_flag:boolean` (`ADR-037`) |
| 28 | `doc_attachment` | `axioma_data` (`DocSchemaModule`) | `true` (`FORCE RLS`) | `id:text, created_at:int64, org_id:text, document_id:text?, draft_id:text?, s3_key:text, sha256:text, ocr_result:text?, retention_until:int64?` | `+ legal_hold_category:text?, litigation_hold:boolean` (402-ФЗ `HTTP 423 Locked` `ADR-036`) |
| 29 | `ext_field_def` | `axioma_data` (`ExtSchemaModule`) | `false` (`org_id` nullable) | `id:text, valid_from:int64, valid_to:int64?, recorded_at:int64, superseded_by_id:text?, created_at:int64, org_id:text?, scope_key:text, entity:text, owner:text, field_key:text, value_type:text, enum_values:text, indexed:boolean, required:boolean, label_i18n:text` | Сквозное измерение `igk_code` для 44-ФЗ/223-ФЗ (`ADR-069`) |
| 30 | `ext_plugin` | `axioma_data` (`ExtSchemaModule`) | `false` (global registry) | `id:text, created_at:int64, plugin_key:text, version:text, min_sdk_version:text, manifest:text, status:text` | `+ execution_tier:text ('first_party' \| 'third_party_wasm' \| 'third_party_isolated_proc'), kill_switch_revoked:boolean` (`ADR-070`) |
| 31 | `ext_plugin_schema_version` | `axioma_data` (`ExtSchemaModule`) | `false` (global DDL ledger) | `id:text, created_at:int64, plugin_key:text, schema_version:int64, applied_at:int64, migration_hash:text` | Валидатор `ZeroDowntimeSqlLint` для `plg_<key>_*` (`ADR-061`) |
| 32 | `ext_plugin_org` | `axioma_data` (`ExtSchemaModule`) | `true` (`FORCE RLS`) | `id:text, created_at:int64, org_id:text, plugin_key:text, enabled:boolean` | `+ activated_by:text?, config_jcs:text?` |
| 33 | `imp_batch` | `axioma_data` (`ImpSchemaModule`) | `true` (`FORCE RLS`) | `id:text, created_at:int64, org_id:text, source:text, status:text` | `+ archive_vaulter_ref:text?, total_rows:int64?, donor_profile_jcs:text?` (`0` сырых ПДн в staging: ПДн ЗУП/ИП из 1С выгружаются в отдельный зашифрованный поток напрямую в `pii_vault_*`, `OPUS-Z7-12`) |
| 34 | `imp_row` | `axioma_data` (`ImpSchemaModule`) | `true` (`FORCE RLS`) | `id:text, created_at:int64, org_id:text, batch_id:text, raw:text, dedup_hash:text, bank_transaction_id:text?` | `+ is_sensitive:boolean DEFAULT false` (`0` открытых ФИО/СНИЛС/паспортов в `raw` — хранятся только `subject_ulid`; чувствительные реестры ЗП наследуют `is_sensitive`, `OPUS-Z5-21`, `OPUS-Z7-12`) |
| 35 | `ref_jurisdiction` *(базовая)* | `axioma_data` (`RefSchemaModule`) | `false` (global ref) | `id:text, created_at:int64, parent_id:text?, kind:text, code:text, path:text, name_i18n:text, valid_from:int64, valid_to:int64?, recorded_at:int64, superseded_by_id:text?` | Вытесняется композицией `#56` (`RefTaxSchemaModule`) |
| 36 | `ref_currency` | `axioma_data` (`RefSchemaModule`) | `false` (global ISO 4217) | `id:text, created_at:int64, code:text, numeric_code:text, minor_exponent:int64, rounding_mode_amount:text, rounding_mode_price:text, override_source:text?` | Без изменений схемы |
| 37 | `ref_legal_source` *(базовая)* | `axioma_data` (`RefSchemaModule`) | `false` (global ref) | `id:text, created_at:int64, kind:text, number:text, title_i18n:text, published_at:int64, effective_at:int64?, eo_number:text?, url:text?` | Вытесняется композицией `#57` (`RefTaxSchemaModule`) |
| 38 | `ref_exchange_rate` | `axioma_data` (`RefSchemaModule`) | `false` (global CBR rates) | `id:text, created_at:int64, currency_from:text, currency_to:text, rate_type:text, rate_date:int64, source:text, rate_nano:int64, method:text` | `+ unit_scale:int64 DEFAULT 1` (нормализация лотов ЦБ 1/10/100/1000 `ADR-023`) |
| 39 | `ref_party_status_kind` | `axioma_data` (`RefSchemaModule`) | `false` (global ref) | `id:text, created_at:int64, status_key:text, name_i18n:text` | Без изменений схемы |
| 40 | `ref_article` | `axioma_data` (`RefSchemaModule`) | `true` (`FORCE RLS`) | `id:text, created_at:int64, org_id:text, name:text, name_sort_key:text, is_active:boolean, parent_path:text, is_sensitive:boolean` | `+ article_kind:text ('PNL_REV' \| 'PNL_EXP' \| 'CF_OP' \| 'CF_INV' \| 'CF_FIN'), nu_deductible_mode:text` (`is_sensitive` уже в ядре! `ADR-012`) |
| 41 | `ref_direction` | `axioma_data` (`RefSchemaModule`) | `true` (`FORCE RLS`) | `id:text, created_at:int64, org_id:text, name:text, name_sort_key:text, is_active:boolean` | `+ parent_id:text?, hierarchy_path:text, kpp:text?, oktmo:text?` (`L3` ЦФО / обособленные подразделения `ADR-011`, `ADR-027`) |
| 42 | `ref_industry_scheme` | `axioma_data` (`RefSchemaModule`) | `false` (global ОКВЭД2) | `id:text, created_at:int64, scheme_key:text, name_i18n:text` | Без изменений схемы |
| 43 | `ref_rate_source` | `axioma_data` (`RefSchemaModule`) | `false` (global ref) | `id:text, created_at:int64, source_key:text, name_i18n:text` | Без изменений схемы |
| 44 | `ref_activity_set` *(базовая)* | `axioma_data` (`RefSchemaModule`) | `false` (global ref) | `id:text, created_at:int64, set_key:text, jurisdiction_id:text, legal_source_id:text, valid_from:int64, valid_to:int64?, recorded_at:int64, superseded_by_id:text?` | Вытесняется композицией `#58` (`RefTaxSchemaModule`) |
| 45 | `ref_activity_set_item` *(базовая)* | `axioma_data` (`RefSchemaModule`) | `false` (global ref) | `id:text, created_at:int64, set_id:text, scheme_id:text, code_prefix:text, valid_from:int64, valid_to:int64?, recorded_at:int64, superseded_by_id:text?` | Вытесняется композицией `#59` (`RefTaxSchemaModule`) |
| 46 | `ref_index_coefficient` *(базовая)* | `axioma_data` (`RefSchemaModule`) | `false` (global ref) | `id:text, created_at:int64, param_key:text, year:int64, value_nano:int64, jurisdiction_id:text, legal_source_id:text, valid_from:int64, valid_to:int64?, recorded_at:int64, superseded_by_id:text?` | Вытесняется композицией `#60` (`RefTaxSchemaModule`) |
| 47 | `ref_production_calendar` *(базовая)* | `axioma_data` (`RefSchemaModule`) | `false` (global ref) | `id:text, created_at:int64, jurisdiction_id:text, cal_date:int64, day_kind:text, year:int64, valid_from:int64, valid_to:int64?, recorded_at:int64, superseded_by_id:text?` | Вытесняется композицией `#61` (`RefTaxSchemaModule`) |
| 48 | `ref_working_week` *(базовая)* | `axioma_data` (`RefSchemaModule`) | `false` (global ref) | `id:text, created_at:int64, jurisdiction_id:text, weekday_mask:int64, valid_from:int64, valid_to:int64?, recorded_at:int64, superseded_by_id:text?` | Вытесняется композицией `#62` (`RefTaxSchemaModule`) |
| 49 | `rpt_metric_dependency` | `axioma_data` (`RptSchemaModule`) | `false` (global DAG) | `id:text, metric_id:text, depends_on_metric_id:text` | Без изменений схемы |
| 50 | `rpt_definition_line` | `axioma_data` (`RptSchemaModule`) | `false` (global БФО/отчёты) | `id:text, definition_id:text, line_no:int64, parent_line_id:text?, label_i18n:text, sign:text, metric_key:text?, aggregation:text` | `+ bfo_line_code:text?` (строки `1105..4500` ФСБУ 4/2023 `ADR-028`) |
| 51 | `rpt_definition_mapping` | `axioma_data` (`RptSchemaModule`) | `false` (global маппинг) | `id:text, definition_id:text, line_id:text, selector:text, valid_from:int64, valid_to:int64?` | Без изменений схемы |
| 52 | `sys_audit_record` | `axioma_data` (`SysSchemaModule`) | `true` (`FORCE RLS` + `WORM`) | `id:text, created_at:int64, org_id:text, actor_kind:text, actor_id:text, initiator_user_id:text?, action:text, object_type:text, object_id:text, old_json:text?, new_json:text?, reason:text?, correlation_id:text` | `+ prev_record_hash:text?, record_hash:text?` (хеш-цепочка 402-ФЗ и WORM-триггер `ADR-013`) |
| 53 | `lic_state` | `axioma_data` (`SysSchemaModule`) | `false` (instance lease) | `id:text, created_at:int64, lease:text?, verification_state:text, updated_at:int64` | `+ hw_fingerprint_salts_json:text?, monotonic_clock_anchor:int64?` (`.axlic` v1 `3/5` K-of-N `ADR-014`) |
| 54 | `sys_projection_state` | `axioma_data` (`SysSchemaModule`) | `true` (`FORCE RLS`) | `id:text, created_at:int64, org_id:text, projection_key:text, version:int64, state:text, watermark:int64, valid:boolean, updated_at:int64` | Без изменений схемы |
| 55 | `fin_account_version` | `axioma_finance` (`FinSchemaModule`) | `true` (`FORCE RLS`) | `id:text, valid_from:text, valid_to:text?, recorded_at:int64, superseded_by_id:text?, created_at:int64, org_id:text, account_id:text, name_i18n:text, parent_path:text` | `+ superseded_at:int64?, code:text, account_class:text, account_kind:text, is_postable:boolean, disallow_negative_balance:boolean, is_tax_tracked_nu:boolean, fx_reval_mode:text (вкл. 'contract_driven'), pbu18_category:text, subkonto_schema:text` (`0002..0004.sql`) |
| 56 | `ref_jurisdiction` *(active)* | `axioma_tax` (`RefTaxSchemaModule`) | `false` (temporal `['path']`) | `id:text, valid_from:text, valid_to:text?, recorded_at:int64, superseded_by_id:text?, created_at:int64, parent_id:text?, kind:text, code:text, path:text, name_i18n:text` | Каскад `РФ -> Регион -> ОКТМО` (`ADR-027`, `ADR-029`) |
| 57 | `ref_legal_source` *(active)* | `axioma_tax` (`RefTaxSchemaModule`) | `false` (global НПА) | `id:text, created_at:int64, kind:text, number:text, title_i18n:text, published_at:text, effective_at:text, eo_number:text, url:text` | Юридический провенанс `300+` векторов `Statutory Golden Harness` (`ADR-073`) |
| 58 | `ref_activity_set` *(active)* | `axioma_tax` (`RefTaxSchemaModule`) | `false` (temporal `['set_key']`) | `id:text, valid_from:text, valid_to:text?, recorded_at:int64, superseded_by_id:text?, created_at:int64, set_key:text` | Наборы ОКВЭД № 4125-р (`МСП 15%`), № 3689-р (`7.6%`), № 4176-р (`УСН регионы`) |
| 59 | `ref_activity_set_item` *(active)* | `axioma_tax` (`RefTaxSchemaModule`) | `false` (global ref) | `id:text, created_at:int64, set_id:text, scheme:text, code_prefix:text` | Без изменений схемы |
| 60 | `ref_index_coefficient` *(active)* | `axioma_tax` (`RefTaxSchemaModule`) | `false` (temporal `['param_key','year']`) | `id:text, valid_from:text, valid_to:text?, recorded_at:int64, superseded_by_id:text?, created_at:int64, param_key:text, year:int64, value_nano:int64?, value_minor:int64?, legal_source_id:text` | Хранит дефлятор УСН (`1.090` / `1.153`), МРОТ (`27 093 ₽`), ЕПБ (`2 979 000 ₽`), ПМ регионов |
| 61 | `ref_production_calendar` *(active)* | `axioma_tax` (`RefTaxSchemaModule`) | `false` (temporal) | `id:text, valid_from:text, valid_to:text?, recorded_at:int64, superseded_by_id:text?, created_at:int64, jurisdiction_id:text, cal_date:text, day_kind:text, year:int64, legal_source_id:text` | Сдвиги сроков ЕНС п. 7 ст. 6.1 НК РФ, `30.12.2026` (`34/13`) и SLA СЭДО СФР 3 р.д. |
| 62 | `ref_working_week` *(active)* | `axioma_tax` (`RefTaxSchemaModule`) | `false` (temporal) | `id:text, valid_from:text, valid_to:text?, recorded_at:int64, superseded_by_id:text?, created_at:int64, jurisdiction_id:text, weekday_mask:int64` | Без изменений схемы |
| 63 | `tax_tax` | `axioma_tax` (`TaxSchemaModule`) | `false` (PK `['code']`) | `id:text, created_at:int64, code:text, name_i18n:text, level:text, administrator:text, attrs:text` | Без изменений схемы |
| 64 | `tax_regime` | `axioma_tax` (`TaxSchemaModule`) | `false` (PK `['code']`) | `id:text, created_at:int64, code:text, name_i18n:text, payer_kinds:text, experiment_until:text?, freeze_until:text?, compatible_with:text` | Режимы `OSNO`, `USN_INCOME`, `USN_NET`, `AUSN_8`, `AUSN_20`, `PSN` (`ADR-026`, `ADR-027`) |
| 65 | `tax_rate_schedule` | `axioma_tax` (`TaxSchemaModule`) | `false` (global schedule) | `id:text, created_at:int64, application:text, base_ref:text` | `+ window_slice_spec_json:text?` (`UP-05`: `WindowedSliceSchedule` МСП `MONTH x YEAR` `ADR-050`) |
| 66 | `tax_bracket` | `axioma_tax` (`TaxSchemaModule`) | `false` (global bracket) | `id:text, created_at:int64, schedule_id:text, seq:int64, lower_minor:int64?, lower_param_ref:text?, rate_nano:int64, fixed_minor:int64?, min_minor:int64?, max_minor:int64?` | Ступени НДФЛ `13..22%`, РК/СН `13..15%`, пороги УСН `20М / 272.5М / 490.5М` |
| 67 | `tax_rule` | `axioma_tax` (`TaxSchemaModule`) | `false` (temporal rule) | `id:text, valid_from:text, valid_to:text?, recorded_at:int64, superseded_by_id:text?, created_at:int64, rule_key:text, tax_code:text, regime_code:text?, rule_kind:text, jurisdiction_id:text, applicability:text, date_basis:text, value_nano:int64?, schedule_id:text?, formula:text?, rounding:text, priority:int64, legal_source_id:text, freeze_until:text?, content_package_id:text` | Поддержка `taxPointDateOverride` в `TaxRuleResolver` для УКД 2026 к отгрузкам 2025 (`ADR-025`) |
| 68 | `tax_deadline_rule` | `axioma_tax` (`TaxSchemaModule`) | `false` (temporal deadline) | `id:text, valid_from:text, valid_to:text?, recorded_at:int64, superseded_by_id:text?, created_at:int64, rule_key:text, tax_code:text, kind:text, formula:text, shift_policy:text` | Окна уведомлений ЕНС `25/28`, `3/5` и декабрьское `34/13` (`ADR-032`, `ADR-049`) |
| 69 | `tax_obligation` | `axioma_tax` (`TaxSchemaModule`) | `true` (`FORCE RLS`) | `id:text, org_id:text, created_at:int64, tax_code:text, period_key:text, due_on:text, amount_minor:int64, status:text, deadline_rule_version_id:text` | `+ kbk:text?, kpp:text?, oktmo:text?, ens_window_code:text?` (`ADR-032`) |
| 70 | `tax_payer_state` | `axioma_tax` (`TaxSchemaModule`) | `true` (`FORCE RLS`) | `id:text, org_id:text, created_at:int64, party_id:text?, metric_key:text, period_year:int64, as_of:text, value_minor:int64?, value_nano:int64?, raw_decimal:text?, source_watermark:int64, rebuilt_at:int64` | Кумулятивные базы УСН, УСН+ПСН, НДФЛ 5 баз и взносов `sv.mtd` / `sv.ytd` |
| 71 | `tax_calculation` | `axioma_tax` (`TaxSchemaModule`) | `true` (`FORCE RLS` + `WORM`) | `id:text, org_id:text, created_at:int64, calculated_at:int64, engine_version:text, ruleset_knowledge_at:int64, facts_hash:text, facts_snapshot:text, document_id:text?, total_tax_minor:int64, status:text` | Сохраняет `canon_alg = 'axioma-utf8-v1'` на `facts_hash` (`ADR-003`) |
| 72 | `tax_calc_step` | `axioma_tax` (`TaxSchemaModule`) | `true` (`FORCE RLS` + `WORM`) | `id:text, org_id:text, created_at:int64, calculation_id:text, seq:int64, tax_code:text, rule_version_id:text, step_kind:text, base_minor:int64, rate_nano:int64?, result_minor:int64, bracket_id:text?, note:text?, legal_source_id:text` | Без изменений схемы |

---

### 2.3 Сопутствующий реестр 29 базовых таблиц журналов, отчётности, очередей и контента (`F01..F29`)

Помимо 72 сущностей §2.2, в базовую схему Data Plane (`crates/aifina-ledger`, `crates/aifina-analytics`, `crates/aifina-store-*`, `crates/aifina-tax`, `packs/ru`) входят 27 активных таблиц `F01..F27` (позиции `F28..F29` удалены по `ADR-062`):

| № | Каноническое имя таблицы | Целевой крейт AiFina 2.0 (legacy прототип) | `tenant` (PG RLS) | Базовые колонки | Статус и расширения AiFina 2.0 |
|---|---|---|---|---|---|
| F01 | `fin_account` | `axioma_finance` (`FinSchemaModule`) | `true` (`FORCE RLS`) | `id:text, org_id:text, created_at:int64, code:text, kind:text, currency:text, opened_on:text, closed_on:text?` | База Плана счетов 94н + забаланс `001..011` + мост `000.OB` (`ADR-019`) |
| F02 | `fin_journal_entry` | `axioma_finance` (`FinSchemaModule`, `FinanceTablePolicy.entry`) | `true` (`FORCE RLS` + `WORM`) | `id:text, org_id:text, created_at:int64, document_id:text?, occurred_on:text, posted_at:int64, description:text, reversal_of_id:text?, origin:text, posted_by:text, idempotency_key:text?, sequence:int64, group_count:int64, request_hash:text, functional_currency:text, classification_version:int64, exact_emissions:text` | `+ seal_entry_id:text, book_code:text, posting_group_id:text, recon_bridge_code:text (10 кодов вкл. PRIOR_PERIOD_RESTATEMENT_84), storno_mode:text, storno_scope:text? ('full'\|'partial'), is_red_storno:boolean, entry_kind:text, economic_date:text, doc_signed_on:text?, posting_period:text (= substr(occurred_on,1,7)), tax_period_nu:text?, vat_period:text?, vat_sheet_kind:text?, close_run_id:text?`, `UNIQUE (org_id, id, book_code)` (`0002.sql`) |
| F03 | `fin_journal_line` | `axioma_finance` (`FinSchemaModule`, `FinanceTablePolicy.line`) | `true` (`FORCE RLS` + `WORM`) | `id:text, org_id:text, created_at:int64, entry_id:text, line_no:int64, side:text, account_version_id:text, amount_minor:int64, currency:text, base_amount_minor:int64, exchange_rate_id:text?, article_id:text?, direction_id:text?, party_id:text?, tax_calculation_id:text?, ext:text` | Каноническая таблица строк ГК (`VIEW fin_posting_line`, `0` колонок ПР/ВР, `line_no BETWEEN 1 AND 9000`, предел `±999999999999999`): `+ book_code:text, contract_id:text?, dimension_set_id:text?, open_item_id:text?, nu_amount_minor:int64, qty_micro:int64, is_red_storno:boolean, storno_of_line_id:text?, recon_bridge_code:text, pbu18_origin:text, tax_diff_code:text?, is_sensitive_entry:boolean` + таблицы `fin_journal_corr_pair` и `fin_storno_ceiling` (`0002.sql`) |
| F04 | `fin_posting_group` | `axioma_finance` (`FinSchemaModule`, `FinanceTablePolicy.group`) | `true` (`FORCE RLS` + `WORM`) | `id:text, org_id:text, created_at:int64, entry_id:text, sequence:int64, effective_date:text, payload:text` | Сквозная связка `posting_group_id` между `RSBU`, `MGMT` и `MGMT_ELIM` (`INV-FIN-03`) |
| F05 | `fin_period_close` | `axioma_finance` (`FinSchemaModule`, `FinanceTablePolicy.period`) | `true` (`FORCE RLS`) | `id:text, org_id:text, created_at:int64, period_end:text, kind:text, closed_by:text, closed_at:int64, reopened_by_id:text?` | Дополняется многомерными замками БД `fin_period_lock` (`OPEN \| SOFT_CLOSED \| HARD_CLOSED \| BFO_APPROVED_SEALED` с DualControl reopen token) и `tax_period_lock` (`0002.sql`, `ADR-022`) |
| F06 | `rpt_semantic_model` | `axioma_data` (`RptSchemaModule`) | `false` (temporal content) | `id:text, valid_from:int64, valid_to:int64?, recorded_at:int64, superseded_by_id:text?, model_key:text, base_relation:text, primary_time_dim:text, default_grouping:text` | Ядро СКД 2.0 и `MandatorySecurityRewriter` (`ADR-052`, `ADR-060`) |
| F07 | `rpt_metric` | `axioma_data` (`RptSchemaModule`) | `false` (temporal content) | `id:text, valid_from:int64, valid_to:int64?, recorded_at:int64, superseded_by_id:text?, metric_key:text, model_id:text, type:text, expression:text, filter_expr:text?, grain:text, currency_role:text, statutory_safe:boolean, scope_semantics:text, row_scoped_allowed:boolean, numerator_metric_id:text?, denominator_metric_id:text?, window_spec:text?, format_role:text` | Метрики БФО, КС ФНС и моста `fin.profit_reconciliation_bridge` |
| F08 | `rpt_dimension` | `axioma_data` (`RptSchemaModule`) | `false` (temporal content) | `id:text, valid_from:int64, valid_to:int64?, recorded_at:int64, superseded_by_id:text?, dim_key:text, model_id:text, expr:text, kind:text, data_type:text` | Поддержка субконто `fin_dimension_set` |
| F09 | `rpt_definition` | `axioma_data` (`RptSchemaModule`) | `false` (temporal content) | `id:text, valid_from:int64, valid_to:int64?, recorded_at:int64, superseded_by_id:text?, report_key:text` | Шапки регламентированных форм `.atcp v2` |
| F10 | `rpt_saved_view` | `axioma_data` (`RptSchemaModule`) | `true` (`FORCE RLS`) | `id:text, org_id:text, owner_user_id:text?, title:text, layout:text, created_at:int64, updated_at:int64` | Пользовательские варианты СКД 2.0 |
| F11 | `rpt_run` | `axioma_data` (`RptSchemaModule`) | `true` (`FORCE RLS` + `WORM`) | `id:text, org_id:text, report_key:text, definition_version_id:text?, metric_versions:text, period:text, params:text, generated_at:int64, knowledge_at:int64, currency_role:text, presentation_currency:text?, fx_policy:text, result_hash:text, payload_ref:text, compiled_sql:text` | Воспроизводимые прогоны по `knowledge_at` (`ADR-052`) |
| F12 | `rpt_rollup` | `axioma_data` (`RptSchemaModule`) | `true` (`FORCE RLS`) | `id:text, org_id:text, metric_key:text, dims_hash:text, grain:text, period:text, value_minor:int64?, currency:text?, watermark:int64, built_at:int64, payload:text, versions:text` | Дополняется 3 специализированными кубами ОСВ `rpt_rollup_account_day`, `rpt_rollup_analytic_month`, `rpt_rollup_corr_month` (`ddl/02`) |
| F13 | `sys_setting` | `axioma_data` (`SysSchemaModule`) | `false` (instance setting) | `id:text, created_at:int64, key:text, value:text, value_type:text, declaration_version:int64, updated_at:int64` | Без изменений схемы |
| F14 | `org_setting` | `axioma_data` (`SysSchemaModule`) | `true` (`FORCE RLS`) | `id:text, created_at:int64, org_id:text, key:text, value:text, value_type:text, declaration_version:int64, updated_at:int64` | Настройки `sod_enforcement`, `treasury_mode`, учётной политики |
| F15 | `regc_package` | `axioma_regcontent` (`RegcSchemaModule`) | `false` (global `.atcp`) | `id:text, created_at:int64, version:text, channel:text, scope:text, content_schema_version:int64, signature_meta:text, manifest_hash:text` | `+ pack_kind:text ('federal_base' \| 'regional_overlay'), parent_base_pack_id:text?, parent_base_version_range:text?` (`.atcp v2` `ADR-029`) |
| F16 | `regc_coa_template` | `axioma_regcontent` (`RegcSchemaModule`) | `false` (global 94н) | `id:text, created_at:int64, package_id:text, code:text, payload:text` | Шаблон `RU_94N_2026` + `001..011` + `000.OB` |
| F17 | `regc_apply_log` | `axioma_regcontent` (`RegcSchemaModule`) | `false` (audit log) | `id:text, created_at:int64, package_id:text, applied_at:int64, sdk_version:text, items_applied:int64, golden_passed:boolean, status:text, accepted_metadata:text, error:text?, supersedes_log_id:text?` | Гейт `golden_passed == true` внутри `SAVEPOINT` (`ADR-029`, `ADR-073`) |
| F18 | `regc_tuf_state` | `axioma_regcontent` (`RegcSchemaModule`) | `false` (TUF anti-rollback) | `id:text, created_at:int64, jurisdiction:text, channel:text, role:text, version:int64, raw_meta:text, expires_at:int64, verified_at:int64` | Поддержка офлайн `.atcp-bundle` (`ADR-030`) |
| F19 | `regc_channel_subscription` | `axioma_regcontent` (`RegcSchemaModule`) | `true` (`FORCE RLS`) | `id:text, created_at:int64, org_id:text, jurisdiction:text, channel:text, region_scope:text?, scope_key:text, entitlement_until:int64?, last_package_id:text?` | Двойная подписка `(R_old, R_new)` при переезде региона УСН (`ADR-029`) |
| F20 | `sync_outbox` | `axioma_sync` (`SyncSchemaModule`) | `true` (`FORCE RLS`) | `id:text, org_id:text, idempotency_key:text, item_type:text, aggregate_id:text, logical_version:int64, payload:text, policy:text, status:text, attempt_count:int64, next_attempt_at:int64?, last_error:text?, created_at:int64` | Статус карантина `FAIL_CLOSED_PITR_QUARANTINE` и `PARKED_BY_KILL_SWITCH` (`ADR-070`, `ADR-071`) |
| F21 | `sync_inbox` | `axioma_sync` (`SyncSchemaModule`) | `true` (`FORCE RLS`) | `id:text, org_id:text, idempotency_key:text, item_type:text, payload:text, received_at:int64, status:text, reason:text?` | Приём батчей кассовых смен `AiResto` (`ADR-069`) |
| F22 | `sync_conflict_log` | `axioma_sync` (`SyncSchemaModule`) | `true` (`FORCE RLS`) | `id:text, org_id:text, item_type:text, aggregate_id:text, local_payload:text, remote_payload:text, resolution:text, resolver:text, correlation_id:text, created_at:int64` | Без изменений схемы |
| F23 | `sync_conflict_delivery` | `axioma_sync` (`SyncSchemaModule`) | `true` (`FORCE RLS`) | `id:text, org_id:text, conflict_id:text` | Без изменений схемы |
| F24 | `fiscal_job` | `axioma_fiscal` (`FiscalSchemaModule`) | `true` (`FORCE RLS`) | `id:text, org_id:text, device_id:text, idempotency_key:text, correlation_id:text, actor_id:text, intent:text, state:text, result:text, revision:int64, created_at:int64, updated_at:int64, next_attempt_at:int64` | Теги ФФД 1.2 `1199 = 7..12` (НДС 5%/7%/22%) и `1222/1226` агента (`ADR-025`, `ADR-070`) |
| F25 | `fiscal_journal` | `axioma_fiscal` (`FiscalSchemaModule`) | `true` (`FORCE RLS` + `WORM`) | `id:text, org_id:text, job_id:text, sequence:int64, state:text, payload:text, correlation_id:text, recorded_at:int64` | Без изменений схемы |
| F26 | `receipt_print_job` | `axioma_receipt` (`ReceiptSchemaModule`) | `true` (`FORCE RLS`) | Идентично шаблону `durableQueueTables` (`DurableQueueKind.receipt`) | Без изменений схемы |
| F27 | `receipt_print_journal` | `axioma_receipt` (`ReceiptSchemaModule`) | `true` (`FORCE RLS` + `WORM`) | Идентично шаблону `durableQueueTables` (`DurableQueueKind.receipt`) | Без изменений схемы |
| F28 | `ai_pending_action` | `axioma_assistant` *(удалена)* | `true` | Идентично шаблону `durableQueueTables` (`DurableQueueKind.assistant`) | **УДАЛЕНА (`ADR-062`):** заменена L3-таблицами `agt_*` в `crates/aifina-api` / `crates/aifina-authz` (`ddl/04`) |
| F29 | `ai_pending_action_journal` | `axioma_assistant` *(удалена)* | `true` | Идентично шаблону `durableQueueTables` (`DurableQueueKind.assistant`) | **УДАЛЕНА (`ADR-062`):** заменена `agt_events` / `agt_confirmation_tokens` (`ddl/04`) |

*(Примечание: кольцевой буфер локальной телеметрии `RingBuffer` в `crates/aifina-core` / `crates/aifina-store-sqlite` дополнительно использует две служебные таблицы `obs_event` и `obs_owner` без бизнес-данных.)*

---

### 2.4 Карта внедрения базовых таблиц по волнам AiFina 2.0 (`v2/04`) и экосистемных Upstream PRs

В AiFina 2.0 нет runtime-зависимости от Dart `packages/erp-sdk` (архивные golden-векторы переносятся в Rust CI в `P1.7`). Все базовые таблицы реализуются по волнам единого Rust ERP SDK ([`v2/01 §3`](../v2/01-rust-erp-sdk-structure-naming-and-pins.md), [`v2/04 §2`](../v2/04-execution-sequence-and-jit-playbook.md)):

| Волна / Карточки | Целевые Rust-крейты (`crates/aifina-rs`) | Реализуемые таблицы, драйверы и DDL-инварианты |
|---|---|---|
| **Волна 1 (`P1.5`)** | `aifina-core`, `aifina-ports`, `aifina-api`, `aifina-server` | `PrefixedUlid`, `Money` (`i64` + строковый wire), `RationalRate` + явный `RoundingMode` (без `Default`), `QtyScaled11` (`i128`), RFC 8785 JCS (440 векторов, бан `serde_jcs 0.1`), `MoneyAllocation`, `cmd_receipt` с `lease_token`, 9-барьерный Tower-конвейер (`Axum 0.8 + utoipa 6 + rmcp >= 3.12.1` без `chrono`). |
| **Волна 2 (`P1.6`)** | `aifina-store-sqlite`, `aifina-launcher`, `aifina-client-bridge` | `rusqlite` + upstream амальгамация `sqlite3mc 2.7.1` поверх SQLite `>= 3.54` (резерв `sqlcipher-src v421`), `StorageSafetyGate`, 3 барьера PRAGMA (`pragma_foreign_keys == 1`), `lic_state`, `sync_authority` (`seal.jcs`), `LocalVaultCasAdapter`, TUF `.aup` `Slot A / Slot B`. |
| **Волна 4 (`P2.1..P2.7`)** | `aifina-store-pg`, `aifina-authz`, `aifina-org`, `aifina-licensing`, `aifina-partners` | `sqlx 0.9` + `TenantTx` (1-RTT 8-GUC + shared org lock), роль `axioma_ledger_guard` (`FOR ALL`), 8-параметровый Paired `FORCE RLS`, Dual-DB генератор DDL (`T01..T14`), `authz_*` (`12` табл.), `pii_vault_*` (`6` табл.), `aifina_cp` (`11` табл.), `ext_identity_link` / `ext_identity_alias`, `sync_outbox`. |
| **Волна 5 (`P3.1..P3.7`)** | `aifina-org`, `aifina-parties`, `aifina-ledger`, `aifina-studio` | `party_*`, `cat_contract`, `fin_*` (`fin_entry_seal` + `DEFERRABLE` FK, `fin_journal_corr_pair`, `fin_storno_ceiling`, `fin_open_item`, `fin_settlement_batch/leg`, `fin_period_lock`), базовые `cst_record` + `cst_module_link` + `plg_module_epoch`. |
| **Волна 6 (`P4.1..P4.8`)** | `aifina-tax`, `packs/ru`, `packs/ae` | 10 универсальных таблиц `aifina-tax` ([`v2/02 §2`](../v2/02-universal-tax-engine-and-packs.md), 0% страновых токенов, `(rate_num, rate_den)`, явный `rounding_mode` без `DEFAULT`, Google CEL, `.atcp` v2) + прикладные таблицы `packs/ru` (`ddl/03 §1`) + Golden Parity Gate `packs/ru + packs/ae`. |
| **Волны 7–10 (`P5..P12`)** | `aifina-treasury`, `aifina-docs`, `aifina-assets`, `aifina-analytics`, `aifina-studio`, `aifina-migration`, `aifina-bridges`, `aifina-stock`, `configs/*` | Полный набор `ddl/03 §2..4` и `ddl/04 §1..6` (`agt_*`, `finbridge_*`, `inv_*`, `mkt_*`, `hr_*`/`pay_*`, `con_*`, `icmr_*`/`grp_*`) + экосистемные upstream PRs (`Billium`, `Tariffler`, `Vaulter`, `FlexCRM`). |
