# Phase 07 — СКД 2.0 (`aifina-analytics`), Двуликий UX (`Flutter Native` + `React 19 Web`), Конструктор «Управляемые формы 2.0» (`aifina-studio`) и Миграция из 1С (`aifina-migration`)

> **Архитектурный оверрайд ([`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md)):** Фаза `07` полностью переведена на архитектуру **AiFina 2.0**: 100% аналитики СКД 2.0 (`crates/aifina-analytics` на PostgreSQL 19 `ROLLUP/CUBE` + `FORCE RLS` и SQLite `>= 3.54` без `DuckDB` на M1), Конструктора «Управляемые формы 2.0» (`crates/aifina-studio`), песочницы WASM 2A (`crates/aifina-wasm-host`, `Wasmtime =51.0.1`, `contracts/wit/aifina-docs.wit`) и миграции из 1С (`crates/aifina-migration` + `crates/aifina-parser-sandbox`) исполняются в **едином Rust Core**; оба ультра-тонких UI-клиента — **`apps/aifina-client`** (Native Flutter Desktop & Mobile ONLY, `0%` бизнес-логики, `0%` Flutter Web) и **`apps/aifina-web`** (React 19 / TypeScript `strict`, `0%` бизнес-логики, строковый `MoneyDto`) — рендерят один и тот же renderer-agnostic JSON-контракт `UiSchemaV2`.
>
> **Профиль поставки:** `M1 Core` (`--profile=m1-core` и `--profile=full`)
> **Репозиторий исполнения:** `/home/vostrikov/projects/aifina` (строгий режим `parallel = 1`, слияние кандидатов исключительно через `git merge --ff-only`)
> **Входной рубеж:** закрытая карточка `P6.8` (`Phase 06 GREEN`)
> **Выходной рубеж:** закрытая карточка `P7.8` + вердикт `Phase GREEN Auditor` перед открытием `P8.1`
> **Первичные источники истины:** [`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md) · [`Spec v2/01`](../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`Spec v2/03`](../../specs/v2/03-studio-managed-forms-and-3level-sdk.md) · [`Spec v2/04`](../../specs/v2/04-execution-sequence-and-jit-playbook.md) · [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](../../EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) · [`Домен 05`](../../domains/05-skd2-analytics-dual-persona-ux-and-1c-migration.md) · [`Домен 09`](../../domains/09-aifina-studio-dev-sdk-2-and-fluent-query-dsl.md) · [`DDL-04`](../../specs/ddl/04-studio-ai-seams-and-configurations-tables.md) · [`S03.03`](../../specs/contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md) · [`ADR-052..061`](../../decisions/08-skd2-ux-and-1c-migration.md)

---

## 1. Архитектурная цель и незыблемые инварианты фазы

Фаза `07` превращает транзакционное мультикнижное Rust-ядро, универсальный налоговый движок с пакетом `packs/ru` и юридически значимый документооборот предыдущих фаз в полноценную рабочую среду владельца бизнеса, главного бухгалтера и внедренца на нативном Desktop/Mobile (`apps/aifina-client`) и в браузере Cloud/On-Prem (`apps/aifina-web`), обеспечивая бесшовный переезд реальных организаций из зоопарка конфигураций «1С:Предприятие 8.3» за первые 15 минут онбординга (`D73`).

### Железные инварианты `Phase 07`
1. **Единственность и копеечная точность СКД 2.0 без `DuckDB` на M1 (`INV-SEM-1`, `ADR-052`, `v2/01`):** 100% отчётов `RSBU` и `MGMT`, виджетов кокпита и экспортеров (`rust_xlsxwriter >= 0.105` `constant_memory` + `Typst 0.15.1` `PDF/A-2u`) работают исключительно поверх Rust-компилятора `SemanticQuery` v2 в `crates/aifina-rs/crates/aifina-analytics` (`#![forbid(unsafe_code)]`, `0` сырого SQL вне `aifina-store-*`, **`0` `DuckDB` на M1** — в облаке/on-prem используется **PostgreSQL 19 `ROLLUP/CUBE` + Paired `FORCE RLS`**, в офлайне — **SQLite `>= 3.54` `STRICT` / индексированные представления**). Для активно-пассивных счетов (`60, 62, 68, 69, 71, 75, 76`) развёрнутое сальдо считается строго алгоритмом `Expand-Bifurcate-Rollup` на атомарном зерне расчётов `settlement_grain`, а `Lambda Tail Merge` по кубам `rpt_rollup_account_day`, `rpt_rollup_analytic_month`, `rpt_rollup_corr_month` и хвосту `fin_journal_line` / `fin_journal_corr_pair` гарантирует метаморфическое тождество с прямым агрегатом сырых проводок до `0` копеек при двигательном SLO `p95 <= 150 мс` на 10 млн строк.
2. **Защита зарплатной и управленческой тайны от атаки вычитанием (`INV-SEM-2`, `INV-DRILL-1`):** на глобальных KPI, БФО и вызовах MCP (`rmcp`) действует `reject_on_partial` (`ERR_SCOPE_PARTIAL_RESTRICTED`), а в рабочих ведомостях — `Sealed Contour Projection` (`SCP`) с двуногой фильтрацией `is_sensitive = true`, балансирующей строкой `__SEALED__`, когортным поглощением `k >= 3` по `HMAC_SHA256` и порогом доминирования топ-1 субъекта `<= 50%`. Каждая ячейка каждого отчёта несёт HMAC-подписанный URI расшифровки `INV-DRILL-1` вплоть до первичного документа `doc_01J...` и скана в `Vaulter` (`FileCustodyPort`).
3. **Единый JSON-контракт Управляемых форм 2.0 (`UiSchemaV2`) + два ультра-тонких UI-рендерера (`v2/03`, `ADR-053`, `ADR-054`):** `0%` бизнес-логики и `0%` прямых БД в обоих клиентах; `0%` Flutter Web (`main_web.dart`, `dart2js`, `dart2wasm`, `skwasm`, `flutter_bootstrap.js` полностью исключены!):
   - **`apps/aifina-client` (Thin Flutter Native Desktop & Mobile ONLY):** `AfFormRenderer` + `AxDataGrid` строго поверх **`two_dimensional_scrollables: ^0.5.7`** (`TableView.builder`, `trailingPinnedRowCount: 1` для `pinned_footer_rows`, 3-оконный LRU-кэш по `80` строк `<= 240` строк ≈ `1.3–1.9 MiB` Dart heap поверх явного `RustOpaque<GridSession>` через `flutter_rust_bridge = "=2.13.0"`; **`trina_grid`/`trina_grid_lean` запрещены**), 120 FPS (с Windows Skia opt-out `< 400 ms`) и серверные итоги `AxStickyTotalsSpec`.
   - **`apps/aifina-web` (Thin React 19 / TypeScript Cloud & On-Prem Web):** `AfFormRenderer.tsx` + `AfDataGrid.tsx` (`@tanstack/react-table ^9.3.1` + `@tanstack/react-virtual ^3.14.31`, 100% MIT, 0 AG Grid, keyset-seek окном `80–200` строк по `aifina-api` OpenAPI 3.1, CSS-высота `<= 10_000_000 px`), `tsc --strict`, `0` `any`, `0` `number` для денег (строго `MoneyDto { minor: string; currency: string }` + `BigInt` локального выделения).
   - Оба рендерера исполняют 2D-бюджет `AXF v1` (`<= 7±2` секций, глубина `<= 2`, `<= 1` `primary` action, `0` modal-on-modal), нейтральную семантику штатных налоговых оттоков ЕНП (`intent: neutral`) и переключение черновиков Главбуха за `<= 50 мс` (`PrefetchRingBuffer`) с честным двухфазным статусом `PENDING_SERVER_ACK -> POSTED`.
4. **Конструктор «Управляемые формы 2.0» и 3-уровневый SDK без `&Вместо` и XPath (`v2/03`, `ADR-058..061`):** в `crates/aifina-rs/crates/aifina-studio` пользовательские сущности и расширения публикуются за `< 10 мс` в `Zero-DDL` таблицах `cst_record` и **`cst_module_link`** (`0` синхронных `ALTER TABLE`, `GIN jsonb_path_ops` + фоновый `CREATE INDEX CONCURRENTLY` при `SET lock_timeout = '2s'`), проверяются двухуровневым каталогом `allowedParents` / `allowedChildren` (`UNALLOWED_PARENT` / `UNALLOWED_CHILD`) и именованными семантическими слотами (`0` XPath-патчинга, `0` monkey-patching, `0` last-writer-wins), изолируют превью и патчи `StudioVibeAgent` флагом `is_sandbox = 1` (`OverlaySandbox`, `M12`), исполняют синхронные WASM 2A хуки (`contracts/wit/aifina-docs.wit` WASI 0.2 sync: Rust `wasm32-wasip2` + Javy dynamic JS `1–16 КБ`) в `crates/aifina-wasm-host` (`Wasmtime =51.0.1`, AOT `.cwasm`, `PoolingAllocationConfig`, `fuel <= 10M`, `RAM <= 16 MiB`, `epoch <= 15 ms`, `0` I/O) строго внутри `SAVEPOINT sp_module_hook` и предоставляют изолированный `AfWebViewSlot` / `<iframe sandbox>` (MCP Apps SEP-1865 `ui://`) для 5% нестандартных 3rd-party UI.
5. **Математическая сходимость миграции из 1С и квартального `Parallel Run` (`ADR-055`, `ADR-056`, `INV-MIG-1..6`):** открытая BSL-обработка `AiFina_Extractor.epf` проходит аудит `БезопасныйРежим = Истина` (`1С:Фреш`, курсоры `ПЕРВЫЕ 2000`, граница `23:59:59 Включая`, изоляция ПДн 152-ФЗ в `pii/06_hr_pii_subjects.jsonl`), приёмник в `crates/aifina-migration` + `crates/aifina-xml-xsd` (`quick-xml >= 0.41`, `calamine >= 0.39`) разбирает `.afmig`, `EnterpriseData 1.5..1.20` и `Zero-EPF` строго внутри `crates/aifina-parser-sandbox` (`bwrap --unshare-net` / `sandbox-exec` / Win `JobObject`), а финализация остатков заблокирована до прохождения 3-Gate сверки `mig_3gate_recon.rs` (`INV-MIG-3`, перенесено из `aifina-olap`): `Balance(000.BAL) === 0 коп.`, `ActiveRowCount(000.UNM) === 0`, копеечное равенство 7 субкниг синтетике ГК и соблюдение классов Баланса ФСБУ 4/2023. Режим `Parallel Run` сторнирует ретро-правки 1С исключительно красным сторно (`red_negative`) и сверяет ОСВ/Книги НДС/КУДиР в `OnecDiffEngine` до `0,01 ₽`.

---

## 2. Граф зависимостей карточек фазы (`DAG Phase 07`)

```mermaid
flowchart TD
    P6_8["P6.8: БФО ФСБУ 4/2023 XSD 5.11 (Вход из Phase 06)"]
    P7_1["P7.1: crates/aifina-analytics (SemanticQuery v2, PG 19 ROLLUP/CUBE + FORCE RLS, rpt_rollup_*, INV-SEM-2)"]
    P7_2["P7.2: Пакет отчётов РСБУ и MGMT (ОСВ, Шахматка, P&L мост, ДДС, INV-DRILL-1, rust_xlsxwriter, Typst 0.15.1)"]
    P7_3["P7.3: Единый AfFormRenderer + AxDataGrid (Flutter Native FRB GridSession + React 19 @tanstack/react-table ^9.3.1 + @tanstack/react-virtual ^3.14.31)"]
    P7_4["P7.4: Двуликий UX AXF v1 (Кокпит Владельца <=10с, Пульт Главбуха <=50мс в Flutter Native и React 19)"]
    P7_5["P7.5: crates/aifina-studio (Управляемые формы 2.0, Builder/YAML, Zero-DDL cst_record/cst_module_link, OverlaySandbox)"]
    P7_6["P7.6: WASM 2A (contracts/wit/aifina-docs.wit, Wasmtime AOT/Pooling/SAVEPOINT, Javy), AfWebViewSlot SEP-1865 и StudioVibeAgent"]
    P7_7["P7.7: AiFina_Extractor.epf (УФ/ОФ, БезопасныйРежим) и приёмник .afmig/ED в aifina-migration + aifina-parser-sandbox"]
    P7_8["P7.8: crates/aifina-migration (Двойной счёт 000, 7 субкниг, AiCoaMapper, mig_3gate_recon.rs, Parallel Run)"]
    P8_1["P8.1: Stateless MCP 2026-07-28 rmcp + aifina-dev-mcp (Переход в Phase 08)"]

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

`P7.1` поставляет типизированный Rust `SemanticQuery` v2 (PG 19 `ROLLUP/CUBE` + SQLite `STRICT`, 0 `DuckDB`) и эталонную ОСВ. `P7.2` строит поверх него стандартные отчёты `RSBU`/`MGMT` и потоковый экспорт `rust_xlsxwriter`/`Typst`. `P7.3` и `P7.4` реализуют оба ультра-тонких рендерера (`apps/aifina-client` Flutter Native + `apps/aifina-web` React 19) над общим `UiSchemaV2`. `P7.5` и `P7.6` завершают `crates/aifina-studio` (Управляемые формы 2.0, Zero-DDL `cst_record`/`cst_module_link`, WASM 2A + Javy + `SAVEPOINT`, `AfWebViewSlot` SEP-1865). `P7.7` и `P7.8` реализуют 1С-экстрактор и `crates/aifina-migration` (`mig_3gate_recon.rs`, 7 субкниг, `Parallel Run`).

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
2. **Неизменность эталонного корпуса и чистота AiFina 2.0:** `aifina-ci verify-corpus-lock` подтверждает совпадение Merkle-корня `tools/statutory_harness/vectors.lock.json`; в `crates/aifina-rs/Cargo.toml` отсутствуют `duckdb`, `serde_jcs`, `gost3410`; `0` серверных Dart-зависимостей и `0` Flutter Web (`main_web.dart`/`flutter_bootstrap.js`/`dart2wasm`/`skwasm`).
3. **Инварианты СКД 2.0 и отчётности (`P7.1`, `P7.2`):** зелёный прогон метаморфических тестов `Lambda Tail Merge === Raw fin_journal_line` на PG 19 `ROLLUP/CUBE` + `FORCE RLS` и SQLite `>= 3.54`, разворота `Expand-Bifurcate-Rollup`, моста `MGMT <-> RSBU` (`INV-FIN-03`), тождества прямого и косвенного ДДС до `0` копеек, защиты `INV-SEM-2` (`SCP k >= 3` + `<= 50%` доминирования) и потокового экспорта `rust_xlsxwriter >= 0.105` (`constant_memory`) + `Typst 0.15.1` (`PDF/A-2u`).
4. **Два ультра-тонких UI-рендерера поверх `UiSchemaV2` (`P7.3`, `P7.4`):** один и тот же `UiSchemaV2` JSON проходит паритетный рендеринг в `apps/aifina-client` (Native Flutter: `AfFormRenderer` + `AxDataGrid` поверх `RustOpaque<GridSession>`, `0` прямых импортов `package:trina_grid/`, `<= 600` строк в RAM, `0` `sqlite3`/`drift`/`postgres`/`dart:js`/`dart:html`) и `apps/aifina-web` (React 19 / TS: `AfFormRenderer.tsx` + @tanstack/react-table ^9.3.1 + @tanstack/react-virtual ^3.14.31, `tsc --strict`, `0` `any`, `0` `number` для денег).
5. **Безопасность `crates/aifina-studio`, WASM 2A и `AfWebViewSlot` (`P7.5`, `P7.6`):** `0` синхронных `ALTER TABLE` при публикации сущностей `cst_record`/`cst_module_link`, проверка `allowedParents`/`allowedChildren` и семантических слотов (`0` XPath/`&Вместо`), изоляция `is_sandbox = 1` (`M12`), идемпотентность Rust AST/YAML патчера, `ROLLBACK TO SAVEPOINT sp_module_hook` при превышении `10_000_000` fuel / `16 MiB` RAM / `15 ms` epoch в `crates/aifina-wasm-host` (`contracts/wit/aifina-docs.wit` WASI 0.2 sync + Javy `1–16 КБ`), а также изоляция 3rd-party UI в `AfWebViewSlot` / `<iframe sandbox>` (SEP-1865).
6. **Достоверность миграции из 1С (`P7.7`, `P7.8`):** `0` вызовов `Выполнить`/`Вычислить`/`COMОбъект` в `tools/1c-extractor/*.bsl`, разбор `.afmig` и `EnterpriseData 1.5..1.20` внутри `crates/aifina-parser-sandbox` (`bwrap --unshare-net --tmpfs /run`), `0` открытых ПДн в `imp_row`, сходимость 3-Gate `mig_3gate_recon.rs` (`000.BAL === 0`, `000.UNM rows === 0`, 7 субкниг === ГК, страж ФСБУ 4/2023) и нулевая дельта `OnecDiffEngine` на ретро-правках `Parallel Run` (`red_negative`).
7. **Полный прогон `aifina-gate.sh`:**

```bash
#!/usr/bin/env bash
set -euo pipefail
cd "${AIFINA_REPO_DIR:?candidate checkout required}"
MANIFEST="$PWD/crates/aifina-rs/Cargo.toml"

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
assert_no_matches '^\s*(duckdb|serde_jcs|gost3410)\s*=' "$MANIFEST"
assert_no_matches_ci '(Выполнить[[:space:]]*\(|Вычислить[[:space:]]*\(|Новый[[:space:]]+COMОбъект)' tools/1c-extractor
assert_no_matches 'package:trina_grid/' apps/aifina-client
assert_no_matches '(dart:js\b|dart:html\b|package:js/|dart2wasm|skwasm|HtmlElementView|PointerInterceptor)' apps/aifina-client/lib
test ! -f apps/aifina-client/lib/main_web.dart
test ! -f apps/aifina-client/web/flutter_bootstrap.js

cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" \
  -p aifina-analytics -p aifina-studio -p aifina-wasm-host -p aifina-migration \
  -p aifina-xml-xsd -p aifina-render -p aifina-parser-sandbox -p aifina-client-bridge -p aifina-api \
  --all-targets -- -D warnings
cargo test --manifest-path "$MANIFEST" \
  -p aifina-analytics -p aifina-studio -p aifina-wasm-host -p aifina-migration \
  -p aifina-xml-xsd -p aifina-render -p aifina-parser-sandbox -p aifina-client-bridge

(cd apps/aifina-client && flutter analyze --fatal-infos --fatal-warnings && flutter test)
(cd apps/aifina-web && npx tsc --noEmit && npm test)
echo "PHASE 07 GREEN AUDIT: PASSED"
```
