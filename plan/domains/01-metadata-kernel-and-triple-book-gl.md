# Домен 01: Ядро прикладных метаданных 2.0, Мультикнижная Главная книга и Архитектура Zero-Reposting

> **Статус:** `Frozen Wave 2 Domain Specification (Locked to ADR-017 .. ADR-024)`
> **Замороженные решения:** [DECISIONS.md](../DECISIONS.md), [01-platform-stack-rust-and-3-contours.md](../decisions/01-platform-stack-rust-and-3-contours.md) (`ADR-001..005`), [03-metadata-ledger-and-zero-reposting.md](../decisions/03-metadata-ledger-and-zero-reposting.md) (`ADR-017..024`).
> **Сквозные спецификации:** [S01-database-schema-parity-and-rls-matrix.md](../specs/S01-database-schema-parity-and-rls-matrix.md), [S02-e2e-accounting-tax-and-ecosystem-flows.md](../specs/S02-e2e-accounting-tax-and-ecosystem-flows.md), [S03-contracts-rest-wire-mcp-atcp-and-finbridge.md](../specs/S03-contracts-rest-wire-mcp-atcp-and-finbridge.md), [S05-formal-invariants-golden-tax-and-upstream-prs.md](../specs/S05-formal-invariants-golden-tax-and-upstream-prs.md).
> **Статические гейты:** `AxiomaNoDoubleMoney`, `AxiomaNoAutoincrement`, `AxiomaNoTemporalUpdate`, `AxiomaNoRawSql`, `AxiomaNoTaxLiterals`, `AxiomaDepMatrix`, `FORCE ROW LEVEL SECURITY`.

Спецификация определяет математическую, транзакционную и физическую модель прикладных метаданных и финансового ядра **AiFina 2.0** с побайтовым расчётным паритетом во всех трёх контурах (`Cloud SaaS` на PostgreSQL 19, `Local Server On-Prem` на PG 19 / SQLite 3.45+ и `Standalone Desktop` на `sqlite3mc` в режиме `STRICT` + `WAL`).

---

## §1. Владение модулей, реальные таблицы `erp-sdk` и целевые расширения

### 1.1. Четырёхслойная матрица владения пакетов

По границе `ADR-001` и `ADR-002` ([01-platform-stack-rust-and-3-contours.md](../decisions/01-platform-stack-rust-and-3-contours.md)) 100% учётной логики, двойной записи и битемпоральных регистров исполняется в Dart `^3.13.0` поверх верифицированных пакетов `packages/erp-sdk`:

| Пакет / Модуль | Живые классы `erp-sdk` и целевые сервисы | Зона исключительного владения |
| :--- | :--- | :--- |
| **`packages/axioma_core`** (`[EXISTING]`) | `AxiomaKernel`, `CommandBusImpl`, `CommandRegistry`, `AuditMiddleware`, `AuthzMiddleware`, `CorrelationMiddleware`, `IdempotencyMiddleware`, `DeployProfile` (`DeployKind`, `DbDialect`) | Единый конвейер записи команд, идемпотентность `cmd_receipt`, проверка PDP и обязательств (`ReasonRequiredObligation`, `DualControlObligation`) до транзакции БД. |
| **`packages/axioma_data`** (`[EXISTING]` + `[UPSTREAM PR]`) | `AxiomaDatabase`, `DdlPolicy`, `CoreSchemaModule`, `DocSchemaModule`, `RefSchemaModule`, `RptSchemaModule`, `PartyRepository`, `DocumentRepository`, `FinanceStorage`, `TemporalRepository`, `DriftTemporalRepository`, `TemporalColumns`, `ProjectionBuilder`, `SemanticQuery`, `MetricRegistry` | Единственная точка Drift/SQL (`Drift 2.34.4`), генерация `FORCE ROW LEVEL SECURITY` (`renderRls`), диалекты `_FinanceDialect` / `_TemporalDialect`, `sys_projection_state.watermark` и компилятор отчётов. |
| **`packages/axioma_finance`** (`[EXISTING]` + `[UPSTREAM PR]`; алиас в ранних картах — `axioma_ledger`) | `Ledger`, `FinanceContext`, `AccountRepository`, `AccountVersion`, `PostRequest`, `PostLeg`, `ReverseRequest`, `JournalEntry`, `JournalLine`, `PeriodCloseService`, `FxConverter`, `FxRevaluation`, `VatCalculator`, `BalanceProjection`, `FinSchemaModule` | Неизменяемое ядро двойной записи (`Append-Only Ledger`), инварианты баланса `I1a`/`I1b`, красное сторно `I3`, статусы закрытия периодов, валюта по `rate_nano` и проекции ОСВ. |
| **`packages/aifina_accounting`** (`[NEW]`: `meta_kernel`, `mdm-catalogs`, `ledger-accounting`, `commercial-ar-ap`) | `CatalogService`, `PatchDocumentLinesDiffCommand`, `LateBoundNumerator`, `StripedBalanceGuard`, `DocumentPostingContributor`, `PostingPipeline`, `DimensionRegistry`, `SettlementAllocationEngine`, `LateDocumentRouter`, `DeltaCostingEngine`, `MonthCloseDAG`, `Pbu18BalanceService` | 6 примитивов метаданных, мультикнижность (`RSBU` + `MGMT` + `MGMT_ELIM`), мост `recon_bridge_code`, клиринг `60/62` и `76.АВ/76.ВА`, опоздавшая первичка, `MonthCloseDAG` и 3-канальный ПБУ 18/02. |

