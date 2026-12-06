# Кластер 08: Аналитическое ядро СКД 2.0, Двуликий UX (Управляемые формы 2.0 + AxDataGrid / React 19), Промышленная миграция 1С и Федерация в FlexCRM (ADR-052 .. ADR-057)

> **Контур решений:** Аналитический компилятор СКД 2.0 в **`crates/aifina-analytics`** поверх `SemanticQuery`, **PostgreSQL 19 `ROLLUP / CUBE` + Paired `FORCE RLS`** и инкрементальных таблиц `rpt_rollup*` (**0 `DuckDB` на M1!**), двуликий интерфейс Управляемых форм 2.0 (`crates/aifina-studio` + `AXF v1`) на двух ультра-тонких UI-рендерерах (**`apps/aifina-client`** Native Flutter Desktop/Mobile с `AxDataGrid` поверх `RustOpaque<GridSession>` и **`apps/aifina-web`** React 19 / TS с TanStack Table v9 / AG Grid), промышленная миграция из зоопарка 1С (**`crates/aifina-migration`** с `mig_3gate_recon.rs` + `AiFina_Extractor.epf` + `EnterpriseData` + `aifina-parser-sandbox` / `aifina-xml-xsd`, 3-Gate сверка `INV-MIG-3`, квартальный `Parallel Run`) и двухрежимное веб-встраивание в оболочку `FlexCRM` (`first_party_sibling` полностью из **`apps/aifina-web`**, 0 Flutter Web `skwasm`).
> **Нормативная база AiFina 2.0:** [`00-ARCHITECTURE-OVERRIDE.md`](../00-ARCHITECTURE-OVERRIDE.md), [`specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md`](../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md), [`specs/v2/03-studio-managed-forms-and-3level-sdk.md`](../specs/v2/03-studio-managed-forms-and-3level-sdk.md).
> **Закрываемые развилки и инварианты:** `DF-12`, `DF-16`, `DF-17`, `DF-19`, `C-07`, `C-20`, `UV-7`, `UV-10`, `INV-SEM-2`, `INV-DRILL-1`, `INV-MIG-1..6`, `D28`, `D73`.

---

## ADR-052: Аналитическое ядро СКД 2.0 (`crates/aifina-analytics`: `SemanticQuery` + PG 19 `ROLLUP/CUBE` + `FORCE RLS`, инкрементальные `rpt_rollup*`, 0 `DuckDB` на M1 и защита `INV-SEM-2`)

### Status
Accepted

### Context
Классическая Система компоновки данных (СКД) в 1С:Предприятие решает важнейшую задачу многомерной бухгалтерской отчётности (развёрнутое сальдо активно-пассивных счетов, слои `БУ / НУ / ПР / ВР`, сквозная расшифровка до документа), но несёт три фундаментальных архитектурных порока (`DF-17`, `UV-10`):
1. **Временные таблицы и деградация на 10M+ строк:** конвейер временных таблиц (`ПОМЕСТИТЬ ВТ...`) в 1С порождает I/O-шторм в СУБД, а сканирование 10 млн строк `fin_journal_line` с `GROUP BY` на лету занимает 5–20 секунд в PostgreSQL и SQLite при целевом бюджете движка **`SemanticQuery` `p95 <= 150 мс`** и полном бюджете пути «клик → отрисованный первый кадр грида» **`E2E p95 <= 300 мс`**.
2. **Тихое искажение итогов правами доступа (`INV-SEM-2`):** конструкция `ВЫБРАТЬ РАЗРЕШЕННЫЕ` молча выкидывает закрытые проводки (например, `EXEC_COMP` счёта `70`) и выдаёт усечённую сумму за общекомпанейский итог, разрывая шахматный баланс ОСВ или позволяя вычислить зарплату директора «атакой вычитанием».
3. **Непригодность для AI/MCP и нелинейность активно-пассивных счетов:** генерация произвольного text-to-SQL языковой моделью гарантированно ошибается на развороте активно-пассивных счетов (`60, 62, 68, 69, 71, 76`), где `max(net_a + net_b, 0) != max(net_a, 0) + max(net_b, 0)` (долг по одному договору и аванс по другому нельзя сворачивать до бифуркации знака).
4. **Запрет преждевременного OLAP-усложнения на M1:** встраивание `DuckDB` в единый Rust-бинарник на этапе M1 втягивает раскол версий `arrow 54/60`, добавляет `+112 МБ` к размеру бинарника и `+4,5 мин` к каждой сборке CI при полном покрытии задач M1 средствами **PostgreSQL 19 `ROLLUP / CUBE` + Paired `FORCE RLS`** и локального SQLite `>= 3.54 STRICT`.

### Decision
1. **Единый компилятор `SemanticQuery` (`crates/aifina-analytics` + `crates/aifina-ports`) для UI, экспорта и MCP (0 сырого SQL в модулях):**
   - Контракт `SemanticQuery` (`describe / validate / execute`) поддерживает бухгалтерский архетип метрик **`period_balance`** (в дополнение к `simple`, `cumulative`, `ratio`, `derived`), вектор аналитических слоёв `accounting_layers IN ('BU', 'NU', 'PR', 'VR', 'CHECK', 'QTY', 'CUR')` (где при `0` физических колонок `pr_amount_minor`/`vr_amount_minor` на `fin_journal_line` по `ADR-018` слой `PR` проецируется из `tax_diff_code`, а `VR` — из балансовых разниц `tax_deferred_item_snap` с проверкой `CHECK = BU - (NU + PR + VR)`), двумерную матрицу `row_groupings × col_groupings` (Pivot на **PostgreSQL 19 `ROLLUP / CUBE / GROUPING SETS`** без 1:N fan-out за счёт независимой агрегации CTE до `IS NOT DISTINCT FROM`), адаптивное дерево (`eager` до 5 000 узлов / `lazy_children` свыше 5 000 узлов на фиксированном `pinned_watermark`) и пост-агрегационные вычисляемые поля на **Google CEL** (`cel-interpreter`: `safe_div`, `lod_total`, 0 `eval`).
   - **Алгоритм `Expand-Bifurcate-Rollup`:** для активно-пассивных счетов (`AP`: `46.02, 60, 62, 68, 69, 71, 75, 76`) чистое сальдо сначала вычисляется на каноническом нижнем зерне расчётов — `(contract_id, stage_id)` для строительного `46.02` (без взаимозачёта разных договоров по ПБУ 2/2008), `(party_id, contract_id, settlement_doc_id)` для `60/62/76`, `(tax_code, kbk, oktmo)` для `68/69`, `(person_id)` для `70/71/73` — затем расщепляется на неотрицательные компоненты `Dr = max(net, 0)`, `Cr = max(-net, 0)` (тогда как для строго активных `A` и пассивных `P` счетов разворот запрещён и отрицательный остаток диагностируется правилом `SYS_ACTIVE_RED_SALDO` / `SYS_PASSIVE_RED_SALDO`), и только после этого аддитивно суммируется вверх по субсчетам и строкам Баланса.
   - Поверх `SemanticQuery` поставляется полный пакет отчётов РСБУ и управленческого триумвирата книги `MGMT`: **Общая ОСВ**, **ОСВ по счёту**, **Анализ счёта**, **Карточка счёта** (с оконным сальдо и сквозным `INV-DRILL-1`), **Шахматка** (строго по явным корреспонденциям **`fin_journal_corr_pair`** без эвристического расщепления сложных проводок и с флагом `collapse_intra_synthetic` для свёртки внутренних перебросок субсчетов `68.01 -> 68.90`, `41.ТП -> 41.01`, `90.0x -> 90.09`), **Акт сверки** (включая ЭДО формат ФНС `5.01`), **прямой и косвенный ДДС** (на едином периметре `fin_cash_scope`), каскадный **MGMT P&L** (`CM1 → CM2 → EBITDA → EBIT → Net Profit` + 10-кодовый мост `MGMT ↔ RSBU` включая `'PRIOR_PERIOD_RESTATEMENT_84'`) и регламентированная **БФО по ФСБУ 4/2023** (в ред. Приказа Минфина № 159н, КНД `0710099` **v5.11**: евклидово знаковое округление отрицательных строк **`HALF_AWAY_FROM_ZERO`** `sign(x) * floor((abs(x) + 50_000) / 100_000)` + иерархический балансировщик дерева сверху вниз `Top-Down Tree Largest-Remainder` при заморозке якорей `1250 == 4500`, `1300 == 3300` и `1600 == 1700`).
