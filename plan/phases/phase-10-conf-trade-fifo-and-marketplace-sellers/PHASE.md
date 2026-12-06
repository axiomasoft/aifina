# Phase 10 — Ядро склада (`crates/aifina-stock`) и конфигурации `configs/trade` и `configs/marketplaces` (`FIFO/AVCO`, Честный ЗНАК, РНПТ, WB / Ozon / Я.Маркет и ЕАЭС)

> **Архитектурный оверрайд ([`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md)):** Фаза 10 полностью приведена к стеку **AiFina 2.0 (Unified Rust Core, Edition 2024, `rustc >= 1.99.1`, `#![forbid(unsafe_code)]`)** без серверного Dart/Relic/Drift/FFI/Sidecar. **Критическое изменение DAG ([`v2/01 §1`](../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md)):** универсальное количественно-партионное ядро склада выделяется в **Core SDK Level 3 (`crates/aifina-rs/crates/aifina-stock`, `0%` страновых токенов, `StockId` `stk_01J...`, `QtyMicro` `i64`)**, благодаря чему `configs/trade`, `configs/marketplaces` и `configs/construction` (`P12.1`) зависят от `aifina-stock` строго ациклично (`0` циклов). Отраслевая логика живёт в `configs/trade/` и `configs/marketplaces/` (Rust-крейты + декларативные `.afpkg` схемы Управляемых форм 2.0 [`v2/03`](../../specs/v2/03-studio-managed-forms-and-3level-sdk.md) для тонких клиентов Flutter Native и React 19 Web), страновые правила и коннекторы — в `packs/ru/` (`.atcp`, `packs/ru.wasm`, async Outbox [`v2/02`](../../specs/v2/02-universal-tax-engine-and-packs.md)), а потоковый разбор `.xlsx/.xlsb/.zip` — на `calamine >= 0.39.0` строго внутри `crates/aifina-parser-sandbox`. Все бухгалтерские, налоговые, юридические и RLS-инварианты сохранены на 100%.

> **Эшелон поставки:** `Stage 2 (M3 Trade, Zero-Reposting Inventory & Marketplace Sellers)`
> **Входной рубеж:** [`P8.7`](../phase-08-agentools-mcp-ai-copilots-and-airgap/P8.7-m1-core-qualification-harness-and-double-review-gate.md) (**M1 Core Release Gate**).
> **Выходной рубеж фазы:** [`P10.6`](./P10.6-eaeu-dual-track-mp-buyout-upd-and-fts-statform.md) + вердикт `Phase GREEN Auditor`.
> **Нормативная база:** [`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md) · [`v2/01`](../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`v2/02`](../../specs/v2/02-universal-tax-engine-and-packs.md) · [`v2/03`](../../specs/v2/03-studio-managed-forms-and-3level-sdk.md) · [`v2/04`](../../specs/v2/04-execution-sequence-and-jit-playbook.md) · [`MODULE-NAMING-AND-BOUNDARIES.md`](../../MODULE-NAMING-AND-BOUNDARIES.md) · [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](../../EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) · [`ADR-041..ADR-046`](../../decisions/06-trade-inventory-and-marketplace-sellers.md) · [`ADR-026`](../../decisions/04-tax-fsbu-regcloud-and-ens.md) · [`Домен 07`](../../domains/07-trade-fifo-inventory-and-marketplace-sellers.md) · [`DDL-00`](../../specs/ddl/00-conventions-types-triggers-and-rls-templates.md) · [`DDL-04 §4`](../../specs/ddl/04-studio-ai-seams-and-configurations-tables.md) · [`Поток 04 E2E-19`](../../specs/flows/04-marketplace-sellers-payroll-zup-and-ecosystem-seams.md) · [`S05 Инварианты`](../../specs/safety/01-formal-accounting-and-tax-invariants.md) · [`Golden Семейство 10`](../../specs/safety/02-statutory-golden-vectors-and-xsd-ks-harness.md).

---

## 1. Цель фазы и незыблемые архитектурные инварианты

**Цель `Phase 10`** — реализовать универсальный Core SDK модуль склада **`crates/aifina-rs/crates/aifina-stock`** (Level 3 DAG, `0%` страновой логики) и полнофункциональные first-party конфигурации **`configs/trade/`** (`slot = 'conf:trade'`) и **`configs/marketplaces/`** (`slot = 'conf:marketplaces'`) в связке с российским пакетом **`packs/ru/`** (`.atcp` + `packs/ru.wasm` + async Outbox-коннекторы) и декларативными схемами **Управляемых форм 2.0 (`.afpkg`)**, ликвидирующие каскадное перепроведение прошлых периодов и вырождение СЛАУ РАУЗ, зависшие копейки на счетах `41.01`/`45.01` при нулевом остатке, ошибки Честного ЗНАКа на FBS/FBO и расхождения налоговой базы селлеров WB, Ozon и Яндекс.Маркет в 2026+ годах.

### Сквозные инварианты фазы (`Phase 10 Invariants`)

1. **`ZQC-01` и `DAG-02` (Универсальное двухконтурное ядро `aifina-stock`, `ADR-041`):**
   - физический контур (`inv_stock_movement`, `inv_availability_slot` `K = 16`, `inv_stock_balance_proj`, канонический `lock_ordered_keys()` по `COLLATE "C"` в `aifina-store-pg`/`aifina-store-sqlite`) работает без денежных колонок строго в `i64` `QtyMicro` (`10^6`, десятичной строкой на проводе, `0` `f32`/`f64`) с префиксными ULID `StockId` (`stk_01J...`);
   - стоимостной append-only контур (`inv_cost_lot`, `inv_cost_consumption`, `inv_cost_adjustment`, `inv_cost_lot_state`) оценивает запасы по ФСБУ 5/2019 методами `FIFO` и скользящей `AVCO` (`Money { minor: i64, currency }` + явный `RoundingMode`) со строгим терминальным замком **`remaining_qty_micro = 0 <=> remaining_cost_minor = 0`** (`0` вечных копеек);
   - граф `inv_lot_lineage` строго ацикличен (`CHECK (parent_lot_seq < child_lot_seq)`), наследует `root_lot_id`, `orig_acquisition_date` и `customs_rnpt_code` при передаче на склады FBO `45.01` и питает коммутативную решётку 3 условий КУДиР УСН 15% `E(t) = min(P_cum, S_cum)` в `packs/ru.wasm` (`USN-MON-04`, побайтово идентичный итог при всех `24` перестановках ввода).
2. **`LC-DAG-07` и `CLOSE-11` (Отрицательные остатки, `60.неотф`, опоздавшие ТЗР/УКД и ФСБУ 28/2023 без перепроведения, `ADR-042`):**
   - технологический минус открывает `inv_short_position` (с изоляцией по `gl_account_code`), погашаемый при опоздавшем приходе через `inv_short_position_cover` догоняющей проводкой `ΔC = C_actual - C_prov` без мутации продажи `D_sale`;
   - неотфактурованные поставки (`60.неотф`) жёстко блокируют счёт `19` и вычет НДС до получения УПД `5.03`;
   - опоздавшие ТЗР и УКД поставщика обходят `inv_lot_lineage` по тождеству `Q_own + Q_fbo + Q_kit + Q_cogs === Q_0`, распределяя копейки через `aifina-core::MoneyAllocation::allocate_lr` с маршрутизацией закрытых периодов через `aifina-ledger::PeriodCloseService::resolve_adjustment_target` (ПБУ 22/2010 + барьер ст. 54 НК РФ `25% > 20%`).
3. **`FBO-OWN-05` и `KIZ-FBS-12` (Честный ЗНАК и гибридная маршрутизация РНПТ, `ADR-043`):**
   - поставка FBO формирует УПД `5.03` (`Функция="ДОП"`, `СпОбстФДОП="00005"`) на `45.01` с `0` выручки `90.01` и переводит КИЗ в `FBO_AGENT_00005`; отгрузка FBS/DBS блокируется без полного `kiz_full_gs1_crypto` и ставит самостоятельный вывод селлером в ГИС МТ через Outbox-коннектор `packs/ru/connector` с `HumanActorProof` (Ozon до отгрузки, WB/ЯМ `<= 3` р.д.);
   - `RnptTaxRouter` (в `packs/ru` поверх `aifina-tax`) на УСН `5%/7%` направляет покупку прослеживаемого товара в **Отчёт КНД `1169010`** (нет вычета НДС -> не Раздел 8!), а реализацию — в **Раздел 9 Декларации по НДС** без дублирования (`Sec8_9 ∩ KND1169010 == ∅`).
4. **`IDEMP-08` (Потоковый конвейер WB / Ozon / Я.Маркет и нулевая дельта выплаты, `ADR-044`):**
   - актуальные API 2026+ скачиваются через `EgressPort` (GCRA + SSRF IP-pinning), архивируются в `FileCustodyPort` (Legal Hold 5 лет 402-ФЗ) и разбираются в `O(1)` памяти в **`crates/aifina-parser-sandbox`** (`bwrap --unshare-net --tmpfs /run` / `sandbox-exec` / `JobObject`, `calamine >= 0.39.0`, защита от Zip-bomb `128 MiB`, закрыт `RUSTSEC-2026-0628`);
   - идемпотентность строк в `mkt_seller_report_line` обеспечивается `BLAKE3` без мутабельных `paymentStatus`/`bankOrderDate`, а СУБД-замок `CHECK (posting_status <> 'POSTED' OR reconciliation_delta_minor = 0)` блокирует проведение при невязке `>= 1` коп.
5. **`MKT-TAX-03`, `VAT-SPLIT-09` и `TAX-DED-10` (Налоговая математика селлера 2026+, `ADR-045`):**
   - запрет расчёта налога от `Дт 51 Кт 76.09` (жёсткий барьер в `aifina-treasury` и `aifina-config-marketplaces`); все ставки `(rate_num, rate_den)` и темпоральные границы читаются строго через `aifina-tax` из `packs/ru/atcp/` (`0` хардкода в коде!);
   - отрицательное ВВ WB сальдируется помесячно в `mkt_reward_netting_period` и при чистом минусе облагается расчётным НДС по пп. 2 п. 1 ст. 162 НК РФ (**КВО `26`**); баллы Ozon разделены темпоральным рубильником `ru.atcp` `<= 2026-11-30` vs `>= 2026-12-01`; штрафы площадок имеют `is_tax_deductible = false`; Книга продаж разбита дизъюнктно `B2C (КВО 26) ⊔ B2B (КВО 01) ⊔ Buyout (КВО 01)`.
6. **`EAEU-06` (Двухтрековый комплаенс продаж в ЕАЭС, `ADR-046`):** выкуп площадкой в РФ (`MP_BUYOUT_DOMESTIC_UPD`, SLA `<= min(notify + 7 дн., конец месяца)`, `EXEMPT_FILED_BY_MP`) против прямого экспорта (`DIRECT_EXPORT_FTS_STATFORM_0VAT`, XML статформы ФТС `<= 10-й р.д.`, трекер `180` дней ст. 165 НК РФ для B2B `0%` вкл. УСН `5%/7%`, импортный трек КНД `1151088`).

---

## 2. Граф зависимостей карточек фазы (`parallel = 1`, строго ацикличный DAG)

```mermaid
flowchart LR
    P8_7["P8.7: M1 Core Release Gate"] --> P10_1["P10.1: Core SDK aifina-stock (FIFO/AVCO, ZQC-01, DAG-02) + configs/trade base"]
    P10_1 --> P10_2["P10.2: Мост inv_short_position, 60.неотф, DAG опоздавших ТЗР и ФСБУ 28"]
    P10_2 --> P10_3["P10.3: Автомат Честный ЗНАК (FBO 00005 vs FBS) и гибридный роутер РНПТ"]
    P10_3 --> P10_4["P10.4: Потоковый конвейер WB/Ozon/ЯМ (aifina-parser-sandbox + calamine >=0.39), BLAKE3 IDEMP-08 и дельта 0 со счётом 51"]
    P10_4 --> P10_5["P10.5: Налоги селлера 2026+ (aifina-tax + packs/ru: СПП ст. 162 НК, баллы Ozon, КВО 26 vs 01)"]
    P10_5 --> P10_6["P10.6: Двухтрековый комплаенс ЕАЭС (УПД <= 7 дн. vs Статформа ФТС + НДС 0% + КНД 1151088)"]
    P10_1 --> P12_1["P12.1: configs/construction (зависит от aifina-stock, 0 циклов с configs/trade!)"]
    P10_6 --> P12_1
```

---

## 3. Сводная матрица карточек `Phase 10`

`P10.1` создаёт универсальный Core SDK крейт `crates/aifina-rs/crates/aifina-stock` (Level 3 DAG) и фиксирует на одном примере количество (`QtyMicro`), стоимость (`Money`) и происхождение партии (`inv_lot_lineage`), плюс базовую оболочку `configs/trade/` и мост КУДиР `USN-MON-04` в `packs/ru`. Для `P10.2` передаётся отрицательная позиция (`inv_short_position`) и позднее поступление/ТЗР. В `P10.3` реализуются Честный ЗНАК, гибридный роутер РНПТ и валидация XML УПД `5.03` / КНД `1169010` через `libxml2` в `aifina-parser-sandbox`. В `P10.4` реализуется потоковый разбор отчётов маркетплейсов на `calamine >= 0.39.0` по образцам провайдеров. В `P10.5`–`P10.6` конечные проводки, налоговая классификация (через `aifina-tax` + `packs/ru`) и треки ЕАЭС проверяются на том же идентификаторе выплаты.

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
2. **Чистота DAG и неприкосновенность эталонов (`D6-2`, `v2/01 §1`):**
   - `0` модификаций в `tools/statutory_harness/vectors/**`, `vectors.lock.json` и за пределами `/home/vostrikov/projects/aifina`;
   - алгоритм Кана в `aifina-ci` подтверждает строгий 8-уровневый DAG (`aifina-stock` на Уровне 3, `configs/trade` и `configs/marketplaces` на Уровне 8, `0` циклов, `0` страновых токенов в `crates/aifina-stock` и `crates/aifina-tax`);
   - `.afpkg` схемы Управляемых форм 2.0 (`configs/trade/studio/*.aifina.yaml`, `configs/marketplaces/studio/*.aifina.yaml`) валидны по `aifina-cli check --json`.
3. **Математическая и регуляторная верификация:**
   - все `1 000` stateful `proptest`-трасс `ZQC-01`, `DAG-02`, `USN-MON-04` (`24` перестановки), `LC-DAG-07` и `VAT-SPLIT-09` (плюс `500` трасс `EAEU-06`) зелёные на SQLite `3.54+ STRICT` (`sqlite3mc 2.7.1`) и PostgreSQL 19 `FORCE RLS` (`0 skipped`);
   - весь эталонный пул семейства `10_sellers_wb_ozon_eaeu` (28 векторов) и сквозной поток `E2E-19` проходят с `0` копеек расхождения и валидной офлайн XSD-проверкой УПД `5.03` (`00005`), КНД `1169010` и статформ ФТС в `crates/aifina-rs/crates/aifina-xml-xsd` + `crates/aifina-rs/crates/aifina-parser-sandbox`.
4. **Калибровка `retrospective-tune`:** фактическая доля `first_pass` записана, журнал `${AIFINA_SUPERVISOR_STATE_DIR}/plan-retrospective-log.jsonl` актуален.

Порог `first_pass >= 85%` служит ориентиром для настройки следующих назначений. Супервизор записывает фактическую долю по всем закрытым карточкам фазы в `${AIFINA_SUPERVISOR_STATE_DIR}/plan-retrospective-log.jsonl`. Статус GREEN определяется квитанциями и выполнением проверок качества.

### Повторная проверка на итоговом коммите фазы

Супервизор выполняет блок из корня отдельного чистого worktree итогового `CANDIDATE_SHA` с тестовыми SQLite и PostgreSQL 19. В пакет для read-only аудитора входят SHA, вывод команд, коды возврата и доказательства по перечисленным выше условиям. Аудитор сверяет их с квитанциями карточек.

```bash
#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="${AIFINA_REPO_DIR:?candidate checkout required}"
MANIFEST="$REPO_DIR/crates/aifina-rs/Cargo.toml"

test "$(git -C "$REPO_DIR" rev-parse --verify HEAD)" = "${CANDIDATE_SHA:?Укажите итоговый SHA фазы}"
test -z "$(git -C "$REPO_DIR" status --porcelain)"

cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" \
  -p aifina-stock -p aifina-config-trade -p aifina-config-marketplaces \
  -p aifina-xml-xsd -p aifina-parser-sandbox -p aifina-treasury \
  --all-targets -- -D warnings

cargo run --manifest-path "$MANIFEST" -p aifina-ci -- canary \
  --expect-file "$REPO_DIR/tools/ci_canary_fixtures/expected_canary_hits.json"
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- lint
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- pooler-tx-lint
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- verify-corpus-lock \
  --manifest "$REPO_DIR/tools/statutory_harness/vectors.lock.json"
cargo run --manifest-path "$MANIFEST" -p aifina-ctx -- verify-freshness

cargo run --manifest-path "$MANIFEST" -p aifina-cli -- check --json "$REPO_DIR/configs/trade"
cargo run --manifest-path "$MANIFEST" -p aifina-cli -- check --json "$REPO_DIR/configs/marketplaces"

cargo run --manifest-path "$MANIFEST" -p aifina-ci -- zero-skip \
  --packages aifina-stock,aifina-config-trade,aifina-config-marketplaces,aifina-xml-xsd,aifina-parser-sandbox
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- statutory-gate \
  --family 10_sellers_wb_ozon_eaeu --offline-xsd
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- rls-mutation-suite --expect-killed 14

AIFINA_GATE_CARD="P10.6" \
AIFINA_PLAN_DIR="${AIFINA_PLAN_DIR:-$REPO_DIR/plan}" \
  bash "$REPO_DIR/tools/bin/aifina-gate.sh" full
```