```mermaid
flowchart TB
    subgraph Core["Конвейер команд packages/axioma_core"]
        CMD["CommandBusImpl + IdempotencyMiddleware (cmd_receipt)"]
        PDP["AuthzMiddleware (PDP + ReasonRequiredObligation)"]
        CMD --> PDP
    end

    subgraph Acc["Прикладное ядро packages/aifina_accounting"]
        DOC["BusinessDocument (Diff Draft + LateBoundNumerator)"]
        GUARD["StripedBalanceGuard (K=16 слотов inv_availability_slot)"]
        PIPE["PostingPipeline + Contributors (INV-FIN-03)"]
        SAE["SettlementAllocationEngine (Contract Advisory Lock)"]
        DAG["MonthCloseDAG (Stage 0..11) + Pbu18BalanceService (121н)"]
        DOC --> GUARD --> PIPE --> SAE
        DAG --> PIPE
    end

    subgraph Fin["Ядро Главной книги packages/axioma_finance"]
        LDG["Ledger (I1a/I1b Balance + I3 Red Storno + 000.OB)"]
        FX["FxRevaluation (4 режима fx_reval_mode + rate_nano)"]
        PCS["PeriodCloseService (OPEN..BFO_APPROVED_SEALED)"]
        BPR["BalanceProjection (source_watermark)"]
    end

    subgraph Data["Хранилище packages/axioma_data (PG 19 + SQLite STRICT)"]
        TMP["TemporalRepository (GiST EXCLUDE / SQLite Trigger)"]
        SCH["FinSchemaModule + CoreSchemaModule + DocSchemaModule"]
        SEM["SemanticQuery + MetricRegistry (statutory_safe: true)"]
    end

    PDP --> DOC
    PDP --> DAG
    PIPE --> LDG
    SAE --> LDG
    DAG --> FX
    DAG --> PCS
    LDG --> SCH
    SCH --> BPR
    SCH --> SEM
    DOC --> TMP
```

### 1.2. Реальные таблицы `erp-sdk` и целевые расширения DDL

Все тенантные таблицы строго соблюдают `DdlPolicy` ([00-conventions-types-triggers-and-rls-templates.md](../specs/ddl/00-conventions-types-triggers-and-rls-templates.md)): столбец `org_id TEXT NOT NULL REFERENCES core_organization(id) ON DELETE RESTRICT`, первичные ключи `Ulid`/`UUIDv7`, композитные FK `(org_id, target_id)` и `FORCE ROW LEVEL SECURITY` (`axg_tenant`). Полный DDL описан в [02-core-org-parties-pii-and-ledger-tables.md](../specs/ddl/02-core-org-parties-pii-and-ledger-tables.md), спецификация патчей SDK — в [03-upstream-packages-pr-blueprint.md](../specs/safety/03-upstream-packages-pr-blueprint.md).

| Таблица СУБД | Владелец схемы и статус | Назначение и целевые расширения AiFina 2.0 |
| :--- | :--- | :--- |
| `core_organization` | `CoreSchemaModule` (`[EXISTING]`) | Юрлицо / ИП / управленческая единица тенанта (`functional_currency`, ссылка на профиль УП). |
| `party_party` + `party_party_version` | `CoreSchemaModule` (`[EXISTING]` + `[UPSTREAM PR]`) | Статическая идентичность контрагента/физлица/ИФНС + иерархия `is_folder`, `parent_id`, `hierarchy_path`, `dedup_fingerprint`, `is_active` + SCD2-версии реквизитов. |
| `party_identifier` / `party_identifier_scheme` | `CoreSchemaModule` (`[EXISTING]`) | Темпоральный реестр кодов **ISO 6523** (`ru.inn`, `ru.kpp`, `ru.ogrn`, `ru.ogrnip`, `ru.snils`, `1c.guid`, `edo.participant_id`). |
| `doc_document` / `doc_line` | `DocSchemaModule` (`[EXISTING]` + `[UPSTREAM PR]`) | Шапка и строки первички (`DRAFT -> POSTED -> REVERSED | SUPERSEDED_BY_ADJUSTMENT`), 5-мерный вектор дат, `posted_revision`, дифф-редактирование. |
| `fin_account` / `fin_account_version` | `FinSchemaModule` (`[EXISTING]` + `[UPSTREAM PR]`) | План счетов и темпоральные версии (`temporalKey: ['org_id', 'account_id']`): добавляются `account_class`, `account_kind`, `is_postable`, `disallow_negative_balance`, `is_tax_tracked_nu`, `fx_reval_mode`, `pbu18_category`, `subkonto_schema`. |
| `fin_journal_entry` | `FinSchemaModule` (`[EXISTING]` + `[UPSTREAM PR]`) | Шапка проводки (`sequence`, `group_count`, `classification_version`, `functional_currency`): добавляются `book_code`, `posting_group_id`, `recon_bridge_code` (10 кодов, вкл. `'PRIOR_PERIOD_RESTATEMENT_84'`), `entry_kind`, `storno_mode`, `storno_scope` (`full|partial`), `reversal_of_id`, `close_run_id` и 5-мерные даты (`posting_period = substr(occurred_on, 1, 7)`). |
| `fin_journal_line` (+ `VIEW fin_posting_line`, `fin_journal_corr_pair`, `fin_storno_ceiling`) | `FinSchemaModule` (`[EXISTING]` + `[UPSTREAM PR]`; `0` колонок `pr_amount_minor` / `vr_amount_minor`) | Нога проводки (`±(10^15 - 1)`): `nu_amount_minor`, `qty_micro`, `contract_id`, `dimension_set_id`, отдельная `open_item_id`, `is_red_storno`, `storno_of_line_id`, `pbu18_origin`, 9 кодов `tax_diff_code`; явные пары `Dr <-> Cr` в `fin_journal_corr_pair` и O(1) потолок сторно `fin_storno_ceiling`. |
| `fin_posting_group` / `fin_period_lock` / `tax_period_lock` | `FinSchemaModule` / `AifinaAccountingSchema` | Сквозные пакеты постинга и двумерный триггерный замок периодов (`OPEN | SOFT_CLOSED | HARD_CLOSED | BFO_APPROVED_SEALED` + замок основного листа деклараций `tax_period_lock`). |
| `cat_contract` | `AifinaAccountingSchema` (`[NEW]`) | Справочник договоров, госконтрактов и патентов (4-й горячий слот `contract_id`), `fx_clause_mode` (`contract_driven` У.Е.). |
| `doc_number_sequence` / `inv_availability_slot` | `DocSchemaModule` / `AifinaAccountingSchema` | O(1) нумератор `Late-Bound Gapless Numerator` и двухфазный 16-слотовый контроль неотрицательных остатков (`slot_no 0..15`). |
| `accum_{domain}_movement` / `accum_{domain}_month_bucket` / `calc_accrual_entry` | `AifinaAccountingSchema` (`[NEW]`) | Append-only движения регистров накопления, помесячные бакеты (`source_watermark`) и регистр расчёта с идемпотентным вытеснением (GiST `EXCLUDE`). |
| `fin_dimension_set` / `fin_dimension_set_entry` / `fin_entry_seal` | `FinSchemaModule` (`[UPSTREAM PR]`) | Дедуплицированный по `BLAKE3` кортеж субконто `5..N` (`0 ANYREF`) и запечатывание баланса `I1a/I1b` + сверка `fin_journal_corr_pair`. |
| `fin_open_item` / `fin_settlement_batch` / `fin_settlement_leg` (+ `VIEW fin_settlement_allocation`) | `AifinaAccountingSchema` (`[NEW]`) | Открытые позиции (4-компонентное закрытие в `0`, изоляция агента `agency_principal_party_id`) и N-арные пакеты клиринга/разаллокации `UNALLOCATION`. |
| `fin_contract_fx_rule` / `fin_fx_revaluation` / `fin_period_close_run` / `fin_tax_amended_delta` / `tax_deferred_balance_snap` / `tax_deferred_item_snap` | `AifinaAccountingSchema` (`[NEW]`) | Правила у.е., журнал курсовых разниц, прогоны `MonthCloseDAG`, уточнённые базы ст. 54 НК РФ, групповые снапшоты и пообъектные расшифровки ОНА/ОНО ПБУ 18/02 (`09`/`77`). |

