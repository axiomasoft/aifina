# Кластер решений 03: Метаданные 2.0, Мультикнижная Главная книга и Архитектура Zero-Reposting (ADR-017 .. ADR-024)

> **Статус документа:** `Finalized Architecture Decisions (AiFina 2.0 — Unified Rust Core)`
> **Нормативная база:** [`00-ARCHITECTURE-OVERRIDE.md`](../00-ARCHITECTURE-OVERRIDE.md), [`specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md`](../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md), [`specs/ddl/00-conventions-types-triggers-and-rls-templates.md`](../specs/ddl/00-conventions-types-triggers-and-rls-templates.md).
> **Разрешаемые развилки и коллизии:** `DF-04`, `DF-06`, `C-01`, `C-08`, `C-09`, `C-15`.

---

## ADR-017: 6 примитивов прикладных метаданных без родовых травм 1С

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0)

### Context
Коллизия `C-01` требует превратить AiFina 2.0 в полноценную учётную платформу класса «1С:Предприятие нового поколения», сохранив 6 универсальных конструктивных примитивов предметной области (Справочники, Документы, План счетов, Регистры накопления, Регистры сведений, Регистры расчёта), но искоренив физические антипаттерны 1С на уровне СУБД и менеджера блокировок:
1. Затирание исторических реквизитов справочников (наименование, КПП, налоговый режим контрагента) и жёсткие колонки идентификаторов вместо расширяемой схемы.
2. Полную перезапись табличных частей документов (`DELETE FROM _Document_VT + INSERT *`) при изменении одной ячейки, вызывающую взрыв WAL и раздувание MVCC-страниц.
3. Захват номера документа при открытии/начале записи, сериализующий параллельные сессии одного префикса или оставляющий дыры в нумерации УПД/счетов-фактур при откате валидации.
4. Синхронный `UPDATE _AccumRgT` общих строк итогов внутри транзакции проведения (при включённом контроле остатков в 1С механизм `_Splitter` отключается), вызывающий дедлоки на ходовых товарах и счетах `51`/`62`.
5. Отсутствие битемпоральности в `_InfoRg` (эксклюзивные блокировки среза последних `_InfoRgSL` и невозможность воспроизвести «что знала система на дату сдачи первичной декларации»).
6. Хрупкость перерасчётов вытеснения прошлых периодов в регистрах расчёта ЗУП.

### Decision
В чистом Rust-ядре (`crates/aifina-org`, `crates/aifina-parties`, `crates/aifina-ledger`, `crates/aifina-stock`, `crates/aifina-docs`, `crates/aifina-studio`) поверх `aifina-store-pg` и `aifina-store-sqlite` канонизируются **6 строго типизированных платформенных примитивов** со 100% паритетом исполнения на **PostgreSQL 19** (`FORCE RLS`) и **SQLite `>= 3.54 STRICT` (`WAL`)**:

1. **Справочники (`Catalog` = Static Identity + SCD2 History + ISO 6523, `aifina-org` + `aifina-parties`):**
   - Карточка контрагента/организации опирается на базовую идентичность (`party_party` с ID `pty_01J...`, `core_organization` с ID `org_01J...`) с иерархией папок (`is_folder`, `parent_id`, материализованный `hierarchy_path` для префиксного B-tree поиска без рекурсивных CTE) и защитой от дублей по `(org_id, dedup_fingerprint)`.
   - Все юридически значимые реквизиты (наименование, КПП обособленных подразделений, статус налогоплательщика и режим НДС/УСН) версионируются по модели SCD2 через `supersede_*()` на полуинтервале `[valid_from, valid_to)` без затирания прошлых документов.
   - Внешние и государственные коды ведутся в темпоральном реестре `party_identifier` со схемой ISO 6523 (`party_identifier_scheme`: `ru.inn`, `ru.kpp`, `ru.ogrn`, `ru.snils`, `1c.guid`, `edo.participant_id`). Физическое удаление запрещено (`ON DELETE RESTRICT`); допускается только мягкая архивация (`is_active = false`).

2. **Первичные документы (`BusinessDocument` = Diff-Only Drafts + `Late-Bound Gapless Numerator`, `aifina-docs`):**
   - Жизненный цикл документа в `doc_document` (`doc_01J...`) + `doc_line`: `DRAFT -> POSTED -> REVERSED | SUPERSEDED_BY_ADJUSTMENT`. Возврат проведённого документа обратно в `DRAFT` и мутация `posted_revision` архитектурно запрещены.
   - В статусе `DRAFT` редактирование строк выполняется атомарной командой дифф-патчинга `PatchDocumentLinesDiffCommand` через `CommandBus` (точечные `INSERT` новых строк, `UPDATE` изменённых строк по `id` и `DELETE` удалённых строк черновика без перезаписи всей табличной части).
   - **Late-Bound Gapless Numerator:** пока документ в `DRAFT`, поле `number` строго `NULL` (идентификация идёт по `DocumentId` `doc_01J...`). Вся бизнес-валидация, расчёт налогов `aifina-tax`, проверка периода, вычисление композируемых дельт `PostingDelta` от WASM-хуков (`contracts/wit/aifina-docs.wit`, порядок `(priority ASC, extension_id ASC)`) и списание лимитов остатков выполняются **до** обращения к нумератору. Непосредственно перед `COMMIT` уже готовых буферов движений выполняется O(1) атомарный инкремент `doc_number_sequence` по ключу `(org_id, doc_type, fiscal_year, node_subprefix)` с выдачей номера `PREFIX-YYYY-000124` (для офлайн-узлов выделяется изолированный `node_subprefix`, исключающий коллизии при синхронизации).

3. **Конкурентный контроль неотрицательных остатков (`Adaptive 16-Slot Striped Balance Guard`, `aifina-stock` + `aifina-ledger`):**
   - Главная книга и оборотные регистры никогда не блокируют и не обновляют строки итогов синхронно внутри транзакции проведения (`0 Sync Total Update`).
   - Для складских запасов (`aifina-stock`), кассы (`50`) и квот с обязательным синхронным запретом ухода в минус применяется шардированная таблица `inv_availability_slot` на `K = 16` слотов (`slot_no BETWEEN 0 AND 15`, `CHECK (available_qty_micro >= 0)`):
     - При приходе объём `Q` распределяется по слотам `Q / 16` (остаток `Q % 16` в младшие слоты).
     - Перед списанием позиции документа лексикографически сортируются по `(warehouse_id ASC, sku_id ASC)` для полного исключения перекрёстных дедлоков.
     - **Fast Path:** одиночный `UPDATE inv_availability_slot SET available_qty_micro = available_qty_micro - :q WHERE ... AND slot_no = (hash(idempotency_key) % 16) AND available_qty_micro >= :q` позволяет 16 параллельным транзакциям списывать один ходовой SKU без ожидания друг друга.
     - **Slow Path (при малом остатке в слоте):** захват слотов `0..15` строго по `ORDER BY slot_no ASC FOR UPDATE` (в SQLite — короткий `BEGIN IMMEDIATE`), проверка `SUM(available_qty_micro) >= :q` и последовательное списание со слотов `0..15` либо детерминированный откат `ERR_INSUFFICIENT_STOCK` до обращения к нумератору.

4. **Регистры накопления (`AccumulationRegister` = Append-Only Movements + `Checkpoint + Delta`):**
   - Движения пишутся строго `INSERT-only` в `accum_<domain>_movement` с монотонным `seq`, знаком `movement_sign IN (1, -1)` и ссылкой на документ-регистратор `recorder_doc_id`.
   - Помесячные корзины итогов `accum_<domain>_month_bucket` хранят `opening`, `in_turnover`, `out_turnover`, `closing` и водяной знак `source_watermark`. Запрос остатка читает последний закрытый бакет + узкий хвост `seq > source_watermark` (Read-Your-Writes).

5. **Битемпоральные регистры сведений (`BitemporalInfoRegister`, `0003.sql` & `0004.sql`):**
   - Строятся с двумя ортогональными осями: полуинтервалом действия в бизнесе `[valid_from, valid_to)` (**без сентинелов `'9999-12-31'`**: открытая верхняя граница кодируется строго `valid_to IS NULL` — `OPUS-Z1-12`) и интервалом системного знания `[recorded_at, superseded_at)` со ссылкой `superseded_by_id` (`CHECK ((superseded_by_id IS NULL) = (superseded_at IS NULL))`) и композитным внешним ключом **`FOREIGN KEY (org_id, superseded_by_id) DEFERRABLE INITIALLY DEFERRED`** (канонический бездедлоковый порядок `supersede()`: `UPDATE` старой строки -> `INSERT` новой строки -> проверка отложенного FK при `COMMIT`).
   - На PostgreSQL 19 целостность активного среза защищена `EXCLUDE USING gist (org_id WITH =, entity_id WITH =, daterange(axioma.parse_iso_date(valid_from), axioma.parse_iso_date(valid_to), '[)') WITH &&) WHERE (superseded_by_id IS NULL)` (`0003.sql`), а на SQLite `STRICT` — частичным индексом и триггером `BEFORE INSERT` `(existing.valid_to IS NULL OR NEW.valid_from < existing.valid_to) AND (NEW.valid_to IS NULL OR existing.valid_from < NEW.valid_to)`.
   - Полноколоночный триггер `supersede_only` (`fn_enforce_temporal_supersede_only` через `to_jsonb(OLD) - 'superseded_by_id' - 'superseded_at'` в PG 19 и кодогенерируемое сравнение **всех** бизнес-колонок через `IS NOT` в SQLite — `OPUS-Z1-11`) физически запрещает переписывать историю при вытеснении ревизии.

