# Домен 07: Торговый и складской учёт (FIFO / AVCO без перепроведения), Честный ЗНАК / РНПТ и Селлеры Маркетплейсов РФ 2026+

> **Статус спецификации:** `AiFina 2.0 Domain Specification` (синхронизировано с [00-ARCHITECTURE-OVERRIDE.md](../00-ARCHITECTURE-OVERRIDE.md), [Spec v2/01](../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md), [Spec v2/02](../specs/v2/02-universal-tax-engine-and-packs.md))
> **Нормативная база ADR:** [DECISIONS.md](../DECISIONS.md), [ADR-041..ADR-046](../decisions/06-trade-inventory-and-marketplace-sellers.md), [ADR-001..ADR-008](../decisions/01-platform-stack-rust-and-3-contours.md), [ADR-066..ADR-074](../decisions/10-ecosystem-reghub-verification-and-swarm.md).
> **Сквозные спецификации:** [S01 Паритет схем и RLS](../specs/S01-database-schema-parity-and-rls-matrix.md) ([DDL-00](../specs/ddl/00-conventions-types-triggers-and-rls-templates.md), [DDL-04](../specs/ddl/04-studio-ai-seams-and-configurations-tables.md)), [S02 Сквозные потоки](../specs/S02-e2e-accounting-tax-and-ecosystem-flows.md) ([Потоки 04](../specs/flows/04-marketplace-sellers-payroll-zup-and-ecosystem-seams.md)), [S03 Контракты](../specs/S03-contracts-rest-wire-mcp-atcp-and-finbridge.md) ([Контракты 02](../specs/contracts/02-ecosystem-seams-finbridge-flexcrm-airesto-agelto.md), [Контракты 04](../specs/contracts/04-stateless-mcp-2026-07-28-and-agentools-catalog.md)), [S04 Доступ и лицензирование](../specs/S04-access-personas-sod-and-3plane-licensing.md) ([Матрица прав](../specs/access/01-abilities-roles-and-active-persona-matrix.md)), [S05 Верификация и Upstream PRs](../specs/S05-formal-invariants-golden-tax-and-upstream-prs.md) ([Инварианты](../specs/safety/01-formal-accounting-and-tax-invariants.md), [Golden и XSD/КС](../specs/safety/02-statutory-golden-vectors-and-xsd-ks-harness.md), [Upstream PRs](../specs/safety/03-upstream-packages-pr-blueprint.md)).

---

## §1. Владение модулей, НСИ и потоковый конвейер данных (`ADR-041..046`)

Торгово-складской домен устраняет три системных дефекта учётных платформ РФ: каскадное перепроведение прошлых периодов и вырождение СЛАУ РАУЗ при закрытии месяца, зависшие копейки на счетах `41.01`/`45.01` при нулевом остатке и OOM-падения сервера на 500-тысячных отчётах маркетплейсов ([ADR-041..046](../decisions/06-trade-inventory-and-marketplace-sellers.md)).

### 1.1. Матрица владения пакетами, конфигурациями и конвейером разбора

| Модуль / Узел конвейера | Физический путь и контур | Целевые крейты, структуры и таблицы | Зона исключительной ответственности и лицензирование |
| :--- | :--- | :--- | :--- |
| **`crates/aifina-stock`** (Core SDK Уровень 3 DAG) | `crates/aifina-rs/crates/aifina-stock/` (`#![forbid(unsafe_code)]`, Уровень 3 ацикличного DAG: зависит только от `core`/`ports`/`authz`/`org`/`parties`, без циклов и без зависимости `configs/construction` от `configs/trade`; [Spec v2/01](../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md)) | `InventoryValuationEngine`, `StockBalanceProjector`, `LotLineageGraph`, `InventoryFsbu28Calculator`, `PackagingRatioCodec` (поверх `Money`, `QtyMicro` `i64`, `QtyScaled11` `i128`, `RationalRate`, явного `RoundingMode` без `Default`, `MoneyAllocation` и `StockId` `stk_01J...` из `crates/aifina-core`) | Универсальная юрисдикционно-нейтральная целочисленная оценка запасов ФСБУ 5/2019 (`FIFO` / `AVCO`, инвариант `ZQC-01`), граф партий `DAG-02` и расчёт ведомостей ФСБУ 28/2023 (`0%` странового кода в ядре). |
| **Ядро `aifina-{store-pg, store-sqlite, ledger, tax}` + `packs/ru`** | `crates/aifina-rs/crates/{aifina-store-pg, aifina-store-sqlite, aifina-ledger, aifina-tax}` + `packs/ru/{atcp, wasm, connector}` | `lock_ordered_keys()`, `CommandBus`, `cmd_receipt`, `OutboxPort`; `PeriodCloseService::resolve_adjustment_target()`; `TaxEngine`, `packs/ru.wasm` (`apply_monotonic_cap_delta`), `ref_production_calendar`, `tax_deadline_rule`; `AtcpLoader` (SHA-256 + Ed25519 TUF); `packs/ru/connector` (`FiscalMarkingDecision`) | Бездедлоковый захват ячеек ATP, маршрутизация догоняющих поправок ПБУ 22/2010 + ст. 54 НК РФ, монотонная эмиссия КУДиР в `packs/ru.wasm`, доставка налоговых правил в `.atcp` v2 (`0` страновых токенов в `aifina-tax`) и синхронизация КИЗ с офлайн-ККТ. |
| **`configs/trade`** | `configs/trade/` (канон `conf-trade-warehouse`, **Phase 10**, Уровень 8 DAG, `.afpkg`: Studio 2.0 YAML + Rust WASM hooks) | `LandedCostAllocationService`, `ShortPositionCoverService`, `UnbilledReceiptService`, `MarkingKizStateMachine`, `RnptTaxRouter`; 23 таблицы `inv_*` и 4 таблицы `tax_usn_*` ([DDL-04](../specs/ddl/04-studio-ai-seams-and-configurations-tables.md)) | Оптово-розничный и ордерный склад, комплекты `inv_bom`, мост `inv_short_position`, ТЗР/УКД, Честный ЗНАК (`SSCC-18`/ОСУ/КИЗ), РНПТ и шов с `FlexCRM TenantCommerce` (`slot = 'conf:trade_warehouse'`). |
| **`configs/marketplaces`** | `configs/marketplaces/` (канон `conf-marketplace-sellers`, **Phase 10**, Уровень 8 DAG, `.afpkg`) | `MktCanonicalNormalizer`, `MktPayoutReconciler`, `MktAccountingProjector`, `FbsKizSlaMonitor`, `EaeuComplianceService`; `mkt_seller_account`, `mkt_settlement_report`, `mkt_settlement_line`, `mkt_payout_reconciliation`, `mkt_eaeu_customs_stat_queue` | Коннекторы Seller API 2026+ (WB, Ozon, Яндекс.Маркет), дедупликация `IDEMP-08` на `BLAKE3`, замок `reconciliation_delta_minor == 0`, налоги селлера и 2-трековый комплаенс ЕАЭС (`slot = 'conf:marketplace_sellers'`). |
| **`Proxyma -> Vaulter -> aifina-parser-sandbox`** | `crates/aifina-rs/crates/{aifina-parser-sandbox, aifina-xml-xsd}` (`bwrap` Linux / `sandbox-exec` macOS / `JobObject` Windows; прямые вызовы Rust-крейтов на сервере и через `aifina-client-bridge` FRB v2 Native на Desktop/Mobile) | Порты `TabularParserPort`, `FileCustodyPort`, `EgressPort` (`crates/aifina-ports`); Rust (`Edition 2024`, `rustc >= 1.99.1`): **`calamine >= 0.39.0`** (закрывает **RUSTSEC-2026-0628**), **`quick-xml >= 0.41.0`** (закрывает **RUSTSEC-2026-0194**), `encoding_rs 0.8`, `libxml2` (`<= 200 LOC` с `NONET`, `0` `DTD`/`NOENT` + shadow `uppsala >= 0.12.1`), `verify_zip_bounds` | GCRA-квотирование и SSRF IP-pinning запросов к API площадок, архивация оригиналов под Legal Hold 402-ФЗ, безсетевой потоковый разбор `.xlsx/.xlsb/.zip` в `O(1)` памяти в `aifina-parser-sandbox` и сериализация/XSD-валидация XML УПД `5.03` (`00005`), КНД `1169010`, статформ ФТС. |