2. **Трёхуровневые инкрементальные кубы `rpt_rollup*`, бездырочный watermark `xid8` и инкрементальный XOR-хеш:**
   - Транзакция проведения (`aifina-ledger`) никогда не блокирует строки горячих счетов (`51`, `62`) в таблицах итогов, а записывает дельту в append-only очередь `rpt_rollup_delta_queue` (`consumed_at IS NULL`). Одноэкземплярный воркер `RollupBuilder` под замком `pg_try_advisory_xact_lock(hashtextextended('rollup:' || org_id, 0))` (`BEGIN IMMEDIATE` в SQLite `>= 3.54`) отсекает безопасный горизонт видимости по `pg_snapshot_xmin(pg_current_snapshot())` (`xid8`, исключая пропуск внеочередных коммитов `BIGSERIAL`), поддерживает инкрементальный контрольный отпечаток `rollup_xor_fingerprint` и пачками по 50 мс обновляет три компактных куба (~219 МБ суммарно на 10 млн строк проводок за 3 года):
     - `rpt_rollup_account_day` (Tier 1, `WITHOUT ROWID` в SQLite) — подневные обороты счетов для Общей ОСВ за произвольные даты и графика кассовых разрывов;
     - `rpt_rollup_analytic_month` (Tier 2, `PARTITION BY RANGE (period_month)` в PG 19) — помесячные входящие чистые остатки `open_net_*` и обороты субконто `dim1..dim4` (при вводе документа задним числом сдвигаются только затронутые ключи `open_net_*` последующих открытых месяцев за `O(months)` обращений по PK);
     - `rpt_rollup_corr_month` (Tier 3, `WITHOUT ROWID` в SQLite) — помесячные пары атомарных корреспонденций `(debit_account_id, credit_account_id)` из таблицы **`fin_journal_corr_pair`** для Шахматки, Анализа счёта и потоков косвенного ДДС.
   - При чтении с непустым хвостом `consumed_at IS NULL` компилятор выполняет **Lambda Tail Merge**: `Rollup UNION ALL fin_journal_line / fin_journal_corr_pair WHERE queue.consumed_at IS NULL`, обеспечивая мгновенную `read-your-writes` консистентность на 10M строк с **раздельными измеримыми SLO**: внутренний бюджет движка **`SemanticQuery` `p95 <= 150 мс`** (SQL + `Expand-Bifurcate-Rollup`) и сквозной бюджет от нажатия кнопки бухгалтером до отрисовки таблицы **`E2E click-to-grid paint p95 <= 300 мс`** на PG 19 и SQLite WAL (`sqlite3mc 2.7.1`).
   - **Протокол сравнительного бенчмарка против 1С:Предприятие 8.3 (`Comparative 1C 8.3 Benchmark Protocol`):** честное подтверждение преимущества в скорости проводится на идентичном стенде Windows x64 (одинаковые CPU, RAM, NVMe SSD, обезличенный корпус `1 млн` и `10 млн` строк движений, профили параллелизма `1 / 5 / 20` активных сессий, холодный и прогретый кэш): для 1 бухгалтера сравниваются *файловая 1С 8.3* vs *AiFina SQLite (`sqlite3mc 2.7.1`)* vs *AiFina Turnkey Windows Local PG 19*, а для офиса — *клиент-серверная 1С 8.3 на PostgreSQL* vs *AiFina PG 19* на 4 сценариях: (1) проведение документа на 100 строк под параллельным импортом выписки, (2) открытие ОСВ и drill-down до первички, (3) закрытие месяца на идентичной копии базы и (4) повтор замеров с установленным расширением `AiFina Studio`.
3. **PG 19 `ROLLUP/CUBE` + `FORCE RLS` на M1 (0 `DuckDB` в `Cargo.toml`), отложенный OLAP-шов на Фазу 3+ и защита `INV-SEM-2`:**
   - **Жёсткое правило M1 (`00-ARCHITECTURE-OVERRIDE.md` §5):** **`duckdb` удалён и запрещён в `deny.toml` на M1** (а модуль 3-Gate сверки `mig_3gate_recon.rs` перенесён в `crates/aifina-migration`). Все отчёты СКД 2.0 на M1–GA исполняются напрямую на **PostgreSQL 19 `ROLLUP / CUBE` под Paired `FORCE RLS`** (`aifina-store-pg` + `sqlx 0.9` `TenantTx`) и локальном **SQLite `>= 3.54 STRICT`** (`aifina-store-sqlite`). Опциональный порт `AnalyticalEnginePort` для сверхкрупных мульти-холдингов (`> 50 млн` строк, например ClickHouse `ReplicatedSummingMergeTree`) отложен на **Фазу 3+** без изменения контракта `SemanticQuery`.
   - **Защита от тихого усечения (`INV-SEM-2`):** глобальные KPI и вызовы MCP (`aifina-api` / `rmcp >= 3.12.1`) работают в режиме `reject_on_partial` — при отсутствии прав субъекта на закрытый контур (`sensitivity_contour = 'EXEC_COMP'`) возвращается детерминированный `SemanticReject('ERR_SCOPE_PARTIAL_RESTRICTED')` вместо искажённой суммы. В рабочих отчётах бухгалтера режим `sealed_contour_partial` применяет **Sealed Contour Projection (SCP)** с маркировкой затронутых счетов бейджем `scope: partial`, балансирующей строкой `__SEALED__` для трансграничных проводок (`Σ Дт === Σ Кт` до копейки) и **когортным поглощением `k >= 3` + ограничением доминирования одного лица `<= 50%`** (`HMAC_SHA256`), исключающим атаку вычитанием.

```mermaid
flowchart TD
    UI["Тонкие UI: apps/aifina-client (Flutter Native) + apps/aifina-web (React 19)"] --> SQ["crates/aifina-analytics: SemanticQuery (describe / validate / execute)"]
    MCP["aifina-api rmcp >= 3.12.1 (0 text-to-SQL)"] --> SQ
    SQ --> AUTH["aifina-authz + INV-SEM-2 (reject_on_partial / SCP + k>=3)"]
    AUTH --> DB["PG 19 ROLLUP/CUBE + Paired FORCE RLS (sqlx 0.9 TenantTx) / SQLite >= 3.54 STRICT"]
    DB --> TAIL["RollupBuilder: rpt_rollup_* + Lambda Tail Merge по xid8 watermark"]
    TAIL --> EBR["Expand-Bifurcate-Rollup + 2D Pivot + Google CEL"]
    EBR --> OUT["SemanticResult + Drill-Down URI (INV-DRILL-1) • 0 DuckDB на M1"]
```

### Real-Code Verification / Constraints
- **Rust Core (`crates/aifina-rs`, `#![forbid(unsafe_code)]`):** трейт `SemanticQuery` живёт в **`crates/aifina-ports`** (`0` `axum`/`sqlx`/`rusqlite`/`tokio`), компилятор отчётов, `Expand-Bifurcate-Rollup` и `RollupBuilder` — в **`crates/aifina-analytics`** (Core SDK Уровень 6), таблицы `rpt_*` — в **`crates/aifina-store-pg`** и **`crates/aifina-store-sqlite`**, формулы БФО ФСБУ 4/2023 КНД `0710099` — в **`packs/ru/atcp/`** (0 странового хардкода в `aifina-analytics`).
- **Запрет обхода:** правила `aifina-ci` `L01` (0 `f32`/`f64`), `L05` (0 raw SQL вне `aifina-store-*`) и `L06` (вся аналитика строго через `SemanticQuery`), плюс запрет `duckdb` в `crates/aifina-rs/deny.toml` на M1.

### Rejected Alternatives
- **Встраивание `DuckDB` в Rust-ядро на этапе M1:** отвергнуто — втягивает конфликт `arrow 54/60`, раздувает бинарник на `+112 МБ` и замедляет CI на `+4,5 мин`, тогда как PG 19 `ROLLUP/CUBE` + `rpt_rollup*` + `FORCE RLS` полностью покрывает бюджет `p95 <= 150 мс` на 10M+ строк.
- **Прямой text-to-SQL генератор для ИИ-ассистента поверх `fin_journal_line`:** отвергнуто — создаёт вектор обхода `INV-SEM-2`, галлюцинации на развёрнутом сальдо `60/62` и неконтролируемые full-scan запросы к OLTP-базе.
- **Синхронный `UPDATE` таблиц итогов внутри транзакции `Ledger.post`:** отвергнуто — сериализует параллельное проведение банковских выписок и документов на горячих счетах `51` и `62`.
- **Внешний кластер Cube Store в качестве обязательной зависимости:** отвергнуто — ломает автономность `Standalone Desktop` и лёгкость поставки `On-Prem`.

