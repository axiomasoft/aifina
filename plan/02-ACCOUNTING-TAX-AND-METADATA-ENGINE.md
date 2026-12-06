# 02. Учётное, метаданное и универсальное налоговое ядро AiFina 2.0

> **Статус:** `Finalized Architecture (AiFina 2.0 Synchronized — Locked in ADR-017..ADR-032 + specs/v2/02)` — сводит замороженную математическую и физическую модель данных учёта (`crates/aifina-org`, `aifina-parties`, `aifina-ledger`, `aifina-stock`, `aifina-assets`), универсального 10-табличного налогового движка (`crates/aifina-tax` с `0%` страновых токенов), российского пакета **`packs/ru`** (налоги РФ 2026–2029 гг., ФСБУ, `.atcp` v2, `packs/ru.wasm`, `packs/ru/connector`) и эталонного пакета **`packs/ae`**.
> **Нормативные источники:** [`00-ARCHITECTURE-OVERRIDE.md`](00-ARCHITECTURE-OVERRIDE.md), [`specs/v2/02-universal-tax-engine-and-packs.md`](specs/v2/02-universal-tax-engine-and-packs.md), [`specs/ddl/00-conventions-types-triggers-and-rls-templates.md`](specs/ddl/00-conventions-types-triggers-and-rls-templates.md), кластеры [`decisions/03-metadata-ledger-and-zero-reposting.md`](decisions/03-metadata-ledger-and-zero-reposting.md) (`ADR-017..ADR-024`) и [`decisions/04-tax-fsbu-regcloud-and-ens.md`](decisions/04-tax-fsbu-regcloud-and-ens.md) (`ADR-025..ADR-032`).

---

## 1. Переизобретение 6 платформенных примитивов 1С без родовых травм (`ADR-017`, `ADR-019`)

Главная сила «1С:Предприятие 8.3/8.5» — в 6 универсальных прикладных примитивах, а её главная боль — в физическом хранении конца 1990-х (`ANYREF`, `DELETE + INSERT` табличных частей, синхронный `UPDATE _AccumRgT` и ночное перепроведение). В **AiFina 2.0** все 6 примитивов реализованы на **Unified Rust Core** (`crates/aifina-rs`, `#![forbid(unsafe_code)]` в домене, `PrefixedUlid`, `Money` `i64` minor units) поверх **PostgreSQL 19** (`sqlx 0.9` + Paired `FORCE RLS`) и **SQLite 3.54+** (`rusqlite` + `sqlite3mc 2.7.1`, `STRICT`, `WAL`) с побайтовым бизнес-паритетом (`DDL 00 T01..T14`):

