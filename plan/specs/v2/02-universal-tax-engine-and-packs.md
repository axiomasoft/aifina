# Spec v2/02 — Универсальный мультиюрисдикционный налоговый движок (`crates/aifina-tax`) и страновые пакеты (`packs/<iso>`)

> **Статус:** Нормативная спецификация AiFina 2.0 (синтез `19` + перекрёстный синтез `#26` Carbon & Neon, согласованная с [`v2/01`](01-rust-erp-sdk-structure-naming-and-pins.md), [`v2/07`](07-wasm-javy-sep1865-bridge-and-flutter-frb.md) и [`DDL 00`](../ddl/00-conventions-types-triggers-and-rls-templates.md)).
> **Главный инвариант:** **`0` страновых колонок, `0` страновых веток `if country == "RU"`, `0` хардкода ставок/КБК/счетов (`76.АВ`, `68.90`) внутри `crates/aifina-tax`.**

---

## 1. Трёхслойная архитектура и строгая граница ответственности

| Слой | Где живёт | Что содержит | Запрещено |
|---|---|---|---|
| **Слой 1 — Universal Core** | `crates/aifina-tax` | 10 универсальных таблиц БД, 7 публичных методов `TaxEngine`, битемпоральный резолвер правил, рантайм Google CEL, крипто-верификатор `.atcp` (SHA-256 + Ed25519), калькулятор рациональных ставок `(rate_num, rate_den)` с явным `RoundingMode`, замок `FILED_LOCKED`, счётчик порогов/Nexus. | Любые упоминания стран, налоговых органов (`ФНС`, `КНД`, `FTA`, `IRS`), счетов (`76.АВ`, `68.90`), ставок (`22`, `122`, `5/105`), КБК, сетевого I/O. |
| **Слой 2 — Signed Data Packs (`.atcp` v2)** | `packs/<iso>/atcp/` + таблица `tax_pack_install` | Иерархия юрисдикций, налоговые режимы, ставки `(num/den)` + `min/max_amount_minor` + явный `rounding_mode`, предикаты `condition_cel`, `repartition_json` + маппинг на план счетов и `tax_entry_tag` (теги строк деклараций), пороги и макроиндексаторы (дефляторы, МРП), контрольные соотношения (CEL), шаблоны Typst, пресеты онбординга. | Императивный код, внешние сетевые вызовы. |
| **Слой 3A — Pure WASM Country Algorithms** | `packs/<iso>/wasm/` (`packs/ru.wasm`, `packs/ae.wasm`, `packs/kz.wasm`) | Детерминированные алгоритмы со сложным состоянием (без сети/диска/часов, через WIT WASI 0.2 с **batch prefetch**): РФ — ЕНС (7 очередей п. 8 ст. 45, сплит п. 10, 3-ступенчатые пени), КУДиР (категорийные условия + ОС 50/30/20), раздельный учёт НДС 5% ст. 170, ПБУ 18/02 (№121н), ретро-пересчёт утраты спецрежима, сборка XML КНД 1151001. | Прямой SQL, сеть, СКЗИ/подпись, N+1 коллбэки к хосту. |
| **Слой 3B — Async Outbox Transport & Crypto Gateway** | `packs/<iso>/connector/` | Асинхронные воркеры с ретраями и квитанциями (через `Outbox` и `HumanActorProof`): ГОСТ/КЭП (`CryptoProvider` — КриптоПро/ViPNet), 7-шаговая проверка МЧД 003 через ЦПРР/ЕСНСИ (`<= 250 LOC`), ТКС ФНС/СФР, ЮЗЭДО (Диадок/СБИС), PEPPOL 5-corner (ОАЭ/ЕС), ZATCA Fatoora, HMRC MTD, ИС ЭСФ (РК). | Синхронный вызов внутри DB-транзакции проведения документа. |

---

## 2. Канонический SQL DDL: 10 универсальных таблиц `crates/aifina-tax`

Полный паритет **PostgreSQL 19** (`INT64 -> BIGINT`, `JSON_DOC -> JSONB`, `TEXT COLLATE "C"`, `FORCE RLS` по `DDL 00`, без `STRICT`) и **SQLite 3.54+ `STRICT`** (`INT64 -> INTEGER`, `JSON_DOC -> TEXT CHECK (json_valid(col) = 1)`, с суффиксом `STRICT`).
Все ID — **префиксные ULID** (`tax_...`, `org_...`, `ten_...`), все суммы — `INT64` minor units (`|x| <= 999_999_999_999_999`), **`rounding_mode` БЕЗ значения `DEFAULT`**, и в `tax_event` / `tax_period_lock` обязательно фиксируются криптографические **`pack_sha256`** и **`rule_snapshot_hash`**.

