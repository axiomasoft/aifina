# Домен 05: Аналитическое ядро СКД 2.0, Двуликий UX (AXF v1 + AxDataGrid), Федерация в FlexCRM и Бесшовная миграция из 1С

> **Статус:** `AiFina 2.0 Normative Domain Specification (Aligned to Architecture Override, Spec v2/01 & v2/03)`
> **Архитектурный фундамент 2.0:** [00-ARCHITECTURE-OVERRIDE.md](../00-ARCHITECTURE-OVERRIDE.md), [01-rust-erp-sdk-structure-naming-and-pins.md](../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md), [03-studio-managed-forms-and-3level-sdk.md](../specs/v2/03-studio-managed-forms-and-3level-sdk.md).
> **Замороженные решения:** `ADR-052 .. ADR-057` ([08-skd2-ux-and-1c-migration.md](../decisions/08-skd2-ux-and-1c-migration.md)), `ADR-001 .. ADR-004` ([01-platform-stack-rust-and-3-contours.md](../decisions/01-platform-stack-rust-and-3-contours.md)), `ADR-017 .. ADR-020` ([03-metadata-ledger-and-zero-reposting.md](../decisions/03-metadata-ledger-and-zero-reposting.md)), реестр [DECISIONS.md](../DECISIONS.md).
> **Сквозные спецификации:** [S01-database-schema-parity-and-rls-matrix.md](../specs/S01-database-schema-parity-and-rls-matrix.md), [S02-e2e-accounting-tax-and-ecosystem-flows.md](../specs/S02-e2e-accounting-tax-and-ecosystem-flows.md), [S03-contracts-rest-wire-mcp-atcp-and-finbridge.md](../specs/S03-contracts-rest-wire-mcp-atcp-and-finbridge.md), [S04-access-personas-sod-and-3plane-licensing.md](../specs/S04-access-personas-sod-and-3plane-licensing.md), [S05-formal-invariants-golden-tax-and-upstream-prs.md](../specs/S05-formal-invariants-golden-tax-and-upstream-prs.md).
> **Инварианты и гейты (`aifina-ci`):** `INV-SEM-1`, `INV-SEM-2`, `INV-DRILL-1`, `INV-MIG-1 .. INV-MIG-6`, `INV-FIN-03`, `D73`, Zero-Float Money, Thin-UI Gate (`0%` бизнес-логики и `0` прямых БД в Flutter и React 19), `0` `DuckDB` на M1, `0` Flutter Web.

---

## §1. Владение крейтов, два ультра-тонких UI-рендерера и границы ответственности

| Крейт / Приложение | Физический контур AiFina 2.0 | Зона владения | Жёсткие архитектурные ограничения |
| :--- | :--- | :--- | :--- |
| **`crates/aifina-analytics`** *(Уровень 6 Core SDK)* | `crates/aifina-rs/crates/aifina-analytics/` (`Rust 2024`, `rustc >= 1.99.1`, `#![forbid(unsafe_code)]`) | Компилятор `SemanticQuery` v2 (`describe / validate / run`), `MetricRegistry`, `RollupBuilder`, `ReportingPersistence`, агрегация **на PostgreSQL 19 `ROLLUP/CUBE` + Paired `FORCE RLS`** (и SQLite `>= 3.54` `STRICT` в Standalone), таблицы `rpt_rollup*`, `rpt_watermark`, `INV-SEM-2` | **`0` `DuckDB` на M1** (внешний OLAP `ClickHouse` за `AnalyticalEnginePort` отложен на Фазу 3+); `0` сырого SQL вне Storage Ports; `0` `text-to-SQL` в MCP (`rmcp >= 3.12.1` без `chrono` в `aifina-api`) |
| **`crates/aifina-studio`** *(Уровень 7 Platform SDK)* | `crates/aifina-rs/crates/aifina-studio/` | Единый renderer-agnostic движок схем **Управляемых форм 2.0** (`UiSchemaV2` / `AXF v1`, 2D-бюджет композиции, `allowedParents`/`allowedChildren`, `AfPage`, `AfForm`, `AfDataGrid`, `AfReportSkd`, `AfWebViewSlot`), `cst_record` + `cst_module_link` | Единый JSON-контракт UI для обоих тонких клиентов; `0` бизнес-логики и `0` клиентского суммирования сальдо на клиенте |
| **`apps/aifina-client`** *(Thin Flutter **Native ONLY**)* | `apps/aifina-client/` (Desktop Win/Mac/Linux + Mobile iOS/Android) | Нативный рендерер `AfFormRenderer` (`ShellPersona`, `AxTokens` `DTCG 2025.10`, Impeller 120 FPS), **`AxDataGrid`** поверх **`RustOpaque<GridSession>`** (окно 50–100 строк через `flutter_rust_bridge >= 2.13.0` Native C-ABI офлайн / HTTPS+WS облако), `AxShortcutRouter`, `PrefetchRingBuffer`, изолированный WebView SEP-1865 слот (`CoreWebView2` / `WKWebView` / WPE) | **0% Flutter Web (`main_web.dart`, `skwasm`, `dart2wasm`, `dart2js` не используются!)**; `0` прямого `sqlite3`/`postgres`/`drift`; `0` прямого обхода `AxDataGrid` |
| **`apps/aifina-web`** *(Thin **React 19 / TypeScript**)* | `apps/aifina-web/` (Cloud & On-Prem Browser + FlexCRM Web Component) | Браузерный рендерер тех же JSON-схем **Управляемых форм 2.0** (`<AfPage />`, `<AfFormRenderer />`, TanStack Table v9 / AG Grid с серверной курсорной пагинацией 100–300 строк, нативный `Ctrl+F`), **`<aifina-deal-invoices>`** Web Component (`<= 20 KiB` цель / `<= 25 KiB` CI Brotli, `BigInt`) и полноэкранный `/app/accounting/*` для `FlexCRM` | `tsc --strict`, **`0` `any`, `0` `number` для денег** (`MoneyDto { minor: string; currency: string }`); 3rd-party плагины строго в `<iframe sandbox>` (SEP-1865), MF 2.0 только для 1st-party `configs/*` и `FlexCRM` |
| **`crates/aifina-xml-xsd` + `crates/aifina-parser-sandbox`** | `crates/aifina-rs/crates/{aifina-xml-xsd,aifina-parser-sandbox}/` | `O(1)` распаковка `.afmig` (анти-Zip-bomb `<= 50x`), тонкая обёртка `libxml2 <= 200 LOC` + `quick-xml >= 0.41.0` + shadow `uppsala >= 0.12.1`, `.xlsx` с раскрытием `merge_cells` (`calamine >= 0.39.0`), санация ложной `CP1251` (`encoding_rs 0.8`), XSD БФО `0710099` и Акта сверки `5.01` | Строгая изоляция в **`aifina-parser-sandbox`** (`bwrap --die-with-parent --new-session --unshare-all --unshare-net --cap-drop ALL --tmpfs /tmp --tmpfs /run` / `sandbox-exec` / Win `JobObject`) |
| **`crates/aifina-migration`** *(Уровень 7 Platform SDK)* + `tools/1c-extractor/` | `crates/aifina-rs/crates/aifina-migration/` (вкл. **`mig_3gate_recon.rs`**) + `tools/1c-extractor/` (`.xml` + `.bsl`) | Открытая обработка `AiFina_Extractor.epf` (УФ + ОФ), пакетный CLI `aifina-batch-dump` (50–500 баз), адаптеры `.afmig` / `EnterpriseData` / `Zero-EPF`, двойной счёт `000`, 7 субкниг, `AiCoaMapper`, векторная 3-Gate сверка **`mig_3gate_recon.rs`** (`i64`/`i128`, `INV-MIG-3`), `ParallelRunDeltaSync`, `OnecDiffEngine` | `0` вызовов `Выполнить()`, `Вычислить()`, `COMОбъект` (профиль `БезопасныйРежим = Истина` для `1С:Фреш`); запись в ГК строго через `aifina-ledger` (`CommandBus`) |