---

## §2. Шесть примитивов метаданных 1С без её родовых травм (`ADR-017`)

| Примитив | Родовая травма 1С 8.3 / 8.5 | Замороженная реализация AiFina 2.0 (PG 19 + SQLite `STRICT` `WAL`) |
| :--- | :--- | :--- |
| **1. Справочники (`Catalog`)** | Затирание истории реквизитов; жёсткие колонки ИНН/КПП; `DELETE` | Шапка `party_party` + `hierarchy_path` + SCD2 через `TemporalRepository.supersede()` на `[valid_from, valid_to)` + реестр **ISO 6523** `party_identifier`; `ON DELETE RESTRICT` (`is_active = false`). |
| **2. Документы (`BusinessDocument`)** | `DELETE + INSERT` всей ТЧ; дыры/блокировки на раннем нумераторе | Атомарный дифф строк `PatchDocumentLinesDiffCommand`; `number IS NULL` в `DRAFT`; выдача номера из `doc_number_sequence` перед `COMMIT` (`Late-Bound Gapless Numerator`). |
| **3. Контроль остатков (`Balance Guard`)** | Синхронный `UPDATE _AccumRgT` одной строки -> дедлоки | `0 Sync Total Update` в ГК; для запасов и кассы (`50`) — 16-полосная `inv_availability_slot` с лексикографической сортировкой, Fast Path и Slow Path. |
| **4. Регистры накопления (`AccumulationRegister`)** | Мутабельные итоги `_AccumRgT` и сдвиг границы | `INSERT-only` движения `accum_{domain}_movement` + бакеты `accum_{domain}_month_bucket` (`Checkpoint + Delta` по `source_watermark`, Read-Your-Writes). |
| **5. Регистры сведений (`BitemporalInfoRegister`)** | Одна ось `_Period`, блокировки `_InfoRgSL` | Битемпоральность `[valid_from, valid_to)` x `[recorded_at, superseded_by_id)`, GiST `EXCLUDE` в PG 19 и триггер `BEFORE INSERT` в SQLite. |
| **6. Регистры расчёта (`CalculationRegister`)** | Мутация прошлых месяцев ЗУП при перерасчётах | Иммутабельный `calc_accrual_entry` (`registration_period`, `[action_start, action_end]`, `[base_start, base_end]`), матрица вытеснения из `.atcp` и дельты `displaces_entry_id`. |

### 2.1. Справочники (SCD2 + ISO 6523) и дифф-патчинг черновиков документов

1. **Справочники:** иерархия папок строится без рекурсивных CTE через `is_folder`, `parent_id` и материализованный `hierarchy_path` (`/01J9A.../01J9B.../`), индексируемый B-tree для `LIKE :prefix || '%'`. Защита от дублей обеспечивается уникальным ключом `(org_id, dedup_fingerprint)`. Смена наименования, адреса, КПП или режима контрагента исполняется только через `TemporalRepository.supersede()` без затирания прошлых документов. В `party_identifier` ведутся схемы `ru.inn`, `ru.kpp`, `ru.ogrn`, `ru.ogrnip` (с датой присвоения для СФ ИП), `ru.snils`, `ru.okpo`, `1c.guid` и `edo.participant_id`.
2. **Жизненный цикл и дифф строк документа:** граф состояний `doc_document` — `DRAFT -> POSTED -> REVERSED | SUPERSEDED_BY_ADJUSTMENT` (возврат `POSTED -> DRAFT` и мутация `posted_revision` заблокированы триггером `ERR_IMMUTABLE_POSTED_DOC`). В `DRAFT` команда `PatchDocumentLinesDiffCommand` под защитой `expected_draft_revision` (OCC) выполняет точечные `INSERT` для `addedLines`, `UPDATE` по `(org_id, doc_id, id)` для `updatedLines` и `DELETE` для `removedLineIds` (1 запись WAL вместо перезаписи всей ТЧ).
3. **Протокол `Late-Bound Gapless Numerator` (`doc_number_sequence`):** в `DRAFT` поле `number IS NULL`. В транзакции проведения строго последовательно выполняются: (1) проверка `PeriodCloseService` и расчёт налогов `.atcp`, (2) вызов чистых `DocumentPostingContributor` (0 I/O, 0 monkey-patching) и проверка `INV-FIN-03`, (3) списание `StripedBalanceGuard` и клиринг договора, и **только на шаге (4) перед записью буферов и `COMMIT`** — O(1) инкремент `INSERT ... ON CONFLICT (org_id, doc_type, fiscal_year, node_subprefix) DO UPDATE SET last_value = doc_number_sequence.last_value + 1 RETURNING last_value` (`< 0.2 мс` удержания строки, 0 дыр при откатах на шагах 1–3, изоляция офлайн-узлов `axioma_sync` через `node_subprefix`).