```mermaid
flowchart LR
    API["Seller API 2026+ (WB finance/v1, Ozon accrual/v1, ЯМ v2) + .xlsx/.zip"] --> PXM["Proxyma (GCRA + SSRF IP-pinning)"]
    PXM --> VLT["Vaulter CAS (SHA-256 оригинал, Legal Hold 402-ФЗ)"]
    VLT --> AHB["aifina-parser-sandbox (bwrap/sandbox-exec/JobObject, calamine >= 0.39)"]
    AHB --> MKT["configs/marketplaces (BLAKE3 IDEMP-08, КВО 26/01, ЕАЭС)"]
    CRM["FlexCRM TenantCommerce (ReserveStockCommand)"] --> PHYS["Физический контур (aifina-stock): inv_stock_movement + inv_stock_balance_proj"]
    MKT --> PHYS & COST["Стоимостной контур (aifina-stock): inv_cost_lot + inv_lot_lineage (FIFO / AVCO, ZQC-01)"]
    COST & MKT --> GL["aifina-ledger + aifina-tax + packs/ru (41/45/60/62/76.09/90/91, НДС, КУДиР)"]
```

### 1.2. Модель НСИ: `inv_item` ≠ `inv_item_variant`, микро-единицы `qty_micro` (`10^6`) и упаковки

1. **Карточка `inv_item` и обязательный `inv_item_variant`:**
   - `inv_item` (ID — префиксный ULID `stk_01J...`) задаёт `item_type IN ('good', 'service', 'work', 'kit', 'tare', 'material')`, `base_uom_id -> inv_uom(id)` (ОКЕИ, флаг `is_indivisible`), `valuation_method IN ('FIFO', 'AVCO')` (смена блокируется при ненулевом остатке по п. 36 ФСБУ 5/2019), `vat_category_code` (разрешается через `.atcp` v2 и `TaxEngine`, CI-бан `L03` на страновые литералы в ядре), `marking_mode IN ('NONE', 'OSU', 'KIZ_PIECE')`, `traceability_mode IN ('NONE', 'GTD_ONLY', 'RNPT')` и 10-значный `tnved_code` (`CHECK (traceability_mode <> 'RNPT' OR length(tnved_code) = 10)`).
   - Каждая позиция `inv_item` обязана иметь минимум одну строку `inv_item_variant` (для простых товаров создаётся дефолтный вариант `is_default = true`), исключая `variant_id IS NULL` и расхождения составных `UNIQUE` между PostgreSQL 19 и SQLite `3.54+ STRICT` (ловушка `T10` в [S01 Паритет схем и RLS](../specs/S01-database-schema-parity-and-rls-matrix.md)). Штрихкоды и внешние SKU хранятся в `inv_barcode` (`EAN13`, `GTIN14`, `WB_BARCODE`, `WB_NM_ID`, `OZON_SKU`, `YM_SHOP_SKU`).
2. **Точная целочисленная физика (`0 float/double`):** все складские количества хранятся в `i64` `QtyMicro` (`qty_micro` масштаба `10^6`, строкой на JSON-проводе; `1 шт. = 1_000_000`; при `is_indivisible = true` проверяется `qty_micro % 1_000_000 == 0`), первичные документы — в `i128` `QtyScaled11` (`10^11`, строкой на проводе). Упаковки `inv_item_packaging` (с весом брутто `gross_weight_mg` для статформ ФТС) задаются рациональной дробью `RationalRate` положительных `i64` `numerator / denominator` с пересчётом `div_rounded(pack_qty_micro * numerator, denominator, RoundingMode::HalfUp)` в `i128` (`0` скрытых дефолтов `RoundingMode`, CI-гейт `L01`).

