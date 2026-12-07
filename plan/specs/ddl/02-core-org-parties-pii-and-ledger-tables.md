# DDL 02: Организации (`aifina-org`), Контрагенты (`aifina-parties`), 6-табличный контур 152-ФЗ (`pii_vault_*`), Мультикнижная Главная книга (`aifina-ledger`), N-арный Клиринг, ПБУ 18/02 и Кубы СКД 2.0 (`aifina-analytics`)

> **Ось спецификации:** [S01 — Матрица паритета схем БД и RLS](../S01-database-schema-parity-and-rls-matrix.md) · [**Оверрайд 2.0**](../../00-ARCHITECTURE-OVERRIDE.md) · [**Rust ERP SDK & Pins `v2/01`**](../v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [**Universal Tax Engine `v2/02`**](../v2/02-universal-tax-engine-and-packs.md)
> **Эталонные миграции:** [0001.sql](../../examples/migrations/0001_pg19_roles_gucs_and_paired_rls_helpers.sql) · [0002.sql](../../examples/migrations/0002_ledger_dual_balance_red_storno_and_worm_triggers.sql) · [0003.sql](../../examples/migrations/0003_bitemporal_gist_open_items_and_pii_vault.sql) · [0004.sql](../../examples/migrations/0004_drift_sqlite_strict_parity_triggers.sql)
> **Нормативные источники:** [DECISIONS.md](../../DECISIONS.md), [Кластер 01 (`ADR-004`)](../../decisions/01-platform-stack-rust-and-3-contours.md), [Кластер 02 (`ADR-010..013`, `ADR-016`)](../../decisions/02-tenancy-access-licensing-and-whitelabel.md), [Кластер 03 (`ADR-017..024`)](../../decisions/03-metadata-ledger-and-zero-reposting.md), [Кластер 08 (`ADR-052`)](../../decisions/08-skd2-ux-and-1c-migration.md).

---

## 1. Организации, Справочники НСИ, `ext_identity_link`, 6-табличный `pii_vault_*` и Нумератор

Все тенантные таблицы этого модуля исполняются единым Rust-ядром через `crates/aifina-rs/crates/aifina-store-pg` (`sqlx 0.9`, PostgreSQL 19.0, 8-параметрический установщик `axioma.install_paired_force_rls(...)`: `axg_tenant + axg_scope_*` для `axioma_app` и `axg_guard_tenant + axg_guard_scope FOR ALL` для `axioma_ledger_guard`, см. [DDL 00 §4](./00-conventions-types-triggers-and-rls-templates.md)) и `crates/aifina-rs/crates/aifina-store-sqlite` (`rusqlite` + `sqlite3mc 2.7.1`, SQLite `>= 3.54`, суффикс `STRICT`, `length(id) BETWEEN 30 AND 31`, композитные внешние ключи `(org_id, <fk_id>) ON DELETE RESTRICT`). Все внутренние ключи `id` — **Префиксные ULID** (`org_`, `pty_`, `acc_`, `jrn_`, `doc_`, `tax_`, `^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$`, `TEXT COLLATE "C"`).

```mermaid
erDiagram
    core_organization ||--o{ ref_direction : "owns L3 CFO / KPP"
    core_organization ||--o{ ref_article : "owns P&L / CF articles (is_sensitive)"
    core_organization ||--o{ party_party : "owns counterparties & persons"
    party_party ||--o{ party_identifier : "SCD2 ISO-6523 (superseded_at + GiST)"
    party_party ||--o{ cat_contract : "binds settlements & FX/UE rules"
    party_party ||--o| pii_vault_subject : "isolates 152-FZ PII (0 raw PII in GL)"
    pii_vault_subject ||--o{ pii_vault_retention_hold : "event-driven Art.283 / FA / Art.89 holds"
    pii_vault_subject ||--o{ pii_vault_key : "per-subject XChaCha20 DEK (terminal DESTROYED)"
    pii_vault_subject ||--o{ pii_vault_cipher : "CORE vs OPT ciphertexts"
    pii_vault_subject ||--o{ pii_vault_blind_index : "HMAC-SHA256 SNILS/INN search"
    pii_vault_subject ||--o{ pii_vault_destruction_act : "RKN Order 179 WORM act (>=3y)"
```

### 1.1 Организации (`placement_epoch`, `write_fence_state`), ЦФО, Статьи, Контрагенты, Договоры и `ext_identity_link`

```sql
-- =============================================================================
-- 1. Организация L2 (синхронизировано с 0001.sql: фенсинг placement_epoch + монотонный period_locked_until)
-- =============================================================================
CREATE TABLE core_organization (
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    created_at              BIGINT           NOT NULL,
    name                    TEXT             NOT NULL,
    country_jurisdiction_id TEXT COLLATE "C" NOT NULL REFERENCES ref_jurisdiction (id),
    functional_currency     TEXT COLLATE "C" NOT NULL REFERENCES ref_currency (code),
    self_party_id           TEXT COLLATE "C",
    org_kind                TEXT COLLATE "C" NOT NULL DEFAULT 'LEGAL_ENTITY'
        CHECK (org_kind IN ('LEGAL_ENTITY', 'SOLE_PROPRIETOR', 'VIRTUAL_ELIMINATION')),
    tenant_account_id       TEXT COLLATE "C",             -- Ссылка на L1 холдинг / аккаунт (ADR-011)
    placement_epoch         BIGINT           NOT NULL DEFAULT 1 CHECK (placement_epoch >= 1),
    write_fence_state       TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE'
        CHECK (write_fence_state IN ('ACTIVE', 'DRAINING_FREEZE', 'MOVED_READ_ONLY', 'ARCHIVED_READ_ONLY')),
    settings                TEXT COLLATE "C" NOT NULL DEFAULT '{}' CHECK (settings::jsonb IS NOT NULL),
    period_locked_until     BIGINT,                       -- Монотонный водяной знак (снижение запрещено триггером trg_core_organization_invariants!)
    deleted_at              BIGINT,
    CHECK (org_kind <> 'VIRTUAL_ELIMINATION' OR self_party_id IS NULL)
);

-- =============================================================================
-- 2. Подразделения / ЦФО / Обособленные КПП L3 (расширение ref_direction)
-- =============================================================================
CREATE TABLE ref_direction (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    parent_id               TEXT COLLATE "C",
    hierarchy_path          TEXT COLLATE "C" NOT NULL,    -- Префиксный путь '/org_01J.../org_01K.../' без рекурсивных CTE
    name                    TEXT             NOT NULL,
    name_sort_key           TEXT COLLATE "C" NOT NULL,
    kpp                     TEXT COLLATE "C",             -- 9 цифр для обособленных подразделений (6-НДФЛ / Прибыль Прил.5)
    oktmo                   TEXT COLLATE "C",             -- 8 или 11 цифр ОКТМО муниципалитета
    is_active               BOOLEAN          NOT NULL DEFAULT TRUE,
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, parent_id) REFERENCES ref_direction (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX ref_direction_org_path_idx ON ref_direction (org_id, hierarchy_path);

-- =============================================================================
-- 3. Статьи ДДС и Доходов/Расходов с защитой чувствительности (ref_article)
-- =============================================================================
CREATE TABLE ref_article (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    name                    TEXT             NOT NULL,
    name_sort_key           TEXT COLLATE "C" NOT NULL,
    parent_path             TEXT COLLATE "C" NOT NULL,
    article_kind            TEXT COLLATE "C" NOT NULL DEFAULT 'PNL_EXP'
        CHECK (article_kind IN ('PNL_REV', 'PNL_EXP', 'CF_OP', 'CF_INV', 'CF_FIN', 'BALANCE_OTHER')),
    nu_deductible_mode      TEXT COLLATE "C" NOT NULL DEFAULT 'DEDUCTIBLE_100'
        CHECK (nu_deductible_mode IN ('DEDUCTIBLE_100', 'NORMATIVE_4PCT_FOT', 'NORMATIVE_1PCT_REV', 'NON_DEDUCTIBLE_270')),
    is_sensitive            BOOLEAN          NOT NULL DEFAULT FALSE,
    is_active               BOOLEAN          NOT NULL DEFAULT TRUE,
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id)
);
CREATE INDEX ref_article_org_sort_idx ON ref_article (org_id, name_sort_key, id);

-- =============================================================================
-- 4. Контрагенты и субъекты (party_party: иерархия папок + 0 сырых ПДн)
-- =============================================================================
CREATE TABLE party_party (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    kind                    TEXT COLLATE "C" NOT NULL
        CHECK (kind IN ('org', 'sole_proprietor', 'person', 'tax_authority', 'foreign_org', 'folder')),
    is_folder               BOOLEAN          NOT NULL DEFAULT FALSE,
    parent_id               TEXT COLLATE "C",
    hierarchy_path          TEXT COLLATE "C" NOT NULL DEFAULT '/',
    name                    TEXT             NOT NULL,    -- Для kind='person' хранит суррогат 'Физлицо #pty_01J9...' (INV-PII-ZERO-LEDGER)
    name_sort_key           TEXT COLLATE "C" NOT NULL,
    pii_subject_id          TEXT COLLATE "C",             -- FK на pii_vault_subject для person / sole_proprietor
    dedup_fingerprint       TEXT COLLATE "C",
    ext                     TEXT COLLATE "C" NOT NULL DEFAULT '{}' CHECK (ext::jsonb IS NOT NULL),
    is_active               BOOLEAN          NOT NULL DEFAULT TRUE,
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, parent_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX party_party_org_sort_idx    ON party_party (org_id, name_sort_key, id);
CREATE UNIQUE INDEX party_party_dedup_uq ON party_party (org_id, dedup_fingerprint) WHERE dedup_fingerprint IS NOT NULL;

-- =============================================================================
-- 5. Битемпоральный реестр кодов контрагента (party_identifier: superseded_at + без-сентинельный GiST, 0003.sql)
-- =============================================================================
CREATE TABLE party_identifier (
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    party_id                TEXT COLLATE "C" NOT NULL,
    scheme_id               TEXT COLLATE "C" NOT NULL REFERENCES party_identifier_scheme (id),
    value                   TEXT COLLATE "C" NOT NULL,    -- ИНН ЮЛ (10), КПП (9), ОГРН (13), ОГРНИП (15), ЭДО BoxId (2BM-...)
    source                  TEXT COLLATE "C" NOT NULL,
    valid_from              BIGINT           NOT NULL,
    valid_to                BIGINT,
    recorded_at             BIGINT           NOT NULL,
    superseded_at           BIGINT,
    superseded_by_id        TEXT COLLATE "C",
    created_at              BIGINT           NOT NULL,
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, party_id)         REFERENCES party_party      (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, superseded_by_id) REFERENCES party_identifier (org_id, id) DEFERRABLE INITIALLY DEFERRED,
    CHECK ((superseded_by_id IS NULL) = (superseded_at IS NULL)),
    CHECK (valid_to IS NULL OR valid_to > valid_from),
    CONSTRAINT excl_party_identifier_active_slice
    EXCLUDE USING gist (
        org_id WITH =,
        party_id WITH =,
        scheme_id WITH =,
        int8range(valid_from, valid_to, '[)') WITH &&
    )
    WHERE (superseded_by_id IS NULL)
);
CREATE INDEX party_identifier_lookup_idx
    ON party_identifier (org_id, scheme_id, value)
    WHERE superseded_by_id IS NULL;

-- =============================================================================
-- 6. Справочник договоров, валютных оговорок У.Е., политики DRMD-клиринга и госконтрактов ИГК (cat_contract)
-- =============================================================================
CREATE TABLE cat_contract (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    party_id                TEXT COLLATE "C" NOT NULL,
    contract_kind           TEXT COLLATE "C" NOT NULL
        CHECK (contract_kind IN (
            'BUYER', 'SUPPLIER', 'COMMISSION_PRINCIPAL', 'COMMISSION_AGENT',
            'LOAN_ISSUED', 'LOAN_RECEIVED', 'LEASE_FSBU25', 'CONSTRUCTION_PBU2', 'GOV_IGK_44_223'
        )),
    number                  TEXT             NOT NULL,
    signed_on               TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(signed_on)),
    valid_to                TEXT COLLATE "C" CHECK (valid_to IS NULL OR axioma.is_valid_iso_date(valid_to)),
    contract_currency       TEXT COLLATE "C" NOT NULL REFERENCES ref_currency (code),
    settlement_currency     TEXT COLLATE "C" NOT NULL REFERENCES ref_currency (code),
    fx_clause_mode          TEXT COLLATE "C" NOT NULL DEFAULT 'NONE'
        CHECK (fx_clause_mode IN ('NONE', 'CBR_SPOT', 'CBR_PLUS_PCT', 'FIXED_RATE', 'CORRIDOR')),
    fx_spread_bps           BIGINT           NOT NULL DEFAULT 0,
    fx_fixed_rate_nano      BIGINT,
    fx_corridor_min_nano    BIGINT,
    fx_corridor_max_nano    BIGINT,
    rematch_policy          TEXT COLLATE "C" NOT NULL DEFAULT 'OPEN_REMAINDER_ONLY'
        CHECK (rematch_policy IN ('REWIND_FULL', 'OPEN_REMAINDER_ONLY')), -- Защита сданных кварталов НДС при поздней накладной (OPUS-Z2-03)
    title_transfer_point    TEXT COLLATE "C" NOT NULL DEFAULT 'BUYER_WH'
        CHECK (title_transfer_point IN ('SELLER_WH', 'CARRIER', 'BUYER_WH')), -- Товары в пути 41.ТП на стыке кварталов (OPUS-Z6-08)
    igk_code                TEXT COLLATE "C",
    vat_agent_kvo           TEXT COLLATE "C",
    ic_partner_org_id       TEXT COLLATE "C",
    is_active               BOOLEAN          NOT NULL DEFAULT TRUE,
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, party_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX cat_contract_party_idx ON cat_contract (org_id, party_id, is_active, id);

-- =============================================================================
-- 7. Реестр внешних идентификаторов и алиасов слияния смежных систем (ADR-004, OPUS-Z5-15)
-- =============================================================================
CREATE TABLE ext_identity_link (
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    external_system         TEXT COLLATE "C" NOT NULL
        CHECK (external_system IN (
            'FLEXCRM', 'BILLIUM', 'VAULTER', 'TARIFFLER', 'AIRESTO', 'AGELTO',
            'DIADOC', 'SABY', 'ONEC_MIGRATION', 'WB_API', 'OZON_API', 'YM_API'
        )),
    entity_kind             TEXT COLLATE "C" NOT NULL,
    external_id             TEXT COLLATE "C" NOT NULL,
    external_bigint_id      BIGINT,
    internal_ulid           TEXT COLLATE "C" NOT NULL,
    superseded_by_link_id   TEXT COLLATE "C",             -- Заполняется при слиянии/разделении дублей в CRM/Billium без мутации WORM ГК!
    valid_to                BIGINT,
    created_at              BIGINT           NOT NULL,
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, superseded_by_link_id)
        REFERENCES ext_identity_link (org_id, id) DEFERRABLE INITIALLY DEFERRED
);
CREATE UNIQUE INDEX ext_identity_link_uq
    ON ext_identity_link (org_id, external_system, entity_kind, external_id)
    WHERE superseded_by_link_id IS NULL;
CREATE INDEX ext_identity_internal_idx ON ext_identity_link (org_id, entity_kind, internal_ulid);
```

---

### 1.2 Шеститабличный контур защиты ПДн 152-ФЗ с событийными холдами 402-ФЗ/НК РФ (`pii_vault_*`, `0003.sql`, `OPUS-Z1-16`, `OPUS-Z7-10..13`)

Контур `pii_vault_*` (Эталонная миграция `0003.sql` §3–§4) решает конфликт ст. 21 152-ФЗ (право на забвение) с открытыми сроками хранения по п. 4 ст. 283 НК РФ (перенос убытков), ст. 23 НК РФ (амортизируемое имущество + 4/5 лет после выбытия), ст. 89/93 НК РФ (выездная/камеральная проверка) и ст. 22.1 125-ФЗ (кадровый архив 50/75 лет):
- ключи субъекта `DEK_subject` оборачиваются корзинными ключами сроков хранения `KEK_org_ret_<YYYYQn>`, которые живут **вне бэкапов СУБД** (в KMS / отдельном `retention-keyring`), гарантируя необратимость крипто-шреддинга и в старых PITR/файловых бэкапах (`OPUS-Z7-10`);
- `AAD = org_id:subject_id:key_id:schema_v` не включает `kek_version`, позволяя переобёртывать `wrapped_dek_blob` при ротации KEK без O(N) перешифрования шифротекстов (`OPUS-Z7-13`);
- триггер `axioma.fn_guard_pii_shredding_under_legal_hold()` под ролью `axioma_ledger_guard` блокирует откат `effective_retain_until`, делает статус ключа `DESTROYED` терминальным и проверяет **полноту шреддинга** (`ERR_SHREDDING_INCOMPLETE`) при переводе субъекта в `CRYPTO_SHREDDED`.

```sql
-- =============================================================================
-- Таблица 1/6: pii_vault_subject (Жизненный цикл субъекта и открытый срок effective_retain_until)
-- =============================================================================
CREATE TABLE pii_vault_subject (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    party_id                TEXT COLLATE "C",
    subject_category        TEXT COLLATE "C" NOT NULL
        CHECK (subject_category IN ('EMPLOYEE', 'GPH_CONTRACTOR', 'SOLE_PROPRIETOR', 'B2C_CLIENT', 'CANDIDATE', 'MCHD_SIGNER')),
    vault_status            TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE'
        CHECK (vault_status IN ('ACTIVE', 'RESTRICTED_LEGAL_HOLD', 'CRYPTO_SHREDDED')),
    max_retention_basis     TEXT COLLATE "C" NOT NULL
        CHECK (max_retention_basis IN (
            'CANDIDATE_30D', 'PDN_CONSENT_3Y', 'FZ402_NK_5Y', 'PRI236_INS_6Y',
            'NK_LOSS_15Y', 'NK283_LOSS_CARRYFORWARD', 'FIXED_ASSET_5Y_POST_EXIT',
            'TAX_AUDIT_ART89_93_HOLD', 'FZ125_HR_50Y', 'FZ125_HR_75Y'
        )),
    -- NULL допустим на время открытого событийного холда (непогашенный убыток ст. 283 / активное ОС / проверка ст. 89):
    effective_retain_until  TEXT COLLATE "C" CHECK (effective_retain_until IS NULL OR axioma.is_valid_iso_date(effective_retain_until)),
    active_fz402_hold       BOOLEAN          NOT NULL DEFAULT FALSE,
    litigation_hold         BOOLEAN          NOT NULL DEFAULT FALSE,
    consent_revoked_at      BIGINT,
    shredded_at             BIGINT,
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, party_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT,
    CHECK (effective_retain_until IS NOT NULL OR active_fz402_hold OR litigation_hold),
    CHECK (
        (vault_status = 'CRYPTO_SHREDDED' AND shredded_at IS NOT NULL AND effective_retain_until IS NOT NULL
            AND NOT active_fz402_hold AND NOT litigation_hold)
        OR (vault_status <> 'CRYPTO_SHREDDED' AND shredded_at IS NULL)
    )
);

-- =============================================================================
-- Таблица 2/6: pii_vault_retention_hold (Событийные законные удержания: ст. 283, выбытие ОС, ст. 89/93, OPUS-Z7-11)
-- =============================================================================
CREATE TABLE pii_vault_retention_hold (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    subject_id                  TEXT COLLATE "C" NOT NULL,
    hold_basis                  TEXT COLLATE "C" NOT NULL
        CHECK (hold_basis IN (
            'NK283_LOSS_CARRYFORWARD', 'FIXED_ASSET_5Y_POST_EXIT',
            'TAX_AUDIT_ART89_93_HOLD', 'LITIGATION_HOLD'
        )),
    hold_ref_id                 TEXT COLLATE "C" NOT NULL,
    retain_years_after_release  INTEGER          NOT NULL DEFAULT 5 CHECK (retain_years_after_release BETWEEN 0 AND 75),
    opened_at                   BIGINT           NOT NULL,
    released_at                 BIGINT,
    UNIQUE (org_id, subject_id, hold_basis, hold_ref_id),
    FOREIGN KEY (org_id, subject_id) REFERENCES pii_vault_subject (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- Таблица 3/6: pii_vault_key (По-субъектные 256-bit DEK XChaCha20-Poly1305; DESTROYED строго терминален!)
-- =============================================================================
CREATE TABLE pii_vault_key (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    subject_id              TEXT COLLATE "C" NOT NULL,
    key_slot                TEXT COLLATE "C" NOT NULL CHECK (key_slot IN ('CORE_STATUTORY_DEK', 'OPT_OPERATIONAL_DEK')),
    kek_version             INTEGER          NOT NULL CHECK (kek_version >= 1),
    wrapped_dek_blob        BYTEA,
    dek_sha256_hex          TEXT COLLATE "C" NOT NULL CHECK (dek_sha256_hex ~ '^[0-9a-f]{64}$'),
    key_state               TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE' CHECK (key_state IN ('ACTIVE', 'DESTROYED')),
    created_at              BIGINT           NOT NULL,
    destroyed_at            BIGINT,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, subject_id, key_slot),
    FOREIGN KEY (org_id, subject_id) REFERENCES pii_vault_subject (org_id, id) ON DELETE RESTRICT,
    CHECK (
        (key_state = 'ACTIVE'    AND wrapped_dek_blob IS NOT NULL AND destroyed_at IS NULL)
        OR (key_state = 'DESTROYED' AND wrapped_dek_blob IS NULL  AND destroyed_at IS NOT NULL)
    )
);

-- =============================================================================
-- Таблица 4/6: pii_vault_cipher (Контейнеры AEAD XChaCha20-Poly1305, AAD = org_id:subject_id:key_id:schema_v)
-- =============================================================================
CREATE TABLE pii_vault_cipher (
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    subject_id              TEXT COLLATE "C" NOT NULL,
    key_id                  TEXT COLLATE "C" NOT NULL,
    cipher_slot             TEXT COLLATE "C" NOT NULL CHECK (cipher_slot IN ('CORE_PII', 'OPERATIONAL_PII')),
    cipher_alg              TEXT COLLATE "C" NOT NULL DEFAULT 'XChaCha20-Poly1305',
    nonce_24b               BYTEA            CHECK (nonce_24b IS NULL OR octet_length(nonce_24b) = 24),
    aad_context             TEXT COLLATE "C" NOT NULL,
    ciphertext_blob         BYTEA,
    updated_at              BIGINT           NOT NULL,
    UNIQUE (org_id, subject_id, cipher_slot),
    FOREIGN KEY (org_id, subject_id) REFERENCES pii_vault_subject (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, key_id)     REFERENCES pii_vault_key     (org_id, id) ON DELETE RESTRICT,
    CHECK ((nonce_24b IS NULL) = (ciphertext_blob IS NULL))
);

-- =============================================================================
-- Таблица 5/6: pii_vault_blind_index (Слепые индексы HMAC-SHA256; удаляются при шреддинге)
-- =============================================================================
CREATE TABLE pii_vault_blind_index (
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    subject_id              TEXT COLLATE "C" NOT NULL,
    field_kind              TEXT COLLATE "C" NOT NULL
        CHECK (field_kind IN ('INN_FL_12', 'SNILS_11', 'PHONE_E164', 'EMAIL_NORM', 'PASSPORT_HASH')),
    bik_version             INTEGER          NOT NULL CHECK (bik_version >= 1),
    hmac_sha256_hex         TEXT COLLATE "C" NOT NULL CHECK (hmac_sha256_hex ~ '^[0-9a-f]{64}$'),
    created_at              BIGINT           NOT NULL,
    UNIQUE (org_id, field_kind, hmac_sha256_hex),
    FOREIGN KEY (org_id, subject_id) REFERENCES pii_vault_subject (org_id, id) ON DELETE CASCADE
);

-- =============================================================================
-- Таблица 6/6: pii_vault_destruction_act (+ алиас VIEW pii_destruction_act; WORM Приказ РКН № 179 >= 3 лет)
-- =============================================================================
CREATE TABLE pii_vault_destruction_act (
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    act_number              TEXT COLLATE "C" NOT NULL,
    subject_id              TEXT COLLATE "C" NOT NULL,
    destroyed_slot          TEXT COLLATE "C" NOT NULL CHECK (destroyed_slot IN ('OPT_OPERATIONAL_DEK', 'ALL_SUBJECT_KEYS')),
    destroyed_key_sha256    TEXT COLLATE "C" NOT NULL CHECK (destroyed_key_sha256 ~ '^[0-9a-f]{64}$'),
    destruction_reason_code TEXT COLLATE "C" NOT NULL
        CHECK (destruction_reason_code IN ('CONSENT_REVOKED_21_5', 'PURPOSE_ACHIEVED_21_4', 'RETENTION_EXPIRED')),
    ispdn_identifier        TEXT             NOT NULL DEFAULT 'AiFina-ISPDn-v2',
    destruction_method      TEXT             NOT NULL DEFAULT 'Cryptographic key destruction (XChaCha20-Poly1305 DEK zeroization) + blind index purge',
    executed_by_actor_id    TEXT COLLATE "C" NOT NULL,
    ukep_signature_id       TEXT COLLATE "C",
    vaulter_pdfa_node_ref   TEXT COLLATE "C",
    retain_act_until        TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(retain_act_until)),
    created_at              BIGINT           NOT NULL,
    UNIQUE (org_id, act_number),
    FOREIGN KEY (org_id, subject_id) REFERENCES pii_vault_subject (org_id, id) ON DELETE RESTRICT
);

CREATE OR REPLACE VIEW pii_destruction_act
    WITH (security_invoker = true)
    AS SELECT * FROM pii_vault_destruction_act;
```

---

### 1.3 Бездырочный нумератор `doc_number_sequence` (с DR-водяным знаком) и шапка `doc_header` (`ADR-017`, `OPUS-Z7-06`)

```sql
CREATE TABLE doc_number_sequence (
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    doc_type                TEXT COLLATE "C" NOT NULL,    -- 'UPD' | 'INVOICE_VAT' | 'PKO' | 'RKO' | 'PAYMENT_ORDER'
    fiscal_year             INTEGER          NOT NULL CHECK (fiscal_year BETWEEN 2000 AND 2100),
    node_subprefix          TEXT COLLATE "C" NOT NULL DEFAULT 'MAIN',
    prefix_pattern          TEXT COLLATE "C" NOT NULL,
    pad_width               INTEGER          NOT NULL DEFAULT 6 CHECK (pad_width BETWEEN 1 AND 12),
    last_number             BIGINT           NOT NULL DEFAULT 0 CHECK (last_number >= 0), -- При выходе из DR подтягивается до max(local, external_seen) из cp_runtime_authority_ledger!
    updated_at              BIGINT           NOT NULL,
    UNIQUE (org_id, doc_type, fiscal_year, node_subprefix)
);

CREATE TABLE doc_header (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    doc_type                TEXT COLLATE "C" NOT NULL,
    status                  TEXT COLLATE "C" NOT NULL DEFAULT 'DRAFT'
        CHECK (status IN ('DRAFT', 'POSTED', 'REVERSED', 'SUPERSEDED_BY_ADJUSTMENT')),
    number                  TEXT COLLATE "C",             -- Строго NULL в DRAFT; заполняется перед переходом в POSTED
    edo_received_on         TEXT COLLATE "C" CHECK (edo_received_on IS NULL OR axioma.is_valid_iso_date(edo_received_on)),
    doc_signed_on           TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(doc_signed_on)),
    economic_date           TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(economic_date)),
    party_id                TEXT COLLATE "C",
    contract_id             TEXT COLLATE "C",
    direction_id            TEXT COLLATE "C",
    currency                TEXT COLLATE "C" NOT NULL REFERENCES ref_currency (code),
    total_minor             BIGINT           NOT NULL DEFAULT 0,
    total_tax_minor         BIGINT           NOT NULL DEFAULT 0,
    tax_calculation_id      TEXT COLLATE "C",
    posting_group_id        TEXT COLLATE "C",
    draft_revision          BIGINT           NOT NULL DEFAULT 1,
    origin                  TEXT COLLATE "C" NOT NULL,
    ext                     TEXT COLLATE "C" NOT NULL DEFAULT '{}' CHECK (ext::jsonb IS NOT NULL),
    created_by              TEXT COLLATE "C" NOT NULL,
    created_at              BIGINT           NOT NULL,
    posted_at               BIGINT,
    posted_by               TEXT COLLATE "C",
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, party_id)     REFERENCES party_party   (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, contract_id)  REFERENCES cat_contract  (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, direction_id) REFERENCES ref_direction (org_id, id) ON DELETE RESTRICT,
    CHECK ((status = 'DRAFT' AND number IS NULL AND posted_at IS NULL AND posted_by IS NULL)
        OR (status <> 'DRAFT' AND number IS NOT NULL AND posted_at IS NOT NULL AND posted_by IS NOT NULL))
);
CREATE UNIQUE INDEX doc_header_org_type_num_uq ON doc_header (org_id, doc_type, number) WHERE number IS NOT NULL;
CREATE INDEX doc_header_org_econ_date_idx      ON doc_header (org_id, economic_date, id);
```

---

## 2. Мультикнижная Главная книга (`RSBU / MGMT / MGMT_ELIM`), `fin_journal_corr_pair`, `fin_storno_ceiling` и N-арный Клиринг (`0002..0004.sql`)

```mermaid
erDiagram
    fin_account_version ||--o{ fin_journal_line : "classifies (94n + 001..012 + 000.OB)"
    fin_journal_entry ||--|| fin_entry_seal : "seals batch (I1a + I1b)"
    fin_journal_entry ||--|{ fin_journal_line : "contains 2..9000 balanced legs"
    fin_journal_entry ||--o{ fin_journal_corr_pair : "captures exact Dr<->Cr pairs"
    fin_journal_line ||--o| fin_storno_ceiling : "locks O(1) I3 storno cap"
    fin_dimension_set ||--o{ fin_journal_line : "deduplicates dims 5..N via BLAKE3"
    fin_open_item ||--o{ fin_settlement_leg : "applies signed 4-tuple deltas"
    fin_settlement_batch ||--|{ fin_settlement_leg : "clears N-ary AR/AP & 76.AB/76.BA"
    fin_month_close_run ||--o{ tax_deferred_balance_snap : "3-channel PBU 18/02 (121n)"
    fin_month_close_run ||--o{ tax_deferred_item_snap : "ASSET vs LIABILITY TD & LR alloc"
```

### 2.1 План счетов РСБУ 94н + Забаланс `001..012` + Мост `000.OB` (`fin_account_version`, `0002/0003.sql`)

```sql
CREATE TABLE fin_account_version (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    account_id                  TEXT COLLATE "C" NOT NULL,
    code                        TEXT COLLATE "C" NOT NULL, -- '01.01'..'99.09', '46.02', '001'..'011', '000.OB', '000.BAL', '000.UNM', '000.LEGACY_1C'
    name_i18n                   TEXT COLLATE "C" NOT NULL CHECK (name_i18n::jsonb IS NOT NULL),
    parent_path                 TEXT COLLATE "C" NOT NULL,
    account_class               TEXT COLLATE "C" NOT NULL CHECK (account_class IN ('balance', 'off_balance')),
    account_kind                TEXT COLLATE "C" NOT NULL
        CHECK (account_kind IN ('active', 'passive', 'active_passive', 'suspense', 'off_balance', 'off_balance_bridge')),
    is_postable                 BOOLEAN          NOT NULL, -- FALSE на синтетических группах 60, 62, 76, 90, 91, 99!
    disallow_negative_balance   BOOLEAN          NOT NULL DEFAULT FALSE,
    is_tax_tracked_nu           BOOLEAN          NOT NULL DEFAULT FALSE,
    fx_reval_mode               TEXT COLLATE "C" NOT NULL DEFAULT 'none'
        CHECK (fx_reval_mode IN (
            'none', 'monetary_spot', 'monetary_deferred_nu', 'contract_driven',
            'net_foreign_investment', 'non_monetary_historical'
        )), -- 'contract_driven' делегирует режим переоценки валюты и У.Е. на fin_open_item / cat_contract (OPUS-Z2-06)!
    pbu18_category              TEXT COLLATE "C" NOT NULL DEFAULT 'excluded',
    subkonto_schema             TEXT COLLATE "C" NOT NULL DEFAULT '{}' CHECK (subkonto_schema::jsonb IS NOT NULL),
    valid_from                  TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(valid_from)),
    valid_to                    TEXT COLLATE "C" CHECK (valid_to IS NULL OR axioma.is_valid_iso_date(valid_to)),
    recorded_at                 BIGINT           NOT NULL,
    superseded_at               BIGINT,
    superseded_by_id            TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, account_id)       REFERENCES fin_account         (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, superseded_by_id) REFERENCES fin_account_version (org_id, id) DEFERRABLE INITIALLY DEFERRED,
    CHECK ((superseded_by_id IS NULL) = (superseded_at IS NULL)),
    CHECK (valid_to IS NULL OR valid_to > valid_from),
    CHECK (
        (account_kind = 'off_balance_bridge' AND code = '000.OB' AND account_class = 'off_balance' AND is_postable = TRUE)
        OR (account_kind <> 'off_balance_bridge' AND code <> '000.OB')
    ),
    CONSTRAINT excl_fin_account_version_active_slice
    EXCLUDE USING gist (
        org_id WITH =,
        account_id WITH =,
        daterange(axioma.parse_iso_date(valid_from), axioma.parse_iso_date(valid_to), '[)') WITH &&
    )
    WHERE (superseded_by_id IS NULL)
);
```

### 2.2 Универсальный Журнал `fin_journal_entry`, `fin_entry_seal`, `fin_dimension_set`, Строки `fin_journal_line`, Пары `fin_journal_corr_pair` и Потолок `fin_storno_ceiling` (`0002.sql`)

```sql
-- =============================================================================
-- 1. Шапка проводки Мультикнижного Журнала (WORM, storno_scope, 10 мостов сверки, печать fin_entry_seal)
-- =============================================================================
CREATE TABLE fin_journal_entry (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    seal_entry_id           TEXT COLLATE "C" NOT NULL CHECK (seal_entry_id = id),
    book_code               TEXT COLLATE "C" NOT NULL DEFAULT 'RSBU'
        CHECK (book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')),
    posting_group_id        TEXT COLLATE "C" NOT NULL CHECK (posting_group_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    recon_bridge_code       TEXT COLLATE "C" NOT NULL DEFAULT 'IDENTICAL'
        CHECK (recon_bridge_code IN (
            'IDENTICAL', 'VAT_EXTRACTION_BRIDGE', 'TIMING_ACCRUAL_DIFF',
            'VALUATION_POLICY_DIFF', 'SCOPE_MGMT_ONLY', 'TAX_NON_DEDUCTIBLE_PERM',
            'CURRENT_PROFIT_TAX', 'TAX_TEMPORARY_DIFF', 'INTERCOMPANY_ELIMINATION',
            'PRIOR_PERIOD_RESTATEMENT_84'
        )),
    entry_kind              TEXT COLLATE "C" NOT NULL DEFAULT 'regular'
        CHECK (entry_kind IN (
            'regular', 'storno', 'settlement_clearing', 'settlement_reclass',
            'fx_revaluation', 'cost_adjustment', 'month_close', 'year_reformation',
            'opening_balance', 'vgo_elimination'
        )),
    storno_mode             TEXT COLLATE "C" NOT NULL DEFAULT 'red_negative'
        CHECK (storno_mode IN ('red_negative', 'counter_entry')),
    storno_scope            TEXT COLLATE "C"
        CHECK (storno_scope IS NULL OR storno_scope IN ('full', 'partial')), -- Разделяет частичное сторно и полное сторно остатка (OPUS-Z1-04)!
    is_red_storno           BOOLEAN          NOT NULL DEFAULT FALSE,
    reversal_of_id          TEXT COLLATE "C",
    document_id             TEXT COLLATE "C",
    close_run_id            TEXT COLLATE "C",
    -- 5-мерный вектор дат (ADR-022, строгие ISO календарные даты без UTC-дрейфа T09):
    economic_date           TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(economic_date)),
    edo_received_on         TEXT COLLATE "C" CHECK (edo_received_on IS NULL OR axioma.is_valid_iso_date(edo_received_on)),
    doc_signed_on           TEXT COLLATE "C" CHECK (doc_signed_on IS NULL OR axioma.is_valid_iso_date(doc_signed_on)),
    occurred_on             TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(occurred_on)),
    posting_period          TEXT COLLATE "C" NOT NULL
        CHECK (posting_period ~ '^[0-9]{4}-(0[1-9]|1[0-2])$' AND posting_period = substring(occurred_on, 1, 7)),
    tax_period_nu           TEXT COLLATE "C",
    vat_period              TEXT COLLATE "C",
    vat_sheet_kind          TEXT COLLATE "C"
        CHECK (vat_sheet_kind IS NULL OR vat_sheet_kind IN ('main', 'additional_sheet')),
    -- Обязательные поля журнала crates/aifina-rs/crates/aifina-ledger:
    posted_at               BIGINT           NOT NULL,
    posted_by               TEXT COLLATE "C" NOT NULL,
    origin                  TEXT COLLATE "C" NOT NULL,
    description             TEXT             NOT NULL,
    idempotency_key         TEXT COLLATE "C",
    sequence                BIGINT           NOT NULL CHECK (sequence >= 1),
    group_count             BIGINT           NOT NULL DEFAULT 1 CHECK (group_count >= 1),
    request_hash            TEXT COLLATE "C" NOT NULL,
    functional_currency     TEXT COLLATE "C" NOT NULL REFERENCES ref_currency (code),
    classification_version  BIGINT           NOT NULL DEFAULT 1,
    exact_emissions         TEXT COLLATE "C" NOT NULL DEFAULT '[]' CHECK (exact_emissions::jsonb IS NOT NULL),
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, id, book_code),
    UNIQUE (org_id, book_code, sequence),
    FOREIGN KEY (org_id, reversal_of_id, book_code) REFERENCES fin_journal_entry (org_id, id, book_code) ON DELETE RESTRICT,
    CHECK (
        (entry_kind = 'storno' AND reversal_of_id IS NOT NULL AND storno_scope IS NOT NULL
            AND ((storno_mode = 'red_negative' AND is_red_storno = TRUE)
              OR (storno_mode = 'counter_entry' AND is_red_storno = FALSE)))
        OR
        (entry_kind <> 'storno' AND reversal_of_id IS NULL AND storno_scope IS NULL AND is_red_storno = FALSE)
    )
);
CREATE UNIQUE INDEX fin_entry_idempotency_uq
    ON fin_journal_entry (org_id, book_code, idempotency_key)
    WHERE idempotency_key IS NOT NULL;
CREATE UNIQUE INDEX fin_entry_full_storno_once_uq
    ON fin_journal_entry (org_id, book_code, reversal_of_id)
    WHERE entry_kind = 'storno' AND storno_scope = 'full' AND reversal_of_id IS NOT NULL;
CREATE INDEX fin_entry_org_book_period_idx ON fin_journal_entry (org_id, book_code, posting_period, occurred_on, id);
CREATE INDEX fin_entry_posting_group_idx   ON fin_journal_entry (org_id, posting_group_id);

CREATE TABLE fin_entry_seal (
    org_id                  TEXT COLLATE "C" NOT NULL,
    entry_id                TEXT COLLATE "C" NOT NULL,
    sealed_at               BIGINT           NOT NULL,
    PRIMARY KEY (org_id, entry_id),
    FOREIGN KEY (org_id, entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT
);
ALTER TABLE fin_journal_entry
    ADD CONSTRAINT fk_fin_entry_requires_seal
    FOREIGN KEY (org_id, seal_entry_id) REFERENCES fin_entry_seal (org_id, entry_id)
    DEFERRABLE INITIALLY DEFERRED;

-- =============================================================================
-- 2. Дедуплицированный кортеж аналитических субконто 5..N на BLAKE3 (без OPEN_ITEM для сохранения низкой кардинальности!)
-- =============================================================================
CREATE TABLE fin_dimension_set (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    canonical_blake3_hex    TEXT COLLATE "C" NOT NULL CHECK (canonical_blake3_hex ~ '^[0-9a-f]{64}$'),
    dims_jcs                TEXT COLLATE "C" NOT NULL CHECK (dims_jcs::jsonb IS NOT NULL),
    dim_count               INTEGER          NOT NULL CHECK (dim_count BETWEEN 1 AND 16),
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, canonical_blake3_hex)
);

CREATE TABLE fin_dimension_set_entry (
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    dimension_set_id        TEXT COLLATE "C" NOT NULL,
    dim_type_code           TEXT COLLATE "C" NOT NULL,    -- 'ITEM' | 'WAREHOUSE' | 'COST_LOT' | 'FA_ASSET' | 'MP_CABINET' | 'CST_OBJECT'
    target_ulid             TEXT COLLATE "C" NOT NULL CHECK (target_ulid ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    PRIMARY KEY (org_id, dimension_set_id, dim_type_code),
    FOREIGN KEY (org_id, dimension_set_id) REFERENCES fin_dimension_set (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX fin_dim_entry_reverse_lookup_idx ON fin_dimension_set_entry (org_id, dim_type_code, target_ulid, dimension_set_id);

-- =============================================================================
-- 3. Строки проводок Главной книги fin_journal_line (0 физических колонок ПР/ВР, open_item_id, 9 кодов tax_diff_code)
-- =============================================================================
CREATE TABLE fin_journal_line (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    entry_id                TEXT COLLATE "C" NOT NULL,
    book_code               TEXT COLLATE "C" NOT NULL CHECK (book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')),
    line_no                 BIGINT           NOT NULL CHECK (line_no BETWEEN 1 AND 9000),
    side                    TEXT COLLATE "C" NOT NULL CHECK (side IN ('debit', 'credit')),
    account_version_id      TEXT COLLATE "C" NOT NULL,
    currency                TEXT COLLATE "C" NOT NULL REFERENCES ref_currency (code),
    amount_minor            BIGINT           NOT NULL CHECK (amount_minor BETWEEN -999999999999999 AND 999999999999999),
    base_amount_minor       BIGINT           NOT NULL CHECK (base_amount_minor BETWEEN -999999999999999 AND 999999999999999),
    nu_amount_minor         BIGINT           NOT NULL DEFAULT 0 CHECK (nu_amount_minor BETWEEN -999999999999999 AND 999999999999999),
    qty_micro               BIGINT           NOT NULL DEFAULT 0 CHECK (qty_micro BETWEEN -999999999999999 AND 999999999999999),
    -- 4 горячих слота субконто + BLAKE3 Dimension Set + прямая трасса открытой позиции open_item_id (OPUS-Z2-13):
    party_id                TEXT COLLATE "C",
    contract_id             TEXT COLLATE "C",
    direction_id            TEXT COLLATE "C",
    article_id              TEXT COLLATE "C",
    dimension_set_id        TEXT COLLATE "C",
    open_item_id            TEXT COLLATE "C",
    is_red_storno           BOOLEAN          NOT NULL DEFAULT FALSE,
    storno_of_line_id       TEXT COLLATE "C",
    recon_bridge_code       TEXT COLLATE "C" NOT NULL DEFAULT 'IDENTICAL'
        CHECK (recon_bridge_code IN (
            'IDENTICAL', 'VAT_EXTRACTION_BRIDGE', 'TIMING_ACCRUAL_DIFF',
            'VALUATION_POLICY_DIFF', 'SCOPE_MGMT_ONLY', 'TAX_NON_DEDUCTIBLE_PERM',
            'CURRENT_PROFIT_TAX', 'TAX_TEMPORARY_DIFF', 'INTERCOMPANY_ELIMINATION',
            'PRIOR_PERIOD_RESTATEMENT_84'
        )),
    pbu18_origin            TEXT COLLATE "C" NOT NULL DEFAULT 'pnl_99'
        CHECK (pbu18_origin IN ('pnl_99', 'oci_83', 'equity_84')),
    tax_diff_code           TEXT COLLATE "C"
        CHECK (tax_diff_code IS NULL OR tax_diff_code IN (
            'PERM_ART270_NONDED', 'PERM_ART264_CAP_EXCESS', 'PERM_ART54_PRIOR_YEAR_RATE',
            'PERM_ART251_EXEMPT', 'PERM_ART251_INCOME_EXEMPT_NEG', 'STRUCT_VAT_EXTRACTION',
            'TEMP_CARRYING_DIFF', 'TEMP_LOSS_283', 'RATE_CHANGE_REMEASURE'
        )),
    tax_calculation_id      TEXT COLLATE "C",
    is_sensitive_entry      BOOLEAN          NOT NULL DEFAULT FALSE,
    ext                     TEXT COLLATE "C" NOT NULL DEFAULT '{}' CHECK (ext::jsonb IS NOT NULL),
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, entry_id, line_no),
    FOREIGN KEY (org_id, entry_id, book_code) REFERENCES fin_journal_entry   (org_id, id, book_code) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, account_version_id)  REFERENCES fin_account_version (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, party_id)            REFERENCES party_party         (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, contract_id)         REFERENCES cat_contract        (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, direction_id)        REFERENCES ref_direction       (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, article_id)          REFERENCES ref_article         (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, dimension_set_id)    REFERENCES fin_dimension_set   (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, storno_of_line_id)   REFERENCES fin_journal_line    (org_id, id) ON DELETE RESTRICT,
    -- Любая красная нога (включая отрицательные ноги внутри 4-ногого settlement_reclass) обязана ссылаться на оригинал:
    CHECK (NOT is_red_storno OR storno_of_line_id IS NOT NULL),
    -- Знаковая полярность по всем 4 хранимым мерам включая qty_micro (ADR-020, OPUS-Z1-18):
    CHECK (
        (NOT is_red_storno AND amount_minor >= 0 AND base_amount_minor >= 0 AND nu_amount_minor >= 0 AND qty_micro >= 0
            AND (base_amount_minor > 0 OR nu_amount_minor > 0 OR amount_minor > 0 OR qty_micro > 0))
        OR
        (is_red_storno AND amount_minor <= 0 AND base_amount_minor <= 0 AND nu_amount_minor <= 0 AND qty_micro <= 0
            AND (base_amount_minor < 0 OR nu_amount_minor < 0 OR amount_minor < 0 OR qty_micro < 0))
    )
);
CREATE INDEX fin_line_account_covering_idx
    ON fin_journal_line (org_id, book_code, account_version_id, side)
    INCLUDE (base_amount_minor, nu_amount_minor, party_id, contract_id, direction_id, article_id);
CREATE INDEX fin_line_party_contract_idx ON fin_journal_line (org_id, book_code, party_id, contract_id) WHERE party_id IS NOT NULL;
CREATE INDEX fin_line_storno_target_idx  ON fin_journal_line (org_id, storno_of_line_id) WHERE storno_of_line_id IS NOT NULL;

-- =============================================================================
-- 4. Явные пары корреспонденции Дт<->Кт fin_journal_corr_pair (питают rpt_rollup_corr_month и Приказ 62н, OPUS-Z8-17/18)
-- =============================================================================
CREATE TABLE fin_journal_corr_pair (
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    entry_id                TEXT COLLATE "C" NOT NULL,
    pair_no                 INTEGER          NOT NULL CHECK (pair_no BETWEEN 1 AND 9000),
    book_code               TEXT COLLATE "C" NOT NULL CHECK (book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')),
    debit_line_no           BIGINT           NOT NULL,
    credit_line_no          BIGINT           NOT NULL,
    debit_account_ver_id    TEXT COLLATE "C" NOT NULL,
    credit_account_ver_id   TEXT COLLATE "C" NOT NULL,
    base_amount_minor       BIGINT           NOT NULL CHECK (base_amount_minor BETWEEN -999999999999999 AND 999999999999999 AND base_amount_minor <> 0),
    nu_amount_minor         BIGINT           NOT NULL DEFAULT 0 CHECK (nu_amount_minor BETWEEN -999999999999999 AND 999999999999999),
    is_intra_synthetic      BOOLEAN          NOT NULL DEFAULT FALSE, -- TRUE для 62.ГУ<->62.01, 46.02<->62.01 (схлопывается в синтетической ОСВ и косвенном ДДС, OPUS-Z8-18)
    is_sensitive_entry      BOOLEAN          NOT NULL DEFAULT FALSE,
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (org_id, entry_id, pair_no),
    FOREIGN KEY (org_id, entry_id, book_code)      REFERENCES fin_journal_entry   (org_id, id, book_code) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, entry_id, debit_line_no)  REFERENCES fin_journal_line    (org_id, entry_id, line_no) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, entry_id, credit_line_no) REFERENCES fin_journal_line    (org_id, entry_id, line_no) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, debit_account_ver_id)     REFERENCES fin_account_version (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, credit_account_ver_id)    REFERENCES fin_account_version (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 5. Строковый O(1) потолок сторно fin_storno_ceiling (REVOKE INSERT, UPDATE, DELETE FROM axioma_app; мутируется axioma_ledger_guard!)
-- =============================================================================
CREATE TABLE fin_storno_ceiling (
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    orig_line_id            TEXT COLLATE "C" NOT NULL,
    book_code               TEXT COLLATE "C" NOT NULL CHECK (book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')),
    cum_amount_minor        BIGINT           NOT NULL DEFAULT 0 CHECK (cum_amount_minor >= 0),
    cum_base_minor          BIGINT           NOT NULL DEFAULT 0 CHECK (cum_base_minor >= 0),
    cum_nu_minor            BIGINT           NOT NULL DEFAULT 0 CHECK (cum_nu_minor >= 0),
    cum_qty_micro           BIGINT           NOT NULL DEFAULT 0 CHECK (cum_qty_micro >= 0),
    updated_at              BIGINT           NOT NULL,
    PRIMARY KEY (org_id, orig_line_id),
    FOREIGN KEY (org_id, orig_line_id) REFERENCES fin_journal_line (org_id, id) ON DELETE RESTRICT
);

CREATE OR REPLACE VIEW fin_posting_line
    WITH (security_invoker = true)
    AS SELECT * FROM fin_journal_line;
```

---

### 2.3 N-арный Клиринг (`fin_open_item`, `fin_settlement_batch`, `fin_settlement_leg`), Замки периода (`fin_period_lock`, `tax_period_lock`), ПБУ 18/02 (`OPUS-Z2-08/09`), ст. 170 НК РФ и Кубы СКД 2.0

Физический контракт налогового замка определён в [v2/02 §2](../v2/02-universal-tax-engine-and-packs.md). Статусы закрытия квартала в SQL-примере описывают проекцию для GL (физическое имя проекции в P3.3 — `fin_tax_period_lock`). Для P3.4 последний leg с номером expected_legs финализирует batch. Составной отложенный FK требует эту строку к commit, а уникальные номера, проверка количества и запрет UPDATE/DELETE фиксируют полный состав. UNALLOCATION один раз инвертирует все четыре дельты исходных ног.

```sql
-- =============================================================================
-- 1. Открытые позиции расчётов 60/62/76 и НДС с авансов 76.АВ/76.ВА (4-компонентный закрывающий CHECK, 0003.sql)
-- Прямой UPDATE балансовых колонок отозван у axioma_app; дельты вносятся строго через fin_settlement_leg под axioma_ledger_guard!
-- =============================================================================
CREATE TABLE fin_open_item (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    book_code                   TEXT COLLATE "C" NOT NULL DEFAULT 'RSBU' CHECK (book_code IN ('RSBU', 'MGMT')),
    item_kind                   TEXT COLLATE "C" NOT NULL
        CHECK (item_kind IN (
            'AR_INVOICE', 'AR_ADVANCE', 'AP_BILL', 'AP_ADVANCE',
            'AR_CREDIT_MEMO', 'AP_DEBIT_MEMO', 'AR_OVERPAYMENT', 'AP_OVERPAYMENT'
        )),
    party_id                    TEXT COLLATE "C" NOT NULL,
    contract_id                 TEXT COLLATE "C" NOT NULL,
    agency_principal_party_id   TEXT COLLATE "C", -- Обособляет агентские позиции 76.09 комитента от собственных 60/62 (OPUS-Z2-16)!
    source_document_id          TEXT COLLATE "C" NOT NULL,
    source_entry_id             TEXT COLLATE "C" NOT NULL,
    economic_date               TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(economic_date)),
    currency                    TEXT COLLATE "C" NOT NULL REFERENCES ref_currency (code),
    fx_settlement_mode          TEXT COLLATE "C" NOT NULL DEFAULT 'NONE'
        CHECK (fx_settlement_mode IN ('NONE', 'MONETARY_SPOT', 'ADVANCE_HISTORICAL_LOCKED', 'UE_CONTRACT_RATE')),
    orig_amount_minor           BIGINT           NOT NULL CHECK (orig_amount_minor > 0),
    open_amount_minor           BIGINT           NOT NULL CHECK (open_amount_minor >= 0 AND open_amount_minor <= orig_amount_minor),
    orig_bu_base_minor          BIGINT           NOT NULL CHECK (orig_bu_base_minor >= 0),
    open_bu_base_minor          BIGINT           NOT NULL CHECK (open_bu_base_minor >= 0 AND open_bu_base_minor <= orig_bu_base_minor),
    orig_nu_base_minor          BIGINT           NOT NULL CHECK (orig_nu_base_minor >= 0),
    open_nu_base_minor          BIGINT           NOT NULL CHECK (open_nu_base_minor >= 0 AND open_nu_base_minor <= orig_nu_base_minor),
    -- These two account codes instantiate the RU profile. Production resolves the
    -- advance-VAT role from the pinned CoA version for this organization and book.
    vat_rate_code               TEXT COLLATE "C", -- Сохраняет историческую ставку аванса ('20/120', '22/122', '5/105', '7/107', '18/118')
    vat_subaccount_code         TEXT COLLATE "C" CHECK (vat_subaccount_code IS NULL OR vat_subaccount_code IN ('76.АВ', '76.ВА')),
    orig_vat_minor              BIGINT           NOT NULL DEFAULT 0 CHECK (orig_vat_minor >= 0),
    open_vat_minor              BIGINT           NOT NULL DEFAULT 0 CHECK (open_vat_minor >= 0 AND open_vat_minor <= orig_vat_minor),
    advance_vat_invoice_id      TEXT COLLATE "C", -- Пополняет строку 5б УПД 5.03 и графу 11а Книги продаж!
    status                      TEXT COLLATE "C" NOT NULL DEFAULT 'OPEN'
        CHECK (status IN ('OPEN', 'CLEARED', 'WRITTEN_OFF')),
    created_at                  BIGINT           NOT NULL,
    updated_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, party_id)                  REFERENCES party_party       (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, contract_id)               REFERENCES cat_contract      (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, agency_principal_party_id) REFERENCES party_party       (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, source_entry_id)           REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT,
    CHECK (
        (item_kind = 'AR_ADVANCE' AND (orig_vat_minor = 0 OR (vat_subaccount_code IS NOT NULL AND vat_subaccount_code = '76.АВ')))
        OR (item_kind = 'AP_ADVANCE' AND (orig_vat_minor = 0 OR (vat_subaccount_code IS NOT NULL AND vat_subaccount_code = '76.ВА')))
        OR (item_kind NOT IN ('AR_ADVANCE', 'AP_ADVANCE') AND vat_subaccount_code IS NULL AND orig_vat_minor = 0 AND open_vat_minor = 0)
    ),
    -- 4-компонентный телескопический замок 0 зависших копеек в валюте, БУ, НУ и НДС (OPUS-Z2-04/07):
    CHECK (
        (open_amount_minor = 0 AND open_vat_minor = 0 AND open_bu_base_minor = 0 AND open_nu_base_minor = 0 AND status <> 'OPEN')
        OR (open_amount_minor > 0 AND status = 'OPEN')
    )
);
CREATE INDEX fin_open_item_active_fifo_idx
    ON fin_open_item (org_id, book_code, party_id, contract_id, item_kind, economic_date, id)
    WHERE status = 'OPEN';

ALTER TABLE fin_journal_line
    ADD CONSTRAINT fk_fin_journal_line_open_item
    FOREIGN KEY (org_id, open_item_id) REFERENCES fin_open_item (org_id, id) ON DELETE RESTRICT;

-- =============================================================================
-- 2. N-арный клиринговый пакет fin_settlement_batch + fin_settlement_leg + VIEW fin_settlement_allocation (0003.sql, OPUS-Z2-04/07/16)
-- Покрывает 1:N, N:1, N:M, трёхсторонний зачёт ст. 410 ГК РФ, УКД, списание и явный UNALLOCATION перед сторно!
-- =============================================================================
CREATE TABLE fin_settlement_batch (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    book_code               TEXT COLLATE "C" NOT NULL CHECK (book_code IN ('RSBU', 'MGMT')),
    batch_kind              TEXT COLLATE "C" NOT NULL DEFAULT 'CLEARING'
        CHECK (batch_kind IN ('CLEARING', 'TRIPARTITE_NETTING', 'UKD_ADJUSTMENT', 'UNALLOCATION', 'WRITE_OFF')),
    allocation_mode         TEXT COLLATE "C" NOT NULL
        CHECK (allocation_mode IN ('direct_on_pay', 'clearing_entry', 'retro_reclass', 'tripartite_410gk', 'unallocation_storno')),
    expected_legs           INTEGER NOT NULL CHECK (expected_legs BETWEEN 1 AND 1000),
    reversal_of_batch_id    TEXT COLLATE "C",
    clearing_entry_id       TEXT COLLATE "C" NOT NULL,
    vat_deduction_entry_id  TEXT COLLATE "C",
    fx_realized_entry_id    TEXT COLLATE "C",
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    CHECK ((batch_kind = 'UNALLOCATION') = (reversal_of_batch_id IS NOT NULL)),
    CHECK ((batch_kind = 'UNALLOCATION') = (allocation_mode = 'unallocation_storno')),
    CHECK (reversal_of_batch_id IS NULL OR reversal_of_batch_id <> id),
    UNIQUE (org_id, reversal_of_batch_id),
    FOREIGN KEY (org_id, reversal_of_batch_id)   REFERENCES fin_settlement_batch (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, clearing_entry_id)      REFERENCES fin_journal_entry    (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, vat_deduction_entry_id) REFERENCES fin_journal_entry    (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, fx_realized_entry_id)   REFERENCES fin_journal_entry    (org_id, id) ON DELETE RESTRICT
);

CREATE TABLE fin_settlement_leg (
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    batch_id                TEXT COLLATE "C" NOT NULL,
    leg_no                  INTEGER          NOT NULL CHECK (leg_no BETWEEN 1 AND 1000),
    open_item_id            TEXT COLLATE "C" NOT NULL,
    leg_role                TEXT COLLATE "C" NOT NULL CHECK (leg_role IN ('DEBIT_OBLIGATION', 'CREDIT_SETTLEMENT')),
    delta_amount_minor      BIGINT           NOT NULL CHECK (delta_amount_minor <> 0),
    delta_bu_base_minor     BIGINT           NOT NULL,
    delta_nu_base_minor     BIGINT           NOT NULL,
    delta_vat_minor         BIGINT           NOT NULL DEFAULT 0,
    created_at              BIGINT           NOT NULL,
    CHECK (delta_amount_minor BETWEEN -999999999999999 AND 999999999999999),
    CHECK (delta_bu_base_minor BETWEEN -999999999999999 AND 999999999999999),
    CHECK (delta_nu_base_minor BETWEEN -999999999999999 AND 999999999999999),
    CHECK (delta_vat_minor BETWEEN -999999999999999 AND 999999999999999),
    CHECK ((delta_amount_minor > 0 AND delta_bu_base_minor >= 0 AND delta_nu_base_minor >= 0 AND delta_vat_minor >= 0)
        OR (delta_amount_minor < 0 AND delta_bu_base_minor <= 0 AND delta_nu_base_minor <= 0 AND delta_vat_minor <= 0)),
    UNIQUE (org_id, batch_id, leg_no),
    UNIQUE (org_id, batch_id, open_item_id),
    FOREIGN KEY (org_id, batch_id)     REFERENCES fin_settlement_batch (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, open_item_id) REFERENCES fin_open_item        (org_id, id) ON DELETE RESTRICT
);
ALTER TABLE fin_settlement_batch ADD CONSTRAINT fk_batch_requires_last_leg
    FOREIGN KEY (org_id, id, expected_legs) REFERENCES fin_settlement_leg (org_id, batch_id, leg_no)
    DEFERRABLE INITIALLY DEFERRED;


CREATE OR REPLACE VIEW fin_settlement_allocation
    WITH (security_invoker = true)
AS
SELECT
    b.id, b.org_id, b.book_code,
    inv.open_item_id             AS invoice_item_id,
    adv.open_item_id             AS advance_item_id,
    b.allocation_mode,
    ABS(inv.delta_amount_minor)  AS allocated_amount_minor,
    ABS(inv.delta_bu_base_minor) AS allocated_bu_base_minor,
    ABS(adv.delta_vat_minor)     AS allocated_vat_minor,
    b.clearing_entry_id, b.vat_deduction_entry_id, b.fx_realized_entry_id, b.created_at
FROM fin_settlement_batch b
JOIN fin_settlement_leg inv ON inv.org_id = b.org_id AND inv.batch_id = b.id AND inv.leg_role = 'DEBIT_OBLIGATION'
JOIN fin_settlement_leg adv ON adv.org_id = b.org_id AND adv.batch_id = b.id AND adv.leg_role = 'CREDIT_SETTLEMENT'
WHERE b.expected_legs = 2;

-- =============================================================================
-- 3. Многомерные замки fin_period_lock + fin_tax_period_lock. Допуски fin_soft_post_admission
-- и fin_period_reopen_approval и проверки их эпох показаны в 0002/0004.
-- Проверяются под FOR SHARE триггером trg_fin_entry_period_lock_guard; BFO_APPROVED_SEALED и CAMERAL_CLOSED_SEALED неотменяемы!
-- =============================================================================
CREATE TABLE fin_period_lock (
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    book_code                   TEXT COLLATE "C" NOT NULL CHECK (book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')),
    period_id                   TEXT COLLATE "C" NOT NULL CHECK (period_id ~ '^[0-9]{4}-(0[1-9]|1[0-2])$'),
    lock_status                 TEXT COLLATE "C" NOT NULL DEFAULT 'OPEN'
        CHECK (lock_status IN ('OPEN', 'SOFT_CLOSED', 'HARD_CLOSED', 'BFO_APPROVED_SEALED')),
    lock_epoch                  BIGINT           NOT NULL DEFAULT 1 CHECK (lock_epoch >= 1),
    dual_control_reopen_token   TEXT COLLATE "C", -- Обязателен для переоткрытия HARD_CLOSED -> OPEN/SOFT_CLOSED
    updated_by                  TEXT COLLATE "C" NOT NULL,
    updated_at                  BIGINT           NOT NULL,
    PRIMARY KEY (org_id, book_code, period_id)
);

CREATE TABLE fin_tax_period_lock (
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    tax_regime                  TEXT COLLATE "C" NOT NULL
        CHECK (tax_regime IN ('VAT', 'PROFIT_TAX', 'USN', 'NDFL_RSV', 'PROPERTY_LAND_TRANSPORT')),
    period_id                   TEXT COLLATE "C" NOT NULL CHECK (period_id ~ '^[0-9]{4}-(0[1-9]|1[0-2]|Q[1-4]|Y)$'),
    lock_status                 TEXT COLLATE "C" NOT NULL DEFAULT 'OPEN'
        CHECK (lock_status IN ('OPEN', 'DECLARATION_FILED', 'CAMERAL_CLOSED_SEALED')),
    base_snapshot_id            TEXT COLLATE "C",
    lock_epoch                  BIGINT           NOT NULL DEFAULT 1 CHECK (lock_epoch >= 1),
    updated_by                  TEXT COLLATE "C" NOT NULL,
    updated_at                  BIGINT           NOT NULL,
    CHECK (lock_status = 'OPEN' OR (base_snapshot_id IS NOT NULL AND length(trim(base_snapshot_id)) > 0)),
    PRIMARY KEY (org_id, tax_regime, period_id)
);

-- =============================================================================
-- 4. Идемпотентный журнал прогонов MonthCloseDAG (с закреплённой эпохой лицензии и остатком тождества ПБУ 18 <= ceil(k/2))
-- =============================================================================
CREATE TABLE fin_month_close_run (
    id                              TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                          TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    book_code                       TEXT COLLATE "C" NOT NULL CHECK (book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')),
    posting_period                  TEXT COLLATE "C" NOT NULL CHECK (posting_period ~ '^[0-9]{4}-(0[1-9]|1[0-2])$'),
    is_year_reformation             BOOLEAN          NOT NULL DEFAULT FALSE,
    license_admission_epoch         BIGINT           NOT NULL DEFAULT 1, -- Проверяется один раз на старте, защищая прогон от обрыва на шаге 17/36 (OPUS-Z7-15)!
    input_fingerprint               TEXT COLLATE "C" NOT NULL,
    superseded_run_id               TEXT COLLATE "C",
    precheck_36_report_jcs          TEXT COLLATE "C" NOT NULL DEFAULT '{}',
    -- Тождество п. 20 ПБУ 18/02 агрегатно на прогоне (OPUS-Z2-09/10): k независимо округлённых слагаемых тождества (распределение единого налога по бюджетам не увеличивает k) дают |residual| <= ceil(k / 2):
    pbu18_rounded_terms_count       INTEGER          NOT NULL CHECK (pbu18_rounded_terms_count >= 0),
    pbu18_identity_residual_minor   BIGINT           NOT NULL DEFAULT 0
        CHECK (ABS(pbu18_identity_residual_minor) <= ((pbu18_rounded_terms_count + 1) / 2)),
    status                          TEXT COLLATE "C" NOT NULL
        CHECK (status IN ('RUNNING', 'SUCCEEDED', 'SUPERSEDED', 'FAILED_ROLLED_BACK')),
    started_at                      BIGINT           NOT NULL,
    completed_at                    BIGINT,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, superseded_run_id) REFERENCES fin_month_close_run (org_id, id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX fin_month_close_active_succeeded_uq
    ON fin_month_close_run (org_id, book_code, posting_period)
    WHERE status = 'SUCCEEDED';

-- =============================================================================
-- 5. Снапшот 3-канального балансового ПБУ 18/02 (Приказ Минфина № 121н: «Агрегат первым, Largest-Remainder вниз», OPUS-Z2-08..10)
-- =============================================================================
CREATE TABLE tax_deferred_balance_snap (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    close_run_id                TEXT COLLATE "C" NOT NULL,
    posting_period              TEXT COLLATE "C" NOT NULL,
    pbu18_category              TEXT COLLATE "C" NOT NULL,
    pbu18_origin                TEXT COLLATE "C" NOT NULL CHECK (pbu18_origin IN ('pnl_99', 'oci_83', 'equity_84')),
    carrying_bu_minor           BIGINT           NOT NULL,
    carrying_nu_minor           BIGINT           NOT NULL,
    taxable_td_sum_minor        BIGINT           NOT NULL DEFAULT 0 CHECK (taxable_td_sum_minor >= 0),    -- Сумма положительных td_signed (ОНО 77) без внутрикатегорийного сальдирования
    deductible_td_sum_minor     BIGINT           NOT NULL DEFAULT 0 CHECK (deductible_td_sum_minor >= 0), -- Модуль отрицательных td_signed (ОНА 09)
    profit_tax_rate_num         BIGINT           NOT NULL CHECK (profit_tax_rate_num >= 0),
    profit_tax_rate_den         BIGINT           NOT NULL CHECK (profit_tax_rate_den > 0),
    target_ona_09_minor         BIGINT           NOT NULL CHECK (target_ona_09_minor >= 0), -- Округляется 1 раз на агрегате и распределяется вниз по объектам через MoneyAllocation!
    target_ono_77_minor         BIGINT           NOT NULL CHECK (target_ono_77_minor >= 0),
    delta_ona_09_minor          BIGINT           NOT NULL, -- Проводится через CumulativeTargetPoster (target - balance)
    delta_ono_77_minor          BIGINT           NOT NULL,
    rate_change_remeasure_minor BIGINT           NOT NULL DEFAULT 0, -- Переоценка входящих 09/77 при смене ставки (20%->25%, ИТ 5%->25%, OPUS-Z2-10)
    posted_entry_id             TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, close_run_id, pbu18_category, pbu18_origin, profit_tax_rate_num, profit_tax_rate_den),
    FOREIGN KEY (org_id, close_run_id)    REFERENCES fin_month_close_run (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, posted_entry_id) REFERENCES fin_journal_entry   (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 5a. Пообъектный снапшот временных разниц 09/77 с учётом класса баланса ASSET vs LIABILITY / CONTRA_ASSET (OPUS-Z2-08, OPUS-Z2-09)
-- Исправляет инверсию знака обязательств: для PROVISION_96 или LEASE_LIABILITY превышение БУ над НУ (BU > NU)
-- даёт closing_td_minor = NU - BU < 0 -> вычитаемую временную разницу (ОНА 09), а НЕ ОНО 77!
-- =============================================================================
CREATE TABLE tax_deferred_item_snap (
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    close_run_id            TEXT COLLATE "C" NOT NULL,
    pbu18_category          TEXT COLLATE "C" NOT NULL,
    pbu18_origin            TEXT COLLATE "C" NOT NULL CHECK (pbu18_origin IN ('pnl_99', 'oci_83', 'equity_84')),
    profit_tax_rate_num     BIGINT NOT NULL CHECK (profit_tax_rate_num >= 0),
    profit_tax_rate_den     BIGINT NOT NULL CHECK (profit_tax_rate_den > 0),
    object_kind             TEXT COLLATE "C" NOT NULL
        CHECK (object_kind IN (
            'FA_ASSET', 'LEASE_ROU', 'LEASE_LIABILITY', 'OPEN_ITEM_FX', 'DOUBTFUL_DEBT',
            'WIP_CONTRACT_PBU2', 'LOSS_LOT_283', 'PROVISION_96', 'INVENTORY_LOT', 'CESSION_LOSS_LOT'
        )),
    balance_nature          TEXT COLLATE "C" NOT NULL
        CHECK (balance_nature IN ('ASSET', 'LIABILITY', 'CONTRA_ASSET')),
    object_ulid             TEXT COLLATE "C" NOT NULL CHECK (object_ulid ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    carrying_bu_minor       BIGINT           NOT NULL,
    carrying_nu_minor       BIGINT           NOT NULL,
    opening_td_minor        BIGINT           NOT NULL DEFAULT 0,
    originated_td_minor     BIGINT           NOT NULL DEFAULT 0,
    settled_td_minor        BIGINT           NOT NULL DEFAULT 0,
    closing_td_minor        BIGINT           NOT NULL, -- > 0 налогооблагаемая ВР (ОНО 77), < 0 вычитаемая ВР (ОНА 09)
    deferred_tax_minor      BIGINT           NOT NULL, -- Доля target_ono_77 / -target_ona_09 после Largest-Remainder MoneyAllocation (Σ объектов === агрегат!)
    source_document_id      TEXT COLLATE "C",
    created_at              BIGINT           NOT NULL,
    UNIQUE (org_id, close_run_id, pbu18_category, pbu18_origin, profit_tax_rate_num, profit_tax_rate_den, object_kind, object_ulid),
    FOREIGN KEY (org_id, close_run_id) REFERENCES fin_month_close_run (org_id, id) ON DELETE RESTRICT,
    CHECK (opening_td_minor + originated_td_minor - settled_td_minor = closing_td_minor),
    CHECK (
        closing_td_minor = CASE
            WHEN balance_nature = 'ASSET' THEN carrying_bu_minor - carrying_nu_minor
            ELSE carrying_nu_minor - carrying_bu_minor
        END
    )
);
CREATE INDEX tax_deferred_item_object_idx ON tax_deferred_item_snap (org_id, object_kind, object_ulid, close_run_id);

-- =============================================================================
-- 5b. Квартальный WORM-снапшот пропорции раздельного учёта НДС и барьера 5% (п. 4 ст. 170 НК РФ, OPUS-Z2-15)
-- =============================================================================
CREATE TABLE tax_vat_170_proportion_snap (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    close_run_id                TEXT COLLATE "C" NOT NULL,
    vat_period                  TEXT COLLATE "C" NOT NULL CHECK (vat_period ~ '^[0-9]{4}-Q[1-4]$'),
    taxable_revenue_minor       BIGINT           NOT NULL CHECK (taxable_revenue_minor >= 0),
    exempt_revenue_149_minor    BIGINT           NOT NULL CHECK (exempt_revenue_149_minor >= 0),
    direct_exempt_cost_minor    BIGINT           NOT NULL CHECK (direct_exempt_cost_minor >= 0),
    allocated_ohr_exempt_minor  BIGINT           NOT NULL CHECK (allocated_ohr_exempt_minor >= 0),
    total_aggregate_cost_minor  BIGINT           NOT NULL CHECK (total_aggregate_cost_minor >= 0),
    exempt_cost_share_ppm       BIGINT           NOT NULL CHECK (exempt_cost_share_ppm BETWEEN 0 AND 1000000),
    barrier_5pct_passed         BOOLEAN          NOT NULL
        CHECK (total_aggregate_cost_minor = 0 OR barrier_5pct_passed =
            ((direct_exempt_cost_minor::numeric + allocated_ohr_exempt_minor) * 100
              <= total_aggregate_cost_minor::numeric * 5)), -- точная граница; ppm только для отчёта
    mixed_pool_vat_19_minor     BIGINT           NOT NULL DEFAULT 0 CHECK (mixed_pool_vat_19_minor >= 0),
    deductible_6802_minor       BIGINT           NOT NULL DEFAULT 0 CHECK (deductible_6802_minor >= 0),
    capitalized_cost_minor      BIGINT           NOT NULL DEFAULT 0 CHECK (capitalized_cost_minor >= 0),
    posted_entry_id             TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, close_run_id, vat_period),
    FOREIGN KEY (org_id, close_run_id) REFERENCES fin_month_close_run (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, posted_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT,
    CHECK (NOT barrier_5pct_passed OR capitalized_cost_minor = 0),
    CHECK (deductible_6802_minor + capitalized_cost_minor = mixed_pool_vat_19_minor)
);

-- =============================================================================
-- 6. Бездырочный водяной знак rpt_rollup_watermark и кубы СКД 2.0 (xid8 / pg_snapshot_xmin + XOR-дайджест, OPUS-Z8-16..18)
-- =============================================================================
CREATE TABLE rpt_rollup_watermark (
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE CASCADE,
    book_code                   TEXT COLLATE "C" NOT NULL CHECK (book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')),
    safe_snapshot_xmin_xid8     BIGINT           NOT NULL DEFAULT 0, -- В PG 19: pg_snapshot_xmin(pg_current_snapshot()) исключает потерю out-of-order sequence коммитов!
    materialized_max_seq        BIGINT           NOT NULL DEFAULT 0, -- В SQLite STRICT: монотонный sequence под BEGIN IMMEDIATE
    consumed_entries_xor_hex    TEXT COLLATE "C" NOT NULL DEFAULT '0000000000000000000000000000000000000000000000000000000000000000',
    updated_at                  BIGINT           NOT NULL,
    PRIMARY KEY (org_id, book_code)
);

CREATE TABLE rpt_rollup_account_day (
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE CASCADE,
    book_code               TEXT COLLATE "C" NOT NULL,
    occurred_on             TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(occurred_on)),
    account_version_id      TEXT COLLATE "C" NOT NULL,
    is_sensitive_slice      BOOLEAN          NOT NULL,
    debit_turnover_minor    BIGINT           NOT NULL DEFAULT 0,
    credit_turnover_minor   BIGINT           NOT NULL DEFAULT 0,
    nu_debit_minor          BIGINT           NOT NULL DEFAULT 0,
    nu_credit_minor         BIGINT           NOT NULL DEFAULT 0,
    watermark_seq           BIGINT           NOT NULL,
    updated_at              BIGINT           NOT NULL,
    PRIMARY KEY (org_id, book_code, occurred_on, account_version_id, is_sensitive_slice)
);

CREATE TABLE rpt_rollup_analytic_month (
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE CASCADE,
    book_code               TEXT COLLATE "C" NOT NULL,
    posting_period          TEXT COLLATE "C" NOT NULL,
    account_version_id      TEXT COLLATE "C" NOT NULL,
    analytic_slice_blake3   TEXT COLLATE "C" NOT NULL,
    party_id                TEXT COLLATE "C",
    contract_id             TEXT COLLATE "C",
    direction_id            TEXT COLLATE "C",
    article_id              TEXT COLLATE "C",
    dimension_set_id        TEXT COLLATE "C",
    is_sensitive_slice      BOOLEAN          NOT NULL,
    opening_signed_minor    BIGINT           NOT NULL DEFAULT 0,
    debit_turnover_minor    BIGINT           NOT NULL DEFAULT 0,
    credit_turnover_minor   BIGINT           NOT NULL DEFAULT 0,
    closing_signed_minor    BIGINT           NOT NULL DEFAULT 0,
    qty_opening_micro       BIGINT           NOT NULL DEFAULT 0,
    qty_in_micro            BIGINT           NOT NULL DEFAULT 0,
    qty_out_micro           BIGINT           NOT NULL DEFAULT 0,
    watermark_seq           BIGINT           NOT NULL,
    updated_at              BIGINT           NOT NULL,
    PRIMARY KEY (org_id, book_code, posting_period, account_version_id, analytic_slice_blake3)
);

-- Питается детерминированно СТРОГО из fin_journal_corr_pair (0 эвристического N:M cross-join, OPUS-Z8-17/18):
CREATE TABLE rpt_rollup_corr_month (
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE CASCADE,
    book_code               TEXT COLLATE "C" NOT NULL,
    posting_period          TEXT COLLATE "C" NOT NULL,
    debit_account_ver_id    TEXT COLLATE "C" NOT NULL,
    credit_account_ver_id   TEXT COLLATE "C" NOT NULL,
    is_intra_synthetic      BOOLEAN          NOT NULL DEFAULT FALSE,
    is_sensitive_slice      BOOLEAN          NOT NULL,
    corr_amount_minor       BIGINT           NOT NULL DEFAULT 0,
    watermark_seq           BIGINT           NOT NULL,
    updated_at              BIGINT           NOT NULL,
    PRIMARY KEY (org_id, book_code, posting_period, debit_account_ver_id, credit_account_ver_id, is_intra_synthetic, is_sensitive_slice)
);
```