### 2.2. Бездедлоковый `Adaptive 16-Slot Striped Balance Guard` и регистры накопления/сведений/расчёта

1. **Контроль остатков `inv_availability_slot` (`K = 16`):**
   - Первичный ключ `(org_id, scope_kind, location_id, resource_id, slot_no)` с ограничениями `CHECK (slot_no BETWEEN 0 AND 15)` и `CHECK (available_qty_micro >= 0)`.
   - Перед резервированием все позиции документа сортируются лексикографически по `(scope_kind ASC, location_id ASC, resource_id ASC)`, полностью исключая циклы ожидания (дедлоки).
   - **Приход (`+Q`):** распределяется равномерно `base = Q div 16` во все 16 слотов (`+1` в слоты `0 .. (Q mod 16) - 1`).
   - **Расход (`-Q`) — Fast Path:** выбирается полоса `s = xxhash64(idempotency_key || ':' || resource_id) mod 16` и выполняется одиночный `UPDATE inv_availability_slot SET available_qty_micro = available_qty_micro - :q WHERE ... AND slot_no = :s AND available_qty_micro >= :q`. При `rows_affected == 1` операция завершена: до 16 параллельных сессий списывают один популярный SKU одновременно без блокировки друг друга.
   - **Расход (`-Q`) — Slow Path:** при `rows_affected == 0` захватываются все полосы ресурса `ORDER BY slot_no ASC FOR UPDATE` (в SQLite — короткий `BEGIN IMMEDIATE`), проверяется `SUM(available_qty_micro) >= :q` и остаток последовательно выбирается со слотов `0..15` либо возвращается `ERR_INSUFFICIENT_STOCK` до вызова нумератора.
2. **Регистры накопления (`Checkpoint + Delta`):** движения пишутся строго `INSERT-only` в `accum_{domain}_movement` (`seq`, `movement_sign IN (1, -1)`, `recorder_doc_id`, `is_red_storno`), а `ProjectionBuilder` ведёт помесячные корзины `accum_{domain}_month_bucket` (`opening`, `in_turnover`, `out_turnover`, `closing`, `source_watermark`). Чтение остатка складывает последний бакет и дельта-хвост `seq > source_watermark`.
3. **Битемпоральные регистры сведений (`0003.sql` & `0004.sql`):** открытый верхний конец кодируется строго `valid_to IS NULL` (без сентинелов `'9999-12-31'` — `OPUS-Z1-12`), вытеснение фиксируется парой `superseded_by_id` + `superseded_at` с композитным отложенным FK `(org_id, superseded_by_id) DEFERRABLE INITIALLY DEFERRED`, пересечение интервалов блокируется `EXCLUDE USING gist (... daterange(axioma.parse_iso_date(valid_from), axioma.parse_iso_date(valid_to), '[)') WITH &&) WHERE (superseded_by_id IS NULL)` в PG 19 и триггером `BEFORE INSERT` в SQLite, а полноколоночный триггер `supersede_only` (сравнение всех колонок через `IS NOT` в SQLite — `OPUS-Z1-11`) запрещает мутацию бизнес-полей.
4. **Регистры расчёта (`calc_accrual_entry`):** хранят `registration_period` (`YYYY-MM`), период действия `[action_start, action_end]` и базовое окно `[base_start, base_end]`. При вводе в июне документа за май по декларативной матрице вытеснения из `.atcp` записи мая не изменяются: в открытом `registration_period = '2026-06'` создаётся сторно-дельта с `displaces_entry_id` и отрицательными `effective_days_milli` / `amount_minor`.

---

## §3. Мультикнижный Универсальный Журнал и копеечный мост P&L (`ADR-018`)

1. **Три замкнутые параллельные книги (`Full Parallel Books`):**
   - Шапка `fin_journal_entry` несёт `book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')`, сквозной `posting_group_id` и код моста `recon_bridge_code`. Балансовые равенства проверяются независимо внутри каждой пары `(entry_id, book_code)`.
   - `RSBU` — регламентированный учёт ЮЛ/ИП по Плану счетов № 94н (`RUB`); `MGMT` — оперативный управленческий P&L, CF и Баланс владельца по `economic_date`; `MGMT_ELIM` — элиминация внутригрупповых оборотов (ВГО) холдинга (`Консолидация = MGMT + MGMT_ELIM`).
2. **Налоговая оценка `nu_amount_minor` и 9 кодов `tax_diff_code` на `fin_journal_line` (`0` колонок `pr_amount_minor` / `vr_amount_minor`):**
   - Физическая таблица `fin_journal_line` (`VIEW fin_posting_line`) хранит знаковые `amount_minor`, `base_amount_minor`, `nu_amount_minor` и `qty_micro` (`±(10^15 - 1)`), выделенный `open_item_id` и 9 канонических кодов `tax_diff_code IN ('PERM_ART270_NONDED', 'PERM_ART264_CAP_EXCESS', 'PERM_ART54_PRIOR_YEAR_RATE', 'PERM_ART251_EXEMPT', 'PERM_ART251_INCOME_EXEMPT_NEG', 'STRUCT_VAT_EXTRACTION', 'TEMP_CARRYING_DIFF', 'TEMP_LOSS_283', 'RATE_CHANGE_REMEASURE')` (`0002.sql`, `OPUS-Z2-10/11`).