### Affected Modules & Phases
- **Крейты и пакеты:** `crates/aifina-rs/crates/aifina-analytics` (`SemanticQuery` компилятор, `RollupBuilder`, `Expand-Bifurcate-Rollup`), `crates/aifina-rs/crates/aifina-ports` (`SemanticQuery`), `crates/aifina-rs/crates/aifina-store-pg` + `crates/aifina-rs/crates/aifina-store-sqlite` (`rpt_rollup_account_day`, `rpt_rollup_analytic_month`, `rpt_rollup_corr_month`, `rpt_rollup_delta_queue`, `rpt_watermark`), `crates/aifina-rs/crates/aifina-api` (`rmcp`), `packs/ru` (формулы БФО ФСБУ 4/2023 КНД `0710099` в `ru.atcp`).
- **Фазы:** **Phase 03 / Phase 07** (ядро `rpt_rollup*` + Tail Merge + ОСВ/Карточка счёта + полный СКД 2.0 Pivot на PG 19 `ROLLUP/CUBE`, триумвират `MGMT` P&L / прямой и косвенный ДДС / Баланс, мост `MGMT ↔ RSBU`) и **Phase 06** (`P6.8` БФО ФСБУ 4/2023 v5.11 + КС ГИР БО).

---

## ADR-053: Двуликий интерфейс AXF v1 / Управляемые формы 2.0 (Кокпит Владельца за <=10 сек vs Клавиатурный пульт Главбуха без модального стекинга)

### Status
Accepted

### Context
Предприниматель (Owner / CEO) и главный бухгалтер (Chief Accountant) предъявляют диаметрально противоположные когнитивные и моторные требования к интерфейсу учётной системы:
- Владелец заходит в систему на 10–30 секунд со смартфона или ноутбука, чтобы узнать: сколько свободных денег на счетах за вычетом предстоящих налогов и зарплаты, грозит ли кассовый разрыв на горизонте 30 дней и какие платежи ждут одобрения. Перегруженная 15-раздельная бухгалтерская навигация вызывает отторжение.
- Главный бухгалтер проводит в системе 8 часов в день за вводом первички, разбором выписок и выверкой ОСВ: вложенные модальные окна поверх модальных окон, отсутствие привычных клавиш `Ins / F2 / F4 / F5 / F8 / F9` и сетевые паузы при переключении документов убивают производительность конвейерного ввода.

### Decision
1. **Единые renderer-agnostic схемы Управляемых форм 2.0 (`crates/aifina-studio`) для двух ультра-тонких клиентов (`apps/aifina-client` и `apps/aifina-web`):**
   - Вся логика композиции, фильтрации по правам, 2D-бюджета и переключения персон живёт **в Rust** (`crates/aifina-studio` + `crates/aifina-authz` `ActivePersona`): `visibility = eligibility ∩ PDP-allow ∩ persona ∩ budget` с токенами плотности `DTCG 2025.10` (`comfortable` со строкой `44px` для Владельца vs `compact` со строкой `28px` для Главбуха) без перезагрузки сессии и с единым источником правды `SemanticQuery`.
   - Оба ультра-тонких клиента (`apps/aifina-client` — Native Flutter Desktop/Mobile ONLY; `apps/aifina-web` — React 19 / TypeScript `strict` Cloud/On-Prem Web) **не содержат бизнес-логики** и отрисовывают один и тот же канонический JSON-контракт `UiSchemaV2` (`AfPage`, `AfForm`, `AfSection`, `AfTabs`, `AfCard`, `AfField`, `AfDataGrid`, `AfReportSkd`, `AfKpi`, `AfChart`, `AfWebViewSlot`).
   - **Жёсткий 2D-бюджет композиции, двухуровневая вложенность (`allowedParents` / `allowedChildren`) и запрет модального стекинга:** валидатор `aifina-studio` статически ограничивает число корневых разделов (`<= 5` для Владельца: *Пульт, Деньги и Календарь, Прибыль и Баланс, Продажи и Долги, К оплате*; `<= 7` для Главбуха; верхний потолок каталога `<= 9`), глубину вложенности `<= 2`, число виджетов на дашборде (`<= 25`), `<= 1` `primary` action и физически запрещает модальный стекинг (глубина диалога подтверждения `<= 1`; выбор из справочника и предпросмотр решаются inline-пикером `AfEntityPicker` или боковой панелью).
2. **Кокпит Владельца по правилу `<= 10 секунд`:**
   - Стартовый экран открывается детерминированным текстовым блоком `AfNarrative` (свободный остаток денег, забронированный резерв ЕНП к ближайшей дате 5/25/28 числа, статус кассовых разрывов на 30 дней, число счетов на подпись) и полосой `signal-strip` (`AfKpi`) из **5 карточек** с обязательным `comparison`:
     1. *Свободные деньги (Free Cash)* = Остатки ДС (`50/51/52/55_экв`) − Налоговый резерв ЕНП − Защищённый ФОТ;
     2. *Налоговый резерв ЕНП (5 / 25 / 28 число)* с процентом покрытия живыми деньгами;
     3. *Чистая прибыль MTD (`MGMT`)* против плана и прошлого месяца;
     4. *Прогноз минимума ДС (30 / 90 дней)* по Платёжному календарю;
     5. *Просроченная ДЗ (`62.01`)* с динамикой за 7 дней.
   - Цветовая гигиена финансовых потоков: штатные плановые расходы и оплаты окрашиваются строго нейтральным токеном (`intent: neutral`), а семантический `danger` зарезервирован исключительно для чистых убытков, кассовых разрывов `< 0 ₽`, просрочки и учётной «красноты». Под полосой сигналов выводятся подневный график кассовых разрывов (`AfChart`) и `Action-Center` согласования платежей в 1 тап с pre-spend контролем бюджетных лимитов и `HumanActorProof`.
3. **Клавиатурный пульт Главбуха (100% Keyboard-First, `detail-split` скана и проводок, `Ctrl+K`):**
   - Маршрутизатор хоткеев `AxShortcutRouter` (реализован идентично в `apps/aifina-client` и `apps/aifina-web`) объединяет мышечную память 1С и хордовую скорость Linear/Superhuman, разделяя `GridNavMode` и `CellEditMode`: глобальная палитра команд и переход к счёту/отчёту/MCP **`Ctrl+K` (`Cmd+K`)**, навигационные хорды разделов `G + O/B/P/S/C`, создание/копирование `Ins / F9`, редактирование/drill-down `F2 / Enter`, выбор субконто по ИНН/коду счёта `F4`, обновление отчёта `F5`, сторно `Del / F8`, пакетная переклассификация выделенных строк `Ctrl+Shift+M`, живая строка агрегатов выделенного диапазона (`Сумма / Среднее / Кол-во`) в `STATUS-STRIP`.
   - Конвейер ввода первички ЭДО/OCR и банковских выписок работает в архетипе **`detail-split`**: слева — интерактивный скан/PDF из `FileCustodyPort` (`Vaulter`) с кликабельными OCR-рамками распознанных полей (`KnowKit`), справа — форма документа и проводок (`AfFormRenderer`), где клик по рамке на скане фокусирует поле формы. Нажатие **`Ctrl+Enter`** проводит документ через `CommandBus` и переключает фокус на следующий документ из кольцевого буфера предзагрузки `PrefetchRingBuffer(depth: 3)` за **`<= 50 мс`** без возврата в реестр.

### Real-Code Verification / Constraints
- **Разделение ответственности (`specs/v2/03` §2.3):** схемы экранов, бюджет `AXF v1`, проверка `allowedParents`/`allowedChildren` и вычисления формул (Google CEL) выполняются в **`crates/aifina-studio`**; **`apps/aifina-client`** (Flutter Native Desktop/Mobile) и **`apps/aifina-web`** (React 19 / TS `strict`, 0 `any`, 0 `number` для денег) отвечают исключительно за отрисовку JSON-схем, фокус клавиатуры и локальный UI-state.

### Rejected Alternatives
- **Два отдельных несогласованных приложения с разной бизнес-логикой («Лёгкий финдиректор» отдельно от «Бухгалтерии»):** отвергнуто — приводит к рассинхронизации цифр между дашбордом собственника и Главной книгой бухгалтера.
- **Многооконный MDI-интерфейс со свободными всплывающими модальными окнами справочников поверх форм документов:** отвергнуто — разрушает фокус клавиатуры и эргономику конвейерного ввода.

### Affected Modules & Phases
- **Крейты и UI-приложения:** `crates/aifina-rs/crates/aifina-studio` (`UiSchemaV2`, `FormSchema`, 2D-бюджет), `apps/aifina-client` (Thin Flutter Native `AfFormRenderer`, `AxShortcutRouter`, `detail-split`, `PrefetchRingBuffer`), `apps/aifina-web` (Thin React 19 `AfFormRenderer`, `AxShortcutRouter`, `detail-split`, `Ctrl+K`).
- **Фазы:** **Phase 01 (`P1.6`) / Phase 07 (`P7.3`–`P7.5`)** (оба тонких UI-рендерера поверх `aifina-studio`, `ActivePersona`, `Ctrl+K`, `detail-split` первички и банка, Кокпит Владельца за `<= 10 сек`, Платёжный календарь с pre-spend лимитами).

