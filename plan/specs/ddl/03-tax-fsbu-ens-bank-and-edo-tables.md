# DDL 03: Универсальное налоговое ядро `crates/aifina-tax` (`10` таблиц `v2/02`), Прикладные регистры `packs/ru` (НДС 22%, КУДиР УСН 15%, ЕНС `68.90 / 68.90.R / 68.90.P`), `aifina-assets` (ФСБУ), `aifina-treasury` (Банк `L2/L4`) и `aifina-docs` + `packs/ru/connector` (ЮЗЭДО / `CryptoProvider` CAdES-A)

> **Ось спецификации:** [S01 — Матрица паритета схем БД и RLS](../S01-database-schema-parity-and-rls-matrix.md) · [**Оверрайд 2.0**](../../00-ARCHITECTURE-OVERRIDE.md) · [**Rust ERP SDK & Pins `v2/01`**](../v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [**Universal Tax Engine `v2/02`**](../v2/02-universal-tax-engine-and-packs.md)
> **Эталонные миграции и схемы:** [0001..0004.sql](../../examples/migrations/0001_pg19_roles_gucs_and_paired_rls_helpers.sql) · [atcp-v2-xsd-mapping.schema.json](../../examples/schemas/atcp-v2-xsd-mapping.schema.json)
> **Нормативные источники:** [DECISIONS.md](../../DECISIONS.md), [Кластер 04 (`ADR-025..032`)](../../decisions/04-tax-fsbu-regcloud-and-ens.md), [Кластер 05 (`ADR-033..040`)](../../decisions/05-edo-ukep-archive-and-bank-treasury.md), [Кластер 10 (`ADR-069`, `ADR-073`)](../../decisions/10-ecosystem-reghub-verification-and-swarm.md).

---

## 0. Универсальное налоговое ядро `crates/aifina-tax` — 10 канонических таблиц (`v2/02 §2`, `0%` страновых токенов)

В AiFina 2.0 налоговое ядро **`crates/aifina-tax`** на `100%` агностично к юрисдикции (CI-бан страновых токенов `RU`, `ФНС`, `КНД`, `76.АВ`, `68.90`, `УСН`, `КУДиР` в `crates/aifina-tax/src/**`). Хранилища **`crates/aifina-store-pg`** (`sqlx 0.9`, PG 19 `BIGINT` / `JSONB` / `TEXT COLLATE "C"` / Paired `FORCE RLS`) и **`crates/aifina-store-sqlite`** (`rusqlite` + `sqlite3mc 2.7.1`, SQLite `>= 3.54`, `INTEGER` / `TEXT CHECK (json_valid(col)=1)` / `STRICT` / `length(id) BETWEEN 30 AND 31`) гарантируют побайтовый Dual-DB паритет всех 10 таблиц ядра:

- Все первичные и внешние ключи — **Префиксные ULID** (`tax_01J...`, `org_01J...`, `ten_01J...`, `doc_01J...`, `^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$`).
- Все ставки строго рациональные `(rate_num, rate_den)` (`rate_den > 0`), а колонка **`rounding_mode` НЕ имеет `DEFAULT`** (явный `RoundingMode` в каждом правиле).
- В `tax_event` и `tax_period_lock` обязательно фиксируются криптографические **`pack_sha256`** и **`rule_snapshot_hash`**; статус `FILED_LOCKED` защищён триггером `trg_tax_ledger_block_locked`, а `tax_ledger_entry` — WORM-триггером `trg_tax_ledger_worm` под ролью `axioma_ledger_guard`.

```sql
-- ============================================================================
-- AiFina 2.0 :: crates/aifina-tax :: 10 Universal Tables (PG 19 / SQLite 3.54+ Parity)
-- В SQLite STRICT: BIGINT -> INTEGER, JSONB -> TEXT CHECK (json_valid(col) = 1),
-- CHECK (id ~ ...) -> CHECK (length(id) BETWEEN 30 AND 31), суффикс ) STRICT;
-- ============================================================================

-- 1. Иерархия налоговых юрисдикций (Supra -> Country -> State/Emirate -> City -> Free Zone)
CREATE TABLE tax_jurisdiction (
    id              TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    parent_id       TEXT COLLATE "C" REFERENCES tax_jurisdiction (id),
    iso_code        TEXT COLLATE "C" NOT NULL, -- 'RU', 'RU-SPE', 'AE-DU', 'KZ', 'US-NY-NYC', 'EU'
    level           TEXT COLLATE "C" NOT NULL CHECK (level IN (
                        'SUPRANATIONAL','COUNTRY','STATE_REGION','COUNTY',
                        'MUNICIPALITY','SPECIAL_DISTRICT','FREE_ZONE'
                    )),
    name            TEXT             NOT NULL,
    authority_code  TEXT COLLATE "C",          -- 'FNS', 'FTA', 'KGD', 'IRS', 'HMRC', 'ZATCA'
    currency_code   TEXT COLLATE "C" NOT NULL, -- ISO 4217 (3 uppercase)
    valid_from      TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(valid_from)),
    valid_to        TEXT COLLATE "C" CHECK (valid_to IS NULL OR axioma.is_valid_iso_date(valid_to))
);

-- 2. Реестр установленных подписанных пакетов данных (.atcp v2)
CREATE TABLE tax_pack_install (
    id                  TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    tenant_id           TEXT COLLATE "C" NOT NULL,
    org_id              TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    pack_code           TEXT COLLATE "C" NOT NULL, -- 'pack.ru.statutory', 'pack.ae.statutory'
    jurisdiction_id     TEXT COLLATE "C" NOT NULL REFERENCES tax_jurisdiction (id),
    semver              TEXT COLLATE "C" NOT NULL,
    content_sha256      TEXT COLLATE "C" NOT NULL CHECK (content_sha256 ~ '^[0-9a-f]{64}$'),
    signature_ed25519   TEXT COLLATE "C" NOT NULL, -- Base64URL PureEdDSA поверх JCS манифеста
    plugin_abi_version  TEXT COLLATE "C",          -- 'wit-0.2' (NULL для чистого data-pack)
    status              TEXT COLLATE "C" NOT NULL CHECK (status IN ('STAGED','ACTIVE','SUPERSEDED','ROLLED_BACK')),
    installed_at_ms     BIGINT           NOT NULL,
    activated_at_ms     BIGINT,
    UNIQUE (org_id, id),
    UNIQUE (org_id, pack_code, semver)
);

-- 3. Налоговые режимы (битемпоральные)
CREATE TABLE tax_regime (
    id                  TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id              TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    pack_install_id     TEXT COLLATE "C" NOT NULL,
    jurisdiction_id     TEXT COLLATE "C" NOT NULL REFERENCES tax_jurisdiction (id),
    code                TEXT COLLATE "C" NOT NULL,
    name                TEXT             NOT NULL,
    tax_family          TEXT COLLATE "C" NOT NULL CHECK (tax_family IN (
                            'INDIRECT_VAT_GST','SALES_USE','TURNOVER_SIMPLIFIED',
                            'CORPORATE_INCOME','WITHHOLDING','LOCAL_EXCISE','PAYROLL'
                        )),
    accounting_basis    TEXT COLLATE "C" NOT NULL CHECK (accounting_basis IN ('ACCRUAL','CASH','HYBRID')),
    deduction_mode      TEXT COLLATE "C" NOT NULL CHECK (deduction_mode IN (
                            'FULL_CREDIT','PROPORTIONAL_CREDIT','NO_CREDIT','EXPENSE_DEDUCTION','NONE'
                        )),
    filing_cadence      TEXT COLLATE "C" NOT NULL CHECK (filing_cadence IN ('MONTHLY','QUARTERLY','ANNUAL','REALTIME')),
    valid_from          TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(valid_from)),
    valid_to            TEXT COLLATE "C" CHECK (valid_to IS NULL OR axioma.is_valid_iso_date(valid_to)),
    recorded_at_ms      BIGINT           NOT NULL,
    superseded_at_ms    BIGINT,
    superseded_by_id    TEXT COLLATE "C",
    config_json         JSONB            NOT NULL DEFAULT '{}'::jsonb,
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, pack_install_id)  REFERENCES tax_pack_install (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, superseded_by_id) REFERENCES tax_regime       (org_id, id) DEFERRABLE INITIALLY DEFERRED,
    CHECK ((superseded_by_id IS NULL) = (superseded_at_ms IS NULL))
);

-- 4. Единицы налоговой отчётности (паттерн SAP RITA + parent_filing_unit_id для VAT/CIT групп и холдингов)
CREATE TABLE tax_filing_unit (
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    tenant_id               TEXT COLLATE "C" NOT NULL,
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    parent_filing_unit_id   TEXT COLLATE "C",
    jurisdiction_id         TEXT COLLATE "C" NOT NULL REFERENCES tax_jurisdiction (id),
    regime_id               TEXT COLLATE "C" NOT NULL,
    tax_registration_no     TEXT COLLATE "C",
    reporting_currency      TEXT COLLATE "C" NOT NULL,
    reporting_exponent      INTEGER          NOT NULL CHECK (reporting_exponent BETWEEN 0 AND 6),
    adapter_ref             TEXT COLLATE "C", -- 'wasm://packs/ru@2026.2.0', 'wasm://packs/ae@2026.1.0'
    effective_from          TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(effective_from)),
    effective_to            TEXT COLLATE "C" CHECK (effective_to IS NULL OR axioma.is_valid_iso_date(effective_to)),
    recorded_at_ms          BIGINT           NOT NULL,
    superseded_at_ms        BIGINT,
    superseded_by_id        TEXT COLLATE "C",
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, parent_filing_unit_id) REFERENCES tax_filing_unit (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, regime_id)             REFERENCES tax_regime      (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, superseded_by_id)      REFERENCES tax_filing_unit (org_id, id) DEFERRABLE INITIALLY DEFERRED,
    CHECK ((superseded_by_id IS NULL) = (superseded_at_ms IS NULL))
);

-- 5. Универсальные декларативные правила (Google CEL + Rational Rates + ЯВНЫЙ rounding_mode БЕЗ DEFAULT!)
CREATE TABLE tax_rule (
    id                  TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id              TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    pack_install_id     TEXT COLLATE "C" NOT NULL,
    jurisdiction_id     TEXT COLLATE "C" NOT NULL REFERENCES tax_jurisdiction (id),
    regime_id           TEXT COLLATE "C",
    rule_code           TEXT COLLATE "C" NOT NULL,
    rule_kind           TEXT COLLATE "C" NOT NULL CHECK (rule_kind IN (
                            'TAXABILITY','RATE','THRESHOLD','REPARTITION',
                            'REPORT_BOX','CONTROL_RATIO','SOURCING','EXEMPTION','PENALTY_TIER'
                        )),
    priority            INTEGER          NOT NULL DEFAULT 100,
    tax_behavior        TEXT COLLATE "C" CHECK (tax_behavior IN (
                            'EXCLUSIVE','INCLUSIVE','REVERSE_CHARGE','EXEMPT','ZERO_RATED','OUT_OF_SCOPE'
                        )),
    rate_num            BIGINT           NOT NULL DEFAULT 0,
    rate_den            BIGINT           NOT NULL DEFAULT 1 CHECK (rate_den > 0),
    min_amount_minor    BIGINT,
    max_amount_minor    BIGINT,
    rounding_mode       TEXT COLLATE "C" NOT NULL CHECK (rounding_mode IN (
                            'HALF_UP','HALF_EVEN','FLOOR','CEIL','WHOLE_UNIT_HALF_UP'
                        )), -- СТРОГО БЕЗ DEFAULT!
    condition_cel       TEXT             NOT NULL DEFAULT 'true',
    repartition_json    JSONB            NOT NULL DEFAULT '[]'::jsonb,
    legal_source_ref    TEXT             NOT NULL,
    valid_from          TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(valid_from)),
    valid_to            TEXT COLLATE "C" CHECK (valid_to IS NULL OR axioma.is_valid_iso_date(valid_to)),
    recorded_at_ms      BIGINT           NOT NULL,
    superseded_at_ms    BIGINT,
    superseded_by_id    TEXT COLLATE "C",
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, pack_install_id)  REFERENCES tax_pack_install (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, regime_id)        REFERENCES tax_regime       (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, superseded_by_id) REFERENCES tax_rule         (org_id, id) DEFERRABLE INITIALLY DEFERRED,
    CHECK ((superseded_by_id IS NULL) = (superseded_at_ms IS NULL))
);

-- 6. Замки налоговых периодов (FILED_LOCKED + крипто-провенанс pack_sha256 / rule_snapshot_hash)
CREATE TABLE tax_unit_period_lock (
    id                  TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id              TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    filing_unit_id      TEXT COLLATE "C" NOT NULL,
    reporting_period    TEXT COLLATE "C" NOT NULL, -- '2026-Q1', '2026-03', '2026'
    period_start        TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(period_start)),
    period_end          TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(period_end)),
    lock_status         TEXT COLLATE "C" NOT NULL CHECK (lock_status IN ('OPEN','SOFT_CLOSED','FILED_LOCKED','AMENDED')),
    pack_sha256         TEXT COLLATE "C",
    rule_snapshot_hash  TEXT COLLATE "C",
    filing_hash_sha256  TEXT COLLATE "C",
    declaration_ref     TEXT COLLATE "C",
    locked_at_ms        BIGINT,
    locked_by           TEXT COLLATE "C",
    UNIQUE (org_id, filing_unit_id, reporting_period),
    FOREIGN KEY (org_id, filing_unit_id) REFERENCES tax_filing_unit (org_id, id) ON DELETE RESTRICT
);
-- Примечание: в crates/aifina-tax каноническое имя этой таблицы — `tax_period_lock` (см. v2/02 §2),
-- согласованное с многомерным замком ГК (`fin_period_lock` / `tax_period_lock` в DDL 02 §2.3).

-- 7. Неизменяемые налоговые события (Quote -> Commit -> Reverse / Adjust с крипто-провенансом)
CREATE TABLE tax_event (
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    tenant_id               TEXT COLLATE "C" NOT NULL,
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    filing_unit_id          TEXT COLLATE "C" NOT NULL,
    idempotency_key         TEXT COLLATE "C" NOT NULL,
    source_doc_type         TEXT COLLATE "C" NOT NULL,
    source_doc_id           TEXT COLLATE "C" NOT NULL,
    event_status            TEXT COLLATE "C" NOT NULL CHECK (event_status IN ('QUOTED','COMMITTED','REVERSED','ADJUSTED')),
    reverses_event_id       TEXT COLLATE "C",
    economic_date           TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(economic_date)),
    tax_point_date          TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(tax_point_date)),
    reporting_period        TEXT COLLATE "C" NOT NULL,
    recorded_at_ms          BIGINT           NOT NULL,
    pack_semver             TEXT COLLATE "C" NOT NULL,
    pack_sha256             TEXT COLLATE "C" NOT NULL CHECK (pack_sha256 ~ '^[0-9a-f]{64}$'),
    rule_snapshot_hash      TEXT COLLATE "C" NOT NULL CHECK (rule_snapshot_hash ~ '^[0-9a-f]{64}$'),
    currency_code           TEXT COLLATE "C" NOT NULL,
    currency_exponent       INTEGER          NOT NULL CHECK (currency_exponent BETWEEN 0 AND 6),
    fx_rate_num             BIGINT           NOT NULL DEFAULT 1,
    fx_rate_den             BIGINT           NOT NULL DEFAULT 1 CHECK (fx_rate_den > 0),
    supply_jurisdiction_id  TEXT COLLATE "C" REFERENCES tax_jurisdiction (id),
    taxability_reason       TEXT COLLATE "C" NOT NULL,
    context_snapshot_jcs    TEXT COLLATE "C" NOT NULL CHECK (context_snapshot_jcs::jsonb IS NOT NULL),
    UNIQUE (org_id, id),
    UNIQUE (org_id, idempotency_key),
    FOREIGN KEY (org_id, filing_unit_id)    REFERENCES tax_filing_unit (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, reverses_event_id) REFERENCES tax_event       (org_id, id) ON DELETE RESTRICT
);

-- 8. Универсальный налоговый регистр (WORM: 0 UPDATE/DELETE!)
CREATE TABLE tax_ledger_entry (
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    event_id                TEXT COLLATE "C" NOT NULL,
    filing_unit_id          TEXT COLLATE "C" NOT NULL,
    jurisdiction_id         TEXT COLLATE "C" NOT NULL REFERENCES tax_jurisdiction (id),
    rule_id                 TEXT COLLATE "C",
    entry_kind              TEXT COLLATE "C" NOT NULL CHECK (entry_kind IN (
                                'TAX_BASE','TAX_OUTPUT','TAX_INPUT','TAX_ADVANCE',
                                'TAX_REVERSE_CHARGE','TAX_WITHHELD',
                                'BOOK_TAX_DIFF_TEMP','BOOK_TAX_DIFF_PERM','LOSS_CARRYFORWARD',
                                'TREASURY_LIABILITY','TREASURY_PAYMENT','PENALTY_ACCRUAL','TURNOVER_BASIS'
                            )),
    sign                    INTEGER          NOT NULL CHECK (sign IN (-1, 1)),
    base_amount_minor       BIGINT           NOT NULL CHECK (base_amount_minor    BETWEEN -999999999999999 AND 999999999999999),
    tax_amount_minor        BIGINT           NOT NULL CHECK (tax_amount_minor     BETWEEN -999999999999999 AND 999999999999999),
    reporting_base_minor    BIGINT           NOT NULL CHECK (reporting_base_minor BETWEEN -999999999999999 AND 999999999999999),
    reporting_tax_minor     BIGINT           NOT NULL CHECK (reporting_tax_minor  BETWEEN -999999999999999 AND 999999999999999),
    currency_code           TEXT COLLATE "C" NOT NULL,
    reporting_currency      TEXT COLLATE "C" NOT NULL,
    gl_account_code         TEXT COLLATE "C", -- Из coa_profile пакета .atcp, 0 хардкода в ядре
    tax_point_date          TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(tax_point_date)),
    reporting_period        TEXT COLLATE "C" NOT NULL,
    recorded_at_ms          BIGINT           NOT NULL,
    metadata_json           JSONB            NOT NULL DEFAULT '{}'::jsonb,
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, event_id)       REFERENCES tax_event       (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, filing_unit_id) REFERENCES tax_filing_unit (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, rule_id)        REFERENCES tax_rule        (org_id, id) ON DELETE RESTRICT
);

-- 9. Теги строк декларации (Odoo 19 + SAP Enhanced Tax Box)
CREATE TABLE tax_entry_tag (
    org_id              TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    ledger_entry_id     TEXT COLLATE "C" NOT NULL,
    tag_code            TEXT COLLATE "C" NOT NULL, -- 'RU:VAT:S3:L010:TAX', 'AE:VAT201:BOX1B:BASE'
    tag_sign            INTEGER          NOT NULL DEFAULT 1 CHECK (tag_sign IN (-1, 1)),
    PRIMARY KEY (ledger_entry_id, tag_code),
    FOREIGN KEY (org_id, ledger_entry_id) REFERENCES tax_ledger_entry (org_id, id) ON DELETE RESTRICT
);

-- 10. Мониторинг порогов и экономического Nexus (RU 20M/272.5M/490.5M, KZ 10k МРП, AE 375k/3M, US Wayfair)
CREATE TABLE tax_threshold_state (
    id                  TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id              TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    filing_unit_id      TEXT COLLATE "C" NOT NULL,
    jurisdiction_id     TEXT COLLATE "C" NOT NULL REFERENCES tax_jurisdiction (id),
    rule_id             TEXT COLLATE "C" NOT NULL,
    window_key          TEXT COLLATE "C" NOT NULL,
    gross_amount_minor  BIGINT           NOT NULL DEFAULT 0,
    tx_count            INTEGER          NOT NULL DEFAULT 0,
    threshold_minor     BIGINT           NOT NULL,
    threshold_tx_count  INTEGER,
    status              TEXT COLLATE "C" NOT NULL CHECK (status IN ('BELOW','WARNING','BREACHED','REGISTERED')),
    breached_at_ms      BIGINT,
    updated_at_ms       BIGINT           NOT NULL,
    UNIQUE (org_id, filing_unit_id, jurisdiction_id, rule_id, window_key),
    FOREIGN KEY (org_id, filing_unit_id) REFERENCES tax_filing_unit (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, rule_id)        REFERENCES tax_rule        (org_id, id) ON DELETE RESTRICT
);

CREATE INDEX idx_tax_rule_bitemp   ON tax_rule (org_id, jurisdiction_id, regime_id, rule_kind, valid_from, valid_to) WHERE superseded_at_ms IS NULL;
CREATE INDEX idx_tax_ledger_period ON tax_ledger_entry (org_id, filing_unit_id, reporting_period, entry_kind);
CREATE INDEX idx_tax_tag_agg       ON tax_entry_tag (org_id, tag_code, ledger_entry_id);
-- Обязательные триггеры: trg_tax_ledger_block_locked (FILED_LOCKED -> TAX_PERIOD_LOCKED) и trg_tax_ledger_worm (BEFORE UPDATE/DELETE/TRUNCATE) под axioma_ledger_guard + Paired FORCE RLS.
```

---

## 1. Прикладные регистры пакета `packs/ru` (`tax_vat_ledger_entry`, `tax_usn_lot_event` -> КУДиР 15%, ТКС и ЕНС `68.90 / 68.90.R / 68.90.P`)

Все страновые таблицы РФ ниже принадлежат изолированному пакету **`packs/ru`** (не смешиваются с ядром `crates/aifina-tax`). Налоговые ставки (`22/100`, `22/122`, `20/120`, `10/100`, `7/100`, `7/107`, `5/100`, `5/105`, `25/100`), КВО `01..61`, КБК и контрольные соотношения (Google CEL / `KsRuleAst`) резолвятся исключительно из подписанного TUF-пакета `ru.atcp` v2, а периодические процедуры со сложным состоянием (ЕНС 7 очередей/пени, КУДиР, ст. 170 5%, ПБУ 18/02, сборка XML КНД) исполняются в `packs/ru.wasm` через `crates/aifina-wasm-host` (`Wasmtime >= 49.0.3 / 51.x`, batch prefetch). Все таблицы несут `org_id TEXT COLLATE "C" NOT NULL`, Префиксные ULID (`30–31` симв.) и защищены 8-параметрическим установщиком `axioma.install_paired_force_rls(...)` (`DDL 00 §4`).

```mermaid
erDiagram
    doc_primary_header ||--o| tax_vat_invoice : "SF / UPD 5.03 / UKD 5.02"
    tax_vat_invoice ||--o{ tax_vat_ledger_entry : "tracks rates 20/120..22/122 & Art.172 dates"
    tax_vat_ledger_entry ||--o{ tax_vat_sales_book : "col 11a (line 5b) & multi-rate"
    tax_vat_ledger_entry ||--o{ tax_vat_purchase_book : "col 7a & deduction cap"
    tax_usn_lot_event }|--|| tax_usn_kudir_lot_lattice : "folds deterministically (vat_cap_minor)"
    tax_usn_kudir_lot_lattice ||--o{ tax_usn_kudir_entry : "emits GOODS_COST + INPUT_VAT"
    tax_declaration_snapshot ||--|{ tax_declaration_file : "NO_NDS + NO_NDS.8/9/81/91 (prizn_sved)"
    tax_declaration_snapshot ||--o{ tax_ks_finding : "KsRuleAst verdicts by subject_key"
    tax_declaration_snapshot ||--o{ tks_docflow : "canonical legal state + cameral window"
    tks_docflow ||--o{ tks_demand : "6wd receipt & 5wd/10wd Art.93/93.1"
    ens_ledger_6890 }o--|| ens_reconciliation_run : "1120502 saldo + 1160082 allocation"
    ens_arrears_tranche }o--|| ens_ledger_6890 : "FIFO age penalty Art.75 p.4/5.1"
```

### 1.1 DDL таблиц НДС (`tax_vat_ledger_entry`), Событийной решётки КУДиР УСН, Деклараций, ТКС и ЕНС

```sql
-- =============================================================================
-- 1. Журнал счетов-фактур, УПД 5.03 (со строкой 5б ПП № 26) и УКД 5.02 (ADR-025, OPUS-Z3-06, OPUS-Z6-11)
-- =============================================================================
CREATE TABLE tax_vat_invoice (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    direction                   TEXT COLLATE "C" NOT NULL CHECK (direction IN ('ISSUED', 'RECEIVED')),
    invoice_kind                TEXT COLLATE "C" NOT NULL
        CHECK (invoice_kind IN ('SHIPMENT_UPD1', 'ADVANCE_ASCHF', 'UKD_502', 'KSF', 'ISF', 'TAX_AGENT_161')),
    sf_medium                   TEXT COLLATE "C" NOT NULL DEFAULT 'EDO' CHECK (sf_medium IN ('EDO', 'PAPER')),
    number                      TEXT COLLATE "C" NOT NULL,
    invoice_date                TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(invoice_date)),
    correction_no               INTEGER          NOT NULL DEFAULT 0 CHECK (correction_no >= 0),
    correction_date             TEXT COLLATE "C" CHECK (correction_date IS NULL OR axioma.is_valid_iso_date(correction_date)),
    orig_vat_invoice_id         TEXT COLLATE "C",
    tax_point_date_override     TEXT COLLATE "C" CHECK (tax_point_date_override IS NULL OR axioma.is_valid_iso_date(tax_point_date_override)), -- Дата отгрузки 2025 г. для УКД 2026 г. по 20%!
    counterparty_id             TEXT COLLATE "C" NOT NULL,
    counterparty_inn            TEXT COLLATE "C" NOT NULL,
    counterparty_kpp            TEXT COLLATE "C",
    ip_ogrnip                   TEXT COLLATE "C",          -- Реквизиты ИП с 2026 г. по ПП № 26
    ip_ogrnip_date              TEXT COLLATE "C",
    line_5_payment_docs_jcs     TEXT COLLATE "C" NOT NULL DEFAULT '[]',
    line_5a_shipping_docs_jcs   TEXT COLLATE "C" NOT NULL DEFAULT '[]',
    line_5b_advance_sf_jcs      TEXT COLLATE "C" NOT NULL DEFAULT '[]', -- Строка 5б ПП № 26 (РеквНаимДок='АСЧФ')
    currency                    TEXT COLLATE "C" NOT NULL REFERENCES ref_currency (code),
    -- Раздельные дельты увеличения/уменьшения для смешанных УКД (КВО 18 одновременно в Книге продаж и Книге покупок, OPUS-Z3-06):
    net_minor                   BIGINT           NOT NULL,
    vat_minor                   BIGINT           NOT NULL,
    gross_minor                 BIGINT           NOT NULL CHECK (net_minor + vat_minor = gross_minor),
    increase_net_minor          BIGINT           NOT NULL DEFAULT 0 CHECK (increase_net_minor >= 0),
    increase_vat_minor          BIGINT           NOT NULL DEFAULT 0 CHECK (increase_vat_minor >= 0),
    decrease_net_minor          BIGINT           NOT NULL DEFAULT 0 CHECK (decrease_net_minor >= 0),
    decrease_vat_minor          BIGINT           NOT NULL DEFAULT 0 CHECK (decrease_vat_minor >= 0),
    deducted_cum_vat_minor      BIGINT           NOT NULL DEFAULT 0 CHECK (deducted_cum_vat_minor >= 0), -- Замок против двойного вычета одного СФ в течение 3 лет!
    no_partial_split            BOOLEAN          NOT NULL DEFAULT FALSE, -- TRUE для ОС (19.01) и НМА (19.02): запрет дробления вычета!
    primary_doc_id              TEXT COLLATE "C",
    edo_envelope_id             TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    -- Блокирует двойную регистрацию бумажного и ЭДО экземпляра одного и того же СФ (OPUS-Z3-06, OPUS-Z6-11):
    UNIQUE (org_id, direction, counterparty_inn, number, invoice_date, correction_no),
    FOREIGN KEY (org_id, counterparty_id)     REFERENCES party_party     (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, orig_vat_invoice_id) REFERENCES tax_vat_invoice (org_id, id) ON DELETE RESTRICT,
    CHECK (direction <> 'RECEIVED' OR deducted_cum_vat_minor <= ABS(vat_minor))
);
CREATE INDEX tax_vat_invoice_org_date_idx ON tax_vat_invoice (org_id, direction, invoice_date, id);

-- =============================================================================
-- 1a. Единый регистр движений НДС tax_vat_ledger_entry (ставки из .atcp + 4 даты ст. 172 НК РФ, OPUS-Z3-06/07, OPUS-Z6-08)
-- Заменяет жёсткую привязку ставок к колонкам: поддерживает '22%', '22/122', '20%', '20/120', '10%', '7%', '7/107', '5%', '5/105', '0%'!
-- =============================================================================
CREATE TABLE tax_vat_ledger_entry (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    register_side               TEXT COLLATE "C" NOT NULL CHECK (register_side IN ('SALES_BOOK', 'PURCHASE_BOOK', 'INVOICE_JOURNAL_AGENT')),
    vat_period                  TEXT COLLATE "C" NOT NULL CHECK (vat_period ~ '^[0-9]{4}-Q[1-4]$'),
    sheet_kind                  TEXT COLLATE "C" NOT NULL DEFAULT 'main' CHECK (sheet_kind IN ('main', 'additional_sheet')),
    supplement_no               INTEGER          NOT NULL DEFAULT 0 CHECK (supplement_no >= 0),
    origin_regime               TEXT COLLATE "C" NOT NULL CHECK (origin_regime IN ('OSNO_22', 'USN_5', 'USN_7', 'USN_22', 'PRE2026_20', 'EXEMPT_145_149', 'TAX_AGENT_161')),
    vat_rate_code               TEXT COLLATE "C" NOT NULL, -- Резолвится по справочнику пакета .atcp ('20/120', '22/122', '5/105', '7/107', '22%', '10%', '7%', '5%', '0%')
    kvo_codes_jcs               TEXT COLLATE "C" NOT NULL DEFAULT '["01"]' CHECK (kvo_codes_jcs::jsonb IS NOT NULL), -- Массив КВО для строк с несколькими КодВидОпер
    vat_invoice_id              TEXT COLLATE "C",
    source_entry_id             TEXT COLLATE "C" NOT NULL,
    source_line_id              TEXT COLLATE "C" NOT NULL,
    allocation_id               TEXT COLLATE "C" NOT NULL DEFAULT '__DIRECT__', -- fin_settlement_leg.id для вычетов/восстановлений авансов 76.АВ/76.ВА
    -- 4 юридические даты стыка кварталов и «правила 25-го числа» (абз. 2 п. 1.1 и п. 10 ст. 172 НК РФ, OPUS-Z6-08):
    title_transfer_date         TEXT COLLATE "C" CHECK (title_transfer_date IS NULL OR axioma.is_valid_iso_date(title_transfer_date)),
    physical_receipt_date       TEXT COLLATE "C" CHECK (physical_receipt_date IS NULL OR axioma.is_valid_iso_date(physical_receipt_date)),
    sf_received_at              BIGINT,                    -- Доверенная метка подтверждения оператора ЭДО (УС 1999)
    buyer_consent_at            BIGINT,                    -- Обязательна для вычета продавца по УКД уменьшения (п. 10 ст. 172 НК РФ)!
    tax_base_minor              BIGINT           NOT NULL,
    vat_amount_minor            BIGINT           NOT NULL,
    created_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, register_side, source_line_id, allocation_id, vat_rate_code),
    FOREIGN KEY (org_id, vat_invoice_id)  REFERENCES tax_vat_invoice   (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, source_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, source_line_id)  REFERENCES fin_journal_line  (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX tax_vat_ledger_period_idx ON tax_vat_ledger_entry (org_id, register_side, vat_period, sheet_kind, id);

-- =============================================================================
-- 2. Книга покупок (Постановление № 1137 в ред. ПП № 26, Раздел 8 / Доп. лист 8.1; main закрыт триггером после подачи!)
-- =============================================================================
CREATE TABLE tax_vat_purchase_book (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    vat_period                  TEXT COLLATE "C" NOT NULL CHECK (vat_period ~ '^[0-9]{4}-Q[1-4]$'),
    sheet_kind                  TEXT COLLATE "C" NOT NULL DEFAULT 'main' CHECK (sheet_kind IN ('main', 'additional_sheet')),
    supplement_no               INTEGER          NOT NULL DEFAULT 0 CHECK (supplement_no >= 0),
    kvo_code                    TEXT COLLATE "C" NOT NULL,
    kvo_list_jcs                TEXT COLLATE "C" NOT NULL DEFAULT '[]',
    vat_invoice_id              TEXT COLLATE "C" NOT NULL,
    col_7a_shipment_sf_ref      TEXT COLLATE "C",          -- Графа 7а ПП № 26: реквизиты отгрузочного СФ при вычете аванса КВО 22!
    seller_party_id             TEXT COLLATE "C" NOT NULL,
    accepted_on_date            TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(accepted_on_date)),
    purchase_gross_minor        BIGINT           NOT NULL,
    deductible_vat_minor        BIGINT           NOT NULL,
    rnpt_trace_jcs              TEXT COLLATE "C" NOT NULL DEFAULT '[]',
    source_entry_id             TEXT COLLATE "C" NOT NULL,
    vat_ledger_entry_id         TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, vat_invoice_id)      REFERENCES tax_vat_invoice      (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, seller_party_id)     REFERENCES party_party          (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, source_entry_id)     REFERENCES fin_journal_entry    (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, vat_ledger_entry_id) REFERENCES tax_vat_ledger_entry (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX tax_vat_purch_period_idx ON tax_vat_purchase_book (org_id, vat_period, sheet_kind, id);
-- Запрет дробления вычета для ОС/НМА (no_partial_split = TRUE) проверяется триггером по tax_vat_invoice!

-- =============================================================================
-- 3. Книга продаж (Постановление № 1137 в ред. ПП № 26: гр. 11а, 14а, 17а + динамические ставки rate_breakdown_jcs)
-- =============================================================================
CREATE TABLE tax_vat_sales_book (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    vat_period                  TEXT COLLATE "C" NOT NULL CHECK (vat_period ~ '^[0-9]{4}-Q[1-4]$'),
    sheet_kind                  TEXT COLLATE "C" NOT NULL DEFAULT 'main' CHECK (sheet_kind IN ('main', 'additional_sheet')),
    supplement_no               INTEGER          NOT NULL DEFAULT 0 CHECK (supplement_no >= 0),
    kvo_code                    TEXT COLLATE "C" NOT NULL,
    kvo_list_jcs                TEXT COLLATE "C" NOT NULL DEFAULT '[]',
    vat_invoice_id              TEXT COLLATE "C",
    col_11a_advance_sf_line5b   TEXT COLLATE "C",          -- Графа 11а ПП № 26: номер и дата АСЧФ из строки 5б!
    buyer_party_id              TEXT COLLATE "C",
    sales_gross_minor           BIGINT           NOT NULL,
    rate_breakdown_jcs          TEXT COLLATE "C" NOT NULL DEFAULT '[]' CHECK (rate_breakdown_jcs::jsonb IS NOT NULL), -- Нормализованный вектор [{rateCode, baseMinor, vatMinor}] из tax_vat_ledger_entry
    base_22_minor               BIGINT           NOT NULL DEFAULT 0,
    vat_22_minor                BIGINT           NOT NULL DEFAULT 0,
    base_10_minor               BIGINT           NOT NULL DEFAULT 0,
    vat_10_minor                BIGINT           NOT NULL DEFAULT 0,
    base_7_minor                BIGINT           NOT NULL DEFAULT 0,
    vat_7_minor                 BIGINT           NOT NULL DEFAULT 0,
    base_5_minor                BIGINT           NOT NULL DEFAULT 0,
    vat_5_minor                 BIGINT           NOT NULL DEFAULT 0,
    base_0_minor                BIGINT           NOT NULL DEFAULT 0,
    col_14a_pre2026_base_minor  BIGINT           NOT NULL DEFAULT 0,
    col_17a_pre2026_vat20_minor BIGINT           NOT NULL DEFAULT 0,
    rnpt_trace_cost_minor       BIGINT           NOT NULL DEFAULT 0,
    source_entry_id             TEXT COLLATE "C" NOT NULL,
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, vat_invoice_id)  REFERENCES tax_vat_invoice   (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, source_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX tax_vat_sales_period_idx ON tax_vat_sales_book (org_id, vat_period, sheet_kind, id);

-- =============================================================================
-- 4. WORM-журнал событий партии УСН 15% tax_usn_lot_event -> материализованная свёртка tax_usn_kudir_lot_lattice (Idea #5, OPUS-Z3-08..11)
-- Исключает lost-update при параллельной оплате/отгрузке, поддерживает ретро-скидки УКД (< 0), возвраты, недостачи и срез режима НДС!
-- =============================================================================
CREATE TABLE tax_usn_lot_event (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    root_cost_lot_id            TEXT COLLATE "C" NOT NULL,
    event_seq                   BIGINT           NOT NULL CHECK (event_seq >= 1),
    event_kind                  TEXT COLLATE "C" NOT NULL
        CHECK (event_kind IN (
            'LOT_CREATED', 'SUPPLIER_PAID', 'GOODS_SOLD', 'BUYER_RETURN',
            'SUPPLIER_RETURN_346_17_2', 'WRITEOFF_LOSS', 'LOT_VAT_REGIME_CUT'
        )),
    effective_date              TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(effective_date)),
    delta_qty_micro             BIGINT           NOT NULL DEFAULT 0,
    delta_cost_net_minor        BIGINT           NOT NULL DEFAULT 0, -- Отрицательна при ретро-скидке поставщика УКД (OPUS-Z3-08)
    delta_input_vat_minor       BIGINT           NOT NULL DEFAULT 0,
    delta_paid_minor            BIGINT           NOT NULL DEFAULT 0,
    new_vat_kudir_mode          TEXT COLLATE "C" CHECK (new_vat_kudir_mode IS NULL OR new_vat_kudir_mode IN ('SEPARATE_KUDIR_LINE', 'EXCLUDED_DEDUCTIBLE_22')),
    source_entry_id             TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, root_cost_lot_id, event_seq)
);

CREATE TABLE tax_usn_kudir_lot_lattice (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    root_cost_lot_id            TEXT COLLATE "C" NOT NULL,
    item_variant_id             TEXT COLLATE "C" NOT NULL,
    received_on                 TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(received_on)),
    lattice_rev                 BIGINT           NOT NULL DEFAULT 1 CHECK (lattice_rev >= 1), -- CAS-версия свёртки против lost-update в PG (OPUS-Z3-11)
    qty_rec_micro               BIGINT           NOT NULL CHECK (qty_rec_micro > 0),
    cost_net_minor              BIGINT           NOT NULL CHECK (cost_net_minor >= 0),
    input_vat_minor             BIGINT           NOT NULL DEFAULT 0 CHECK (input_vat_minor >= 0),
    gross_tot_minor             BIGINT           NOT NULL CHECK (gross_tot_minor = cost_net_minor + input_vat_minor),
    vat_cap_minor               BIGINT           NOT NULL DEFAULT 0 CHECK (vat_cap_minor >= 0 AND vat_cap_minor <= input_vat_minor), -- Фиксирует потолок НДС в КУДиР при LOT_VAT_REGIME_CUT (остаток уходит в 19->68.02, OPUS-Z3-10)!
    vat_kudir_mode              TEXT COLLATE "C" NOT NULL
        CHECK (vat_kudir_mode IN ('SEPARATE_KUDIR_LINE', 'EXCLUDED_DEDUCTIBLE_22')),
    -- Накопленные входы свёртки (paid_eff = min(paid_cum_minor, gross_tot_minor) допускает переплату при ретро-УКД до возврата поставщиком, OPUS-Z3-08):
    paid_cum_minor              BIGINT           NOT NULL DEFAULT 0 CHECK (paid_cum_minor >= 0),
    sold_qty_cum_micro          BIGINT           NOT NULL DEFAULT 0 CHECK (sold_qty_cum_micro >= 0),
    returned_qty_cum_micro      BIGINT           NOT NULL DEFAULT 0 CHECK (returned_qty_cum_micro >= 0 AND returned_qty_cum_micro <= sold_qty_cum_micro),
    written_off_qty_micro       BIGINT           NOT NULL DEFAULT 0 CHECK (written_off_qty_micro >= 0),
    -- Кумулятивно признанные в Графе 5 и непризнаваемые (недостача сверх норм ФСБУ 28) суммы (OPUS-Z3-09):
    recognized_net_cum_minor    BIGINT           NOT NULL DEFAULT 0 CHECK (recognized_net_cum_minor >= 0),
    recognized_vat_cum_minor    BIGINT           NOT NULL DEFAULT 0 CHECK (recognized_vat_cum_minor >= 0 AND recognized_vat_cum_minor <= vat_cap_minor),
    nonrecognizable_net_minor   BIGINT           NOT NULL DEFAULT 0 CHECK (nonrecognizable_net_minor >= 0),
    updated_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, root_cost_lot_id),
    CHECK ((sold_qty_cum_micro - returned_qty_cum_micro) + written_off_qty_micro <= qty_rec_micro)
);

-- =============================================================================
-- 5. Строки КУДиР УСН (Приказ № ЕД-7-3/816@) и Книги доходов Патента (включая отрицательные корректировки ретро-УКД и возвратов)
-- =============================================================================
CREATE TABLE tax_usn_kudir_entry (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    book_section                TEXT COLLATE "C" NOT NULL
        CHECK (book_section IN ('SEC1_USN', 'SEC4_INSURANCE_REDUCTION', 'PATENT_INCOME_BOOK')),
    tax_year                    INTEGER          NOT NULL,
    quarter_no                  INTEGER          NOT NULL CHECK (quarter_no BETWEEN 1 AND 4),
    operation_date              TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(operation_date)),
    primary_doc_ref_text        TEXT             NOT NULL,
    operation_content           TEXT             NOT NULL,
    entry_category              TEXT COLLATE "C" NOT NULL
        CHECK (entry_category IN (
            'CASH_INCOME', 'REFUND_INCOME_STORNO', 'GOODS_COST_PP23', 'GOODS_COST_ADJ_NEG',
            'INPUT_VAT_PP8', 'INPUT_VAT_ADJ_NEG', 'NON_DEDUCTIBLE_LOSS_INFO',
            'FX_SPREAD_PP45', 'PAYROLL_EXPENSE', 'SERVICE_MAT_EXPENSE', 'FA_QUARTERLY_SHARE'
        )),
    income_gr4_minor            BIGINT           NOT NULL DEFAULT 0,
    expense_gr5_minor           BIGINT           NOT NULL DEFAULT 0, -- Знаковая дельта CumulativeTargetPoster (target - recognized_cum)
    lot_lattice_id              TEXT COLLATE "C",
    lot_event_id                TEXT COLLATE "C",
    source_entry_id             TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, lot_lattice_id)  REFERENCES tax_usn_kudir_lot_lattice (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, source_entry_id) REFERENCES fin_journal_entry         (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX tax_usn_kudir_year_date_idx ON tax_usn_kudir_entry (org_id, book_section, tax_year, operation_date, id);

-- =============================================================================
-- 6. Иммутабельная WORM-квитанция запечатанной декларации ФНС, СФР и БФО (filing_unit_key + полный WORM-замок, OPUS-Z3-01/02)
-- =============================================================================
CREATE TABLE tax_declaration_snapshot (
    id                           TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                       TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    knd_code                     TEXT COLLATE "C" NOT NULL,
    xsd_version                  TEXT COLLATE "C" NOT NULL,
    period_code                  TEXT COLLATE "C" NOT NULL,
    filing_unit_key              TEXT COLLATE "C" NOT NULL DEFAULT '{}' CHECK (filing_unit_key::jsonb IS NOT NULL), -- JCS {"ifns","kpp","oktmo"} различает ОП в 6-НДФЛ/Прибыли!
    correction_no                INTEGER          NOT NULL DEFAULT 0 CHECK (correction_no >= 0),
    base_snapshot_id             TEXT COLLATE "C",
    federal_pack_id              TEXT COLLATE "C" NOT NULL REFERENCES regc_package (id),
    federal_pack_sha256          TEXT COLLATE "C" NOT NULL CHECK (federal_pack_sha256 ~ '^[0-9a-f]{64}$'),
    regional_overlays_jcs        TEXT COLLATE "C" NOT NULL DEFAULT '[]',
    engine_version               TEXT COLLATE "C" NOT NULL,
    xsd_sha256                   TEXT COLLATE "C" NOT NULL CHECK (xsd_sha256 ~ '^[0-9a-f]{64}$'),
    ks_ast_sha256                TEXT COLLATE "C" NOT NULL CHECK (ks_ast_sha256 ~ '^[0-9a-f]{64}$'),
    knowledge_cutoff_at          BIGINT           NOT NULL,
    input_snapshot_sha256        TEXT COLLATE "C" NOT NULL CHECK (input_snapshot_sha256 ~ '^[0-9a-f]{64}$'), -- Включает базовые книги по цепочке base_snapshot_id при ПризнСвед='1' (OPUS-Z3-05)
    computed_cells_jcs           TEXT COLLATE "C" NOT NULL DEFAULT '{}',
    manual_overrides_jcs         TEXT COLLATE "C" NOT NULL DEFAULT '[]',
    exported_stale_pack          BOOLEAN          NOT NULL DEFAULT FALSE,
    ks_critical_refusal_count    INTEGER          NOT NULL DEFAULT 0 CHECK (ks_critical_refusal_count >= 0), -- Пересчитывается триггером строго из tax_ks_finding!
    ks_warnings_jcs              TEXT COLLATE "C" NOT NULL DEFAULT '[]',
    xml_win1251_vaulter_ref      TEXT COLLATE "C",
    xml_sha256_hex               TEXT COLLATE "C",
    pdf417_print_vaulter_ref     TEXT COLLATE "C",
    signed_container_vaulter_ref TEXT COLLATE "C",
    status                       TEXT COLLATE "C" NOT NULL DEFAULT 'DRAFT'
        CHECK (status IN (
            'DRAFT', 'DRAFT_CHECKED', 'READY_FOR_SIGN', 'SIGNED_QUEUED',
            'ACCEPTED_CAMERAL_PENDING', 'ACCEPTED_BY_AUTHORITY', 'REJECTED'
        )),
    created_at                   BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, base_snapshot_id) REFERENCES tax_declaration_snapshot (org_id, id) ON DELETE RESTRICT,
    CHECK (correction_no = 0 OR base_snapshot_id IS NOT NULL),
    CHECK (status = 'DRAFT' OR (xml_win1251_vaulter_ref IS NOT NULL AND xml_sha256_hex IS NOT NULL)),
    CHECK (status IN ('DRAFT', 'DRAFT_CHECKED', 'REJECTED') OR ks_critical_refusal_count = 0)
);
-- Исключает две конкурирующие «уточнёнки № 1» к одному периоду и ОП (OPUS-Z3-02):
CREATE UNIQUE INDEX tax_decl_snapshot_unique_filing_uq
    ON tax_declaration_snapshot (org_id, knd_code, period_code, filing_unit_key, correction_no)
    WHERE status NOT IN ('DRAFT', 'REJECTED');

-- Полный WORM-замок и защита счётчика КС (OPUS-Z3-01):
CREATE OR REPLACE FUNCTION axioma.fn_worm_freeze_tax_declaration_snapshot()
RETURNS TRIGGER LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'ERR_WORM_IMMUTABLE: DELETE on tax_declaration_snapshot is strictly prohibited' USING ERRCODE = '55000';
    END IF;

    -- Защита от подмены ks_critical_refusal_count клиентом при переходе в READY_FOR_SIGN:
    IF NEW.status IN ('READY_FOR_SIGN', 'SIGNED_QUEUED', 'ACCEPTED_CAMERAL_PENDING', 'ACCEPTED_BY_AUTHORITY') THEN
        SELECT COUNT(*) INTO NEW.ks_critical_refusal_count
        FROM public.tax_ks_finding f
        WHERE f.org_id = NEW.org_id AND f.snapshot_id = NEW.id
          AND f.severity = 'critical_refusal' AND f.verdict = 'VIOLATED';
    END IF;

    IF OLD.status <> 'DRAFT' AND (
        NEW.status = 'DRAFT'
        OR NEW.knd_code <> OLD.knd_code
        OR NEW.xsd_version <> OLD.xsd_version
        OR NEW.period_code <> OLD.period_code
        OR NEW.filing_unit_key <> OLD.filing_unit_key
        OR NEW.correction_no <> OLD.correction_no
        OR NEW.federal_pack_id <> OLD.federal_pack_id
        OR NEW.federal_pack_sha256 <> OLD.federal_pack_sha256
        OR NEW.regional_overlays_jcs <> OLD.regional_overlays_jcs
        OR NEW.engine_version <> OLD.engine_version
        OR NEW.xsd_sha256 <> OLD.xsd_sha256
        OR NEW.ks_ast_sha256 <> OLD.ks_ast_sha256
        OR NEW.knowledge_cutoff_at <> OLD.knowledge_cutoff_at
        OR NEW.input_snapshot_sha256 <> OLD.input_snapshot_sha256
        OR NEW.computed_cells_jcs <> OLD.computed_cells_jcs
        OR NEW.manual_overrides_jcs <> OLD.manual_overrides_jcs
        OR NEW.exported_stale_pack <> OLD.exported_stale_pack
        OR COALESCE(NEW.xml_sha256_hex, '') <> COALESCE(OLD.xml_sha256_hex, '')
        OR COALESCE(NEW.xml_win1251_vaulter_ref, '') <> COALESCE(OLD.xml_win1251_vaulter_ref, '')
        OR (OLD.signed_container_vaulter_ref IS NOT NULL AND NEW.signed_container_vaulter_ref IS DISTINCT FROM OLD.signed_container_vaulter_ref)
        OR COALESCE(NEW.base_snapshot_id, '') <> COALESCE(OLD.base_snapshot_id, '')
    ) THEN
        RAISE EXCEPTION 'ERR_WORM_IMMUTABLE: tax_declaration_snapshot % is WORM-frozen once status <> DRAFT', OLD.id
            USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_worm_freeze_tax_declaration_snapshot() OWNER TO axioma_ledger_guard;

CREATE TRIGGER trg_worm_tax_declaration_snapshot
    BEFORE UPDATE OR DELETE ON tax_declaration_snapshot
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_freeze_tax_declaration_snapshot();

-- =============================================================================
-- 6a. Многофайловый состав декларации (НДС 5.12 files[]: NO_NDS + NO_NDS.8/9/81/91 с ПризнСвед, ADR-029, OPUS-Z3-03/05)
-- =============================================================================
CREATE TABLE tax_declaration_file (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    snapshot_id                 TEXT COLLATE "C" NOT NULL,
    file_role                   TEXT COLLATE "C" NOT NULL
        CHECK (file_role IN (
            'MAIN_NO_NDS', 'BOOK_8_PURCHASE', 'BOOK_81_PURCHASE_ADD',
            'BOOK_9_SALES', 'BOOK_91_SALES_ADD', 'SEC10_JOURNAL_ISSUED',
            'SEC11_JOURNAL_RECEIVED', 'SEC12_NON_PAYER_173_5', 'SINGLE_RETURN_XML'
        )),
    file_id_prefix              TEXT COLLATE "C" NOT NULL,
    fns_file_id                 TEXT COLLATE "C" NOT NULL,
    encoding                    TEXT COLLATE "C" NOT NULL DEFAULT 'windows-1251' CHECK (encoding IN ('windows-1251', 'UTF-8')),
    xsd_path                    TEXT COLLATE "C" NOT NULL,
    xsd_sha256                  TEXT COLLATE "C" NOT NULL CHECK (xsd_sha256 ~ '^[0-9a-f]{64}$'),
    prizn_sved                  TEXT COLLATE "C" CHECK (prizn_sved IS NULL OR prizn_sved IN ('0', '1')),
    row_count                   BIGINT           NOT NULL DEFAULT 0 CHECK (row_count >= 0),
    xml_bytes_size              BIGINT           NOT NULL CHECK (xml_bytes_size > 0),
    xml_sha256_hex              TEXT COLLATE "C" NOT NULL CHECK (xml_sha256_hex ~ '^[0-9a-f]{64}$'),
    xml_vaulter_ref             TEXT COLLATE "C" NOT NULL,
    xsd_validated_at            BIGINT           NOT NULL,
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, snapshot_id, fns_file_id),
    FOREIGN KEY (org_id, snapshot_id) REFERENCES tax_declaration_snapshot (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX tax_decl_file_snapshot_idx ON tax_declaration_file (org_id, snapshot_id, file_role);

-- =============================================================================
-- 6b. Детальный протокол проверки контрольных соотношений KsRuleAst (с subject_key для for_each_row / for_each_group, OPUS-Z3-04)
-- =============================================================================
CREATE TABLE tax_ks_finding (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    snapshot_id                 TEXT COLLATE "C" NOT NULL,
    ks_id                       TEXT COLLATE "C" NOT NULL,
    subject_key                 TEXT COLLATE "C" NOT NULL DEFAULT '__FORM__', -- Индекс строки или JCS ключа группы (КПП/ОКТМО/ставка) для for_each_row / for_each_group!
    norm_ref                    TEXT             NOT NULL,
    severity                    TEXT COLLATE "C" NOT NULL CHECK (severity IN ('critical_refusal', 'audit_risk_warning')),
    verdict                     TEXT COLLATE "C" NOT NULL
        CHECK (verdict IN ('PASSED', 'VIOLATED', 'SKIPPED_WHEN_FALSE', 'SKIPPED_PEER_ABSENT')),
    left_value_minor            BIGINT,
    right_value_minor           BIGINT,
    abs_delta_minor             BIGINT,
    tolerance_minor             BIGINT           NOT NULL DEFAULT 0 CHECK (tolerance_minor >= 0),
    cell_refs_jcs               TEXT COLLATE "C" NOT NULL DEFAULT '[]',
    message_ru                  TEXT             NOT NULL,
    evaluated_at                BIGINT           NOT NULL,
    UNIQUE (org_id, snapshot_id, ks_id, subject_key),
    FOREIGN KEY (org_id, snapshot_id) REFERENCES tax_declaration_snapshot (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX tax_ks_finding_violated_idx ON tax_ks_finding (org_id, snapshot_id, severity) WHERE verdict = 'VIOLATED';

-- =============================================================================
-- 7. Транспортная очередь ТКС (только STAGED / SENT / FAILED_RETRYABLE; юридический статус живёт строго в tks_docflow! OPUS-Z3-17)
-- =============================================================================
CREATE TABLE tax_submission_outbox (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    flow_kind                   TEXT COLLATE "C" NOT NULL
        CHECK (flow_kind IN (
            'OUTBOUND_DECLARATION', 'INBOUND_DEMAND_1165050',
            'OUTBOUND_DEMAND_RECEIPT_6D', 'OUTBOUND_VAT_ANSWER_504', 'OUTBOUND_DOCNPNO_503'
        )),
    declaration_snapshot_id     TEXT COLLATE "C",
    adapter_code                TEXT COLLATE "C" NOT NULL
        CHECK (adapter_code IN ('ASTRAL_PLATFORM', 'KONTUR_EXTERN', 'STANDALONE_XML_PDF417')),
    authority_code              TEXT COLLATE "C" NOT NULL,
    mchd_guid                   TEXT COLLATE "C",
    ukep_signature_id           TEXT COLLATE "C",
    transport_state             TEXT COLLATE "C" NOT NULL DEFAULT 'STAGED'
        CHECK (transport_state IN ('STAGED', 'DISPATCHING', 'SENT', 'FAILED_RETRYABLE', 'EXPORTED_OFFLINE')),
    container_vaulter_ref       TEXT COLLATE "C" NOT NULL,
    created_at                  BIGINT           NOT NULL,
    updated_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, declaration_snapshot_id) REFERENCES tax_declaration_snapshot (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 7a. Единственный юридический журнал ТКС tks_docflow (включая камеральное ожидание подп. 3.1 п. 5 ст. 11.3 НК РФ, OPUS-Z3-13/17)
-- =============================================================================
CREATE TABLE tks_docflow (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    snapshot_id                 TEXT COLLATE "C",
    submission_outbox_id        TEXT COLLATE "C",
    knd_code                    TEXT COLLATE "C" NOT NULL,
    period_key                  TEXT COLLATE "C" NOT NULL,
    filing_unit_key             TEXT COLLATE "C" NOT NULL DEFAULT '{}',
    correction_no               INTEGER          NOT NULL DEFAULT 0 CHECK (correction_no >= 0),
    adapter_code                TEXT COLLATE "C" NOT NULL
        CHECK (adapter_code IN ('ASTRAL_PLATFORM', 'KONTUR_EXTERN', 'STANDALONE_XML_PDF417')),
    authority_kind              TEXT COLLATE "C" NOT NULL CHECK (authority_kind IN ('FNS', 'SFR', 'ROSSTAT')),
    authority_code              TEXT COLLATE "C" NOT NULL,
    external_docflow_id         TEXT COLLATE "C",
    docflow_state               TEXT COLLATE "C" NOT NULL
        CHECK (docflow_state IN (
            'STAGED', 'SENT_PDO', 'ACCEPTED_BY_FNS', 'ACCEPTED_CAMERAL_PENDING',
            'REJECTED_BY_FNS', 'ENTERED_AIS_NALOG3', 'CAMERAL_CLOSED', 'EXPORTED_OFFLINE'
        )),
    pdo_confirmed_at            BIGINT,
    receipt_accepted_at         BIGINT,
    entered_ais_at              BIGINT,
    cameral_deadline_on         TEXT COLLATE "C" CHECK (cameral_deadline_on IS NULL OR axioma.is_valid_iso_date(cameral_deadline_on)),
    cameral_closed_at           BIGINT,
    rejection_codes_jcs         TEXT COLLATE "C" NOT NULL DEFAULT '[]',
    mchd_guid                   TEXT COLLATE "C",
    ukep_signature_id           TEXT COLLATE "C",
    transport_archive_vaulter_ref TEXT COLLATE "C" NOT NULL,
    created_at                  BIGINT           NOT NULL,
    updated_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, adapter_code, external_docflow_id),
    FOREIGN KEY (org_id, snapshot_id) REFERENCES tax_declaration_snapshot (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX tks_docflow_ks_lookup_idx ON tks_docflow (org_id, knd_code, period_key, docflow_state);

-- =============================================================================
-- 7b. Входящие Требования ФНС (ст. 88 `5 р.д.` / ст. 93 `10 р.д.` / ст. 93.1 п. 5 `5 р.д.` + 6 р.д. квитанции + лог по artifact_sha256, OPUS-Z6-10)
-- =============================================================================
CREATE TABLE tks_demand (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    docflow_id                  TEXT COLLATE "C",
    related_snapshot_id         TEXT COLLATE "C",
    demand_knd                  TEXT COLLATE "C" NOT NULL DEFAULT '1165050',
    demand_number               TEXT COLLATE "C" NOT NULL,
    demand_date                 TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(demand_date)),
    legal_basis_kind            TEXT COLLATE "C" NOT NULL
        CHECK (legal_basis_kind IN (
            'ART88_VAT_GAP_5WD', 'ART88_CAMERAL_5WD',
            'ART93_DOCS_AUDIT_10WD', 'ART93_1_P5_SPECIFIC_DEAL_5WD', 'ART93_1_COUNTER_AUDIT_5WD'
        )),
    statutory_answer_workdays   INTEGER          NOT NULL CHECK (statutory_answer_workdays IN (5, 10)), -- Ст. 93 = 10 р.д., п. 5 ст. 93.1 = 5 р.д.!
    vat_discrepancy_codes_jcs   TEXT COLLATE "C" NOT NULL DEFAULT '[]',
    received_via_tks_at         BIGINT           NOT NULL,
    receipt_6wd_due_on          TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(receipt_6wd_due_on)), -- 6 р.д. п. 5.1 ст. 23 НК РФ (защита от блока р/с ст. 76!)
    receipt_acked_at            BIGINT,
    answer_due_on               TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(answer_due_on)),
    extension_1125045_due_on    TEXT COLLATE "C" CHECK (extension_1125045_due_on IS NULL OR axioma.is_valid_iso_date(extension_1125045_due_on)),
    extension_1125045_sent_at   BIGINT,
    response_format             TEXT COLLATE "C"
        CHECK (response_format IS NULL OR response_format IN ('ON_OTTRNDS_504_1160200', 'ON_DOCNPNO_503', 'AMENDED_RETURN_CORR')),
    demand_state                TEXT COLLATE "C" NOT NULL DEFAULT 'RECEIVED_PENDING_RECEIPT_6WD'
        CHECK (demand_state IN (
            'RECEIVED_PENDING_RECEIPT_6WD', 'RECEIPT_SENT_PREPARING_ANSWER',
            'ANSWER_SENT_COMPLETED', 'OVERDUE_RISK_76NK'
        )),
    demand_pdf_xml_vaulter_ref  TEXT COLLATE "C" NOT NULL,
    answer_vaulter_ref          TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    updated_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, docflow_id)          REFERENCES tks_docflow              (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, related_snapshot_id) REFERENCES tax_declaration_snapshot (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX tks_demand_sla_watchdog_idx ON tks_demand (org_id, demand_state, receipt_6wd_due_on, answer_due_on);

-- Поверсионный журнал ранее представленных в ИФНС артефактов (п. 5 ст. 93 НК РФ: исключает оригинал, но включает новый ИСФ по artifact_sha256!):
CREATE TABLE tks_demand_submission_log (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    demand_id                   TEXT COLLATE "C" NOT NULL,
    primary_doc_id              TEXT COLLATE "C" NOT NULL,
    artifact_sha256             TEXT COLLATE "C" NOT NULL CHECK (artifact_sha256 ~ '^[0-9a-f]{64}$'),
    ifns_code                   TEXT COLLATE "C" NOT NULL,
    includes_emchd_bundle       BOOLEAN          NOT NULL DEFAULT FALSE, -- Транзитивно включает EMCHD_1.xml + .sig + ответ ЦПРР
    submitted_at                BIGINT           NOT NULL,
    UNIQUE (org_id, demand_id, artifact_sha256),
    FOREIGN KEY (org_id, demand_id) REFERENCES tks_demand (org_id, id) ON DELETE RESTRICT
);

-- 8-параметрический установщик PG 19 ENABLE + FORCE RLS (DDL 00 §4):
CALL axioma.install_paired_force_rls('public', 'tax_vat_ledger_entry',       'org_id', NULL, NULL, TRUE,  FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'tax_usn_lot_event',          'org_id', NULL, NULL, TRUE,  FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'tax_declaration_snapshot',   'org_id', NULL, NULL, FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'tax_declaration_file',       'org_id', NULL, NULL, TRUE,  FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'tax_ks_finding',             'org_id', NULL, NULL, TRUE,  FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'tks_docflow',                'org_id', NULL, NULL, FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'tks_demand',                 'org_id', NULL, NULL, FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'tks_demand_submission_log',  'org_id', NULL, NULL, TRUE,  FALSE, FALSE);

-- =============================================================================
-- 8. Трёхсубсчётный регистр ЕНС (68.90 свободное сальдо, 68.90.R резерв 1150057/1110355, 68.90.P камеральное ожидание ст. 11.3)
--    и транши недоимок ens_arrears_tranche для кусочно-ступенчатых пеней п. 4 / п. 5.1 ст. 75 НК РФ (OPUS-Z3-12..16)
-- =============================================================================
CREATE TABLE ens_ledger_6890 (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    subaccount_code             TEXT COLLATE "C" NOT NULL
        CHECK (subaccount_code IN ('68.90', '68.90.R', '68.90.P')), -- 68.90.P изолирует уменьшение по уточнёнке до конца камеральной проверки (подп. 3.1 п. 5 ст. 11.3 НК РФ)!
    movement_kind               TEXT COLLATE "C" NOT NULL
        CHECK (movement_kind IN (
            'ENP_PAYMENT_IN', 'STATUTORY_DUE_ACCRUAL', 'RESERVE_LOCK_1150057', 'RESERVE_LOCK_1110355',
            'RESERVE_SUPERSEDE_1110355', 'RESERVE_CANCEL_ON_ARREARS', 'RESERVE_RELEASE_ON_DUE',
            'AMENDED_DECREASE_PENDING', 'CAMERAL_DECREASE_RELEASE', 'FNS_PENALTY_CHARGE', 'ENS_REFUND_OUT'
        )),
    kbk_20                      TEXT COLLATE "C" NOT NULL,
    kpp                         TEXT COLLATE "C",
    oktmo                       TEXT COLLATE "C",
    ens_window_code             TEXT COLLATE "C",
    notification_slot_key       TEXT COLLATE "C",          -- Ключ замещения уведомления КНД 1110355 (org:kpp:kbk:oktmo:period_code:year, OPUS-Z3-15)
    statutory_due_date          TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(statutory_due_date)),
    signed_amount_minor         BIGINT           NOT NULL CHECK (signed_amount_minor <> 0),
    source_entry_id             TEXT COLLATE "C" NOT NULL,
    fns_1160082_match_ref       TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, source_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX ens_ledger_6890_match_idx ON ens_ledger_6890 (org_id, subaccount_code, statutory_due_date, kbk_20, id);

-- Возрастные FIFO-транши недоимок ЕНС для расчёта пеней по п. 4 / п. 5.1 ст. 75 НК РФ (1/300 -> 1/150 -> 1/300 ключевой ставки ЦБ из .atcp):
CREATE TABLE ens_arrears_tranche (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    obligation_kbk_20           TEXT COLLATE "C" NOT NULL,
    formed_on                   TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(formed_on)), -- День возникновения конкретной недоимки для отсчёта 1..30 / 31..90 / 91+ дн.
    initial_arrears_minor       BIGINT           NOT NULL CHECK (initial_arrears_minor > 0),
    remaining_arrears_minor     BIGINT           NOT NULL CHECK (remaining_arrears_minor >= 0 AND remaining_arrears_minor <= initial_arrears_minor),
    accrued_penalty_minor       BIGINT           NOT NULL DEFAULT 0 CHECK (accrued_penalty_minor >= 0),
    status                      TEXT COLLATE "C" NOT NULL DEFAULT 'OPEN' CHECK (status IN ('OPEN', 'SETTLED_FIFO')),
    penalty_trace_jcs           TEXT COLLATE "C" NOT NULL DEFAULT '[]',
    created_at                  BIGINT           NOT NULL,
    updated_at                  BIGINT           NOT NULL
);
CREATE INDEX ens_arrears_fifo_open_idx ON ens_arrears_tranche (org_id, formed_on, id) WHERE status = 'OPEN';

-- =============================================================================
-- 9. Четырёхпроходная автосверка ЕНС: КНД 1120502 (Справка о сальдо) + КНД 1160082 (Принадлежность сумм ЕНП, OPUS-Z3-16)
-- =============================================================================
CREATE TABLE ens_reconciliation_run (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    as_of_date                  TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(as_of_date)),
    ion_1166101_request_ref     TEXT COLLATE "C",
    xml_1120502_saldo_ref       TEXT COLLATE "C" NOT NULL, -- Обязательная Справка о наличии сальдо ЕНС (КНД 1120502)
    xml_1160082_alloc_ref       TEXT COLLATE "C",          -- Справка о принадлежности сумм ЕНП (КНД 1160082)
    local_6890_free_minor       BIGINT           NOT NULL,
    fns_1120502_free_minor      BIGINT           NOT NULL,
    local_6890r_reserved_minor  BIGINT           NOT NULL,
    fns_1120502_reserved_minor  BIGINT           NOT NULL,
    local_6890p_cameral_minor   BIGINT           NOT NULL DEFAULT 0, -- Исключено из свободного сальдо до закрытия камералки!
    recon_status                TEXT COLLATE "C" NOT NULL
        CHECK (recon_status IN ('MATCHED_EXACT', 'DISCREPANCIES_CLASSIFIED', 'DRAFT_ACTIONS_READY')),
    classified_items_jcs        TEXT COLLATE "C" NOT NULL DEFAULT '[]', -- Коды: OKTMO_MISMATCH, PENALTY_TRANCHE, FIFO_ARREARS, TRANSIT, ASSESSMENT, PENDING_CAMERAL_DECREASE
    created_at                  BIGINT           NOT NULL,
    CHECK (
        recon_status <> 'MATCHED_EXACT' OR (
            local_6890_free_minor = fns_1120502_free_minor AND
            local_6890r_reserved_minor = fns_1120502_reserved_minor
        )
    )
);
```

---

## 2. Контур ФСБУ 2025–2027 (`crates/aifina-assets`: ФСБУ 6/26/14 ОС и НМА, ФСБУ 25 Модификации п. 21 -> `91`, ФСБУ 28 Инвентаризация по партиям)

```sql
-- =============================================================================
-- 1. Инвентарный объект ОС / НМА / ППА / Капвложений (с реквизитами 08, дооценки 83, обесценения 02.03 и нелинейных пулов НУ)
-- =============================================================================
CREATE TABLE fa_asset (
    id                              TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                          TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    asset_class                     TEXT COLLATE "C" NOT NULL
        CHECK (asset_class IN ('FA_01', 'INTANGIBLE_04', 'LEASE_PPA_01_03', 'CAPEX_08', 'LOW_VALUE_OFFBALANCE')),
    inventory_number                TEXT COLLATE "C" NOT NULL,
    name                            TEXT             NOT NULL,
    cip_cost_item_08                TEXT COLLATE "C",          -- Субсчёт/статья капвложений ФСБУ 26/2020 (08.01..08.08)
    commissioned_on                 TEXT COLLATE "C" CHECK (commissioned_on IS NULL OR axioma.is_valid_iso_date(commissioned_on)),
    disposed_on                     TEXT COLLATE "C" CHECK (disposed_on IS NULL OR axioma.is_valid_iso_date(disposed_on)),
    mol_party_id                    TEXT COLLATE "C",
    direction_id                    TEXT COLLATE "C",
    revaluation_reserve_83_minor    BIGINT           NOT NULL DEFAULT 0 CHECK (revaluation_reserve_83_minor >= 0), -- Канал oci_83 ПБУ 18/02 № 121н
    impairment_accum_02_03_minor    BIGINT           NOT NULL DEFAULT 0 CHECK (impairment_accum_02_03_minor >= 0), -- Накопленное обесценение п. 38 ФСБУ 6 (МСФО IAS 36)
    depr_method_nu                  TEXT COLLATE "C" NOT NULL DEFAULT 'LINEAR' CHECK (depr_method_nu IN ('LINEAR', 'NONLINEAR_259_2', 'NONE')),
    amort_group_nu                  INTEGER          CHECK (amort_group_nu IS NULL OR amort_group_nu BETWEEN 1 AND 10),
    nonlinear_pool_code             TEXT COLLATE "C",          -- Суммарный баланс амортизационной группы ст. 259.2 НК РФ
    nu_amort_bonus_bps              INTEGER          NOT NULL DEFAULT 0 CHECK (nu_amort_bonus_bps IN (0, 1000, 3000)),
    status                          TEXT COLLATE "C" NOT NULL
        CHECK (status IN ('CAPEX_IN_PROGRESS', 'ACTIVE_DEPRECIATING', 'CONSERVED', 'DISPOSED')),
    created_at                      BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, inventory_number),
    FOREIGN KEY (org_id, mol_party_id) REFERENCES party_party   (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, direction_id) REFERENCES ref_direction (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 2. Битемпоральные ревизии ОС fa_asset_revision (синхронизировано с 0003/0004.sql: superseded_at + составной отложенный FK)
-- =============================================================================
CREATE TABLE fa_asset_revision (
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    asset_id                TEXT COLLATE "C" NOT NULL CHECK (asset_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    gross_cost_bu_minor     BIGINT           NOT NULL CHECK (gross_cost_bu_minor >= 0),
    salvage_value_bu_minor  BIGINT           NOT NULL DEFAULT 0 CHECK (salvage_value_bu_minor >= 0 AND salvage_value_bu_minor <= gross_cost_bu_minor),
    useful_life_months_bu   INTEGER          NOT NULL CHECK (useful_life_months_bu > 0),
    depr_method_bu          TEXT COLLATE "C" NOT NULL CHECK (depr_method_bu IN ('LINEAR', 'DIMINISHING', 'UNITS_OF_PRODUCTION')),
    valid_from              TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(valid_from)),
    valid_to                TEXT COLLATE "C" CHECK (valid_to IS NULL OR axioma.is_valid_iso_date(valid_to)),
    recorded_at             BIGINT           NOT NULL,
    superseded_at           BIGINT,
    superseded_by_id        TEXT COLLATE "C",
    created_at              BIGINT           NOT NULL,
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, asset_id)         REFERENCES fa_asset          (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, superseded_by_id) REFERENCES fa_asset_revision (org_id, id) DEFERRABLE INITIALLY DEFERRED,
    CHECK ((superseded_by_id IS NULL) = (superseded_at IS NULL)),
    CHECK (valid_to IS NULL OR valid_to > valid_from),
    CONSTRAINT excl_fa_asset_revision_active_slice
    EXCLUDE USING gist (
        org_id WITH =,
        asset_id WITH =,
        daterange(axioma.parse_iso_date(valid_from), axioma.parse_iso_date(valid_to), '[)') WITH &&
    )
    WHERE (superseded_by_id IS NULL)
);

-- =============================================================================
-- 3. Договор аренды ФСБУ 25/2018 + Модификации п. 21 fa_lease_modification (частичное сужение объёма -> P&L 91!)
-- =============================================================================
CREATE TABLE fa_lease_contract (
    id                              TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                          TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    contract_id                     TEXT COLLATE "C" NOT NULL,
    ppa_asset_id                    TEXT COLLATE "C",
    accounting_mode                 TEXT COLLATE "C" NOT NULL
        CHECK (accounting_mode IN ('SHORT_OR_LOW_VALUE_001', 'PPA_UNDISCOUNTED_SME', 'FULL_DISCOUNTED')),
    discount_method                 TEXT COLLATE "C" NOT NULL DEFAULT 'MONTHLY_NOMINAL'
        CHECK (discount_method IN ('NONE', 'MONTHLY_NOMINAL', 'DAILY_ACT_365', 'XIRR_EXACT')),
    annual_discount_rate_nano       BIGINT           NOT NULL DEFAULT 0 CHECK (annual_discount_rate_nano >= 0),
    revision_seq                    INTEGER          NOT NULL DEFAULT 1 CHECK (revision_seq >= 1),
    commencement_date               TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(commencement_date)),
    lease_end_date                  TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(lease_end_date)),
    initial_oa_net_minor            BIGINT           NOT NULL DEFAULT 0,
    initial_ppa_0103_minor          BIGINT           NOT NULL DEFAULT 0,
    unamortized_disc_76075_minor    BIGINT           NOT NULL DEFAULT 0,
    status                          TEXT COLLATE "C" NOT NULL CHECK (status IN ('ACTIVE', 'MODIFIED_SUPERSEDED', 'COMPLETED', 'TERMINATED')),
    created_at                      BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, contract_id)  REFERENCES cat_contract (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, ppa_asset_id) REFERENCES fa_asset     (org_id, id) ON DELETE RESTRICT
);

CREATE TABLE fa_lease_modification (
    id                              TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                          TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    lease_contract_id               TEXT COLLATE "C" NOT NULL,
    from_revision_seq               INTEGER          NOT NULL,
    to_revision_seq                 INTEGER          NOT NULL CHECK (to_revision_seq = from_revision_seq + 1),
    effective_on                    TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(effective_on)),
    modification_kind               TEXT COLLATE "C" NOT NULL
        CHECK (modification_kind IN ('RATE_OR_TERM_REMEASURE', 'PARTIAL_SCOPE_REDUCTION_P21', 'EARLY_TERMINATION')),
    scope_reduction_share_bps       INTEGER          NOT NULL DEFAULT 0 CHECK (scope_reduction_share_bps BETWEEN 0 AND 10000),
    ppa_derecognized_minor          BIGINT           NOT NULL DEFAULT 0, -- Пропорциональное списание ППА (01.03/02.03) при сужении площади/предмета аренды п. 21 ФСБУ 25
    oa_derecognized_minor           BIGINT           NOT NULL DEFAULT 0,
    pnl_91_gain_loss_minor          BIGINT           NOT NULL DEFAULT 0, -- Разница списания ППА и ОА относится напрямую на прочие доходы/расходы счёта 91!
    remeasure_ppa_delta_minor       BIGINT           NOT NULL DEFAULT 0,
    journal_entry_id                TEXT COLLATE "C" NOT NULL,
    created_at                      BIGINT           NOT NULL,
    UNIQUE (org_id, lease_contract_id, to_revision_seq),
    FOREIGN KEY (org_id, lease_contract_id) REFERENCES fa_lease_contract (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, journal_entry_id)  REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT
);

CREATE TABLE fa_lease_schedule (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    lease_contract_id           TEXT COLLATE "C" NOT NULL,
    revision_seq                INTEGER          NOT NULL,
    period_no                   INTEGER          NOT NULL CHECK (period_no >= 1),
    due_date                    TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(due_date)),
    opening_oa_net_minor        BIGINT           NOT NULL CHECK (opening_oa_net_minor >= 0),
    payment_net_minor           BIGINT           NOT NULL CHECK (payment_net_minor >= 0),
    payment_vat_minor           BIGINT           NOT NULL DEFAULT 0 CHECK (payment_vat_minor >= 0),
    interest_9102_minor         BIGINT           NOT NULL DEFAULT 0 CHECK (interest_9102_minor >= 0),
    principal_reduction_minor   BIGINT           NOT NULL DEFAULT 0,
    closing_oa_net_minor        BIGINT           NOT NULL CHECK (closing_oa_net_minor >= 0),
    interest_entry_id           TEXT COLLATE "C",
    UNIQUE (org_id, lease_contract_id, revision_seq, period_no),
    FOREIGN KEY (org_id, lease_contract_id) REFERENCES fa_lease_contract (org_id, id) ON DELETE RESTRICT,
    CHECK (opening_oa_net_minor + interest_9102_minor - payment_net_minor = closing_oa_net_minor)
);

CREATE TABLE inv_stocktake_doc (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    warehouse_id                TEXT COLLATE "C" NOT NULL,
    mol_party_id                TEXT COLLATE "C" NOT NULL,
    stocktake_reason            TEXT COLLATE "C" NOT NULL
        CHECK (stocktake_reason IN ('ANNUAL_MANDATORY', 'MOL_CHANGE', 'THEFT_DAMAGE', 'REORG_LIQUIDATION')),
    snapshot_movement_seq       BIGINT           NOT NULL,
    counted_on                  TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(counted_on)),
    surplus_bu_minor            BIGINT           NOT NULL DEFAULT 0,
    surplus_nu_250_minor        BIGINT           NOT NULL DEFAULT 0,
    shortage_natural_loss_minor BIGINT           NOT NULL DEFAULT 0,
    shortage_above_norm_minor   BIGINT           NOT NULL DEFAULT 0,
    shortage_lot_breakdown_jcs  TEXT COLLATE "C" NOT NULL DEFAULT '[]', -- Связывает недостачу с root_cost_lot_id для закрытия партий УСН 15% (WRITEOFF_LOSS, OPUS-Z3-09)!
    restore_vat_on_shortage     BOOLEAN          NOT NULL DEFAULT FALSE,
    status                      TEXT COLLATE "C" NOT NULL CHECK (status IN ('COUNTING', 'COMMISSION_SIGNED', 'POSTED_94')),
    posted_entry_id             TEXT COLLATE "C",
    vaulter_inv_act_ref         TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, mol_party_id)    REFERENCES party_party       (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, posted_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT
);
```

---

## 3. Банк и Казначейство (`crates/aifina-treasury`: `bnk_statement_observation` + `L2/L4` дедуп, `fin_cash_scope`, Эквайринг `57.03`, Приказ № 58н, 0 auto-debit, `OPUS-Z6-01..05, 14`)

```sql
-- =============================================================================
-- 1. Банковские подключения и единый контур денежных эквивалентов fin_cash_scope (БФО 1250 === ОДДС 4500, OPUS-Z6-05/14)
-- =============================================================================
CREATE TABLE bnk_connection (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    provider_code               TEXT COLLATE "C" NOT NULL
        CHECK (provider_code IN ('TBANK', 'SBER', 'ALFA', 'TOCHKA', 'VTB', 'MODULBANK', 'CBR_OPENAPI', 'OFFLINE_FILE_1C_ISO')),
    account_20                  TEXT COLLATE "C" NOT NULL CHECK (length(account_20) = 20),
    bik_9                       TEXT COLLATE "C" NOT NULL CHECK (length(bik_9) = 9),
    currency                    TEXT COLLATE "C" NOT NULL REFERENCES ref_currency (code),
    gl_account_version_id       TEXT COLLATE "C" NOT NULL, -- 51 / 52.тек / 52.тр / 55.04 / 55.ИГК
    is_earmarked_igk            BOOLEAN          NOT NULL DEFAULT FALSE,
    fx_control_pending          BOOLEAN          NOT NULL DEFAULT FALSE, -- TRUE на транзитном 52.тр до справки 181-И: исключается из свободного остатка B_0^free (OPUS-Z6-05)!
    igk_contract_id             TEXT COLLATE "C",
    is_ausn_authorized_bank     BOOLEAN          NOT NULL DEFAULT FALSE,
    proxyma_secret_ref          TEXT COLLATE "C",
    status                      TEXT COLLATE "C" NOT NULL CHECK (status IN ('ACTIVE', 'TOKEN_EXPIRED', 'DISABLED')),
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, account_20, bik_9),
    FOREIGN KEY (org_id, gl_account_version_id) REFERENCES fin_account_version (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, igk_contract_id)       REFERENCES cat_contract        (org_id, id) ON DELETE RESTRICT
);

-- Единый реестр границы денежных средств и эквивалентов для БФО стр. 1250 и ОДДС стр. 4500 (OPUS-Z6-14):
CREATE TABLE fin_cash_scope (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    account_version_id          TEXT COLLATE "C" NOT NULL,
    include_in_bfo_1250         BOOLEAN          NOT NULL DEFAULT TRUE, -- Включает 50, 51, 52, 57.03 и депозиты ORIGINAL_TERM_LE_3M; внутренние переводы внутри scope сокращаются в ОДДС!
    is_cash_equivalent          BOOLEAN          NOT NULL DEFAULT FALSE,
    equiv_basis                 TEXT COLLATE "C" CHECK (equiv_basis IS NULL OR equiv_basis IN ('ON_DEMAND', 'ORIGINAL_TERM_LE_3M')), -- Срок считается строго от первоначального размещения, а не по остатку до 31.12!
    is_restricted_disclosure    BOOLEAN          NOT NULL DEFAULT FALSE, -- TRUE для 55.ИГК и 52.тр (раскрывается в Пояснениях БФО, исключается из B_0^free)
    created_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, account_version_id),
    FOREIGN KEY (org_id, account_version_id) REFERENCES fin_account_version (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 2. Журнал наблюдений выписки bnk_statement_observation + производные операции bnk_statement_tx (Idea #5, OPUS-Z6-01/02)
-- (a) L2 occurrence_seq назначается по БД под pg_advisory_xact_lock(org||acct_20||value_date) без перезаписи неизменяемого provider_tx_id на страницах API!
-- (b) L4 ClosedDayAuthoritativeReconcile сверяет мультимножества закрытого дня (camt.053/API closed > .txt > webhook) и гасит дубли через SUPERSEDED_BY_L4!
-- =============================================================================
CREATE TABLE bnk_statement_tx (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    connection_id               TEXT COLLATE "C" NOT NULL,
    settlement_state            TEXT COLLATE "C" NOT NULL
        CHECK (settlement_state IN ('PENDING_HOLD', 'POSTED_SETTLED', 'SUPERSEDED_BY_L4')),
    authority_rank              INTEGER          NOT NULL DEFAULT 10 CHECK (authority_rank IN (10, 20, 30)), -- 30=CLOSED_CAMT_API, 20=TXT_1C, 10=INTRADAY_WEBHOOK
    provider_tx_id              TEXT COLLATE "C",
    provider_tx_id_mutable      BOOLEAN          NOT NULL DEFAULT FALSE,
    econ_fp_sha256              TEXT COLLATE "C" NOT NULL, -- SHA256(acct_20|ccy|booking_value_date|dir|minor|cp_acc:cp_inn|lstripZeros(doc_no))
    occurrence_seq              INTEGER          NOT NULL DEFAULT 1 CHECK (occurrence_seq >= 1),
    dedup_slot_key              TEXT COLLATE "C",          -- SHA256(econ_fp || '|' || occurrence_seq)
    value_date                  TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(value_date)),
    currency                    TEXT COLLATE "C" NOT NULL REFERENCES ref_currency (code),
    direction                   TEXT COLLATE "C" NOT NULL CHECK (direction IN ('IN', 'OUT')),
    amount_minor                BIGINT           NOT NULL CHECK (amount_minor > 0),
    doc_no_norm                 TEXT COLLATE "C" NOT NULL,
    counterparty_inn            TEXT COLLATE "C",
    counterparty_kpp            TEXT COLLATE "C",
    counterparty_account_20     TEXT COLLATE "C",
    counterparty_bik_9          TEXT COLLATE "C",
    untrusted_purpose_raw       TEXT             NOT NULL,
    qrc_or_sbp_trx_id           TEXT COLLATE "C",
    rrn_code                    TEXT COLLATE "C",
    ausn_tax_markup             TEXT COLLATE "C" CHECK (ausn_tax_markup IS NULL OR ausn_tax_markup IN ('TAXABLE_INC', 'TAXABLE_EXP', 'NON_TAXABLE')),
    journal_entry_id            TEXT COLLATE "C",
    superseded_by_tx_id         TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, connection_id)       REFERENCES bnk_connection    (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, journal_entry_id)    REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, superseded_by_tx_id) REFERENCES bnk_statement_tx  (org_id, id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX bnk_tx_immutable_provider_uq
    ON bnk_statement_tx (org_id, connection_id, provider_tx_id)
    WHERE provider_tx_id IS NOT NULL AND NOT provider_tx_id_mutable;
CREATE UNIQUE INDEX bnk_tx_settled_dedup_slot_uq
    ON bnk_statement_tx (org_id, connection_id, dedup_slot_key)
    WHERE settlement_state = 'POSTED_SETTLED' AND dedup_slot_key IS NOT NULL;

CREATE TABLE bnk_statement_observation (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    connection_id               TEXT COLLATE "C" NOT NULL,
    statement_tx_id             TEXT COLLATE "C" NOT NULL,
    source_channel              TEXT COLLATE "C" NOT NULL CHECK (source_channel IN ('WEBHOOK_L1', 'API_PAGED_L2', 'FILE_1C_TXT', 'CLOSED_DAY_AUTHORITATIVE_L4')),
    authority_rank              INTEGER          NOT NULL CHECK (authority_rank IN (10, 20, 30)),
    booking_date                TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(booking_date)),
    closing_balance_cur_minor   BIGINT,                    -- Заполняется на L4 для сверки DailyBalanceReconciler в валюте счёта!
    raw_payload_sha256          TEXT COLLATE "C" NOT NULL CHECK (raw_payload_sha256 ~ '^[0-9a-f]{64}$'),
    observed_at                 BIGINT           NOT NULL,
    FOREIGN KEY (org_id, connection_id)   REFERENCES bnk_connection   (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, statement_tx_id) REFERENCES bnk_statement_tx (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 3. Пакетная сверка эквайринга и СБП на 57.03 (с учётом чарджбэков, удержаний резерва, переноса долга и AMBIGUOUS FIFO-окна, OPUS-Z6-03/04)
-- =============================================================================
CREATE TABLE bnk_acquiring_batch (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    connection_id               TEXT COLLATE "C" NOT NULL,
    channel_kind                TEXT COLLATE "C" NOT NULL
        CHECK (channel_kind IN ('CARD_ACQUIRING_22VAT', 'SBP_NSPK_EXEMPT', 'DIGITAL_RUBLE')),
    merchant_terminal_id        TEXT COLLATE "C" NOT NULL,
    settlement_tx_id            TEXT COLLATE "C",
    gross_sales_minor           BIGINT           NOT NULL CHECK (gross_sales_minor >= 0),
    gross_refunds_minor         BIGINT           NOT NULL DEFAULT 0 CHECK (gross_refunds_minor >= 0),
    chargebacks_net_minor       BIGINT           NOT NULL DEFAULT 0, -- Чарджбэки минус выигранные диспуты (Дт 76.ЧБ Кт 57.03)
    rolling_reserve_delta_minor BIGINT           NOT NULL DEFAULT 0,
    carry_delta_minor           BIGINT           NOT NULL DEFAULT 0, -- Перенос отрицательного остатка между реестрами возмещения
    bank_fee_total_minor        BIGINT           NOT NULL DEFAULT 0 CHECK (bank_fee_total_minor >= 0),
    bank_fee_vat22_minor        BIGINT           NOT NULL DEFAULT 0 CHECK (bank_fee_vat22_minor >= 0), -- Строго из месячного УПД банка!
    net_payout_minor            BIGINT           NOT NULL, -- Знаковая величина (допускает списание банком при превышении чарджбэков!)
    match_mode                  TEXT COLLATE "C" NOT NULL
        CHECK (match_mode IN ('SLIP_EXACT_RRN_QRC', 'FIFO_WINDOW_UNIQUE', 'AMBIGUOUS_UNALLOCATED', 'MATCHED_5703_FINAL', 'DISCREPANCY_HOLD')),
    fee_upd_invoice_id          TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, connection_id)    REFERENCES bnk_connection   (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, settlement_tx_id) REFERENCES bnk_statement_tx (org_id, id) ON DELETE RESTRICT,
    CHECK (channel_kind <> 'SBP_NSPK_EXEMPT' OR bank_fee_vat22_minor = 0),
    CHECK (
        gross_sales_minor - gross_refunds_minor - chargebacks_net_minor
        - bank_fee_total_minor - rolling_reserve_delta_minor + carry_delta_minor = net_payout_minor
    )
);

-- =============================================================================
-- 4. Исходящее платёжное поручение по 762-П и Приказу Минфина № 58н (ai_forbidden!)
-- =============================================================================
CREATE TABLE bnk_payment_order_58n (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    connection_id               TEXT COLLATE "C" NOT NULL,
    payment_request_id          TEXT COLLATE "C",
    order_number                TEXT COLLATE "C" NOT NULL,
    order_date                  TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(order_date)),
    payment_kind                TEXT COLLATE "C" NOT NULL
        CHECK (payment_kind IN ('COMMERCIAL', 'BUDGET_ENP_58N', 'BUDGET_SFR_TRAUMA_6911', 'SALARY_762P', 'FSSP_GARNISHMENT', 'GOV_IGK')),
    amount_minor                BIGINT           NOT NULL CHECK (amount_minor > 0),
    vat_amount_minor            BIGINT           NOT NULL DEFAULT 0 CHECK (vat_amount_minor >= 0),
    payee_party_id              TEXT COLLATE "C" NOT NULL,
    payee_inn                   TEXT COLLATE "C" NOT NULL,
    payee_kpp                   TEXT COLLATE "C" NOT NULL,
    payee_account_20            TEXT COLLATE "C" NOT NULL,
    payee_bik_9                 TEXT COLLATE "C" NOT NULL,
    field_20_income_code        TEXT COLLATE "C" CHECK (field_20_income_code IS NULL OR field_20_income_code IN ('1', '2', '3', '4', '5')),
    field_21_priority           TEXT COLLATE "C" NOT NULL DEFAULT '5' CHECK (field_21_priority IN ('1', '2', '3', '4', '5')),
    field_22_uin_or_igk         TEXT COLLATE "C" NOT NULL DEFAULT '0',
    field_24_purpose            TEXT             NOT NULL,
    field_101_payer_status      TEXT COLLATE "C",
    field_102_payer_kpp         TEXT COLLATE "C",
    field_104_kbk               TEXT COLLATE "C",
    field_105_oktmo             TEXT COLLATE "C",
    third_party_payer_jcs       TEXT COLLATE "C",
    preflight_76nk_zsk_npd_ok   BOOLEAN          NOT NULL DEFAULT FALSE,
    status                      TEXT COLLATE "C" NOT NULL
        CHECK (status IN ('DRAFT', 'VALIDATED_58N', 'EXPORTED_FOR_HUMAN_SIGN_IN_BANK', 'EXECUTED_SETTLED', 'CANCELLED')),
    created_by_human_id         TEXT COLLATE "C" NOT NULL,
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, connection_id)  REFERENCES bnk_connection (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, payee_party_id) REFERENCES party_party    (org_id, id) ON DELETE RESTRICT,
    CHECK (
        payment_kind <> 'BUDGET_ENP_58N' OR third_party_payer_jcs IS NOT NULL OR (
            field_101_payer_status = '01' AND field_102_payer_kpp = '0' AND
            field_105_oktmo = '0' AND payee_kpp = '770701001' AND field_104_kbk = '18201061201010000510'
        )
    )
);

-- =============================================================================
-- 5. Заявка Казначейства и 6. Прогноз кассовых разрывов P10/P50/P90 (без 55.ИГК, 52.тр fx_control_pending и 68.90.P!)
-- =============================================================================
CREATE TABLE trs_payment_request (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    treasury_mode               TEXT COLLATE "C" NOT NULL CHECK (treasury_mode IN ('SOLO_FASTTRACK', 'CONTROLLED_MATRIX')),
    direction_id                TEXT COLLATE "C",
    article_id                  TEXT COLLATE "C" NOT NULL,
    payee_party_id              TEXT COLLATE "C" NOT NULL,
    contract_id                 TEXT COLLATE "C",
    planned_pay_date            TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(planned_pay_date)),
    amount_minor                BIGINT           NOT NULL CHECK (amount_minor > 0),
    currency                    TEXT COLLATE "C" NOT NULL REFERENCES ref_currency (code),
    priority_bucket             TEXT COLLATE "C" NOT NULL CHECK (priority_bucket IN ('P0_TAX_SALARY', 'P1_CRITICAL_VENDOR', 'P2_REGULAR', 'P3_DEFERABLE')),
    bec_quarantine_hold         BOOLEAN          NOT NULL DEFAULT FALSE, -- Снимается только после первой оплаты на новый р/с, одобренной другим лицом (OPUS-Z5-19)
    authz_approval_id           TEXT COLLATE "C",
    status                      TEXT COLLATE "C" NOT NULL
        CHECK (status IN ('DRAFT', 'PENDING_APPROVAL', 'BEC_HOLD', 'APPROVED_IN_CALENDAR', 'ORDERED_TO_BANK', 'PAID', 'REJECTED')),
    created_by                  TEXT COLLATE "C" NOT NULL,
    created_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, direction_id)   REFERENCES ref_direction (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, article_id)     REFERENCES ref_article   (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, payee_party_id) REFERENCES party_party   (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, contract_id)    REFERENCES cat_contract  (org_id, id) ON DELETE RESTRICT,
    CHECK (status NOT IN ('APPROVED_IN_CALENDAR', 'ORDERED_TO_BANK') OR NOT bec_quarantine_hold)
);

CREATE TABLE trs_cash_forecast_snap (
    id                              TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                          TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    generated_on                    TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(generated_on)),
    horizon_days                    INTEGER          NOT NULL CHECK (horizon_days IN (30, 90)),
    free_cash_b0_minor              BIGINT           NOT NULL, -- Без 55.ИГК, без 52.тр (fx_control_pending), без 68.90.P и за минусом предстоящих обязательств ЕНС!
    earmarked_igk_excluded_minor    BIGINT           NOT NULL DEFAULT 0,
    fx_transit_excluded_minor       BIGINT           NOT NULL DEFAULT 0,
    ens_upcoming_reserve_minor      BIGINT           NOT NULL DEFAULT 0,
    min_balance_p10_minor           BIGINT           NOT NULL,
    min_balance_p50_minor           BIGINT           NOT NULL,
    min_balance_p90_minor           BIGINT           NOT NULL,
    first_cash_gap_date             TEXT COLLATE "C",
    daily_series_jcs                TEXT COLLATE "C" NOT NULL,
    created_at                      BIGINT           NOT NULL
);
```

---

## 4. Первичка РФ (`crates/aifina-docs` + `packs/ru/connector`: `N(26.11)`, ЮЗЭДО, Доверенное время `[t_precheck, T_tsp]`, МЧД `003 <= 250 LOC` и Архив `CryptoProvider` `doc_archive_evidence`, `OPUS-Z6-06..11`)

```sql
-- =============================================================================
-- 1. Шапка первичного документа РФ 2026+ (4 даты перехода права/приёмки/СФ/согласия и защита Скан <-> ЭДО, OPUS-Z6-08/11)
-- =============================================================================
CREATE TABLE doc_primary_header (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    doc_header_id               TEXT COLLATE "C" NOT NULL,
    primary_kind                TEXT COLLATE "C" NOT NULL
        CHECK (primary_kind IN (
            'INVOICE_501', 'UPD_503', 'UKD_502', 'UKD_501_LEGACY', 'PAPER_TORG12', 'PAPER_ACT',
            'ETRN_2026', 'CASH_PKO_KO1', 'CASH_RKO_KO2', 'ADVANCE_REPORT_AO1', 'RECONCILIATION_ACT', 'ACCOUNTING_MEMO'
        )),
    upd_status_code             TEXT COLLATE "C" CHECK (upd_status_code IS NULL OR upd_status_code IN ('1', '2')),
    fdop_circumstance_code      TEXT COLLATE "C",
    document_date               TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(document_date)),
    title_transfer_date         TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(title_transfer_date)), -- Определяет товары в пути 41.ТП при переходе права на складе продавца!
    physical_receipt_date       TEXT COLLATE "C" CHECK (physical_receipt_date IS NULL OR axioma.is_valid_iso_date(physical_receipt_date)), -- ДатаПрин на складе покупателя
    sf_received_at              BIGINT,                    -- Момент подтверждения оператора ЭДО для «правила 25-го числа» п. 1.1 ст. 172 НК РФ
    buyer_consent_at            BIGINT,                    -- Момент согласия покупателя на уменьшение цены УКД (п. 10 ст. 172 НК РФ)
    posted_at                   BIGINT,
    deal_fingerprint_sha256     TEXT COLLATE "C" NOT NULL,
    duplicate_candidate_key     TEXT COLLATE "C" NOT NULL, -- (seller_inn || ':' || buyer_inn || ':' || norm_doc_no || ':' || year): блокирует дубль Скан <-> ЭДО при расхождении OCR +-1 коп.!
    duplicate_guard_state       TEXT COLLATE "C" NOT NULL DEFAULT 'CLEAR'
        CHECK (duplicate_guard_state IN ('CLEAR', 'POSSIBLE_DUPLICATE_HARD_BLOCK', 'MERGED_SCAN_WITH_EDO')),
    tax_period_snapshot_id      TEXT COLLATE "C",          -- Если заполнен, поздний ИСФ/УКД автоматически создаёт задачу уточнённой декларации!
    net_total_minor             BIGINT           NOT NULL,
    vat_total_minor             BIGINT           NOT NULL,
    gross_total_minor           BIGINT           NOT NULL CHECK (net_total_minor + vat_total_minor = gross_total_minor),
    archive_retention_category  TEXT COLLATE "C" NOT NULL DEFAULT 'STD_5Y'
        CHECK (archive_retention_category IN ('STD_5Y', 'INSURANCE_6Y', 'FA_5Y_POST_EXIT', 'LOSS_CARRY_283_OPEN', 'HR_50Y', 'HR_75Y')),
    retention_until_date        TEXT COLLATE "C",          -- NULL при открытом холде LOSS_CARRY_283_OPEN / активном ОС
    vaulter_pdfa_ref            TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, doc_header_id) REFERENCES doc_header (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX doc_primary_dedup_idx ON doc_primary_header (org_id, duplicate_candidate_key, gross_total_minor);

-- =============================================================================
-- 2. Строка первичного документа в точности N(26.11) Таблицы ФНС № 970 (0 float!)
-- =============================================================================
CREATE TABLE doc_primary_line (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    primary_header_id           TEXT COLLATE "C" NOT NULL,
    line_no                     INTEGER          NOT NULL CHECK (line_no >= 1),
    item_variant_id             TEXT COLLATE "C",
    raw_description             TEXT             NOT NULL,
    okei_code                   TEXT COLLATE "C" NOT NULL,
    qty_scaled_11               NUMERIC(28, 0)   NOT NULL,
    price_scaled_11             NUMERIC(28, 0)   NOT NULL,
    net_minor                   BIGINT           NOT NULL,
    vat_rate_code               TEXT COLLATE "C" NOT NULL,
    vat_minor                   BIGINT           NOT NULL,
    gross_minor                 BIGINT           NOT NULL CHECK (net_minor + vat_minor = gross_minor),
    vat_treatment               TEXT COLLATE "C" NOT NULL
        CHECK (vat_treatment IN ('DEDUCTIBLE_19', 'INCLUDED_IN_COST', 'DISTRIBUTABLE_170')),
    country_origin_code         TEXT COLLATE "C",
    customs_gtd_or_rnpt         TEXT COLLATE "C",
    marking_mode                TEXT COLLATE "C" NOT NULL DEFAULT 'NONE' CHECK (marking_mode IN ('NONE', 'OSU_GTIN', 'KIZ_PIECE')),
    ocr_bbox_json               TEXT COLLATE "C",
    UNIQUE (org_id, primary_header_id, line_no),
    FOREIGN KEY (org_id, primary_header_id) REFERENCES doc_primary_header (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 3. Мультиоператорный конверт ЮЗЭДО (Диадок V8 / СБИС 4-tuple / ГИС ЭПД + УС 2027-01-11)
-- =============================================================================
CREATE TABLE doc_edo_envelope (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    primary_header_id           TEXT COLLATE "C",
    provider_code               TEXT COLLATE "C" NOT NULL CHECK (provider_code IN ('DIADOC', 'SABY', 'GIS_EPD', 'OFFLINE_ZIP')),
    box_id                      TEXT COLLATE "C" NOT NULL,
    external_message_id         TEXT COLLATE "C" NOT NULL,
    external_entity_id          TEXT COLLATE "C" NOT NULL,
    is_roaming                  BOOLEAN          NOT NULL DEFAULT FALSE,
    direction                   TEXT COLLATE "C" NOT NULL CHECK (direction IN ('INBOUND', 'OUTBOUND')),
    universal_msg_code          TEXT COLLATE "C" CHECK (universal_msg_code IS NULL OR universal_msg_code IN ('1999', '2007', '2999', '3999', '4002', '4003', 'BLRAPN')),
    edo_state                   TEXT COLLATE "C" NOT NULL
        CHECK (edo_state IN (
            'IN_RECEIVED_RAW', 'IN_ACK_1999', 'IN_HOLD_MCHD_2007', 'IN_CLARIFY_2999',
            'IN_REJECT_3999', 'COMPLETED_SIGNED_BOTH', 'QUARANTINED_BY_OPERATOR'
        )),
    operator_confirmed_at       BIGINT,
    xml_vaulter_node_ref        TEXT COLLATE "C" NOT NULL,
    created_at                  BIGINT           NOT NULL,
    updated_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, provider_code, box_id, external_message_id, external_entity_id),
    FOREIGN KEY (org_id, primary_header_id) REFERENCES doc_primary_header (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 4. Подпись ГОСТ УКЭП, Доверенное время [t_precheck, T_tsp] и WORM-цепочка перештамповки doc_archive_evidence (OPUS-Z6-06/07/09)
-- Никогда не перезаписывает исходный .sig в Vaulter: каждый CAdES-A / Merkle-ERS штамп создаёт новый .sig.vN в CAS!
-- =============================================================================
CREATE TABLE doc_ukep_signature (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    target_kind                 TEXT COLLATE "C" NOT NULL CHECK (target_kind IN ('EDO_ENVELOPE', 'TAX_DECLARATION', 'PII_DESTRUCTION_ACT', 'DEMAND_93NK')),
    target_id                   TEXT COLLATE "C" NOT NULL,
    cades_profile               TEXT COLLATE "C" NOT NULL
        CHECK (cades_profile IN ('CADES_BES_STAGED_OFFLINE', 'CADES_X_LONG_TYPE1', 'CADES_A_ARCHIVAL')),
    streebog256_digest_hex      TEXT COLLATE "C" NOT NULL,
    cert_serial_hex             TEXT COLLATE "C" NOT NULL,
    signer_inn_12_or_10         TEXT COLLATE "C" NOT NULL,
    signer_pii_subject_id       TEXT COLLATE "C",
    mchd_guid                   TEXT COLLATE "C",
    mchd_precheck_jws_ts        BIGINT,                    -- Нижний конец доверенного интервала [t_precheck, T_tsp] для подписантов по МЧД (TTL <= 10 мин, OPUS-Z6-07)!
    trusted_tsp_gen_time        BIGINT,                    -- Верхний конец доверенного интервала T_tsp
    trusted_time_evidence_jcs   TEXT COLLATE "C" NOT NULL DEFAULT '{}', -- Доказательства TSP / OPERATOR_CONFIRM / CPRR_RESPONSE
    next_restamp_due_at         BIGINT,                    -- min(tsa_cert_not_after, tsa_crl_next_risk, alg_sunset_at, root_not_after) - 90d
    cms_vaulter_node_ref        TEXT COLLATE "C" NOT NULL,
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, signer_pii_subject_id) REFERENCES pii_vault_subject (org_id, id) ON DELETE RESTRICT
);

CREATE TABLE doc_archive_evidence (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    signature_id                TEXT COLLATE "C" NOT NULL,
    chain_seq                   INTEGER          NOT NULL CHECK (chain_seq >= 1), -- .sig.v1, .sig.v2, ... (0 перезаписей WORM CAS!)
    evidence_kind               TEXT COLLATE "C" NOT NULL
        CHECK (evidence_kind IN ('CADES_XLT1_BASE', 'CADES_A_ATS_V3', 'MERKLE_ERS_RFC4998', 'ARCHIVE_CHAIN_GAP_ALERT')),
    prev_artifact_sha256        TEXT COLLATE "C" CHECK (prev_artifact_sha256 IS NULL OR prev_artifact_sha256 ~ '^[0-9a-f]{64}$'),
    artifact_sha256             TEXT COLLATE "C" NOT NULL CHECK (artifact_sha256 ~ '^[0-9a-f]{64}$'),
    artifact_vaulter_ref        TEXT COLLATE "C" NOT NULL,
    tsa_cert_expires_at         BIGINT           NOT NULL,
    created_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, signature_id, chain_seq),
    FOREIGN KEY (org_id, signature_id) REFERENCES doc_ukep_signature (org_id, id) ON DELETE RESTRICT
);

-- =============================================================================
-- 5. Журнал проверок МЧД 003 EMCHD_1 в ЦПРР ФНС (сверка valid_from <= T_sig <= valid_to И НЕ (revocation_registered_at <= T_sig), OPUS-Z6-06)
-- =============================================================================
CREATE TABLE doc_mchd_cache (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    mchd_guid                   TEXT COLLATE "C" NOT NULL,
    issuer_inn                  TEXT COLLATE "C" NOT NULL,
    representative_inn          TEXT COLLATE "C" NOT NULL,
    representative_pii_id       TEXT COLLATE "C",
    esnsi_powers_jcs            TEXT COLLATE "C" NOT NULL,
    max_deal_amount_minor       BIGINT,
    valid_from                  BIGINT           NOT NULL,
    valid_to                    BIGINT           NOT NULL,
    revocation_registered_at    BIGINT,                    -- Юридическая дата регистрации отзыва в реестре ЦПРР ФНС: документы с T_sig < revocation_registered_at законны!
    cprr_status                 TEXT COLLATE "C" NOT NULL
        CHECK (cprr_status IN ('ACTIVE_VERIFIED_NOW', 'REVOCATION_PENDING_HOLD', 'REVOKED')),
    cache_reusable_forever      BOOLEAN          NOT NULL DEFAULT FALSE,
    cprr_response_sha256        TEXT COLLATE "C" NOT NULL CHECK (cprr_response_sha256 ~ '^[0-9a-f]{64}$'),
    emchd_xml_vaulter_ref       TEXT COLLATE "C" NOT NULL,
    checked_at                  BIGINT           NOT NULL,
    FOREIGN KEY (org_id, representative_pii_id) REFERENCES pii_vault_subject (org_id, id) ON DELETE RESTRICT,
    CHECK (NOT cache_reusable_forever OR (cprr_status = 'REVOKED' AND revocation_registered_at IS NOT NULL))
);
CREATE INDEX doc_mchd_tuple_idx ON doc_mchd_cache (org_id, mchd_guid, issuer_inn, representative_inn);

-- =============================================================================
-- 6. Трёхступенчатая память сопоставления номенклатуры поставщиков (OCR / ЭДО -> SKU/Счёт)
-- =============================================================================
CREATE TABLE doc_supplier_item_map (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    supplier_party_id           TEXT COLLATE "C" NOT NULL,
    supplier_sku_or_gtin        TEXT COLLATE "C",
    raw_name_blake3_hex         TEXT COLLATE "C" NOT NULL,
    okei_group_code             TEXT COLLATE "C" NOT NULL,
    mapped_item_variant_id      TEXT COLLATE "C",
    mapped_account_version_id   TEXT COLLATE "C" NOT NULL,
    mapped_article_id           TEXT COLLATE "C",
    confirm_streak_count        INTEGER          NOT NULL DEFAULT 1 CHECK (confirm_streak_count >= 0),
    updated_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, supplier_party_id, raw_name_blake3_hex, okei_group_code),
    FOREIGN KEY (org_id, supplier_party_id)         REFERENCES party_party         (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, mapped_account_version_id) REFERENCES fin_account_version (org_id, id) ON DELETE RESTRICT
);
```