| Примитив платформы | Родовая травма 1С 8.3 / 8.5 | Замороженный канон AiFina 2.0 (`ADR-017`, `ADR-019`) | Целевой Rust-крейт (`crates/aifina-*`) |
|---|---|---|---|
| **1. Справочники (`Catalogs`)** | Перетирание реквизитов в истории; жёсткие колонки ИНН/КПП; `GUID` ломается между базами | Статическая идентичность (`org_01J...` в `core_organization`, `pty_01J...` в `party_party`, иерархия `hierarchy_path`) + **SCD2-версии** юридических реквизитов и налогового режима на `[valid_from, valid_to)` + реестр идентификаторов **ISO 6523** (`party_identifier`: `ru.inn`, `ru.kpp`, `1c.guid`, `edo.participant_id`, `ae.trn`); физическое удаление запрещено (`ON DELETE RESTRICT`) | `aifina-org`, **`aifina-parties`** *(выделен в Уровень 2 DAG)* |
| **2. Документы и Проведение (`BusinessDocument`)** | Полная перезапись `_Document_VT` через `DELETE + INSERT`; дыры или дедлоки на раннем автонумераторе; возврат проведённых в черновик | Дифф-патчинг строк черновика (`PatchDocumentLinesDiffCommand`); иммутабельная ревизия `posted_revision` после `POSTED`; **`Late-Bound Gapless Numerator`** (`number IS NULL` в `DRAFT`, O(1) инкремент `doc_number_sequence` непосредственно перед `COMMIT` после всех проверок); расширение через чистые композируемые `PostingDelta` (Rust-модули / WASM `aifina:docs@1.0.0`, 0 monkey-patching) | `aifina-docs`, `aifina-ports` (`CommandBus`) |
| **3. План счетов и Субконто (`ChartOfAccounts`)** | Потолок 3 субконто; триплет `ANYREF` (`_TYPE + _RTRef + _RRRef` = ~35.39 ГиБ на 50 млн строк); отсутствие защиты баланса в СУБД | Шаблон РСБУ 94н (`01..99` + забаланс `001..011` через технический мост **`000.OB`**) загружается из `coa_profile` пакета `.atcp`; запрет постинга в синтетические группы `60/62/76` (`is_postable = false`); **4 горячих типизированных слота** (`party_id`, `contract_id`, `direction_id`, `article_id`) + `BLAKE3`-дедуплицированный кортеж **`fin_dimension_set`** для аналитик `5..N` (`0 ANYREF`, ~11.36 ГиБ на 50 млн строк) | `aifina-ledger` (`fin_account`, `fin_account_version`) |
| **4. Регистры накопления (`AccumulationRegister`)** | Синхронный `UPDATE _AccumRgT` внутри транзакции проведения; отключение `_Splitter` при контроле остатков -> очередь блокировок | Строго `INSERT-only` журнал движений + материализованные помесячные корзины `Checkpoint + Delta` (`source_watermark`); для синхронного контроля неотрицательных остатков склада и кассы (`50`) — бездедлоковый **`Adaptive 16-Slot Striped Balance Guard`** (`inv_availability_slot`, `K = 16`, лексикографическая сортировка ключей) | `aifina-ledger`, **`aifina-stock`** *(выделен в Уровень 3 DAG)*, `aifina-analytics` |
| **5. Периодические регистры сведений (`BitemporalInfoRegister`)** | Одна дата `_Period`, блокировки `_InfoRgSL`, невозможность воспроизвести знания на дату прошлой декларации | Нативная **битемпоральность**: полуоткрытый интервал `[valid_from, valid_to)` (`NULL` = открытый верх без магической даты `9999-12-31`, `EXCLUDE USING gist` в PG 19 и триггер непересечения в SQLite) × ось знания `[recorded_at, superseded_at)` с парным `superseded_by_id`, составным отложенным FK `(org_id, superseded_by_id)` и триггером `supersede_only` (`IS NOT` на все бизнес-колонки) | `aifina-core`, `aifina-store-pg`, `aifina-store-sqlite` |
| **6. Регистры расчёта (`CalculationRegister`)** | Хрупкий перерасчёт `ПланаВидовРасчёта` при вводе больничных/отпусков за прошлые месяцы | Иммутабельная таблица `calc_accrual_entry` (`registration_period` vs `[action_start, action_end]` vs `[base_start, base_end]`), декларативная матрица вытеснения в `.atcp` и выпуск сторно-дельт (`displaces_entry_id`) в текущем открытом периоде | `configs/payroll`, `aifina-tax` (`.atcp` v2) |

---

## 2. Мультикнижный Универсальный Журнал, Красное сторно и Zero-Reposting (`ADR-018..ADR-024`)

Архитектура разрешает развилки `DF-04`, `DF-06` и коллизии `C-01`, `C-08`, `C-09`, `C-15` единым `Append-Only` ядром Главной книги (`crates/aifina-ledger`) без каскадного перепроведения:

```mermaid
flowchart LR
    DOC["Первичный документ / Факт (5-мерный вектор дат ФСБУ 27 + НК РФ)"]
    PIPE["PostingPipeline + SettlementAllocationEngine (Contract Advisory Lock)"]

    subgraph Subledgers["Операционные и налоговые субкниги (Append-Only)"]
        SL_OI["Открытые позиции (fin_open_item + fin_settlement_batch / fin_settlement_leg)"]
        SL_INV["Запасы aifina-stock и слоты K=16 (inv_availability_slot + Delta Costing)"]
        SL_TAX["Универсальный aifina-tax (tax_ledger_entry + tax_entry_tag) + packs/ru.wasm (НДС 1137 · 76.АВ · КУДиР · ЕНС 68.90)"]
    end

    subgraph UJ["Multi-Book Universal Journal (fin_journal_entry + fin_journal_line + fin_journal_corr_pair)"]
        B_RSBU["book_code = RSBU (Счета 94н + 000.OB · base_amount_minor БУ + nu_amount_minor НУ)"]
        B_MGMT["book_code = MGMT (Чистый P&L, CF и Упр. Баланс Владельца)"]
        B_ELIM["book_code = MGMT_ELIM (Консолидационные элиминации ВГО Холдинга)"]
    end

    BRIDGE["Мост сверки P&L и Капитала (posting_group_id + 10 кодов recon_bridge_code -> 0 коп. разрыва)"]

    DOC --> PIPE
    PIPE --> SL_OI & SL_INV & SL_TAX
    PIPE --> B_RSBU & B_MGMT & B_ELIM
    B_RSBU & B_MGMT & B_ELIM --> BRIDGE
```

### Замороженные инварианты и точные формулы финансового ядра:

1. **Мультикнижность `book_code`, `nu_amount_minor`, `fin_journal_corr_pair` и копеечный мост P&L/Капитала (`ADR-018`):**
   - Каждая шапка `fin_journal_entry` (`jrn_01J...`) несёт `book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')`, сквозной `posting_group_id` и один из **10 исчерпывающих кодов** `recon_bridge_code` (`IDENTICAL`, `VAT_EXTRACTION_BRIDGE`, `TIMING_ACCRUAL_DIFF`, `VALUATION_POLICY_DIFF`, `SCOPE_MGMT_ONLY`, `TAX_NON_DEDUCTIBLE_PERM`, `CURRENT_PROFIT_TAX`, `TAX_TEMPORARY_DIFF`, `INTERCOMPANY_ELIMINATION`, **`PRIOR_PERIOD_RESTATEMENT_84`** для ретро-исправлений существенных ошибок через счёт `84` по п. 9 ПБУ 22/2010). Корреспонденции счетов явно фиксируются в **`fin_journal_corr_pair`** (для точной Шахматки без эвристического расщепления сложных проводок).
   - На строках `fin_journal_line` книги `RSBU` хранятся `base_amount_minor` (`i64`, БУ), **`nu_amount_minor`** (`i64`, НУ гл. 25 НК РФ) и 9-кодовый классификатор `tax_diff_code` (включая `'NON_TAXABLE_INCOME_251'`, `'ART_270_NON_DEDUCTIBLE'`, `'VAT_NON_RECOVERABLE_170'`, `'DEFERRED_FX_271_272'`, `'RESERVE_VALUATION_DIFF'`) **без колонок ПР/ВР** (`0` `pr_amount_minor` / `vr_amount_minor`). Инвариант `INV-FIN-03` гарантирует 100% объяснение разницы `PnL(MGMT) - PnL(RSBU)` и капитала до `0` копеек.