---

## §2. Двухконтурное складское и партионное ядро (`ADR-041`)

### 2.1. Физический контур (`inv_stock_movement`, `inv_stock_balance_proj`, `lockOrderedKeys`) и ФСБУ 28/2023

1. **Оперативный регистр без денежных колонок:**
   - Склады `inv_warehouse` делятся на `OWN` (`41.01`/`10.01`/`43`, `workflow_mode IN ('SIMPLE', 'ORDER_BASED')`, `allow_negative_stock`), `TRANSIT` (межскладской путь), **`IN_TRANSIT_45_FBO`** (склад маркетплейса на счёте **`45.01`**), **`CONSIGNMENT_AGENT_004`** (принятый на комиссию товар строго за балансом на **`004`** через `000.OB`) и **`CUSTOMER_MATERIALS_003`** (давальческое сырьё и материалы заказчика на забалансовом счёте **`003`** через `000.OB`).
   - Неизменяемый журнал `inv_stock_movement` ведёт монотонный `movement_seq` и `signed_qty_micro != 0`; `inv_reservation` разделяет `SOFT` (с TTL автоснятия) и `HARD` резервы; проекция `inv_stock_balance_proj` поддерживает `ATP` и **двухфазный полосный контроль остатка `inv_availability_slot` (`K = 16`)**: быстрый путь блокирует полосу `hash(tx_id) mod 16`, а при локальной нехватке при достаточном совокупном остатке захватывает все полосы `0..15` в лексикографическом порядке и ребалансирует их.
   - **Бездедлоковый захват `lock_ordered_keys()` (`aifina-store-pg` / `aifina-store-sqlite`):** при параллельном резервировании пересекающихся корзин из `FlexCRM TenantCommerce` (`ReserveStockCommand`) и заказов FBS ключи `(org_id, warehouse_id, location_id, variant_id)` дедуплицируются и лексикографически сортируются по `COLLATE "C"` перед батчевым `SELECT ... FOR NO KEY UPDATE` в PG 19 (`BEGIN IMMEDIATE` в SQLite), полностью исключая `AB-BA` дедлоки. Обновления витрины идут строго через outbox-событие `StockATPChangedEvent` (`0` прямых чтений/записей таблиц `cmz_*`).
2. **Безостановочная инвентаризация ФСБУ 28/2023 (`inv_stocktake`, `inv_stocktake_line`) и пересортица FBO (`inv_fbo_regrade_match`):**
   - В шапке описи фиксируется срез **`snapshot_movement_seq`** и кворум комиссии без остановки отгрузок склада. При сканировании ТСД на шаге `scan_movement_seq` фактический остаток приводится к моменту среза: `adjusted_counted_micro = raw_counted_micro - SUM(signed_qty_micro WHERE movement_seq BETWEEN snapshot_movement_seq + 1 AND scan_movement_seq)`.
   - **Пересортица (включая `inv_fbo_regrade_match` на складах МП) и налоги:** взаимный зачёт излишков и недостач по п. 13 ФСБУ 28/2023 (в т.ч. одновременной недостачи цвета/размера `A` и излишка `B` в одном акте приёмки FBO `inv_fbo_regrade_match`) выполняется **только в БУ** внутри `peresort_group_id`. В НУ (ст. 250, 265 НК РФ) зачёт запрещён: излишек полностью идёт во внереализационный доход, недостача списывается отдельно с формированием разниц ПБУ 18/02 (`25%`). Излишки открывают слой `STOCKTAKE_SURPLUS` (`Дт 41.01 Кт 91.01`); недостачи списываются по `FIFO`/`AVCO` в `Дт 94 Кт 41.01` **без восстановления входного НДС** (п. 3 ст. 170 НК РФ).

### 2.2. Стоимостной append-only контур, методы `FIFO` / `AVCO` и инвариант `ZQC-01`

Расчёт среднемесячной себестоимости через СЛАУ РАУЗ отвергнут из-за вырождения матрицы на встречных перемещениях `Склад А <-> Склад Б` при нулевых остатках и мутации закрытых дней. Стоимостное ядро образуют 5 таблиц ([DDL-04](../specs/ddl/04-studio-ai-seams-and-configurations-tables.md)):

| Таблица | Режим | Назначение и ключевые ограничения |
| :--- | :--- | :--- |
| **`inv_cost_lot`** | Append-Only | Шапка слоя: `lot_seq`, `root_lot_id`, `gl_account_code` (`41.01`/`45.01`/`10.01`/`43`), `cost_pool_id`, `variant_id`, `orig_acquisition_date`, `initial_qty_micro > 0`, `initial_cost_minor >= 0`, `customs_batch_id?`, `is_unbilled_receipt`. |
| **`inv_cost_consumption`** | Append-Only | Списание из слоя: `lot_id`, `movement_id`, `journal_entry_id`, `consumed_qty_micro != 0`, `consumed_cost_minor`, `consumption_kind`. |
| **`inv_cost_adjustment`** | Append-Only | Поправка стоимости без движения количества: `delta_cost_minor != 0`, `adjustment_kind IN ('AVCO_POOL_REBALANCE', 'LANDED_COST_DELTA', 'SUPPLIER_UKD_DELTA', 'UNBILLED_INVOICE_TRUEUP')`. |
| **`inv_cost_lot_state`** | Online Proj | Текущий остаток слоя: `remaining_qty_micro`, `remaining_cost_minor`, резерв счёта `14` `impairment_14_minor` (п. 28–31 ФСБУ 5/2019; в `MGMT_ELIM` связан с `grp_lot_group_cost` барьером против двойного вычета НРП ВГО и резерва 14: **`group_carrying = min(c_ext_rem, NRV_rem)`**) и замок **`ZQC-01`**: `CHECK ((remaining_qty_micro = 0 AND remaining_cost_minor = 0 AND status = 'DEPLETED') OR (remaining_qty_micro > 0 AND status = 'OPEN'))`. |
| **`inv_lot_lineage`** | Append-Only | Граф наследования партий: `parent_lot_id`, `child_lot_id`, `linked_qty_micro > 0`, `edge_kind IN ('TRANSFER', 'KIT_ASSEMBLY', 'KIT_DISASSEMBLY', 'BUYER_RETURN')` (`BUYER_RETURN` хранит `origin_line_id` / `orig_vat_rate_bps` для возврата товаров 2025 г. по ставке **`20%`**), **`CHECK (parent_lot_seq < child_lot_seq)`** (`DAG-02`). |