```sql
-- ============================================================================
-- AiFina 2.0 :: crates/aifina-tax :: Canonical 10-Table Universal Schema
-- Zero Country Columns · Zero Float · Explicit RoundingMode · Dual-DB Parity
-- ============================================================================

-- 1. Иерархия налоговых юрисдикций (Supra -> Country -> State/Emirate -> City -> District / Free Zone)
CREATE TABLE tax_jurisdiction (
    id              TEXT PRIMARY KEY,              -- 'tax_01J...'
    parent_id       TEXT REFERENCES tax_jurisdiction(id),
    iso_code        TEXT NOT NULL,                 -- 'RU', 'RU-SPE', 'AE-DU', 'US-NY-NYC', 'KZ', 'EU'
    level           TEXT NOT NULL CHECK (level IN (
                        'SUPRANATIONAL','COUNTRY','STATE_REGION','COUNTY',
                        'MUNICIPALITY','SPECIAL_DISTRICT','FREE_ZONE'
                    )),
    name            TEXT NOT NULL,
    authority_code  TEXT,                          -- 'FNS', 'FTA', 'KGD', 'IRS', 'HMRC', 'ZATCA'
    currency_code   TEXT NOT NULL,                 -- ISO 4217 (3 uppercase)
    valid_from      TEXT NOT NULL,                 -- BusinessDate YYYY-MM-DD
    valid_to        TEXT                           -- NULL = open-ended
) STRICT;

-- 2. Реестр установленных подписанных пакетов данных (.atcp v2)
CREATE TABLE tax_pack_install (
    id                  TEXT PRIMARY KEY,          -- 'tax_01J...'
    tenant_id           TEXT NOT NULL,             -- 'ten_01J...'
    org_id              TEXT NOT NULL,             -- 'org_01J...' (для Paired FORCE RLS)
    pack_code           TEXT NOT NULL,             -- 'pack.ru.statutory', 'pack.ae.statutory'
    jurisdiction_id     TEXT NOT NULL REFERENCES tax_jurisdiction(id),
    semver              TEXT NOT NULL,             -- '2026.2.0'
    content_sha256      TEXT NOT NULL,             -- 64 hex chars
    signature_ed25519   TEXT NOT NULL,             -- Base64URL PureEdDSA поверх JCS манифеста
    plugin_abi_version  TEXT,                      -- 'wit-0.2' (NULL для чистого data-pack)
    status              TEXT NOT NULL CHECK (status IN ('STAGED','ACTIVE','SUPERSEDED','ROLLED_BACK')),
    installed_at_ms     INT64 NOT NULL,            -- unix_epoch_ms
    activated_at_ms     INT64,
    UNIQUE (org_id, pack_code, semver)
) STRICT;

-- 3. Налоговые режимы (битемпоральные)
CREATE TABLE tax_regime (
    id                  TEXT PRIMARY KEY,
    org_id              TEXT NOT NULL,
    pack_install_id     TEXT NOT NULL REFERENCES tax_pack_install(id),
    jurisdiction_id     TEXT NOT NULL REFERENCES tax_jurisdiction(id),
    code                TEXT NOT NULL,             -- 'RU_USN_PROFIT', 'RU_VAT_USN_5', 'AE_CT_STD', 'KZ_VAT_STD'
    name                TEXT NOT NULL,
    tax_family          TEXT NOT NULL CHECK (tax_family IN (
                            'INDIRECT_VAT_GST','SALES_USE','TURNOVER_SIMPLIFIED',
                            'CORPORATE_INCOME','WITHHOLDING','LOCAL_EXCISE','PAYROLL'
                        )),
    accounting_basis    TEXT NOT NULL CHECK (accounting_basis IN ('ACCRUAL','CASH','HYBRID')),
    deduction_mode      TEXT NOT NULL CHECK (deduction_mode IN (
                            'FULL_CREDIT','PROPORTIONAL_CREDIT','NO_CREDIT','EXPENSE_DEDUCTION','NONE'
                        )),
    filing_cadence      TEXT NOT NULL CHECK (filing_cadence IN ('MONTHLY','QUARTERLY','ANNUAL','REALTIME')),
    valid_from          TEXT NOT NULL,
    valid_to            TEXT,
    recorded_at_ms      INT64 NOT NULL,
    superseded_at_ms    INT64,
    superseded_by_id    TEXT REFERENCES tax_regime(id),
    config_json         JSON_DOC NOT NULL DEFAULT '{}'
) STRICT;

-- 4. Единицы налоговой отчётности (паттерн SAP RITA + раздельные деревья VAT/CIT-групп)
CREATE TABLE tax_filing_unit (
    id                      TEXT PRIMARY KEY,
    tenant_id               TEXT NOT NULL,
    org_id                  TEXT NOT NULL,         -- Юрлицо/ИП (1 org -> N filing units, напр. холдинг RU+KZ+AE)
    parent_filing_unit_id   TEXT REFERENCES tax_filing_unit(id),
    jurisdiction_id         TEXT NOT NULL REFERENCES tax_jurisdiction(id),
    regime_id               TEXT NOT NULL REFERENCES tax_regime(id),
    tax_registration_no     TEXT,                  -- ИНН/КПП, TRN, БИН, EU VAT ID, EIN
    reporting_currency      TEXT NOT NULL,
    reporting_exponent      INTEGER NOT NULL CHECK (reporting_exponent BETWEEN 0 AND 6),
    adapter_ref             TEXT,                  -- 'wasm://packs/ru@2026.2.0'
    effective_from          TEXT NOT NULL,
    effective_to            TEXT,
    recorded_at_ms          INT64 NOT NULL,
    superseded_at_ms        INT64,
    superseded_by_id        TEXT REFERENCES tax_filing_unit(id)
) STRICT;

-- 5. Универсальные декларативные правила (Google CEL + Rational Rates + ЯВНЫЙ RoundingMode!)
CREATE TABLE tax_rule (
    id                  TEXT PRIMARY KEY,
    org_id              TEXT NOT NULL,
    pack_install_id     TEXT NOT NULL REFERENCES tax_pack_install(id),
    jurisdiction_id     TEXT NOT NULL REFERENCES tax_jurisdiction(id),
    regime_id           TEXT REFERENCES tax_regime(id),
    rule_code           TEXT NOT NULL,
    rule_kind           TEXT NOT NULL CHECK (rule_kind IN (
                            'TAXABILITY','RATE','THRESHOLD','REPARTITION',
                            'REPORT_BOX','CONTROL_RATIO','SOURCING','EXEMPTION','PENALTY_TIER'
                        )),
    priority            INTEGER NOT NULL DEFAULT 100,
    tax_behavior        TEXT CHECK (tax_behavior IN (
                            'EXCLUSIVE','INCLUSIVE','REVERSE_CHARGE','EXEMPT','ZERO_RATED','OUT_OF_SCOPE'
                        )),
    rate_num            INT64 NOT NULL DEFAULT 0,
    rate_den            INT64 NOT NULL DEFAULT 1 CHECK (rate_den > 0),
    min_amount_minor    INT64,                     -- Напр. 10000 (100 ₽/сутки минимум турналога)
    max_amount_minor    INT64,                     -- Напр. US Sales Tax cap или порог режима
    rounding_mode       TEXT NOT NULL CHECK (rounding_mode IN (
                            'HALF_UP','HALF_EVEN','FLOOR','CEIL','WHOLE_UNIT_HALF_UP'
                        )),                        -- СТРОГО БЕЗ DEFAULT!
    condition_cel       TEXT NOT NULL DEFAULT 'true',
    repartition_json    JSON_DOC NOT NULL DEFAULT '[]',
    legal_source_ref    TEXT NOT NULL,             -- Ссылка на норму закона для 100% трассируемости
    valid_from          TEXT NOT NULL,
    valid_to            TEXT,
    recorded_at_ms      INT64 NOT NULL,
    superseded_at_ms    INT64,
    superseded_by_id    TEXT REFERENCES tax_rule(id)
) STRICT;

-- 6. Замки отчётных периодов (неизменяемость сданных деклараций + крипто-провенанс)
CREATE TABLE tax_period_lock (
    id                  TEXT PRIMARY KEY,
    org_id              TEXT NOT NULL,
    filing_unit_id      TEXT NOT NULL REFERENCES tax_filing_unit(id),
    reporting_period    TEXT NOT NULL,             -- '2026-Q1', '2026-03', '2026'
    period_start        TEXT NOT NULL,
    period_end          TEXT NOT NULL,
    lock_status         TEXT NOT NULL CHECK (lock_status IN ('OPEN','SOFT_CLOSED','FILED_LOCKED','AMENDED')),
    pack_sha256         TEXT,                      -- Хэш пакета .atcp на момент сдачи
    rule_snapshot_hash  TEXT,                      -- JCS SHA-256 активного среза правил периода
    filing_hash_sha256  TEXT,
    declaration_ref     TEXT,
    locked_at_ms        INT64,
    locked_by           TEXT,                      -- 'usr_01J...'
    UNIQUE (org_id, filing_unit_id, reporting_period)
) STRICT;

-- 7. Неизменяемые налоговые события (Quote -> Commit -> Reverse / Adjust с крипто-провенансом)
CREATE TABLE tax_event (
    id                      TEXT PRIMARY KEY,
    tenant_id               TEXT NOT NULL,
    org_id                  TEXT NOT NULL,
    filing_unit_id          TEXT NOT NULL REFERENCES tax_filing_unit(id),
    idempotency_key         TEXT NOT NULL,
    source_doc_type         TEXT NOT NULL,         -- 'INVOICE','ADVANCE_RECEIPT','SHIPMENT','BANK_TX','FIXED_ASSET'
    source_doc_id           TEXT NOT NULL,         -- 'doc_01J...'
    event_status            TEXT NOT NULL CHECK (event_status IN ('QUOTED','COMMITTED','REVERSED','ADJUSTED')),
    reverses_event_id       TEXT REFERENCES tax_event(id),
    economic_date           TEXT NOT NULL,         -- Дата хозяйственной операции
    tax_point_date          TEXT NOT NULL,         -- Дата определения налоговой базы (выбор ставки)
    reporting_period        TEXT NOT NULL,         -- Период декларации (вкл. перенос вычета НДС)
    recorded_at_ms          INT64 NOT NULL,
    pack_semver             TEXT NOT NULL,
    pack_sha256             TEXT NOT NULL,         -- Крипто-привязка к конкретному .atcp (защита replay)
    rule_snapshot_hash      TEXT NOT NULL,         -- SHA-256 применённых правил
    currency_code           TEXT NOT NULL,
    currency_exponent       INTEGER NOT NULL CHECK (currency_exponent BETWEEN 0 AND 6),
    fx_rate_num             INT64 NOT NULL DEFAULT 1,
    fx_rate_den             INT64 NOT NULL DEFAULT 1 CHECK (fx_rate_den > 0),
    supply_jurisdiction_id  TEXT REFERENCES tax_jurisdiction(id),
    taxability_reason       TEXT NOT NULL,         -- 'TAXABLE','REVERSE_CHARGE','ZERO_RATED','EXEMPT','NOT_COLLECTING'
    context_snapshot_jcs    TEXT NOT NULL,         -- Канонический RFC 8785 JCS входа (TEXT COLLATE "C", не JSONB!)
    UNIQUE (org_id, idempotency_key)
) STRICT;

-- 8. Универсальный налоговый регистр (WORM: 0 UPDATE/DELETE!)
CREATE TABLE tax_ledger_entry (
    id                      TEXT PRIMARY KEY,
    org_id                  TEXT NOT NULL,
    event_id                TEXT NOT NULL REFERENCES tax_event(id),
    filing_unit_id          TEXT NOT NULL REFERENCES tax_filing_unit(id),
    jurisdiction_id         TEXT NOT NULL REFERENCES tax_jurisdiction(id),
    rule_id                 TEXT REFERENCES tax_rule(id) ON DELETE RESTRICT,
    entry_kind              TEXT NOT NULL CHECK (entry_kind IN (
                                'TAX_BASE','TAX_OUTPUT','TAX_INPUT','TAX_ADVANCE',
                                'TAX_REVERSE_CHARGE','TAX_WITHHELD',
                                'BOOK_TAX_DIFF_TEMP','BOOK_TAX_DIFF_PERM','LOSS_CARRYFORWARD',
                                'TREASURY_LIABILITY','TREASURY_PAYMENT','PENALTY_ACCRUAL','TURNOVER_BASIS'
                            )),
    sign                    INTEGER NOT NULL CHECK (sign IN (-1, 1)),
    base_amount_minor       INT64 NOT NULL CHECK (base_amount_minor BETWEEN -999999999999999 AND 999999999999999),
    tax_amount_minor        INT64 NOT NULL CHECK (tax_amount_minor  BETWEEN -999999999999999 AND 999999999999999),
    reporting_base_minor    INT64 NOT NULL CHECK (reporting_base_minor BETWEEN -999999999999999 AND 999999999999999),
    reporting_tax_minor     INT64 NOT NULL CHECK (reporting_tax_minor  BETWEEN -999999999999999 AND 999999999999999),
    currency_code           TEXT NOT NULL,
    reporting_currency      TEXT NOT NULL,
    gl_account_code         TEXT,                  -- Приходит из CoA profile пакета, никогда не хардкод в ядре
    tax_point_date          TEXT NOT NULL,
    reporting_period        TEXT NOT NULL,
    recorded_at_ms          INT64 NOT NULL,
    metadata_json           JSON_DOC NOT NULL DEFAULT '{}'
) STRICT;

-- 9. Теги строк декларации (Odoo 19 + SAP Enhanced Tax Box)
CREATE TABLE tax_entry_tag (
    org_id              TEXT NOT NULL,
    ledger_entry_id     TEXT NOT NULL REFERENCES tax_ledger_entry(id),
    tag_code            TEXT NOT NULL,             -- 'RU:VAT:S3:L010:TAX', 'AE:VAT201:BOX1B:BASE'
    tag_sign            INTEGER NOT NULL DEFAULT 1 CHECK (tag_sign IN (-1, 1)),
    PRIMARY KEY (ledger_entry_id, tag_code)
) STRICT;

-- 10. Мониторинг порогов и экономического Nexus (RU 20M/272.5M/490.5M, KZ 10k МРП, AE 375k/3M, US Wayfair)
CREATE TABLE tax_threshold_state (
    id                  TEXT PRIMARY KEY,
    org_id              TEXT NOT NULL,
    filing_unit_id      TEXT NOT NULL REFERENCES tax_filing_unit(id),
    jurisdiction_id     TEXT NOT NULL REFERENCES tax_jurisdiction(id),
    rule_id             TEXT NOT NULL REFERENCES tax_rule(id),
    window_key          TEXT NOT NULL,             -- '2026', 'ROLLING_12M_2026-12', '2025_PRIOR'
    gross_amount_minor  INT64 NOT NULL DEFAULT 0,
    tx_count            INTEGER NOT NULL DEFAULT 0,
    threshold_minor     INT64 NOT NULL,
    threshold_tx_count  INTEGER,                   -- Для штатов США с порогом 200 транзакций
    status              TEXT NOT NULL CHECK (status IN ('BELOW','WARNING','BREACHED','REGISTERED')),
    breached_at_ms      INT64,
    updated_at_ms       INT64 NOT NULL,
    UNIQUE (org_id, filing_unit_id, jurisdiction_id, rule_id, window_key)
) STRICT;

CREATE INDEX idx_tax_rule_bitemp ON tax_rule (org_id, jurisdiction_id, regime_id, rule_kind, valid_from, valid_to)
    WHERE superseded_at_ms IS NULL;
CREATE INDEX idx_tax_ledger_period ON tax_ledger_entry (org_id, filing_unit_id, reporting_period, entry_kind);
CREATE INDEX idx_tax_tag_agg ON tax_entry_tag (org_id, tag_code, ledger_entry_id);
```

