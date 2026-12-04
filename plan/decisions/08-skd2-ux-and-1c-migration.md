# Кластер 08: Аналитическое ядро СКД 2.0, Двуликий UX (AXF v1 + AxDataGrid), Промышленная миграция 1С и Федерация в FlexCRM (ADR-052 .. ADR-057)

> **Контур решений:** Аналитический компилятор СКД 2.0 поверх `SemanticQuery` и инкрементальных таблиц `rpt_rollup*` с швом `aifina-olap`, двуликий интерфейс `AXF v1`, очищенный вендоринг грида за фасадом `AxDataGrid`, промышленная миграция из зоопарка 1С (`AiFina_Extractor.epf` + `EnterpriseData` + `aifina-xml-xsd`, 3-Gate сверка `INV-MIG-3`, квартальный `Parallel Run`) и двухрежимное встраивание в оболочку `FlexCRM` (`first_party_sibling`).
> **Закрываемые развилки и инварианты:** `DF-12`, `DF-16`, `DF-17`, `DF-19`, `C-07`, `C-20`, `UV-7`, `UV-10`, `INV-SEM-2`, `INV-DRILL-1`, `INV-MIG-1..6`, `D28`, `D73`.

---

## ADR-052: Аналитическое ядро СКД 2.0 (SemanticQuery + инкрементальные rpt_rollup + шов DuckDB/ClickHouse aifina-olap и защита от тихого усечения INV-SEM-2)

### Status
Accepted

### Context
Классическая Система компоновки данных (СКД) в 1С:Предприятие решает важнейшую задачу многомерной бухгалтерской отчётности (развёрнутое сальдо активно-пассивных счетов, слои `БУ / НУ / ПР / ВР`, сквозная расшифровка до документа), но несёт три фундаментальных архитектурных порока (`DF-17`, `UV-10`):
1. **Временные таблицы и деградация на 10M+ строк:** конвейер временных таблиц (`ПОМЕСТИТЬ ВТ...`) в 1С порождает I/O-шторм в СУБД, а сканирование 10 млн строк `fin_journal_line` с `GROUP BY` на лету занимает 5–20 секунд в PostgreSQL и SQLite при целевом бюджете интерактивного отчёта **p95 <= 150 мс**.
2. **Тихое искажение итогов правами доступа (`INV-SEM-2`):** конструкция `ВЫБРАТЬ РАЗРЕШЕННЫЕ` молча выкидывает закрытые проводки (например, `EXEC_COMP` счёта `70`) и выдаёт усечённую сумму за общекомпанейский итог, разрывая шахматный баланс ОСВ или позволяя вычислить зарплату директора «атакой вычитанием».
3. **Непригодность для AI/MCP и нелинейность активно-пассивных счетов:** генерация произвольного text-to-SQL языковой моделью гарантированно ошибается на развороте активно-пассивных счетов (`60, 62, 68, 69, 71, 76`), где `max(net_a + net_b, 0) != max(net_a, 0) + max(net_b, 0)` (долг по одному договору и аванс по другому нельзя сворачивать до бифуркации знака).

### Decision
1. **Единый компилятор `SemanticQuery` v2 (`axioma_data`) для UI, экспорта и MCP (0 сырого SQL в модулях):**
   - Контракт `SemanticQuery` (`describe / validate / run`) расширяется бухгалтерским архетипом метрик **`period_balance`** (в дополнение к `simple`, `cumulative`, `ratio`, `derived`), вектором учётных слоёв `accounting_layers IN ('BU', 'NU', 'PR', 'VR', 'CHECK', 'QTY', 'CUR')` с контрольным тождеством ПБУ 18/02 `CHECK = BU - (NU + PR + VR)`, двумерной матрицей `row_groupings × col_groupings` (Pivot без 1:N fan-out за счёт независимой агрегации CTE до `IS NOT DISTINCT FROM`), адаптивным деревом (`eager` до 5 000 узлов / `lazy_children` свыше 5 000 узлов на фиксированном `pinned_watermark`) и пост-агрегационным AST вычисляемых полей `AxfExpr` (`safe_div`, `lod_total`).
   - **Алгоритм `Expand-Bifurcate-Rollup`:** для активно-пассивных счетов (`AP`: `60, 62, 68, 69, 71, 75, 76`) чистое сальдо сначала вычисляется на каноническом нижнем зерне расчётов — `(party_id, contract_id, settlement_doc_id)` для `60/62/76`, `(tax_code, kbk, oktmo)` для `68/69`, `(person_id)` для `70/71/73` — затем расщепляется на неотрицательные компоненты `Dr = max(net, 0)`, `Cr = max(-net, 0)` (тогда как для строго активных `A` и пассивных `P` счетов разворот запрещён и отрицательный остаток диагностируется правилом `SYS_ACTIVE_RED_SALDO` / `SYS_PASSIVE_RED_SALDO`), и только после этого аддитивно суммируется вверх по субсчетам и строкам Баланса.
   - Поверх `SemanticQuery` поставляется полный пакет отчётов РСБУ и управленческого триумвирата книги `MGMT`: **Общая ОСВ**, **ОСВ по счёту**, **Анализ счёта**, **Карточка счёта** (с оконным сальдо и сквозным `INV-DRILL-1`), **Шахматка**, **Акт сверки** (включая ЭДО формат ФНС `5.01` по Приказу № ЕД-7-26/405@), **прямой и косвенный ДДС** (сходящиеся до копейки за счёт исключения неденежных взаимозачётов `Дт 60 Кт 62`, неоплаченного CapEx `Дт 08 Кт 60` и выделения курсовых разниц счёта `52` в стр. `4490`), каскадный **MGMT P&L** (`CM1 → CM2 → EBITDA → EBIT → Net Profit` + мост `MGMT ↔ RSBU` по `document_id`) и регламентированная **БФО по ФСБУ 4/2023** (в ред. Приказа Минфина № 159н, КНД `0710099` **v5.11**: нетто-оценка без регулирующих счетов `02/05/14/42/59/63`, очистка авансов `1230`/`1520` от НДС `76.ВА`/`76.АВ`, реклассификация сроков `<= 12` vs `> 12` мес. и блокирующие межформенные КС ГИР БО `1600 === 1700`, Баланс ↔ ОИК `3300/3201/3101` ↔ ОФР `2400` ↔ ОДДС `4500`).
2. **Трёхуровневые инкрементальные кубы `rpt_rollup*`, неблокирующая очередь дельт и гибридный Tail Merge:**
   - Транзакция `Ledger.post` никогда не блокирует строки горячих счетов (`51`, `62`) в таблицах итогов, а записывает дельту в append-only очередь `rpt_rollup_delta_queue` и сдвигает `head_ledger_seq` в `rpt_watermark`. Фоновый воркер `RollupBuilder` пачками по 50 мс обновляет три компактных куба (~219 МБ суммарно на 10 млн строк проводок за 3 года):
     - `rpt_rollup_account_day` (Tier 1, `WITHOUT ROWID` в SQLite) — подневные обороты счетов для Общей ОСВ за произвольные даты и графика кассовых разрывов;
     - `rpt_rollup_analytic_month` (Tier 2, `PARTITION BY RANGE (period_month)` в PG 19) — помесячные входящие чистые остатки `open_net_*` и обороты субконто `dim1..dim4` (при вводе документа задним числом сдвигаются только затронутые ключи `open_net_*` последующих открытых месяцев за `O(months)` обращений по PK);
     - `rpt_rollup_corr_month` (Tier 3, `WITHOUT ROWID` в SQLite) — помесячные пары атомарных корреспонденций `(debit_account_id, credit_account_id)` для Шахматки, Анализа счёта и потоков косвенного ДДС.
   - При чтении в момент `head_ledger_seq > materialized_seq` компилятор выполняет **Lambda Tail Merge**: `Rollup(<= materialized_seq) UNION ALL fin_journal_line(materialized_seq + 1 .. head_ledger_seq)`, обеспечивая мгновенную `read-your-writes` консистентность и `p95 <= 150 мс` на PG 19 и SQLite WAL.