- **Алгоритм `FIFO`:** слои пула `(org_id, gl_account_code, cost_pool_id, variant_id)` выбираются по `(orig_acquisition_date ASC, lot_seq ASC)`. При частичном расходе (`take_i < q_i`) списывается `div_rounded(c_i * take_i, q_i, RoundingMode::HalfUp)`; при полном исчерпании слоя (`take_i == q_i`) срабатывает **терминальное правило `ZQC-01`** — списывается ровно `100%` `c_i` (партия `3 шт.` за `100,00 ₽` при поштучной продаже даёт `33,33 + 33,34 + 33,33 = 100,00 ₽`, оставляя `0` копеек при `0` шт.).
- **Алгоритм скользящей `AVCO` с сохранением партий:** стоимость выбытия из пула равна `C_out = (Q_out == Q_pool) ? C_pool : div_rounded(C_pool * Q_out, Q_pool, RoundingMode::HalfUp)`. Количество `Q_out` списывается по слоям в порядке FIFO, а целевой остаток `C_pool - C_out` распределяется по выжившим открытым слоям через `MoneyAllocation` (метод наибольшего остатка) с записью поправок `AVCO_POOL_REBALANCE` в `inv_cost_adjustment`.

### 2.3. Граф `inv_lot_lineage` (`DAG-02`) и коммутативная решётка УСН 15% `min(P_cum, S_cum)` (`USN-MON-04`)

1. **Сохранение родословной при перемещениях и комплектации:**
   - Передача на склад FBO (`41.01 -> 45.01`, `TRANSFER`) и возврат покупателя (`BUYER_RETURN`) порождают дочерний `inv_cost_lot`, наследующий **`root_lot_id`, исходную `orig_acquisition_date` и `customs_batch_id`** (дата партии для FIFO не «омолаживается»).
   - Сборка комплекта (`KIT_ASSEMBLY`) суммирует стоимости списанных слоёв компонентов `N:1`; разборка (`KIT_DISASSEMBLY`) делит стоимость комплекта через `MoneyAllocation` по долям `disassembly_cost_weight_nano` из `inv_bom_line` (`SUM == 10^9`).
2. **Коммутативный регистр «3 условий» УСН 15% (`tax_usn_inventory_lot`, пп. 2 п. 2 ст. 346.17 НК РФ):**
   Таблица агрегирует по корню **`root_lot_id`** кумулятивную оплату поставщику `P_cum(t)` (`tax_usn_lot_payment_alloc`) и кумулятивную себестоимость фактически реализованных конечным покупателям единиц дерева со всех складов `41.01` и `45.01` `S_cum(t)` (`tax_usn_lot_realization_event`; сама передача на FBO `45.01` реализацией не является!). Через `apply_monotonic_cap_delta` (в `packs/ru.wasm` поверх универсального `crates/aifina-tax`) в дату `max(D_rec, D_pay, D_real)` в `tax_usn_kudir_entry` эмитируется дельта целевой функции **`E(t) = min(P_cum(t), S_cum(t))`**, дающая побайтово идентичный итог КУДиР при всех `4! = 24` перестановках порядка ввода документов (входной НДС выделяется отдельной компонентой на УСН 5%/7% и без НДС по пп. 8 п. 1 ст. 346.16 НК РФ).

---

## §3. Отрицательные остатки, неотфактурованные поставки и опоздавшие ТЗР без перепроведения (`ADR-042`)

### 3.1. Дефицитный мост `inv_short_position` и ордерный склад `60.неотф`

1. **Технологический минус (`allow_negative_stock = true`) и журнал покрытия `inv_short_cover`:** при `Q_out > Q_pool` дефицит `short_qty_micro` открывает запись `inv_short_position`, изолированную по **`(org_id, gl_account_code, warehouse_id, variant_id)`** (приход на `41.01` никогда не гасит минус `45.01 FBO`), с провизорной оценкой `prov_cost_minor` и проводкой `Дт 90.02.1 Кт 41.01 (45.01)` на дату `D_sale`. При поступлении прихода `D_rec` сервис `ShortPositionCoverService` погашает открытые `inv_short_position` в порядке `(sale_economic_date ASC, id ASC)`, фиксируя связку в **`inv_short_cover`** (`short_position_id`, `covering_lot_id`, `covered_qty_micro`, `delta_cost_minor`), не трогает проводку `D_sale` и на разницу **`ΔC = C_actual - C_prov`** формирует догоняющую **`CostAdjustmentEntry`**.
2. **Неотфактурованные поставки (`workflow_mode = 'ORDER_BASED'`, п. 10–12 ФСБУ 5/2019):** приходный ордер кладовщика оприходует физический товар и открывает слой `inv_cost_lot` (`is_unbilled_receipt = true`) по цене заказа без НДС проводкой **`Дт 41.01 Кт 60.неотф`** — **счёт `19` и вычет НДС жёстко заблокированы до получения электронного УПД `5.03`** (п. 1 ст. 172 НК РФ). При приходе УПД `5.03` проводятся `Дт 60.неотф Кт 60.01`, входной НДС `Дт 19.03 Кт 60.01` (или в стоимость партии на УСН 5%/7%), а отклонение цены от заказа распределяется через DAG-аллокатор как `UNBILLED_INVOICE_TRUEUP`.

