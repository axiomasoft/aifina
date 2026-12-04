# Домен 02: Налоги РФ 2026–2029, контур ФСБУ, Regulatory Cloud (.atcp v2), ТКС и автосверка ЕНС

> **Статус:** `Frozen Wave 2 Domain Specification (Locked to ADR-025 .. ADR-032)`
> **Замороженные решения:** [DECISIONS.md](../DECISIONS.md), [01-platform-stack-rust-and-3-contours.md](../decisions/01-platform-stack-rust-and-3-contours.md) (`ADR-001..005`), [03-metadata-ledger-and-zero-reposting.md](../decisions/03-metadata-ledger-and-zero-reposting.md) (`ADR-018..024`), [04-tax-fsbu-regcloud-and-ens.md](../decisions/04-tax-fsbu-regcloud-and-ens.md) (`ADR-025..032`).
> **Сквозные спецификации:** [S01-database-schema-parity-and-rls-matrix.md](../specs/S01-database-schema-parity-and-rls-matrix.md), [S02-e2e-accounting-tax-and-ecosystem-flows.md](../specs/S02-e2e-accounting-tax-and-ecosystem-flows.md), [S03-contracts-rest-wire-mcp-atcp-and-finbridge.md](../specs/S03-contracts-rest-wire-mcp-atcp-and-finbridge.md), [S05-formal-invariants-golden-tax-and-upstream-prs.md](../specs/S05-formal-invariants-golden-tax-and-upstream-prs.md).
> **Статические гейты:** `AxiomaNoTaxLiterals`, `AxiomaNoDoubleMoney`, `AxiomaNoTemporalUpdate`, `P9 (Zero Code in .atcp)`, `INV-REGC-9`, `FORCE ROW LEVEL SECURITY`.

Спецификация определяет архитектуру налогового ядра РФ `2026–2029` гг. (НДС `22%`, УСН `20 млн ₽` + НДС `5%/7%` и решётка КУДиР, ОСНО `25%`, АУСН `8%/20%`, ПСН `20M -> 15M -> 10M`, Туристический налог), полного контура ФСБУ `2025–2027` без `float`, пакетов **`.atcp` v2** (`Regulatory Cloud`), шлюза **`TaxSubmissionPort`** и трёхсубсчётной модели **ЕНС (`68.90` / `68.90.R` / `68.90.P`)**.

---

## §1. Владение модулей и закон `Rules-as-Data`

| Пакет / Компонент | Живые сигнатуры `erp-sdk` и целевые сервисы | Зона исключительного владения |
| :--- | :--- | :--- |
| **`packages/axioma_tax`** (`[EXISTING SDK]` + `[UPSTREAM PR]`) | `TaxRuleResolver`, `LruRulesetCache`, `FactDates`, `TaxFacts` (`+taxPointDateOverride`), `Applicability`, `Formula` (`PercentOfBase`, `BracketApply`, `SubtractDeduction`, `MinCap`, `MaxCap`, `MultiplyParam`), `MarginalSchedule`, `SwitchSchedule`, `SplitBaseSchedule`, `JurisdictionIndex`, `Rounding` (`RoundingScope.perPayerPeriod`), `PayerStateRepository` (`tax_payer_state`), `TaxCalculationRepository` (`tax_calculation`, `tax_calc_step`), `TaxSchemaModule`, `RefTaxSchemaModule` | Темпоральный резолвинг правил по иерархии юрисдикций (`РФ -> Субъект -> Муниципалитет ОКТМО`), исполнение шкал и формул без `float`, самостабилизирующееся округление нарастающим итогом и трасса расчёта `EvaluationTrace`. |
| **`packages/axioma_regcontent`** (`[EXISTING SDK]` + `[UPSTREAM PR]`) | `BoundedZipReader`, `ParserLimits`, `ContentManifest`, `ContentPackParser`, `PayloadValidator`, `TufVerifier`, `RegulatoryClient`, `RegulatorySubscriptions`, `RegcSchemaModule` (`regc_package`, `regc_coa_template`, `regc_apply_log`, `regc_tuf_state`, `regc_channel_subscription`) | Приём недоверенных архивов `.atcp` v2, криптопроверка подписей TUF `Ed25519` (онлайн и Air-Gap `.atcp-bundle`), композиция `federal_base` + `regional_overlay` и атомарная установка с прогоном `golden_tests` внутри `SAVEPOINT`. |
| **`packages/aifina_tax_ru`** (`[NEW]` прикладной пакет: `tax-statutory-ru` + `fixed-assets-lease`) | `VatBookService`, `SeparateVatService`, `FiscalToInvoiceReconciler`, `UsnKudirLotEngine`, `AusnBankMarkupService`, `TouristTaxCalculator`, `AssetRevisionService`, `LeaseDiscountingEngine`, `InventoryFsbu28Service`, `BfoFsbu4Generator`, `DeclarativeXmlEngine`, `KsAstEvaluator`, `VatDemandExplanationBuilder`, `EnsCalendarEngine`, `EnsReconciliationEngine` | Регистры НДС № 1137, партионная решётка КУДиР УСН 15%, патенты ПСН, графики ФСБУ 6/14/25/26/28, БФО ФСБУ 4/2023, сборка XML отчётности, проверка КС ФНС и 4-проходная автосверка ЕНС. |
| **`crates/aifina-xml-xsd`** (`[NEW]` Rust Edition 2024, `rustc 1.99.1`, `quick-xml 0.37`, `encoding_rs 0.8`, `calamine =0.26.1`) | Вызывается через FFI (`crates/aifina-ffi` `libaifina_rs`, `aifina_rs_validate_xml_xsd` / `0x0201` с `catch_unwind`) в Desktop/On-Prem и через `crates/aifina-sidecar` (`Axum 0.8` + `bwrap --unshare-net --tmpfs /run`) в Cloud SaaS | Потоковая перекодировка `UTF-8 <-> windows-1251`, проверка типов ГНИВЦ (`N(19.2)`, `T(=20)`), масок `@ИдФайл` и XSD-схем ФНС/СФР/ЭДО за `2..8 мс` (`0%` налоговой логики и `0%` вычисления `KsRuleAst` в Rust). |
| **`TaxSubmissionPort`** (`packages/aifina_ports` + адаптеры в `aifina_tax_ru`) | `AstralPlatformAdapter`, `KonturExternAdapter`, `StandaloneXmlPdf417Adapter` + таблицы `tks_docflow`, `tks_demand` поверх ГОСТ-шлюза `Proxyma` и `Vaulter` | Юридически чистая сдача ТКС по ПП РФ № 313 (`0` клиентских закрытых ключей на сервере SaaS), поддержка МЧД 5.03 / 003 / СФР 2.0 и сторожевые таймеры требований ФНС. |

