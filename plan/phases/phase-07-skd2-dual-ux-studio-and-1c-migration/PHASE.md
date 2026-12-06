# Phase 07 — СКД 2.0, Двуликий UX (`AxDataGrid`), Конструктор `AiFina Studio` и Миграция из 1С

> **Профиль поставки:** `M1 Core` (`--profile=m1-core` и `--profile=full`)
> **Репозиторий исполнения:** `/home/vostrikov/projects/aifina` (строгий режим `parallel = 1`, слияние кандидатов исключительно через `git merge --ff-only`)
> **Входной рубеж:** закрытая карточка `P6.8` (`Phase 06 GREEN`)
> **Выходной рубеж:** закрытая карточка `P7.8` + вердикт `Phase GREEN Auditor` перед открытием `P8.1`
> **Первичные источники истины:** [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](../../EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) · [`Домен 05`](../../domains/05-skd2-analytics-dual-persona-ux-and-1c-migration.md) · [`Домен 09`](../../domains/09-aifina-studio-dev-sdk-2-and-fluent-query-dsl.md) · [`DDL-04`](../../specs/ddl/04-studio-ai-seams-and-configurations-tables.md) · [`S03.03`](../../specs/contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md) · [`ADR-052..061`](../../decisions/08-skd2-ux-and-1c-migration.md)

---

## 1. Архитектурная цель и незыблемые инварианты фазы

Фаза `07` превращает транзакционное мультикнижное ядро, налоговые движки РФ 2026+ и юридически значимый документооборот предыдущих фаз в полноценную рабочую среду владельца бизнеса, главного бухгалтера и внедренца, обеспечивая бесшовный переезд реальных организаций из зоопарка конфигураций «1С:Предприятие 8.3» за первые 15 минут онбординга (`D73`).