3. **Десять кодов `recon_bridge_code` и инвариант `INV-FIN-03`:**
   - Наряду с 9 базовыми кодами (`IDENTICAL`, `VAT_EXTRACTION_BRIDGE`, `TIMING_ACCRUAL_DIFF`, `VALUATION_POLICY_DIFF`, `SCOPE_MGMT_ONLY`, `TAX_NON_DEDUCTIBLE_PERM`, `CURRENT_PROFIT_TAX`, `TAX_TEMPORARY_DIFF`, `INTERCOMPANY_ELIMINATION`) поддерживается 10-й код **`PRIOR_PERIOD_RESTATEMENT_84`** (существенная ошибка прошлых лет на `84.02` в `RSBU` против экономического периода в `MGMT`, `OPUS-Z2-12`).
   - **Проверка `INV-FIN-03`:** при коммите `PostingPipeline` гарантирует в `BigInt`, что для `'IDENTICAL'`, `'VAT_EXTRACTION_BRIDGE'` и `'TAX_NON_DEDUCTIBLE_PERM'` выполняется `PnlImpact(MGMT) == PnlImpact(RSBU)`. Семантический отчёт `fin.profit_reconciliation_bridge` сводит `PnL(MGMT) - PnL(RSBU)` до **`0` необъяснённых копеек**.

---

## §4. План счетов 94н, забаланс `000.OB`, типизированные субконто и Красное сторно (`ADR-019`, `ADR-020`)

1. **Партиционированный инвариант `I1a + I1b` и мост `000.OB`:**
   - В `fin_account_version` задаются `account_class IN ('balance', 'off_balance')` и `account_kind IN ('active', 'passive', 'active_passive', 'off_balance', 'off_balance_bridge')`. Забалансовые счета `001..011` (и малоценный `012`) имеют `off_balance`, технический счёт **`000.OB`** — `off_balance_bridge`.
   - Каждая проводка обязана иметь `COUNT(lines) >= 2` и одновременно соблюдать два равенства в `BigInt`, а также в `DEFERRABLE INITIALLY DEFERRED` триггере PG 19 и триггере таблицы запечатывания `fin_entry_seal` в SQLite:
     - **`I1a`:** `SUM(base_amount_minor WHERE account_class = 'balance' AND side = 'debit') == SUM(base_amount_minor WHERE account_class = 'balance' AND side = 'credit')`;
     - **`I1b`:** `SUM(base_amount_minor WHERE account_class = 'off_balance' AND side = 'debit') == SUM(base_amount_minor WHERE account_class = 'off_balance' AND side = 'credit')`.
   - Односторонняя запись `Ledger.postSingleOffBalance('007', debit, S)` пишет `Дт 007 (+S) — Кт 000.OB (+S)`, а внутреннее перемещение на забалансе — `Дт 002.02 — Кт 002.01`. Корреспонденция баланса с забалансом невозможна математически. В ОСВ и БФО строки `off_balance_bridge` отфильтровываются.
2. **Запрет синтетического постинга и развёрнутое сальдо:**
   - Синтетические счета-группы (`01`, `10`, `20`, `60`, `62`, `68`, `69`, `76`, `90`, `91`, `99`) несут `is_postable = false` (попытка постинга отвергается кодом `SYNTHETIC_ACCOUNT_POSTING`). Активные (`62.01`, `60.02`, `76.АВ`, `76.ВА`) и пассивные (`62.02`, `60.01`) субсчета расчётов защищены флагом `disallow_negative_balance = true`. Строки `1230` и `1520` Бухгалтерского баланса строятся развёрнуто по `(party_id, contract_id)` с вычитанием авансового НДС (`1520` уменьшается на Дт `76.АВ`, `1230` — на Кт `76.ВА`, п. 12 ФСБУ 4/2023).
3. **Гибридная модель субконто (`0 ANYREF`):**
   - На `fin_journal_line` расположены **4 горячих типизированных слота** с прямыми композитными FK (`ON DELETE RESTRICT`): `party_id`, `contract_id`, `direction_id`, `article_id` (покрывают >95% запросов ОСВ без единого `JOIN`).
   - Измерения `5..N` (`item_id`, `warehouse_id`, `cost_lot_id`, `fa_asset_id`, `lease_contract_id`, `mp_cabinet_id`, `cst_project_object_id`) канонически сортируются в `dims_jcs` и дедуплицируются в `fin_dimension_set` по 32-байтному хешу **`BLAKE3`** (`canonical_blake3_hex`, элементы в `fin_dimension_set_entry`), тогда как `open_item_id` вынесена в отдельную колонку `fin_journal_line` для сохранения высокой степени дедупликации наборов (`OPUS-Z2-13`), а явные корреспонденции `Dr <-> Cr` фиксируются в **`fin_journal_corr_pair`** (`OPUS-Z8-17`). Объём 50 млн строк проводок с индексами снижается с `~35.39 ГиБ` (`ANYREF`) до **`~11.36 ГиБ`**.
4. **Нативное Красное и контр-сторно (`storno_scope = full|partial`) и O(1) потолок `fin_storno_ceiling` (`I3`):**
   - При `storno_mode = 'red_negative'` сторно-строка сохраняет исходный `side` и `account_version_id` оригинала `storno_of_line_id` со всеми 4 полями `<= 0` (хотя бы одно `< 0`); при `storno_mode = 'counter_entry'` требуется противоположная сторона `NEW.side <> orig.side` строго на том же счёте `NEW.account_version_id = orig.account_version_id` (`I3_COUNTER_ENTRY_SIDE_VIOLATION`, `OPUS-Z1-06`). В обоих режимах проверяется полное равенство валюты, чувствительности и всех субконто (`I3_STORNO_ANALYTIC_MUTATION`, `OPUS-Z1-05`).
   - **O(1) потолок `fin_storno_ceiling` (`OPUS-Z1-04, Z1-07/17`):** `fin_entry_full_storno_once_uq` стоит на `storno_scope = 'full'` (с проверкой полноты `ERR_FULL_STORNO_INCOMPLETE`), а `SECURITY DEFINER` триггер `axioma_ledger_guard` атомарно инкрементирует `fin_storno_ceiling` по всем 4 колонкам `(amount_minor, base_amount_minor, nu_amount_minor, qty_micro)` (`I3_STORNO_OVERFLOW` в `READ COMMITTED` и `REPEATABLE READ`).