---

## ADR-054: Двухрендерерная архитектура таблиц `AfDataGrid` на 100k+ строк (Native Flutter `AxDataGrid` поверх `RustOpaque<GridSession>` + React 19 TanStack Table v9 / AG Grid)

### Status
Accepted

### Context
Открытие ОСВ по счёту `41` или Карточки счёта `51/62` на **100 000+ строк** в бухгалтерской системе порождает три критических ограничения (`DF-16`):
1. Наивная передача `100 000` строк по FFI или HTTP JSON и аллокация `Map<String, Cell>` на каждую ячейку в UI-потоке вызывает `> 1,2 млн` объектов в куче, фризы GC и невозможность плавно отрисовывать многоэтажные слитые шапки 2D Pivot (`Сальдо на начало → Дебет / Кредит → БУ / НУ / ПР / ВР`).
2. Сторонний пакет `trina_grid` (с единичным bus-factor мейнтейнера) втягивает в граф Flutter тяжёлые чужеродные зависимости `pdf`, `rxdart` и `shadcn_ui`, нарушает токены `DTCG 2025.10` и непригоден для 100k+ аналитических таблиц.
3. Использование одного UI-движка одновременно для нативных ОС (Desktop/Mobile) и браузера (через тяжёлый Flutter Web `skwasm` с `Int64List` и `COOP/COEP`) ухудшает отзывчивость браузерного клиента, ломает нативный `Ctrl+F` и усложняет интеграцию с КриптоПро Browser Plug-in.

### Decision
1. **Единый декларативный контракт `AfDataGrid` в `crates/aifina-studio` и полный отказ от `trina_grid`:**
   - Схемы колонок (`AxColumnSpec`), форматов (`Money` строго строкой `{"minor":"...","currency":"..."}`, `QtyMicro`/`QtyScaled11`, `BusinessDate`), политик редактирования, хоткеев (`F2 / Tab / Enter / F4 / Ins / Del`, Excel copy/paste) и закреплённых итогов (`AxStickyTotalsSpec`) задаются единообразно в Rust (`crates/aifina-studio` + `crates/aifina-analytics`).
   - Сторонний пакет `trina_grid` полностью исключён из зависимостей (`aifina-ci` `L11` запрещает импорт `trina_grid` / `drift` / `sqlite3` в `apps/aifina-client`).
2. **Тонкий Native Flutter `AxDataGrid` поверх `RustOpaque<GridSession>` (`apps/aifina-client`, Desktop Win/Mac/Linux & Mobile iOS/Android ONLY):**
   - В Offline Desktop/Mobile (через нативный C-ABI `flutter_rust_bridge >= 2.13.0` в `crates/aifina-client-bridge`) и в Cloud-режиме (через HTTPS/WS курсор `aifina-api`) таблица работает поверх непрозрачной Rust-сессии **`RustOpaque<GridSession>`** (держащей состояние сортировки, фильтров, раскрытых узлов дерева и курсора на стороне Rust).
   - В UI-слой Flutter за раз передаётся строго видимое окно **50–100 строк** (кольцевой LRU-кэш в RAM `<= 600` строк; `0` загрузки полных `100k` выборок в кучу Dart).
   - Для многоэтажных 2D Pivot отчётов СКД 2.0 / ОСВ (БУ/НУ/ПР/ВР, Шахматка) `AxDataGrid` рендерит полотно на официальном `flutter/two_dimensional_scrollables` (`TableView` с `FixedTableSpanExtent`, `pinnedRowCount`, `pinnedColumnCount`), а для редактируемых табличных частей документов (`editableSheet`) использует легковесный нативный контроллер ячеек (`F2/Tab/Enter/F4/Ins/Del`) с токенами `DTCG 2025.10`.
3. **Тонкий React 19 `<AfDataGrid />` на TanStack Table v9 / AG Grid (`apps/aifina-web`, Cloud & On-Prem Browser):**
   - Браузерный клиент **`apps/aifina-web`** (React 19 + TypeScript `strict: true`, `noUncheckedIndexedAccess: true`, 0 `any`, 0 `number` для денег) рендерит ту же самую схему `AfDataGrid` поверх **TanStack Table v9 / AG Grid** с серверной курсорной пагинацией **100–300 строк** из `aifina-api` (`GET /api/v1/...`, keyset-курсор `WHERE (sort_key, id) > (?, ?)`).
   - Все денежные суммы приходят и форматируются как строковые `MoneyDto { minor: string; currency: string }` (с `BigInt` только для локального форматирования, `0` клиентских бухгалтерских расчётов), обеспечивая нативный DOM `Ctrl+F`, Excel copy/paste и многоэтажные шапки 2D Pivot без WebAssembly-оверхеда.
4. **Серверные/Rust-итоги (`AxStickyTotalsSpec`):**
   - Итоговые строки ведомостей и журналов (входящее/исходящее сальдо, обороты Дт/Кт) **никогда не суммируются на клиенте** по загруженному окну, а вычисляются в Rust (`aifina-analytics` / SQL-агрегаты СУБД) и закрепляются вне скроллируемого полотна в `AxStickyTotalsSpec`.

### Real-Code Verification / Constraints
- **Граница моста (`specs/v2/01` §4.1–4.2):** `crates/aifina-client-bridge` использует `flutter_rust_bridge >= 2.13.0` (`RustOpaque<GridSession>`, `ZeroCopyBuffer<Vec<u8>>`) **исключительно для Native Desktop & Mobile** (0 FRB-WASM в браузере, 0 `Int64List` wrap на Web).
- **CI-контроль (`aifina-ci`):** запрет бизнес-логики и прямого `sqlite3`/`drift`/`trina_grid` в `apps/aifina-client`; запрет `any` и `number` для денежных полей в `apps/aifina-web` (`tsc --strict`).

### Rejected Alternatives
- **Вендоринг или прямое подключение `trina_grid`:** отвергнуто — избыточный технический долг с bus-factor = 1, конфликт зависимостей (`pdf`, `shadcn_ui`) и GC-фризы на 100k+ строках.
- **Использование Flutter Web (`skwasm` / `dart2wasm`) для браузерного грида:** отвергнуто — избыточный размер бандла, проблемы с `COOP/COEP`, отсутствие нативного `Ctrl+F` и неудобство работы с КриптоПро Browser Plug-in; React 19 + TanStack Table v9 / AG Grid решает задачу нативно в DOM.

### Affected Modules & Phases
- **Крейты и UI-приложения:** `crates/aifina-rs/crates/aifina-studio` (`AfDataGrid`, `AxStickyTotalsSpec`), `crates/aifina-rs/crates/aifina-client-bridge` (`RustOpaque<GridSession>`), `apps/aifina-client` (`AxDataGrid` на `two_dimensional_scrollables`), `apps/aifina-web` (`<AfDataGrid />` на TanStack Table v9 / AG Grid).
- **Фазы:** **Phase 01 (`P1.6`)** (каркас `RustOpaque<GridSession>` и стартовые оболочки `apps/aifina-client` и `apps/aifina-web`) → **Phase 07 (`P7.3`–`P7.5`)** (полнофункциональные `AxDataGrid` и `<AfDataGrid />` на 100k+ строк и 2D Pivot СКД 2.0).

---

## ADR-055: Промышленная выгрузка из зоопарка 1С через открытую обработку AiFina_Extractor.epf и приёмник EnterpriseData (`crates/aifina-migration` + `aifina-parser-sandbox`)

### Status
Accepted

### Context
Миграция реальных клиентов РФ из 1С (`DF-19`, `C-20`, `UV-7`) невозможна через один только штатный XML-обмен `EnterpriseData 1.5..1.20` по четырём инженерным причинам:
1. Формат `EnterpriseData` (пакеты XDTO БСП) спроектирован фирмой «1С» для синхронизации текущей первички и **физически не содержит сериализаторов Главной книги (`РегистрБухгалтерии.Хозрасчетный`) и регистров ввода начальных остатков** (статусов оплаты партий `РасходыПриУСН`, связок авансовых счетов-фактур `76.АВ`/`76.ВА`, элементов амортизации и лизинга ФСБУ 6/25, 12-месячных баз среднего заработка). Перепроведение 10 лет первички ломает исторический баланс.
2. Клиентская база неоднородна («зоопарк 1С»): бухгалтерско-центричные базы (**БП 3.0 ПРОФ**, **БП 3.0 КОРП**, старая **УПП 1.3** на обычных формах, снимаемая с поддержки в 2026 г.), операционно-центричные базы без плана счетов РСБУ (**УНФ 3.0**, **УТ 11.5 / КА 2.5 / ERP 2.5**, **ЗУП 3.1**), переписанные нетиповые конфигурации с кастомными субсчетами (`62.01.Экспорт`, `76.Маркетплейсы`) и закрытые облака **1С:Фреш** (`БезопасныйРежим = Истина` либо Базовый тариф с полным запретом внешних `.epf`).
3. Наивные обработки конкурентов делают `Запрос.Выполнить().Выгрузить()` в память (роняя серверный процесс `rphost` на базах 50–200 ГБ), теряют проводки `ЗакрытиеМесяца` на секунду `23:59:59` и падают на методе `ЗаписьZipФайла.Добавить()` при попытке передать `ПотокВПамяти`.