2. **Изоляция забаланса через мост `000.OB` и двухдиалектная защита баланса (`ADR-019`, `DDL 00 T12`):**
   - В `fin_account_version` задаётся `account_class IN ('balance', 'off_balance')`. Отложенный constraint-триггер PG 19 (`DEFERRABLE INITIALLY DEFERRED`) и **таблица запечатывания `fin_entry_seal` + отложенный `FOREIGN KEY ... DEFERRABLE INITIALLY DEFERRED` в SQLite 3.54+ `STRICT`** *(в SQLite не существует `DEFERRABLE` constraint-триггеров — используется строго паттерн `fin_entry_seal` из `DDL 00 T12`!)* одновременно проверяют два строгих равенства внутри каждой проводки:
     - `I1a`: `SUM(debit.base_amount_minor WHERE balance) == SUM(credit.base_amount_minor WHERE balance)`
     - `I1b`: `SUM(debit.base_amount_minor WHERE off_balance) == SUM(credit.base_amount_minor WHERE off_balance)`
   - Односторонняя запись по счетам `001..011` корреспондирует с техническим счётом-мостом **`000.OB`** (`account_kind = 'off_balance_bridge'`), исключая смешение баланса с забалансом.

3. **Нативное Красное сторно (`is_red_storno`), режим `counter_entry` и O(1) потолок `fin_storno_ceiling` (`ADR-020`):**
   - Шапка реверса задаёт `storno_scope IN ('full', 'partial')`. При `storno_mode = 'red_negative'` строка сохраняет исходную сторону `side` со знаковыми отрицательными суммами (`<= 0`), вычитая ошибку из оборотов ОСВ; при `storno_mode = 'counter_entry'` (корректировка прошлых лет после утверждения БФО) триггер требует противоположный `side` с положительными суммами на том же `account_id`.
   - При обоих режимах триггер проверяет **аналитическое равенство** всех измерений (`account_id`, `party_id`, `contract_id`, `direction_id`, `article_id`, `dimension_set_id`, `currency_code`) исходной строке и атомарно обновляет O(1) таблицу **`fin_storno_ceiling`**, блокируя превышение потолка `I3` сразу по всем 4 измерениям `(amount_minor, base_amount_minor, nu_amount_minor, qty_micro)` без гонок `READ COMMITTED`.

4. **N-арный клиринг `SettlementAllocationEngine` (`fin_settlement_batch` + `fin_settlement_leg`) без перепроведения (`ADR-021`):**
   - Под лексикографически упорядоченными блокировками всех участвующих пар `(party_id, contract_id)` движок формирует клиринговые пачки `fin_settlement_batch` (`DIRECT_ON_PAY`, `ADVANCE_CLEAR`, `RETRO_RECLASS`, `TRIPARTITE_NOVATION`, `MUTUAL_NETTING_410`, `FX_SETTLEMENT`, `UNALLOCATION`) и ноги `fin_settlement_leg`, требуя обязательную разаллокацию **`UNALLOCATION`** перед сторнированием счёта/оплаты и проверяя **4-компонентное закрытие** `fin_open_item` (`open_amount_minor = 0 AND open_base_minor = 0 AND open_nu_base_minor = 0 AND open_vat_minor = 0`).
   - При `RETRO_RECLASS` маршрутизатор `ReclassDateRouter` выбирает `max(d_adv, first_open_date)` и сохраняет закрытый квартал НДС через связку `62.02 -> 62.01` + `Дт 68.02 Кт 76.АВ` на дату отгрузки. Вычет НДС с аванса рассчитывается телескопически от `open_vat_minor` (`0` зависших копеек).

5. **5-мерный вектор дат, многомерные замки `fin_period_lock` + `tax_period_lock` и барьер ст. 54 НК РФ (`ADR-022`):**
   - Триггер `fin_journal_entry` вычисляет `posting_period = substr(occurred_on, 1, 7)` и проверяет контурный замок **`fin_period_lock`** (`book_code`: `RSBU | MGMT | MGMT_ELIM`, статусы `OPEN -> SOFT_CLOSED -> HARD_STATUTORY_CLOSED -> BFO_APPROVED_SEALED`), а налоговые книги защищены отдельным замком **`tax_period_lock`** (`OPEN -> SOFT_CLOSED -> FILED_LOCKED -> AMENDED` с необратимым замком `FILED_LOCKED`, `pack_sha256` и `rule_snapshot_hash`).
   - Барьер п. 1 ст. 54 НК РФ блокирует списание расходов 2024 г. (`20%`) в базу 2026–2027 гг. (`25%`), направляя их в `fin_tax_amended_delta`. УКД отражается в текущем квартале (`main`), ИСФ к закрытому кварталу — в Дополнительном листе (`additional_sheet`), а запоздавшие ТЗР распределяются через партионный `Delta Costing`.