---

## §5. N-арный клиринг `fin_settlement_batch`, двумерные замки периодов и опоздавшая первичка (`ADR-021`, `ADR-022`)

### 5.1. N-арный клиринг расчётов (`fin_settlement_batch` + `fin_settlement_leg`) и `76.АВ` / `76.ВА`

Субкнига `fin_open_item` хранит остатки `open_amount_minor`, `open_bu_base_minor`, `open_nu_base_minor`, `open_vat_minor` и `agency_principal_party_id` (запрещая смешивать агентские `76.09` и собственные `60/62`), требуя при закрытии **обнуления всех 4 компонент** (`open_amount_minor = 0 AND open_vat_minor = 0 AND open_bu_base_minor = 0 AND open_nu_base_minor = 0`). Вместо парной таблицы действуют N-арные `fin_settlement_batch` (`CLEARING | TRIPARTITE_NETTING | UKD_ADJUSTMENT | UNALLOCATION | WRITE_OFF`) + `fin_settlement_leg` (с совместимым `VIEW fin_settlement_allocation`), применяющие относительные знаковые дельты через `axioma_ledger_guard` и требующие явный пакет **`UNALLOCATION` перед сторнированием зачтённой проводки** (`ERR_STORNO_REQUIRES_UNALLOCATION`, `0003.sql`, `OPUS-Z2-04/07/16`). Замки `(org_id, party_id, contract_id)` берутся в лексикографическом порядке.

**Три append-only режима клиринга и `ReclassDateRouter`:**
1. **`direct_on_pay` (`d_inv <= d_pay`):** входящая оплата сразу закрывает открытый долг `Дт 51 Кт 62.01 (+M)` (`0` оборотов на `62.02` и `76.АВ`).
2. **`clearing_entry` (`d_adv < d_inv`):** отгрузка после предоплаты публикует зачёт `Дт 62.02 Кт 62.01 (+M)` и вычет `Дт 68.02 Кт 76.АВ (+V)` (КВО `22`, строка `5б`).
3. **`retro_reclass` (`d_inv <= d_adv`):** `ReclassDateRouter` публикует 4-ногую `settlement_reclass` + красное сторно `76.АВ` (+ реализованную КР `fx_realized_entry_id` для валюты) на `d_adv`, если период открыт по всем замкам; если период закрыт (`HARD_CLOSED` / `DECLARATION_FILED`), зачёт `Дт 62.02 Кт 62.01` идёт на `first_open_date`, а авансовый НДС корректируется через `additional_sheet` (`OPUS-Z2-01/05`).

**4-компонентная телескопическая пропорция (`0` зависших копеек):** при `M == open_amount_minor` списываются точные остатки `(open_bu_base_minor, open_nu_base_minor, open_vat_minor)`, при `M < open_amount_minor` — `divRounded(open_x * M, open_amount_minor, RoundingMode.halfUp)`.

### 5.2. Пятимерный вектор дат, двумерный замок (`fin_period_lock` + `tax_period_lock`) и опоздавшая первичка

На документе и проводке хранятся 5 дат (`posting_period = substr(occurred_on, 1, 7)`). В СУБД триггер `fn_enforce_entry_period_lock` (`FOR SHARE`) проверяет **двумерный замок (`0002.sql`, `OPUS-Z1-08, Z2-02`)**: `fin_period_lock` (`OPEN -> SOFT_CLOSED -> HARD_CLOSED` с `DualControl` при переоткрытии `-> BFO_APPROVED_SEALED` вечная печать) и независимый `tax_period_lock` (`OPEN -> DECLARATION_FILED -> CAMERAL_CLOSED_SEALED`, блокирующий запись в `vat_sheet_kind = 'main'` сданного квартала).

| Сценарий `LateDocumentRouter` | Книга `RSBU` (БУ) | Налог на прибыль НУ (п. 1 ст. 54 НК РФ в ред. 425-ФЗ) | НДС (Постановление № 1137) |
| :--- | :--- | :--- | :--- |
| **Опоздавшая первичка текущего года** при `HARD_STATUTORY_CLOSED` месяца | Датой получения в открытом месяце (`Дт 20/26/44 Кт 60.01`, п. 5 ПБУ 22/2010) | Включается в нарастающий итог текущего года (`25%`) | Вычет ТРУ в `main` листе текущего квартала (окно 3 года; до 25-го числа до сдачи декларации — в истекшем кв.). |
| **Расход прошлого года после `BFO_APPROVED_SEALED`** (напр., 2024 г. `20%` выявлен в 2026 г. `25%`) | Несущественный: `91.02` (п. 14 ПБУ 22); существенный: `84.02` + `retro_bfo_restatement_year` для сравнительных граф БФО (`equity_84`) | **Императивный барьер ст. 54 НК РФ:** списание в текущую базу разрешено только если оба года прибыльны **и `rate_curr <= rate_err`**. Для 2024 г. (`25% > 20%`) в `RSBU` ставится `nu_amount_minor = 0`, `tax_diff_code = 'PERM_ART54_PRIOR_YEAR_RATE'`, а сумма уходит в `fin_tax_amended_delta(2024)` под `20%`! | Вычет ТРУ в `main` листе текущего квартала, если не истекли 3 года с принятия к учёту. |
| **УКД / КСФ** (согласованное изменение цены/объёма) vs **ИСФ** (исправление ошибки) | В текущем открытом периоде (`is_red_storno = true` при уменьшении) | УКД — в периоде подписания (п. 10 ст. 154 НК РФ); ИСФ с занижением прошлого года — `fin_tax_amended_delta` | **УКД:** всегда `main` лист текущего квартала (КВО `18`/`01`, `0` Доп. листов, ставка по `taxPointDateOverride`). **ИСФ:** `additional_sheet` исходного квартала (`-` старый СФ, `+` ИСФ). |
| **Опоздавшие ТЗР / пошлины (`Delta_C`)** по частично проданной партии `L` (`Q_out` из `Q_init`) | **`Delta Costing` (ФСБУ 5/2019, 0 перепроведений):** доля живого остатка `divRounded(Delta_C * (Q_init - Q_out), Q_init, halfUp)` -> `Дт 41/10 Кт 60.01`, проданная доля -> `Дт 90.02/20 Кт 60.01` текущей датой | Синхронное расщепление `nu_amount_minor` между остатком склада и прямыми расходами (ст. 268, 320 НК РФ) | Вычет НДС по ТЗР в текущем квартале. |

