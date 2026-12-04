# DDL 02: Организации, НСИ, контур 152-ФЗ (`pii_vault_*`), Мультикнижная Главная книга, Клиринг и Кубы отчётности

> **Ось спецификации:** [S01 — Матрица паритета схем БД и RLS](../S01-database-schema-parity-and-rls-matrix.md)
> **Нормативные источники:** [DECISIONS.md](../../DECISIONS.md), [Кластер 01 (`ADR-004`)](../../decisions/01-platform-stack-rust-and-3-contours.md), [Кластер 02 (`ADR-010..013`, `ADR-016`)](../../decisions/02-tenancy-access-licensing-and-whitelabel.md), [Кластер 03 (`ADR-017..024`)](../../decisions/03-metadata-ledger-and-zero-reposting.md), [Кластер 08 (`ADR-052`)](../../decisions/08-skd2-ux-and-1c-migration.md).

---

## 1. Организации, Справочники НСИ, `ext_identity_link`, `pii_vault_*` и Нумератор

Все тенантные таблицы этого модуля в PostgreSQL 19.0 защищены парной политикой `axg_tenant AS RESTRICTIVE` + `axg_scope_* AS PERMISSIVE` (`ENABLE + FORCE ROW LEVEL SECURITY`), а в SQLite 3 создаются с модификатором `STRICT` и композитными внешними ключами `(org_id, <fk_id>)` с политикой `ON DELETE RESTRICT` (шаблоны `DDL 00` — см. хаб [S01](../S01-database-schema-parity-and-rls-matrix.md)).

```mermaid
erDiagram
    core_organization ||--o{ ref_direction : "owns L3 CFO / KPP"
    core_organization ||--o{ ref_article : "owns P&L / CF articles (is_sensitive)"
    core_organization ||--o{ party_party : "owns counterparties & persons"
    party_party ||--o{ party_identifier : "SCD2 ISO-6523 (INN/KPP/EGRUL/EDO)"
    party_party ||--o{ cat_contract : "binds settlements & FX rules"
    party_party ||--o| pii_vault_subject : "isolates 152-FZ PII (0 raw PII in GL)"
    pii_vault_subject ||--o{ pii_vault_key : "per-subject XChaCha20 DEK"
    pii_vault_subject ||--o{ pii_vault_cipher : "CORE vs OPT ciphertexts"
    pii_vault_subject ||--o{ pii_vault_blind_index : "HMAC-SHA256 SNILS/INN search"
    pii_vault_subject ||--o{ pii_destruction_act : "RKN Order 179 WORM act (>=3y)"
```

### 1.1 Организации, ЦФО, Статьи, Контрагенты, Договоры и `ext_identity_link`