6. **Мультирежимная переоценка валюты `FxRevaluation` и защита НДС у.е. по п. 4 ст. 153 НК РФ (`ADR-023`):**
   - Расчёт в точной целочисленной арифметике `i128` по `rate_nano` (`10^9`) / рациональному `(fx_rate_num, fx_rate_den)` в 5 режимах (`monetary_spot`, `monetary_deferred_nu` с отложенным признанием в НУ по 363-ФЗ и реализацией из `open_nu_base_minor`, **`contract_driven`** по курсу договора у.е. `ЦБ + k%`, `net_foreign_investment` на счёт `83`, `non_monetary_historical` для авансов `60.22/62.22`). По договорам в у.е. последующая оплата переоценивает задолженность **без пересчёта НДС продавца**, зафиксированного на дату отгрузки (п. 4 ст. 153 НК РФ).

7. **Идемпотентный `MonthCloseDAG` (`CumulativeTargetPoster`) и 3-канальный балансовый метод ПБУ 18/02 (`ADR-024`):**
   - `Stage 0..11` публикует шаги закрытия (`90.09`, `91.09`, `09`, `77`, `68.04.1`) через **`CumulativeTargetPoster`** в `aifina-core` (`delta = target - posted_ytd`, выпуская `red_negative` на модуль `abs(delta)` при уменьшении без каскада сторно на сторно; счёт `26` с `2027-01-01` закрывается в `90.08.1` по ФСБУ 10/2026).
   - На `Stage 9` временная разница учитывает **знаковую природу статьи `balance_nature` (`ASSET` vs `LIABILITY | CONTRA_ASSET`)**: для активов `TD = CV_BU - CV_NU`, а для обязательств и резервов (`96.01`, `76.07`, `63`, `14`) **`TD = CV_NU - CV_BU`** (резерв отпусков `96.01` с `CV_BU > CV_NU` даёт `TD < 0` -> **ОНА Дт `09`**, а не ОНО!), округляется **агрегированно сверху вниз (`MoneyAllocation` Largest-Remainder)** по каналам `pbu18_origin` (`pnl_99`, `oci_83`, `equity_84` в ред. Приказа Минфина № 121н) и сходится по ФБ (`8%`) + РБ (`17%`) с математической оценкой остатка округления **`<= ceil(k / 2)` коп.**

---

## 3. Универсальный `crates/aifina-tax` (10 таблиц, 0% странового кода) vs `packs/ru` (`specs/v2/02`, `ADR-025..ADR-032`)

Налоговая архитектура AiFina 2.0 жёстко разделяет **страно-нейтральное ядро** и **изолированные страновые пакеты** (проверяется CI-баном `aifina-ci L03` и сквозным **Golden Parity Gate `packs/ru + packs/ae`** в `P4.5`):