---

## §6. Переоценка валют `FxRevaluation`, `MonthCloseDAG` и 3-канальный ПБУ 18/02 (`ADR-023`, `ADR-024`)

### 6.1. Мультирежимная переоценка валют (`BigInt` + `rate_nano`)

Курсы ЦБ РФ хранятся в `ref_exchange_rate.rate_nano` (`10^9` за `unit_scale`), правила договоров в у.е. — в `fin_contract_fx_rule`. Перевод в копейки RUB:
`B_minor = divRounded(BigInt.from(A_minor) * BigInt.from(rate_nano) * BigInt.TEN.pow(e_func), BigInt.from(unit_scale) * BigInt.TEN.pow(9 + e_fx), RoundingMode.halfUp)`.
Пять режимов `fx_reval_mode` на `fin_account_version` (включая **`contract_driven`** для договоров в у.е. на `60.01/62.01/76.*` по `cat_contract.fx_clause_mode`, где рублёвый долг переоценивается в БУ без пересчёта базы НДС продавца согласно **п. 4 ст. 153 НК РФ** — `OPUS-Z2-06`):
1. **`monetary_spot` (`50.21`, `52`, `57.21`):** ежемесячно и на дату операции синхронно в БУ и НУ (`base_amount_minor == nu_amount_minor`, `91.01/91.02`; на УСН `nu = 0` по п. 5 ст. 346.17 НК РФ).
2. **`monetary_deferred_nu` (`60.21/.31`, `62.21/.31`, `66/67`, `55.24`, `58`, `76.29` — действует до `fx_deferred_nu_until = '2029-12-31'` из `.atcp` по 363-ФЗ):** на конец месяца переоценка идёт только в БУ (`amount_minor = 0`, `base_amount_minor = ABS(Delta_BU)`, **`nu_amount_minor = 0`** -> формирует ОНА/ОНО). При погашении `F_pay` из `F_open` в БУ весь `F_open` дооценивается до `R_pay`, а в НУ списывается доля исторической базы `B_nu_part = divRounded(open_nu_base_minor * F_pay, F_open, halfUp)` и признаётся реализованная КР `Delta_NU = B(F_pay, R_pay) - B_nu_part` (при разных знаках `Delta_BU` и `Delta_NU` выпускаются две раздельные проводки без смешения знаков; при `F_pay == F_open` рублёвые остатки БУ и НУ закрываются строго в `0` коп.).
3. **`contract_driven` (`60.01`, `62.01`, `76.*`):** по договорам с `fx_settlement_mode = 'UE_CONTRACT_RATE'` переоценивает рублёвое обязательство в БУ (суммовая/курсовая разница НУ — при оплате) без пересчёта исчисленного при отгрузке НДС продавца (п. 4 ст. 153 НК РФ).
4. **`net_foreign_investment` (п. 19 и п. 14 ПБУ 3/2006, вклады в УК `75.01`):** относится напрямую на добавочный капитал счёта **`83`** (`pbu18_origin = 'oci_83'`).
5. **`non_monetary_historical` (авансы `60.22/.32`, `62.22/.32`, `71.21 Дт`, `01/08/10/41/97/98`):** **никогда не переоцениваются**; рублёвая выручка отгрузки под аванс (`adv.economic_date < inv.economic_date`, п. 4 ст. 153 НК РФ) равна `SUM(B_adv_i) + B(F_ship - SUM(F_adv_i), R_ship)`. На УСН 15% с `2026-01-01` отрицательный банковский спред конвертации включается в Графу 5 КУДиР (`FX_SPREAD`, пп. 45 п. 1 ст. 346.16 НК РФ).

### 6.2. Идемпотентный `MonthCloseDAG` (`CumulativeTargetPoster`) и 3-канальный балансовый ПБУ 18/02 (Приказ № 121н)

1. **Идемпотентность, `CumulativeTargetPoster` и `MoneyAllocation`:** прогон `fin_period_close_run` закрепляет `license_admission_epoch`, проверяет `input_fingerprint`, при изменении первички аннулирует предыдущий прогон пакетным `is_red_storno = true` и публикует регламентные дельты (`90.09/91.09 -> 99`, `96`, `09/77`) через **`CumulativeTargetPoster`** (`target - balance`). Косвенные затраты распределяются в `BigInt` через `MoneyAllocation` (`allocate_lr`), закрывая счета затрат в `0` копеек.

