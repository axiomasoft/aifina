# 02. Учётное, метаданное и налоговое ядро: от уроков 1С к замороженной архитектуре

> **Статус:** `Finalized Architecture (Session 2 — Locked in ADR-017..ADR-032)` — сводит замороженную математическую и физическую модель данных учёта, налогов РФ 2026–2029 гг., ФСБУ и `Regulatory Cloud` (`.atcp` v2) поверх верифицированных пакетов `packages/erp-sdk` (`axioma_data`, `axioma_finance`, `axioma_tax`, `axioma_regcontent`, `axioma_fiscal`, `axioma_utils`). Полные архитектурные решения и доказательства инвариантов зафиксированы в кластерах [03-metadata-ledger-and-zero-reposting.md](decisions/03-metadata-ledger-and-zero-reposting.md) (`ADR-017..ADR-024`) и [04-tax-fsbu-regcloud-and-ens.md](decisions/04-tax-fsbu-regcloud-and-ens.md) (`ADR-025..ADR-032`).

---

## 1. Переизобретение 6 платформенных примитивов 1С без родовых травм (`ADR-017`, `ADR-019`)

Главная сила «1С:Предприятие 8.3/8.5» — в 6 универсальных прикладных примитивах, а её главная боль — в физическом хранении конца 1990-х (`ANYREF`, `DELETE + INSERT` табличных частей, синхронный `UPDATE _AccumRgT` и ночное перепроведение). В **AiFina 2.0** все 6 примитивов реализованы на промышленном фундаменте PostgreSQL 19 и SQLite 3.45+ (`STRICT`, `WAL`) с побайтовым бизнес-паритетом:

| Примитив платформы | Родовая травма 1С 8.3 / 8.5 | Замороженный канон AiFina 2.0 (`ADR-017`, `ADR-019`) | Живая опора в `erp-sdk` |
|---|---|---|---|
| **1. Справочники (`Catalogs`)** | Перетирание реквизитов в истории; жёсткие колонки ИНН/КПП; `GUID` ломается между базами | Статическая идентичность (`core_organization`, `party_party`, иерархия `hierarchy_path`) + **SCD2-версии** юридических реквизитов и налогового режима на `[valid_from, valid_to)` + реестр идентификаторов **ISO 6523** (`party_identifier`: `ru.inn`, `ru.kpp`, `1c.guid`, `edo.participant_id`); физическое удаление запрещено (`ON DELETE RESTRICT`) | `PartyRepository`, `TemporalRepository`, `party_party`, `party_identifier` |
| **2. Документы и Проведение (`BusinessDocument`)** | Полная перезапись `_Document_VT` через `DELETE + INSERT`; дыры или дедлоки на раннем автонумераторе; возврат проведённых в черновик | Дифф-патчинг строк черновика (`PatchDocumentLinesDiffCommand`); иммутабельная ревизия `posted_revision` после `POSTED`; **`Late-Bound Gapless Numerator`** (`number IS NULL` в `DRAFT`, O(1) инкремент `doc_number_sequence` непосредственно перед `COMMIT` после всех проверок); расширение через чистые `DocumentPostingContributor` (0 monkey-patching) | `DocumentRepository`, `CommandBus`, `doc_document`, `doc_line` |
| **3. План счетов и Субконто (`ChartOfAccounts`)** | Потолок 3 субконто; триплет `ANYREF` (`_TYPE + _RTRef + _RRRef` = ~35.39 ГиБ на 50 млн строк); отсутствие защиты баланса в СУБД | Шаблон РСБУ 94н (`01..99` + забаланс `001..011` через технический мост **`000.OB`**) из `.atcp`; запрет постинга в синтетические группы `60/62/76` (`is_postable = false`); **4 горячих типизированных слота** (`party_id`, `contract_id`, `direction_id`, `article_id`) + `BLAKE3`-дедуплицированный кортеж **`fin_dimension_set`** для аналитик `5..N` (`0 ANYREF`, ~11.36 ГиБ на 50 млн строк) | `AccountVersion`, `fin_account`, `fin_account_version`, `regc_coa_template` |
| **4. Регистры накопления (`AccumulationRegister`)** | Синхронный `UPDATE _AccumRgT` внутри транзакции проведения; отключение `_Splitter` при контроле остатков -> очередь блокировок | Строго `INSERT-only` журнал движений + материализованные помесячные корзины `Checkpoint + Delta` (`source_watermark`); для синхронного контроля неотрицательных остатков склада и кассы (`50`) — бездедлоковый **`Adaptive 16-Slot Striped Balance Guard`** (`inv_availability_slot`, `K = 16`, лексикографическая сортировка ключей) | `BalanceProjection`, `ProjectionBuilder`, `sys_projection_state` |
| **5. Периодические регистры сведений (`BitemporalInfoRegister`)** | Одна дата `_Period`, блокировки `_InfoRgSL`, невозможность воспроизвести знания на дату прошлой декларации | Нативная **битемпоральность**: полуоткрытый интервал `[valid_from, valid_to)` (`NULL` = открытый верх без магической даты `9999-12-31`, `EXCLUDE USING gist` в PG 19 и триггер непересечения в SQLite) x ось знания `[recorded_at, superseded_at)` с парным `superseded_by_id`, составным отложенным FK `(org_id, superseded_by_id)` и триггером `supersede_only` (`IS NOT` на все бизнес-колонки) | `TemporalRepository`, `TemporalColumns`, `ref_exchange_rate` |
| **6. Регистры расчёта (`CalculationRegister`)** | Хрупкий перерасчёт `ПланаВидовРасчёта` при вводе больничных/отпусков за прошлые месяцы | Иммутабельная таблица `calc_accrual_entry` (`registration_period` vs `[action_start, action_end]` vs `[base_start, base_end]`), декларативная матрица вытеснения в `.atcp` и выпуск сторно-дельт (`displaces_entry_id`) в текущем открытом периоде | `axioma_data`, `axioma_regcontent` |