### Железные инварианты `Phase 07`
1. **Единственность и копеечная точность СКД 2.0 (`INV-SEM-1`, `ADR-052`):** 100% отчётов `RSBU` и `MGMT`, виджетов кокпита и экспортеров `.xlsx` / `Typst` работают исключительно поверх компилятора `SemanticQuery` v2 (`AxiomaAnalyticsOnlySemanticQuery`, `0` сырого SQL вне `axioma_data`). Для активно-пассивных счетов (`60, 62, 68, 69, 71, 75, 76`) развёрнутое сальдо считается строго алгоритмом `Expand-Bifurcate-Rollup` на атомарном зерне расчётов `settlement_grain`, а `Lambda Tail Merge` по кубам `rpt_rollup_account_day`, `rpt_rollup_analytic_month`, `rpt_rollup_corr_month` и хвосту `fin_journal_line` гарантирует метаморфическое тождество с прямым агрегатом сырых проводок до `0` копеек при `p95 <= 150 мс` на 10 млн строк (с делегированием выборок `> 50M` строк через `AnalyticalEnginePort` в `crates/aifina-rs/crates/aifina-olap` DuckDB).
2. **Защита зарплатной и управленческой тайны от атаки вычитанием (`INV-SEM-2`, `INV-DRILL-1`):** на глобальных KPI, БФО и вызовах MCP действует `reject_on_partial` (`ERR_SCOPE_PARTIAL_RESTRICTED`), а в рабочих ведомостях — `Sealed Contour Projection` (`SCP`) с двуногой фильтрацией `is_sensitive = true`, балансирующей строкой `__SEALED__` и когортным поглощением `k >= 3` по `HMAC_SHA256`. Каждая ячейка каждого отчёта несёт детерминированный URI расшифровки `INV-DRILL-1` вплоть до первичного документа и скана в `Vaulter`.
3. **Антикоррупционный фасад грида и двуликий UX без модального стекинга (`ADR-053`, `ADR-054`, `D28`):** прямой импорт `trina_grid` вне `third_party/trina_grid_lean` и приватного адаптера заблокирован линтом `AxiomaNoDirectTrinaGrid`. Наружу экспортируется `AxDataGrid` (`editableSheet` + колоночный `analyticalPivot` на `TableView` без `Map` на ячейку) с курсорной виртуализацией `AxWindowedGridSource` (`<= 600` строк в RAM на `100k+` строк) и серверными итогами `AxStickyTotalsSpec`. Компилятор `AxfCompiler` удерживает 2D-бюджет (`<= 7±2` секций, глубина `<= 2`, `0` modal-on-modal), нейтральную семантику штатных налоговых оттоков ЕНП (`intent: neutral`), переключение черновиков Главбуха за `<= 50 мс` (`PrefetchRingBuffer`) и тройной физический запрет `dart2js` (`Flutter 3.47.3 dart2wasm + skwasm`).
4. **Бесшовная расширяемость `AiFina Studio` без блокировок БД и `&Вместо` (`ADR-058..061`):** пользовательские справочники, документы и регистры публикуются за `< 10 мс` в `Zero-DDL` таблицах `cst_*` (`0` синхронных `ALTER TABLE`, `GIN jsonb_path_ops` + фоновый `CREATE INDEX CONCURRENTLY` при `SET lock_timeout = '2s'`), изолируют тесты и патчи `StudioVibeAgent` флагом `is_sandbox = 1` (`OverlaySandbox`), сохраняют `UUIDv7` идентичность в `IrKeyLedger`, хирургически синхронизируют код через `StudioAstPatcher` и исполняют синхронные хуки `module_hooks.wasm` в `crates/aifina-rs/crates/aifina-wasm-host` (`WASI 0.2`, `fuel <= 10M`, `RAM <= 16 MiB`, `epoch <= 15 ms`, `0` ФС/сети) строго внутри `SAVEPOINT sp_module_hook`.
5. **Математическая сходимость миграции из 1С и квартального `Parallel Run` (`ADR-055`, `ADR-056`, `INV-MIG-1..6`):** открытая BSL-обработка `AiFina_Extractor.epf` проходит аудит `БезопасныйРежим = Истина` (`1С:Фреш`, курсоры `ПЕРВЫЕ 2000`, граница `23:59:59 Включая`), приёмник `crates/aifina-rs/crates/aifina-xml-xsd` разбирает `.afmig`, `EnterpriseData 1.5..1.20` и `Zero-EPF` внутри `bwrap --unshare-net`, а финализация остатков заблокирована до прохождения 3-Gate сверки `INV-MIG-3`: `Balance(suspense_balancing) === 0 коп.`, `RowCount(suspense_unmapped) === 0`, копеечное равенство 7 субкниг синтетике ГК и соблюдение классов Баланса ФСБУ 4/2023. Режим `Parallel Run` сторнирует ретро-правки 1С исключительно красным сторно (`red_negative`) и сверяет ОСВ/Книги НДС/КУДиР в `OnecDiffEngine` до `0,01 ₽`.

---

## 2. Граф зависимостей карточек фазы (`DAG Phase 07`)

```mermaid
flowchart TD
    P6_8["P6.8: БФО ФСБУ 4/2023 XSD 5.11 (Вход из Phase 06)"]
    P7_1["P7.1: Ядро СКД 2.0 (SemanticQuery v2, rpt_rollup_*, aifina-olap, INV-SEM-2)"]
    P7_2["P7.2: Пакет отчётов РСБУ и MGMT (ОСВ, Шахматка, P&L мост, ДДС, INV-DRILL-1, ZIP64 .xlsx)"]
    P7_3["P7.3: Вендоринг trina_grid_lean и фасад AxDataGrid (100k+ строк, <=600 в RAM)"]
    P7_4["P7.4: Двуликий UX AXF v1 (Кокпит Владельца <=10с, Пульт Главбуха <=50мс, dart2wasm)"]
    P7_5["P7.5: Конструктор AiFina Studio (AxiomaIR v2.0, Zero-DDL cst_*, OverlaySandbox)"]
    P7_6["P7.6: Песочница module_hooks.wasm (WASI 0.2, SAVEPOINT), StudioAstPatcher и StudioVibeAgent"]
    P7_7["P7.7: AiFina_Extractor.epf (УФ/ОФ, БезопасныйРежим) и приёмник .afmig / ED в bwrap"]
    P7_8["P7.8: Двойной счёт 000, 7 субкниг, AiCoaMapper, 3-Gate INV-MIG-3 и Parallel Run"]
    P8_1["P8.1: Stateless MCP 2026-07-28 (Переход в Phase 08)"]

    P6_8 --> P7_1
    P7_1 --> P7_2
    P7_1 --> P7_3
    P7_2 --> P7_4
    P7_3 --> P7_4
    P7_4 --> P7_5
    P7_5 --> P7_6
    P7_2 --> P7_7
    P7_6 --> P7_7
    P7_6 --> P7_8
    P7_7 --> P7_8
    P7_8 --> P8_1
```