3. **Адаптерный шов `AnalyticalEnginePort` → Rust-крейт `aifina-olap` (DuckDB / ClickHouse) и защита `INV-SEM-2`:**
   - Для инсталляций свыше 50 млн строк проводок `ReportingPersistence` делегирует исполнение скомпилированного плана через интерфейс `AnalyticalEnginePort` в нативный Rust-крейт **`aifina-olap`** (`ADR-002`): встроенный векторизованный движок **DuckDB** (чтение локальных БД и закрытых лет в Parquet через FFI для крупных On-Prem / Standalone) либо **ClickHouse** (`ReplicatedSummingMergeTree` по потоку из `rpt_rollup_delta_queue` с отдачей `ArrowStream` для облачных мульти-холдингов) — с 0 изменений в коде отчётов и MCP-тулов.
   - **Защита от тихого усечения (`INV-SEM-2`):** глобальные KPI и вызовы MCP (`registerSemanticTools`) работают в режиме `reject_on_partial` — при отсутствии прав субъекта на закрытый контур (`sensitivity_contour = 'EXEC_COMP'`) возвращается детерминированный `SemanticReject('ERR_SCOPE_PARTIAL_RESTRICTED')` вместо искажённой суммы. В рабочих отчётах бухгалтера режим `sealed_contour_partial` применяет **Sealed Contour Projection (SCP)** с маркировкой затронутых счетов бейджем `scope: partial`, балансирующей строкой `__SEALED__` для трансграничных проводок (`Σ Дт === Σ Кт` до копейки) и **когортным поглощением `k >= 3`** (`HMAC_SHA256`), исключающим атаку вычитанием.

```mermaid
flowchart TD
    UI["AXF v1 Отчёты / Кокпит"] --> SQ["SemanticQuery (describe / validate / run)"]
    MCP["axioma_mcp (registerSemanticTools, 0 text-to-SQL)"] --> SQ
    SQ --> AUTH["axioma_authz + INV-SEM-2 (reject_on_partial / SCP + k>=3)"]
    AUTH --> PORT{"AnalyticalEnginePort (объём > 50M строк?)"}
    PORT -->|"<= 50M: PG 19 / SQLite WAL"| TAIL["RollupBuilder: rpt_rollup_* + Tail Merge по rpt_watermark"]
    PORT -->|"> 50M: Rust aifina-olap"| OLAP["aifina-olap (DuckDB Parquet FFI / ClickHouse ArrowStream)"]
    TAIL --> EBR["Expand-Bifurcate-Rollup + 2D Pivot + AxfExpr"]
    OLAP --> EBR
    EBR --> OUT["SemanticResult + Drill-Down URI (INV-DRILL-1)"]
```

### Real-Code Verification / Constraints
- **Живые сигнатуры `axioma_data` и `axioma_mcp`:** `SemanticQuery`, `SemanticRequest`, `SemanticValidation`, `SemanticOutcome`, `SemanticReject`, `SemanticResult`, `ReportingLimits`, `ReportingObligations`, `RollupBuilder`, `RollupSnapshot`, `ReportingPersistence`, `MetricRegistry` (`packages/axioma_data/lib/src/reporting/`), `RptSchemaModule` (`rpt_semantic_model`, `rpt_metric`, `rpt_dimension`, `rpt_definition`, `rpt_definition_line`, `rpt_definition_mapping`, `rpt_saved_view`, `rpt_run`, `rpt_rollup` в `packages/axioma_data/lib/src/schema/modules/rpt_schema.dart`), `registerSemanticTools` (`packages/axioma_mcp/lib/src/semantic_tools.dart`), `AxfExpr` (`packages/axioma_utils/lib/src/expr/axf.dart`).
- **Запрет обхода:** правило `AxiomaNoRawSql` в `tools/axioma_lints` блокирует прямые SQL-запросы к таблицам `fin_*` и `rpt_rollup*` вне `axioma_data`. Все денежные агрегаты — `int64` минорных единиц (`AxiomaNoDoubleMoney`).

### Rejected Alternatives
- **Прямой text-to-SQL генератор для ИИ-ассистента поверх `fin_journal_line`:** отвергнуто — создаёт вектор обхода `INV-SEM-2`, галлюцинации на развёрнутом сальдо `60/62` и неконтролируемые full-scan запросы к OLTP-базе.
- **Синхронный `UPDATE` таблиц итогов внутри транзакции `Ledger.post`:** отвергнуто — сериализует параллельное проведение банковских выписок и документов на горячих счетах `51` и `62`.
- **Внешний кластер Cube Store в качестве обязательной зависимости:** отвергнуто — ломает автономность `Standalone Desktop` и лёгкость поставки `On-Prem`.

### Affected Modules & Phases
- **Модули:** `packages/axioma_data` (расширение `SemanticQuery`, `RollupBuilder` и `RptSchemaModule` таблицами `rpt_rollup_account_day`, `rpt_rollup_analytic_month`, `rpt_rollup_corr_month`, `rpt_rollup_delta_queue`, `rpt_watermark`, `AnalyticalEnginePort`), `packages/axioma_mcp` (`registerSemanticTools`), `crates/aifina-olap` (шов DuckDB / ClickHouse по `ADR-002`), `packages/axioma_regcontent` (формулы БФО ФСБУ 4/2023 КНД `0710099` в `.atcp`).
- **Фазы:** **Phase 03 / Phase 07** (ядро `rpt_rollup*` + Tail Merge + ОСВ/Карточка счёта + полный СКД 2.0 Pivot, триумвират `MGMT` P&L / прямой и косвенный ДДС / Баланс, мост `MGMT ↔ RSBU`, шов `aifina-olap`) и **Phase 06** (`P6.8` БФО ФСБУ 4/2023 v5.11 + КС ГИР БО).

---

## ADR-053: Двуликий интерфейс AXF v1 (Кокпит Владельца за <=10 сек vs Клавиатурный пульт Главбуха без модального стекинга)

### Status
Accepted

### Context
Предприниматель (Owner / CEO) и главный бухгалтер (Chief Accountant) предъявляют диаметрально противоположные когнитивные и моторные требования к интерфейсу учётной системы:
- Владелец заходит в систему на 10–30 секунд со смартфона или ноутбука, чтобы узнать: сколько свободных денег на счетах за вычетом предстоящих налогов и зарплаты, грозит ли кассовый разрыв на горизонте 30 дней и какие платежи ждут одобрения. Перегруженная 15-раздельная бухгалтерская навигация вызывает отторжение.
- Главный бухгалтер проводит в системе 8 часов в день за вводом первички, разбором выписок и выверкой ОСВ: вложенные модальные окна поверх модальных окон, отсутствие привычных клавиш `Ins / F2 / F4 / F5 / F8 / F9` и сетевые паузы при переключении документов убивают производительность конвейерного ввода.