### Обязательные триггеры целостности (в обоих диалектах + `axioma_ledger_guard` в PG 19)
1. `trg_tax_ledger_block_locked`: `BEFORE INSERT ON tax_ledger_entry` — запрещает вставку в `reporting_period` со статусом `FILED_LOCKED` (ошибка `TAX_PERIOD_LOCKED`).
2. `trg_tax_ledger_worm`: `BEFORE UPDATE OR DELETE ON tax_ledger_entry` — полный WORM-запрет; исправления только через `reverse` + новое событие или `AmendmentProposal`.
3. `Paired FORCE RLS`: все таблицы с `org_id` имеют пару политик `RESTRICTIVE + PERMISSIVE` для `axioma_app` и `axg_guard_tenant + axg_guard_scope` для `axioma_ledger_guard`.

---

## 3. Публичный Rust SDK `crates/aifina-tax` (7 методов + 0 страновых аргументов)

```rust
// crates/aifina-tax/src/engine.rs (#![forbid(unsafe_code)])
pub struct TaxLineInput {
    pub line_id: String,
    pub product_tax_code: String,              // Универсальный или код пакета ('STD_GOODS', 'RU_REG_SOFTWARE')
    pub net_or_gross: Money,                   // i64 minor + ISO 4217
    pub qty_scaled_11: QtyScaled11,            // СТРОГО i128 (10^11) — НЕ f64/number!
    pub tax_behavior: Option<TaxBehavior>,     // EXCLUSIVE | INCLUSIVE
    pub attributes: BTreeMap<String, AttrVal>, // String | i64 | bool (0 float!)
}

pub struct TaxContext {
    pub tenant_id: TenantId,
    pub org_id: OrgId,
    pub filing_unit_id: Option<FilingUnitId>,
    pub source_doc_type: String,
    pub source_doc_id: DocumentId,
    pub economic_date: BusinessDate,           // Дата хоз. операции
    pub tax_point_date: BusinessDate,          // Дата налоговой базы (выбор битемпорального правила)
    pub supply_jurisdiction_iso: String,       // 'RU', 'RU-SPE', 'AE-DU', 'KZ', 'US-NY-NYC'
    pub counterparty_country_iso: String,
    pub counterparty_entity_class: String,
    pub lines: Vec<TaxLineInput>,
}

pub trait TaxEngine: Send + Sync {
    /// 1. Устанавливает и криптографически верифицирует .atcp (+ опц. .wasm) по SHA-256 + Ed25519
    fn install_pack(&self, ctx: &TenantCtx, req: InstallPackRequest) -> BoxFuture<'_, Result<PackInstallReceipt, ProblemDetails>>;
    /// 2. Транзакционный онбординг (с обязательной проверкой eligibility по фактам оборота!)
    fn provision_filing_unit(&self, ctx: &TenantCtx, req: ProvisionFilingUnitRequest) -> BoxFuture<'_, Result<ProvisionResult, ProblemDetails>>;
    /// 3. Чистый детерминированный расчёт без записи в БД
    fn quote(&self, ctx: &TenantCtx, tax_ctx: &TaxContext) -> BoxFuture<'_, Result<TaxQuote, ProblemDetails>>;
    /// 4. Идемпотентная фиксация tax_event + tax_ledger_entry + tax_entry_tag + tax_threshold_state
    fn commit(&self, ctx: &TenantCtx, idempotency_key: &str, tax_ctx: &TaxContext, reporting_period: Option<&str>) -> BoxFuture<'_, Result<CommittedTaxEvent, ProblemDetails>>;
    /// 5. Неизменяемое сторно с сохранением ссылки reverses_event_id
    fn reverse(&self, ctx: &TenantCtx, idempotency_key: &str, req: ReverseTaxEventRequest) -> BoxFuture<'_, Result<TaxEventId, ProblemDetails>>;
    /// 6. Закрытие периода, запуск WASM-процедур (batch prefetch) и сборка декларации + CEL КС
    fn compile_return(&self, ctx: &TenantCtx, req: CompileReturnRequest) -> BoxFuture<'_, Result<TaxReturnArtifact, ProblemDetails>>;
    /// 7. Оценка всех порогов и Nexus на указанную дату
    fn evaluate_thresholds(&self, ctx: &TenantCtx, org_id: &OrgId, as_of_date: BusinessDate) -> BoxFuture<'_, Result<Vec<ThresholdEvaluation>, ProblemDetails>>;
}
```