**Закон `Rules-as-Data` (`AxiomaNoTaxLiterals`), пиннинг `D58` и `INV-REGC-9`:** в коде Dart и Rust запрещены любые зашитые налоговые ставки, лимиты доходов, дефляторы, МРОТ, ЕПБ, 20-значные КБК, КВО и переходные даты — 100% нормативных величин поставляется в `.atcp` v2. При проведении первички `VatCalculator` через `_PinnedPort` фиксирует сработавший `rule_version_id` в `tax_calculation_id` строки проводки (`D58`), защищая историю от мутаций при обновлении пакетов. После истечения подписки `Regulatory Cloud` ранее установленные пакеты `.atcp` работают бессрочно (`INV-REGC-9`, экспорт маркируется информационным флагом `exported_stale_pack`).

### Реестр таблиц налогового, ФСБУ, ТКС и ЕНС контуров

Все таблицы подчиняются `DdlPolicy` (`org_id`, `Ulid`, `FORCE ROW LEVEL SECURITY`, полный DDL — в [03-tax-fsbu-ens-bank-and-edo-tables.md](../specs/ddl/03-tax-fsbu-ens-bank-and-edo-tables.md)):

| Контур | Живые таблицы `erp-sdk` | Целевые таблицы расширения `aifina_tax_ru` |
| :--- | :--- | :--- |
| **Ядро `axioma_tax` / `regcontent`** | `tax_tax`, `tax_regime`, `tax_rule`, `tax_rate_schedule`, `tax_bracket`, `tax_payer_state`, `tax_calculation`, `tax_calc_step`, `tax_deadline_rule`, `tax_obligation`, `ref_index_coefficient`, `ref_activity_set`, `ref_production_calendar`, `regc_package`, `regc_coa_template`, `regc_apply_log`, `regc_tuf_state`, `regc_channel_subscription` | `tax_declaration_snapshot`, `tax_declaration_file`, `tax_ks_finding` |
| **НДС, УСН, ПСН** | — | `tax_vat_sales_book_line`, `tax_vat_purchase_book_line`, `tax_vat_book_line_rate`, `tax_vat_invoice_journal`, `tax_vat_advance_ledger`, `tax_vat_deduction_cap`, `tax_vat_170_proportion_snap`, `tax_usn_goods_lot`, `tax_usn_lot_event`, `tax_usn_kudir_lot_lattice`, `tax_usn_kudir_entry`, `tax_patent_registry` |
| **ФСБУ 6/14/25/28** | `rpt_definition`, `rpt_definition_line`, `rpt_definition_mapping` (`RptSchemaModule`) | `fa_asset`, `fa_asset_revision`, `fa_depreciation_entry`, `fa_nu_depreciation_pool`, `fa_lease_contract`, `fa_lease_schedule_line`, `inv_stocktake_act`, `inv_stocktake_line` |
| **ТКС и ЕНС** | — | `tks_docflow`, `tks_demand`, `ens_ledger_6890`, `ens_notification_line`, `ens_arrears_tranche`, `ens_reconciliation_run`, `ens_discrepancy_item` |

---

## §2. НДС РФ 2026+ (425-ФЗ 22%, ПП № 26 строка 5б, переход 2025↔2026, правило 5%, агент и XSD 5.12 — `ADR-025`)

1. **Сетка ставок 425-ФЗ и сходимость ККТ ФФД 1.2 с УПД 5.03:**
   - С `2026-01-01` (425-ФЗ) действуют ставки `22%`, `22/122`, `10%`, `10/110`, `0%` и спецставки УСН `5%`, `7%`, `5/105`, `7/107` (архивные `20%`, `20/120`, `18%` закрыты `valid_to = '2026-01-01'`). Расчётная ставка `22/122` исполняется одной рациональной операцией в `BigInt`: `divRounded(BigInt.from(gross_minor) * BigInt.from(22), BigInt.from(122), RoundingMode.halfUp)`.
   - В `RuFfdPreparer` (`packages/axioma_fiscal`, Приказ ФНС № ЕД-7-20/1050@) тег `1199` передаёт коды `7` (`5%`), `8` (`7%`), `9` (`5/105`), `10` (`7/107`), `11` (`22%`), `12` (`22/122`). `FiscalToInvoiceReconciler` в рознице B2C (КВО `26`) переносит точный итог тега `1200`, а в сводных B2B УПД допускает расхождение построчного округления `ABS(VAT_receipt - VAT_upd) <= N_lines` коп. без чека коррекции. В Книгах № 1137 (`tax_vat_sales_book_line`, `tax_vat_purchase_book_line`, `tax_vat_invoice_journal`) учёт ведётся в копейках, а разница округления Раздела 3 до полных рублей (`<= 50` коп., п. 6 ст. 52 НК РФ) списывается на `91.01/91.02`.