1. **Слой 1 — Универсальный движок `crates/aifina-tax` (0 страновых токенов, 0 хардкода ставок/КБК/счетов):**
   - **10 канонических таблиц (`specs/v2/02 §2`, Dual-DB паритет PG 19 `BIGINT/JSONB/FORCE RLS` === SQLite 3.54+ `STRICT`):** `tax_jurisdiction`, `tax_pack_install` (SHA-256 + Ed25519), `tax_regime`, `tax_filing_unit` (паттерн SAP RITA с `parent_filing_unit_id`), `tax_rule` (рациональные `(rate_num, rate_den)` + `min/max_amount_minor` + **явный `rounding_mode` БЕЗ `DEFAULT`** + `condition_cel` на Google CEL `cel-interpreter`), `tax_period_lock` (`pack_sha256`, `rule_snapshot_hash`, необратимый `FILED_LOCKED`), `tax_event` (`context_snapshot_jcs` в RFC 8785 JCS), `tax_ledger_entry` (WORM), `tax_entry_tag` (теги строк деклараций) и `tax_threshold_state` (пороги и Nexus).
   - **7 публичных методов `TaxEngine`:** `install_pack`, `provision_filing_unit` (транзакционный онбординг `< 1 с` с обязательной проверкой eligibility), `quote`, `commit`, `reverse`, `compile_return`, `evaluate_thresholds`.
2. **Слой 2 — Подписанные пакеты данных `.atcp` v2 (`packs/ru/atcp/`, `packs/ae/atcp/`):**
   - Ацикличный архив с `manifest.jcs.json` (RFC 8785 JCS) + `manifest.jcs.sig` (PureEdDSA Ed25519 поверх 4-ролевого TUF-корня), `jurisdictions.json`, `regimes.json`, `rules.json`, `coa_profile.json` (`76.АВ`, `68.90` живут только здесь!), `report_mappings.json`, `control_ratios.json` (Google CEL / `KsRuleAst`), шаблоны `Typst`, `catalogs/coverage_registry.json`, `onboarding_presets.json`.
   - Ретроактивные изменения законов закрывают системную ось `superseded_at_ms`, никогда не переписывая `FILED_LOCKED` (генерируется `AmendmentProposal` с diff `rule_snapshot_hash`).
3. **Слой 3A — Pure WASM страновые алгоритмы (`packs/ru/wasm/packs/ru.wasm`, WIT `aifina:tax@1.0.0`, WASI 0.2 sync + Batch Prefetch):**
   - Исполняется в `aifina-wasm-host` (`Wasmtime >= 49.0.3 / 51.x`, `0` сети/диска/N+1 коллбэков) для алгоритмов со сложным состоянием: ЕНС 7 очередей/пени, КУДиР, ст. 170 5%, ПБУ 18/02 №121н, сборка XML КНД.
4. **Слой 3B — Async Outbox Gateway (`packs/ru/connector/`):**
   - Асинхронные воркеры за портами `TaxSubmissionPort`, `EdoProviderPort`, `GostSignerPort` с обязательным **`HumanActorProof`**: `CryptoProvider` (КриптоПро `libcades`/DSS + `cryptoki >= 0.12.1`), сжатый `<= 250 LOC` валидатор МЧД 003, ТКС ФНС/СФР, ЮЗЭДО (Диадок/СБИС).

### Российская методология 2026–2029 внутри `packs/ru` (100% сохранение доменной точности):

1. **НДС 22% (425-ФЗ) и Постановление Правительства № 26 (`ADR-025`):**
   - Ставки `22/100`, `22/122`, `10/100`, `7/107`, `5/105`, `0/100`, разрез ставок в `tax_vat_book_line_rate` + `kvo_codes[]`, автозаполнение **строки 5б** СФ / узла `<СопрДокФХЖ>` УПД 5.03 и граф **7а / 11а / 14а / 17а** Книг покупок и продаж, бесшовный переход `2025 <-> 2026` (`taxPointDateOverride` для возвратов/УКД по ставке `20%`), запрет дробления ОС/НМА (`no_partial_split = 1`) + кумулятивный потолок `tax_vat_deduction_cap`, WORM-снимок **`tax_vat_170_proportion_snap`** для **барьера 5%** (`R_exp_ppm <= 50_000`, `MoneyAllocation`, `VAT_NON_RECOVERABLE_170` в НУ по пп. 1 п. 2 ст. 170 НК РФ) и полный автомат налогового агента (КВО `06`, `45`, `41..44`, `58..61`).