```mermaid
flowchart TB
    subgraph UX["Два ультра-тонких UI-рендерера (0% бизнес-логики) + Федерация FlexCRM"]
        FL["apps/aifina-client: Thin Flutter Native (Desktop/Mobile)<br/>AfFormRenderer + AxDataGrid (RustOpaque GridSession)"]
        WEB["apps/aifina-web: Thin React 19 / TS (Cloud/On-Prem Web)<br/>AfFormRenderer + TanStack/AG Grid + Custom Element aifina-deal-invoices"]
    end

    subgraph SKD2["Аналитическое ядро СКД 2.0 (crates/aifina-analytics + aifina-studio)"]
        MCP["crates/aifina-api: Axum 0.8 + utoipa 6 + rmcp >=3.12.1 (INV-SEM-1)"]
        SQ["SemanticQuery v2 (period_balance + Expand-Bifurcate-Rollup + 2D Pivot)"]
        SCP["aifina-authz + INV-SEM-2 (reject_on_partial / SCP __SEALED__ k>=3)"]
        Cubes["PG 19 ROLLUP/CUBE + Paired FORCE RLS / SQLite STRICT<br/>rpt_rollup_account_day / analytic_month / corr_month + Tail Merge (0 DuckDB на M1!)"]
        FL & WEB & MCP --> SQ --> SCP --> Cubes
    end

    subgraph Mig["Бесшовная миграция из зоопарка 1С (crates/aifina-migration)"]
        EPF["AiFina_Extractor.epf (ПЕРВЫЕ 2000, Граница 23:59:59 Включая)"]
        XSD["aifina-xml-xsd + aifina-parser-sandbox (libxml2, quick-xml >=0.41, calamine >=0.39)"]
        M1C["aifina-migration (000.BAL + 000.UNM, 7 субкниг, mig_3gate_recon INV-MIG-3, DiffEngine)"]
        EPF --> XSD --> M1C
    end

    M1C -->|"aifina-ledger (CommandBus / red_negative)"| Cubes
    WEB -->|"GET /api/v1/seams/flexcrm/deals/{dealUuid}/invoices"| MCP
```

---

## §2. Аналитическое ядро СКД 2.0 (`crates/aifina-analytics`, `ADR-052`)

### 2.1. `SemanticQuery` v2 и инвариант `INV-SEM-1`