2. **ПП РФ от 23.01.2026 № 26 (с `2026-04-01`) и матрица перехода `2025 <-> 2026`:**
   - Партионный регистр авансов `tax_vat_advance_ledger` (`RECEIVED_76AV` / `ISSUED_76VA`) при зачёте предоплаты автоматически записывает номера и даты всех зачтённых авансовых СФ в **строку 5б** СФ (и элемент `СопрДокФХЖ` XML УПД 5.03) и в **графу 11а** Книги продаж (КВО `01`), а реквизиты отгрузочного СФ — в **графу 7а** Книги покупок продавца при вычете с `76.АВ` (КВО `22`). Для ИП в СФ выводятся ОГРНИП и дата его присвоения.
   - **Переход `2025 <-> 2026` (Письма ФНС № СД-4-3/11802@ и № СД-4-3/20667@):**
     - *Аванс 2025 (`20/120`) + доплата `2%` НДС в 2026 г. до отгрузки:* доплата квалифицируется как `RATE_TOPUP_2026` (КСФ к авансовому СФ 2025 г., `Дт 76.АВ Кт 68.02 = +Delta_V`, КВО `02`); при отгрузке в 2026 г. начисляется `22%` и вычитается вся сумма `V_2025 + Delta_V` в `0`.
     - *Аванс 2025 (`20/120`) + отгрузка в 2026 г. без доплаты:* из твёрдой цены выделяется `22/122`, а с `76.АВ` вычитается ровно фактически исчисленный в 2025 г. остаток `V_2025` (`0` зависших копеек).
     - *Возврат / УКД / ИСФ в 2026 г. к отгрузке 2025 г.:* через `TaxFacts.taxPointDateOverride = shipment_date_2025` резолвится ставка **`20%`**, а восстановление НДС у покупателя отражается в новых **графах 14а и 17а** Книги продаж.
3. **Запрет дробления ОС/НМА, правило 5% в `ppm`, налоговый агент и XSD 5.12:**
   - Субсчета `19.01` (ОС) и `19.02` (НМА) несут флаг `no_partial_split = true` (`ERR_VAT_OS_PARTIAL_DEDUCTION_FORBIDDEN`), а по `19.03`/`19.04` регистр потолка вычета **`tax_vat_deduction_cap`** (`SUM(claimed_vat_minor) <= invoice_vat_minor`) блокирует повторный или превышающий 100% вычет в 3-летнем окне п. 1.1 ст. 172 НК РФ; многоставочные СФ хранят разрез ставок в **`tax_vat_book_line_rate`** и массив `kvo_codes[]`. По `76.АВ`, `76.ВА`, `76.НА` и УКД перенос на 3 года запрещён.
   - **Раздельный учёт ст. 170 НК РФ (`SeparateVatService`, WORM-снимок `tax_vat_170_proportion_snap`):** доля необлагаемых расходов считается в миллионных долях `R_exp_ppm = divRounded((Exp_direct_exempt + Exp_shared_exempt) * 1_000_000, Exp_total, RoundingMode.halfUp)`. При `R_exp_ppm <= 50_000` (барьер **5%** соблюдён) 100% пула `MIXED` (`19.03/19.04`) идёт к вычету в `68.02`; при `R_exp_ppm > 50_000` пул делится через `MoneyAllocation` по доле облагаемой и необлагаемой выручки без НДС, а невозмещаемая часть списывается квартальной `Cost Adjustment Entry` (`Дт 20/26/44/41/08 Кт 19.xx`), где на счетах `20/26/44` выставляется `nu_amount_minor = base_amount_minor` с `tax_diff_code = 'VAT_NON_RECOVERABLE_170'` (пп. 1 п. 2 ст. 170 НК РФ).
   - **Налоговый агент (ст. 161, 174.2 НК РФ, вкл. УСН) и КВО `01..61`:** аренда госимущества и услуги/ПО иностранцев проводятся через `76.НА` / `68.32` по `dateBasis = 'payment'` (КВО `06`, вычет эл. услуг — КВО `45`); сырые шкуры, лом, макулатура и медные полуфабрикаты (п. 8 ст. 161 НК РФ) — по авансам и отгрузке по ставке продавца с парными КВО `41..44` и `58..61` (операции ВСМ — КВО `52..55`). Декларация НДС **КНД 1151001 v5.12** эмиттируется многофайловым маппингом `files[]` (`MAIN_NO_NDS` + `NO_NDS.8..12`) с автовычислением `ПризнСвед = 0/1` (`priznSvedSource: diff_against_base_snapshot`).

---

## §3. УСН 2026–2029 (20М + КУДиР), ОСНО 25%, АУСН, ПСН и Турналог (`ADR-026`, `ADR-027`)

### 3.1. Пороги УСН 2026–2029 (`425-ФЗ` и `228-ФЗ`), НДС 5%/7% и коммутативная решётка КУДиР 3 условий

1. **Автомат лимитов и ставок УСН (`SwitchSchedule` + `ref_index_coefficient`):**
   - Порог освобождения от НДС по ст. 145 НК РФ для УСН на уровне **`20,00 млн ₽`** с `01.01.2026` установлен **Федеральным законом от 28.11.2025 № 425-ФЗ** (в ред. изменений к `176-ФЗ от 12.07.2024`), а **Федеральный закон от 04.07.2026 № 228-ФЗ** заморозил порог **`20,00 млн ₽`** на **`2027–2029` гг.** (не индексируется дефлятором; снижение перенесено до `15 млн ₽` в 2030 г. и `10 млн ₽` с 2031 г., что гарантирует строгую хронологическую достоверность ссылок `legalProvenance` как для пакетов `.atcp` весны 2026 г., так и для пакетов после 04.07.2026).
   - Коридоры спецставок с учётом дефлятора УСН (`1.090` в 2026 г., `1.153` в 2027 г.): **`5%`** — свыше `20,00` до **`272,50 млн ₽`** (`288,25 млн ₽` в 2027 г.); **`7%`** и предел права на УСН — до **`490,50 млн ₽`** (`518,85 млн ₽` в 2027 г., ОС `<= 218,0` / `230,6 млн ₽`, штат `<= 130` чел.).
   - Якоря переходов: пробой `20 млн ₽` или `272,5 млн ₽` переключает ставку с **`NEXT_MONTH_START`** (`TemporalRepository.supersede()`); пробой `490,5 млн ₽` переводит на ОСНО `22%` с **`CURRENT_MONTH_START`** (выпуск ИСФ с 1-го числа месяца нарушения без мутации прошлых проводок). Спецставка `5%/7%` удерживается **12 последовательных кварталов**, но впервые перешедшие в 2026+ г. вправе однократно перейти на `22%` со следующего квартала в течение первых **4 кварталов** (425-ФЗ, `special_vat_quarters_elapsed` в `tax_payer_state`).
   - Региональные ставки УСН (`1..6%` / `5..15%`) проверяются по Перечню Правительства РФ № 4176-р и 3-летнему антимиграционному карантину при переезде (п. 2 ст. 346.21 НК РФ). Фиксированные взносы ИП (`57 390 ₽` в 2026 г., `61 154 ₽` в 2027 г.) уменьшают УСН 6% по начислению, а взнос `1%` свыше `300 000 ₽` ведётся через остаток `ip_1pct_unclaimed_minor`.