6. **Регистры расчёта с идемпотентным вытеснением (`CalculationRegister`, `OPUS-Z4-14`, `configs/payroll`):**
   - Таблица `calc_accrual_entry` разделяет период регистрации `registration_period` (`YYYY-MM`), фактический период действия `[action_start, action_end]` и базовый период среднего заработка `[base_start, base_end]`, а пересечение активных вытесняющих начислений одного договора блокируется `EXCLUDE USING gist` в PG 19 / триггером в SQLite (исключая двойное сторнирование одних и тех же дней).
   - При проведении документа задним периодом действия по матрице вытеснения из `.atcp` прошлый месяц не мутируется: в открытом `registration_period` создаётся сторно-дельта со ссылкой `displaces_entry_id`.

```mermaid
flowchart LR
    DRAFT["BusinessDocument (doc_01J..., DRAFT, number = NULL)"] -->|"PatchDocumentLinesDiffCommand"| DRAFT
    DRAFT -->|"1. Validate & Evaluate WASM PostingDelta"| GUARD["2. Adaptive 16-Slot Balance Guard"]
    GUARD -->|"3. Late-Bound O(1) Sequence"| NUM["doc_number_sequence (PREFIX-YYYY-NNNNNN)"]
    NUM -->|"4. Atomic Append-Only Commit"| LEDGER["Universal Journal + Accumulation / Info / Calc Registers"]
    LEDGER -->|"Async / Read-Your-Writes"| PROJ["Month Buckets & BalanceProjection (source_watermark)"]
```

### Real-Code Verification / Constraints
- Все тенантные таблицы содержат `org_id TEXT COLLATE "C" NOT NULL` с префиксным ULID (`org_01J...`) и Paired `FORCE RLS`, а расширение системных сущностей конфигурациями `configs/{trade,marketplaces,payroll,construction,holding}` идёт строго через Zero-DDL `cst_record` / `cst_module_link` (`aifina-studio`) и чистые WASM-хуки `contracts/wit/aifina-docs.wit` (0 `ALTER TABLE` системных таблиц, 0 monkey-patching, 0 I/O в транзакции).

### Rejected Alternatives
- **Перезапись табличных частей `DELETE + INSERT` и физическое перепроведение со сдвигом границы последовательности (паттерн 1С 8.3/8.5):** отвергнуто из-за усиления WAL, потери аудиторского следа и ночных блокировок.
- **Хранение бегущей себестоимости в строках движений с фоновым пересчётом `Repost Item Valuation` (ERPNext):** отвергнуто из-за каскадных таймаутов и рассинхрона склада с Главной книгой.
- **Синхронный `UPDATE` единственной строки остатка на складе/счёте:** отвергнуто из-за сериализации параллельных касс и отгрузок.

### Affected Modules & Phases
- `crates/aifina-org`, `crates/aifina-parties`, `crates/aifina-docs`, `crates/aifina-stock`, `crates/aifina-studio`, `crates/aifina-store-pg`, `crates/aifina-store-sqlite`, `configs/{trade,payroll}`.
- Фазы: `P3` (`org`, `parties`, базовый `studio`), `P6` (`docs`), `P10` (`aifina-stock` + `configs/trade`), `P11` (`configs/payroll`).

---

## ADR-018: Мультикнижный Универсальный Журнал (RSBU + MGMT + MGMT_ELIM) и копеечный мост сверки P&L

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0)

### Context
Развилка `DF-04` и коллизии `C-01` / `C-09` ставят центральную задачу: как одновременно дать собственнику чистый 10-секундный управленческий P&L, Cash Flow и Баланс (включая операции вне периметра одного ООО, управленческую амортизацию без ликвидационной стоимости, начисления до прихода ЭДО и элиминацию внутригрупповых займов/выручки холдинга) и обеспечить 100% юридически безупречную Главную книгу РСБУ (Приказ Минфина № 94н) и Налоговый учёт по гл. 25 НК РФ (ПБУ 18/02) без двойного ввода первички и без необъяснимых расхождений между отчётами владельца и главбуха.

### Decision
1. **Единый Мультикнижный Универсальный Журнал (`Multi-Book Universal Journal` в `crates/aifina-ledger`, `#![forbid(unsafe_code)]`):**
   - Таблица шапок проводок `fin_journal_entry` (ID `jrn_01J...`) содержит измерение книги `book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')`, сквозной идентификатор пакета проведения `posting_group_id` и код моста сверки `recon_bridge_code`.
   - Каждая книга внутри `fin_journal_entry` является полноправной замкнутой книгой двойной записи (`Full Parallel Book`): инвариант баланса `SUM(debit) == SUM(credit)` проверяется независимо внутри каждой пары `(entry_id, book_code)`.
   - `RSBU` — регламентированный бухгалтерский учёт ЮЛ/ИП по Плану счетов № 94н (профиль поставляется из `packs/ru`); `MGMT` — управленческий учёт операционных единиц и собственника; `MGMT_ELIM` — выделенная книга консолидационных элиминаций внутригрупповых оборотов (ВГО) холдинга, не затрагивающая юридические балансы отдельных ООО.

2. **Физическая таблица `fin_journal_line` (+ `VIEW fin_posting_line`), парные корреспонденции `fin_journal_corr_pair`, `nu_amount_minor` и 9 кодов `tax_diff_code` (`0` колонок `pr_amount_minor` / `vr_amount_minor`):**
   - Канонической физической таблицей строк Главной книги во всех миграциях PostgreSQL 19 (`0002`) и SQLite `>= 3.54 STRICT` (`0004`) утверждается **`fin_journal_line`** (с `security_invoker` представлением `fin_posting_line` и композитным FK `(org_id, entry_id, book_code)` — `OPUS-Z2-13`). В физическом DDL **строго `0` колонок `pr_amount_minor` и `vr_amount_minor`**. Для детерминированной «Шахматки» (`rpt_rollup_corr_month`) и Раздела 3 Приказа Минфина № 62н на сложных многоногих проводках атомарно фиксируется WORM-артефакт явных корреспонденций **`fin_journal_corr_pair`** (`SUM(corr_pair) == debit_turnover` при запечатывании `fin_entry_seal` — `OPUS-Z8-17`).
   - На строках `fin_journal_line` хранятся знаковые целочисленные поля `amount_minor`, `base_amount_minor`, `nu_amount_minor` и `qty_micro` (`i64`, ограниченные диапазоном `±(10^15 - 1)` и `line_no BETWEEN 1 AND 9000` против переполнения промежуточного `SUM` в SQLite и `ABS(INT64_MIN)` — `OPUS-Z1-13`), выделенная колонка `open_item_id` (не раздувающая кардинальность `fin_dimension_set`), канал `pbu18_origin IN ('pnl_99', 'oci_83', 'equity_84')` и **9 канонических кодов `tax_diff_code`** (`0002.sql`, `OPUS-Z2-10/11`): `'PERM_ART270_NONDED'`, `'PERM_ART264_CAP_EXCESS'`, `'PERM_ART54_PRIOR_YEAR_RATE'`, `'PERM_ART251_EXEMPT'`, `'PERM_ART251_INCOME_EXEMPT_NEG'`, `'STRUCT_VAT_EXTRACTION'` (очистка брутто-выручки `90.01.1` от НДС `90.03`), `'TEMP_CARRYING_DIFF'`, `'TEMP_LOSS_283'`, `'RATE_CHANGE_REMEASURE'`.
   - Это позволяет нетавтологично доказать постоянные и структурные разницы до первичного документа без хранения ПР/ВР в каждой строке, тогда как временные разницы ПБУ 18/02 вычисляются строго балансовым методом (`ADR-024`).

3. **Математический копеечный мост сверки прибылей `MGMT <-> RSBU` (10 кодов `recon_bridge_code`, `OPUS-Z2-12`):**
   - Один `PostingPipeline` в `crates/aifina-ledger` в рамках одной транзакции записывает из первичного документа записи в `MGMT` и `RSBU` с общим `posting_group_id` и одним из **10 исчерпывающих кодов `recon_bridge_code`** (`0002.sql`):
     1. `IDENTICAL` — идентичное влияние на доналоговый P&L (`Delta_PnL == 0`).
     2. `VAT_EXTRACTION_BRIDGE` — техническая очистка брутто-выручки РСБУ от возмещаемого НДС (`Кт 90.01.1 - Дт 90.03 == Кт M.REV`, `Delta_PnL == 0`).
     3. `TIMING_ACCRUAL_DIFF` — временной сдвиг признания (`accrual` в `MGMT` до прихода ЭДО УПД).
     4. `VALUATION_POLICY_DIFF` — различие оценок учётной политики (ФСБУ 6/25/14, резервы, невозмещаемый НДС ст. 170).
     5. `SCOPE_MGMT_ONLY` — операция управленческого периметра вне юридического лица (`0` записей в `RSBU`).
     6. `TAX_NON_DEDUCTIBLE_PERM` — непринимаемый расход ст. 270 НК РФ (`Delta_PnL == 0` до налогов).
     7. `CURRENT_PROFIT_TAX` — начисление текущего налога на прибыль / УСН (`99.02.Т` / `99.01.2`).
     8. `TAX_TEMPORARY_DIFF` — движение отложенных налогов ОНА/ОНО (`09` / `77` <-> `99.02.О`) в `RSBU`.
     9. `INTERCOMPANY_ELIMINATION` — элиминация ВГО в книге `MGMT_ELIM`.
     10. **`PRIOR_PERIOD_RESTATEMENT_84`** — существенная ошибка прошлых лет после утверждения БФО (`84.02` в `RSBU` без влияния на текущий ОФР против экономического периода в `MGMT`).
   - **Инвариант `INV-FIN-03`:** при коммите `PostingPipeline` проверяет в `i128`, что если `PnlImpact(posting_group_id, 'MGMT') != PnlImpact(posting_group_id, 'RSBU')`, то `recon_bridge_code != 'IDENTICAL'` и `recon_bridge_code != 'VAT_EXTRACTION_BRIDGE'`; иначе транзакция отклоняется с кодом `ERR_RECON_BRIDGE_VIOLATION`. Отчёт `SemanticQuery` `fin.profit_reconciliation_bridge` (`crates/aifina-analytics`) раскладывает `PnL(MGMT) - PnL(RSBU)` до `0` неразъяснённых копеек с drill-down до первичного документа `doc_01J...`.