### Decision
1. **Двухфазная открытая BSL-обработка `AiFina_Extractor.epf` в Git (`tools/1c-extractor/`, платформа 1С `>= 8.3.10`) без снятия с поддержки:**
   - Исходники хранятся в репозитории в текстовом формате конфигуратора/EDT (`.xml` + `.bsl`, аудит `bsl-language-server` в CI), требуют платформу 1С:Предприятие **`>= 8.3.10`** (`ПроверитьВерсиюПлатформы8310`), поддерживают управляемую и обычную формы + пакетный раннер `aifina-batch-dump` (50–500 баз) и работают в **2 фазы**:
     - *Фаза 1 (`ВыполнитьПредварительныйПрофильAfmig` -> `profile.json` за `<= 15 с`):* мгновенная инспекция конфигурации, кастомных субсчетов, `ВидыСубконто` и объёмов без чтения тяжёлых регистров;
     - *Фаза 2 (`ВыполнитьПолнуюВыгрузкуAfmig` -> `.afmig`):* потоковая выгрузка НСИ, субкниг, контрольной ОСВ и отдельного 152-ФЗ пакета ПДн **`pii/06_hr_pii_subjects.jsonl`** (напрямую маршрутизируемого в `pii_vault_*` при `0` открытых ПДн в `opening_balances/`).
   - **Листовые проводящие счета, `adapter_status` и защита `rphost`:** модуль опрашивает только **листовые счета с `НЕ Сч.ЗапретитьИспользоватьВПроводках`** через виртуальную таблицу `.Остатки` на точную границу **`Новый Граница(КонецДня(ДатаПерехода - 86400), ВидГраницы.Включая)`** в разрезе `Субконто1..3`, `Валюта` и `Количество` (читая и свёрнутые `СуммаОстатокДт/Кт`, и развёрнутые `СуммаРазвернутыйОстатокДт/Кт`, исключая двойной счёт родительских групп `60/62`), пагинирует справочники ключевыми курсорами **`ВЫБРАТЬ ПЕРВЫЕ 2000 ... ГДЕ Ссылка > &Курсор`**, вычисляет `SHA-256` нативным методом платформы **`ПолучитьHexСтрокуИзДвоичныхДанных`** (`ХешированиеДанных(ФункцияХеширования.SHA256)`) и проставляет по каждой из 7 субкниг честный флаг **`adapter_status`** (`EXTRACTED | NOT_APPLICABLE | UNIMPLEMENTED_ADAPTER`, где `UNIMPLEMENTED_ADAPTER` при ненулевом сальдо счёта выставляет стоп-блокер `MIG_SUBLEDGER_MISSING`).
   - **Совместимость с аудитом `1С:Фреш` (`БезопасныйРежим = Истина`):** `0` вызовов `Выполнить()`, `Вычислить()`, `COMОбъект` и внешних HTTP-запросов; построчная запись UTF-8 `.jsonl` в `КаталогВременныхФайлов()` и упаковка в `.afmig` (`manifest.json`, `coa_custom.jsonl`, `nsi/*.jsonl`, `opening_balances/*.jsonl`, `pii/06_hr_pii_subjects.jsonl`, `control_osv.jsonl`).
2. **Трёхканальный приёмник `MigrationSourceAdapter` в `crates/aifina-migration` (`.afmig` + `EnterpriseData 1.5..1.20` + `Zero-EPF Fallback`):**
   - Поддерживаются три топологии доноров (`donor_topology`): `ACCOUNTING_SINGLE` (БП 3.0 / КОРП / УПП 1.3), `COMPOSITE_MULTI_BASE` (сшивка БП 3.0 + склады УТ 11.5 + кадры и 12-мес. средний ЗУП 3.1 с автопроверкой кросс-базовых расхождений) и `OPERATIONAL_ONLY` (`OperationalFirstSynthesizer` для одиночных УТ 11.5 / УНФ 3.0 с синтезом стартовой ОСВ из операционных регистров накопления).
   - Для `1С:Фреш Базовый` и заблокированных баз без `.epf` работает **`ZeroEpfBundleAdapter`**: приём штатного `EnterpriseData.xml` (как чистого справочника ИНН/КПП/договоров/номенклатуры) в связке со стандартными отчётами `.xlsx` (`ОСВ_общая`, `ОСВ_60_62_76` по 3 субконто, `ОСВ_10_41_43` + `РасходыПриУСН`, `Ведомость_амортизации_ОС`, `Анализ_ЗП`) либо облачного `data_dump.zip`, а также двусторонний приём/экспорт первички в формате **`EnterpriseData 1.16..1.20`**.
3. **Потоковая распаковка, санация кодировок и XSD/XLSX-разбор в `crates/aifina-parser-sandbox` + `crates/aifina-xml-xsd`:**
   - Оригинальный архив до парсинга сохраняется в неизменяемое хранилище `FileCustodyPort` (`Vaulter` / `LocalVaultCasAdapter` по 402-ФЗ).
   - Распаковка потокового ZIP `.afmig` (с защитой от Zip-bomb по лимиту степени сжатия `<= 50x` и запретом `..`), потоковый XML/XSD-разбор `EnterpriseData` (`libxml2 <= 200 LOC` с `XML_PARSE_NONET`, запретом `NOENT/DTDLOAD/<!DOCTYPE>`, `quick-xml >= 0.41.0` + shadow `uppsala >= 0.12.1`), чтение многоуровневых `.xlsx` ведомостей 1С с раскрытием `merge_cells` (`calamine >= 0.39.0`) и конечный автомат автодетекта обманчивой кодировки **`CP1251` под заголовком `encoding="UTF-8"`** (`encoding_rs` + вырезание невалидных управляющих байтов XML 1.0) выполняются за портом `TabularParserPort` строго внутри безсетевой песочницы **`crates/aifina-parser-sandbox`** (`bwrap --unshare-net` на Linux / `sandbox-exec` на macOS / `Win JobObject` на Windows) в константной оперативной памяти `O(1)`.

```mermaid
flowchart LR
    subgraph Donors["Зоопарк баз-доноров 1С 8.3"]
        TYP["БП 3.0 / КОРП / УНФ 3.0 / УТ 11.5 / ЗУП 3.1 (УФ + нетиповые)"]
        UPP["УПП 1.3 / БП 2.0 (Обычные формы)"]
        FRESH["1С:Фреш Базовый / Заблокированная ИБ (Zero-EPF)"]
    end

    subgraph Extract["Извлечение без снятия с поддержки"]
        EPF["AiFina_Extractor.epf (.bsl в Git, курсоры ПЕРВЫЕ 2000, Граница 23:59:59 Включая)"]
        ZEPF["EnterpriseData 1.5..1.20 XML + штатные ОСВ .xlsx / data_dump.zip"]
    end

    subgraph Ingest["Приёмник AiFina 2.0 (Rust Core)"]
        CAS["FileCustodyPort / Vaulter CAS (Хранение оригинала .afmig / XML)"]
        RUST["aifina-parser-sandbox + aifina-xml-xsd (libxml2 + quick-xml >=0.41 + calamine >=0.39 + CP1251 FSM)"]
        IMP["aifina-migration + aifina-store-pg/sqlite: imp_batch + imp_row (SHA-256 dedup_hash)"]
    end

    TYP --> EPF
    UPP --> EPF
    FRESH --> ZEPF
    EPF -->|".afmig (ZIP/JSONL, i64 коп.)"| CAS
    ZEPF --> CAS
    CAS --> RUST
    RUST --> IMP
```

### Real-Code Verification / Constraints
- **Rust Core & Sandbox (`specs/v2/01` §4.1):** таблицы `imp_batch`, `imp_row` (с `UNIQUE (org_id, dedup_hash)` и Paired `FORCE RLS`) управляются в `crates/aifina-store-pg` / `crates/aifina-store-sqlite`; парсинг изолирован в **`crates/aifina-parser-sandbox`** (`bwrap`/`sandbox-exec`/`JobObject`) с пинами `quick-xml >= 0.41.0` (закрывает RUSTSEC-2026-0194), `calamine >= 0.39.0` (закрывает RUSTSEC-2026-0628), `libxml2 <= 200 LOC` + `encoding_rs`.
- **Арифметика:** парсинг сумм из JSONL, XML и ячеек Excel выполняется строго в `i64` копейки (`Money`) и `QtyMicro` (`i64`, `10^6`) / `QtyScaled11` (`i128`, `10^11`) без промежуточного `f64` (`aifina-ci` `L01`).