---

## 2. Мультикнижный Универсальный Журнал, Красное сторно и Zero-Reposting (`ADR-018..ADR-024`)

Архитектура разрешает развилки `DF-04`, `DF-06` и коллизии `C-01`, `C-08`, `C-09`, `C-15` единым `Append-Only` ядром Главной книги без каскадного перепроведения:

```mermaid
flowchart LR
    DOC["Первичный документ / Факт (5-мерный вектор дат ФСБУ 27 + НК РФ)"]
    PIPE["PostingPipeline + SettlementAllocationEngine (Contract Advisory Lock)"]

    subgraph Subledgers["Операционные и налоговые субкниги (Append-Only)"]
        SL_OI["Открытые позиции (fin_open_item + fin_settlement_batch / fin_settlement_leg)"]
        SL_INV["Запасы и слоты K=16 (inv_availability_slot + Delta Costing)"]
        SL_TAX["Регистры НДС №1137 · Партии 76.АВ · Решётка КУДиР · ЕНС 68.90/R/P"]
    end

    subgraph UJ["Multi-Book Universal Journal (fin_journal_entry + fin_journal_line + fin_journal_corr_pair)"]
        B_RSBU["book_code = 'RSBU' (Счета 94н + 000.OB · base_amount_minor БУ + nu_amount_minor НУ)"]
        B_MGMT["book_code = 'MGMT' (Чистый P&L, CF и Упр. Баланс Владельца)"]
        B_ELIM["book_code = 'MGMT_ELIM' (Консолидационные элиминации ВГО Холдинга)"]
    end

    BRIDGE["Мост сверки P&L и Капитала (posting_group_id + 10 кодов recon_bridge_code -> 0 коп. разрыва)"]

    DOC --> PIPE
    PIPE --> SL_OI & SL_INV & SL_TAX
    PIPE --> B_RSBU & B_MGMT & B_ELIM
    B_RSBU & B_MGMT & B_ELIM --> BRIDGE
```

### Замороженные инварианты и точные формулы финансового ядра:

1. **Мультикнижность `book_code`, `nu_amount_minor`, `fin_journal_corr_pair` и копеечный мост P&L/Капитала (`ADR-018`):**
   - Каждая шапка `fin_journal_entry` несёт `book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')`, сквозной `posting_group_id` и один из **10 исчерпывающих кодов** `recon_bridge_code` (`IDENTICAL`, `VAT_EXTRACTION_BRIDGE`, `TIMING_ACCRUAL_DIFF`, `VALUATION_POLICY_DIFF`, `SCOPE_MGMT_ONLY`, `TAX_NON_DEDUCTIBLE_PERM`, `CURRENT_PROFIT_TAX`, `TAX_TEMPORARY_DIFF`, `INTERCOMPANY_ELIMINATION`, **`PRIOR_PERIOD_RESTATEMENT_84`** для ретро-исправлений существенных ошибок через счёт `84` по п. 9 ПБУ 22/2010). Корреспонденции счетов явно фиксируются в **`fin_journal_corr_pair`** (для точной Шахматки без эвристического расщепления сложных проводок).
   - На строках `fin_journal_line` книги `RSBU` хранятся `base_amount_minor` (БУ), **`nu_amount_minor`** (НУ гл. 25 НК РФ) и 9-кодовый классификатор `tax_diff_code` (включая `'NON_TAXABLE_INCOME_251'`, `'ART_270_NON_DEDUCTIBLE'`, `'VAT_NON_RECOVERABLE_170'`, `'DEFERRED_FX_271_272'`, `'RESERVE_VALUATION_DIFF'`) **без колонок ПР/ВР** (`0` `pr_amount_minor` / `vr_amount_minor`). Инвариант `INV-FIN-03` гарантирует 100% объяснение разницы `PnL(MGMT) - PnL(RSBU)` и капитала до `0` копеек.

2. **Изоляция забаланса через мост `000.OB` (`ADR-019`):**
   - В `fin_account_version` задаётся `account_class IN ('balance', 'off_balance')`. Отложенный триггер PG 19 (`DEFERRABLE INITIALLY DEFERRED`) и таблица запечатывания `fin_entry_seal` в SQLite одновременно проверяют два строгих равенства внутри каждой проводки:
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
   - Триггер `fin_journal_entry` вычисляет `posting_period = substr(occurred_on, 1, 7)` и проверяет контурный замок **`fin_period_lock`** (`book_code`: `RSBU | MGMT | MGMT_ELIM`, статусы `OPEN -> SOFT_CLOSED -> HARD_STATUTORY_CLOSED -> BFO_APPROVED_SEALED`), а налоговые книги защищены отдельным замком **`tax_period_lock`** (`VAT_BOOK_8_9`, `USN_KUDIR`, `PROFIT_TAX`, `ENS_1110355`).
   - Барьер п. 1 ст. 54 НК РФ блокирует списание расходов 2024 г. (`20%`) в базу 2026–2027 гг. (`25%`), направляя их в `fin_tax_amended_delta`. УКД отражается в текущем квартале (`main`), ИСФ к закрытому кварталу — в Дополнительном листе (`additional_sheet`), а запоздавшие ТЗР распределяются через партионный `Delta Costing`.

6. **Мультирежимная переоценка валюты `FxRevaluation` и защита НДС у.е. по п. 4 ст. 153 НК РФ (`ADR-023`):**
   - Расчёт в `BigInt` по `rate_nano` (`10^9`) в 5 режимах (`monetary_spot`, `monetary_deferred_nu` с отложенным признанием в НУ по 363-ФЗ и реализацией из `open_nu_base_minor`, **`contract_driven`** по курсу договора у.е. `ЦБ + k%`, `net_foreign_investment` на счёт `83`, `non_monetary_historical` для авансов `60.22/62.22`). По договорам в у.е. последующая оплата переоценивает задолженность **без пересчёта НДС продавца**, зафиксированного на дату отгрузки (п. 4 ст. 153 НК РФ).

7. **Идемпотентный `MonthCloseDAG` (`CumulativeTargetPoster`) и 3-канальный балансовый метод ПБУ 18/02 (`ADR-024`):**
   - `Stage 0..11` публикует шаги закрытия (`90.09`, `91.09`, `09`, `77`, `68.04.1`) через **`CumulativeTargetPoster`** (`delta = target - posted_ytd`, выпуская `red_negative` на модуль `abs(delta)` при уменьшении без каскада сторно на сторно; счёт `26` с `2027-01-01` закрывается в `90.08.1` по ФСБУ 10/2026).
   - На `Stage 9` временная разница учитывает **знаковую природу статьи `balance_nature` (`ASSET` vs `LIABILITY | CONTRA_ASSET`)**: для активов `TD = CV_BU - CV_NU`, а для обязательств и резервов (`96.01`, `76.07`, `63`, `14`) **`TD = CV_NU - CV_BU`** (резерв отпусков `96.01` с `CV_BU > CV_NU` даёт `TD < 0` -> **ОНА Дт `09`**, а не ОНО!), округляется **агрегированно сверху вниз (`MoneyAllocation` Largest-Remainder)** по каналам `pbu18_origin` (`pnl_99`, `oci_83`, `equity_84` в ред. Приказа Минфина № 121н) и сходится по ФБ (`8%`) + РБ (`17%`) с математической оценкой остатка округления **`<= ceil(k / 2)` коп.**