```mermaid
flowchart LR
    S0["Stage 0: Precheck Audit"] --> S1["Stages 1A..1D: Аморт., 97/98, 96, Средняя МПЗ"]
    S1 --> S2["Stage 2: FX Revaluation"] --> S34["Stages 3..4: Резерв 63 и Нормы НУ (4%/1%)"]
    S34 --> S56["Stages 5..6: Закрытие 29/23/25/20, 26 (ФСБУ 10/2026) и 44"]
    S56 --> S78["Stages 7..8: Закрытие 90.09/91.09 -> 99 и Текущий налог -> 68.90"]
    S78 --> S9["Stage 9: 3-канальный ПБУ 18/02 (Приказ № 121н)"] --> S10["Stage 10: SOFT_CLOSED"]
    S10 -.->|"31 декабря"| S11["Stage 11: Реформация 90.*/91.*/99.* -> 84"]
```

   В последнем месяце квартала на `Stage 4` (до закрытия затратных счетов `25/26/44`) рассчитывается пропорция раздельного учёта НДС по **п. 4 ст. 170 НК РФ** с записью снапшота **`tax_vat_170_proportion_snap`** (`OPUS-Z2-15`: контроль **5%-барьера** доли расходов по необлагаемым операциям и распределение общехозяйственного НДС `19.04_ОБЩ` через `MoneyAllocation` между вычетом `68.02` и списанием в `20/26/44/91.02` в БУ и НУ). На `Stage 5` с `2027-01-01` по **ФСБУ 10/2026 «Расходы»** (Приказ Минфина № 53н) счёт `26` закрывается императивно в управленческие расходы периода `Дт 90.08.1 Кт 26` без капитализации в `20`. На `Stage 11` (31 декабря) внутренние субсчета `90.*`, `91.*`, `99.*` закрываются в `0` с переносом чистой прибыли/убытка на `84.01 / 84.02`.

2. **Трёхканальный балансовый метод ПБУ 18/02 (`Pbu18BalanceService`, Приказ Минфина от 20.08.2026 № 121н, `OPUS-Z2-08..10`):**
   - В **`tax_deferred_item_snap`** каждый объект хранит `balance_nature IN ('ASSET', 'LIABILITY', 'CONTRA_ASSET')` (аренда ФСБУ 25 ведётся раздельно как `LEASE_ROU` актив и `LEASE_LIABILITY` обязательство): для `'ASSET'` вычисляется `closing_td_minor = carrying_bu_minor - carrying_nu_minor`, а для **`'LIABILITY' | 'CONTRA_ASSET'` — `closing_td_minor = carrying_nu_minor - carrying_bu_minor`** (поэтому резерв отпусков `96.01` с `BU > 0, NU = 0` даёт `closing_td_minor < 0` -> **ОНА Дт `09`**, а не ошибочное ОНО `77`).
   - **Округление «Агрегат первым -> `MoneyAllocation` вниз»:** точная рациональная сумма `SUM(TD_i * rate_bps)` округляется один раз по группе `(pbu18_origin, rate_bps, знак TD)` в `tax_deferred_balance_snap` и распределяется по объектам через `MoneyAllocation` (ФБ `8%` и РБ `17%` распределяются из единого `25%`).
   - Дельта периода через `CumulativeTargetPoster` маршрутизируется по 3 каналам `pbu18_origin`:
     1. **`pnl_99`** (операционные разницы ОС/НМА, `LEASE_ROU`/`LEASE_LIABILITY`, резервы `14/63/96`, 363-ФЗ, `TEMP_LOSS_283`, `RATE_CHANGE_REMEASURE`): `09/77 <-> 99.02.О` (строка **`2412`** ОФР);
     2. **`oci_83`** (дооценка ОС/НМА на счёте `83`, чистая зарубежная инвестиция п. 19 ПБУ 3): `09/77 <-> 83.09` (строка **`2530`** ОФР);
     3. **`equity_84`** (ретро-пересчёт УП / ФСБУ 10/2026 и существенных ошибок п. 9 ПБУ 22/2010): `09/77 <-> 84.01/.02` (капитал в ОИК вне ОФР).
   - Контрольное тождество `Stage 9` проверяется с математически достижимой границей невязки **`<= ceil(k / 2)`** (`<= 3` коп., `pbu18_identity_residual_minor`): `ABS(divRounded((EBT_BU + Perm_Diff_Signed) * rate_bps, 10000, halfUp) - (Current_Tax_68_04 + Delta_77_pnl99 - Delta_09_pnl99 - RateChange_Remeasure - PriorPeriod_Tax_Art54)) <= ceil(k / 2)`.

---

## §7. Трассировка к спецификациям DDL, потоков, контрактов и верификации

- **DDL, триггеры PG 19 / SQLite и матрица RLS:** [S01-database-schema-parity-and-rls-matrix.md](../specs/S01-database-schema-parity-and-rls-matrix.md), [00-conventions-types-triggers-and-rls-templates.md](../specs/ddl/00-conventions-types-triggers-and-rls-templates.md), [02-core-org-parties-pii-and-ledger-tables.md](../specs/ddl/02-core-org-parties-pii-and-ledger-tables.md).
- **E2E-потоки проведения, сторно, клиринга авансов и опоздавшей первички:** [S02-e2e-accounting-tax-and-ecosystem-flows.md](../specs/S02-e2e-accounting-tax-and-ecosystem-flows.md), [01-posting-red-storno-advance-clearing-and-late-docs.md](../specs/flows/01-posting-red-storno-advance-clearing-and-late-docs.md).
- **Контракты REST, MCP и шва `Billium FinBridge`:** [S03-contracts-rest-wire-mcp-atcp-and-finbridge.md](../specs/S03-contracts-rest-wire-mcp-atcp-and-finbridge.md).
- **Формальные инварианты (`I1a`, `I1b`, `I3`, `INV-FIN-03`) и PR в `erp-sdk`:** [S05-formal-invariants-golden-tax-and-upstream-prs.md](../specs/S05-formal-invariants-golden-tax-and-upstream-prs.md), [01-formal-accounting-and-tax-invariants.md](../specs/safety/01-formal-accounting-and-tax-invariants.md), [03-upstream-packages-pr-blueprint.md](../specs/safety/03-upstream-packages-pr-blueprint.md).