2. **Коммутативная `BigInt`-решётка 3 условий КУДиР УСН 15% (`tax_usn_lot_event -> tax_usn_kudir_lot_lattice`, 0 перепроведений):**
   - В `tax_usn_goods_lot` фиксируются базовые параметры прихода (`Q_rec`, `C_net`, `V_in`, `G_tot = C_net + V_in`), а append-only поток событий **`tax_usn_lot_event`** порождает иммутабельные ревизии **`tax_usn_kudir_lot_lattice`** (`lattice_rev`, `0 UPDATE`), отслеживая `P_eff = min(P_cum, G_tot)`, `S_net = max(0, S_sold - S_returned)` и некомпенсируемое списание недостач `Q_written_off` (`S_net + Q_written_off <= Q_rec`).
   - Накопленный признанный расход вычисляется по минимуму долей `alpha_k = min(P_eff / G_tot, S_net / Q_rec)` через **точное перекрёстное сравнение в `BigInt`**:
     - если `BigInt.from(P_eff) * BigInt.from(Q_rec) <= BigInt.from(G_tot) * BigInt.from(S_net)` (лимитирует оплата поставщику):
       `R_net = divRounded(C_net * P_eff, G_tot, RoundingMode.halfUp)`, `R_vat = divRounded(V_in * P_eff, G_tot, RoundingMode.halfUp)`;
     - иначе (лимитирует реализация покупателям):
       `R_net = divRounded(C_net * S_net, Q_rec, RoundingMode.halfUp)`, `R_vat = divRounded(V_in * S_net, Q_rec, RoundingMode.halfUp)`.
   - В Графу 5 `tax_usn_kudir_entry` датой события публикуются знаковые телескопические дельты `Delta_net = R_net - R_net_prev` и `Delta_vat = R_vat - R_vat_prev` (**двумя раздельными строками** при `SEPARATE_KUDIR_LINE`: `GOODS_COST` пп. 23 и `INPUT_VAT` пп. 8 п. 1 ст. 346.16 НК РФ), включая отрицательные дельты при ретро-скидках поставщика (`LOT_COST_ADJUST_RETRO`) и возвратах покупателей (`BUYER_RETURN`).
   - **Разрез при смене режима НДС (`LOT_VAT_REGIME_CUT`, п. 8 ст. 145 / п. 6 ст. 346.25 НК РФ):** при переходе с освобождения ст. 145 (или со ставок `5%/7%`) на ставку **`22%`** остаток непризнанного входного НДС по нереализованным товарам `V_in - R_vat_prev` атомарно вырезается из `V_in` и переносится в `19.03 -> 68.02` (Книга покупок), исключая двойной вычет в КУДиР и НДС; при переходе на спецставки **`5%` / `7%`** входной НДС остаётся в `V_in` для признания в КУДиР.

### 3.2. ОСНО 25%, АУСН 8%/20%, ПСН (`20М -> 15М -> 10М`) и Туристический налог (`ADR-027`)

- **ОСНО 25%:** эмиссии `8%` ФБ + `17%` РБ (аккредитованные ИТ — `5%` ФБ + `0%` РБ), амортизационная премия `10%/30%`, лимит переноса убытков прошлых лет **`<= 50%`** текущей базы по `2030-12-31` (п. 2.1 ст. 283 НК РФ) и распределение региональной базы по обособленным подразделениям (Прил. 5 к Листу 02 `1151006` v5.13/5.14) методом Хамильтона.
- **АУСН (`8%` Доходы / `20%` Д-Р, мин. `3%`, лимит `60 млн ₽`, без НДС и с взносами `0%` кроме фикс. травматизма СФР):** `AusnBankMarkupService` классифицирует банковские операции и чеки и передаёт подтверждённую разметку по OpenAPI уполномоченных банков через ГОСТ-шлюз `Proxyma` **строго до `7-го` числа следующего месяца**, сверяя расчёт ФНС к `15-му` числу и формируя уплату до `25-го` числа.
- **ПСН (`6%` ПВД, `tax_patent_registry`):** в отличие от УСН, кросс-лимит кассовых доходов **УСН + ПСН** по п. 6 ст. 346.45 НК РФ снижается ступенчато: **`<= 20,00 млн ₽`** в 2026 г., **`<= 15,00 млн ₽`** в 2027 г. (включая проверку по итогам 2026 г.!) и **`<= 10,00 млн ₽`** с 2028 г. При пробое патент переходит в `LOST_RIGHT_RETRO_USN` с ретро-пересчётом по УСН с `PATENT_START` и зачётом уплаченной стоимости патента.
- **Туристический налог (гл. 33.1 НК РФ, `КНД 1153008`) и 4-статусный реестр покрытия территорий `catalogs/coverage_registry.json` (`TerritoryTaxCoverageState`):** по каждой паре `(taxCode, regionOrOktmo, validRange)` проверяется статус покрытия: (1) `VERIFIED_NOT_INTRODUCED` (`0 ₽` с подтверждённым НПА); (2) `VERIFIED_RATE_ACTIVE` — расчёт по муниципальной ставке `r_mun_bps` оверлея `.atcp` (`<= 2%` в 2026, `<= 3%` в 2027, `<= 4%` в 2028, `<= 5%` с 2029) от цены проживания без НДС с нижним порогом **`100 ₽/сутки`**, где даже при муниципальной ставке `munRateBps = 0` (`0%`) начисляется минимальный налог `10_000 * N_days` коп. по ст. 418.7 НК РФ и Письму ФНС России **`№ ЕА-4-3/1451@`**: `max(divRounded((G_stay - V_stay) * r_mun_bps, 10000, halfUp), 10_000 * N_days)`; (3) `CONDITIONAL_EXEMPTION` — облачный предикат условия отделён от локальных подтверждений организации (документы льготных категорий гостей ст. 418.4 НК РФ хранятся только в БД тенанта без передачи первички в `RegCloud`); (4) `UNVERIFIED_NO_PACK_COVERAGE` — детерминированный `fail-closed` отказ только по непокрытому налогу с показом ОКТМО и маршрута запроса методологу (**строго без тихого `0 ₽`**). По имущественным налогам ЮЛ с `2027-01-01` ведётся проверочное начисление под сроки `28.05 / 28.08 / 28.11 / 28.03` со сверкой Сообщений ФНС.