Инвариант **`INV-SEM-1`** запрещает прямые аналитические SQL-запросы к `fin_journal_line` из UI, экспортеров и ИИ-агентов ([01-formal-accounting-and-tax-invariants.md](../specs/safety/01-formal-accounting-and-tax-invariants.md)). Все потребители — экраны Управляемых форм 2.0 (`apps/aifina-client` и `apps/aifina-web`), генератор БФО, печать `Typst 0.15.1` / `rust_xlsxwriter >= 0.105` (`crates/aifina-render`) и `register_semantic_tools` (`crates/aifina-api` на `rmcp >= 3.12.1`) — исполняют единый контракт `SemanticQuery` (`describe / validate / run`):
- **Архетипы метрик:** `simple`, `cumulative`, `ratio`, `derived` и бухгалтерский **`period_balance`** (входящее сальдо, обороты Дт/Кт, исходящее сальдо).
- **Вектор учётных слоёв:** `accounting_layers IN ('BU', 'NU', 'PR', 'VR', 'CHECK', 'QTY', 'CUR')` (при `0` физических колонок ПР/ВР в `fin_journal_line` по `ADR-018` слой `PR` выводится из `tax_diff_code`, а `VR` — из балансовых снимков `tax_deferred_item_snap` с проверкой `CHECK = BU - (NU + PR + VR) === 0 коп.`).
- **2D Pivot без 1:N fan-out:** матрица `row_groupings × col_groupings` агрегирует независимые регистры (например, бюджет и факт) в изолированных CTE до слияния по `IS NOT DISTINCT FROM`, исключая мультипликативное задвоение оборотов.
- **Адаптивное дерево и вычисляемые колонки:** выборки до `5 000` узлов отдаются целиком (`eager`), свыше `5 000` узлов — поуровневой подгрузкой `lazy_children` на зафиксированном `pinned_watermark = head_ledger_seq`. Вычисляемые колонки (`safe_div`, `lod_total`) исполняются пост-агрегационно в `i128` / `rust_decimal` (`crates/aifina-core`, `0` `f64`).

### 2.2. Алгоритм `Expand-Bifurcate-Rollup` для активно-пассивных счетов

На активно-пассивных счетах (`46.02, 60, 62, 68, 69, 71, 75, 76`) функция развёрнутого сальдо нелинейна: $\max(\text{net}_a + \text{net}_b, 0) \neq \max(\text{net}_a, 0) + \max(\text{net}_b, 0)$. Компилятор исполняет `period_balance` в три фазы:
1. **`Expand` (сведение на каноническом нижнем зерне зачёта `settlement_grain`):** чистое знаковое сальдо $\text{net}(g) = \text{net}_{\text{open}}(g) + \text{turn}_{\text{dr}}(g) - \text{turn}_{\text{cr}}(g)$ вычисляется строго на атомарном ключе аналитики: `(account_id, contract_id, stage_id)` для строительного `46.02` (без сальдирования разных договоров по ПБУ 2/2008), `(account_id, party_id, contract_id, settlement_doc_id)` для `60/62/76`, `(account_id, tax_code, kbk, oktmo)` для `68/69`, `(account_id, person_id)` для `70/71/73`.
2. **`Bifurcate` (расщепление по полярности `account_kind`):**
   - для `active_passive` счетов и синтетических групп: $\text{Dr}(g) = \max(\text{net}(g), 0)$, $\text{Cr}(g) = \max(-\text{net}(g), 0)$;
   - для строго активных (`active`: `01, 10, 41, 50, 51, 62.01, 60.02, 76.АВ`) и пассивных (`passive`: `02, 60.01, 62.02, 66, 76.ВА, 80`) счетов разворот запрещён; уход знака в противоположную сторону сохраняется на родной стороне со знаком минус и помечается флагом `SYS_ACTIVE_RED_SALDO` / `SYS_PASSIVE_RED_SALDO`.
3. **`Rollup` (аддитивная свёртка вверх):** пары $(\text{Dr}, \text{Cr})$ линейно суммируются вверх по субконто, субсчетам и строкам Баланса с гарантией $\sum \text{Dr} \equiv \sum \text{Cr}$ до копейки.

### 2.3. Инкрементальные кубы `rpt_rollup*`, двухуровневый SLO (`150 мс` движок / `300 мс` E2E) и протокол бенчмарка против 1С 8.3

Транзакция `Ledger.post` не блокирует строки итогов горячих счетов `51`/`62`, а пишет дельту в append-only очередь `rpt_rollup_delta_queue` (`consumed_at IS NULL`) ([S01-database-schema-parity-and-rls-matrix.md](../specs/S01-database-schema-parity-and-rls-matrix.md), [00-conventions-types-triggers-and-rls-templates.md](../specs/ddl/00-conventions-types-triggers-and-rls-templates.md)). Одноэкземплярный `RollupBuilder` под замком `pg_try_advisory_xact_lock(hashtextextended('rollup:' || org_id, 0))` (`BEGIN IMMEDIATE` в SQLite) отсекает бездырочный горизонт видимости по `pg_snapshot_xmin(pg_current_snapshot())` (`xid8`), поддерживает инкрементальный контрольный `rollup_xor_fingerprint` и пачками по `50 мс` обновляет 3 куба (`~219 МБ` суммарно на **10 млн строк проводок** за 3 года):
- **`rpt_rollup_account_day` (Tier 1, `WITHOUT ROWID` в SQLite):** подневные обороты счетов `(org_id, book_code, account_id, posting_date)` для Общей ОСВ за произвольные даты и графика ДС.
- **`rpt_rollup_analytic_month` (Tier 2, `PARTITION BY RANGE (period_month)` в PG 19):** помесячные `open_net_*` и обороты по `(account_id, settlement_grain_hash)` и `dim1..dim4`. При проводке задним числом сдвигаются только затронутые ключи `open_net_*` последующих месяцев за $O(\text{months})$ обращений по PK.
- **`rpt_rollup_corr_month` (Tier 3, `WITHOUT ROWID` в SQLite):** помесячные атомарные корреспонденции `(dr_account_id, cr_account_id, article_id)` строго из явной таблицы **`fin_journal_corr_pair`** (с опцией `collapse_intra_synthetic` для свёртки внутренних перебросок субсчетов `68.01 -> 68.90`, `41.ТП -> 41.01`, `90.0x -> 90.09` в Шахматке).