### Decision
1. **Мгновенное переключение двух персон в единой оболочке `AxiomaShell` (`AXF v1` + токены `DTCG 2025.10`):**
   - Композитор слотов `HostUiRegistry` (`packages/axioma_ui/lib/slots/composition.dart`) вычисляет видимость элементов по детерминированной формуле `visibility = eligibility ∩ PDP-allow ∩ persona ∩ budget` и переключает плотность токенов `AxTokens` (`AxDensity.comfortable` со строкой `44px` для `ShellPersona` Владельца vs `AxDensity.compact` со строкой `28px` для Главбуха) без перезагрузки сессии и с единым источником правды `SemanticQuery` под капотом.
   - **Жёсткий 2D-бюджет композиции и запрет модального стекинга:** компилятор `AxfCompiler` статически ограничивает число корневых пунктов `NAV-RAIL` (`<= 5` разделов для Владельца: *Пульт, Деньги и Календарь, Прибыль и Баланс, Продажи и Долги, К оплате*; `<= 7` разделов для Главбуха), число виджетов на экране дашборда (`<= 25`) и физически запрещает открытие модального окна поверх модального окна (максимальная глубина диалога подтверждения `<= 1`; любой выбор из справочника или предпросмотр решается inline-автокомплитом или боковой панелью).
2. **Кокпит Владельца по правилу `<= 10 секунд`:**
   - Стартовый экран открывается детерминированным текстовым блоком `AxfNarrativeData` (свободный остаток денег, забронированный резерв ЕНП к ближайшей дате 5/25/28 числа, статус кассовых разрывов на 30 дней, число счетов на подпись) и полосой `signal-strip` (`AxfSignalData`) из **5 карточек** с обязательным `comparison`:
     1. *Свободные деньги (Free Cash)* = Остатки ДС (`50/51/52/55_экв`) − Налоговый резерв ЕНП − Защищённый ФОТ;
     2. *Налоговый резерв ЕНП (5 / 25 / 28 число)* с процентом покрытия живыми деньгами;
     3. *Чистая прибыль MTD (`MGMT`)* против плана и прошлого месяца;
     4. *Прогноз минимума ДС (30 / 90 дней)* по Платёжному календарю;
     5. *Просроченная ДЗ (`62.01`)* с динамикой за 7 дней.
   - Цветовая гигиена финансовых потоков: штатные плановые расходы и оплаты окрашиваются строго нейтральным токеном (`intent: neutral`), а семантический `danger` зарезервирован исключительно для чистых убытков, кассовых разрывов `< 0 ₽`, просрочки и учётной «красноты». Под полосой сигналов выводятся подневный график кассовых разрывов (`FlChartAdapter`) и `Action-Center` согласования платежей в 1 тап с pre-spend контролем бюджетных лимитов.
3. **Клавиатурный пульт Главбуха (100% Keyboard-First, `detail-split` скана и проводок, `Ctrl+K`):**
   - Маршрутизатор хоткеев `AxShortcutRouter` объединяет мышечную память 1С и хордовую скорость Linear/Superhuman, разделяя `GridNavMode` и `CellEditMode`: глобальная палитра команд и переход к счёту/отчёту/MCP **`Ctrl+K` (`Cmd+K`)**, навигационные хорды разделов `G + O/B/P/S/C`, создание/копирование `Ins / F9`, редактирование/drill-down `F2 / Enter`, выбор субконто по ИНН/коду счёта `F4`, обновление отчёта `F5`, сторно `Del / F8`, пакетная переклассификация выделенных строк `Ctrl+Shift+M`, живая строка агрегатов выделенного диапазона (`Сумма / Среднее / Кол-во`) в `STATUS-STRIP`.
   - Конвейер ввода первички ЭДО/OCR и банковских выписок работает в архетипе **`detail-split`**: слева — интерактивный скан/PDF из `Vaulter` с кликабельными OCR-рамками распознанных полей (`KnowKit`), справа — форма документа и проводок (`AxfFormView` на `reactive_forms`), где клик по рамке на скане фокусирует поле формы. Нажатие **`Ctrl+Enter`** проводит документ в фоне и переключает фокус на следующий документ из кольцевого буфера предзагрузки `PrefetchRingBuffer(depth: 3)` за **`<= 50 мс`** без возврата в реестр.

### Real-Code Verification / Constraints
- **Живые сигнатуры `axioma_ui`:** `AxiomaShell` (`packages/axioma_ui/lib/shell/shell_view.dart`), `HostUiRegistry`, `SlotDefinition`, `SlotContribution`, `ShellPersona`, `ComposedLayout` (`slots/composition.dart`), `AxfCompiler`, `CompiledAxf`, `AxfFooter` (`axf/compiler.dart`), `AxfBlock`, `AxfBlockKind`, `AxfSignalData`, `AxfNarrativeData`, `AxfGuidanceData`, `AxfSeriesData` (`axf/blocks.dart`), `AxfFormView` (`axf/view.dart` поверх `reactive_forms: ^18.2.2`), `FlChartAdapter` (`catalog/adapters/chart_fl.dart` поверх `fl_chart: 1.2.0`), `AxTokens`, `AxMode`, `AxDensity` (`theme/generated/ax_tokens.dart`).

### Rejected Alternatives
- **Два отдельных фронтенд-приложения («Лёгкий финдиректор» отдельно от «Бухгалтерии»):** отвергнуто — приводит к рассинхронизации цифр между дашбордом собственника и Главной книгой бухгалтера (болезнь изолированных сервисов управленческого учёта).
- **Многооконный MDI-интерфейс со свободными всплывающими модальными окнами справочников поверх форм документов:** отвергнуто — разрушает фокус клавиатуры в браузере и на небольших экранах ноутбуков.

### Affected Modules & Phases
- **Модули:** `packages/axioma_ui` (`AxShortcutRouter`, `detail-split` с подсветкой OCR-рамок, `PrefetchRingBuffer`, `Ctrl+K` палитра, проверка 2D-бюджета в `AxfCompiler`), `modules/aifina-cockpit`, `modules/aifina-accounting-ui`.
- **Фазы:** **Phase 01 / Phase 07** (`AxiomaShell` с двумя персонами, `Ctrl+K`, `detail-split` первички и банка, полный Кокпит Владельца за `<= 10 сек`, Платёжный календарь с pre-spend лимитами и пакетные операции Главбуха).

---

## ADR-054: Очищенный вендоринг и антикоррупционный фасад AxDataGrid на 100k+ строк

### Status
Accepted