---

## 4. Формат `.atcp` v2, Google CEL и WIT-контракт `packs/<iso>.wasm`

### 4.1 Структура подписанного пакета `.atcp` v2
- Канонический архив с `manifest.jcs.json` (RFC 8785 JCS) + отсоединённой подписью `manifest.jcs.sig` (PureEdDSA Ed25519, проверка по 4-ролевому TUF-корню):
  - `pack_code`, `semver`, `jurisdiction_root_iso`, `min_core_abi`, `files: [{ path, sha256, size_bytes }]`, `wasm_module_sha256` (опционально).
- Внутри: `jurisdictions.json`, `regimes.json`, `rules.json` (каждое правило имеет явные `rate_num`, `rate_den`, `rounding_mode`, `condition_cel`, `legal_source_ref`), `coa_profile.json`, `report_mappings.json`, `control_ratios.json` (CEL-выражения), `templates/*.typ`, `onboarding_presets.json`.
- **Битемпоральное обновление законов (insert-only):**
  - Плановая смена ставки (напр. НДС 20% → 22% с `2026-01-01`): закрывается `valid_to = '2025-12-31'`, вставляется новая строка с `valid_from = '2026-01-01'`.
  - Ретроактивный закон (напр. 104-ФЗ): закрывается системная ось `superseded_at_ms`, вставляется новая ревизия; закрытые периоды (`FILED_LOCKED`) **никогда** не переписываются — генерируется типизированный `AmendmentProposal` с diff старого и нового `rule_snapshot_hash`.