При чтении в момент `head_ledger_seq > materialized_seq` компилятор выполняет **Lambda Tail Merge**: `Rollup(<= materialized_seq) UNION ALL fin_journal_line(materialized_seq + 1 .. head_ledger_seq)`, обеспечивая мгновенный `read-your-writes` на 10M проводок в PG 19 и SQLite WAL с раздельным контролем: **внутренний SLO движка `SemanticQuery` `p95 <= 150 мс`** и **сквозной `E2E click-to-grid paint` SLO `p95 <= 300 мс`** (включая транспорт и первый кадр `AxDataGrid`). Сравнительная приёмка против **1С:Предприятие 8.3** проводится на едином стенде Windows x64 (`1M` и `10M` строк, `1 / 5 / 20` конкурентных пользователей, холодный/прогретый кэш: файловая 1С vs AiFina SQLite vs AiFina Turnkey Windows PG 19 для одиночного места; клиент-серверная 1С + PG vs AiFina PG 19 для офиса) по 4 сценариям (проведение 100 строк при импорте выписки, ОСВ + drill-down, закрытие месяца и повтор с расширением `Studio`).

### 2.4. Выполнение на PostgreSQL 19 `ROLLUP/CUBE` (0 `DuckDB` на M1!) и защита `INV-SEM-2`

- **Аналитический движок M1 — PostgreSQL 19 `ROLLUP/CUBE` + Paired `FORCE RLS` (`0` `DuckDB` на M1!):** на релизе M1 весь контур СКД 2.0 (`crates/aifina-analytics`) исполняется непосредственно поверх инкрементальных кубов `rpt_rollup*` и нативных `GROUPING SETS / ROLLUP / CUBE` PostgreSQL 19 (и SQLite `>= 3.54` `STRICT` в Standalone), полностью исключая зависимость `duckdb` из `Cargo.toml` (устраняет раскол `arrow 54/60`, +112 МБ бинарника и 4,5 мин сборки). При масштабировании свыше `> 50M` строк на **Фазе 3+** подключение внешнего OLAP-движка (например, `ClickHouse` `ReplicatedSummingMergeTree`) выполняется прозрачно за портом `AnalyticalEnginePort` с `0` изменений в коде отчётов и MCP. Векторная 3-Gate сверка миграции `mig_3gate_recon.rs` перенесена в `crates/aifina-migration`.
- **Защита от тихого усечения `INV-SEM-2` ([02-sod-rules-is-sensitive-and-partner-conveyor.md](../specs/access/02-sod-rules-is-sensitive-and-partner-conveyor.md)):**
  - `reject_on_partial` (глобальные KPI, БФО, все вызовы `rmcp` в `aifina-api`): при отсутствии доступа к закрытому контуру (`EXEC_COMP`) запрос детерминированно отклоняется с `SemanticReject('ERR_SCOPE_PARTIAL_RESTRICTED')`.
  - `sealed_contour_partial` (**Sealed Contour Projection, SCP** в рабочей ОСВ рядового бухгалтера): затронутые итоги маркируются бейджем `scope: partial`, скрытые проводки сворачиваются в балансирующую строку **`__SEALED__`** ($\sum \text{Дт} \equiv \sum \text{Кт}$), а при числе скрытых лиц $m < 3$ или доминировании одного лица $> 50\%$ когорты алгоритм добирает смежные записи по `HMAC_SHA256`, обеспечивая **`k >= 3` и долю `<= 50%`** против вычисления оклада директора вычитанием.

### 2.5. Стандартные бухгалтерские и управленческие отчёты со сквозным `INV-DRILL-1`

Каждая ячейка любого отчёта несёт URI `INV-DRILL-1` для мгновенного перехода к Карточке счёта, первичному документу `doc_document` и скану в `Vaulter`:
1. **Бухгалтерский контур (`RSBU`):**
   - **Общая ОСВ**, **ОСВ по счёту** (произвольная группировка `dim1..dim4` и `fin_dimension_set`), **Карточка счёта** (оконное бегущее сальдо через `AxWindowedGridSource`), **Анализ счёта**, **Шахматка** (`fin_journal_corr_pair` + `collapse_intra_synthetic`), официальная **Главная книга** (`PDF/A-2u` через `aifina-render`) и **Акт сверки** (включая ЭДО XML `5.01` по Приказу ФНС № ЕД-7-26/405@).
   - **БФО по ФСБУ 4/2023 (в ред. Приказа Минфина № 159н, КНД `0710099` v5.11):** автоматическая нетто-оценка без регулирующих счетов (`02, 05, 14, 42, 59, 63`), очистка авансов стр. `1230`/`1520` от НДС (`76.ВА`/`76.АВ`), реклассификация сроков погашения `<= 12` vs `> 12` мес., знаковое евклидово округление отрицательных строк **`HALF_AWAY_FROM_ZERO`** `sign(x) * floor((abs(x) + 50_000) / 100_000)` и иерархический балансировщик дерева сверху вниз `Top-Down Tree Largest-Remainder` (`1600 === 1700`, `1300 === 3300`, `1250 === 4500` на едином `fin_cash_scope` — [02-statutory-golden-vectors-and-xsd-ks-harness.md](../specs/safety/02-statutory-golden-vectors-and-xsd-ks-harness.md)).