### Context
Ревизия публичного пакета `packages/axioma_ui` (`05-github-packages-rust-and-code-signatures-audit.md`) выявила критический архитектурный и операционный риск (`DF-16`):
1. Пакет `axioma_ui` напрямую зависит от внешнего `trina_grid` (`2.2.2` в текущем `pubspec.yaml`, а при обновлении до ветки `2.4.0` пакет притягивает в граф зависимостей тяжёлые чужеродные пакеты `pdf`, `rxdart` и `shadcn_ui`, создавая обход дизайн-токенов `DTCG 2025.10` и раздувая WASM-бандл) при единичном bus-factor мейнтейнера (`@doonfrs`).
2. Публичный баррель `packages/axioma_ui/lib/axioma_ui.dart` экспортирует наружу `export 'catalog/adapters/grid_trina.dart' show TrinaGridAdapter;`, провоцируя протекание вендор-специфичного имени адаптера в прикладные модули.
3. При открытии ОСВ по счёту `41` или Карточки счёта `51/62` на **100 000+ строк** создание `100 000` объектов `TrinaRow` (каждый из которых аллоцирует `Map<String, TrinaCell>`) порождает свыше 1,2 млн объектов в куче Dart, фризы GC и невозможность отрисовать многоэтажные слитые шапки 2D Pivot (`Сальдо на начало → Дебет / Кредит → БУ / НУ / ПР / ВР`).

### Decision
1. **Очищенный вендоринг `trina_grid` без `pdf` и `shadcn_ui`:**
   - Исходный код MIT-ядра `trina_grid 2.4.0` переносится во внутренний вендор-пакет монорепозитория `third_party/trina_grid_lean` с физическим удалением встроенных диалогов печати/экспорта и вырезанием зависимостей `pdf` и `shadcn_ui` из `pubspec.yaml`. Все цвета, отступы и рамки ячеек жёстко биндятся на `AxTokens` (`DTCG 2025.10`).
2. **Сокрытие `TrinaGridAdapter` из публичного барреля `axioma_ui` и антикоррупционный фасад `AxDataGrid`:**
   - Строка `export 'catalog/adapters/grid_trina.dart' show TrinaGridAdapter;` удаляется из публичного барреля `packages/axioma_ui/lib/axioma_ui.dart`, а внутренняя реализация инкапсулируется в `packages/axioma_ui/lib/catalog/adapters/grid_trina.dart` (без `lib/src/` в соответствии с конвенцией `axioma_ui`).
   - Наружу из `axioma_ui` экспортируются исключительно платформенные контракты `AxGridAdapter`, виджет-фасад **`AxDataGrid<TRow>`** и неизменяемые дескрипторы `AxColumnSpec`, `AxCellFormat`, `AxEditPolicy`, `AxGridShortcut` и `AxStickyTotalsSpec`.
   - Внутри фасада `AxDataGrid` работают два сменных движка по типу экрана:
     - `editableSheet` (табличные части накладных/УПД, ручные операции, выписки ввода) — поверх очищенного `trina_grid_lean` со зрелой машиной состояний inline-редактирования ячеек (`F2 / Tab / Enter / F4`);
     - `analyticalPivot` (иерархические отчёты СКД 2.0, ОСВ с 3-этажной шапкой БУ/НУ/ПР/ВР, Шахматка) — поверх официального `flutter/two_dimensional_scrollables` (`TableView` с `FixedTableSpanExtent`, `pinnedRowCount`, `pinnedColumnCount`, колоночными буферами `Int64List` копеек и плоским индексом дерева `Int32List` без аллокации `Map` на ячейку).
3. **Курсорная оконная виртуализация `AxWindowedGridSource` (`200` строк на страницу / `<= 600` строк в RAM) и линт `AxiomaNoDirectTrinaGrid`:**
   - Загрузка полных выборок `> 600` строк в память клиента запрещена. Реестры документов, журналы проводок и детальные карточки счетов на `100 000+` строк работают строго через курсорный источник **`AxWindowedGridSource`**, запрашивающий из `ReportingPersistence` ключевые окна `WHERE (sort_key, id) > (?, ?) ORDER BY sort_key, id LIMIT 200` и удерживающий в кольцевом LRU-кэше RAM **не более 3 активных окон (`<= 600` строк)** одновременно.
   - Итоговые строки ведомостей и журналов (входящее/исходящее сальдо, обороты Дт/Кт) никогда не суммируются на клиенте по загруженному окну, а приходят точными SQL-агрегатами СУБД и закрепляются вне скроллируемого полотна в `AxStickyTotalsSpec`.
   - В нативный анализатор `tools/axioma_lints` (`packages/erp-sdk/tools/axioma_lints/lib/main.dart`, `analyzer: 14.4.0`) добавляется и регистрируется правило **`AxiomaNoDirectTrinaGrid`**, блокирующее на этапе CI любой `import 'package:trina_grid/...'` или `import 'package:trina_grid_lean/...'` во всех пакетах и модулях вне `packages/axioma_ui/lib/catalog/adapters/`.

### Real-Code Verification / Constraints
- **Точки модификации в `packages/erp-sdk` (сверено по ревизии `05`):**
  - `packages/axioma_ui/pubspec.yaml`: замена внешней зависимости `trina_grid: 2.2.2` на workspace-пакет `trina_grid_lean` + подключение `two_dimensional_scrollables`;
  - `packages/axioma_ui/lib/axioma_ui.dart`: скрытие `TrinaGridAdapter` (`catalog/adapters/grid_trina.dart`), экспорт `AxDataGrid`, `AxWindowedGridSource`, `AxStickyTotalsSpec` при сохранении `AxGridAdapter` (`catalog/data_catalog.dart`);
  - `tools/axioma_lints/lib/main.dart` и `tools/dep_graph_check/lib/ci_contracts.dart`: регистрация `AxiomaNoDirectTrinaGrid()` в `_AxiomaPlugin.register(PluginRegistry registry)`.

### Rejected Alternatives
- **Прямое обновление `axioma_ui` на публичный `trina_grid: ^2.4.0` с сохранением экспорта `TrinaGridAdapter`:** отвергнуто — втягивает `pdf` и `shadcn_ui` в граф сборки Flutter, закрепляет сильную связность прикладных экранов со сторонним пакетом с bus-factor = 1 и вызывает OOM/GC-фризы на 100k строк.
- **Использование HTML/JS грида (`AG Grid`) через `HtmlElementView`:** отвергнуто — не работает на нативных десктопах (Windows/Linux/macOS Standalone), ломает единый конвейер рендеринга `skwasm` и перехват горячих клавиш `AXF v1`.

### Affected Modules & Phases
- **Модули:** `third_party/trina_grid_lean`, `packages/axioma_ui` (`AxDataGrid`, `AxWindowedGridSource`, `AxReportPivotEngine`), `tools/axioma_lints` (`AxiomaNoDirectTrinaGrid`), `tools/dep_graph_check`.
- **Фазы:** **Phase 00** (`P0.4`: очищенный вендоринг, сокрытие `TrinaGridAdapter`, линт `AxiomaNoDirectTrinaGrid`) → **Phase 07** (`P7.2`–`P7.3`: `AxWindowedGridSource` для журналов 100k+ строк и `analyticalPivot` для СКД 2.0).

---

## ADR-055: Промышленная выгрузка из зоопарка 1С через открытую обработку AiFina_Extractor.epf и приёмник EnterpriseData

### Status
Accepted