---

## §4. Полный контур ФСБУ 2025–2027 без `float` (`ADR-028`)

1. **ФСБУ 6/2020, 26/2020 и 14/2022 (`fa_asset`, `fa_asset_revision`, `fa_depreciation_entry`, `fa_nu_depreciation_pool`):**
   - Капвложения на счёте `08` ведутся в разрезе статьи `cip_cost_item_08`. Малоценные объекты ниже лимита УП БУ списываются в расходы периода с забалансовым контролем через `000.OB`, а в НУ (> `100 000 ₽`) поддерживаются как линейный пообъектный метод, так и **нелинейные амортизационные пулы групп 1–10** (`fa_nu_depreciation_pool`, ст. 259.2 НК РФ).
   - Дооценка отражается на счёте **`83`** (`oci_83`), накопленное обесценение IAS 36 — обособленно от амортизации на субсчетах **`02.03` / `05.03`** (п. 38–40 ФСБУ 6/2020). Ежегодный пересмотр СПИ, `S_salv`, модернизации и обесценения закрывает ревизию через `supersede()` и открывает перспективную ревизию `r + 1` без пересчёта прошлых месяцев; внутри ревизии амортизация `divRounded(max(0, NBV_curr - S_salv), M_rem, halfUp)` телескопически сходится в `S_salv` до `0` копеек.
2. **ФСБУ 25/2018 (`LeaseDiscountingEngine` на `Decimal`, `0 float`, во всех тарифах):**
   - Три режима в `fa_lease_contract` + `fa_lease_schedule_line`: `SHORT_OR_LOW_VALUE_EXPENSE` (счёт `001`), `PPA_UNDISCOUNTED_SME` (п. 14 ФСБУ 25) и `FULL_DISCOUNTED`.
   - Дисконтирование выполняется на `decimal: ^3.2.4` (34 значащих разряда, `MONTHLY_NOMINAL`, `DAILY_ACT_365` или Ньютон-Рафсон `XIRR_EXACT`): `OA_0 = SUM_{t=1..N} roundHalfUp(P_net_t / (1 + i_period)^t)`, `PPA_0 (01.03) = OA_0 + Adv_pre + Direct_costs + Restoration_96`.
   - Субсчета `76.07`: `Кт 76.07.1` (валовый долг с НДС), `Дт 76.07.5` (неамортизированный дисконт), `Дт 76.07.9` (будущий НДС), чистое обязательство `OA_net = Кт 76.07.1 - Дт 76.07.5 - Дт 76.07.9`; на последнем шаге `N` субсчета закрываются строго в `0` коп. При модификации договора (п. 21 ФСБУ 25) открывается `revision_seq + 1` без перепроведения закрытых месяцев: при сужении объёма аренды пропорциональное списание ППА (`01.03`) и `OA_old` признаёт прибыль/убыток частичного прекращения на **`91.01` / `91.02`**, а оставшаяся дельта корректирует `01.03 <-> 76.07.1`.
3. **ФСБУ 28/2023 (Инвентаризация), ФСБУ 5/2019, ФСБУ 27/2021 и ФСБУ 4/2023 (БФО ГИР БО):**
   - `InventoryFsbu28Service`: (1) зачёт пересортицы `Дт 41 Кт 41` только в `RSBU` (в НУ полный доход по излишку п. 20 ст. 250 НК РФ), (2) оприходование излишков, (3) нормы естественной убыли из `.atcp` строго к остатку после пересортицы, (4) `restoreVatOnShortage = false` по умолчанию (ВАС РФ № 3943/11). Резерв обесценения запасов ведётся на счёте `14` (ФСБУ 5), скан-образы первички — в `Vaulter` под `Legal Hold` (ФСБУ 27).
   - `BfoFsbu4Generator` (ред. Приказа Минфина № 159н, формат **XSD 5.11** `КНД 0710099`): строит Баланс, ОФР (`2420`, `2530`), ОИК (`3201`) и ОДДС (`4114`) через `SemanticQuery {statutory_safe: true}`, классифицирует капекс-авансы за минусом `76.ВА` во внеоборотные активы (`1150`/`1110`), переносит 12-месячную долю `67` и `76.07` в краткосрочные обязательства, округляет отрицательные и вычитаемые строки правилом **`HALF_AWAY_FROM_ZERO`** через евклидово деление `sign(x) * floor((abs(x) + 50_000) / 100_000)` и балансирует иерархию сверху вниз (`Top-Down Tree Largest-Remainder`) при жёсткой заморозке якорей `1250 == 4500 ОДДС` (`fin_cash_scope`), `1300 == 3300 ОИК` и `Δ1370 == 2400 - дивиденды`.