### 4.2 3-слойный Zero-Float Google CEL гейт (`cel = "=0.16.1"`, `default-features = false`)

В `crates/aifina-tax` (единообразно с `aifina-studio`) применяется крейт **`cel = { version = "=0.16.1", default-features = false }`** с жёсткой трёхслойной защитой от вещественной арифметики и DoS:

1. **Слой 1 — Статический аудит при staging `.atcp` (`scan_forbidden_float_tokens` + `validate_zero_float_ast`):**
   - Бюджет выражения: `MAX_EXPR_BYTES = 4096`, `MAX_AST_DEPTH = 16`, `MAX_AST_NODES = 256`, `MAX_COMPREHENSION_DEPTH = 2`.
   - Запрещены: `LiteralValue::Double`, функции `double()`, `dyn()`, `timestamp()`, `duration()`, `matches()`, операторы `_/_` и `_%_`.
   - Для функции `mul_rational(base, num, den, rounding_mode)` 4-й аргумент обязан быть **строковым литералом** одного из 5 канонических вариантов `RoundingMode` (`HALF_UP`, `HALF_EVEN`, `FLOOR`, `CEIL`, `WHOLE_UNIT_HALF_UP` — без `Default`!).
2. **Слой 2 — Изолированное окружение `Env::default()` и 6 хост-функций:**
   - Включены только не-вещественные базовые операторы + `RuntimeOptions::with_max_iterations(1_024)`.
   - 6 канонических хост-функций (строго `i64`/`i128`, `0` float): `money_minor(amount_str)`, `mul_rational(base_minor, num, den, rounding_mode)`, `max_minor(a, b)`, `date_between(d, from, to)`, `tag_sum(tag_code)`, `threshold_ratio_bps(numerator_minor, denominator_minor)` (точная трихотомия до 1 минорной единицы вокруг `10 000 bps`).