### Context
Миграция реальных клиентов РФ из 1С (`DF-19`, `C-20`, `UV-7`) невозможна через один только штатный XML-обмен `EnterpriseData 1.5..1.20` по четырём инженерным причинам:
1. Формат `EnterpriseData` (пакеты XDTO БСП) спроектирован фирмой «1С» для синхронизации текущей первички и **физически не содержит сериализаторов Главной книги (`РегистрБухгалтерии.Хозрасчетный`) и регистров ввода начальных остатков** (статусов оплаты партий `РасходыПриУСН`, связок авансовых счетов-фактур `76.АВ`/`76.ВА`, элементов амортизации и лизинга ФСБУ 6/25, 12-месячных баз среднего заработка). Перепроведение 10 лет первички ломает исторический баланс.
2. Клиентская база неоднородна («зоопарк 1С»): бухгалтерско-центричные базы (**БП 3.0 ПРОФ**, **БП 3.0 КОРП**, старая **УПП 1.3** на обычных формах, снимаемая с поддержки в 2026 г.), операционно-центричные базы без плана счетов РСБУ (**УНФ 3.0**, **УТ 11.5 / КА 2.5 / ERP 2.5**, **ЗУП 3.1**), переписанные нетиповые конфигурации с кастомными субсчетами (`62.01.Экспорт`, `76.Маркетплейсы`) и закрытые облака **1С:Фреш** (`БезопасныйРежим = Истина` либо Базовый тариф с полным запретом внешних `.epf`).
3. Наивные обработки конкурентов делают `Запрос.Выполнить().Выгрузить()` в память (роняя серверный процесс `rphost` на базах 50–200 ГБ), теряют проводки `ЗакрытиеМесяца` на секунду `23:59:59` и падают на методе `ЗаписьZipФайла.Добавить()` при попытке передать `ПотокВПамяти`.

### Decision
1. **Открытая BSL-обработка `AiFina_Extractor.epf` в Git (`tools/1c-extractor/`) без снятия 1С с поддержки:**
   - Исходники хранятся в репозитории в стандартном текстовом формате конфигуратора/EDT (`.xml` + `.bsl`, сборка и статический аудит `bsl-language-server` в CI без обфускации и паролей на модули), объединяя единый серверный `ObjectModule.bsl`, управляемую форму (`ФормаУправляемая` для БП 3.0 / КОРП / УНФ 3.0 / УТ 11.5 / КА 2.5 / ERP 2.5 / ЗУП 3.1) и обычную форму (`ФормаОбычная` для толстого клиента УПП 1.3 / БП 2.0), а также пакетный CLI-раннер `aifina-batch-dump` для бухгалтерских аутсорсеров (50–500 баз).
   - **Динамическая инспекция `Метаданные` и защита `rphost`:** перед сборкой текстов запросов BSL-модуль опрашивает дерево `Метаданные` (`РегистрыБухгалтерии`, наличие `СуммаНУ`/`СуммаВР`/`ВалютнаяСумма`/`Подразделение`, пользовательские субсчета и `ВидыСубконто`), исключая ошибки `Поле объекта не обнаружено` на нетиповых базах. Выгрузка идёт строго ключевыми курсорами **`ВЫБРАТЬ ПЕРВЫЕ 2000 ... ГДЕ Ссылка > &Курсор`** и поштучным обходом счетов с точной границей времени **`Новый Граница(КонецДня(ДатаПерехода - 86400), ВидГраницы.Включая)`** (захватывающей регламентное `ЗакрытиеМесяца` на `23:59:59`).
   - **Совместимость с аудитом `1С:Фреш` (`БезопасныйРежим = Истина`):** в коде `0` вызовов `Выполнить()`, `Вычислить()`, `COMОбъект` и внешних HTTP-запросов; запрашивается только разрешение на `КаталогВременныхФайлов()`, куда построчно пишутся `.jsonl` в UTF-8 с суммами в целых копейках (`int64`), рассчитываются `SHA-256` и формируется потоковый DEFLATE-архив **`.afmig`** (`manifest.json`, `coa_custom.jsonl`, `nsi/*.jsonl`, 6 срезов `opening_balances/*.jsonl` и контрольная `control_osv.jsonl`).
2. **Трёхканальный приёмник `MigrationSourceAdapter` (`.afmig` + `EnterpriseData 1.5..1.20` + `Zero-EPF Fallback`):**
   - Поддерживаются три топологии доноров (`donor_topology`): `ACCOUNTING_SINGLE` (БП 3.0 / КОРП / УПП 1.3), `COMPOSITE_MULTI_BASE` (сшивка БП 3.0 + склады УТ 11.5 + кадры и 12-мес. средний ЗУП 3.1 с автопроверкой кросс-базовых расхождений) и `OPERATIONAL_ONLY` (`OperationalFirstSynthesizer` для одиночных УТ 11.5 / УНФ 3.0 с синтезом стартовой ОСВ из операционных регистров накопления).
   - Для `1С:Фреш Базовый` и заблокированных баз без `.epf` работает **`ZeroEpfBundleAdapter`**: приём штатного `EnterpriseData.xml` (как чистого справочника ИНН/КПП/договоров/номенклатуры) в связке со стандартными отчётами `.xlsx` (`ОСВ_общая`, `ОСВ_60_62_76` по 3 субконто, `ОСВ_10_41_43` + `РасходыПриУСН`, `Ведомость_амортизации_ОС`, `Анализ_ЗП`) либо облачного `data_dump.zip`, а также двусторонний приём/экспорт первички в формате **`EnterpriseData 1.16..1.20`**.
3. **Потоковая распаковка, санация кодировок и XSD/XLSX-разбор в Rust-крейте `aifina-xml-xsd`:**
   - Оригинальный архив до парсинга сохраняется в неизменяемое хранилище `FileCustodyPort` (`Vaulter` CAS по 402-ФЗ).
   - Распаковка потокового ZIP `.afmig` (с защитой от Zip-bomb по лимиту степени сжатия `<= 50x` и запретом `..`), потоковый XML/XSD-разбор `EnterpriseData` (`quick-xml`), чтение многоуровневых `.xlsx` ведомостей 1С с раскрытием `merge_cells` (`calamine`) и конечный автомат автодетекта обманчивой кодировки **`CP1251` под заголовком `encoding="UTF-8"`** (`encoding_rs` + вырезание невалидных управляющих байтов XML 1.0) выполняются в нативном Rust-крейте **`aifina-xml-xsd`** (`ADR-002`, изолированном в `bwrap --unshare-net` на сервере/в `AgentHub`, и через FFI/стрим в Standalone) в константной оперативной памяти `O(1)`.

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

    subgraph Ingest["Приёмник AiFina 2.0"]
        CAS["Vaulter CAS (Хранение оригинала .afmig / XML)"]
        RUST["Rust aifina-xml-xsd (bwrap --unshare-net: ZIP + quick-xml + calamine + CP1251 FSM)"]
        IMP["axioma_data: imp_batch + imp_row (SHA-256 dedup_hash)"]
    end

    TYP --> EPF
    UPP --> EPF
    FRESH --> ZEPF
    EPF -->|".afmig (ZIP/JSONL, int64 коп.)"| CAS
    ZEPF --> CAS
    CAS --> RUST
    RUST --> IMP