---

## §5. Контейнер `.atcp` v2, валидатор `aifina-xml-xsd` и конвейер `Law Watch Agent` (`ADR-029`, `ADR-030`)

1. **Ацикличная спецификация `.atcp` v2 (`contentPackVersion: 2`), закон `P9`, `parentBaseVersionRange` и `revocationAdvisory`:**
   - Потоковый `BoundedZipReader` (`<= 16 МБ` сжатый, `<= 64 МБ` в RAM, `<= 2048` файлов, глубина AST `<= 24`) принимает **исключительно** белый список расширений **`{.json, .xsd, .typ, .ttf, .otf}`**: RFC 8785 JCS `.json`, `.xsd` без внешних импортов/XXE, декларативные шаблоны `Typst 0.15.1` `.typ` (`PackagePolicy::deny_all()`) и шрифты `.ttf`/`.otf`; любой код, скрипт или WASM отвергается с `ContentPackRejected` (**закон `P9`**). Внутренний архив `.atcp` и его `manifest.json` ацикличны (**не содержат `tuf/` и `tufRoleDigests`** — подписи TUF живут во внешнем `.atcp-bundle` / TUF-репозитории и подписывают готовый файл `.atcp`). Композиция делится на `federal_base` (`ru-federal-{year}`) и региональные оверлеи `regional_overlay` (`ru-reg-{code}-{year}`, обязанные декларировать совместимый диапазон **`parentBaseVersionRange`** и заполнять только слоты `extensionSlots`).
   - **4-случайная матрица версий и мягкий отзыв (`0 DELETE` в `regc_package`):** `ver > installed` устанавливается внутри `SAVEPOINT`; повторная доставка `ver == installed` с тем же `SHA-256` возвращает идемпотентный **`noopAlreadyInstalled`**; несовпадение `SHA-256` или `ver < installed` отвергается. При отзыве ошибочной нормы ранее установленные строки `regc_package` никогда не удаляются (`0 DELETE`), а пакет `N+1` несёт блок **`revocationAdvisory`** (`revokesVersions`, `reasonRu`, `affectedSlotOrFormIds`, `remediationAction`), сохраняя неизменность сданных WORM-снимков **`tax_declaration_snapshot`** (расширенных `knowledge_at`, `installed_at`, хешами базового и регионального `.atcp`, версиями формы/XSD/КС и `input_facts_hash`).
   - **5 слоёв пакета:** (1) `tax_rules/schedules/*.json` (НДФЛ 5 ступ. `13..22%` + РК/СН `13..15%`, РСВ `30%/15.1%/7.6%` с `1.5 МРОТ = 40 639,50 ₽` и ЕПБ `2 979 000` / `3 311 000 ₽`, `SwitchSchedule`, `ens_penalty_rate_schedule`); (2) `catalogs/*.json` (включая **`catalogs/coverage_registry.json`**), `calendars/*.json` (план 94н, КБК № 70н, ОКТМО ГАР, 54 ОКВЭД2 МСП № 4125-р, КВО `01..61`, коды НДФЛ ЕД-1-11/360@ с `01.01.2027`, календарь ПП № 1466/1187); (3) `forms/{agency}/{knd}_{vers}/mapping.json`, `print_pdf417.json`, `schemas/{agency}/*.xsd`, `templates/typst/*.typ`, `fonts/*.{ttf,otf}` с поддержкой **многофайловых деклараций `files[]`** (`atcp-v2-xsd-mapping.schema.json`: НДС `1151001` v5.12 `MAIN_NO_NDS` + `NO_NDS.8..12` с `priznSvedSource: diff_against_base_snapshot`, УСН `1152017` v5.08/5.09, Прибыль `1151006` v5.13/5.14, 6-НДФЛ `1151100`, РСВ `1151111` v5.08, ЕНП `1110355` v5.03, БФО `0710099` v5.11, ЕФС-1, Росстат `metaForm`); (4) `ks_rules/*_ks.json` — тотальный `O(N)` AST **`KsRuleAst`** поверх `AxfExpr` с кванторами и операторами (`for_each_row`, `for_each_group`, `group_sum`, `row_field`, `cell`, `sum_rows`, `peer_cell`, `prev_period`, `period_shift`, `period_map`, `catalog_lookup`, `docflow_exists`, `mul_ratio`), исполняемый **исключительно в Dart в копейках (`int64` minor units, где `FULL_RUB_HALF_UP -> roundHalfUp(minor, 100) * 100`)** с записью находок в `tax_ks_finding` и триггерным гейтом `ks_critical_refusal_count` на `tax_declaration_snapshot` (`filing_unit_key`); (5) `golden_tests/*.json` (**270+ векторов**, прогоняемых внутри транзакционного **`SAVEPOINT`** при установке в `RegulatoryClient` — откат при расхождении `>= 1` коп.). Сгенерированный XML (`windows-1251` в `tax_declaration_file`) структурно валидируется офлайн нативным Rust-крейтом **`crates/aifina-xml-xsd`** (`aifina_rs_validate_xml_xsd`, `0%` логики КС в Rust).