```mermaid
flowchart TB
    DOC["Первичный документ doc_document (УПД 5.03 / Выписка / Смена AiResto / Факт Billium)"]
    PIPE["aifina-ledger PostingPipeline (posting_group_id + INV-FIN-03 Check)"]
    B_RSBU["Книга RSBU (Счета 94н: base_amount_minor БУ + nu_amount_minor НУ)"]
    B_MGMT["Книга MGMT (Экономический P&L, CF и Упр. Баланс Владельца)"]
    B_ELIM["Книга MGMT_ELIM (Элиминация ВГО Холдинга)"]
    BRIDGE["SemanticQuery: fin.profit_reconciliation_bridge (10 кодов, расхождение = 0 коп.)"]

    DOC --> PIPE
    PIPE --> B_RSBU
    PIPE --> B_MGMT
    PIPE --> B_ELIM
    B_RSBU --> BRIDGE
    B_MGMT --> BRIDGE
    B_ELIM --> BRIDGE
```

### Real-Code Verification / Constraints
- Все DDL-инварианты `fin_journal_entry`, `fin_journal_line`, `fin_journal_corr_pair` и `fin_entry_seal` закреплены в [`specs/ddl/02-core-org-parties-pii-and-ledger-tables.md`](../specs/ddl/02-core-org-parties-pii-and-ledger-tables.md) и `0002_ledger_dual_balance_red_storno_and_worm_triggers.sql`.
- Метрика водопада сверки регистрируется в `MetricRegistry` (`crates/aifina-analytics`) с флагом `statutory_safe: true`.

### Rejected Alternatives
- **Раздельные несвязанные регистры оперативного УУ и отложенного проводкового РУ (1С:ERP 2.5):** отвергнуто из-за хронического расхождения УУ и БУ.
- **Колонки `СуммаПР` и `СуммаВР` в каждой строке проводки (затратный метод ПБУ 18/02):** отвергнуто — стандарт ПБУ 18/02 (№ 236н и № 121н) опирается на балансовый метод.
- **Дельта-книги (`Extension Ledger` SAP / `Adjustment-Only Book` NetSuite):** отвергнуто — запрещают проводки по открытым позициям `60`/`62` и самостоятельные планы счетов УУ.

### Affected Modules & Phases
- `crates/aifina-ledger`, `crates/aifina-analytics`, `configs/holding`.
- Фазы: `P3.3–P3.7` (`aifina-ledger`), `P7` (`aifina-analytics`), `P12.2` (`configs/holding`).

---

## ADR-019: План счетов РСБУ (94н + забаланс 001..011 через мост 000.OB) и Гибридные типизированные субконто

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0)

### Context
Развилка `DF-04` требует спроектировать модель Плана счетов (`fin_account` с ID `acc_01J...` + темпоральная `fin_account_version` в `crates/aifina-ledger`, без хардкода счетов РФ в ядре — шаблоны поставляются из `packs/ru/atcp/coa_profile.json`) так, чтобы:
1. Поддержать односторонние забалансовые записи (`001..011`) без ослабления ограничения `COUNT(fin_journal_line) >= 2` и без риска случайной корреспонденции балансового счёта с забалансовым (`Дт 001 Кт 60.01`).
2. Защитить развёрнутое сальдо расчётов в Бухгалтерском балансе (п. 12 ФСБУ 4/2023) от прямого постинга в синтетические счета-группы `60`, `62`, `76`.
3. Снять лимит 1С в 3 субконто и исключить полиморфный антипаттерн `ANYREF` (`_TYPE + _RTRef + _RRRef = 21 байт`), раздувающий 50 млн строк проводок с индексами до ~35.39 ГиБ.

### Decision
1. **Двойной партиционированный инвариант баланса `I1a (balance)` + `I1b (off_balance)` и технический мост `000.OB`:**
   - В `fin_account_version` вводятся атрибуты `account_class IN ('balance', 'off_balance')`, `account_kind IN ('active', 'passive', 'active_passive', 'off_balance', 'off_balance_bridge')` и `is_postable BOOLEAN`.
   - Забалансовые счета `001..011` (из `packs/ru` CoA-профиля) имеют `account_class = 'off_balance', account_kind = 'off_balance'`, а технический счёт `000.OB` — `account_class = 'off_balance', account_kind = 'off_balance_bridge'`.
   - Глобальный инвариант двойной записи в `i128` (`JournalBuilder::build()` в `aifina-ledger`) и в БД (**`DEFERRABLE INITIALLY DEFERRED`** триггер в PostgreSQL 19; в SQLite `>= 3.54` — таблица запечатывания **`fin_entry_seal`** с отложенным **`FOREIGN KEY ... DEFERRABLE INITIALLY DEFERRED`** по `DDL 00 T12`, поскольку в SQLite нет `DEFERRABLE` constraint-триггеров) расщепляется на два одновременных равенства внутри каждой проводки `E`:
     - **Инвариант `I1a`:** `SUM(base_amount_minor WHERE account_class = 'balance' AND side = 'debit') == SUM(base_amount_minor WHERE account_class = 'balance' AND side = 'credit')`
     - **Инвариант `I1b`:** `SUM(base_amount_minor WHERE account_class = 'off_balance' AND side = 'debit') == SUM(base_amount_minor WHERE account_class = 'off_balance' AND side = 'credit')`
   - Односторонняя забалансовая операция `post_single_off_balance` записывает сбалансированную пару `Дт 007 (+S) — Кт 000.OB (+S)`, а перемещение на забалансе — прямую пару `Дт 002.02 (+S) — Кт 002.01 (+S)`. Любая попытка скрестить балансовый и забалансовый счёт нарушает `I1a` и `I1b` и отвергается СУБД. В ОСВ и БФО строки с `account_kind = 'off_balance_bridge'` отфильтровываются.

2. **Запрет постинга в синтетические группы и контроль полярности счетов:**
   - Синтетические счета-группы (`60`, `62`, `76`, `90`, `91`, `99`, `01`, `10` и др. из `coa_profile.json`) помечаются `is_postable = false`. Триггер инвариантов отвергает любую проводку с `is_postable = false` (`SYNTHETIC_ACCOUNT_POSTING`).
   - Листовые субсчета расчётов имеют строгую полярность (`62.01`, `60.02`, `76.АВ`, `76.ВА` — `active`; `62.02`, `60.01` — `passive`) с флагом `disallow_negative_balance = true`. Сводное сальдо синтетических групп `60`, `62`, `76` в ОСВ и строках `1230` / `1520` БФО вычисляется строго развёрнуто по ключам `(party_id, contract_id)` с неттированием авансового НДС (`1520` уменьшается на Дт `76.АВ`, `1230` — на Кт `76.ВА` по ФСБУ 4/2023).

3. **Гибридная типизированная модель аналитических измерений субконто (`0 ANYREF`):**
   - На каждой строке `fin_journal_line` фиксируются **4 горячих строго типизированных слота** с прямыми внешними ключами:
     1. `party_id` (`pty_*`) -> `party_party(org_id, id)`;
     2. `contract_id` -> `cat_contract(org_id, id)`;
     3. `direction_id` -> `ref_direction(org_id, id)` (ЦФО / Подразделение / Точка / Проект);
     4. `article_id` -> `ref_article(org_id, id)` (Статья доходов/расходов / ДДС).
   - Эти 4 слота покрывают >95% запросов ОСВ по счетам `50/51/60/62/76/20/26/44/90/91`, сверку `Billium` / `FlexCRM` и управленческий P&L/CF без единого `JOIN`.
   - Все измерения `5..N` (номенклатура `stk_*`, склад, партия `cost_lot_id`, основное средство `ast_*`, кабинет селлера, объект стройки, открытая позиция `open_item_id`) упаковываются в иммутабельный дедуплицированный кортеж `fin_dimension_set` (`id`, `org_id`, `canonical_blake3_hex` — 64-символьный hex 32-байтного `BLAKE3` от канонического RFC 8785 JCS `dims_jcs`, дочерние элементы в `fin_dimension_set_entry`), на который строка ссылается одним полем **`dimension_set_id`**.
   - `DimensionRegistry` в `crates/aifina-ledger` валидирует битовую маску обязательных субконто `required_dim_mask` и флаг `turnovers_only` из `fin_account_version.subkonto_schema` до коммита. Объём 50 млн строк с индексами сокращается с ~35.39 ГиБ (`ANYREF`) до **~11.36 ГиБ** при 100% паритете PG 19 и SQLite.

