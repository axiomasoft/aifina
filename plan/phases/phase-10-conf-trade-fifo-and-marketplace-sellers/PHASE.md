# Phase 10 — Конфигурация «Торговля, Склад `FIFO/AVCO` и Селлеры WB / Ozon / Я.Маркет»

> **Эшелон поставки:** `Stage 2 (M3 Trade, Zero-Reposting Inventory & Marketplace Sellers)`
> **Входной рубеж:** [`P8.7`](../phase-08-agentools-mcp-ai-copilots-and-airgap/P8.7-m1-core-qualification-harness-and-double-review-gate.md) (**M1 Core Release Gate**).
> **Выходной рубеж фазы:** [`P10.6`](./P10.6-eaeu-dual-track-mp-buyout-upd-and-fts-statform.md) + вердикт `Phase GREEN Auditor`.
> **Нормативная база:** [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](../../EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) · [`ADR-041..ADR-046`](../../decisions/06-trade-inventory-and-marketplace-sellers.md) · [`ADR-026`](../../decisions/04-tax-fsbu-regcloud-and-ens.md) · [`Домен 07`](../../domains/07-trade-fifo-inventory-and-marketplace-sellers.md) · [`DDL-04 §4`](../../specs/ddl/04-studio-ai-seams-and-configurations-tables.md) · [`Поток 04 E2E-19`](../../specs/flows/04-marketplace-sellers-payroll-zup-and-ecosystem-seams.md) · [`S05 Инварианты`](../../specs/safety/01-formal-accounting-and-tax-invariants.md) · [`Golden Семейство 10`](../../specs/safety/02-statutory-golden-vectors-and-xsd-ks-harness.md).

---

## 1. Цель фазы и незыблемые архитектурные инварианты

**Цель `Phase 10`** — реализовать полнофункциональные first-party конфигурации `configurations/conf-trade-warehouse` (`slot = 'conf:trade_warehouse'`) и `configurations/conf-marketplace-sellers` (`slot = 'conf:marketplace_sellers'`), ликвидирующие каскадное перепроведение прошлых периодов и вырождение СЛАУ РАУЗ, зависшие копейки на счетах `41.01`/`45.01` при нулевом остатке, ошибки Честного ЗНАКа на FBS/FBO и расхождения налоговой базы селлеров WB, Ozon и Яндекс.Маркет в 2026+ годах.

### Сквозные инварианты фазы (`Phase 10 Invariants`)

1. **`ZQC-01` и `DAG-02` (Разделение физического и стоимостного контуров склада, `ADR-041`):**
   - физический контур (`inv_stock_movement`, `inv_availability_slot` `K = 16`, `inv_stock_balance_proj`, `WorkPersistence.lockOrderedKeys()` по `COLLATE "C"`) работает без денежных колонок в `int64` `qty_micro` (`10^6`, `0` `double`);
   - стоимостной append-only контур (`inv_cost_lot`, `inv_cost_consumption`, `inv_cost_adjustment`, `inv_cost_lot_state`) оценивает запасы по ФСБУ 5/2019 методами `FIFO` и скользящей `AVCO` со строгим терминальным замком **`remaining_qty_micro = 0 <=> remaining_cost_minor = 0`** (`0` вечных копеек);
   - граф `inv_lot_lineage` строго ацикличен (`CHECK (parent_lot_seq < child_lot_seq)`), наследует `root_lot_id`, `orig_acquisition_date` и `customs_rnpt_code` на склады FBO `45.01` и питает коммутативную решётку 3 условий КУДиР УСН 15% `E(t) = min(P_cum, S_cum)` (`USN-MON-04`, побайтово идентичный итог при всех `24` перестановках ввода).
2. **`LC-DAG-07` и `CLOSE-11` (Отрицательные остатки, `60.неотф`, опоздавшие ТЗР/УКД и ФСБУ 28/2023 без перепроведения, `ADR-042`):**
   - технологический минус открывает `inv_short_position`, погашаемый при опоздавшем приходе догоняющей проводкой `ΔC = C_actual - C_prov` без мутации продажи `D_sale`;
   - неотфактурованные поставки (`60.неотф`) жёстко блокируют счёт `19` и вычет НДС до получения УПД `5.03`;
   - опоздавшие ТЗР и УКД поставщика обходят `inv_lot_lineage` по тождеству `Q_own + Q_fbo + Q_kit + Q_cogs === Q_0`, распределяя копейки через `MoneyAllocation` с маршрутизацией закрытых периодов через `PeriodCloseService.resolveAdjustmentTarget` (ПБУ 22/2010 + барьер ст. 54 НК РФ `25% > 20%`).