```sql
-- =============================================================================
-- 1. Организация L2 (расширение живой core_organization из CoreSchemaModule)
-- =============================================================================
CREATE TABLE core_organization (
    id                      TEXT COLLATE "C" PRIMARY KEY, -- 26-char ULID
    created_at              BIGINT           NOT NULL,
    name                    TEXT             NOT NULL,
    country_jurisdiction_id TEXT COLLATE "C" NOT NULL REFERENCES ref_jurisdiction (id),
    functional_currency     TEXT COLLATE "C" NOT NULL REFERENCES ref_currency (code),
    self_party_id           TEXT COLLATE "C",
    org_kind                TEXT COLLATE "C" NOT NULL DEFAULT 'LEGAL_ENTITY'
        CHECK (org_kind IN ('LEGAL_ENTITY', 'SOLE_PROPRIETOR', 'VIRTUAL_ELIMINATION')),
    tenant_account_id       TEXT COLLATE "C",             -- Ссылка на L1 холдинг (ADR-011)
    settings                TEXT             NOT NULL DEFAULT '{}',
    period_locked_until     BIGINT,
    deleted_at              BIGINT,
    CHECK (org_kind <> 'VIRTUAL_ELIMINATION' OR self_party_id IS NULL)
);

-- =============================================================================
-- 2. Подразделения / ЦФО / Обособленные КПП L3 (расширение ref_direction)
-- =============================================================================
CREATE TABLE ref_direction (
    id                      TEXT COLLATE "C" NOT NULL,
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    parent_id               TEXT COLLATE "C",
    hierarchy_path          TEXT COLLATE "C" NOT NULL,    -- Префиксный путь '/01J.../01K.../' без рекурсивных CTE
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
    id                      TEXT COLLATE "C" NOT NULL,
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    name                    TEXT             NOT NULL,
    name_sort_key           TEXT COLLATE "C" NOT NULL,
    parent_path             TEXT COLLATE "C" NOT NULL,
    article_kind            TEXT COLLATE "C" NOT NULL DEFAULT 'PNL_EXP'
        CHECK (article_kind IN ('PNL_REV', 'PNL_EXP', 'CF_OP', 'CF_INV', 'CF_FIN', 'BALANCE_OTHER')),
    nu_deductible_mode      TEXT COLLATE "C" NOT NULL DEFAULT 'DEDUCTIBLE_100'
        CHECK (nu_deductible_mode IN ('DEDUCTIBLE_100', 'NORMATIVE_4PCT_FOT', 'NORMATIVE_1PCT_REV', 'NON_DEDUCTIBLE_270')),
    is_sensitive            BOOLEAN          NOT NULL DEFAULT FALSE, -- Скрывает обе ноги проводки от линейного бухгалтера (ADR-012)
    is_active               BOOLEAN          NOT NULL DEFAULT TRUE,
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id)
);
CREATE INDEX ref_article_org_sort_idx ON ref_article (org_id, name_sort_key, id);

-- =============================================================================
-- 4. Контрагенты и субъекты (расширение party_party: иерархия папок + 0 сырых ПДн)
-- =============================================================================
CREATE TABLE party_party (
    id                      TEXT COLLATE "C" NOT NULL,
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    kind                    TEXT COLLATE "C" NOT NULL
        CHECK (kind IN ('org', 'sole_proprietor', 'person', 'tax_authority', 'foreign_org', 'folder')),
    is_folder               BOOLEAN          NOT NULL DEFAULT FALSE,
    parent_id               TEXT COLLATE "C",
    hierarchy_path          TEXT COLLATE "C" NOT NULL DEFAULT '/',
    name                    TEXT             NOT NULL,    -- Для kind='person' хранит суррогат 'Физлицо #01J9...' (INV-PII-ZERO-LEDGER)
    name_sort_key           TEXT COLLATE "C" NOT NULL,
    pii_subject_id          TEXT COLLATE "C",             -- FK на pii_vault_subject для person / sole_proprietor
    dedup_fingerprint       TEXT COLLATE "C",             -- Защита от дублей карточек по ИНН+КПП
    ext                     TEXT             NOT NULL DEFAULT '{}',
    is_active               BOOLEAN          NOT NULL DEFAULT TRUE,
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, parent_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX party_party_org_sort_idx  ON party_party (org_id, name_sort_key, id);
CREATE UNIQUE INDEX party_party_dedup_uq ON party_party (org_id, dedup_fingerprint) WHERE dedup_fingerprint IS NOT NULL;

-- =============================================================================
-- 5. Битемпоральный реестр государственных и ЭДО-кодов контрагента (party_identifier)
-- =============================================================================
CREATE TABLE party_identifier (
    id                      TEXT COLLATE "C" PRIMARY KEY,
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    party_id                TEXT COLLATE "C" NOT NULL,
    scheme_id               TEXT COLLATE "C" NOT NULL REFERENCES party_identifier_scheme (id),
    value                   TEXT COLLATE "C" NOT NULL,    -- ИНН ЮЛ (10), КПП (9), ОГРН (13), ОГРНИП (15), ЭДО BoxId (2BM-...)
    source                  TEXT COLLATE "C" NOT NULL,
    valid_from              BIGINT           NOT NULL,
    valid_to                BIGINT,
    recorded_at             BIGINT           NOT NULL,
    superseded_by_id        TEXT COLLATE "C" REFERENCES party_identifier (id),
    created_at              BIGINT           NOT NULL,
    FOREIGN KEY (org_id, party_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT,
    CHECK (valid_to IS NULL OR valid_to > valid_from)
);
CREATE INDEX party_identifier_lookup_idx
    ON party_identifier (org_id, scheme_id, value)
    WHERE superseded_by_id IS NULL;

-- =============================================================================
-- 6. Справочник договоров, валютных оговорок У.Е. и госконтрактов ИГК (cat_contract)
-- =============================================================================
CREATE TABLE cat_contract (
    id                      TEXT COLLATE "C" NOT NULL,
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    party_id                TEXT COLLATE "C" NOT NULL,
    contract_kind           TEXT COLLATE "C" NOT NULL
        CHECK (contract_kind IN (
            'BUYER', 'SUPPLIER', 'COMMISSION_PRINCIPAL', 'COMMISSION_AGENT',
            'LOAN_ISSUED', 'LOAN_RECEIVED', 'LEASE_FSBU25', 'CONSTRUCTION_PBU2', 'GOV_IGK_44_223'
        )),
    number                  TEXT             NOT NULL,
    signed_on               TEXT COLLATE "C" NOT NULL,    -- YYYY-MM-DD
    valid_to                TEXT COLLATE "C",
    contract_currency       TEXT COLLATE "C" NOT NULL REFERENCES ref_currency (code),
    settlement_currency     TEXT COLLATE "C" NOT NULL REFERENCES ref_currency (code),
    fx_clause_mode          TEXT COLLATE "C" NOT NULL DEFAULT 'NONE'
        CHECK (fx_clause_mode IN ('NONE', 'CBR_SPOT', 'CBR_PLUS_PCT', 'FIXED_RATE', 'CORRIDOR')),
    fx_spread_bps           BIGINT           NOT NULL DEFAULT 0, -- Надбавка ЦБ + p% (не входит в базу НДС при постоплате п.4 ст.153 НК)
    fx_fixed_rate_nano      BIGINT,
    fx_corridor_min_nano    BIGINT,
    fx_corridor_max_nano    BIGINT,
    igk_code                TEXT COLLATE "C",             -- 20-25 значный ИГК госконтракта (ADR-069)
    vat_agent_kvo           TEXT COLLATE "C",             -- КВО 06 / 41..44 / 58..61 для налогового агента ст. 161 НК
    ic_partner_org_id       TEXT COLLATE "C",             -- Зеркальная организация внутри периметра ВГО холдинга (ADR-016)
    is_active               BOOLEAN          NOT NULL DEFAULT TRUE,
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, party_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX cat_contract_party_idx ON cat_contract (org_id, party_id, is_active, id);

-- =============================================================================
-- 7. Реестр внешних идентификаторов смежных систем (ADR-004: 0 кастинга ULID <-> UUIDv7)
-- =============================================================================
CREATE TABLE ext_identity_link (
    id                      TEXT COLLATE "C" PRIMARY KEY, -- 26-char ULID
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    external_system         TEXT COLLATE "C" NOT NULL
        CHECK (external_system IN (
            'FLEXCRM', 'BILLIUM', 'VAULTER', 'TARIFFLER', 'AIRESTO', 'AGELTO',
            'DIADOC', 'SABY', 'ONEC_MIGRATION', 'WB_API', 'OZON_API', 'YM_API'
        )),
    entity_kind             TEXT COLLATE "C" NOT NULL,    -- 'party' | 'contract' | 'document' | 'item' | 'employee'
    external_id             TEXT COLLATE "C" NOT NULL,    -- UUIDv7 / UUIDv4 / 1C Ref GUID / текстовый ключ
    external_bigint_id      BIGINT,                       -- Нативный BIGINT из billium_document_legal.id
    internal_ulid           TEXT COLLATE "C" NOT NULL,    -- Внутренний 26-символьный ULID целевой таблицы AiFina
    created_at              BIGINT           NOT NULL,
    UNIQUE (org_id, external_system, entity_kind, external_id)
);
CREATE INDEX ext_identity_internal_idx
    ON ext_identity_link (org_id, entity_kind, internal_ulid);
```

---

### 1.2 Пятитабличный контур защиты персональных данных 152-ФЗ (`pii_vault_*`, `ADR-013`, `ADR-036`)