### Real-Code Verification / Constraints
- `crates/aifina-ledger` универсален и не хардкодит коды счетов РФ; план счетов РСБУ 94н (`01..99`, `001..011`, `000.OB`) загружается из подписанного пакета `packs/ru/atcp/coa_profile.json`.

### Rejected Alternatives
- **Полиморфные ссылки `ANYREF` и вертикальные таблицы `_AccRgED` (1С):** отвергнуто из-за отсутствия FK, деградации индексов и 3-кратного перерасхода диска/RAM.
- **JSONB-словарь аналитик на строке проводки (Odoo):** отвергнуто — в SQLite нет `GIN`-индекса и невозможен контроль `FOREIGN KEY ON DELETE RESTRICT`.
- **Широкая разреженная таблица на 100+ колонок (SAP `ACDOCA`):** отвергнуто — требует `ALTER TABLE` центральной таблицы ГК при подключении расширений.
- **Односторонние проводки `COUNT(lines) == 1` для забаланса:** отвергнуто — ослабляет корневой инвариант двойной записи.

### Affected Modules & Phases
- `crates/aifina-ledger`, `crates/aifina-store-pg`, `crates/aifina-store-sqlite`, `packs/ru/atcp/coa_profile.json`.
- Фазы: `P3.3–P3.4` (`fin_account`, `fin_dimension_set`, `I1a`/`I1b` и `fin_entry_seal`), `P4` (CoA-профиль в `packs/ru`).

---

## ADR-020: Нативное Красное сторно (is_red_storno) и защита оборотов ОСВ от раздувания

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0)

### Context
В российском учёте (ПБУ 22/2010, ФСБУ 27/2021, Инструкция № 94н) отмена ошибочной реализации на `1 220 000,00 ₽` западным контр-сторно `Дт 90.01.1 Кт 62.01 (+1 220 000 ₽)` обнуляет сальдо, но оставляет фиктивные кредитовые и дебетовые обороты на счетах `90.01.1`, `90.03` и `62.01`, ломая Оборотную ведомость, Анализ счёта и контрольные соотношения выручки между ОФР, декларацией по налогу на прибыль и Разделом 3 декларации по НДС (`C-01`, `C-08`).

### Decision
1. **Поддержка двух режимов сторнирования (`red_negative` и `counter_entry`) и область `storno_scope` (`0002.sql`, `OPUS-Z1-04..06, Z1-18`):**
   - В `fin_journal_entry` вводятся `storno_mode IN ('red_negative', 'counter_entry')` (дефолт для `packs/ru` — `'red_negative'`) и **`storno_scope IN ('full', 'partial')`** (обязателен при `entry_kind = 'storno'`; при `storno_scope = 'full'` при запечатывании `fin_entry_seal` проверяется полнота `ERR_FULL_STORNO_INCOMPLETE`), а в `fin_journal_line` — `is_red_storno BOOLEAN` и `storno_of_line_id` (обычные строки проверяют попадание `occurred_on` в `[valid_from, valid_to)` версии счёта, тогда как сторно-строки вправе разворачивать архивную версию).
   - Знаковый `CHECK`-инвариант на `fin_journal_line` по **всем 4 мерам** `(amount_minor, base_amount_minor, nu_amount_minor, qty_micro)`:
     - при `is_red_storno = false`: все 4 поля `>= 0` и хотя бы одно `> 0`; если задан `storno_of_line_id` (**режим `counter_entry`**), триггер `I3` требует **противоположную сторону `NEW.side <> orig.side` строго на том же счёте `NEW.account_version_id = orig.account_version_id`** (`I3_COUNTER_ENTRY_SIDE_VIOLATION`);
     - при `is_red_storno = true`: сохраняются исходная сторона `side` и `account_version_id`, все 4 поля `<= 0` и хотя бы одно `< 0`.
   - **Тождество аналитики и чувствительности (`I3_STORNO_ANALYTIC_MUTATION`):** любое сторно обязано сохранять `currency`, `is_sensitive_entry`, `party_id`, `contract_id`, `direction_id`, `article_id` и `dimension_set_id` исходной строки `orig`, исключая переброску долгов между контрагентами и утечку тайны ФОТ вычитанием.

2. **Тождественное сохранение балансового инварианта `I1a`/`I1b` и чистых оборотов ОСВ:**
   - Поскольку и дебетовые, и кредитовые ноги сторнируемой проводки меняют знак на противоположный при сохранении принадлежности множествам `debit` и `credit`, равенство `SUM(debit.base_amount_minor) == SUM(credit.base_amount_minor)` выполняется тождественно (`-S == -S`) как при полном, так и при частичном красном сторно (например, уменьшение цены по УКД на `-18 300 000` коп.: `Дт 62.01 Кт 90.01.1 (-18 300 000)` и `Дт 90.03 Кт 19.09 (-3 300 000)` + вычет `Дт 68.02 Кт 19.09 (+3 300 000)`).
   - Обороты периода в `BalanceProjection` и ОСВ вычисляются прямой знаковой суммой по каждой стороне:
     - `Turnover_Dr = SUM(base_amount_minor WHERE side = 'debit')`
     - `Turnover_Cr = SUM(base_amount_minor WHERE side = 'credit')`
     - `Closing_Signed = Opening_Signed + Turnover_Dr - Turnover_Cr`
     Благодаря этому красное сторно вычитает ошибочную сумму из оборота исходной стороны, не засоряя противоположную.

3. **O(1) потолок сторнирования `fin_storno_ceiling` под ролью-гарантом `axioma_ledger_guard` (`OPUS-Z1-03, Z1-07/17`):**
   - Частичный уникальный индекс `fin_entry_full_storno_once_uq` на `(org_id, book_code, reversal_of_id) WHERE entry_kind = 'storno' AND storno_scope = 'full'` блокирует повторное полное сторнирование, не мешая сериям частичных сторно (`storno_scope = 'partial'`).
   - Вместо O(N) пересчёта `SUM` введена таблица кумулятивных счётчиков **`fin_storno_ceiling`** (`orig_line_id`, `cum_amount_minor`, `cum_base_minor`, `cum_nu_minor`, `cum_qty_micro`), обновляемая немедленно (`INSERT ... ON CONFLICT DO UPDATE`) внутри `SECURITY DEFINER` триггера `fn_enforce_red_storno_ceiling_i3` под ролью **`axioma_ledger_guard`** (и зеркальным `trg_sqlite_fin_journal_line_storno_ceiling_i3` в `0004.sql`). Строковая блокировка `fin_storno_ceiling` даёт `O(1)` сложность и 100% линеаризуемость в `READ COMMITTED` и `REPEATABLE READ` (`40001`), отвергая превышение любого из 4 измерений кодом `I3_STORNO_OVERFLOW` независимо от RLS-среза вызывающего актора.

### Real-Code Verification / Constraints
- Все знаковые инверсии в `crates/aifina-ledger` (`reverse_journal_entry`, метод `POST /api/v1/journal-entries/{jrn_id}/red-storno`) исполняются в `i64`/`i128` с проверкой переполнения (`checked_neg`) и без `float`.

### Rejected Alternatives
- **Только западное обратное сторно `debit <-> credit` с положительными суммами:** отвергнуто для РСБУ из-за раздувания оборотов `90`, `91`, `60`, `62` и ложных расхождений с декларациями ФНС.
- **Физическое удаление ошибочной проводки в открытом периоде:** отвергнуто как нарушение `INV-FIN-01` (100% Append-Only Ledger и 402-ФЗ).

### Affected Modules & Phases
- `crates/aifina-ledger`, `crates/aifina-store-pg`, `crates/aifina-store-sqlite`, `crates/aifina-docs` (проводки УКД).
- Фазы: `P3.5` (красное сторно и `fin_storno_ceiling`), `P6` (УКД).

---

## ADR-021: Клиринговый движок зачёта авансов SettlementAllocationEngine (60/62 и 76.АВ/76.ВА) без перепроведения

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0)

### Context
В 1С:Бухгалтерии 3.0 выбор субсчёта расчётов (`62.01` vs `62.02`, `60.01` vs `60.02`) и зачёт аванса жёстко зашиты внутрь момента проведения документа. Если 10 марта проведена предоплата `122 000 ₽` (`Дт 51 Кт 62.02` + авансовый СФ `Дт 76.АВ Кт 68.02 = 22 000 ₽`), а 15 марта проводится опоздавшая отгрузка от 5 марта на `122 000 ₽`, отгрузка падает на `Дт 62.01`, платёж остаётся на `Кт 62.02`, а НДС задваивается (`44 000 ₽`), принуждая к групповому перепроведению квартала (`DF-06`, `C-08`). Вторая проблема 1С — зависание 1–3 копеек на `76.АВ` при частичных отгрузках из-за повторного умножения каждого транша на `22/122` (или `20/120` на переходе `2025->2026`).