2. **Управленческий триумвират и аналитика (`MGMT` + `MGMT_ELIM`):**
   - **Каскадный P&L** (`Revenue → CM1 → CM2 → EBITDA → EBIT → Net Profit`) со встроенным копеечным мостом `MGMT ↔ RSBU` (`fin.profit_reconciliation_bridge` по **10 кодам** `recon_bridge_code`, включая `'PRIOR_PERIOD_RESTATEMENT_84'`, `INV-FIN-03`).
   - **Управленческий Баланс** (замкнутая двойная запись `Assets === Liabilities + Equity` + элиминация ВГО холдинга).
   - **ДДС прямой === косвенный до копейки:** косвенный метод по `rpt_rollup_corr_month` автоматически исключает неденежные взаимозачёты (`Дт 60 Кт 62`), неоплаченный CapEx (`Дт 08 Кт 60`) и выделяет курсовые разницы счёта `52` в стр. `4490`.
   - **План-Факт (БДР/БДДС)** со сценариями и pre-spend контролем лимитов заявок, **Unit-экономика** по когортам клиентов, сделкам `FlexCRM`, точкам `AiResto` и артикулам маркетплейсов.

---

## §3. Двуликий UX `AXF v1`, фасад `AxDataGrid` и Федерация в `FlexCRM` (`ADR-053`, `ADR-054`, `ADR-057`)

### 3.1. 2D-бюджет композиции `AXF v1` и запрет модального стекинга

Оболочка `AxiomaShell` вычисляет раскладку по формуле `visibility = eligibility ∩ PDP-allow ∩ persona ∩ budget` ([01-abilities-roles-and-active-persona-matrix.md](../specs/access/01-abilities-roles-and-active-persona-matrix.md)) и переключает плотность токенов `AxTokens` (`AxDensity.comfortable` `44px` для Владельца vs `AxDensity.compact` `28px` для Главбуха) без перезагрузки сессии. Компилятор `AxfCompiler` статически блокирует визуальную перегрузку:
- **Горизонтально-секционный бюджет:** **`<= 7±2` секций** на экран (макс. `9` секций, `<= 25` виджетов дашборда; корневой `NAV-RAIL <= 5` разделов у Владельца и `<= 7` у Главбуха).
- **Глубина композиции:** максимальная вложенность контейнеров/вкладок **`<= 2`**.
- **Нулевой модальный ад (`0` modal-on-modal):** максимальная глубина диалога подтверждения `<= 1`; любой подбор контрагента, договора или номенклатуры решается inline-автокомплитом (`F4`) или боковой панелью без потери фокуса формы.

### 3.2. Кокпит Владельца за `<= 10 сек` vs Keyboard-First пульт Главбуха

1. **Кокпит Владельца (`<= 10 секунд`):** открывается шаблонной сводкой `AxfNarrativeData` и полосой из **5 карточек `AxfSignalData`** с обязательным `comparison`:
   - *(1) Свободные деньги (`Free Cash` = ДС `50/51/52/55_экв` − Налоговый резерв ЕНП − Защищённый ФОТ)*;
   - *(2) Налоговый резерв ЕНП (`5 / 25 / 28` число с `%` покрытия деньгами)*;
   - *(3) Чистая прибыль MTD (`MGMT` к плану и прошлому месяцу)*;
   - *(4) Прогноз минимума ДС (`30 / 90` дней)*;
   - *(5) Просроченная ДЗ (`62.01` с динамикой за 7 дней)*.
   - **Нейтральная семантика штатных налоговых оттоков:** регулярное резервирование и плановая уплата налогов ЕНП и операционных бюджетов окрашиваются нейтральным токеном (`intent: neutral`), тогда как красный `intent: danger` зарезервирован строго для кассовых разрывов `< 0 ₽`, непокрытых налогов за `<= 3` дня до дедлайна, чистого убытка, просрочки и учётной «красноты». Ниже выводятся график кассовых разрывов (`FlChartAdapter`) и `Action-Center` одобрения платежей в 1 тап.
2. **Keyboard-First рабочее место Главбуха:**
   - Маршрутизатор `AxShortcutRouter` разделяет `GridNavMode` и `CellEditMode`: глобальная палитра **`Ctrl+K`** (переход к счёту/ИНН/отчёту/MCP), хорды разделов `G + O/B/D/R/T`, создание/копирование `Ins / F9`, правка/drill-down `F2 / Enter`, inline-подбор `F4`, пересчёт `F5`, красное сторно `Del / F8`, пакетная переклассификация `Ctrl+Shift+M` и живые агрегаты выделенных ячеек (`Сумма / Среднее / Кол-во`) в `STATUS-STRIP`.
   - Конвейер первички ЭДО/OCR и выписок построен в архетипе **`detail-split`**: слева — скан/PDF из `Vaulter` с кликабельными OCR-рамками (`KnowKit`), справа — шапка (`AxfFormView`), табличная часть и живой предпросмотр проводок `Дт/Кт` (`RSBU` + `MGMT`). Нажатие **`Ctrl+Enter`** проводит документ в фоне и за **`<= 50 мс`** подаёт следующий черновик из кольцевого буфера **`PrefetchRingBuffer(depth: 3)`**.

### 3.3. Два ультра-тонких грид-рендерера единой схемы `AfDataGrid` (`apps/aifina-client` + `apps/aifina-web`)