```sql
-- =============================================================================
-- 1. Карточка субъекта ПДн и машина состояний удержания (402-ФЗ / НК / 125-ФЗ vs 152-ФЗ)
-- =============================================================================
CREATE TABLE pii_vault_subject (
    id                      TEXT COLLATE "C" NOT NULL,
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    party_id                TEXT COLLATE "C",             -- Опциональная связь с party_party (kind='person' | 'sole_proprietor')
    subject_category        TEXT COLLATE "C" NOT NULL
        CHECK (subject_category IN ('EMPLOYEE', 'GPH_CONTRACTOR', 'SOLE_PROPRIETOR', 'B2C_CLIENT', 'CANDIDATE', 'MCHD_SIGNER')),
    vault_status            TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE'
        CHECK (vault_status IN ('ACTIVE', 'RESTRICTED_LEGAL_HOLD', 'CRYPTO_SHREDDED')),
    max_retention_basis     TEXT COLLATE "C" NOT NULL
        CHECK (max_retention_basis IN (
            'CANDIDATE_30D', 'PDN_CONSENT_3Y', 'FZ402_NK_5Y', 'PRI236_INS_6Y',
            'NK_LOSS_15Y', 'FZ125_HR_50Y', 'FZ125_HR_75Y'
        )),
    effective_retain_until  TEXT COLLATE "C" NOT NULL,    -- YYYY-MM-DD (не уничтожать до истечения максимального основания!)
    active_fz402_hold       BOOLEAN          NOT NULL DEFAULT FALSE,
    litigation_hold         BOOLEAN          NOT NULL DEFAULT FALSE,
    consent_revoked_at      BIGINT,
    shredded_at             BIGINT,
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, party_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT,
    CHECK (
        (vault_status = 'CRYPTO_SHREDDED' AND shredded_at IS NOT NULL AND NOT active_fz402_hold AND NOT litigation_hold)
        OR (vault_status <> 'CRYPTO_SHREDDED' AND shredded_at IS NULL)
    )
);

-- =============================================================================
-- 2. Конвертные ключи субъекта (индивидуальные 256-bit DEK под KEK_org)
-- =============================================================================
CREATE TABLE pii_vault_key (
    id                      TEXT COLLATE "C" NOT NULL,
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    subject_id              TEXT COLLATE "C" NOT NULL,
    key_slot                TEXT COLLATE "C" NOT NULL
        CHECK (key_slot IN ('CORE_STATUTORY_DEK', 'OPT_OPERATIONAL_DEK')),
    kek_version             INTEGER          NOT NULL CHECK (kek_version >= 1),
    wrapped_dek_blob        BYTEA,                        -- В SQLite: BLOB; зануляется (NULL) при крипто-шреддинге!
    dek_sha256_hex          TEXT COLLATE "C" NOT NULL,    -- Необратимый отпечаток ключа для Акта РКН № 179
    key_state               TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE'
        CHECK (key_state IN ('ACTIVE', 'DESTROYED')),
    created_at              BIGINT           NOT NULL,
    destroyed_at            BIGINT,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, subject_id, key_slot),
    FOREIGN KEY (org_id, subject_id) REFERENCES pii_vault_subject (org_id, id) ON DELETE RESTRICT,
    CHECK (
        (key_state = 'ACTIVE'    AND wrapped_dek_blob IS NOT NULL AND destroyed_at IS NULL) OR
        (key_state = 'DESTROYED' AND wrapped_dek_blob IS NULL     AND destroyed_at IS NOT NULL)
    )
);

-- =============================================================================
-- 3. Зашифрованные контейнеры ПДн (XChaCha20-Poly1305, AAD = org_id:subject_id:key_id)
-- =============================================================================
CREATE TABLE pii_vault_cipher (
    id                      TEXT COLLATE "C" PRIMARY KEY,
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    subject_id              TEXT COLLATE "C" NOT NULL,
    key_id                  TEXT COLLATE "C" NOT NULL,
    cipher_slot             TEXT COLLATE "C" NOT NULL
        CHECK (cipher_slot IN ('CORE_PII', 'OPERATIONAL_PII')),
    cipher_alg              TEXT COLLATE "C" NOT NULL DEFAULT 'XChaCha20-Poly1305',
    nonce_24b               BYTEA,                        -- 24 байта CSPRNG; NULL после стирания слота
    aad_context             TEXT COLLATE "C" NOT NULL,
    ciphertext_blob         BYTEA,                        -- NULL после крипто-шреддинга
    updated_at              BIGINT           NOT NULL,
    UNIQUE (org_id, subject_id, cipher_slot),
    FOREIGN KEY (org_id, subject_id) REFERENCES pii_vault_subject (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, key_id)     REFERENCES pii_vault_key     (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 4. Слепые индексы точного поиска (HMAC-SHA256; физически удаляются при шреддинге!)
-- =============================================================================
CREATE TABLE pii_vault_blind_index (
    id                      TEXT COLLATE "C" PRIMARY KEY,
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    subject_id              TEXT COLLATE "C" NOT NULL,
    field_kind              TEXT COLLATE "C" NOT NULL
        CHECK (field_kind IN ('INN_FL_12', 'SNILS_11', 'PHONE_E164', 'EMAIL_NORM', 'PASSPORT_HASH')),
    bik_version             INTEGER          NOT NULL CHECK (bik_version >= 1),
    hmac_sha256_hex         TEXT COLLATE "C" NOT NULL,    -- HMAC-SHA256(BIK_org, canonical_value)
    created_at              BIGINT           NOT NULL,
    UNIQUE (org_id, field_kind, hmac_sha256_hex),
    FOREIGN KEY (org_id, subject_id) REFERENCES pii_vault_subject (org_id, id) ON DELETE CASCADE
);

-- =============================================================================
-- 5. Неизменяемый WORM Акт об уничтожении ПДн (Приказ РКН № 179, хранение >= 3 лет)
-- =============================================================================
CREATE TABLE pii_destruction_act (
    id                      TEXT COLLATE "C" PRIMARY KEY,
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    act_number              TEXT COLLATE "C" NOT NULL,
    subject_id              TEXT COLLATE "C" NOT NULL,    -- Суррогатный ULID (0 открытых ФИО/паспортов внутри акта!)
    destroyed_slot          TEXT COLLATE "C" NOT NULL
        CHECK (destroyed_slot IN ('OPT_OPERATIONAL_DEK', 'ALL_SUBJECT_KEYS')),
    destroyed_key_sha256    TEXT COLLATE "C" NOT NULL,
    destruction_reason_code TEXT COLLATE "C" NOT NULL
        CHECK (destruction_reason_code IN ('CONSENT_REVOKED_21_5', 'PURPOSE_ACHIEVED_21_4', 'RETENTION_EXPIRED')),
    ispdn_identifier        TEXT             NOT NULL DEFAULT 'AiFina-ISPDn-v2',
    destruction_method      TEXT             NOT NULL DEFAULT 'Cryptographic key destruction (XChaCha20-Poly1305 DEK zeroization) + blind index purge',
    executed_by_actor_id    TEXT COLLATE "C" NOT NULL,
    ukep_signature_id       TEXT COLLATE "C",
    vaulter_pdfa_node_ref   TEXT COLLATE "C",
    retain_act_until        TEXT COLLATE "C" NOT NULL,    -- Минимум +3 года по п. 8 Приказа РКН № 179
    created_at              BIGINT           NOT NULL,
    UNIQUE (org_id, act_number),
    FOREIGN KEY (org_id, subject_id) REFERENCES pii_vault_subject (org_id, id) ON DELETE RESTRICT
);
```

---

### 1.3 Бездырочный нумератор `doc_number_sequence` и шапка `doc_header` (`ADR-017`)