### 3.2. DAG-распределение опоздавших ТЗР и УКД поставщика (`LC-DAG-07`) и барьер периодов (`CLOSE-11`)

При поступлении опоздавших ТЗР (фрахт, пошлины, брокер) или УКД `5.02` поставщика на ретро-скидку сервис `LandedCostAllocationService` обходит `inv_lot_lineage` и `inv_short_cover` от начального объёма партии `Q_0 = initial_qty_micro` до **4 исчерпывающих терминальных корзин**: `REMAINING` (`Q_own` на `41.01` + `Q_fbo` на `45.01`), `LINEAGE_CHILD` (`Q_kit` в комплектах `43` / компонентах), **`SHORT_COVER`** (`Q_short` уже погашенного ранее дефицита) и `CONSUMED_COGS` (`Q_cogs` реализованных единиц; тождество **`Q_own + Q_fbo + Q_kit + Q_short + Q_cogs === Q_0`** исключает потерю проводки при нулевом остатке). Сумма `totalDeltaCostMinor` расщепляется через `MoneyAllocation` на `inv_cost_adjustment` открытых лотов и реализованную/покрытую долю `Δ_cogs`.

```mermaid
flowchart TD
    InDoc["Опоздавший приход на минус / УПД к 60.неотф / ТЗР / УКД 5.02"] --> HasShort{"Открыт inv_short_position?"}
    HasShort -->|"Да"| Cover["Погашение short_position (ZQC-01) + дельта dC = C_actual - C_prov"]
    HasShort -->|"Нет (ТЗР / УКД / True-up)"| Walk["Обход DAG inv_lot_lineage: Q_own + Q_fbo + Q_kit + Q_cogs == Q_0"]
    Walk --> Split["MoneyAllocation: расщепление на 41.01 / 45.01 / 43 и реализованную долю d_cogs"]
    Cover & Split --> Route["PeriodCloseService.resolveAdjustmentTarget(orgId, origSaleDate)"]
    Route -->|"Год открыт (OPEN / Soft / Hard Close Q1)"| OpenY["first_open_date: Дт 90.02.1 + перенос вычета НДС в открытый кв. (п.1.1 ст.172 НК)"]
    Route -->|"Hard Close прошлого года (БФО сдана)"| ClosedY["Дт 91.02 (МСП) / 84.01 + блок уменьшения базы текущего года по ст.54 НК (425-ФЗ)"]
```

Правила маршрутизации реализованной доли `ΔC` в `PeriodCloseService.resolveAdjustmentTarget()` (**ПБУ 22/2010** и **п. 1 ст. 54 НК РФ в ред. 425-ФЗ**):

| Статус периода исходной продажи `D_sale` | Дата и счёт РСБУ (БУ) | Налоговый учёт прибыли / УСН и НДС |
| :--- | :--- | :--- |
| **`OPEN`** | `max(D_sale, D_doc)`: `Дт 90.02.1 Кт 41.01 / 60.01` | Признание в текущем периоде БУ и НУ; вычет входного НДС в текущем квартале. |
| **`SOFT_CLOSE` / `HARD_CLOSE` квартала внутри текущего года (сдан НДС Q1)** | `first_open_date` (апрель): `Дт 90.02.1` (п. 5 ПБУ 22/2010, Q1 неприкосновенен) | Вычет НДС по опоздавшему УПД переносится в Q2 по **п. 1.1 ст. 172 НК РФ** (УКД на уменьшение — текущий квартал, КВО `18`). Налог на прибыль: при `ΔC > 0` (переплата Q1) и равной ставке внутри года — в расходы Q2; при `ΔC < 0` (недоимка Q1) — маркер уточнённой декларации за Q1. |
| **`HARD_CLOSE` прошлого года (годовая БФО утверждена)** | `first_open_date`: **`91.02 / 91.01`** (МСП и несущественные суммы, п. 14 ПБУ 22/2010) или **`84.01`** (существенные суммы крупных ЮЛ) | **Барьер п. 1 ст. 54 НК РФ (425-ФЗ):** при `ΔC < 0` **ЛИБО** при росте ставки налога на прибыль в текущем году относительно года ошибки (`rate_curr > rate_orig`, например **`25%` в 2026 г. против `20%` в 2024 г.**) уменьшение базы текущего периода **запрещено** (`ПНР` в текущем году + запись в уточнённую декларацию года `D_sale`). |

---

## §4. Маркировка Честный ЗНАК и прослеживаемость РНПТ (`ADR-043`)

### 4.1. Конечный автомат `inv_marking_unit` + `SSCC-18`: `FBO 00005` vs `FBS/DBS` (`KIZ-FBS-12`)

Поэкземплярные коды хранятся в `inv_marking_unit` (`UNIQUE (org_id, kiz_sgtin)`, полный код `kiz_full_gs1` с криптохвостом AI `91`/`92`) и агрегируются в транспортные паллеты/короба `inv_sscc_container` (`SSCC-18` GS1 mod 10). Для объёмно-сортового учёта (`marking_mode = 'OSU'`) крейт `crates/aifina-xml-xsd` сериализует в УПД `5.03` атрибуты `@ГТИН + @КолВедМарк` **XOR** `02[GTIN14]37[count]` в `НомУпак`.