2. **УСН 2026–2029, предохранитель онбординга и коммутативная решётка КУДиР (`ADR-026`, `DF-07`, `specs/v2/02 §5`):**
   - Порог освобождения ст. 145 НК РФ установлен на **20 млн ₽** с `2026-01-01` (425-ФЗ) и заморожен на **20 млн ₽** на `2027–2029` гг. (228-ФЗ); спецставки НДС `5%` (`5/100`, `5/105`, до `272.50` / `288.25 млн ₽` с дефляторами `1.090` в 2026 и `1.153` в 2027) и `7%` (`7/100`, `7/107`, до `490.50` / `518.85 млн ₽`) с якорями перехода `NEXT_MONTH_START` и `CURRENT_MONTH_START`.
   - **Предохранитель онбординга (228-ФЗ):** при доходе `< 20 млн ₽` освобождение от НДС на УСН носит автоматический характер; `provision_filing_unit` не позволяет включить `5%/7%` (`NO_CREDIT`) или `22%` без подтверждённого превышения порога.
   - Признание расходов на товары для перепродажи на УСН 15% вычисляется **категорийно** без перепроведения в `packs/ru.wasm` по потоку **`tax_usn_lot_event -> tax_usn_kudir_lot_lattice`** (`alpha_k = min(P_eff / G_tot, S_net / Q_rec)` в точной `i128` арифметике; услуги/материалы списываются по своим CEL-предикатам, ОС — по графику `50%/30%/20%` для СПИ 3–15 лет), корректно обрабатывая ретро-скидки поставщиков (`LOT_COST_ADJUST_RETRO`), возвраты покупателей (`BUYER_RETURN`), недостачи (`Q_written_off`) и смену режима НДС **`LOT_VAT_REGIME_CUT`** (выделение остатка входного НДС в `19.03 -> 68.02` при переходе на `22%` по п. 8 ст. 145 НК РФ против сохранения в КУДиР при переходе на `5%`/`7%`), публикуя две раздельные строки в Графу 5 `tax_usn_kudir_entry` (`GOODS_COST` пп. 23 и `INPUT_VAT` пп. 8).

3. **ОСНО 25%, АУСН, ПСН и Туристический налог (`ADR-027`):**
   - ОСНО `25%` (`8%` + `17%`, ИТ `5%` + `0%`, лимит убытков `<= 50%` до 2030 г.); банковская авторазметка **АУСН (`8%` / `20%`, порог `60М`, протокол 1.3.3)** до `7-го` числа; ступенчатый кросс-лимит **ПСН** (`20М` в 2026 -> `15М` в 2027 -> `10М` с 2028 г. с ретро-пересчётом с начала патента при пробое); **Туристический налог** (напр. `RU-SPE` 1%/2%) с полом `min_amount_minor = 10000` (`100 ₽ × сутки`, включая ставку `0%`, влекущую минимальный налог по п. 1 ст. 418.7 НК РФ и Письму ФНС № ЕА-4-3/1451@, и 4-статусный реестр покрытия `TerritoryTaxCoverageState`: `VERIFIED_NOT_INTRODUCED`, `VERIFIED_RATE_ACTIVE`, `CONDITIONAL_EXEMPTION`, `UNVERIFIED_NO_PACK_COVERAGE`).

4. **Полный контур ФСБУ 2025–2027 без `float` (`crates/aifina-assets`, `ADR-028`, `C-12`):**
   - Темпоральные ревизии ОС, капвложений (`cip_cost_item_08`), дооценки (`83`), обесценения (`02.03`/`05.03`) и нелинейных пулов НУ (`fa_nu_depreciation_pool`, ст. 259.2 НК РФ); дисконтирование ППА (`01.03`) и ОА (`76.07.1 / .5 / .9`) по **ФСБУ 25/2018** в точной десятичной арифметике (с признанием прибыли/убытка на `91.01`/`91.02` при сужении объёма аренды по п. 21 ФСБУ 25); 4-шаговая инвентаризация **ФСБУ 28/2023**; генератор БФО **ФСБУ 4/2023** (ред. № 159н, XSD 5.11 ГИР БО) с евклидовым знаковым округлением `HALF_UP` (`HALF_AWAY_FROM_ZERO`) для отрицательных строк и иерархическим балансировщиком дерева `Top-Down Tree Largest-Remainder` (`1250 == 4500` по единому `fin_cash_scope`).