```

### Real-Code Verification / Constraints
- **Пакеты и схемы `erp-sdk` и Rust:** `ImpSchemaModule` (`imp_batch`, `imp_row` с уникальным индексом `(org_id, dedup_hash)` в `packages/axioma_data/lib/src/schema/modules/imp_schema.dart`), `TabularParserPort` и `FileCustodyPort` (`packages/aifina_ports`), Rust-крейт `aifina-xml-xsd` (`ADR-002`, разделяющий проверенный в `agenthub` стек `rustc 1.99.1`, `quick-xml`, `calamine`, `rust_decimal`, `bwrap`).
- **Арифметика:** парсинг сумм из JSONL, XML и ячеек Excel выполняется строго в `int64` копейки и микроединицы количества (`× 10^6`) без промежуточного `double` (`AxiomaNoDoubleMoney`).

### Rejected Alternatives
- **Опора только на штатный `EnterpriseData` или `CommerceML` для миграции начальных остатков:** отвергнуто — оба формата не содержат сальдо Главной книги, авансовых СФ `76.АВ`, оплаченных партий УСН и баз среднего заработка.
- **Требование выгрузки полного бинарного дампа `.dt` из Конфигуратора:** отвергнуто — требует монопольного останова рабочей базы клиента, недоступно в 1С:Фреш и передаёт десятки гигабайт проприетарных таблиц СУБД.
- **Использование правил КД 2.0 с динамическим `Выполнить()`:** отвергнуто — блокируется безопасным режимом `1С:Фреш`.

### Affected Modules & Phases
- **Модули:** `tools/1c-extractor` (`AiFina_Extractor.epf` `.xml/.bsl` + `aifina-batch-dump`), `crates/aifina-xml-xsd` (потоковый распаковщик `.afmig`, парсер `EnterpriseData` 1.5..1.20, нормализатор ОСВ `calamine`), `modules/migration-1c` (`AfmigSourceAdapter`, `OnecEnterpriseDataAdapter`, `ZeroEpfBundleAdapter`, `OperationalFirstSynthesizer`).
- **Фазы:** **Phase 01** (`P1.3` `aifina-xml-xsd` `.afmig` unpacker) → **Phase 07** (`P7.7`: `AiFina_Extractor.epf`, `ZeroEpfBundleAdapter` и полная матрица доноров 1С).

---

## ADR-056: Ввод начальных остатков через счёт 000, AI-маппер субконто, 3-Gate сверка INV-MIG-3 и режим квартального Parallel Run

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
   - Входящие остатки проводятся датой `opening_entry_date = cutoff_date - 1 день` (`origin = 'import'`) через 6-шаговый конвейер `INGEST → VALIDATE → NORMALIZE → MAP → POST → RECONCILE` (`INV-MIG-1` поверх `doc_draft_entry`, обеспечивая живой дашборд Владельца за первые 15 минут онбординга по `D73`). При переходе внутри налогового года дополнительно переносятся развёрнутые обороты субсчетов `90.* / 91.* / 99.*` и входящие YTD-базы УСН (`20 млн ₽`), НДФЛ и взносов (`2 979 000 ₽` / `1.5 × МРОТ`) в `tax_payer_state`.
   - Классический счёт `000` разделён в `fin_account` (`kind = 'suspense'`) на **два виртуальных счёта**:
     - **`suspense_balancing`** (аналог вспомогательного счёта `000` для подтверждённых правил маппинга) — контр-нога всех входящих остатков; после загрузки полного баланса его сальдо обязано схлопнуться строго в **`0 коп.`** (`Balance(000) === 0`);
     - **`suspense_unmapped`** — приёмник любых счетов и субконто без утверждённого правила в `imp_account_map`; для него проверяется не только сальдо `0`, но и **строго `0` неотсторнированных строк** (`suspense_unmapped_row_count == 0`).
   - Валютные остатки (`52, 60.21, 62.21`) переносятся с сохранением исторической рублёвой оценки из 1С (`base_amount_minor`) без пересчёта по курсу ЦБ на дату среза. Одновременно с проводкой в `fin_journal_line` формируются строго сходящиеся записи субкниг: открытые позиции `ar_ap_open_item` по каждому документу расчётов `60/62/76`, жёстко сцепленный с ними регистр авансовых СФ `vat_advance_ledger` (`76.АВ / 76.ВА` с реквизитами строки `5б` и ставкой исходного СФ `20/120`, `22/122`, `5/105`, `7/107`), складские партии `inv_lot` + машина состояний УСН `tax_usn_inventory_lot` (`PAID_UNSOLD`, `UNPAID_UNSOLD`, `PARTIALLY_PAID_UNSOLD`, `SOLD_UNPAID_BY_BUYER`), карточки ОС/ППА ФСБУ 6/25 (`01, 02, 76.07.1/.9/.5, 01.К`) и 12-месячные срезы среднего заработка.
2. **Дедупликация `ru.inn` + `ru.kpp` (`INV-MIG-4`), карантин дефектов 1С и AI-маппер субконто (`Tier <= 1`):**
   - До записи в ГК контрагенты с валидным контрольным числом ИНН сливаются по `ru.inn` в единый `party_party`, а филиалы с разными `ru.kpp` выделяются в `party_branch` с сохранением маппинга всех старых `1c.guid` в `imp_identity_map`. «Краснота» на счетах `10/41/43`, незакрытые `25/26/90/91` и перевёрнутый знак активных/пассивных счетов перехватываются в `imp_anomaly` для управляемого лечения через `BoundConfirmationToken`.
   - Сервис **`AiCoaMapper`** работает строго в режиме **`Tier <= 1` (draft-only, 0 ПДн и 0 сумм в промпте)**: типовые счета Приказа 94н маппятся детерминированно `1:1` с пакетом `.atcp` (или каскадным шаблоном бухфирмы `imp_account_map_template`), а для кастомных субсчетов 1С и их векторов `ВидыСубконто` ИИ предлагает целевой счёт `.atcp` и правила переноса субконто в измерения `ext` (`ext_field_def`), которые вступают в силу **только после утверждения главбухом** через `BoundConfirmationToken`.
3. **Блокирующая 3-Gate сверка `INV-MIG-3` (усиленная стражем классов ФСБУ 4/2023) и квартальный `Parallel Run`:**
   - Финализация `migration_run` физически заблокирована до одновременного прохождения гейтов `INV-MIG-3` (с выдачей неизменяемого сертификата сверки `0,00 ₽` в `Vaulter` и `resume FSM`: идемпотентный `topup` при обрыве или полный откат сторно-проводками):
     - **Gate 1 (Suspense & Unmapped Zero):** `Balance(suspense_balancing) === 0 коп.` И `suspense_unmapped_row_count === 0 строк`;
     - **Gate 2 (Forward-OSV & Subledger Parity):** по каждому счёту сальдо Главной книги AiFina с точностью до `0 коп.` равно агрегации исходной `control_osv` через `imp_account_map`, и суммы всех субкниг (`ar_ap_open_item`, `vat_advance_ledger`, `inv_lot`, `fa_asset`) равны синтетике соответствующих счетов ГК;
     - **Gate 3 (Source Integrity & Account Class Guard):** совпадение `SHA-256` и `row_count` с манифестом, `ΣДт_исх === ΣКт_исх` (либо подписанный в `Vaulter` акт `HistoricalImbalanceResolutionAct`) и 100% соблюдение неизменяемых экономических классов строк Баланса ФСБУ 4/2023 (`source_econ_class == target_econ_class`, запрещающее маппинг обязательств/запасов в деньги без подписанного `ReclassificationAct`).
   - **Режим квартального `Parallel Run`:** в течение 1–3 месяцев `ParallelRunDeltaSync` принимает инкрементальные L2 дельта-пакеты из 1С (по узлу плана обмена или безузловому `SHA-256` курсору версий документов `imp_doc_sync_state`). Новые документы проводятся по `idempotency_key`; изменённые задним числом или помеченные на удаление в 1С документы автоматически получают в AiFina **красное сторно** (`Ledger.reverse` с отрицательными суммами на тех же сторонах Дт/Кт, не завышающее обороты ОСВ!) и повторный `Ledger.post` новой редакции. Встроенный ревизор **`OnecDiffEngine`** сверяет ОСВ, Книгу покупок/продаж и КУДиР 1С против AiFina до `0,01 ₽` с автодиагностикой причин расхождений, а `EnterpriseDataExporter` выгружает первичку AiFina/AiResto обратно в 1С:БП 3.0 (`EnterpriseData 1.20`).

```mermaid
stateDiagram-v2
    state "INGEST & VALIDATE (SHA-256, ΣДт == ΣКт 1С)" as S_VAL
    state "NORMALIZE (Дедуп ru.inn + ru.kpp, карантин imp_anomaly)" as S_NORM
    state "MAP (AiCoaMapper Tier <= 1 -> BoundConfirmationToken главбуха)" as S_MAP
    state "POST (Ledger.post против suspense_balancing + 7 субкниг)" as S_POST
    state "RECONCILE INV-MIG-3 (3-Gate: Balance(000)==0, 0 unmapped, Subledgers==GL)" as S_REC
    state "FINALIZED + PARALLEL RUN (L2 дельты, красное сторно, Diff Engine 0.00 ₽)" as S_PAR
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
- **Живые сигнатуры `erp-sdk`:** `FinSchemaModule` (`fin_account`, `fin_journal_entry` с уникальным `idempotency_key` и `reversal_of_id`, `fin_journal_line` с `amount_minor` и `base_amount_minor` в `packages/axioma_finance/lib/src/infrastructure/schema/fin_schema.dart`), `CoreSchemaModule` (`party_party`, `party_identifier` со схемой `ru.inn` / `1c.guid`), `DocSchemaModule` (`doc_draft_entry`), `ExtSchemaModule` (`ext_field_def`), `ImpSchemaModule` (`imp_batch`, `imp_row`), `TaxSchemaModule` (`tax_payer_state`), `ToolTier` (`packages/axioma_mcp/lib/src/tool_tier.dart` для ограничения `AiCoaMapper` уровнем `Tier <= 1`).