```mermaid
stateDiagram-v2
    state "IN_STOCK (На собственном складе 41.01)" as Stock
    state "FBO_AGENT (УПД ДОП 00005 на 45.01 -> выводит МП)" as Fbo
    state "FBS_WITHDRAWAL_PENDING (Отгружен FBS/DBS -> SLA селлера!)" as Fbs
    state "WITHDRAWN_SOLD (Выведен из оборота в ГИС МТ)" as Sold
    state "QUARANTINE_DAMAGED_KIZ (Возврат без марки -> перемаркировка)" as Quar
    state "WITHDRAWN_SHORTAGE (Акт списания ФСБУ 28/2023)" as Short

    [*] --> Stock : "Приёмка УПД 5.03 / Ввод в оборот СУЗ"
    Stock --> Fbo : "Поставка FBO (Функция=ДОП, СпОбстФДОП=00005, 0 выручки)"
    Fbo --> Sold : "Розничный чек ККТ пробит самим маркетплейсом"
    Stock --> Fbs : "Обязательный скан полного DataMatrix при сборке FBS/DBS"
    Fbs --> Sold : "Вывод селлером в ГИС МТ (Ozon до отгрузки / WB,ЯМ <= 3 р.д.)"
    Sold --> Stock : "Возврат покупателя с читаемым КИЗ"
    Sold --> Quar : "Возврат с сорванной этикеткой"
    Quar --> Stock : "Перемаркировка новым кодом"
    Stock --> Short : "Списание недостачи в ГИС МТ"
```

- **Поставка `FBO` (`41.01 -> 45.01`, инвариант `FBO-OWN-05`):** требует совпадения количества строки с привязанными КИЗ/SSCC в `IN_STOCK`, формирует УПД `5.03` с `Функция="ДОП"` и **`СпОбстФДОП="00005"`** (блокируя проводки выручки `90.01` и НДС `68.02`); после ЭДО коды переходят в `FBO_AGENT`, и вывод по чеку совершает площадка.
- **Отгрузка `FBS / realFBS / DBS` (`KIZ-FBS-12`):** аппаратно блокирует статус «Готов к отгрузке» без скана `kiz_full_gs1`, передаёт КИЗ в Seller API и переводит его в **`FBS_WITHDRAWAL_PENDING`** под контролем `FbsKizSlaMonitor` для **самостоятельного вывода селлером в ГИС МТ**: на **Ozon FBS** — строго *до* передачи отправления в доставку; на **Wildberries FBS** и **Яндекс.Маркет FBS/DBS** — не позднее **3 рабочих дней** с даты отгрузки/продажи. Для собственных офлайн-касс статус синхронизируется с `FiscalMarkingDecision` (`packs/ru/connector`).

### 4.2. Маршрутизация прослеживаемости РНПТ (`inv_customs_batch`: Разделы 8–9 НДС vs КНД `1169010`)

Партия `inv_customs_batch` проверяет формат РНПТ (`25–29` знаков), 10-значный `tnved_code`, `country_code != '643'` и графу `14` УПД `5.03` (`СтТовБезНДСПрослеж`) в рублях и копейках (ПП РФ № 26), наследуется через `inv_lot_lineage` на `45.01` и списывается по `FIFO`. Маршрутизатор `RnptTaxRouter` распределяет операции по режиму из `.atcp`:

| Налоговый режим 2026+ | Входящая покупка прослеживаемого товара | Реализация прослеживаемого товара | Списание недостачи / брака / без НДС |
| :--- | :--- | :--- | :--- |
| **ОСНО и УСН с НДС `22% / 10%`** | **Раздел 8 Декларации по НДС** (при ввозе из ЕАЭС — КНД `1169008` за 5 дн.) | **Раздел 9 Декларации по НДС** (графы 20–23) | **Отчёт КНД `1169010`** (ежеквартально до 25-го числа) |
| **УСН без НДС (`<= 20 млн ₽`) и неплательщики** | **Отчёт КНД `1169010`** | **Отчёт КНД `1169010`** (код `04`) | **Отчёт КНД `1169010`** (коды `01`/`02`) |
| **УСН со спецставками НДС `5% / 7%` (комбинированный маршрут!)** | **Отчёт КНД `1169010`!** *(Нет права на вычет входного НДС -> покупка не идёт в Раздел 8 НДС!)* | **Раздел 9 Декларации по НДС** (облагается `5%`/`7%`, в `1169010` не дублируется) | **Отчёт КНД `1169010`** |

---

## §5. Селлеры маркетплейсов (WB, Ozon, Яндекс.Маркет) в 2026+ (`ADR-044..046`)

### 5.1. Конвейер отчётов 2026+, идемпотентность `IDEMP-08` на `BLAKE3` и замок `reconciliation_delta_minor == 0`

После отключения легаси-методов WB `v5/reportDetailByPeriod` (`2026-07-15`) и Ozon `/v3/finance/transaction/*` (`2026-09-08`) действуют три актуальных коннектора ([Потоки 04](../specs/flows/04-marketplace-sellers-payroll-zup-and-ecosystem-seams.md)):
- **Wildberries:** `finance-api.wildberries.ru` — `POST /api/finance/v1/sales-reports/list` (**оба типа:** `reportType = 1` основной и `reportType = 2` выкуп, с учётом деления недель на границе месяцев и контрольных полей `forPaySum`, `bankPaymentSum`) + курсор `detailed/{reportId}` по `rrdId` (`1 req/min`). Ключ строки: `BLAKE3(org_id || '|WB|' || reportId || '|' || currency || '|' || rrdId)`.
- **Ozon:** посуточный `/v1/finance/accrual/by-day` (курсор `last_id` с TTL `15 мин`), `/v1/finance/accrual/types` и закрывающий `/v2/finance/realization`. Ключ строки: `BLAKE3(org_id || '|OZ|' || date || '|' || accrual_id || '|' || posting || '|' || sku || '|' || type_id)`.
- **Яндекс.Маркет:** ZIP-генераторы `POST /v2/reports/{goods-realization, united-netting, united-marketplace-services}/generate`. Ключ строки: `BLAKE3(org_id || '|YM|' || campaign || '|' || sheet || '|' || orderId || '|' || shopSku || '|' || opType)` — **мутабельные поля `paymentStatus` и `bankOrderDate` принудительно исключены из хеша!**