3. **`FBO-OWN-05` и `KIZ-FBS-12` (Честный ЗНАК и гибридная маршрутизация РНПТ, `ADR-043`):**
   - поставка FBO формирует УПД `5.03` (`Функция="ДОП"`, `СпОбстФДОП="00005"`) на `45.01` с `0` выручки `90.01` и переводит КИЗ в `FBO_AGENT_00005`; отгрузка FBS/DBS блокируется без полного `kiz_full_gs1_crypto` и ставит самостоятельный вывод селлером в ГИС МТ (Ozon до отгрузки, WB/ЯМ `<= 3` р.д.);
   - `RnptTaxRouter` на УСН `5%/7%` направляет покупку прослеживаемого товара в **Отчёт КНД `1169010`** (нет вычета НДС -> не Раздел 8!), а реализацию — в **Раздел 9 Декларации по НДС** без дублирования.
4. **`IDEMP-08` (Потоковый конвейер WB / Ozon / Я.Маркет и нулевая дельта выплаты, `ADR-044`):**
   - актуальные API 2026+ скачиваются через `Proxyma`, архивируются в `Vaulter` 402-ФЗ и разбираются в `O(1)` памяти в `bwrap --unshare-net --tmpfs /run` (`calamine =0.26.1`, защита от Zip-bomb `128 MiB`);
   - идемпотентность строк в `mkt_seller_report_line` обеспечивается `BLAKE3` без мутабельных `paymentStatus`/`bankOrderDate`, а СУБД-замок `CHECK (posting_status <> 'POSTED' OR reconciliation_delta_minor = 0)` блокирует проведение при невязке `>= 1` коп.
5. **`MKT-TAX-03`, `VAT-SPLIT-09` и `TAX-DED-10` (Налоговая математика селлера 2026+, `ADR-045`):**
   - запрет расчёта налога от `Дт 51 Кт 76.09`; отрицательное ВВ WB облагается расчётным НДС по пп. 2 п. 1 ст. 162 НК РФ (**КВО `26`**); баллы Ozon разделены темпоральным рубильником `.atcp` `<= 2026-11-30` vs `>= 2026-12-01`; штрафы площадок имеют `is_tax_deductible = false`; Книга продаж разбита дизъюнктно `B2C (КВО 26) ⊔ B2B (КВО 01) ⊔ Buyout (КВО 01)`.
6. **`EAEU-06` (Двухтрековый комплаенс продаж в ЕАЭС, `ADR-046`):** выкуп площадкой в РФ (`MP_DOMESTIC_BUYOUT_UPD_7D`, SLA `<= min(notify + 7 дн., конец месяца)`, `EXEMPT_FILED_BY_MP`) против прямого экспорта (`DIRECT_EXPORT_FTS_STATFORM_0VAT`, XML статформы ФТС `<= 10-й р.д.`, трекер `180` дней ст. 165 НК РФ для B2B `0%`).

---

## 2. Граф зависимостей карточек фазы (`parallel = 1`)

```mermaid
flowchart LR
    P8_7["P8.7: M1 Core Release Gate"] --> P10_1["P10.1: Двухконтурный склад FIFO/AVCO, ZQC-01 и граф inv_lot_lineage"]
    P10_1 --> P10_2["P10.2: Мост inv_short_position, 60.неотф, DAG опоздавших ТЗР и ФСБУ 28"]
    P10_2 --> P10_3["P10.3: Автомат Честный ЗНАК (FBO 00005 vs FBS) и гибридный роутер РНПТ"]
    P10_3 --> P10_4["P10.4: Потоковый конвейер WB/Ozon/ЯМ, BLAKE3 IDEMP-08 и дельта 0 со счётом 51"]
    P10_4 --> P10_5["P10.5: Налоги селлера 2026+ (СПП ст. 162 НК, баллы Ozon, КВО 26 vs 01)"]
    P10_5 --> P10_6["P10.6: Двухтрековый комплаенс ЕАЭС (УПД <= 7 дн. vs Статформа ФТС + НДС 0%)"]
    P10_6 --> P12_1["P12.1: Строительство ПБУ 2/2008 и Холдинг ВГО (Phase 12)"]
```

---

## 3. Сводная матрица карточек `Phase 10`