### Decision
1. **N-арная субкнига расчётов (`fin_open_item` + `fin_settlement_batch` + `fin_settlement_leg`, `0003.sql`, `OPUS-Z1-09, Z2-04/07/16`):**
   - В `crates/aifina-ledger` вводятся три таблицы (с read-only представлением совместимости `fin_settlement_allocation`):
     - `fin_open_item` — открытые позиции (`AR_INVOICE`, `AR_ADVANCE`, `AP_BILL`, `AP_ADVANCE`, `AR_CREDIT_MEMO`, `AP_DEBIT_MEMO`, `AR_OVERPAYMENT`, `AP_OVERPAYMENT`) с изоляцией агентских расчётов `agency_principal_party_id` (`76.09` никогда не зачитывается с собственными `60/62` — `ERR_AGENCY_OWN_NETTING_FORBIDDEN`), режимом `fx_settlement_mode` и **4-компонентным инвариантом полного закрытия**: `status <> 'OPEN' => open_amount_minor = 0 AND open_vat_minor = 0 AND open_bu_base_minor = 0 AND open_nu_base_minor = 0` (`0` зависших копеек БУ/НУ и НДС);
     - `fin_settlement_batch` (`batch_kind IN ('CLEARING', 'TRIPARTITE_NETTING', 'UKD_ADJUSTMENT', 'UNALLOCATION', 'WRITE_OFF')`) и `fin_settlement_leg` (`DEBIT_OBLIGATION` / `CREDIT_SETTLEMENT`), применяющие **только относительные знаковые дельты** `open_* + delta_*` внутри `SECURITY DEFINER` триггера `fn_apply_settlement_leg_delta` (`REVOKE UPDATE` суммовых колонок у `axioma_app`, исключая lost-update гонки).
   - **Обязательная разаллокация перед сторно (`ERR_STORNO_REQUIRES_UNALLOCATION`):** триггер `fn_guard_storno_allocated_open_item` запрещает сторнировать исходную проводку аванса или накладной, по которой уже есть зачтённые позиции (`open_amount_minor < orig_amount_minor`), пока в транзакции не проведён пакет `batch_kind = 'UNALLOCATION'`. При многосторонних зачётах (ст. 410 ГК РФ) замки `(org_id, party_id, contract_id)` захватываются строго в отсортированном `COLLATE "C"` порядке (`0` дедлоков).

2. **Три детерминированных append-only режима клиринга и маршрутизатор `ReclassDateRouter` (`OPUS-Z2-01/03/05`):**
   - **`direct_on_pay` (`d_inv <= d_pay`):** платёж сразу гасит открытый долг `Дт 51 Кт 62.01 (+M)` (`0` оборотов на `62.02` и `76.АВ`), а переплата открывает `AR_ADVANCE`.
   - **`clearing_entry` (`d_adv < d_inv`):** на `d_inv` формируется `settlement_clearing` (`Дт 62.02 Кт 62.01 = +M`) и вычет `Дт 68.02 Кт 76.АВ = +V` (КВО `22`, строка 5б).
   - **`retro_reclass` (`d_inv <= d_adv`):** маршрутизатор **`ReclassDateRouter`** выбирает `d_adv`, если период открыт по всем замкам (`fin_period_lock` и `tax_period_lock`), где публикует 4-ногую `settlement_reclass` (`Дт 51 (-M red) Кт 62.02 (-M red)` + `Дт 51 (+M) Кт 62.01 (+M)` + красное сторно `76.АВ`, а по валютным договорам — реализованную КР `fx_realized_entry_id`); если же исходный месяц/квартал уже закрыт (`HARD_CLOSED` / `FILED_LOCKED`), зачёт `Дт 62.02 Кт 62.01` проводится на `first_open_date` с корректировкой авансового СФ через `additional_sheet` без мутации закрытого периода.

3. **Четырёхкомпонентная телескопическая пропорция `(amt, bu, nu, vat)` (0 зависших копеек):**
   - При каждом частичном зачёте суммы `M` из `open_amount_minor` все четыре компоненты `(M, delta_bu_base_minor, delta_nu_base_minor, delta_vat_minor)` вычисляются телескопически от текущих открытых остатков в `i128`: при `M == open_amount_minor` списывается 100% остатков `(open_bu_base_minor, open_nu_base_minor, open_vat_minor)` без деления, а при `M < open_amount_minor` — через `div_rounded(open_x * M, open_amount_minor, RoundingMode::HalfUp)` (`crates/aifina-core`, явный `RoundingMode`!), обнуляя все четыре регистра до `0` копеек при закрытии позиции.

```mermaid
sequenceDiagram
    autonumber
    participant UI as "aifina-docs / Billium FinBridge"
    participant SAE as "SettlementAllocationEngine (aifina-ledger)"
    participant OI as "fin_open_item (Contract Lock)"
    participant GL as "Universal Journal (aifina-ledger)"

    UI->>SAE: "Post Shipment (economic_date = 05.03) after Advance (10.03)"
    SAE->>OI: "pg_advisory_xact_lock(org:party:contract)"
    SAE->>GL: "05.03 regular: Дт 62.01 Кт 90.01.1 (+M), Дт 90.03 Кт 68.02 (+V)"
    SAE->>OI: "Match open AR_ADVANCE(10.03): d_inv(05.03) <= d_adv(10.03) -> retro_reclass"
    SAE->>GL: "10.03 settlement_reclass (4 legs): Дт 51 Кт 62.02 (-M red) + Дт 51 Кт 62.01 (+M)"
    SAE->>GL: "10.03 storno 76.АВ: Дт 76.АВ Кт 68.02 (-V red_storno)"
    SAE->>OI: "Mark AR_INVOICE & AR_ADVANCE cleared (open_amount = 0, open_vat = 0)"
```

### Real-Code Verification / Constraints
- События `billium.accounting.fact.v1` (`cash_in`, `receivable`, `noncash_allocation`, `cash_out`) принимаются через `crates/aifina-bridges` и напрямую отображаются в `SettlementAllocationEngine` (`crates/aifina-ledger`) и графики РБП/ДБП `98.01`.

### Rejected Alternatives
- **Зашивание зачёта аванса в код проведения оплаты/отгрузки с групповым перепроведением (1С:БП 3.0):** отвергнуто из-за блокировок и задвоения НДС.
- **Фоновый отложенный клиринг раз в сутки (1С:ERP 2.5):** отвергнуто — в течение дня главбух и владелец видят неверные долги и прогноз НДС.
- **Повторное умножение каждого зачёта на `22/122`:** отвергнуто из-за накопления копеечной ошибки и сбоя на переходящих авансах `2025->2026` (`20/120`).

### Affected Modules & Phases
- `crates/aifina-ledger` (`SettlementAllocationEngine`, `fin_open_item`, `fin_settlement_batch`, `fin_settlement_leg`), `crates/aifina-docs`, `packs/ru` (`AdvanceVatCoordinator`), `crates/aifina-bridges`.
- Фазы: `P3.5`, `P4`, `P5`, `P9` (шов `Billium`).

---

## ADR-022: 5-мерный вектор дат, 4 статуса закрытия периода и матрица опоздавшей первички / УКД / ИСФ (ПБУ 22/2010 + ст. 54 НК РФ)

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0)

### Context
Первичные документы по ЭДО регулярно поступают с опозданием на недели и месяцы после хозяйственной операции (в том числе за прошлый год после утверждения годовой БФО). При этом правила признания даты в Бухгалтерском учёте (ФСБУ 27/2021, ПБУ 22/2010), Налоге на прибыль (ст. 54, ст. 272 НК РФ с учётом повышения ставки с `20%` в 2024 г. до `25%` в 2025–2030 гг.), НДС (п. 1.1 ст. 172, п. 10 ст. 154 НК РФ, Постановление № 1137) и Управленческом учёте расходятся (`DF-06`, `C-08`).

### Decision
1. **Пятимерный вектор дат на `fin_journal_entry` и `doc_document` (`BusinessDate` YYYY-MM-DD):**
   - `economic_date` (пп. «б» п. 8 ФСБУ 27/2021) — фактическая дата хозяйственной жизни; определяет период управленческого P&L (`MGMT`), хронологию `SettlementAllocationEngine` и базовую дату резолвинга правил `.atcp`.
   - `doc_signed_on` / `edo_received_on` (пп. «а» п. 8 ФСБУ 27/2021, п. 1.1 ст. 172 НК РФ) — дата составления / получения СФ в ЭДО (граница 25-го числа месяца, следующего за кварталом, для вычета входного НДС).
   - `occurred_on` + `posting_period` (`YYYY-MM`, ПБУ 22/2010) — учётная дата и период записи в Главной книге `RSBU`.
   - `tax_period_nu` (`YYYY-Q#` / `YYYY-Y`, ст. 54, 81, 272 НК РФ) — целевой период декларации по налогу на прибыль (либо маршрутизация в регистр уточнённых деклараций `fin_tax_amended_delta`).
   - `vat_period` (`YYYY-Q#`) + `vat_sheet_kind IN ('main', 'additional_sheet')` — целевой квартал и раздел Книги покупок/продаж.