Единая JSON-схема `AfDataGrid` из `crates/aifina-studio` отрисовывается двумя специализированными ультра-тонкими клиентами (`0%` бизнес-логики и `0` клиентского подсчёта сальдо):
- **Desktop & Mobile (`apps/aifina-client` — Thin Flutter Native ONLY):** антикоррупционный фасад **`AxDataGrid<TRow>`** работает поверх **`RustOpaque<GridSession>`** (нативный C-ABI `flutter_rust_bridge >= 2.13.0` в офлайне / HTTPS+WS в облаке), удерживая в виртуальном окне только видимый срез **`50–100` строк** (до `<= 3` окон LRU на 100k+ журналах, `0` передачи 100k строк за раз). Точные итоги БД закрепляются в `AxStickyTotalsSpec`, а прямой обход фасада заблокирован в CI (`aifina-ci`).
- **Cloud & On-Prem Browser (`apps/aifina-web` — Thin React 19 / TypeScript):** рендерит ту же схему `AfDataGrid` через **TanStack Table v9 / AG Grid** с серверной курсорной пагинацией (`100–300` строк), нативным браузерным `Ctrl+F` и строгими строковыми деньгами `MoneyDto { minor: string; currency: string }` (`0` `number` для денег, `0` `any`, `tsc --strict`).

### 3.4. Двухрежимная федерация в `FlexCRM` (`apps/aifina-web`, `0` Flutter Web, `ADR-057`)

По контракту `FederatedModuleContract` ([02-ecosystem-seams-finbridge-flexcrm-airesto-agelto.md](../specs/contracts/02-ecosystem-seams-finbridge-flexcrm-airesto-agelto.md), [01-rest-openapi-v1-and-relic-wire-envelope.md](../specs/contracts/01-rest-openapi-v1-and-relic-wire-envelope.md)) и [v2/03](../specs/v2/03-studio-managed-forms-and-3level-sdk.md) весь веб-периметр обслуживается **Thin React 19 / TypeScript (`apps/aifina-web`)** без Flutter Web (`0` `dart2wasm` / `skwasm` / `dart2js` / `flutter_bootstrap.js`):
1. **Слот сделки `aifina.deal.invoices` (`apps/aifina-web`):** безфреймворковый TS Custom Element **`<aifina-deal-invoices>`** (`ShadowRoot`, `0` WASM, двухуровневый бюджет: **целевой `<= 20 KiB` Brotli / warm TTI `<= 50 мс`; жёсткий потолок CI `<= 25 KiB` (`25 600 B`) Brotli / Playwright cold TTI `<= 100 мс`**), наследующий `--ax-*` токены, авторизуемый `ViewToken` / `X-Flex-Sibling-Token` (`RFC 8785 JCS`), читающий `GET /api/v1/seams/flexcrm/deals/{dealUuid}/invoices`, суммирующий строковые копейки строго в нативном **`BigInt`** и освобождающий ресурсы через `AbortController.abort()` в `disconnectedCallback()`.
2. **Полноэкранный слот `/app/accounting/*` (`aifina.nav.accounting`):** легковесный SPA-модуль **`apps/aifina-web` (React 19 / TS)**, подключаемый в `FlexCRM` через **Module Federation 2.0** (MF 2.0 разрешён строго для 1st-party `configs/*` и `FlexCRM`; все 3rd-party виджеты `RegHub` изолируются в **`<iframe sandbox>`** по MCP Apps SEP-1865). Веб-клиент общается с `crates/aifina-api` (`Axum 0.8 + utoipa 6 + RFC 8785 JCS`) по типизированному HTTPS/WS клиенту с автогенерацией TS-типов из OpenAPI 3.1.

```mermaid
sequenceDiagram
    participant CRM as "FlexCRM Web Shell"
    participant Entry as "apps/aifina-web (remoteEntry.js / Vite)"
    participant WC as "TS Custom Element aifina-deal-invoices (<=20 KiB / CI <=25 KiB)"
    participant React as "Thin React 19 / TS SPA (AfFormRenderer + TanStack/AG Grid)"
    participant API as "aifina-api / aifina-server (Axum 0.8 + RFC 8785 JCS)"

    CRM->>API: "POST /internal/wire/v1/sso/ticket (H1 + H2 Prefixed ULID)"
    API-->>CRM: "ViewToken (TTL 300s) + --ax-* tokens"
    alt "Вкладка сделки (aifina.deal.invoices)"
        CRM->>Entry: "mountDealTab(hostEl, dealUuid, viewToken)"
        Entry->>WC: "ShadowRoot + BigInt (warm <= 50 ms, cold CI <= 100 ms)"
        WC->>API: "GET /api/v1/seams/flexcrm/deals/{dealUuid}/invoices"
        API-->>WC: "Счета, оплаты, статус ЭДО УПД 5.03, ГОСТ QR PDF"
    else "Раздел /app/accounting/* (aifina.nav.accounting)"
        CRM->>Entry: "mountAccountingApp(hostEl, route, viewToken)"
        Entry->>React: "MF 2.0 (1st-party) -> AfFormRenderer + TanStack/AG Grid"
        React->>API: "CommandBus / SemanticQuery (Money {currency, minor: string})"
    end
```

---

## §4. Бесшовная миграция из зоопарка 1С и квартальный `Parallel Run` (`crates/aifina-migration`, `ADR-055`, `ADR-056`)

### 4.1. Зоопарк доноров, `AiFina_Extractor.epf` и приёмник `aifina-xml-xsd` + `aifina-parser-sandbox`