Ограничение `UNIQUE (org_id, seller_account_id, line_fingerprint)` в `mkt_settlement_line` гарантирует `0` дублей при повторной загрузке API поверх `.xlsx` или смене статуса выплаты (`IDEMP-08`). На шапке `mkt_settlement_report` стоит СУБД-барьер **`CHECK (posting_status <> 'POSTED' OR reconciliation_delta_minor = 0)`** (`control_for_pay_minor == SUM(net_for_pay_minor)`), блокирующий проведение при нераспознанном виде удержания хотя бы на `1 копейку`, а `mkt_payout_reconciliation` квитирует счёт `76.09` с фактическими выписками счёта `51` (`MATCHED_ZERO_DELTA` / `PARTIAL_PAYOUT_IN_TRANSIT` / `DISCREPANCY_ALERT`).

### 5.2. Налоговая база селлера 2026+ (`MKT-TAX-03`, СПП WB ст. 162 НК, баллы Ozon, `VAT-SPLIT-09`)

1. **Запрет расчёта налога от банковской выплаты (`MKT-TAX-03`):** приход `Дт 51 Кт 76.09` не попадает в КУДиР и Книгу продаж. По ст. 346.15, п. 1 ст. 346.17 НК РФ, Письму Минфина № 03-11-11/1996 и автосверке ФНС по 289-ФЗ доход УСН признаётся **на дату оплаты товара покупателем площадке** в полной цене реализации покупателю (`buyer_paid_minor`, до вычета комиссий и логистики) за минусом предъявленного НДС (п. 1 ст. 248 НК РФ).
2. **СПП и отрицательное вознаграждение Wildberries (`пп. 2 п. 1 ст. 162 НК РФ`, `.atcp` `mkt_reward_netting_period`):** розничная выручка проводится по фактической цене покупки со скидкой СПП (`retail_amount`: `Дт 76.09 Кт 90.01.1`). Строки вознаграждения ВБ сальдируются на горизонте `.atcp` **`mkt_reward_netting_period`** (`CALENDAR_MONTH` под сводный месячный УПД ВБ либо `REPORT_WEEK`): положительный итог идёт в расход `Дт 44.01 Кт 60.01` (на УСН `5%/7%` входной НДС 22% услуг МП включается в `44.01` и КУДиР по пп. 8 п. 2 ст. 170 НК РФ); если итог **отрицателен** (`mp_cash_comp_minor > 0`), он начисляется в `Дт 76.09 Кт 91.01`, облагается НДС по **расчётной ставке** (`22/122`, `10/110`, `7/107`, `5/105`) по **пп. 2 п. 1 ст. 162 НК РФ** односторонней сводной справкой в Книге продаж (**КВО `26`**, без УПД в адрес ВБ) и без НДС включается в КУДиР / прибыль.
3. **Баллы Ozon до и после `2026-12-01` и фильтр штрафов (`TAX-DED-10`):**
   - **Дата выкупа `<= 2026-11-30` (Письмо ФНС № СД-35-3/11693@):** зачтённые в оплату комиссии баллы являются формулой расчёта стоимости услуг и **не создают дохода**; выручка равна фактической цене покупки (`sale_amount`), в расходы `44.01` и КУДиР идёт строго итоговая сумма УПД Ozon после скидки на баллы, а превышение баллов над услугами по «Акту о премии» включается в `91.01`.
   - **Дата выкупа `>= 2026-12-01`:** баллы отменены офертой (`mp_coinvest_points_minor == 0`), скидка напрямую снижает `sale_commission`.
   - **Штрафы и потери (`TAX-DED-10`):** штрафы площадок (`PENALTY`) проводятся `Дт 91.02 Кт 76.09` с `is_tax_deductible = false` (`0 ₽` в КУДиР УСН 15% и НУ прибыли); компенсация утраты товара на FBO (`LOSS_COMPENSATION`) списывает партию через счёт `94` без начисления НДС с реализации (п. 1 ст. 39 НК РФ).
4. **Дизъюнктное разбиение Книги продаж (`VAT-SPLIT-09`):** проектор `MktAccountingProjector` делит реализации без пересечений и пропусков (`SUM(B2C) + SUM(B2B) + SUM(BUYOUT) === SUM(Total)`):
   - **`B2C_SALE` (физлица без ИНН):** сводная справка розничных продаж за месяц/квартал с **КВО `26`** (`Дт 76.09 Кт 90.01.1`; межквартальные возвраты физлиц — КВО `17`);
   - **`B2B_SALE` (ЮЛ/ИП с `b2b_buyer_inn IS NOT NULL`):** **принудительно вычитается из свода B2C** и проводится индивидуальными УПД `5.03` на счёте `62.01` с **КВО `01`** (возвраты/скидки — УКД с КВО `18`);
   - **`MP_BUYOUT_SALE` (выкуп самой площадкой):** сводный УПД `5.03` на ИНН маркетплейса с **КВО `01`**.

### 5.3. Двухтрековый комплаенс продаж в ЕАЭС (`mkt_eaeu_customs_stat_queue`, инвариант `EAEU-06`)

Каждая операция с доставкой в Беларусь (`112`), Казахстан (`398`), Армению (`051`) и Киргизию (`417`) автоматически маршрутизируется сервисом `EaeuComplianceService` строго в один из двух треков:

```mermaid
flowchart TD
    Row["Отгрузка в страну ЕАЭС (ОКСМ 112 / 398 / 051 / 417) или reportType=2"] --> IsBuyout{"Выкуп маркетплейсом в РФ?"}
    IsBuyout -->|"Да (WB все страны / Выкуп Ozon)"| T1["Трек 1: MP_BUYOUT_DOMESTIC_UPD (НДС 5/7/22% КВО 01 ЮЛ РФ)"]
    T1 --> Sla7["Сводный УПД 5.03 (статус 1) в ЭДО: SLA <= min(notify + 7 к.д., конец месяца) + EXEMPT_FILED_BY_MP"]
    IsBuyout -->|"Нет (Прямой вывоз Ozon / FBS)"| T2["Трек 2: DIRECT_EAEU_FTS_STATFORM (XML ФТС по ТН ВЭД <= 999 строк, SLA <= 10-й р.д.)"]
    T2 --> Buyer{"Тип покупателя ЕАЭС?"}
    Buyer -->|"B2B (ЮЛ/ИП ЕАЭС)"| Vat0["Ставка НДС 0% (ст. 164 НК) + 180-дн. трекер Заявления о ввозе (ст. 165 НК)"]
    Buyer -->|"B2C (физлицо ЕАЭС, ст. 147 НК)"| Ecom["Место реализации ЕАЭС: спецкоды эл. торговли КВО 48..51 по .atcp"]
```

- **Трек 1 (`MP_BUYOUT_DOMESTIC_UPD`):** внутренняя продажа ООО «РВБ» / ООО «Интернет Решения» по ставке НДС селлера (`5/7/22%`, КВО `01`), генерация сводного УПД `5.03` со жёстким дедлайном **`min(notification_date + 7 календарных дней, last_day_of_month)`** (защита от штрафа 20% оферты ВБ), статус статформы **`EXEMPT_FILED_BY_MP`**, обратный выкуп возвратов — в новый `inv_cost_lot`.
- **Трек 2 (`DIRECT_EAEU_FTS_STATFORM` и ввоз `КНД 1151088`):** очередь защищена составным ключом `UNIQUE (org_id, report_line_id)` и FK `(org_id, report_line_id)`; блокирует карточку без 10-значного `tnved_code` и веса `gross_weight_mg`; собирает в `crates/aifina-xml-xsd` месячную статформу ФТС со сроком **до 10-го рабочего дня следующего месяца** (`ref_production_calendar`, ПП РФ № 891) и автозаявление об аннулировании/замене (`PENDING_CANCELLATION_ON_RETURN`) при возврате. По прямому B2B-экспорту применяется **НДС `0%`** с **180-дневным контроллером подтверждения ст. 165 НК РФ**; по B2C физлицам ЕАЭС — ст. 147 НК РФ и КВО `48..51`; при импорте товаров из ЕАЭС — декларация по косвенным налогам **`КНД 1151088`** и уплата ввозного НДС до `20-го` числа следующего месяца.

---

## §6. Матрица формальных инвариантов, доступа PDP и CI-верификации

Разграничение прав в `crates/aifina-authz` отделяет кладовщика (`inv.movement.post`, без чтения себестоимости) и менеджера МП (`mkt.report.ingest`) от Главбуха (`inv.stocktake.approve_gl`, `mkt.report.post_gl`, правило SoD на списание недостач, [Матрица прав](../specs/access/01-abilities-roles-and-active-persona-matrix.md)). Обязательные гейты [Инварианты](../specs/safety/01-formal-accounting-and-tax-invariants.md) и [Golden и XSD/КС](../specs/safety/02-statutory-golden-vectors-and-xsd-ks-harness.md):

| Инвариант | Формальное условие | Принудительный контроль в СУБД / CI (`aifina-ci` / `cargo test`) |
| :--- | :--- | :--- |
| **`ZQC-01` / `DAG-02`** | `qty_micro = 0 <=> cost_minor = 0`; `parent_lot_seq < child_lot_seq` и наследование `root_lot_id` | `CHECK` в `inv_cost_lot_state` и `inv_lot_lineage` + 1 000 трасс `proptest` в `crates/aifina-stock` (`FIFO` и `AVCO`). |
| **`USN-MON-04`** | `E(t) = min(P_cum(t), S_cum(t))` даёт идентичный КУДиР при всех `24` перестановках событий | Property-тест перестановок `(Приход, Оплата, FBO 45.01, Продажа, Возврат)` на `apply_monotonic_cap_delta` (`packs/ru.wasm`). |
| **`LC-DAG-07` / `CLOSE-11`** | `SUM(landed_alloc) === delta_minor`; блок уменьшения базы при `25% > 20%` (ст. 54 НК РФ) | Property-тест `LandedCostAllocationService` (вкл. `100%` продано) + тест `resolve_adjustment_target`. |
| **`FBO-OWN-05` / `KIZ-FBS-12`** | FBO `00005` без `90.01`/`68.02`; блок отгрузки FBS без `kiz_full_gs1` и очереди вывода ГИС МТ | Гейт `doc-posting-hook` (`aifina:docs@1.0.0`), SLA-монитор FBS + офлайн XSD (`libxml2 <= 200 LOC` в `aifina-parser-sandbox` + shadow `uppsala`) УПД `5.03` и КНД `1169010` (вкл. УСН `5%/7%`). |
| **`IDEMP-08` / `MKT-TAX-03`** | `BLAKE3` идемпотентность без `paymentStatus`; `reconciliation_delta_minor == 0`; `0` налога от счёта `51` | `UNIQUE` + `CHECK` в `mkt_settlement_*` + негативные golden-векторы `tools/statutory_harness/`. |
| **`VAT-SPLIT-09` / `TAX-DED-10` / `EAEU-06`** | `B2C (26) ⊔ B2B (01) ⊔ Buyout (01)`; штрафы `0` в НУ; биекция треков ЕАЭС (`<= 7 дн.` vs `<= 10 р.д.`) | `mkt_vat_partition_conservation_gate` + golden-векторы СПП WB (ст. 162 НК), баллов Ozon и статформ ФТС. |