```sql
-- =============================================================================
-- 1. Late-Bound Gapless Numerator (вызывается строго ПЕРЕД COMMIT после всех проверок)
-- =============================================================================
CREATE TABLE doc_number_sequence (
    id                      TEXT COLLATE "C" PRIMARY KEY,
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    doc_type                TEXT COLLATE "C" NOT NULL,    -- 'UPD' | 'INVOICE_VAT' | 'PKO' | 'RKO' | 'PAYMENT_ORDER'
    fiscal_year             INTEGER          NOT NULL CHECK (fiscal_year BETWEEN 2000 AND 2100),
    node_subprefix          TEXT COLLATE "C" NOT NULL DEFAULT 'MAIN', -- Изоляция офлайн-узлов axioma_sync от коллизий
    prefix_pattern          TEXT COLLATE "C" NOT NULL,    -- Например 'УПД-2026-'
    pad_width               INTEGER          NOT NULL DEFAULT 6 CHECK (pad_width BETWEEN 1 AND 12),
    last_number             BIGINT           NOT NULL DEFAULT 0 CHECK (last_number >= 0),
    updated_at              BIGINT           NOT NULL,
    UNIQUE (org_id, doc_type, fiscal_year, node_subprefix)
);

-- =============================================================================
-- 2. Каноническая шапка учётного документа doc_header (расширенный профиль doc_document)
-- =============================================================================
CREATE TABLE doc_header (
    id                      TEXT COLLATE "C" NOT NULL,
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    doc_type                TEXT COLLATE "C" NOT NULL,
    status                  TEXT COLLATE "C" NOT NULL DEFAULT 'DRAFT'
        CHECK (status IN ('DRAFT', 'POSTED', 'REVERSED', 'SUPERSEDED_BY_ADJUSTMENT')),
    number                  TEXT COLLATE "C",             -- Строго NULL в DRAFT; заполняется перед переходом в POSTED
    doc_signed_on           TEXT COLLATE "C" NOT NULL,    -- YYYY-MM-DD (дата составления документа пп. а п. 8 ФСБУ 27/2021)
    economic_date           TEXT COLLATE "C" NOT NULL,    -- YYYY-MM-DD (дата факта хозяйственной жизни пп. б п. 8 ФСБУ 27/2021)
    party_id                TEXT COLLATE "C",
    contract_id             TEXT COLLATE "C",
    direction_id            TEXT COLLATE "C",
    currency                TEXT COLLATE "C" NOT NULL REFERENCES ref_currency (code),
    total_minor             BIGINT           NOT NULL DEFAULT 0,
    total_tax_minor         BIGINT           NOT NULL DEFAULT 0,
    tax_calculation_id      TEXT COLLATE "C",
    posting_group_id        TEXT COLLATE "C",             -- Связывает записи в книгах RSBU, MGMT и MGMT_ELIM
    draft_revision          BIGINT           NOT NULL DEFAULT 1,
    origin                  TEXT COLLATE "C" NOT NULL,
    ext                     TEXT             NOT NULL DEFAULT '{}',
    created_by              TEXT COLLATE "C" NOT NULL,
    created_at              BIGINT           NOT NULL,
    posted_at               BIGINT,
    posted_by               TEXT COLLATE "C",
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, party_id)     REFERENCES party_party   (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, contract_id)  REFERENCES cat_contract  (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, direction_id) REFERENCES ref_direction (org_id, id) ON DELETE RESTRICT,
    CHECK (status = 'DRAFT' OR (number IS NOT NULL AND posted_at IS NOT NULL AND posted_by IS NOT NULL))
);
CREATE UNIQUE INDEX doc_header_org_type_num_uq
    ON doc_header (org_id, doc_type, number)
    WHERE number IS NOT NULL;
CREATE INDEX doc_header_org_econ_date_idx
    ON doc_header (org_id, economic_date, id);
```

---

## 2. Мультикнижная Главная книга (`RSBU / MGMT / MGMT_ELIM`), Субконто `BLAKE3` и Клиринг (`ADR-018..024`)

```mermaid
erDiagram
    fin_account_version ||--o{ fin_journal_line : "classifies (94n + 001..011 + 000.OB)"
    fin_journal_entry ||--|{ fin_journal_line : "contains >=2 balanced legs (I1a + I1b)"
    fin_dimension_set ||--o{ fin_journal_line : "deduplicates dims 5..N via BLAKE3"
    fin_open_item ||--o{ fin_settlement_allocation : "clears AR/AP & 76.AB/76.BA (0 kopeck drift)"
    fin_month_close_run ||--o{ fin_journal_entry : "emits Stage 0..11 entries"
    fin_month_close_run ||--o{ tax_deferred_balance_snap : "computes 3-channel PBU 18/02 (121n)"
    fin_month_close_run ||--o{ tax_deferred_item_snap : "tracks object-level 09/77 TD lifecycle"
```

### 2.1 План счетов РСБУ 94н + Забаланс `001..011` + Мост `000.OB` (`fin_account_version`)

```sql
CREATE TABLE fin_account_version (
    id                          TEXT COLLATE "C" NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    account_id                  TEXT COLLATE "C" NOT NULL,
    code                        TEXT COLLATE "C" NOT NULL, -- '01.01', '60.01', '62.02', '76.АВ', '001'..'011', '000.OB'
    name_i18n                   TEXT             NOT NULL,
    parent_path                 TEXT COLLATE "C" NOT NULL,
    account_class               TEXT COLLATE "C" NOT NULL
        CHECK (account_class IN ('balance', 'off_balance')),
    account_kind                TEXT COLLATE "C" NOT NULL
        CHECK (account_kind IN ('active', 'passive', 'active_passive', 'off_balance', 'off_balance_bridge')),
    is_postable                 BOOLEAN          NOT NULL, -- FALSE на синтетических группах 60, 62, 76, 90, 91, 99!
    disallow_negative_balance   BOOLEAN          NOT NULL DEFAULT FALSE,
    is_tax_tracked_nu           BOOLEAN          NOT NULL DEFAULT FALSE, -- Счета доходов/расходов и активов НУ гл. 25 НК
    fx_reval_mode               TEXT COLLATE "C" NOT NULL DEFAULT 'none'
        CHECK (fx_reval_mode IN (
            'none', 'monetary_spot', 'monetary_deferred_nu',
            'net_foreign_investment', 'non_monetary_historical'
        )),
    pbu18_category              TEXT COLLATE "C" NOT NULL DEFAULT 'excluded',
    subkonto_schema             TEXT             NOT NULL DEFAULT '{}', -- Маска обязательных измерений и флаг turnovers_only
    valid_from                  TEXT COLLATE "C" NOT NULL CHECK (length(valid_from) = 10), -- YYYY-MM-DD (паритет с живым erp-sdk StorageType.text)
    valid_to                    TEXT COLLATE "C" CHECK (valid_to IS NULL OR length(valid_to) = 10),
    recorded_at                 BIGINT           NOT NULL,
    superseded_by_id            TEXT COLLATE "C" REFERENCES fin_account_version (id) DEFERRABLE INITIALLY DEFERRED,
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, account_id) REFERENCES fin_account (org_id, id) ON DELETE RESTRICT,
    CHECK (
        (account_kind = 'off_balance_bridge' AND code = '000.OB' AND account_class = 'off_balance' AND is_postable = TRUE) OR
        (account_kind <> 'off_balance_bridge')
    )
);
CREATE INDEX fin_account_version_active_idx
    ON fin_account_version (org_id, account_id, valid_from)
    WHERE superseded_by_id IS NULL;
```