Подсистема **`crates/aifina-migration`** ([03-bank-sbp-acquiring-edo-upd503-and-1c-migration.md](../specs/flows/03-bank-sbp-acquiring-edo-upd503-and-1c-migration.md)) закрывает весь спектр инсталляций 1С в трёх топологиях `donor_topology`:
- **`ACCOUNTING_SINGLE`:** **БП 3.0 ПРОФ / КОРП** (включая нетиповые с кастомными субсчетами), **УПП 1.3 / БП 2.0** (обычные формы) и облако **1С:Фреш**.
- **`COMPOSITE_MULTI_BASE`:** синхронная сшивка **БП 3.0 + УТ 11.5 (КА 2.5 / ERP 2.5) + ЗУП 3.1** одного ЮЛ по `(ИНН, КПП, СНИЛС)` с автосверкой межбазовых расхождений.
- **`OPERATIONAL_ONLY`:** одиночные **УНФ 3.0 / УТ 11.5** без плана счетов — `OperationalFirstSynthesizer` синтезирует стартовую ОСВ 94н из операционных регистров остатков.

**Двухфазная открытая BSL-обработка `AiFina_Extractor.epf` (`tools/1c-extractor/`, платформа 1С `>= 8.3.10`, УФ + ОФ + `aifina-batch-dump` на 50–500 баз):**
1. Работает в **2 фазы** (`ВыполнитьПредварительныйПрофильAfmig` -> `profile.json <= 15 с` + `ВыполнитьПолнуюВыгрузкуAfmig` -> `.afmig`), опрашивает только **листовые проводящие счета (`НЕ Сч.ЗапретитьИспользоватьВПроводках`)** через `.Остатки` (`СуммаОстатокДт/Кт` + `СуммаРазвернутыйОстатокДт/Кт` по `Субконто1..3`, `Валюта`, `Количество`), маркирует каждую субкнигу флагом **`adapter_status`** (`UNIMPLEMENTED_ADAPTER` при ненулевом сальдо блокирует cutover с `MIG_SUBLEDGER_MISSING`) и выносит ПДн работников в отдельный 152-ФЗ файл **`pii/06_hr_pii_subjects.jsonl`** (`0` ПДн в `opening_balances/`). Сырые `СуммаПР`/`СуммаВР` в `control_osv.jsonl` загружаются только в **`imp_onec_osv_staging`** для выверки `09`/`77` с `tax_deferred_item_snap`.
2. Защищает сервер `rphost` от OOM ключевыми курсорами **`ВЫБРАТЬ ПЕРВЫЕ 2000 ... ГДЕ Ссылка > &Курсор`**, снимает остатки на точную границу **`Новый Граница(КонецДня(ДатаПерехода - 86400), ВидГраницы.Включая)`** и вычисляет `SHA-256` нативным методом **`ПолучитьHexСтрокуИзДвоичныхДанных`**.
3. Проходит аудит **`1С:Фреш` (`БезопасныйРежим = Истина`)**: `0` вызовов `Выполнить()`, `Вычислить()`, `COMОбъект` и сети; стримит `.jsonl` с суммами в `int64` копейках в потоковый архив **`.afmig`**, а 8 канонических правил санации «грязных» баз 1С обрабатывают `000.LEGACY_1C`, `zero_qty_residual_lot`/`inv_short_position`, развёрнутые `60/62/76`, `1C_MANUAL_NO_SETTLEMENT_DOC`, `000.OB`, архивные ставки `18/118` и `20/120`, НЗП среди года и сверку `09`/`77`.

**Трёхканальный приёмник (`MigrationSourceAdapter`) и `crates/aifina-xml-xsd` + `aifina-parser-sandbox`:**
Оригинал пакета фиксируется в `Vaulter` CAS, после чего внутри песочницы **`aifina-parser-sandbox`** (`bwrap --unshare-net --tmpfs /run` / `sandbox-exec` / Win `JobObject`) крейт `aifina-xml-xsd` в памяти `O(1)` разбирает: (1) архивы **`.afmig`** (лимит сжатия `<= 50x`), (2) потоки **`EnterpriseData 1.5..1.20`** (`quick-xml >= 0.41.0` + конечный автомат автодетекта обманчивой `CP1251` под шапкой `UTF-8` через `encoding_rs 0.8`) и (3) пакеты **`Zero-EPF`** для `1С:Фреш Базовый` (`EnterpriseData.xml` + штатные ведомости `.xlsx` с раскрытием `merge_cells` на **`calamine >= 0.39.0`** / `data_dump.zip`) в идемпотентные таблицы `imp_batch` и `imp_row` (`(org_id, dedup_hash)`).

### 4.2. Двойной счёт `000`, сходимость 7 субкниг и `AiCoaMapper` (`Tier <= 1`)