### Rejected Alternatives
- **Опора только на штатный `EnterpriseData` или `CommerceML` для миграции начальных остатков:** отвергнуто — оба формата не содержат сальдо Главной книги, авансовых СФ `76.АВ`, оплаченных партий УСН и баз среднего заработка.
- **Требование выгрузки полного бинарного дампа `.dt` из Конфигуратора:** отвергнуто — требует монопольного останова рабочей базы клиента, недоступно в 1С:Фреш и передаёт десятки гигабайт проприетарных таблиц СУБД.
- **Использование правил КД 2.0 с динамическим `Выполнить()`:** отвергнуто — блокируется безопасным режимом `1С:Фреш`.

### Affected Modules & Phases
- **Крейты и инструменты:** `tools/1c-extractor` (`AiFina_Extractor.epf` `.xml/.bsl` + `aifina-batch-dump`), `crates/aifina-rs/crates/aifina-parser-sandbox` + `crates/aifina-rs/crates/aifina-xml-xsd` (потоковый распаковщик `.afmig`, `libxml2`, `quick-xml >= 0.41`, `calamine >= 0.39`), `crates/aifina-rs/crates/aifina-migration` (`AfmigSourceAdapter`, `OnecEnterpriseDataAdapter`, `ZeroEpfBundleAdapter`, `OperationalFirstSynthesizer`).
- **Фазы:** **Phase 01 (`P1.5`)** (`aifina-parser-sandbox` и `aifina-xml-xsd`) → **Phase 07 (`P7.7`)** (`AiFina_Extractor.epf`, `ZeroEpfBundleAdapter` и полная матрица доноров 1С в `aifina-migration`).

---

## ADR-056: Ввод начальных остатков через счёт 000, AI-маппер субконто, 3-Gate сверка `INV-MIG-3` (`mig_3gate_recon.rs`) и режим квартального Parallel Run

### Status
Accepted

### Context
Даже при идеальной выгрузке из 1С перенос остатков в новую учётную систему терпит крах на четырёх типовых ловушках (`DF-19`, `C-20`):
1. **Ловушка единого вспомогательного счёта `000`:** если сваливать в один счёт `000` и контр-ноги распознанных остатков, и проводки по незамапленным кастомным счетам клиента, то взаимное погашение дебета и кредита двух незамапленных счетов даёт ложный `Balance(000) == 0` при фактической потере данных.
2. **Разрыв синтетики Главной книги и операционных/налоговых субкниг:** перенос счетов `60/62` без 3-го субконто (`ДокументРасчетов`), счёта `76.АВ` без сцепки с авансом `62.02`, а счёта `41` без статусов `РасходыПриУСН` парализует работу компании в первом же квартале после переезда (не формируются Книга покупок по КВО `22`, FIFO-себестоимость и графа 5 КУДиР УСН 15%).
3. **Грязная НСИ и семантические ошибки маппинга:** дубли карточек одного ЮЛ с разными КПП в 1С, отрицательная «краснота» на складе 1С и случайный маппинг кредиторки `60` в деньги `51` искажают отчётность ФСБУ 4/2023 даже при нулевом математическом расхождении сумм.
4. **Психологический барьер отказа от 1С в один день:** главбуху необходим режим квартального параллельного прогона (`Parallel Run`), где правки задним числом в 1С идемпотентно досылаются в append-only журнал AiFina и автоматически сверяются до копейки.

### Decision
1. **Двойной контур счёта `000` (`suspense_balancing` vs `suspense_unmapped`, `INV-MIG-2`) и сходимость 7 субкниг с ГК:**
   - Входящие остатки проводятся датой `opening_entry_date = cutoff_date - 1 день` (`origin = 'import'`) через 6-шаговый конвейер `INGEST → VALIDATE → NORMALIZE → MAP → POST → RECONCILE` (`INV-MIG-1` поверх `doc_draft_entry` в `crates/aifina-migration`, обеспечивая живой дашборд Владельца за первые 15 минут онбординга по `D73`). При переходе внутри налогового года дополнительно переносятся развёрнутые обороты субсчетов `90.* / 91.* / 99.*` и входящие YTD-базы УСН (`20 млн ₽`), НДФЛ и взносов (`2 979 000 ₽` / `1.5 × МРОТ`) в `tax_threshold_state` (`crates/aifina-tax`).
   - Классический счёт `000` разделён в `fin_account` (`kind = 'suspense'`) на **два виртуальных счёта**:
     - **`suspense_balancing`** (аналог вспомогательного счёта `000` для подтверждённых правил маппинга) — контр-нога всех входящих остатков; после загрузки полного баланса его сальдо обязано схлопнуться строго в **`0 коп.`** (`Balance(000) === 0`);
     - **`suspense_unmapped`** — приёмник любых счетов и субконто без утверждённого правила в `imp_account_map`; для него проверяется не только сальдо `0`, но и **строго `0` неотсторнированных строк** (`suspense_unmapped_row_count == 0`).
   - Валютные остатки (`52, 60.21, 62.21`) переносятся с сохранением исторической рублёвой оценки из 1С (`base_amount_minor`) без пересчёта по курсу ЦБ на дату среза. Исторические оценки **`СуммаПР` / `СуммаВР`** из `control_osv.jsonl` загружаются исключительно в staging-таблицу импорта **`imp_onec_osv_staging`** (`0` колонок `pr_amount_minor`/`vr_amount_minor` в физической `fin_journal_line`!), где проверяется сходимость донора `БУ == НУ + ПР + ВР` и выполняется копеечная выверка входящих счетов отложенных налогов **`09` / `77`** с пообъектными балансовыми снимками `tax_deferred_item_snap` / `tax_deferred_balance_snap` (с упразднением искусственного счёта `01.К` 1С в свёрнутую группу `LEASE_NET_PPA_OA`). Одновременно с проводкой в `fin_journal_line` (с `fin_entry_seal`) формируются строго сходящиеся записи 7 субкниг: открытые позиции `fin_open_item` (`ar_ap_open_item`) по каждому документу расчётов `60/62/76`, жёстко сцепленный с ними регистр авансовых СФ `76.АВ / 76.ВА` с реквизитами строки `5б` и ставкой исходного СФ (`20/120`, `22/122`, `5/105`, `7/107`), складские партии `inv_cost_lot` (`aifina-stock`) + решётка УСН `tax_usn_kudir_lot_lattice`, карточки ОС/ППА ФСБУ 6/25 (`01, 02, 76.07.1/.9/.5` в `aifina-assets`) и 12-месячные срезы среднего заработка (`configs/payroll`).
2. **Дедупликация `ru.inn` + `ru.kpp` (`INV-MIG-4`), 8 канонических правил санации «грязных» баз 1С и AI-маппер субконто (`Tier <= 1`):**
   - До записи в ГК контрагенты с валидным контрольным числом ИНН сливаются по `ru.inn` в единый `party_party` (`crates/aifina-parties`, префиксный ULID `pty_01J...`; филиалы по `ru.kpp` — в `party_branch`, `1c.guid` — в `imp_identity_map`), а типовые аномалии реальных баз 1С разрешаются **8 детерминированными правилами санации** под подтверждение главбуха (`BoundConfirmationToken`): (1) исторический дисбаланс ручных правок 1С (`ΣДт != ΣКт`) изолируется на счёте **`000.LEGACY_1C`** (`84.LEGACY_GAP`) по подписанному `HistoricalImbalanceResolutionAct`; (2) зависшие копейки при нулевом количестве (`qty = 0, cost != 0`) и складская «краснота» (`qty < 0`) переводятся в `zero_qty_residual_lot` и `inv_short_position`; (3) активно-пассивные `60/62/76` переносятся строго развёрнутыми остатками `СуммаРазвернутыйОстатокДт/Кт`; (4) остатки `60/62/76` без `ДокументРасчетов` получают синтетический документ `1C_MANUAL_NO_SETTLEMENT_DOC`; (5) забалансовые `001..011` проводятся через мост **`000.OB`**; (6) архивные ставки НДС **`18/118` и `20/120`** сохраняются в партиях `76.АВ`/`76.ВА`; (7) при переходе внутри года проверяются незакрытые `20/25/26/44` и переносятся YTD-обороты `90/91/99`; (8) исторические `СуммаПР`/`СуммаВР` сверяются в `imp_onec_osv_staging` против `09`/`77` и `tax_deferred_item_snap`.
   - Сервис **`AiCoaMapper`** работает строго в режиме **`Tier <= 1` (draft-only, 0 ПДн и 0 сумм в промпте)**: типовые счета Приказа 94н маппятся детерминированно `1:1` с пакетом `ru.atcp` (или каскадным шаблоном бухфирмы `imp_account_map_template`), а для кастомных субсчетов 1С и их векторов `ВидыСубконто` ИИ предлагает целевой счёт `ru.atcp` и правила переноса субконто в связи **`cst_module_link` / `cst_record`** (`crates/aifina-studio`), которые вступают в силу **только после утверждения главбухом** через `BoundConfirmationToken`.