---

## 3. Сводная матрица карточек `Phase 07` (`ADR-075`)

P7.1 передаёт типизированный SemanticQuery и набор строк с известной ОСВ. Hydrogen использует их в стандартном отчёте, гриде и макетах обеих персон. Для P7.5/P7.6 зафиксируйте ввод расширения и контроль отката. P7.7 подготавливает манифест выгрузки, P7.8 сравнивает обороты, остатки и миграционный счёт на одном наборе.

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P7.1` | [`P7.1-skd2-semantic-query-rpt-rollups-and-aifina-olap.md`](./P7.1-skd2-semantic-query-rpt-rollups-and-aifina-olap.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P6.8` | `parallel = 1` | `M1` |
| `P7.2` | [`P7.2-statutory-and-mgmt-reports-osv-chess-cf-and-drilldown.md`](./P7.2-statutory-and-mgmt-reports-osv-chess-cf-and-drilldown.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `agy/gemini-4-carbon-medium` | `P7.1` | `parallel = 1` | `M1` |
| `P7.3` | [`P7.3-trina-grid-lean-vendor-and-axdatagrid-100k-virtualized.md`](./P7.3-trina-grid-lean-vendor-and-axdatagrid-100k-virtualized.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `agy/gemini-4-carbon-medium` | `P7.1` | `parallel = 1` | `M1` |
| `P7.4` | [`P7.4-dual-persona-axf-owner-10s-cockpit-and-chief-workbench.md`](./P7.4-dual-persona-axf-owner-10s-cockpit-and-chief-workbench.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `agy/gemini-4-carbon-medium` | `P7.2, P7.3` | `parallel = 1` | `M1` |
| `P7.5` | [`P7.5-aifina-studio-ir-v2-zero-ddl-cst-and-overlay-sandbox.md`](./P7.5-aifina-studio-ir-v2-zero-ddl-cst-and-overlay-sandbox.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P7.4` | `parallel = 1` | `M1` |
| `P7.6` | [`P7.6-studio-wasm-hooks-savepoint-and-ast-patcher.md`](./P7.6-studio-wasm-hooks-savepoint-and-ast-patcher.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-xhigh` | `codex/gpt-6.2-astra (high)` | `P7.5` | `parallel = 1` | `M1` |
| `P7.7` | [`P7.7-onec-extractor-epf-afmig-unpacker-and-enterprisedata.md`](./P7.7-onec-extractor-epf-afmig-unpacker-and-enterprisedata.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `codex/gpt-6.2-astra (medium)` | `P7.2, P7.6` | `parallel = 1` | `M1` |
| `P7.8` | [`P7.8-migration-dual-000-ai-coa-mapper-3gate-and-parallel-run.md`](./P7.8-migration-dual-000-ai-coa-mapper-3gate-and-parallel-run.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (medium)` | `P7.6, P7.7` | `parallel = 1` | `M1` |

---

## 4. Критерий приёмки `Phase GREEN Auditor` (после слияния `P7.8`)

Свежий read-only контекст `Phase GREEN Auditor` (не-автор карточек фазы внутри ядерной `bwrap --ro-bind` без `.git`) обязан подтвердить `GREEN` по всем 7 контрольным пунктам до запуска `P8.1`:

1. **Кросс-провайдерные квитанции ревью:** в `${AIFINA_SUPERVISOR_STATE_DIR}/reviews/review-attempts.jsonl` зафиксированы валидные квитанции `APPROVED` (либо закрытые `Adversarial Verifier` единичные `CONDITIONAL_PASS_MECHANICAL`) для всех `8` задач `P7.1..P7.8` с соблюдением `executor_provider != reviewer_provider` и `round <= 2` (`round3 == 0`).
2. **Неизменность эталонного корпуса и изоляция SDK:** `tools/gates/verify_corpus_lock.dart` подтверждает совпадение Merkle-корня `tools/statutory_harness/vectors.lock.json`, а в `../packages/erp-sdk` отсутствует строка `aifina`.
3. **Инварианты СКД 2.0 и отчётности (`P7.1`, `P7.2`):** зелёный прогон метаморфических тестов `Lambda Tail Merge === Raw fin_journal_line`, разворота `Expand-Bifurcate-Rollup`, моста `MGMT <-> RSBU` (`INV-FIN-03`), тождества прямого и косвенного ДДС до `0` копеек, защиты `INV-SEM-2` (`SCP k >= 3`) и `ZIP64 .xlsx` в `crates/aifina-rs/crates/aifina-render`.
4. **Чистота `AxDataGrid`, 2D-бюджета `AXF v1` и тройной бан `dart2js` (`P7.3`, `P7.4`):** `0` импортов `trina_grid` вне `third_party/trina_grid_lean` и приватного адаптера, `<= 600` строк в LRU-кэше на выборке `100 000` строк, `0` артефактов `*.dart.js` в сборке `Flutter 3.47.3 dart2wasm + skwasm`.
5. **Безопасность `AiFina Studio` и `module_hooks.wasm` (`P7.5`, `P7.6`):** `0` синхронных `ALTER TABLE` при публикации сущностей `cst_*`, изоляция `is_sandbox = 1` (`M12` в `rls_mutation_suite`), идемпотентность `StudioAstPatcher` и гарантированный `ROLLBACK TO SAVEPOINT sp_module_hook` при превышении `10 000 000` инструкций, `16 MiB` RAM или `15 ms` в `crates/aifina-rs/crates/aifina-wasm-host`.
6. **Достоверность миграции из 1С (`P7.7`, `P7.8`):** `0` вызовов `Выполнить`/`Вычислить`/`COMОбъект` в `tools/1c-extractor/*.bsl`, разбор `.afmig` и `EnterpriseData` в `bwrap --unshare-net --tmpfs /run`, сходимость 3-Gate `INV-MIG-3` (`000.balancing === 0`, `000.unmapped rows === 0`, 7 субкниг === ГК) и нулевая дельта `OnecDiffEngine` на ретро-правках `Parallel Run`.
7. **Полный прогон `aifina-gate.sh`:**

```bash
#!/usr/bin/env bash
set -euo pipefail
cd "${AIFINA_REPO_DIR:?candidate checkout required}"

assert_no_matches() {
  local pattern="$1"
  shift
  local rc=0
  grep -rnE -- "$pattern" "$@" >/dev/null 2>&1 || rc=$?
  if [[ "$rc" -eq 0 ]]; then
    echo "FORBIDDEN PATTERN MATCHED: $pattern in $*" >&2
    grep -rnE -- "$pattern" "$@" >&2 || true
    exit 1
  elif [[ "$rc" -gt 1 ]]; then
    echo "SEARCH ERROR (exit $rc) for pattern: $pattern" >&2
    exit "$rc"
  fi
}

assert_no_matches_ci() {
  local pattern="$1"
  shift
  local rc=0
  grep -rniE -- "$pattern" "$@" >/dev/null 2>&1 || rc=$?
  if [[ "$rc" -eq 0 ]]; then
    echo "FORBIDDEN PATTERN MATCHED (CI): $pattern in $*" >&2
    grep -rniE -- "$pattern" "$@" >&2 || true
    exit 1
  elif [[ "$rc" -gt 1 ]]; then
    echo "SEARCH ERROR (exit $rc) for pattern: $pattern" >&2
    exit "$rc"
  fi
}

bash tools/bin/aifina-gate.sh fast
assert_no_matches_ci '(Выполнить[[:space:]]*\(|Вычислить[[:space:]]*\(|Новый[[:space:]]+COMОбъект)' tools/1c-extractor
assert_no_matches 'package:trina_grid/' apps packages modules configurations
test ! -f apps/aifina-client/build/web/main.dart.js
cargo test --manifest-path crates/aifina-rs/Cargo.toml -p aifina-olap -p aifina-wasm-host -p aifina-xml-xsd -p aifina-render
echo "PHASE 07 GREEN AUDIT: PASSED"
```