3. **Слой 3 — Детерминированное исполнение (`VariableResolver` + `DualDeterministicGuard` + Output Guard):**
   - `VariableResolver` без материализации полной карты контекста; `DualDeterministicGuard` ограничивает `MAX_POLL_STEPS = 2_048` и `100 us` watchdog (watchdog отключается в режиме `aifina replay` для побайтового детерминизма).
   - Выходной гард отвергает любой результат типа `Value::Float`.

### 4.3 WIT-интерфейс страновых алгоритмов (`plan/examples/wit/aifina-tax.wit`, WASI 0.2 sync + Batch Prefetch + Streaming XML)

**Запрещены N+1 host-вызовы из WASM!** Хост заранее собирает весь срез данных периода в один батч (JCS, все `*_minor` как десятичные строки) и передаёт его в `BatchEngine` (`Wasmtime =51.0.1`, `<= 64 MiB` RAM, `< 5 ms`, CI-гейт `wasmparser` проверяет **`0` float-опкодов** `f32.*`/`f64.*` в `.wasm`!). Полный эталонный WIT: [`plan/examples/wit/aifina-tax.wit`](../../examples/wit/aifina-tax.wit).

5 чистых процедур **`packs/ru.wasm`**:
1. `ru.ens.allocate_and_penalties` — 7 очередей FIFO (п. 8 ст. 45 НК РФ), пропорциональный сплит (п. 10 ст. 45) методом наибольшего остатка Гамильтона в `i128`, 3-ступенчатые пени `1/300 -> 1/150 -> 1/300` (продлены на 2027 г. законом 363-ФЗ).
2. `ru.kudir.evaluate_lattice` — категорийная решётка КУДиР (3 условия `оприходование ∩ оплата ∩ реализация` для перепродажи, предикаты материалов/услуг, график ОС 50%/30%/20%).
3. `ru.vat.art170_5pct` — раздельный учёт НДС с точным барьером `5.00%` по расходам и блокировкой вычета прямых освобождённых расходов.
4. `ru.cit.pbu18_balance_method` — балансовый метод ПБУ 18/02 (Приказ Минфина № 121н) по 3 каналам `PNL`/`OCI`/`EQUITY` (переоценка ОНА/ОНО 20% → 25%).
5. `ru.xml.compile_knd_1151001` — сборка декларации НДС формата **`5.12`** (`windows-1251`) через потоковый WIT-ресурс **`stream-compiler`** чанками по `2 000` строк книг покупок/продаж (**10.48 MiB** пиковой RAM на 100 000 счетов-фактур!).