### 2.2 Универсальный Журнал `fin_journal_entry`, Дедуплицированные субконто `fin_dimension_set` и Строки `fin_journal_line`

Канонической физической таблицей строк проводки во всех контурах (`PostgreSQL 19.0`, `SQLite 3 STRICT` и `packages/axioma_finance` `FinanceTablePolicy.line`) является **`fin_journal_line`** (`0` физических колонок `pr_amount_minor`/`vr_amount_minor`), а для обратной совместимости запросов предоставляется представление-алиас **`fin_posting_line`** (`WITH (security_invoker = true)` в PG 19 / read-only `VIEW` в SQLite `STRICT`).

```sql
-- =============================================================================
-- 1. Шапка проводки Мультикнижного Журнала (WORM Append-Only, 5 дат, 9 мостов сверки)
-- =============================================================================
CREATE TABLE fin_journal_entry (
    id                      TEXT COLLATE "C" NOT NULL,
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    book_code               TEXT COLLATE "C" NOT NULL DEFAULT 'RSBU'
        CHECK (book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')),
    posting_group_id        TEXT COLLATE "C" NOT NULL,    -- Связывает проводку документа между RSBU и MGMT
    recon_bridge_code       TEXT COLLATE "C" NOT NULL DEFAULT 'IDENTICAL'
        CHECK (recon_bridge_code IN (
            'IDENTICAL', 'VAT_EXTRACTION_BRIDGE', 'TIMING_ACCRUAL_DIFF',
            'VALUATION_POLICY_DIFF', 'SCOPE_MGMT_ONLY', 'TAX_NON_DEDUCTIBLE_PERM',
            'CURRENT_PROFIT_TAX', 'TAX_TEMPORARY_DIFF', 'INTERCOMPANY_ELIMINATION'
        )),
    entry_kind              TEXT COLLATE "C" NOT NULL DEFAULT 'regular'
        CHECK (entry_kind IN (
            'regular', 'storno', 'settlement_clearing', 'settlement_reclass',
            'fx_revaluation', 'cost_adjustment', 'month_close', 'year_reformation',
            'opening_balance', 'vgo_elimination'
        )),
    storno_mode             TEXT COLLATE "C" NOT NULL DEFAULT 'red_negative'
        CHECK (storno_mode IN ('red_negative', 'counter_entry')),
    is_red_storno           BOOLEAN          NOT NULL DEFAULT FALSE,
    reversal_of_id          TEXT COLLATE "C",
    document_id             TEXT COLLATE "C",
    close_run_id            TEXT COLLATE "C",             -- Ссылка на прогон MonthCloseDAG (Stage 0..11)
    -- 5-мерный вектор дат (ADR-022):
    economic_date           TEXT COLLATE "C" NOT NULL,    -- 1. Дата ФХЖ (ось MGMT и хронологии авансов)
    doc_signed_on           TEXT COLLATE "C",             -- 2. Дата подписания / получения в ЭДО
    occurred_on             TEXT COLLATE "C" NOT NULL,    -- 3a. Учётная дата записи в книге (YYYY-MM-DD)
    posting_period          TEXT COLLATE "C" NOT NULL,    -- 3b. Период книги 'YYYY-MM'
    tax_period_nu           TEXT COLLATE "C",             -- 4. Налоговый период прибыли 'YYYY-Q#' / 'YYYY'
    vat_period              TEXT COLLATE "C",             -- 5a. Квартал НДС 'YYYY-Q#'
    vat_sheet_kind          TEXT COLLATE "C"              -- 5b. 'main' | 'additional_sheet'
        CHECK (vat_sheet_kind IS NULL OR vat_sheet_kind IN ('main', 'additional_sheet')),
    -- Обязательные поля FinanceTablePolicy.entry из erp-sdk:
    posted_at               BIGINT           NOT NULL,
    posted_by               TEXT COLLATE "C" NOT NULL,
    origin                  TEXT COLLATE "C" NOT NULL,
    description             TEXT             NOT NULL,    -- Санитизировано от ПДн (INV-PII-ZERO-LEDGER)
    idempotency_key         TEXT COLLATE "C",
    sequence                BIGINT           NOT NULL,
    group_count             BIGINT           NOT NULL DEFAULT 1,
    request_hash            TEXT COLLATE "C" NOT NULL,
    functional_currency     TEXT COLLATE "C" NOT NULL REFERENCES ref_currency (code),
    classification_version  BIGINT           NOT NULL DEFAULT 1,
    exact_emissions         TEXT             NOT NULL DEFAULT '[]',
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, book_code, sequence),
    FOREIGN KEY (org_id, reversal_of_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX fin_entry_idempotency_uq
    ON fin_journal_entry (org_id, book_code, idempotency_key)
    WHERE idempotency_key IS NOT NULL;
CREATE UNIQUE INDEX fin_entry_full_storno_once_uq
    ON fin_journal_entry (org_id, book_code, reversal_of_id)
    WHERE entry_kind = 'storno' AND reversal_of_id IS NOT NULL;
CREATE INDEX fin_entry_org_book_period_idx
    ON fin_journal_entry (org_id, book_code, posting_period, occurred_on, id);
CREATE INDEX fin_entry_posting_group_idx
    ON fin_journal_entry (org_id, posting_group_id);

-- =============================================================================
-- 2. Дедуплицированный кортеж аналитических субконто 5..N на BLAKE3 (0 ANYREF, ADR-019)
-- =============================================================================
CREATE TABLE fin_dimension_set (
    id                      TEXT COLLATE "C" NOT NULL,
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    canonical_blake3_hex    TEXT COLLATE "C" NOT NULL,    -- 64-hex BLAKE3 от отсортированных 'dim_key=ulid'
    dims_jcs                TEXT COLLATE "C" NOT NULL,    -- Канонический JCS JSON (item_id, warehouse_id, cost_lot_id, fa_asset_id, igk_code...)
    dim_count               INTEGER          NOT NULL CHECK (dim_count >= 1 AND dim_count <= 16),
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, canonical_blake3_hex)
);

CREATE TABLE fin_dimension_set_entry (
    org_id                  TEXT COLLATE "C" NOT NULL,
    dimension_set_id        TEXT COLLATE "C" NOT NULL,
    dim_type_code           TEXT COLLATE "C" NOT NULL,    -- 'ITEM' | 'WAREHOUSE' | 'COST_LOT' | 'FA_ASSET' | 'MP_CABINET' | 'CST_OBJECT' | 'OPEN_ITEM'
    target_ulid             TEXT COLLATE "C" NOT NULL,
    PRIMARY KEY (org_id, dimension_set_id, dim_type_code),
    FOREIGN KEY (org_id, dimension_set_id) REFERENCES fin_dimension_set (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX fin_dim_entry_reverse_lookup_idx
    ON fin_dimension_set_entry (org_id, dim_type_code, target_ulid, dimension_set_id);

-- =============================================================================
-- 3. Строки проводок Главной книги fin_journal_line (4 горячих слота + BLAKE3 dim_set + НУ + tax_diff_code)
-- ADR-018 & ADR-024: 0 физических колонок pr_amount_minor / vr_amount_minor!
-- =============================================================================
CREATE TABLE fin_journal_line (
    id                      TEXT COLLATE "C" NOT NULL,
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    entry_id                TEXT COLLATE "C" NOT NULL,
    book_code               TEXT COLLATE "C" NOT NULL
        CHECK (book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')),
    line_no                 BIGINT           NOT NULL CHECK (line_no >= 1),
    side                    TEXT COLLATE "C" NOT NULL CHECK (side IN ('debit', 'credit')),
    account_version_id      TEXT COLLATE "C" NOT NULL,
    -- Суммы и количества (0 float, 0 PR/VR колонок!):
    currency                TEXT COLLATE "C" NOT NULL REFERENCES ref_currency (code),
    amount_minor            BIGINT           NOT NULL,    -- Сумма в валюте операции (может быть 0 при переоценке FX)
    base_amount_minor       BIGINT           NOT NULL,    -- Сумма БУ / MGMT в функциональной валюте (копейки RUB)
    nu_amount_minor         BIGINT           NOT NULL DEFAULT 0, -- Налоговая оценка гл. 25 НУ (0 физических колонок ПР/ВР!)
    qty_micro               BIGINT           NOT NULL DEFAULT 0, -- Натуральный учёт (масштаб 10^6)
    exchange_rate_id        TEXT COLLATE "C" REFERENCES ref_exchange_rate (id),
    -- 4 горячих строго типизированных слота субконто (>95% ОСВ без JOIN):
    party_id                TEXT COLLATE "C",
    contract_id             TEXT COLLATE "C",
    direction_id            TEXT COLLATE "C",
    article_id              TEXT COLLATE "C",
    -- Ссылка на кортеж измерений 5..N:
    dimension_set_id        TEXT COLLATE "C",
    -- Сторно, мост P&L, 3-канальный ПБУ 18/02, нетавтологический код разницы и зарплатная тайна:
    is_red_storno           BOOLEAN          NOT NULL DEFAULT FALSE,
    storno_of_line_id       TEXT COLLATE "C",
    recon_bridge_code       TEXT COLLATE "C" NOT NULL DEFAULT 'IDENTICAL'
        CHECK (recon_bridge_code IN (
            'IDENTICAL', 'VAT_EXTRACTION_BRIDGE', 'TIMING_ACCRUAL_DIFF',
            'VALUATION_POLICY_DIFF', 'SCOPE_MGMT_ONLY', 'TAX_NON_DEDUCTIBLE_PERM',
            'CURRENT_PROFIT_TAX', 'TAX_TEMPORARY_DIFF', 'INTERCOMPANY_ELIMINATION'
        )),
    pbu18_origin            TEXT COLLATE "C" NOT NULL DEFAULT 'pnl_99'
        CHECK (pbu18_origin IN ('pnl_99', 'oci_83', 'equity_84')),
    tax_diff_code           TEXT COLLATE "C"
        CHECK (tax_diff_code IS NULL OR tax_diff_code IN (
            'PERM_ART270_NONDED', 'PERM_ART264_CAP_EXCESS', 'PERM_ART54_PRIOR_YEAR_RATE',
            'PERM_ART251_EXEMPT', 'TEMP_CARRYING_DIFF'
        )),
    tax_calculation_id      TEXT COLLATE "C",
    is_sensitive_entry      BOOLEAN          NOT NULL DEFAULT FALSE, -- TRUE на ОБЕИХ ногах проводки ФОТ!
    ext                     TEXT             NOT NULL DEFAULT '{}',
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, entry_id, line_no),
    FOREIGN KEY (org_id, entry_id)           REFERENCES fin_journal_entry   (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, account_version_id) REFERENCES fin_account_version (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, party_id)           REFERENCES party_party         (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, contract_id)        REFERENCES cat_contract        (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, direction_id)       REFERENCES ref_direction       (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, article_id)         REFERENCES ref_article         (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, dimension_set_id)   REFERENCES fin_dimension_set   (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, storno_of_line_id)  REFERENCES fin_journal_line    (org_id, id) ON DELETE RESTRICT,
    -- Знаковый инвариант Красного сторно (ADR-020):
    CHECK (
        (NOT is_red_storno AND amount_minor >= 0 AND base_amount_minor >= 0 AND nu_amount_minor >= 0
            AND (base_amount_minor > 0 OR nu_amount_minor > 0 OR amount_minor > 0 OR qty_micro > 0))
        OR
        (is_red_storno AND amount_minor <= 0 AND base_amount_minor <= 0 AND nu_amount_minor <= 0
            AND (base_amount_minor < 0 OR nu_amount_minor < 0 OR amount_minor < 0 OR qty_micro < 0))
    )
);
CREATE INDEX fin_line_account_covering_idx
    ON fin_journal_line (org_id, book_code, account_version_id, side)
    INCLUDE (base_amount_minor, nu_amount_minor, party_id, contract_id, direction_id, article_id);
CREATE INDEX fin_line_party_contract_idx
    ON fin_journal_line (org_id, book_code, party_id, contract_id)
    WHERE party_id IS NOT NULL;
CREATE INDEX fin_line_storno_target_idx
    ON fin_journal_line (org_id, storno_of_line_id)
    WHERE storno_of_line_id IS NOT NULL;

-- Совместимый алиас представления (PG 19 security_invoker / SQLite STRICT read-only VIEW):
CREATE OR REPLACE VIEW fin_posting_line
    WITH (security_invoker = true)
    AS SELECT * FROM fin_journal_line;
```