3. **Блокирующая 3-Gate сверка `INV-MIG-3` в `crates/aifina-migration/src/mig_3gate_recon.rs` и квартальный `Parallel Run`:**
   - Вынесенный из устаревшего `aifina-olap` детерминированный движок **`mig_3gate_recon.rs`** (чистый Rust без `DuckDB`, исполняется поверх PG 19 / SQLite `>= 3.54 STRICT`) физически блокирует финализацию `migration_run` до одновременного прохождения всех 3 гейтов `INV-MIG-3` (с выдачей неизменяемого сертификата сверки `0,00 ₽` в `FileCustodyPort` / `Vaulter` и `resume FSM`: идемпотентный `topup` при обрыве или полный откат сторно-проводками):
     - **Gate 1 (Suspense & Unmapped Zero):** `Balance(suspense_balancing) === 0 коп.` И `suspense_unmapped_row_count === 0 строк`;
     - **Gate 2 (Forward-OSV & Subledger Parity):** по каждому счёту сальдо Главной книги AiFina с точностью до `0 коп.` равно агрегации исходной `control_osv` через `imp_account_map`, и суммы всех субкниг (`ar_ap_open_item`, `vat_advance_ledger`, `inv_lot`, `fa_asset`) равны синтетике соответствующих счетов ГК;
     - **Gate 3 (Source Integrity & Account Class Guard):** совпадение `SHA-256` и `row_count` с манифестом, `ΣДт_исх === ΣКт_исх` (либо подписанный в `Vaulter` акт `HistoricalImbalanceResolutionAct`) и 100% соблюдение неизменяемых экономических классов строк Баланса ФСБУ 4/2023 (`source_econ_class == target_econ_class`, запрещающее маппинг обязательств/запасов в деньги без подписанного `ReclassificationAct`).
   - **Режим квартального `Parallel Run`:** в течение 1–3 месяцев `ParallelRunDeltaSync` принимает инкрементальные L2 дельта-пакеты из 1С (по узлу плана обмена или безузловому `SHA-256` курсору версий документов `imp_doc_sync_state`). Новые документы проводятся по `idempotency_key`; изменённые задним числом или помеченные на удаление в 1С документы автоматически получают в AiFina **красное сторно** (`aifina-ledger` `reverse_journal_entry` с отрицательными суммами на тех же сторонах Дт/Кт, не завышающее обороты ОСВ!) и повторный `post` новой редакции. Встроенный ревизор **`OnecDiffEngine`** сверяет ОСВ, Книгу покупок/продаж и КУДиР 1С против AiFina до `0,01 ₽` с автодиагностикой причин расхождений, а `EnterpriseDataExporter` выгружает первичку AiFina/AiResto обратно в 1С:БП 3.0 (`EnterpriseData 1.20`).

```mermaid
stateDiagram-v2
    state "INGEST & VALIDATE (SHA-256, ΣДт == ΣКт 1С)" as S_VAL
    state "NORMALIZE (Дедуп ru.inn + ru.kpp, карантин imp_anomaly)" as S_NORM
    state "MAP (AiCoaMapper Tier <= 1 -> BoundConfirmationToken главбуха)" as S_MAP
    state "POST (CommandBus -> aifina-ledger против suspense_balancing + 7 субкниг)" as S_POST
    state "RECONCILE INV-MIG-3 (mig_3gate_recon.rs: Balance(000)==0, 0 unmapped, Subledgers==GL)" as S_REC
    state "FINALIZED + PARALLEL RUN (L2 дельты, красное сторно, OnecDiffEngine 0.00 ₽)" as S_PAR
    state "ROLLBACK / TOPUP (Идемпотентное допроведение или сторно прогона)" as S_ERR

    [*] --> S_VAL
    S_VAL --> S_NORM
    S_NORM --> S_MAP
    S_MAP --> S_POST
    S_POST --> S_REC
    S_POST --> S_ERR : "Обрыв / Отмена"
    S_ERR --> S_POST : "Resume Topup"
    S_REC --> S_MAP : "Провал любого гейта"
    S_REC --> S_PAR : "Все гейты == 0 коп."
```

### Real-Code Verification / Constraints
- **Rust Platform Module (`crates/aifina-migration`, Уровень 7 DAG):** объединяет конвейер импорта, `mig_3gate_recon.rs` (перенесённый в Wave 0 / `P1.5` при отказе от `aifina-olap` / `duckdb`), `AiCoaMapper`, `ParallelRunDeltaSync`, `OnecDiffEngine` и `EnterpriseDataExporter` поверх `aifina-ledger`, `aifina-parties`, `aifina-tax`, `aifina-stock`, `aifina-assets` и `aifina-studio`.
- Все миграционные таблицы (`migration_run`, `imp_source`, `imp_onec_osv_staging`, `imp_identity_map`, `imp_account_map_template`, `imp_account_map`, `imp_anomaly`, `imp_doc_sync_state`, `imp_reconciliation`) имеют префиксные ULID, `INT64` копейки и Paired `FORCE RLS` в PG 19 / `STRICT` в SQLite `>= 3.54`.

### Rejected Alternatives
- **Один общий счёт `000` без выделения `suspense_unmapped` с проверкой `row_count == 0`:** отвергнуто — допускает тихую аннигиляцию равных по модулю Дт и Кт на забытых кастомных счетах.
- **Пересчёт входящих валютных остатков по курсу ЦБ РФ на дату перехода вместо переноса исторической рублёвой оценки из 1С:** отвергнуто — генерирует фиктивные курсовые разницы и разрывает копеечное схождение с балансом 1С.
- **Обратная положительная проводка (`Кт ↔ Дт`) вместо красного сторно при изменении документа 1С в `Parallel Run`:** отвергнуто — искусственно раздувает месячные обороты Дт и Кт в ОСВ AiFina относительно ОСВ 1С.

### Affected Modules & Phases
- **Крейты:** `crates/aifina-rs/crates/aifina-migration` (`mig_3gate_recon.rs`, `AiCoaMapper`, `ParallelRunDeltaSync`, `OnecDiffEngine`, `EnterpriseDataExporter`), `crates/aifina-rs/crates/aifina-store-pg` + `crates/aifina-rs/crates/aifina-store-sqlite` (таблицы `migration_*` / `imp_*`), `crates/aifina-rs/crates/aifina-tax` (`TaxStateSeeder` для входящих YTD-баз).
- **Фазы:** **Phase 01 (`P1.5`)** (перенос `mig_3gate_recon.rs` в `aifina-migration` без `duckdb`) → **Phase 07 (`P7.8`)** (ввод начальных остатков через `000.BAL`/`000.UNM`, дедуп ИНН/КПП, `AiCoaMapper`, 3-Gate сверка `INV-MIG-3`, квартальный `Parallel Run`, `OnecDiffEngine`, обратный мост `EnterpriseData 1.20`).

---

## ADR-057: Двухрежимное федеративное веб-встраивание UI в оболочку FlexCRM (`first_party_sibling` полностью на `apps/aifina-web` React 19 / TS, 0 Flutter Web `skwasm`)

### Status
Accepted

### Context
В цифровой экосистеме Axioma продукт AiFina выступает федеративным модулем первого уровня (**`first_party_sibling`**, контракт `FederatedModuleContract` в `flexcrm`, слот лицензирования `app:accounting`) и обязан бесшовно монтироваться в веб-оболочку **FlexCRM** в двух разных UX-контекстах (`DF-12`, `C-07`):
1. **Микровкладка карточки сделки CRM (`aifina.deal.invoices`):** менеджер по продажам быстро прокликивает 20–50 сделок подряд, чтобы за долю секунды увидеть статус оплаты выставленных счетов, подписания УПД 5.03 в ЭДО и скачать PDF счёта с ГОСТ QR. Монтирование тяжёлого Canvas/WASM холста внутрь карточки сделки даёт неприемлемую задержку первого старта и утечки памяти.
2. **Полноэкранный рабочий раздел бухгалтерии (`/app/accounting/*`, слот `aifina.nav.accounting`):** многочасовая работа главбуха и финдиректора с Управляемыми формами 2.0 (`AXF v1`), гридом на 100k+ строк, клавиатурными комбинациями, нативным `Ctrl+F` и локальным КриптоПро Browser Plug-in. Использование Flutter Web (`dart2wasm + skwasm`) в браузере порождает конфликт с `COOP/COEP`, отсутствие нативного DOM, риск деградации `dart2js` (`53-bit double` для `int`, `D28`) и разрыв с нативной браузерной экосистемой `FlexCRM`.