### 4.4 Clean-Room Regulatory Cloud (500-profile IPOG) и `AmendmentProposal` с блокировкой ст. 81 НК РФ

1. **7-стадийный конвейер релиза `.atcp`:** разбор НПА → компиляция правил/CEL → 500-профильный стратифицированный **IPOG регрессионный полигон** (100% `t=2`/`t=3` покрытие всех `4 608` комбинаций режимов/ставок/льгот РФ) → прогон `324+` Golden-векторов → проверка `0` float-опкодов `wasmparser` → подпись Ed25519 (4-ролевой TUF) → канареечная публикация.
2. **Уточнёнки поверх `FILED_LOCKED` ([`amendment-proposal.v2.schema.json`](../../examples/schemas/amendment-proposal.v2.schema.json)):** закрытый период никогда не мутируется; система формирует неизменяемый `AmendmentProposal` с `rule_snapshot_hash` diff и **предохранителем ст. 81 п. 4 пп. 1 НК РФ (`Safe Harbor Interlock`)**, который блокирует подачу уточнённой декларации `N+1` к доплате до подтверждения положительного сальдо ЕНС `>= (tax_delta_minor + penalty_art75_minor)`.

---

## 5. Предохранители онбординга, российский стресс-тест 2026–2029, `packs/ae` Golden Parity Gate и `packs/kz` / `packs/eu`