### Rejected Alternatives
- **Один общий счёт `000` без выделения `suspense_unmapped` с проверкой `row_count == 0`:** отвергнуто — допускает тихую аннигиляцию равных по модулю Дт и Кт на забытых кастомных счетах.
- **Пересчёт входящих валютных остатков по курсу ЦБ РФ на дату перехода вместо переноса исторической рублёвой оценки из 1С:** отвергнуто — генерирует фиктивные курсовые разницы и разрывает копеечное схождение с балансом 1С.
- **Обратная положительная проводка (`Кт ↔ Дт`) вместо красного сторно при изменении документа 1С в `Parallel Run`:** отвергнуто — искусственно раздувает месячные обороты Дт и Кт в ОСВ AiFina относительно ОСВ 1С.

### Affected Modules & Phases
- **Модули:** `packages/axioma_data` (расширение `ImpSchemaModule`: `migration_run`, `imp_source`, `imp_identity_map`, `imp_account_map_template`, `imp_account_map`, `imp_anomaly`, `imp_doc_sync_state`, `imp_reconciliation`), `packages/axioma_tax` (`TaxStateSeeder` для входящих YTD-баз), `modules/migration-1c` (`AiCoaMapper`, `ParallelRunDeltaSync`, `OnecDiffEngine`, `EnterpriseDataExporter`).
- **Фазы:** **Phase 07** (`P7.8`: ввод начальных остатков через `000.BAL`/`000.UNM`, дедуп ИНН/КПП, `AiCoaMapper`, 3-Gate сверка `INV-MIG-3`, квартальный `Parallel Run`, `OnecDiffEngine`, обратный мост `EnterpriseData 1.20`).

---

## ADR-057: Двухрежимное федеративное встраивание UI в оболочку FlexCRM (first_party_sibling)

### Status
Accepted

### Context
В цифровой экосистеме Axioma продукт AiFina выступает федеративным модулем первого уровня (**`first_party_sibling`**, контракт `FederatedModuleContract` в `flexcrm`, слот лицензирования `app:accounting`) и обязан бесшовно монтироваться в веб-оболочку **FlexCRM** в двух совершенно разных UX-контекстах (`DF-12`, `C-07`):
1. **Микровкладка карточки сделки CRM (`aifina.deal.invoices`):** менеджер по продажам быстро прокликивает 20–50 сделок подряд, чтобы за долю секунды увидеть статус оплаты выставленных счетов, подписания УПД 5.03 в ЭДО и скачать PDF счёта с ГОСТ QR. Поскольку начиная с Flutter 3.29 HTML-рендерер удалён, а на текущей ветке **Flutter `3.47.3`** нет отложенной загрузки Wasm-модулей, монтирование тяжёлого Flutter/WebGL холста внутрь карточки сделки даёт неприемлемую задержку первого старта и утечки контекстов при быстром переключении карточек.
2. **Полноэкранный рабочий раздел бухгалтерии (`/app/accounting/*`, слот `aifina.nav.accounting`):** многочасовая работа главбуха и финдиректора с формами `AXF v1`, гридом `AxDataGrid` на 100k+ строк и клавиатурными комбинациями. При этом стандартный сборщик `flutter build web --wasm` таит критическую угрозу для финансового ядра (`D28`): по умолчанию он создаёт двойной бандл (`main.dart.wasm` + `main.dart.js`) и тихо откатывает браузеры вне узкого `wasmAllowList` на **`dart2js`**, где тип `int` деградирует до 53-битного IEEE-754 `double` (`+-9 007 199 254 740 991`), разрушая 64-битную копеечную арифметику `erp-sdk`!

### Decision
1. **Режим 1 — Автономный TypeScript Custom Element `<aifina-deal-invoices>` для карточки сделки CRM (`<= 25 КБ` Brotli, `TTI <= 100 мс`):**
   - Слот `aifina.deal.invoices` реализуется безфреймворковым нативным Web Component (ES2022 + TypeScript, `0` байт WASM, `0` контекстов WebGL/Canvas) с жёстким CI-бюджетом размера бандла **`<= 25 КБ` Brotli** и целевым временем интерактивности **`TTI <= 100 мс`**.
   - Компонент изолируется через `ShadowRoot` (`mode: 'open'`), каскадно наследует CSS-переменные дизайн-токенов хоста (`--ax-*` по стандарту `DTCG 2025.10` / `Themeon`), получает короткоживущий `ViewToken` (`TTL = 300 с`, выписанный через `POST /internal/wire/v1/sso/ticket` с подписью `RFC 8785 JCS`), запрашивает проекцию `GET /api/v1/crm-bridge/deals/:dealUuid/financials` и агрегирует все денежные суммы (передаваемые в JSON десятичными строками копеек) строго через нативный **`BigInt`**.
   - При закрытии карточки сделки или переходе к следующей сделке хук `disconnectedCallback()` немедленно вызывает `AbortController.abort()` и освобождает DOM-узлы (`O(1)` по памяти даже на сотне сделок подряд). Клик «Открыть проводки / УПД в Бухгалтерии» выполняет бесшовный SPA-переход в полноэкранный маршрут `/app/accounting/*`.