2. **Двумерный замок периодов в СУБД (`fin_period_lock` + `tax_period_lock`, `0002.sql`, `v2/02`, `OPUS-Z1-08, Z2-02, Z3-07`):**
   - В `fin_journal_entry` жёстко проверяется `CHECK (posting_period = substr(occurred_on, 1, 7))`, а триггер `fn_enforce_entry_period_lock` (`axioma_ledger_guard`, `BEFORE INSERT` под `SELECT ... FOR SHARE`) исключает TOCTOU-гонки с закрытием периода, разделяя учётный замок книги и замок налоговых деклараций:
     - **`fin_period_lock (org_id, book_code, period_id)`:** 4 статуса `OPEN -> SOFT_CLOSED` (запись разрешена только для `month_close` / `year_reformation` или с `close_run_id`) `-> HARD_CLOSED` (переоткрытие требует `dual_control_reopen_token` и монотонный `lock_epoch + 1`) `-> BFO_APPROVED_SEALED` (необратимая печать после утверждения годовой БФО по ПБУ 22/2010 — `ERR_PERIOD_BFO_SEALED_IRREVERSIBLE`).
     - **`tax_period_lock (org_id, filing_unit_id, reporting_period)` (`crates/aifina-tax`):** `OPEN -> SOFT_CLOSED -> FILED_LOCKED -> AMENDED` с криптографическими `pack_sha256`, `rule_snapshot_hash`, `filing_hash_sha256`; триггер `trg_tax_ledger_block_locked` жёстко блокирует запись новых `main`-строк в период `FILED_LOCKED` (`TAX_PERIOD_LOCKED`), принудительно маршрутизируя исправления в Дополнительный лист `additional_sheet` / `AmendmentProposal` даже при временном переоткрытии месяца БУ.

```mermaid
stateDiagram-v2
    state "OPEN (Штатный операционный ввод)" as OPEN
    state "SOFT_CLOSED (Предварительное закрытие месяца)" as SOFT
    state "HARD_CLOSED (Декларация сдана / tax_period_lock FILED_LOCKED)" as HARD
    state "BFO_APPROVED_SEALED (Годовая БФО утверждена — вечная печать)" as SEALED

    [*] --> OPEN
    OPEN --> SOFT : "MonthCloseDAG Stage 10"
    SOFT --> SOFT : "Override (chief_accountant + reason) + Re-run DAG"
    SOFT --> HARD : "Сдача деклараций в ФНС"
    HARD --> SOFT : "ReopenRequest (до утверждения годовой БФО)"
    HARD --> SEALED : "Утверждение годовой БФО собственниками"
    SEALED --> [*]
```

3. **Детерминированная матрица маршрутизации опоздавшей первички, УКД, ИСФ и `Delta Costing`:**
   - **Опоздавшая первичка текущего года при `HARD_CLOSED` исходного месяца:** в `RSBU` проводится датой получения в открытом месяце (`Дт 20/26/44 Кт 60.01`, п. 5 ПБУ 22/2010), в НУ включается в нарастающий итог текущего года (при единой ставке `25%`), вычет НДС по ТРУ идёт в `main` лист текущего квартала (перенос в пределах 3 лет по п. 1.1 ст. 172 НК РФ; если СФ получен до 25-го числа после квартала и квартал НДС ещё открыт — вычет доступен в истекшем квартале).
   - **Опоздавшая первичка и ошибки прошлых лет после `BFO_APPROVED_SEALED` + барьер ст. 54 НК РФ (`20% -> 25%`):**
     - В `RSBU` отражается строго в текущем открытом периоде: несущественная величина — через `91.01` / `91.02` (п. 14 ПБУ 22/2010); существенная — через `84.01` / `84.02` с проставлением `retro_bfo_restatement_year` для автоматического ретроспективного пересчёта сравнительных граф текущей БФО без изменения старой БФО (п. 9–10 ПБУ 22/2010).
     - **Императивный барьер п. 1 ст. 54 НК РФ (в ред. 425-ФЗ с 01.01.2026):** уменьшение текущей налоговой базы по налогу на прибыль разрешено **только если** `(year_err прибылен) AND (year_curr прибылен) AND (tax_rate(year_curr) <= tax_rate(year_err))`. Поэтому забытый расход 2024 года (ставка `20%`) категорически запрещено включать в базу 2026–2027 гг. (ставка `25%`): в `RSBU` строка получает `nu_amount_minor = 0` и `tax_diff_code = 'PERM_ART54_PRIOR_YEAR_RATE'`, а налоговая дельта автоматически направляется в `fin_tax_amended_delta` для формирования уточнённой декларации за 2024 год по ставке `20%`.
   - **Жёсткое разграничение УКД/КСФ против ИСФ:**
     - **УКД / КСФ** (согласованное изменение цены/объёма) — новый факт хозяйственной жизни: всегда отражается в **текущем квартале** (`vat_sheet_kind = 'main'`, КВО `18` на уменьшение / КВО `01` на увеличение) **без уточнёнки НДС** и **без Доп. листов**, при этом ставка НДС резолвится по `tax_point_date = исходная дата отгрузки` (`20%` для отгрузок 2025 г., `22%` для отгрузок 2026+ г.).
     - **ИСФ / Исправленный УПД** (исправление ошибки) к закрытому кварталу — в БУ проводится в открытом периоде, а в НДС формирует иммутабельные записи `vat_sheet_kind = 'additional_sheet'` (аннулирование старого СФ со знаком минус + регистрация ИСФ со знаком плюс) в Дополнительном листе исходного квартала для подачи уточнённой декларации.
   - **Каскадный партионный `Delta Costing` по `inv_lot_lineage` (`crates/aifina-stock`, `OPUS-Z2-14, Z4-01`):** при приходе опоздавших ТЗР/пошлин `Delta_C` на партию `L` движок обходит DAG перемещений `inv_lot_lineage` до всех конечных корзин (`REMAINING` на `41`/`45`, `CONSUMED_COGS` по периодам продажи с учётом возвратов, `WRITE_OFF_94`), распределяет `Delta_C` единым вызовом `aifina-core::MoneyAllocation` (`allocate_lr`) и маршрутизирует долю уже закрытых прошлых лет через `LateDocumentRouter` (ПБУ 22 / ст. 54 НК РФ).

### Real-Code Verification / Constraints
- Замок `fin_period_lock` живёт в `crates/aifina-ledger`, а универсальный замок `tax_period_lock` с `pack_sha256` и `rule_snapshot_hash` — в `crates/aifina-tax` ([`specs/v2/02-universal-tax-engine-and-packs.md`](../specs/v2/02-universal-tax-engine-and-packs.md)).

### Rejected Alternatives
- **Вскрытие закрытых кварталов с мутацией прошлых проводок:** отвергнуто — разрушает сходимость ГК со сданными декларациями и утверждённой БФО.
- **Списание всех опоздавших расходов прошлых лет в текущую базу налога на прибыль 25% без проверки ставки года ошибки:** отвергнуто как прямое нарушение п. 1 ст. 54 НК РФ.

### Affected Modules & Phases
- `crates/aifina-ledger` (`LateDocumentRouter`, `fin_period_lock`, `fin_tax_amended_delta`), `crates/aifina-tax` (`tax_period_lock`, `tax_point_date`), `crates/aifina-stock` (`DeltaCostingEngine`), `packs/ru`.
- Фазы: `P3.6`, `P4`, `P6`, `P10`.

---

## ADR-023: Мультирежимная валютная переоценка FxRevaluation (ПБУ 3/2006 vs 363-ФЗ НУ vs УСН)

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0)

### Context
Коллизия `C-15` фиксирует фундаментальную асимметрию в РФ с 2022 по **31 декабря 2029 года** (продлено Федеральным законом от 30.11.2026 № 363-ФЗ) между бухгалтерским и налоговым учётом валютных требований и обязательств: в БУ (ПБУ 3/2006) и `MGMT` (IAS 21) они переоцениваются ежемесячно и на дату операции, в НУ на ОСНО (пп. 7.1 п. 4 ст. 271, пп. 6.1 п. 7 ст. 272 НК РФ) курсовая разница признаётся **только на дату частичного или полного погашения**, а на УСН переоценка валюты не производится вовсе (п. 5 ст. 346.17 НК РФ), но с 01.01.2026 отрицательный спред конвертации валюты признаётся расходом УСН 15% по открытому перечню (пп. 45 п. 1 ст. 346.16 НК РФ).

### Decision
1. **Целочисленная математика курсов в `i128` + `rate_nano` (`10^9`) и договоры в у.е. (`crates/aifina-ledger`):**
   - Таблица `ref_exchange_rate` хранит нормализованный за `unit_scale` (`1`, `10`, `100`, `1000`) курс ЦБ РФ `rate_nano` (`i64` в масштабе `10^9`). Для договоров в у.е. таблица `fin_contract_fx_rule` задаёт смещение (`ЦБ + p%`, `ЦБ на T-k дней`, валютный коридор `[min_rate_nano, max_rate_nano]` или фиксированный курс; при фиксированном рублёвом курсе `fx_reval_mode = 'none'`).
   - Перевод валютной суммы `A_minor` (экспонента `e_fx`, например `2` для центов USD/CNY) в копейки RUB (`e_func = 2`) выполняется строго в `i128` с явным `RoundingMode::HalfUp`:
     `B_minor = div_rounded(A_minor * rate_nano * 10^e_func, unit_scale * 10^(9 + e_fx), RoundingMode::HalfUp)`.
   - При полном погашении валютного долга до `0` единиц иностранной валюты целевая оценка `B_target = 0`, поэтому финальная переоценка списывает весь рублёвый остаток позиции без оставления «вечной копейки» на `60.21` / `62.21`.