P10.1 фиксирует на одном примере количество, стоимость и происхождение партии. Для P10.2 передайте отрицательную позицию и позднее поступление. В P10.4 Hydrogen реализует потоковый разбор отчётов по образцам провайдеров. Конечную проводку и налоговую классификацию проверьте на том же идентификаторе выплаты.

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P10.1` | [`P10.1-split-stock-cost-ledger-fifo-avco-zqc01-and-lot-lineage.md`](./P10.1-split-stock-cost-ledger-fifo-avco-zqc01-and-lot-lineage.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P8.7` | `parallel = 1` | `Stage 2 (M3)` |
| `P10.2` | [`P10.2-short-positions-unbilled-60-late-tzr-dag-and-fsbu28.md`](./P10.2-short-positions-unbilled-60-late-tzr-dag-and-fsbu28.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (medium)` | `P10.1` | `parallel = 1` | `Stage 2 (M3)` |
| `P10.3` | [`P10.3-chestny-znak-fbo-fbs-kiz-and-rnpt-hybrid-routing.md`](./P10.3-chestny-znak-fbo-fbs-kiz-and-rnpt-hybrid-routing.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `agy/gemini-4-carbon-medium` | `P10.2` | `parallel = 1` | `Stage 2 (M3)` |
| `P10.4` | [`P10.4-wb-ozon-ym-streaming-reports-blake3-and-zero-delta51.md`](./P10.4-wb-ozon-ym-streaming-reports-blake3-and-zero-delta51.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `agy/gemini-4-carbon-medium` | `P10.3` | `parallel = 1` | `Stage 2 (M3)` |
| `P10.5` | [`P10.5-seller-tax-2026-spp-ozon-points-and-kvo26-kvo01-split.md`](./P10.5-seller-tax-2026-spp-ozon-points-and-kvo26-kvo01-split.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P10.4` | `parallel = 1` | `Stage 2 (M3)` |
| `P10.6` | [`P10.6-eaeu-dual-track-mp-buyout-upd-and-fts-statform.md`](./P10.6-eaeu-dual-track-mp-buyout-upd-and-fts-statform.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `codex/gpt-6.2-astra (medium)` | `P10.5` | `parallel = 1` | `Stage 2 (M3)` |

---

## 4. Критерий приёмки `Phase GREEN Auditor` (`Phase 10`)

Запускается Оркестратором строго после `git merge --ff-only` закрывающей карточки **`P10.6`** в свежем `:ro` контексте не-автора фазы (`codex/gpt-6.2-astra` внутри `bwrap --ro-bind` без `.git/`):

1. **Квитанции кросс-провайдерного ревью (`ADR-075`):** все 6 карточек `P10.1..P10.6` закрыты валидными `APPROVED` (либо `CONDITIONAL_PASS_MECHANICAL` с подтверждением `Adversarial Verifier`), `round3 == 0`.
2. **Неприкосновенность границ и эталонов (`D6-2`):** `0` модификаций в `tools/statutory_harness/vectors/**`, `vectors.lock.json` и внешних репозиториях (`expectedCorePackages = 17` в `dep_graph_check.dart` сохранён).
3. **Математическая и регуляторная верификация:**
   - все `1 000` stateful property-трасс `ZQC-01`, `DAG-02`, `USN-MON-04` (`24` перестановки), `LC-DAG-07` и `VAT-SPLIT-09` зелёные на SQLite 3 STRICT и PostgreSQL 19 FORCE RLS (`0 skipped`);
   - весь эталонный пул семейства `10_sellers_wb_ozon_eaeu` (28 векторов) и сквозной поток `E2E-19` проходят с `0` копеек расхождения и валидной офлайн XSD-проверкой УПД `5.03` (`00005`), КНД `1169010` и статформ ФТС в `crates/aifina-rs/crates/aifina-xml-xsd`.
4. **Калибровка `retrospective-tune`:** фактическая доля `first_pass` записана, журнал `${AIFINA_SUPERVISOR_STATE_DIR}/plan-retrospective-log.jsonl` актуален.

Порог `first_pass >= 85%` служит ориентиром для настройки следующих назначений. Супервизор записывает фактическую долю по всем закрытым карточкам фазы в `${AIFINA_SUPERVISOR_STATE_DIR}/plan-retrospective-log.jsonl`. Статус GREEN определяется квитанциями и выполнением проверок качества.

### Повторная проверка на итоговом коммите фазы

Супервизор выполняет блок из корня отдельного чистого worktree итогового `CANDIDATE_SHA` с тестовыми SQLite и PostgreSQL. В пакет для read-only аудитора входят SHA, вывод команд, коды возврата и доказательства по перечисленным выше условиям. Аудитор сверяет их с квитанциями карточек.

```bash
set -euo pipefail
test "$(git rev-parse --verify HEAD)" = "${CANDIDATE_SHA:?Укажите итоговый SHA фазы}"
test -z "$(git status --porcelain)"
dart run tools/gates/canary_lint_gate.dart --expect=17
dart run tools/ctx/bin/ctx.dart verify-freshness
dart run tools/gates/run_tests_zero_skip.dart --packages=configurations/conf-trade-warehouse,configurations/conf-marketplace-sellers --tags=sqlite,pg,property
cargo test --manifest-path crates/aifina-rs/Cargo.toml -p aifina-xml-xsd
dart run tools/statutory_harness/bin/run_statutory_gate.dart --family=10_sellers_wb_ozon_eaeu --offline-xsd
dart run tools/gates/rls_mutation_suite.dart --expect-killed=14
```