1. **Онбординг `< 1 с` (строго локальный fast path из кэша `.atcp`):**
   - Внутри ACID-транзакции: резолвинг юрисдикции → чтение кэшированного `ru.atcp` (проверка `content_sha256` + Ed25519) → **обязательная проверка eligibility** → создание `tax_filing_unit`, `tax_regime`, `tax_threshold_state`, `tax_period_lock` → ссылка на `coa_profile`.
   - **Пост-коммит (вне транзакции):** сетевые проверки ЕГРЮЛ/ЦПРР, настройка токенов/ТКС/ЭДО.
   - **Критическая страховка РФ (228-ФЗ / 2026):** UI **не имеет права** без проверки фактов оборота просто включать «УСН 15% + НДС 5%» — при доходе `< 20 млн ₽` освобождение от НДС на УСН носит **автоматический характер**; выбор 22% (с вычетами) vs 5%/7% (без вычетов, `NO_CREDIT`) открывается только при подтверждённом превышении порога.
   - **Критическая страховка КУДиР:** правило 3 условий (`оприходование ∩ оплата ∩ реализация`) применяется **категорийно** (для товаров для перепродажи), а не ко всем расходам (услуги и материалы списываются по своим предикатам из `ru.atcp`, ОС — по графику 50%/30%/20% для СПИ 3–15 лет).
2. **Российский стресс-тест (все кейсы проходят при `0%` кода РФ в `crates/aifina-tax`):**
   - НДС 22% (`22/100`, `22/122`), переходные авансы (`76.АВ` только в `coa_profile`), ст. 170 5% (`packs/ru.wasm`).
   - УСН 6%/15% + пороги `20M / 272.5M / 490.5M` (с дефляторами `1.090` в 2026, `1.153` в 2027), спецставки НДС `5/100`, `5/105`, `7/100`, `7/107`, АУСН 8%/20% (60M, протокол 1.3.3), ПСН (20M → 15M → 10M).
   - ОСНО 25% (8% + 17%), перенос убытков с лимитом 50% до 2030, ПБУ 18/02 №121н (`BOOK_TAX_DIFF_TEMP/PERM` с каналом `PNL/OCI/EQUITY`).
   - Муниципальный турналог (напр. `RU-SPE` 1%/2% с `min_amount_minor = 10000` — 100 ₽/сутки: `max(calc_tax, min * qty)`).
   - ЕНС (`68.90` только в `coa_profile`): 7 очередей FIFO + пропорциональный сплит + 3-ступенчатые пени (`packs/ru.wasm`) + сверка с ФНС (`packs/ru/connector`).
3. **CI-инварианты чистоты `crates/aifina-tax` (`aifina-ci` `L03` + Golden Parity Gate `P4.5`):**
   - **Запрещённые токены в `crates/aifina-tax/src/**`:** `(?i)\b(fns|knd|oktmo|kbk|usn|osno|ausn|psn|kudir|ens|ndfl|fsbu|pbu|76\.av|68\.90)\b`, кириллические `ФНС|КНД|УСН|ОСНО|КУДиР|ЕНС|76\.АВ`, 20-значные КБК `^\d{20}$`, захардкоженные ставки `22/122|5/105|7/107`.
   - **Эталонный второй пакет `packs/ae` (ОАЭ, Golden Parity Gate `P4.5`):** 7 эмиратов (`AE-AZ`..`AE-FU`), `9` кодов продаж + `6` кодов покупок, двухсторонний RCM (`Box 3` / `Box 10`, с `2026-01-01` без self-invoice), корпоративный налог `0%` / `9%` + льгота **SBR `3M AED`** (продлена до `2029-12-31` MD 131/2026, односторонний храповик), **QFZP** de minimis `min(5%, 5M AED)`, пороги `50M AED` (обязательный аудит / e-invoicing) и `150M AED` (ежемесячный VAT). Для не-отрицательных правил усечения используется канонический `RoundingMode::Floor`. Добавление `packs/ae` не меняет ни одного байта исходников `aifina-tax` и ни одной копейки RU-векторов.
   - **Архитектурная готовность `packs/kz` и `packs/eu`:** РК (`16%` НДС, порог `10k МРП`, переход СНР → ОУР) и ЕС (ViDA 2028/2030, асинхронный `Saxon-HE` sidecar строго в `packs/eu/connector/` для Schematron XSLT 2.0 — **0 JVM в Rust Core**).
   - **15 обязательных property/metamorphic тестов `aifina-tax`:** инвариантность разбиения/слияния строк, монотонность порогов, коммутативность независимых правил, детерминизм replay (100 повторов `pack_sha256` + `rule_snapshot_hash`), отказ при `RoundingMode` default, отказ на float в CEL и `wasmparser`.