5. **Контейнер `.atcp` v2, Clean-Room конвейер `Law Watch Agent`, XSD-валидация и `TaxSubmissionPort` (`ADR-029..ADR-031`):**
   - Многофайловые маппинги `files[]` (`atcp-v2-xsd-mapping.schema.json`: НДС 5.12 `MAIN_NO_NDS` + `NO_NDS.8..12` с `priznSvedSource: diff_against_base_snapshot`), детерминированные контрольные соотношения на Google CEL / `KsRuleAst` (внутри Rust `aifina-tax`, расчёт в `i64` копейках с `WholeUnitHalfUp` по п. 6 ст. 52 НК РФ), WORM-снимок `tax_declaration_snapshot` (`filing_unit_key`, `ks_critical_refusal_count`), корпус **324 Golden Statutory Tests** внутри `SAVEPOINT` и офлайн-валидация XML/XSD через **`crates/aifina-xml-xsd` (`libxml2 <= 200 LOC` внутри `aifina-parser-sandbox` + shadow CI `uppsala >= 0.12.1`)**.
   - Конвейер `RegCloud` собирает НПА из 6 госканалов РФ (ст. 1259 ГК РФ), верифицирует патчи парой независимых моделей (`Extractor != Adversarial Verifier`) на полигоне **500 синтетических профилей**, проходит `Side-by-Side HITL` (`1.5 FTE`, `152` аудит-часа) и подписывает релизы на `YubiKey Ed25519` (`TUF 1-of-2 -> 2-of-3` + Air-Gap `.atcp-bundle`).
   - Шлюз **`TaxSubmissionPort`** (`packs/ru/connector`, требует `HumanActorProof`) соблюдает ПП РФ № 313 (`Astral.Platform`, `Контур.Экстерн API`, офлайн XML + `PDF417`, триггер собственного оператора на **20 000 платящих юрлиц**), ведёт единый транспортный статус в `tks_docflow` и дифференцирует таймеры требований `tks_demand`: **6 раб. дней** на квитанцию, **5 раб. дней** по п. 3 ст. 88 / п. 5 ст. 93.1 (сделка) и **10 раб. дней** по п. 3 ст. 93 / встречной проверке.

6. **Трёхсубсчётная модель ЕНС (`68.90` / `68.90.R` / `68.90.P`), траншевые пени ст. 75 и 4-проходная автосверка (`ADR-032`):**
   - Разделение свободного сальдо (`68.90`), резерва предстоящих платежей (`68.90.R` с авторасформированием **`RESERVE_CANCEL_ON_ARREARS`** при недоимке по п. 8 ст. 45 / ст. 78 НК РФ) и камерального ожидания возмещения НДС / уточнёнок к уменьшению (**`68.90.P`**, `ACCEPTED_CAMERAL_PENDING` подп. 3.1 п. 5 ст. 11.3 НК РФ, исключённый из `free_cash_b0`), версионирование строк уведомлений `ens_notification_line` (`КНД 1110355`), 7 очередей FIFO + пропорциональный сплит п. 10 и кусочно-ступенчатый расчёт 3-ступенчатых пеней по траншам **`ens_arrears_tranche`** (`packs/ru.wasm`, п. 4 и п. 5.1 ст. 75 НК РФ), плюс 4-проходная сверка по XML-справкам `КНД 1160082` + `КНД 1120502`.