```json
{
  "contentPackVersion": 2,
  "packId": "ru-federal-2026",
  "packKind": "federal_base",
  "extensionSlots": [
    "usn.regional_reduced_rates_art346_20",
    "psn.regional_potential_income",
    "tourist_tax.municipal_rates"
  ],
  "sampleKsRule": {
    "ksId": "KS-ENP-1110355-NO-RSV-M3",
    "normRef": "Приказ ФНС России № ЕД-7-15/19@",
    "severity": "critical_refusal",
    "assert": {
      "op": "for_each_row",
      "section": "UVED_ROWS",
      "where": {
        "op": "eq",
        "left": {
          "op": "catalog_lookup",
          "catalog": "kbk",
          "keyExpr": { "op": "row_field", "field": "kbk" },
          "attr": "taxKind"
        },
        "right": { "op": "const_str", "value": "INSURANCE_UNIFIED" }
      },
      "assert": {
        "op": "and",
        "args": [
          {
            "op": "not",
            "arg": {
              "op": "in_set",
              "expr": { "op": "row_field", "field": "period_code" },
              "values": ["21/03", "31/03", "33/03", "34/03"]
            }
          },
          {
            "op": "not",
            "arg": {
              "op": "docflow_exists",
              "knd": "1151111",
              "periodKeyExpr": {
                "op": "period_map",
                "fn": "ens_window_to_rsv_period",
                "arg": { "op": "row_field", "field": "period_code" }
              },
              "states": ["SENT_PDO", "ACCEPTED_BY_FNS", "ENTERED_AIS_NALOG3"]
            }
          }
        ]
      }
    },
    "toleranceMinor": "0",
    "messageRu": "Запрещена подача Уведомления ЕНП КНД 1110355 по страховым взносам за 3-й месяц квартала либо после отправки расчёта РСВ."
  }
}
```

2. **Clean-Room конвейер `Law Watch Agent` (`services/axioma_regcloud`, `ADR-030`):**

```mermaid
flowchart LR
    S1["1. 6 Госканалов ст. 1259 ГК (pravo.gov, sozd.duma, regulation, СФНД, СФР, ФИАС)"]
    S2["2. Атомарный Diff + Отсылки KnowKit (REQUIRE_EXCLUSION_PAIR_TEST)"]
    S3["3. Ст. 5 НК РФ + Extractor LLM != Adversarial Verifier LLM"]
    S4["4. bwrap P9 + aifina-xml-xsd + 500-Profile Shadow Polygon"]
    S5["5. Side-by-Side HITL (Queues A/B/C, 1.5 FTE / 152 ч)"]
    S6["6. YubiKey Ed25519 TUF (1-of-2 -> 2-of-3) + Air-Gap .atcp-bundle"]

    S1 --> S2 --> S3 --> S4 --> S5 --> S6
```

   Домены коммерческих СПС заблокированы на `Proxyma`; сбор идёт только из 6 официальных госканалов РФ. Изолированные семейства моделей (`Extractor != Adversarial Verifier`) синтезируют патч и встречные граничные тесты, которые проверяются на **500 синтетических профилях** в `bwrap --unshare-net`, проходят `Side-by-Side HITL` (circuit-breaker при `> 5%` отказов) и подписываются на аппаратных `YubiKey 5 FIPS (Ed25519)` (`root 2-of-3`, `targets 1-of-2 -> 2-of-3`, офлайн-профиль `OfflineBundleTufVerification` `.atcp-bundle` с персистентными часами **`TrustedImportClock` / `MonotonicClockGuard`**, `90`-дневным окном пригодности носителя, индикатором «Проверено `<дата>`», защитой от rollback в `regc_tuf_state` и `RetroactiveImpactAnalyzer` по п. 4 ст. 5 НК РФ).

---

## §6. Сдача ТКС (`TaxSubmissionPort`) и Единый налоговый счёт ЕНС (`ADR-031`, `ADR-032`)

### 6.1. Шлюз `TaxSubmissionPort`, периметр ПП РФ № 313, МЧД и таймеры `6 + 5/10` раб. дней

1. **Три адаптера `M1` и триггер 20 000 юрлиц:** `AstralPlatformAdapter` (Primary OEM `Astral.Platform`, ГОСТ mTLS через `Proxyma`, long-polling), `KonturExternAdapter` (Failover REST API v1.1) и `StandaloneXmlPdf417Adapter` (офлайн XML `windows-1251` + бланки `PDF417` на `Typst`). Порог запуска собственной аккредитации оператора ЭДО/ТКС и покупки HSM зафиксирован на **20 000 платящих организаций с модулем отчётности**.
2. **ПП РФ № 313 и МЧД 2026+:** в `Cloud SaaS` сервер вычисляет открытый XML и дайджест ГОСТ Р 34.11-2012, никогда не касаясь закрытых ключей клиентов (подписание откреплённой УКЭП и расшифровка контейнеров ТКС v7.3 идут на клиенте либо в `КриптоПро DSS` спецоператора / «Госключе»; в `On-Prem` — локально для собственных нужд по п. 25 ПП № 313). Поддерживаются **МЧД ФНС 5.03** (и `5.02`), **МЧД 003 (`EMCHD_1`)** и **МЧД СФР 2.0**.
3. **Квитанции `tks_docflow` и дифференцированные таймеры `tks_demand`:** `tks_docflow` владеет единым транспортным статусом сдачи (`SENT_PDO -> ACCEPTED_BY_FNS | ACCEPTED_CAMERAL_PENDING -> ENTERED_AIS_NALOG3`, с `parent_docflow_id` при повторе) под `Legal Hold >= 6 лет` в `Vaulter`. По входящему Требованию ФНС (`КНД 1165050`) отсчитываются **6 рабочих дней** на квитанцию о приёме (п. 5.1 ст. 23 НК РФ), **5 рабочих дней** на камеральные пояснения по НДС (`ON_OTTRNDS` v5.04, п. 3 ст. 88) и встречные требования по конкретной сделке (**ст. 93.1 п. 5**), либо **10 рабочих дней** на истребование документов при проверке (**ст. 93 п. 3** / встречная проверка контрагента).

### 6.2. Трёхсубсчётная модель ЕНС (`68.90` + `68.90.R` + `68.90.P`), траншевые пени ст. 75 и 4-проходная автосверка