---

## 3. Налоговый контур РФ 2026–2029, ФСБУ, `Regulatory Cloud` (`.atcp` v2) и ЕНС (`ADR-025..ADR-032`)

Все налоговые ставки, пороги, дефляторы, КБК, КВО `01..61`, маппинги XSD и правила КС вынесены из кода в криптографически подписанные пакеты `.atcp` v2 поверх `axioma_tax` (`tax_rule`, `tax_rate_schedule`, `tax_bracket`, `tax_payer_state`, `tax_calculation`) и `axioma_regcontent` (`regc_package`, `regc_tuf_state`, `regc_apply_log`):

1. **НДС 22% (425-ФЗ) и Постановление Правительства № 26 (`ADR-025`):**
   - Ставки `22%`, `22/122`, `10%`, `7%`, `5%`, `0%`, разрез ставок в `tax_vat_book_line_rate` + `kvo_codes[]`, автозаполнение **строки 5б** СФ / узла `` `<СопрДокФХЖ>` `` УПД 5.03 и граф **7а / 11а / 14а / 17а** Книг покупок и продаж, бесшовный переход `2025 <-> 2026` (`taxPointDateOverride` для возвратов/УКД по ставке `20%`), запрет дробления ОС/НМА (`no_partial_split = 1`) + кумулятивный потолок `tax_vat_deduction_cap`, WORM-снимок **`tax_vat_170_proportion_snap`** для **барьера 5%** (`R_exp_ppm <= 50_000`, `MoneyAllocation`, `VAT_NON_RECOVERABLE_170` в НУ по пп. 1 п. 2 ст. 170 НК РФ) и полный автомат налогового агента (КВО `06`, `45`, `41..44`, `58..61`).

2. **УСН 2026–2029 и коммутативная решётка КУДиР 3 условий (`ADR-026`, `DF-07`):**
   - Порог освобождения ст. 145 НК РФ установлен на **20 млн ₽** с `2026-01-01` (425-ФЗ) и заморожен на **20 млн ₽** на `2027–2029` гг. (228-ФЗ); спецставки НДС `5%` (до `272.50` / `288.25 млн ₽`) и `7%` (до `490.50` / `518.85 млн ₽`) с якорями перехода `NEXT_MONTH_START` и `CURRENT_MONTH_START`.
   - Признание расходов на товары на УСН 15% вычисляется без перепроведения по потоку **`tax_usn_lot_event -> tax_usn_kudir_lot_lattice`** (`alpha_k = min(P_eff / G_tot, S_net / Q_rec)` в `BigInt`), корректно обрабатывая ретро-скидки поставщиков (`LOT_COST_ADJUST_RETRO`), возвраты покупателей (`BUYER_RETURN`), недостачи (`Q_written_off`) и смену режима НДС **`LOT_VAT_REGIME_CUT`** (выделение остатка входного НДС в `19.03 -> 68.02` при переходе на `22%` по п. 8 ст. 145 НК РФ против сохранения в КУДиР при переходе на `5%`/`7%`), публикуя две раздельные строки в Графу 5 `tax_usn_kudir_entry` (`GOODS_COST` пп. 23 и `INPUT_VAT` пп. 8).

3. **ОСНО 25%, АУСН, ПСН и Туристический налог (`ADR-027`):**
   - ОСНО `25%` (`8%` + `17%`, ИТ `5%` + `0%`, лимит убытков `<= 50%` до 2030 г.); банковская авторазметка **АУСН (`8%` / `20%`)** до `7-го` числа; ступенчатый кросс-лимит **ПСН** (`20М` в 2026 -> `15М` в 2027 -> `10М` с 2028 г. с ретро-пересчётом с начала патента при пробое); **Туристический налог** с полом `100 ₽ × сутки` (включая ставку `0%`, влекущую минимальный налог по п. 1 ст. 418.7 НК РФ и Письму ФНС № ЕА-4-3/1451@, и 4-статусный реестр покрытия `TerritoryTaxCoverageState`: `VERIFIED_NOT_INTRODUCED`, `VERIFIED_RATE_ACTIVE`, `CONDITIONAL_EXEMPTION`, `UNVERIFIED_NO_PACK_COVERAGE`).