### Decision
В соответствии с финальной архитектурой AiFina 2.0 (**`apps/aifina-client`** — строго **Native Desktop & Mobile ONLY**, **0% Flutter Web!**) оба режима веб-федерации в `FlexCRM` обслуживаются единым ультра-тонким **React 19 / TypeScript** проектом **`apps/aifina-web`** (`tsc --strict`, 0 `any`, 0 `number` для денег, 0% бизнес-логики):

1. **Режим 1 — Автономный Web Component `<aifina-deal-invoices>` из `apps/aifina-web` (цель `<= 20 KiB` / `50 мс`; жёсткий потолок CI `<= 25 KiB` / `100 мс`):**
   - Слот `aifina.deal.invoices` собирается из **`apps/aifina-web`** (отдельный Vite-таргет `remoteEntry.js` / Custom Element, `0` байт WASM, `0` контекстов WebGL/Canvas) с единым двухуровневым бюджетом: **целевой бюджет `<= 20 KiB` Brotli и warm TTI `<= 50 мс`; жёсткий блокирующий потолок CI `<= 25 KiB` (`25 600 B`) Brotli и Playwright cold TTI `<= 100 мс`**.
   - Компонент изолируется через `ShadowRoot` (`mode: 'open'`), каскадно наследует CSS-переменные дизайн-токенов хоста (`--ax-*` по стандарту `DTCG 2025.10` / `Themeon`), получает короткоживущий `ViewToken` (`TTL = 300 с` / `X-Flex-Sibling-Token`, выписанный через `POST /internal/wire/v1/sso/ticket` с подписью `Ed25519 + RFC 8785 JCS`), запрашивает проекцию **`GET /api/v1/seams/flexcrm/deals/{dealUuid}/invoices`** из **`crates/aifina-api`** (`Axum 0.8`) и работает с денежными суммами (приходящими строго как `{ "minor": "1250050", "currency": "RUB" }`) исключительно через строковое представление и **`BigInt`**.
   - При закрытии карточки сделки или переходе к следующей сделке хук `disconnectedCallback()` немедленно вызывает `AbortController.abort()` и освобождает DOM-узлы (`O(1)` по памяти даже на сотне сделок подряд). Клик «Открыть проводки / УПД в Бухгалтерии» выполняет бесшовный SPA-переход в полноэкранный маршрут `/app/accounting/*`.

2. **Режим 2 — Полноэкранный тонкий React 19 / TS клиент `apps/aifina-web` для `/app/accounting/*` (0 Flutter Web, 0 `skwasm`, 0 `dart2js`):**
   - Слот `aifina.nav.accounting` (маршруты `/app/accounting/*`) монтируется как first-party **React 19 / TypeScript** приложение из **`apps/aifina-web`** (включая Module Federation 2.0 для first-party `configs/*`, тогда как 3rd-party виджеты `RegHub` всегда изолируются в `<iframe sandbox>` по MCP Apps SEP-1865).
   - Рендерит те же самые JSON-схемы Управляемых форм 2.0 из `crates/aifina-studio` через `<AfFormRenderer />` и `<AfDataGrid />` (TanStack Table v9 / AG Grid с серверной курсорной пагинацией `100–300` строк), нативно поддерживает `Ctrl+F`, КриптоПро Browser Plug-in, `AxShortcutRouter` (`Ins, F2, F4, F9, Ctrl+Enter, Ctrl+K`) и печать `Typst 0.15.1` PDF/A через `DocumentRenderPort`.
   - **Полное устранение риска `D28` (`53-bit double`) и заголовков `COOP/COEP`:** `apps/aifina-web` **никогда** не использует `dart2js` / `dart2wasm` / `skwasm` и не выполняет финансовую арифметику в браузере — вся 64-битная арифметика (`i64` / `i128` / `RationalRate`) выполняется в Rust Core (`crates/aifina-api`), а на проводе все деньги и количества передаются десятичными строками (`MoneyDto { minor: string; currency: string }`, запрещено `number` и `any` в ESLint/`tsc --strict`).

```mermaid
sequenceDiagram
    participant Shell as "FlexCRM Web Shell (first_party_sibling)"
    participant Entry as "apps/aifina-web (Vite remoteEntry.js, React 19 / TS)"
    participant DealWC as "Web Component aifina-deal-invoices (target <=20 KiB, CI <=25 KiB)"
    participant AccSpa as "React 19 Fullscreen /app/accounting/* (Managed Forms 2.0, 0 skwasm)"
    participant API as "crates/aifina-api + aifina-bridges (Axum 0.8 + RFC 8785 JCS)"

    Shell->>API: "POST /internal/wire/v1/sso/ticket (Ed25519 X-Flex-Sibling-Token)"
    API-->>Shell: "ViewToken (TTL 300s) + DTCG 2025.10 CSS vars (--ax-*)"
    alt "Вкладка карточки сделки CRM (aifina.deal.invoices)"
        Shell->>Entry: "mountDealTab(hostEl, dealUuid, viewToken)"
        Entry->>DealWC: "ShadowRoot + BigInt MoneyDto (warm <= 50 ms, cold CI <= 100 ms, 0 MB WASM)"
        DealWC->>API: "GET /api/v1/seams/flexcrm/deals/{dealUuid}/invoices"
        API-->>DealWC: "Счета, оплаты Billium/AiFina, статус УПД 5.03, ГОСТ QR PDF"
    else "Полноэкранный раздел /app/accounting/* (aifina.nav.accounting)"
        Shell->>Entry: "mountAccountingApp(hostEl, route, viewToken)"
        Entry->>AccSpa: "React 19 Managed Forms 2.0 + TanStack/AG Grid (0% бизнес-логики)"
        AccSpa->>API: "HTTPS OpenAPI 3.1 + WS /ws/v1/intents (строковые MoneyDto)"
    end
```

### Real-Code Verification / Constraints
- **Швы экосистемы `axiomasoft`:** контракт `FederatedModuleContract` в `flexcrm` (`first_party_sibling`), канонизация RFC 8785 JCS (440 тест-векторов в `aifina-core` / `aifina-ci`), автогенерированный из `contracts/openapi/aifina-v1.openapi.json` (`utoipa 6`) типизированный TS-клиент в `apps/aifina-web`.
- **CI-гейты:** целевой ориентир `<aifina-deal-invoices>` `<= 20 KiB` Brotli / `<= 50 мс` warm TTI, блокирующий потолок `<= 25 600` байт (`25 KiB`) Brotli + Playwright cold TTI `<= 100 мс`; `tsc --strict` с 0 `any` и 0 `number` для денег; запрет любых артефактов Flutter Web (`main_web.dart`, `flutter_bootstrap.js`, `skwasm`, `dart2wasm`, `dart2js`) в `aifina-ci` `L11`.

### Rejected Alternatives
- **Полноэкранный `Flutter Web` (`dart2wasm + skwasm`) в слоте `/app/accounting/*`:** отвергнуто — втягивает многомегабайтный WASM-рендерер, требования `COOP/COEP`, ломает нативный `Ctrl+F`, усложняет работу с КриптоПро Browser Plug-in и дублирует браузерный стек `FlexCRM`; Flutter остаётся строго для Native Desktop и Mobile (`apps/aifina-client`).
- **Встраивание обоих слотов через изолированный `iframe` + `postMessage`:** отвергнуто для first-party слотов `FlexCRM` — дублирует контексты памяти на каждой вкладке, ломает сквозное каскадирование токенов `--ax-*`, единый фокус клавиатуры и глобальный `Ctrl+K` (при этом `<iframe sandbox>` строго используется для 3rd-party плагинов `RegHub` по SEP-1865).

### Affected Modules & Phases
- **Крейты и UI-приложения:** `apps/aifina-web` (React 19 / TS SPA + автономный Web Component `<aifina-deal-invoices>`), `crates/aifina-rs/crates/aifina-api` + `crates/aifina-rs/crates/aifina-bridges` (`/internal/wire/v1/sso/ticket`, `GET /api/v1/seams/flexcrm/deals/{dealUuid}/invoices`).
- **Фазы:** **Phase 01 (`P1.6`) / Phase 07 (`P7.4`–`P7.5`)** (каркас `apps/aifina-web` и SSO-тикеты `flex-wire`) → **Phase 09** (боевая федерация в `FlexCRM`: виджет `<aifina-deal-invoices>` `<= 20 KiB` цель / `<= 25 KiB` потолок CI + полноэкранный React 19 `/app/accounting/*`).