1. **Счета `68.90`, `68.90.R`, `68.90.P` и `ens_ledger_6890`:**
   - Свободное сальдо ЕНС ведётся на **`68.90`** (`Дт 68.90 Кт 51` при уплате ЕНП; перенос `Дт 68.xx / 69.09 Кт 68.90` строго **на дату срока уплаты НК РФ**, для НДС — по `1/3` на `28-е` числа трёх месяцев; взносы на травматизм СФР `69.11` изолированы от ЕНС).
   - Отложенная переплата в резерве предстоящих платежей ведётся на **`68.90.R`**, включая автоматическое расформирование резерва **`RESERVE_CANCEL_ON_ARREARS`** (`Дт 68.90 Кт 68.90.R`, п. 8 ст. 45 / ст. 78 НК РФ) при возникновении недоимки по иному налогу до срока уплаты резерва.
   - Возмещение НДС (`1151001` Раздел 1 строка `050` без ст. 176.1) и уточнённые декларации к уменьшению учитываются на субсчёте **`68.90.P`** (`ACCEPTED_CAMERAL_PENDING` по подп. 3.1 п. 5 ст. 11.3 НК РФ, исключённом из `free_cash_b0`) до завершения камеральной проверки (`CAMERAL_APPROVED -> Дт 68.90 Кт 68.90.P`), обеспечивая инвариант: `Saldo(68.90) == Free_Saldo_1160082` и `Saldo(68.90.R) == Reserved_Upcoming_1160082`.
2. **Календарь `EnsCalendarEngine` (`ens_notification_line`, `КНД 1110355` v5.03) и траншевые пени `ens_arrears_tranche`:**
   - НДФЛ (раздельно по КБК 5-ступ. базы, РК/СН и дивидендов): окно `1..22` -> уведомление **`25-го`**, уплата **`28-го`**; окно `23..конец` (янв–нояб) -> уведомление **`3-го`**, уплата **`5-го`** следующего месяца; декабрьское окно **`23.12..31.12`** (`34/13`) -> уведомление и уплата **не позднее последнего рабочего дня года** (`30.12.2026`, `30.12.2027`). Строки уведомлений замещаются по `supersedes_line_id`.
   - По каждому траншу недоимки в **`ens_arrears_tranche`** движок `EnsPenaltyEngine` считает кусочно-ступенчатые пени (`1..30`, `31..90`, `91+` дн. просрочки) по ключевой ставке ЦБ и шкале `ens_penalty_rate_schedule` из `.atcp` (п. 4 и п. 5.1 ст. 75 НК РФ) с приостановкой на дни положительного сальдо ЕНС.
3. **Четырёхпроходная автосверка `EnsReconciliationEngine` (ИОН `КНД 1166101` v5.07 -> XML `КНД 1160082` + `КНД 1120502`):**

```mermaid
flowchart TD
    ION["ИОН КНД 1166101 -> XML Справки КНД 1160082 и КНД 1120502"] --> P1{"Проход 1: 68.90 == Free И 68.90.R == Reserved?"}
    P1 -->|"Да"| OK["MATCHED_EXACT (0 коп.)"]
    P1 -->|"Нет"| P2["Проход 2: Exact Bipartite Match по (Напр., КБК, КПП, ОКТМО, Срок, Копейки)"]
    P2 --> P3["Проход 3: Классификация остатка по 5 первопричинам в ens_discrepancy_item"]
    P3 --> P4["Проход 4: Проекты без автомутации ГК (Пени 91.02 / Корр. 1110355 / Акт 1160070)"]
```

   Пять кодов первопричин Прохода 3 и проекты действий Прохода 4: (1) `OKTMO_OR_KPP_MISMATCH` -> двухстрочное корректирующее `КНД 1110355` (обнуление старой строки `0` + верная строка); (2) `UNRECORDED_PENALTY_OR_FINE` -> сверка по Прил. 2 `КНД 1160082` и выпуск черновика `Дт 91.02 Кт 68.90` либо, при наличии положительного сальдо ЕНС (Письмо ФНС № БВ-4-7/14776), **Акта сверки `КНД 1160070`** для оспаривания пеней; (3) `PROPORTIONAL_FIFO_ALLOCATION` -> платёжка пополнения ЕНП; (4) `PAYMENT_IN_TRANSIT` -> ожидание банковского дня; (5) `UNDECLARED_FNS_ASSESSMENT` -> карточка разбора начисления ИФНС.

---

## §7. Трассировка к спецификациям DDL, потоков, контрактов и золотых эталонов

- **DDL налоговых регистров, ФСБУ, ТКС и ЕНС и матрица RLS:** [S01-database-schema-parity-and-rls-matrix.md](../specs/S01-database-schema-parity-and-rls-matrix.md), [00-conventions-types-triggers-and-rls-templates.md](../specs/ddl/00-conventions-types-triggers-and-rls-templates.md), [03-tax-fsbu-ens-bank-and-edo-tables.md](../specs/ddl/03-tax-fsbu-ens-bank-and-edo-tables.md).
- **E2E-потоки НДС 22%, решётки УСН КУДиР, деклараций и автосверки ЕНС:** [S02-e2e-accounting-tax-and-ecosystem-flows.md](../specs/S02-e2e-accounting-tax-and-ecosystem-flows.md), [02-vat-22pct-usn-kudir-declarations-and-ens-flows.md](../specs/flows/02-vat-22pct-usn-kudir-declarations-and-ens-flows.md).
- **Контракты `.atcp` v2, `KsRuleAst`, `aifina-xml-xsd` и `TaxSubmissionPort`:** [S03-contracts-rest-wire-mcp-atcp-and-finbridge.md](../specs/S03-contracts-rest-wire-mcp-atcp-and-finbridge.md), [03-atcp-v2-axioma-ir-and-tks-edo-ports.md](../specs/contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md).
- **Золотые векторы (270+ Golden Tests), стенд XSD/КС и PR в `erp-sdk`:** [S05-formal-invariants-golden-tax-and-upstream-prs.md](../specs/S05-formal-invariants-golden-tax-and-upstream-prs.md), [01-formal-accounting-and-tax-invariants.md](../specs/safety/01-formal-accounting-and-tax-invariants.md), [02-statutory-golden-vectors-and-xsd-ks-harness.md](../specs/safety/02-statutory-golden-vectors-and-xsd-ks-harness.md), [03-upstream-packages-pr-blueprint.md](../specs/safety/03-upstream-packages-pr-blueprint.md).