2. **Пять режимов `fx_reval_mode` на `fin_account_version` (включая `contract_driven` для У.Е. по п. 4 ст. 153 НК РФ, `0002.sql`, `OPUS-Z2-06`):**
   - **`monetary_spot` (`50.21`, `52`, `57.21`):** переоценка на дату каждой операции и на конец месяца синхронно в `RSBU` и `НУ` (`base_amount_minor == nu_amount_minor`, `91.01` / `91.02`; на УСН `nu` / КУДиР = `0`).
   - **`monetary_deferred_nu` (`60.21/.31`, `62.21/.31`, `66.21..24`, `67.21..24`, `55.24`, `58`, `76.29/.39` — до `2029-12-31` по 363-ФЗ из `packs/ru` `.atcp`):**
     - На последнее число месяца переоценивается открытый остаток `F_open` только в `RSBU` (`amount_minor = 0`, `base_amount_minor = ABS(Delta_BU)`, **`nu_amount_minor = 0`**, `tax_diff_code = 'TEMP_CARRYING_DIFF'`), формируя ОНА/ОНО на `Stage 9`.
     - На дату погашения `F_pay` из `F_open` по курсу `R_pay`: в `RSBU` весь остаток дооценивается до `R_pay`, а в `НУ` погашается доля исторической базы `B_nu_settled = div_rounded(open_nu_base_minor * F_pay, F_open, RoundingMode::HalfUp)` и признаётся реализованная КР `Delta_NU_realized = B(F_pay, R_pay) - B_nu_settled` (при противоположных знаках БУ и НУ выпускаются две раздельные проводки).
   - **`contract_driven` (счета `60.01`, `62.01`, `76.*`, где сосуществуют рублёвые договоры и договоры в у.е. с оплатой в RUB — `OPUS-Z2-06`):** фактический режим берётся из `cat_contract.fx_clause_mode` / `fin_open_item.fx_settlement_mode = 'UE_CONTRACT_RATE'`. Для договоров в у.е. рублёвый долг переоценивается в БУ по ПБУ 3/2006 (с признанием суммовой/курсовой разницы в НУ на дату оплаты), но **налоговая база и исчисленный НДС продавца на дату отгрузки строго не пересчитываются согласно п. 4 ст. 153 НК РФ** (возникающая при постоплате разница относится на `91.01`/`91.02` без корректировки счёта `68.02`).
   - **`net_foreign_investment` (п. 19 и п. 14 ПБУ 3/2006, `75.01`):** курсовые разницы относятся на добавочный капитал счёта **`83`** (`pbu18_origin = 'oci_83'`).
   - **`non_monetary_historical` (авансы `60.22/.32`, `62.22/.32`, `71.21 Дт`, `10/41`, `01/08`, `97/98`):** **исключены из переоценки**; авансы для формулы `B_ship = SUM(B_adv_i) + B(F_ship - SUM(F_adv_i), R_ship)` отбираются строго по хронологии `adv.economic_date < inv.economic_date` (`OPUS-Z2-05`).

3. **Конверсионный спред на УСН 15% с 2026 года:**
   - При покупке или продаже валюты отклонение фактического курса банка от официального курса ЦБ РФ на дату конвертации классифицируется отдельно от переоценки (`expense_kind = 'FX_SPREAD'`): положительный спред всегда включается в доходы УСН, а отрицательный спред при покупке/продаже валюты с `2026-01-01` признаётся в расходах Графы 5 КУДиР на УСН «Доходы минус расходы» на основании открытого перечня пп. 45 п. 1 ст. 346.16 и пп. 6 п. 1 ст. 265 НК РФ (правило поставляется в `packs/ru` `.atcp`).

### Real-Code Verification / Constraints
- `FxRevaluation` и аудиторский журнал `fin_fx_revaluation` реализуются в `crates/aifina-ledger` (`#![forbid(unsafe_code)]`, 0 `f32`/`f64`), а дата действия 363-ФЗ (`2029-12-31`) читается из `packs/ru` `.atcp` (0 хардкода дат законов в Rust-ядре).

### Rejected Alternatives
- **Переоценка авансов `60.22` / `62.22` или изменение базы НДС по договорам в у.е. при постоплате:** отвергнуто как прямое нарушение ПБУ 3/2006 и п. 4 ст. 153 НК РФ.
- **Хардкод года `2029` в коде ядра:** отвергнуто — нарушает закон `Rules-as-Data` и CI-бан страновых литералов.

### Affected Modules & Phases
- `crates/aifina-ledger` (`FxRevaluation`, `fin_fx_revaluation`), `crates/aifina-treasury` (загрузчик курсов ЦБ РФ), `packs/ru` (КУДиР `FX_SPREAD` и параметр 363-ФЗ).
- Фазы: `P3.6`, `P4`, `P5`.

---

## ADR-024: Идемпотентный граф закрытия месяца/года MonthCloseDAG и 3-канальный балансовый метод ПБУ 18/02 (Приказ Минфина № 121н)

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0)

### Context
Закрытие месяца в классических учётных системах хрупко: повторный запуск регламентных операций либо дублирует проводки, либо физически удаляет предыдущие движения, а распределение косвенных расходов оставляет копеечные хвосты на счетах `25`/`26`. Одновременно с **29 сентября 2026 года** вступил в силу **Приказ Минфина России от 20.08.2026 № 121н** (Информационное сообщение Минфина № ИС-учет-70 от 23.09.2026), который обязал начислять, погашать и пересчитывать при смене ставки ОНА (`09`) и ОНО (`77`) по трём разным каналам финансового результата и капитала (`99`, `83`, `84`), а с **01.01.2027** вступает в силу **ФСБУ 10/2026 «Расходы»** (Приказ Минфина № 53н), запрещающий капитализировать управленческие расходы счёта `26` в себестоимость продукции (`C-09`, `C-15`).

### Decision
1. **Идемпотентный конвейер `MonthCloseDAG` (`Stage 0..11`), примитив кумулятивных целей `CumulativeTargetPoster` и `red_negative` перевыпуск:**
   - Каждый прогон регистрируется в `fin_period_close_run` с детерминированным `input_fingerprint` и закреплённым на старте прогона `license_admission_epoch` (`OPUS-Z7-15`, прогон никогда не обрывается на полпути при истечении подписки). Все расчётные этапы закрытия (`90.09/91.09 -> 99`, резервы `96`/`63`, отложенные налоги `09`/`77`) публикуют проводки через чистый Rust-примитив **`CumulativeTargetPoster<K>`** (`crates/aifina-core` / `crates/aifina-ledger`), проводящий строго `target - current_balance` и исключающий ошибки класса «дельта от дельты».
   - При совпадении `input_fingerprint` граф завершается за `O(1)`; при изменении первички в одной атомарной транзакции выпускается пакетное **Красное сторно (`is_red_storno = true`)** проводок предыдущего `close_run_id_prev` и публикуется чистый расчёт `close_run_id_new` (`0 UPDATE / 0 DELETE`).