4. **Полный контур ФСБУ 2025–2027 без `float` (`ADR-028`, `C-12`):**
   - Темпоральные ревизии ОС, капвложений (`cip_cost_item_08`), дооценки (`83`), обесценения (`02.03`/`05.03`) и нелинейных пулов НУ (`fa_nu_depreciation_pool`, ст. 259.2 НК РФ); дисконтирование ППА (`01.03`) и ОА (`76.07.1 / .5 / .9`) по **ФСБУ 25/2018** в точной десятичной арифметике `Decimal` (с признанием прибыли/убытка на `91.01`/`91.02` при сужении объёма аренды по п. 21 ФСБУ 25); 4-шаговая инвентаризация **ФСБУ 28/2023**; генератор БФО **ФСБУ 4/2023** (ред. № 159н, XSD 5.11 ГИР БО) с евклидовым знаковым округлением `HALF_AWAY_FROM_ZERO` для отрицательных строк и иерархическим балансировщиком дерева `Top-Down Tree Largest-Remainder` (`1250 == 4500` по единому `fin_cash_scope`).

5. **Контейнер `.atcp` v2, Clean-Room конвейер `Law Watch Agent` и `TaxSubmissionPort` (`ADR-029..ADR-031`):**
   - Формат **`.atcp` v2** (`contentPackVersion: 2`, ацикличный архив `federal_base` + `regional_overlay` без вложенных TUF-метаданных, строгий запрет кода **P9**, бессрочность `INV-REGC-9`) доставляет 5 слоёв + `catalogs/coverage_registry.json`, включая **многофайловые маппинги `files[]`** (`atcp-v2-xsd-mapping.schema.json`: НДС 5.12 `MAIN_NO_NDS` + `NO_NDS.8..12` с `priznSvedSource: diff_against_base_snapshot`), расширенный `O(N)` AST **`KsRuleAst`** (`for_each_row`, `for_each_group`, `row_field`, `peer_cell`, `period_shift`, `period_map`, канонический расчёт в копейках `int64` с `FULL_RUB_HALF_UP -> roundHalfUp(minor, 100) * 100`), WORM-снимок `tax_declaration_snapshot` (`filing_unit_key`, `ks_critical_refusal_count`), корпус **270+ Golden Statutory Tests** внутри `SAVEPOINT` и потоковую офлайн-валидацию XML/XSD через Rust-крейт **`aifina-xml-xsd`**.
   - Конвейер `axioma_regcloud` собирает НПА из 6 госканалов РФ (ст. 1259 ГК РФ), верифицирует патчи парой независимых моделей (`Extractor != Adversarial Verifier`) на полигоне **500 синтетических профилей**, проходит `Side-by-Side HITL` (`1.5 FTE`, `152` аудит-часа) и подписывает релизы на `YubiKey Ed25519` (`TUF 1-of-2 -> 2-of-3` + Air-Gap `.atcp-bundle`).
   - Шлюз **`TaxSubmissionPort`** соблюдает ПП РФ № 313 (`Astral.Platform`, `Контур.Экстерн API`, офлайн XML + `PDF417`, триггер собственного оператора на **20 000 платящих юрлиц**), ведёт единый транспортный статус в `tks_docflow` и дифференцирует таймеры требований `tks_demand`: **6 раб. дней** на квитанцию, **5 раб. дней** по п. 3 ст. 88 / п. 5 ст. 93.1 (сделка) и **10 раб. дней** по п. 3 ст. 93 / встречной проверке.

6. **Трёхсубсчётная модель ЕНС (`68.90` / `68.90.R` / `68.90.P`), траншевые пени ст. 75 и 4-проходная автосверка (`ADR-032`):**
   - Разделение свободного сальдо (`68.90`), резерва предстоящих платежей (`68.90.R` с авторасформированием **`RESERVE_CANCEL_ON_ARREARS`** при недоимке по п. 8 ст. 45 / ст. 78 НК РФ) и камерального ожидания возмещения НДС / уточнёнок к уменьшению (**`68.90.P`**, `ACCEPTED_CAMERAL_PENDING` подп. 3.1 п. 5 ст. 11.3 НК РФ, исключённый из `free_cash_b0`), версионирование строк уведомлений `ens_notification_line` (`КНД 1110355`), кусочно-ступенчатый расчёт пеней по FIFO-траншам **`ens_arrears_tranche`** (`EnsPenaltyEngine`, п. 4 и п. 5.1 ст. 75 НК РФ) и 4-проходная сверка `EnsReconciliationEngine` по XML-справкам `КНД 1160082` + `КНД 1120502`.