---

### 2.3 Клиринг авансов (`fin_open_item`, `fin_settlement_allocation`), Закрытие периода, ПБУ 18/02 № 121н и Кубы СКД 2.0

```sql
-- =============================================================================
-- 1. Открытые позиции расчётов 60/62 и остаток НДС с авансов 76.АВ/76.ВА (ADR-021)
-- =============================================================================
CREATE TABLE fin_open_item (
    id                      TEXT COLLATE "C" NOT NULL,
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    book_code               TEXT COLLATE "C" NOT NULL DEFAULT 'RSBU'
        CHECK (book_code IN ('RSBU', 'MGMT')),
    item_kind               TEXT COLLATE "C" NOT NULL
        CHECK (item_kind IN ('AR_INVOICE', 'AR_ADVANCE', 'AP_BILL', 'AP_ADVANCE')),
    party_id                TEXT COLLATE "C" NOT NULL,
    contract_id             TEXT COLLATE "C" NOT NULL,
    source_document_id      TEXT COLLATE "C" NOT NULL,
    source_entry_id         TEXT COLLATE "C" NOT NULL,
    economic_date           TEXT COLLATE "C" NOT NULL,    -- Порядок FIFO клиринга внутри договора
    currency                TEXT COLLATE "C" NOT NULL REFERENCES ref_currency (code),
    orig_amount_minor       BIGINT           NOT NULL CHECK (orig_amount_minor > 0),
    open_amount_minor       BIGINT           NOT NULL CHECK (open_amount_minor >= 0 AND open_amount_minor <= orig_amount_minor),
    open_bu_base_minor      BIGINT           NOT NULL CHECK (open_bu_base_minor >= 0),
    open_nu_base_minor      BIGINT           NOT NULL CHECK (open_nu_base_minor >= 0),
    orig_vat_minor          BIGINT           NOT NULL DEFAULT 0 CHECK (orig_vat_minor >= 0),
    open_vat_minor          BIGINT           NOT NULL DEFAULT 0 CHECK (open_vat_minor >= 0 AND open_vat_minor <= orig_vat_minor),
    advance_vat_invoice_id  TEXT COLLATE "C",             -- Авансовый СФ для автозаполнения строки 5б УПД 5.03!
    status                  TEXT COLLATE "C" NOT NULL DEFAULT 'OPEN'
        CHECK (status IN ('OPEN', 'CLEARED', 'WRITTEN_OFF')),
    created_at              BIGINT           NOT NULL,
    updated_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, party_id)        REFERENCES party_party       (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, contract_id)     REFERENCES cat_contract      (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, source_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT,
    -- Телескопический замок 0 зависших копеек 76.АВ / 76.ВА:
    CHECK ((open_amount_minor = 0 AND open_vat_minor = 0 AND status <> 'OPEN') OR (open_amount_minor > 0 AND status = 'OPEN'))
);
CREATE INDEX fin_open_item_active_fifo_idx
    ON fin_open_item (org_id, book_code, party_id, contract_id, item_kind, economic_date, id)
    WHERE status = 'OPEN';

-- =============================================================================
-- 2. Иммутабельный журнал аллокаций клиринга (direct_on_pay / clearing_entry / retro_reclass)
-- =============================================================================
CREATE TABLE fin_settlement_allocation (
    id                      TEXT COLLATE "C" PRIMARY KEY,
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    book_code               TEXT COLLATE "C" NOT NULL,
    invoice_item_id         TEXT COLLATE "C" NOT NULL,
    advance_item_id         TEXT COLLATE "C" NOT NULL,
    allocation_mode         TEXT COLLATE "C" NOT NULL
        CHECK (allocation_mode IN ('direct_on_pay', 'clearing_entry', 'retro_reclass')),
    allocated_amount_minor  BIGINT           NOT NULL CHECK (allocated_amount_minor > 0),
    allocated_bu_base_minor BIGINT           NOT NULL CHECK (allocated_bu_base_minor >= 0),
    allocated_vat_minor     BIGINT           NOT NULL DEFAULT 0 CHECK (allocated_vat_minor >= 0),
    clearing_entry_id       TEXT COLLATE "C" NOT NULL,    -- Проводка 62.02->62.01 либо 4-ногий retro_reclass
    vat_deduction_entry_id  TEXT COLLATE "C",             -- Проводка 68.02<->76.АВ (или красное сторно при retro_reclass)
    fx_realized_entry_id    TEXT COLLATE "C",             -- Реализованная КР в НУ по 363-ФЗ
    created_at              BIGINT           NOT NULL,
    FOREIGN KEY (org_id, invoice_item_id)   REFERENCES fin_open_item     (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, advance_item_id)   REFERENCES fin_open_item     (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, clearing_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 3. Четырёхступенчатый замок учётного периода fin_period_lock (ADR-022)
-- =============================================================================
CREATE TABLE fin_period_lock (
    id                      TEXT COLLATE "C" PRIMARY KEY,
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    book_code               TEXT COLLATE "C" NOT NULL CHECK (book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')),
    posting_period          TEXT COLLATE "C" NOT NULL,    -- 'YYYY-MM'
    lock_status             TEXT COLLATE "C" NOT NULL DEFAULT 'OPEN'
        CHECK (lock_status IN ('OPEN', 'SOFT_CLOSED', 'HARD_STATUTORY_CLOSED', 'BFO_APPROVED_SEALED')),
    closed_by               TEXT COLLATE "C",
    closed_at               BIGINT,
    seal_reason             TEXT,
    updated_at              BIGINT           NOT NULL,
    UNIQUE (org_id, book_code, posting_period)
);
-- Триггер БД физически блокирует любой переход ИЗ статуса 'BFO_APPROVED_SEALED' (п. 9-10 ПБУ 22/2010).

-- =============================================================================
-- 4. Идемпотентный журнал прогонов закрытия месяца/года MonthCloseDAG (ADR-024)
-- =============================================================================
CREATE TABLE fin_month_close_run (
    id                      TEXT COLLATE "C" NOT NULL,
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    book_code               TEXT COLLATE "C" NOT NULL CHECK (book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')),
    posting_period          TEXT COLLATE "C" NOT NULL,    -- 'YYYY-MM'
    is_year_reformation     BOOLEAN          NOT NULL DEFAULT FALSE, -- Stage 11 (31 декабря)
    input_fingerprint       TEXT COLLATE "C" NOT NULL,    -- SHA-256(org:book:period:max_seq:policy:atcp:fx_hash)
    superseded_run_id       TEXT COLLATE "C",             -- Предыдущий прогон, отсторнированный через is_red_storno
    precheck_36_report_jcs  TEXT COLLATE "C" NOT NULL DEFAULT '{}',
    status                  TEXT COLLATE "C" NOT NULL
        CHECK (status IN ('RUNNING', 'SUCCEEDED', 'SUPERSEDED', 'FAILED_ROLLED_BACK')),
    started_at              BIGINT           NOT NULL,
    completed_at            BIGINT,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, superseded_run_id) REFERENCES fin_month_close_run (org_id, id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX fin_month_close_active_succeeded_uq
    ON fin_month_close_run (org_id, book_code, posting_period)
    WHERE status = 'SUCCEEDED';

-- =============================================================================
-- 5. Снапшот 3-канального балансового ПБУ 18/02 (Приказ Минфина № 121н, ADR-024)
-- =============================================================================
CREATE TABLE tax_deferred_balance_snap (
    id                      TEXT COLLATE "C" PRIMARY KEY,
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    close_run_id            TEXT COLLATE "C" NOT NULL,
    posting_period          TEXT COLLATE "C" NOT NULL,    -- 'YYYY-MM'
    pbu18_category          TEXT COLLATE "C" NOT NULL,    -- 'FA_DEPR' | 'LEASE_NET_PPA_OA' | 'FX_DEFERRED_363FZ' | 'WIP_PBU2' | 'LOSS_283' ...
    pbu18_origin            TEXT COLLATE "C" NOT NULL
        CHECK (pbu18_origin IN ('pnl_99', 'oci_83', 'equity_84')), -- 3 канала Приказа № 121н!
    carrying_bu_minor       BIGINT           NOT NULL,
    carrying_nu_minor       BIGINT           NOT NULL,
    temp_diff_minor         BIGINT           NOT NULL CHECK (temp_diff_minor = carrying_bu_minor - carrying_nu_minor),
    profit_tax_rate_bps     BIGINT           NOT NULL,    -- 2500 (25%) или 500 (ИТ 5%) из .atcp
    target_ona_09_minor     BIGINT           NOT NULL CHECK (target_ona_09_minor >= 0),
    target_ono_77_minor     BIGINT           NOT NULL CHECK (target_ono_77_minor >= 0),
    delta_ona_09_minor      BIGINT           NOT NULL,
    delta_ono_77_minor      BIGINT           NOT NULL,
    posted_entry_id         TEXT COLLATE "C",
    identity_residual_minor BIGINT           NOT NULL CHECK (ABS(identity_residual_minor) <= 1), -- Допуск п. 20 ПБУ 18 <= 1 коп.!
    created_at              BIGINT           NOT NULL,
    UNIQUE (org_id, close_run_id, pbu18_category, pbu18_origin),
    FOREIGN KEY (org_id, close_run_id)    REFERENCES fin_month_close_run (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, posted_entry_id) REFERENCES fin_journal_entry   (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 5a. Пообъектный снапшот временных разниц 09/77 от возникновения до погашения (ADR-024, п. 20 ПБУ 18/02)
-- Связывает каждую временную разницу (TD = CV_BU - CV_NU: >0 ОНО 77, <0 ОНА 09) с конкретным
-- объектом ОС, договором лизинга, валютной позицией или налоговым убытком ст. 283 НК РФ!
-- =============================================================================
CREATE TABLE tax_deferred_item_snap (
    id                      TEXT COLLATE "C" PRIMARY KEY,
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    close_run_id            TEXT COLLATE "C" NOT NULL,
    pbu18_category          TEXT COLLATE "C" NOT NULL,
    pbu18_origin            TEXT COLLATE "C" NOT NULL
        CHECK (pbu18_origin IN ('pnl_99', 'oci_83', 'equity_84')),
    object_kind             TEXT COLLATE "C" NOT NULL
        CHECK (object_kind IN (
            'FA_ASSET', 'LEASE_CONTRACT', 'OPEN_ITEM_FX', 'DOUBTFUL_DEBT',
            'WIP_CONTRACT_PBU2', 'LOSS_LOT_283', 'PROVISION_96', 'INVENTORY_LOT'
        )),
    object_ulid             TEXT COLLATE "C" NOT NULL CHECK (length(object_ulid) = 26),
    opening_td_minor        BIGINT           NOT NULL DEFAULT 0,
    originated_td_minor     BIGINT           NOT NULL DEFAULT 0,
    settled_td_minor        BIGINT           NOT NULL DEFAULT 0,
    closing_td_minor        BIGINT           NOT NULL
        CHECK (opening_td_minor + originated_td_minor - settled_td_minor = closing_td_minor),
    source_document_id      TEXT COLLATE "C",
    created_at              BIGINT           NOT NULL,
    UNIQUE (org_id, close_run_id, pbu18_category, pbu18_origin, object_kind, object_ulid),
    FOREIGN KEY (org_id, close_run_id) REFERENCES fin_month_close_run (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX tax_deferred_item_object_idx
    ON tax_deferred_item_snap (org_id, object_kind, object_ulid, close_run_id);

-- Парная политика PG 19 ENABLE + FORCE RLS (WORM-снапшот закрытия месяца):
ALTER TABLE tax_deferred_item_snap OWNER TO aifina_owner;
GRANT SELECT, INSERT ON tax_deferred_item_snap TO axioma_app;
ALTER TABLE tax_deferred_item_snap ENABLE ROW LEVEL SECURITY;
ALTER TABLE tax_deferred_item_snap FORCE ROW LEVEL SECURITY;
CREATE POLICY axg_tenant ON tax_deferred_item_snap
    AS RESTRICTIVE FOR ALL TO axioma_app
    USING (org_id = (SELECT public.app_org_id()))
    WITH CHECK (org_id = (SELECT public.app_org_id()));
CREATE POLICY axg_scope_select ON tax_deferred_item_snap
    AS PERMISSIVE FOR SELECT TO axioma_app
    USING ((SELECT public.app_actor_id()) IS NOT NULL);
CREATE POLICY axg_scope_insert ON tax_deferred_item_snap
    AS PERMISSIVE FOR INSERT TO axioma_app
    WITH CHECK (
        (SELECT public.app_actor_id()) IS NOT NULL
        AND (SELECT public.app_active_persona()) IN ('owner', 'cfo', 'chief_accountant', 'primary_accountant')
    );
CREATE POLICY axg_scope_update ON tax_deferred_item_snap
    AS PERMISSIVE FOR UPDATE TO axioma_app USING (FALSE) WITH CHECK (FALSE);
CREATE POLICY axg_scope_delete ON tax_deferred_item_snap
    AS PERMISSIVE FOR DELETE TO axioma_app USING (FALSE);

-- =============================================================================
-- 6. Инкрементальные аналитические кубы СКД 2.0 (Lambda Tail Merge p95 <= 150 мс, ADR-052)
-- =============================================================================
CREATE TABLE rpt_rollup_account_day (
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE CASCADE,
    book_code               TEXT COLLATE "C" NOT NULL,
    occurred_on             TEXT COLLATE "C" NOT NULL,    -- 'YYYY-MM-DD'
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
    posting_period          TEXT COLLATE "C" NOT NULL,    -- 'YYYY-MM'
    account_version_id      TEXT COLLATE "C" NOT NULL,
    analytic_slice_blake3   TEXT COLLATE "C" NOT NULL,    -- BLAKE3(party_id, contract_id, direction_id, article_id, dimension_set_id, is_sensitive)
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

CREATE TABLE rpt_rollup_corr_month (
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE CASCADE,
    book_code               TEXT COLLATE "C" NOT NULL,
    posting_period          TEXT COLLATE "C" NOT NULL,    -- 'YYYY-MM' («Шахматка» и Анализ счёта)
    debit_account_ver_id    TEXT COLLATE "C" NOT NULL,
    credit_account_ver_id   TEXT COLLATE "C" NOT NULL,
    is_sensitive_slice      BOOLEAN          NOT NULL,
    corr_amount_minor       BIGINT           NOT NULL DEFAULT 0,
    watermark_seq           BIGINT           NOT NULL,
    updated_at              BIGINT           NOT NULL,
    PRIMARY KEY (org_id, book_code, posting_period, debit_account_ver_id, credit_account_ver_id, is_sensitive_slice)
);
```