2. **Топология графа `MonthCloseDAG` и распределение копеек методом Хамильтона (`crates/aifina-core::MoneyAllocation`):**
   - Пропорциональное распределение косвенных затрат (`25`, `26`, `44.01` ТЗР, графиков `97` и `98.01`) суммы `S` по весам `w_i` (`W = SUM(w_i) > 0`) выполняется строго целочисленным **алгоритмом наибольших остатков Хамильтона** в `i128`:
     `q_i = (S * w_i) / W`, `r_i = (S * w_i) % W`, `k = S - SUM(q_i)`; элементы сортируются по детерминированному ключу `(-r_i, -w_i, analytic_id ASC)` и первые `k` элементов получают `+1` копейку, гарантируя `SUM(alloc_i) == S` и закрытие счетов `25`, `26` строго в `0` копеек (при нулевой выручке месяца применяется резервная иерархия баз: `Выручка -> Прямая оплата труда -> Сумма прямых затрат -> Прямое списание в 90.02.1`).
   - Узлы графа:
     - `Stage 0 (PRECHECK_AUDIT)`: проверка отсутствия красных остатков, заполненности обязательных субконто, инварианта `min(Dr 62.01, Cr 62.02) == 0`, зависших переводов `57.01` старше 3 раб. дней (отделяя легитимный эквайринг `57.03` T+1..T+3) и сходимости `76.АВ` с `62.02`.
     - `Stage 1A..1D` (параллельные ветви): `1A` Амортизация ОС/НМА/ППА (`02.01`, `02.03`, `05`) и проценты аренды (`91.02 <-> 76.07.5`); `1B` РБП (`97.21`) и ДБП/подписки `Billium` (`98.01 -> 90.01.1` по календарным дням); `1C` Оценочные обязательства отпусков (`96.01`); `1D` Доведение скользящей средней себестоимости МПЗ/товаров до взвешенной средней месяца (`10`, `41`, `43`).
     - `Stage 2 (FX_REVALUATION)`: переоценка валюты по `ADR-023`.
     - `Stage 3 (DOUBTFUL_DEBT_63)`: резерв сомнительных долгов в БУ vs ст. 266 НК РФ в НУ (за минусом встречной кредиторки, `<= 10%` выручки).
     - `Stage 4 (NORMATIVE_CAPS_NU & VAT_170_PROPORTION)`: нормирование нарастающим итогом с 1 января в НУ (представительские `<= 4%` ФОТ п. 2 ст. 264 НК РФ, рекламные призы `<= 1%` выручки п. 4 ст. 264 НК РФ), а в последнем месяце квартала — расчёт пропорции раздельного учёта входного НДС по **п. 4 ст. 170 НК РФ** (`packs/ru.wasm` batch procedure) с фиксацией снапшота **`tax_vat_170_proportion_snap`** (`OPUS-Z2-15`: проверка **5%-барьера**; при пробое `5%` общехозяйственный входной НДС `19.04_ОБЩ` распределяется через `MoneyAllocation` между вычетом `Дт 68.02` и включением невычитаемой доли в затраты `Дт 20/26/44/91.02` синхронно в БУ и НУ **до** закрытия счетов `25/26/44`).
     - `Stage 5 (CLOSE_PRODUCTION)`: аллокация Хамильтона `29 -> 23 -> 25 -> 20`; закрытие счёта `26` (с `2027-01-01` по ФСБУ 10/2026 — императивно в `Дт 90.08.1 Кт 26` без капитализации в НЗП/готовую продукцию).
     - `Stage 6 (CLOSE_SELLING_44)`: закрытие `44 -> 90.07.1` с оставлением доли ТЗР на остаток товаров счёта `41` (ст. 320 НК РФ).
     - `Stage 7 (CLOSE_90_91_MONTHLY)`: ежемесячный перенос финансового результата `90.09 -> 99.01.1` и `91.09 -> 99.01.1` (сводное сальдо `90` и `91` всегда `== 0`, внутренние субсчета `90.01..90.08` копят обороты до 31 декабря).
     - `Stage 8 (CURRENT_TAX_OSNO_USN_ENS)`: текущий налог на прибыль `25%` (`8%` ФБ + `17%` РБ; ИТ `5%` + `0%`) `Дт 99.02.Т Кт 68.04.1` или УСН `Дт 99.01.2 Кт 68.12` и перенос на ЕНС (`68.90`) по срокам уплаты (через `aifina-tax` + `packs/ru.wasm`).
     - `Stage 9 (DEFERRED_TAX_PBU18)`: балансовый расчёт ОНА (`09`) и ОНО (`77`) через `packs/ru.wasm` и проверка контрольного тождества ПБУ 18/02.
     - `Stage 10 (SNAPSHOT_AND_SOFT_CLOSE)`: материализация снапшота балансов и перевод периода в `SOFT_CLOSED`.
     - `Stage 11 (YEAR_REFORMATION — только 31 декабря)`: закрытие внутренних субсчетов `90.* -> 90.09`, `91.* -> 91.09`, `99.* -> 99.09` в `0` и перенос чистой прибыли/убытка года `99.09 -> 84.01 / 84.02`.

```mermaid
flowchart LR
    S0["Stage 0: Precheck Audit"] --> S1["Stages 1A..1D: Depr, 97/98, 96, Avg Cost"]
    S1 --> S2["Stage 2: FX Revaluation"]
    S2 --> S34["Stages 3..4: Debt 63 & NU Caps (4% / 1%)"]
    S34 --> S56["Stages 5..6: Close 29/23/25/26/20 & 44 (Hamilton)"]
    S56 --> S7["Stage 7: Close 90.09 / 91.09 -> 99.01.1"]
    S7 --> S8["Stage 8: Current Tax 25% / USN -> 68.90"]
    S8 --> S9["Stage 9: 3-Channel Balance PBU 18/02 (Order 121n)"]
    S9 --> S10["Stage 10: Snapshot & SOFT_CLOSED"]
    S10 -.->|"31 December"| S11["Stage 11: Year Reformation -> 84"]
```

3. **Знаковая формула `balance_nature`, округление «Агрегат первым -> `MoneyAllocation` вниз» и 3 канала ПБУ 18/02 (Приказ Минфина № 121н, `OPUS-Z2-08..10`):**
   - **Исправление знака временных разниц обязательств и контрактивов (`OPUS-Z2-08`):** в `tax_deferred_item_snap` каждый объект несёт природу балансовой статьи `balance_nature IN ('ASSET', 'LIABILITY', 'CONTRA_ASSET')` (аренда ФСБУ 25 отражается раздельно брутто как актив `LEASE_ROU` и обязательство `LEASE_LIABILITY`, сальдируясь только в представлении баланса):
     - для `'ASSET'`: `closing_td_minor = carrying_bu_minor - carrying_nu_minor`;
     - для **`'LIABILITY' | 'CONTRA_ASSET'`**: **`closing_td_minor = carrying_nu_minor - carrying_bu_minor`**.
     Тем самым оценочное обязательство отпусков `96.01` (`carrying_bu > 0, carrying_nu = 0`) и обязательство по аренде `76.07` дают `closing_td_minor < 0` -> вычитаемую временную разницу и **ОНА на счёте `09`** (а не ошибочное ОНО на `77`!), тогда как `closing_td_minor > 0` даёт НВР и **ОНО на счёте `77`**.
   - **Схема «Агрегат первым -> `MoneyAllocation` вниз» и ФБ 8% + РБ 17% (`OPUS-Z2-09`):** по каждой группе `(pbu18_origin, tax_rate_bps, знак TD)` точная рациональная сумма `SUM(TD_i * rate_num / rate_den)` округляется **один раз на уровне агрегата**, после чего распределяется по объектам `tax_deferred_item_snap.deferred_tax_minor` методом наибольших остатков `MoneyAllocation` (`SUM(items) === Target_Aggregate` с `0` коп. расхождения даже на тысячах объектов ОС), а разбивка текущего налога между федеральным (`8%`) и региональным (`17%`) бюджетами вычисляется распределением общего `round(base * 25/100)` по весам `(8, 17)`.
   - Дельта периода через `CumulativeTargetPoster` маршрутизируется по Приказу Минфина № 121н в 3 канала `pbu18_origin` (в универсальном `aifina-tax` — записи `BOOK_TAX_DIFF_TEMP`/`BOOK_TAX_DIFF_PERM` с каналом `PNL/OCI/EQUITY` из `packs/ru.wasm`):
     1. **`pnl_99`**: `09 <-> 99.02.О` и `99.02.О <-> 77` (стр. `2412` ОФР; включает `RATE_CHANGE_REMEASURE` и лимит 50% переноса убытков ст. 283 `TEMP_LOSS_283`).
     2. **`oci_83`**: `09 <-> 83.09` и `83.09 <-> 77` (стр. `2530` ОФР — дооценка ОС/НМА на счёте `83` и чистая зарубежная инвестиция п. 19 ПБУ 3).
     3. **`equity_84`**: `09 <-> 84.01/.02` и `84.01/.02 <-> 77` (ретро-пересчёт УП / ФСБУ 10/2026 и существенных ошибок п. 9 ПБУ 22/2010 вне ОФР).
   - **Полное контрольное тождество `Stage 9` с границей невязки `<= ceil(k / 2)` (`OPUS-Z2-09/10`):**
     `ABS(div_rounded((EBT_BU + Perm_Diff_Signed) * rate_num, rate_den, RoundingMode::HalfUp) - (Current_Tax_68_04 + Delta_ONO_pnl99 - Delta_ONA_pnl99 - RateChange_Remeasure - PriorPeriod_Tax_Art54)) <= ceil(k / 2)`
     где `Perm_Diff_Signed` собирается со знаком по всем кодам `'PERM_ART270_NONDED'`, `'PERM_ART264_CAP_EXCESS'`, `'PERM_ART251_EXEMPT'` и `'PERM_ART251_INCOME_EXEMPT_NEG'`, а `k` — число независимо округлённых агрегатных слагаемых тождества (`ceil(k / 2) <= 3` копейки, фиксируемые в `pbu18_identity_residual_minor`).

### Real-Code Verification / Constraints
- Golden-векторы `MoneyAllocation` и `CumulativeTargetPoster` переносятся в Rust CI (`crates/aifina-core`) в `P1.7`; расчёт ПБУ 18/02 № 121н изолирован в `packs/ru.wasm` (batch prefetch) и подключается к `MonthCloseDAG` (`crates/aifina-ledger`) через `crates/aifina-tax`.

### Rejected Alternatives
- **Перезапись или удаление старых регламентных проводок при перезапуске закрытия месяца:** отвергнуто — нарушает `Append-Only` триггеры ГК.
- **Отнесение всех разниц пересчёта ОНА/ОНО только на счёт `99`:** отвергнуто как прямое нарушение Приказа Минфина № 121н.
- **Искусственный технический счёт `01.К` для выравнивания ПБУ 18/02 по лизингу (1С:БП 3.0):** отвергнуто — раздельный учёт брутто-актива `LEASE_ROU` (`ASSET`) и обязательства `LEASE_LIABILITY` (`LIABILITY`) даёт точные ОНО `77` и ОНА `09` без фиктивных счетов.

### Affected Modules & Phases
- `crates/aifina-core` (`MoneyAllocation`, `CumulativeTargetPoster`), `crates/aifina-ledger` (`MonthCloseDAG`, `fin_period_close_run`), `crates/aifina-assets`, `crates/aifina-tax`, `packs/ru` (`packs/ru.wasm` ПБУ 18/02 № 121н и ст. 170 5%).
- Фазы: `P1.7` (golden-векторы `MoneyAllocation`/`CumulativeTargetPoster`), `P3.7` (`MonthCloseDAG`), `P4` (`packs/ru.wasm`), `P6`, `P8` (AI Month-Close Co-Pilot).