2. **Режим 2 — Полноэкранный `Flutter 3.47.3 dart2wasm + skwasm` в режиме Multi-View для `/app/accounting/*` с физическим запретом `dart2js`:**
   - Слот `aifina.nav.accounting` (маршруты `/app/accounting/*`) исполняется единым экземпляром движка **Flutter Web `3.47.3` (`dart2wasm` + рендерер `skwasm`, `multiViewEnabled: true`)**: движок инициализируется один раз за сессию вкладки, монтируется в контейнер через `viewId = app.addView({ hostElement, initialData })` и отсоединяется при уходе в другие разделы CRM через `app.removeView(viewId)` с сохранением прогретой WasmGC-кучи для мгновенного повторного входа.
   - Если окружение развёрнуто без заголовков `COOP/COEP` (`!window.crossOriginIsolated`, нет `SharedArrayBuffer`), загрузчик включает однопоточный режим `forceSingleThreadedSkwasm: true` (сохраняющий чистый `dart2wasm` с честным 64-битным `int64`). На самом маршруте `/app/accounting/*` веб-оболочка отдаёт `Cross-Origin-Opener-Policy: same-origin` и `Cross-Origin-Embedder-Policy: credentialless` для многопоточного `skwasm`.
   - **Тройной физический барьер против `dart2js` (защита инварианта `int64` / `D28`):**
     1. Кастомный `flutter_bootstrap.js` выставляет `wasmAllowList: { blink: true, webkit: true, gecko: true, unknown: false }` и собирается с `--web-content-hash`;
     2. Сборочный пайплайн **физически удаляет `main.dart.js`** из выходных артефактов и проверяет в CI отсутствие JS-таргета в `_flutter.buildConfig.builds` (в браузерах без поддержки WasmGC рендерится явная HTML-заглушка системных требований вместо тихой подгрузки JS);
     3. В `main()` приложения вшит runtime-ассерт `if (!const bool.fromEnvironment('dart.tool.dart2wasm')) throw StateError('dart2js runtime is strictly prohibited');`.
   - Когда фокус находится внутри `[data-aifina-view]`, оболочка FlexCRM пропускает клавиатурные события в `AxiomaShell` (`Ins, F2, F4, F9, Ctrl+Enter`), `Ctrl+K` интегрирован по протоколу федеративной палитры, а `Ctrl+P` перехватывается на векторный рендер `Typst PDF/A` через `DocumentRenderPort`.

```mermaid
sequenceDiagram
    participant Shell as "FlexCRM Web Shell (first_party_sibling)"
    participant Entry as "aifina remoteEntry.js"
    participant DealWC as "Custom Element aifina-deal-invoices (<=25 KB Brotli)"
    participant AccWasm as "Flutter 3.47.3 dart2wasm + skwasm (Multi-View, 0 dart2js)"
    participant API as "aifina-server (Relic 2.0.1 + RFC 8785 JCS)"

    Shell->>API: "POST /internal/wire/v1/sso/ticket (H1 User + H2 Org UUIDv7)"
    API-->>Shell: "ViewToken (TTL 300s) + DTCG 2025.10 CSS vars (--ax-*)"
    alt "Вкладка карточки сделки CRM (aifina.deal.invoices)"
        Shell->>Entry: "mountDealTab(hostEl, dealUuid, viewToken)"
        Entry->>DealWC: "ShadowRoot + ES BigInt (TTI <= 100 ms, 0 MB WASM)"
        DealWC->>API: "GET /api/v1/crm-bridge/deals/:dealUuid/financials"
        API-->>DealWC: "Счета, оплаты Billium/AiFina, статус УПД 5.03, ГОСТ QR PDF"
    else "Полноэкранный раздел /app/accounting/* (aifina.nav.accounting)"
        Shell->>Entry: "mountAccountingApp(hostEl, route, viewToken)"
        Entry->>AccWasm: "initializeEngine(skwasm, multiViewEnabled: true) -> app.addView"
        AccWasm->>API: "REST /api/v1/* + WS /ws/v1/events (нативный int64 копеек)"
    end
```

### Real-Code Verification / Constraints
- **Швы экосистемы `axiomasoft` (сверено по ревизии `05`):** контракт `FederatedModuleContract` в репозитории `flexcrm` (`first_party_sibling`), пакет `billium/packages/contracts-dart` (`Codec`, `Jcs` по RFC 8785, строковая передача 64-битных минорных сумм и идентификаторов), `axioma_ui` (`AxiomaShell`, `AxTokens` DTCG 2025.10), Flutter SDK `3.47.3` и Dart `^3.13.0`.
- **CI-гейты:** проверка размера `dist/aifina-deal-invoices.js.br <= 25600` байт и проверка `!File('build/web/main.dart.js').existsSync()` на каждом коммите веб-хоста.

### Rejected Alternatives
- **Монтирование Flutter Web (`skwasm`) внутрь микровкладки `aifina.deal.invoices`:** отвергнуто — холодная загрузка многомегабайтного Wasm-движка ради списка из 3 счетов нарушает бюджет `TTI <= 100 мс` для сейлз-менеджеров CRM.
- **Встраивание обоих слотов через изолированный `iframe` + `postMessage`:** отвергнуто — дублирует контексты памяти на каждой вкладке, ломает сквозное каскадирование токенов `--ax-*`, единый фокус клавиатуры и глобальный `Ctrl+K`.
- **Сохранение штатного фоллбэка `dart2wasm → dart2js` для старых браузеров:** отвергнуто — приводит к безмолвной потере точности 64-битных денежных регистров и идентификаторов в браузерах на движках WebKit/Gecko при дефолтном `wasmAllowList`.

### Affected Modules & Phases
- **Модули:** `apps/aifina_deal_widget` (автономный TS Custom Element `<aifina-deal-invoices>`), `apps/aifina_web_host` (`remoteEntry.js`, кастомный `flutter_bootstrap.js` для `Flutter 3.47.3 dart2wasm + skwasm` Multi-View с CI-удалением `main.dart.js`), `apps/aifina_server` (`/internal/wire/v1/sso/ticket` и `/api/v1/crm-bridge/deals/:uuid/financials`).
- **Фазы:** **Phase 01** (каркас `aifina_web_host` с физическим запретом `dart2js` и SSO-тикетами `flex-wire`) → **Phase 06** (боевая федерация в `FlexCRM`: виджет `<aifina-deal-invoices>` `<= 25 КБ` Brotli + полноэкранный Multi-View `/app/accounting/*`).