Конвейер `INGEST → VALIDATE → NORMALIZE → MAP → POST → RECONCILE` (`INV-MIG-1`, живой дашборд за первые 15 минут онбординга по `D73`) проводит остатки датой `cutoff_date - 1 день`:
1. **Двойной вспомогательный счёт `000` (`INV-MIG-2`):** разделён на **`suspense_balancing`** (контр-нога подтверждённых правил, обязана схлопнуться в `Balance === 0 коп.`) и **`suspense_unmapped`** (карантин незамапленных счетов, где требуется `Balance === 0` **И** `active_row_count === 0`, исключая взаимное погашение равных Дт и Кт забытых счетов). Валютные счета (`52, 60.21, 62.21`) переносятся с исторической рублёвой оценкой из 1С без переоценки на дату среза.
2. **Синхронное заселение 7 субкниг с копеечным равенством ГК:**
   - *(1) Открытые позиции расчётов* `ar_ap_open_item` по документам расчётов `60/62/76`;
   - *(2) Авансовые СФ* `vat_advance_ledger` (`76.АВ / 76.ВА`, строка `5б`, ставки `20/120`, `22/122`, `5/105`, `7/107` в сцепке с `62.02/60.02`);
   - *(3) Складские партии FIFO* `inv_lot` (`10/41/43/45`, РНПТ/ГТД);
   - *(4) Партии оплаты УСН* `tax_usn_inventory_lot` (`PAID_UNSOLD`, `UNPAID_UNSOLD`, `PARTIALLY_PAID_UNSOLD`, `SOLD_UNPAID_BY_BUYER`);
   - *(5) Карточки ОС/НМА и аренды ППА ФСБУ 6/25* `fa_asset` + `lease_contract` (`01, 02, 04, 08, 76.07`);
   - *(6) Кадровые остатки отпусков, резерв `96.01` и 12-мес. база среднего заработка* `hr_avg_earnings_12m` (с выделением доли РК/СН под код `2006`);
   - *(7) Входящие YTD-накопители* `tax_payer_state` (доход УСН `20M ₽`, базы НДФЛ `450k` и ЕПБ `2.979M ₽` + обороты `90/91/99` при переходе внутри года).
3. **Дедупликация НСИ (`INV-MIG-4`) и `AiCoaMapper` (`Tier <= 1`):** контрагенты сливаются по валидному `ru.inn` в `party_party` (`aifina-parties`) с выделением филиалов по `ru.kpp` в `party_branch` (`imp_identity_map`), а учётные дефекты 1С («краснота» склада, незакрытые `26/90`) перехватываются в `imp_anomaly`. Сервис **`AiCoaMapper`** (`ToolTier <= 1`, `0` ПДн и `0` сумм в промпте) предлагает маппинг кастомных субсчетов и `ВидыСубконто` в `.atcp` и Zero-DDL поля **`aifina-studio` (`cst_record` / `cst_module_link`)**, вступающий в силу строго после утверждения главбухом в `ConfirmationPackage`.

### 4.3. Блокирующая 3-Gate сверка `INV-MIG-3` и квартальный `Parallel Run` (`OnecDiffEngine`)

Финализация миграции физически заблокирована до прохождения трёх гейтов **`INV-MIG-3`** в **`crates/aifina-migration` (`mig_3gate_recon.rs`)** с выпуском сертификата `0,00 ₽` в `Vaulter`:
- **Gate 1 (Suspense & Unmapped Zero):** `Balance(suspense_balancing) === 0 коп.` $\land$ `RowCount(suspense_unmapped) === 0`.
- **Gate 2 (Forward-OSV & 7-Subledger Parity):** по каждому счёту сальдо ГК AiFina до `0 коп.` равно агрегации `control_osv.jsonl` через `imp_account_map`, и суммы всех 7 субкниг равны синтетике своих счетов ГК.
- **Gate 3 (Source Integrity & FSBU 4/2023 Class Guard):** совпадение `SHA-256`/`row_count` манифеста, $\sum \text{Дт}_{1\text{C}} \equiv \sum \text{Кт}_{1\text{C}}$ (иначе требуется подписанный `HistoricalImbalanceResolutionAct`) и совпадение экономического класса строки Баланса ФСБУ 4/2023 (`source_econ_class == target_econ_class`, блокирующее маппинг обязательств или запасов в деньги без `ReclassificationAct`).

**Квартальный `Parallel Run`:** сервис `ParallelRunDeltaSync` принимает инкрементальные L2-дельты из 1С (`imp_doc_sync_state`). Изменённые задним числом документы 1С автоматически проводятся через **красное сторно** (`Ledger.reverse(stornoMode: 'red_negative')`, не раздувающее обороты ОСВ!) и повторный `Ledger.post`. Ревизор **`OnecDiffEngine`** сверяет ОСВ, Книгу покупок/продаж и КУДиР 1С против AiFina до `0,01 ₽`, а `EnterpriseDataExporter` выгружает первичку обратно в 1С (`EnterpriseData 1.20`).

```mermaid
stateDiagram-v2
    state "INGEST & VALIDATE (Vaulter CAS + aifina-xml-xsd в aifina-parser-sandbox)" as S_VAL
    state "NORMALIZE (Дедуп ru.inn + ru.kpp, карантин imp_anomaly)" as S_NORM
    state "MAP (AiCoaMapper Tier <= 1 -> ConfirmationPackage)" as S_MAP
    state "POST (000.BAL / 000.UNM + синхронная запись 7 субкниг)" as S_POST
    state "RECONCILE INV-MIG-3 (mig_3gate_recon Gate 1..3 + FSBU 4 Guard == 0 коп.)" as S_REC
    state "PARALLEL RUN (L2 дельты, red_negative сторно, OnecDiffEngine)" as S_PAR

    [*] --> S_VAL
    S_VAL --> S_NORM
    S_NORM --> S_MAP
    S_MAP --> S_POST
    S_POST --> S_REC
    S_REC --> S_MAP : "Провал Gate 1..3"
    S_REC --> S_PAR : "Сертификат 0.00 руб. в Vaulter"
    S_PAR --> [*] : "Cutover (OnecDiffEngine == 0.00 руб.)"
```
