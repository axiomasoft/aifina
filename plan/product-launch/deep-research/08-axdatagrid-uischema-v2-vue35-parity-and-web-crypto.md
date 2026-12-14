# РОЛЬ И ЦЕЛЬ DEEP RESEARCH АУДИТА

Ты — Principal Cross-Platform Data Grid, Server-Driven UI & Browser Cryptography Architect, специализирующийся на высокоплотных финансовых таблицах на `100k–1M` строк (**Flutter `two_dimensional_scrollables`** и **Vue 3.5 + `@tanstack/vue-table` + `@tanstack/vue-virtual` + Nuxt UI v4 / Reka UI**), реактивных серверных формах (**Epoch-Fenced Echo Suppression**, RFC 6902 patch streams), shadow-DOM веб-компонентах и браузерных мостах к локальной криптографии (**Chrome 2026 Local Network Access [LNA]**, Browser Extension Native Messaging, КриптоПро/PKCS#11).

Провести предельно глубокое инженерное исследование по теме **«Высокоплотный `AxDataGrid` (`100k+` строк, 120 FPS), полный 12-компонентный рендерер `UiSchemaV2`, 100% паритет Flutter ↔ Vue 3.5 + Nuxt UI v4 + `Themeply` и крипто-мост УКЭП в браузере (обход Chrome 2026 LNA)»** для проекта **AiFina 2.0**.

Исследование должно **разблокировать конкретные решения** для `ADR-PL-04` (часть рендереров и Web) и вех `W1-M4` / `W1-M5` Мастер-плана, закрыв следующие развилки и коллизии:
1. **`DF-14` — Архитектура «лоснящегося» высокоплотного `AxDataGrid` и интерактивного `FormSession` на обоих клиентах:** как совместить эстетику «Claude × Apple» с профессиональной скоростью главбуха (100k+ строк, переключение `44px ↔ 28px`, 100% клавиатура `F2/F4/Enter/Tab/Ins/Del`, закреплённый подвал итогов, дерево ОСВ, массовая вставка `PasteTsvRange` из Excel, inline-редактирование с `Epoch-Fenced Echo Suppression` без прыжков курсора).
2. **`C-03` — Закрытие заглушек `AfFormRenderer` (`3/12` компонентов) и перенос `apps/aifina-web` с React 19 на Vue 3.5:** в живом коде `AfFormRenderer` в Flutter и Web сейчас интерактивно рисует только `AfField(money|readOnly)`, `AfDataGrid(reports.card)` и `AfWebViewSlot`, а остальные 8 компонентов `UiSchemaV2` — пустые `Text`/`div`. Плюс принято решение перевести `apps/aifina-web` (~2.4k нетестовых LOC React без CSS) на **Vue 3.5 + TypeScript (`strict`) + Vite + Pinia + TanStack Vue Query + Nuxt UI v4 (Reka UI + Tailwind v4) + `Themeply`**, сохранив нативный Shadow DOM Web Component `<aifina-deal-invoices>` (`<= 25 KiB`) для будущего встраивания во `FlexCRM`!
3. **`OQ-03` — Архитектура `SigningBridgePort` (подписание УКЭП / КриптоПро / Рутокен / МЧД) в браузерном Vue 3.5 клиенте с учётом стены Chrome 2026 LNA:** как организовать безопасный, не падающий в Chrome 2026 мост от Vue 3.5 SPA к `aifina-launcher` (Native Messaging vs `127.0.0.1` fallback + WYSIWYS 4-значный SAS код), сохраняя 100% `HumanActorProof` против XSS blind-signing!

---

# САМОДОСТАТОЧНЫЙ ЛОКАЛЬНЫЙ КОНТЕКСТ ПРОЕКТА

> **Важно:** У тебя нет доступа к нашему локальному репозиторию, ADR и коду. Ниже приведена полная фактическая картина нашей системы на **2026-12-14**.

## 1. Единый серверный UI-контракт из Rust (`crates/aifina-studio`, `[EXISTING]`)
- **Закрытый каталог `UiSchemaV2` (ровно 12 компонентов, `31` разрешённое ребро `CatalogGuard`):**
  1. `AfPage` (бюджет `AXF v1`: `<= 9` секций, глубина `<= 2`, `<= 1` кнопка `primary`, `0` modal-on-modal);
  2. `AfSection`;
  3. `AfTabs`;
  4. `AfCard`;
  5. `AfForm`;
  6. `AfField` (7 типов: `text`, `money` [строковый `MoneyDto`], `date` [ISO], `qty` [строка `10^11`/`10^6`], `bool`, `enum`, `ref` [async-поиск `PrefixedUlid`]);
  7. `AfDataGrid` (виртуальный контракт `GridSession` / `GridWindowDto`: keyset-seek, `pinned_footer_rows`, `toggle_tree_node`, `0` клиентской сортировки/агрегации);
  8. `AfToolbar`;
  9. `AfFilterBar`;
  10. `AfReportSkd` (отчёты СКД 2.0 с кликабельным drill-down `{{metric_ref}}` + экспорт PDF/XLSX);
  11. `AfKpi`;
  12. `AfWebViewSlot` (SEP-1865 escape hatch — детали в `DR-09`).
- **Реактивный протокол `FormSession` (`[EXISTING]`):**
  - T0 Sync (`< 1 ms`, Kahn DAG dirty cone) возвращает `FormDeltaPatch` (RFC 6902 `json-patch`, `recalculated_money`, `issues`, `is_dirty`, `can_post`, `ack_client_op_id`, `cascade_gen`);
  - T1 Async side-effects (остатки склада, проверка ИНН) с `AbortHandle` и отбрасыванием устаревших `cascade_gen`;
  - Коалесцирование: `16 ms` (FRB v2) / `48–60 ms` (Cloud WS), `0 ms` на `Enter`/`Tab`/`Blur`/`Ctrl+Enter`/`Paste`; массовая вставка `PasteTsvRange`; stateless failover через `state_token` (BLAKE3 + zstd, TTL 30m);
  - **Epoch-Fenced Echo Suppression:** `FocusAnchor` по иммутабельному `PrefixedUlid` строки + `local_op_seq`; пока `ack_client_op_id < local_op_seq`, патч не трогает текст в активном фокусе, но применяет обновления соседних ячеек и подвала!

## 2. Живое состояние двух клиентов (`[EXTEND]` / `[NEW/PROPOSED]`)
- **Flutter Native (`apps/aifina-client`, `[EXTEND]`):**
  - Использует `two_dimensional_scrollables: ^0.5.7` (`TableView.builder`, 3-оконный LRU-кэш по 80 строк поверх `RustOpaque<GridSession>`, `< 2 MiB` Dart heap). `trina_grid` **запрещён**.
  - Визуальный фундамент (`aifina_ui`, токены `Themeply` Claude×Apple без Material) задаётся в `DR-07`.
- **Vue 3.5 Web (`apps/aifina-web`, `[NEW/PROPOSED]` замена тонкого React-скелета 2.4k LOC):**
  - **Стек уже зафиксирован** (подтверждено 2 независимыми исследованиями 13.12.2026 в экосистеме): **Vue 3.5 + TypeScript (`strict`, 0 `any`, 0 `number` для денег) + Vite + Vue Router 5 + Pinia 4 + TanStack Vue Query v5 + Nuxt UI v4 (`@nuxt/ui/vite`, поверх Reka UI + Tailwind CSS v4) + `@themeply/vue` + `@tanstack/vue-table` + `@tanstack/vue-virtual`**. (`AG Grid Enterprise` **запрещён** из-за EULA для Studio!)
  - Обязан сохранять отдельную сборку `vite.embed.config.ts` → нативный Shadow DOM Custom Element **`<aifina-deal-invoices>`** (`<= 25 KiB`, `X-Sibling-Token`, без зависимости от React/Vue runtime у хоста `FlexCRM`!).
  - **Известный баг сборки:** `App.tsx` ранее импортировал `../../../crates/aifina-studio/src/adapters/account_card.json` вне Docker-контекста `Containerfile.aifina-web` — нужно устранить.

## 3. Незыблемые законы (L0)
1. **0% бизнес-логики и 0 `number`/`double` для денег в UI:** вся арифметика (даже `qty * price`) строго в Rust; на вводе и выводе `MoneyDto { minor: string, currency: string }`, выдерживающий `9007199254740993` (`> 2^53 - 1`) без потери точности.
2. **Контракт Chrome 2026 LNA (уже подтверждён нашим аудитом 11.12.2026):** никогда не вызывать `navigator.permissions.query({ name: 'local-network-access' })`; первичный канал к `aifina-launcher` — Browser Extension Native Messaging (`stdin`/`stdout`), резервный — `127.0.0.1` (никогда `localhost`!) с pairing-токеном, `Origin`-проверкой и нативным WYSIWYS-окном с 4-значным SAS-кодом.
3. **Стабильные хуки для ИИ-агента (`DR-12`):** каждый отрендеренный компонент `UiSchemaV2` обязан пробрасывать `uiElementId` и поддерживать программный фокус, подсветку (`highlight`) и предзаполнение из `UiDirectiveV1`.

## 4. Границы с соседними промптами серии (НЕ дублировать!)
- Выбор базового не-Material кита Flutter 3.47+ и OKLCH-палитра `Themeply` — в **`DR-07`**.
- Спор «Vue vs React» — **уже закрыт в пользу Vue 3.5**.
- Клиентская система UI-плагинов и SEP-1865 WebView/iframe — в **`DR-09`**.
- Информационная архитектура экранов и онбординг — в **`DR-10` / `DR-11`**.

---

# ОБЯЗАТЕЛЬНЫЙ КОНКУРЕНТНЫЙ, ТЕХНОЛОГИЧЕСКИЙ И SOTA-БЕНЧМАРК (2026)

Провести глубокий инженерный разбор (актуальность на **конец 2026**!):
1. **Высокопроизводительные гриды 2025–2026:**
   - **Flutter `two_dimensional_scrollables` (`TableView.builder`)** с pinned rows/columns, variable column resizing, keyboard cell navigation, inline cell editors и `SelectionArea` / clipboard TSV.
   - **Vue 3.5 + `@tanstack/vue-table` v9 + `@tanstack/vue-virtual`** (реактивность `shallowRef`, защита от лишних перерисовок в Vue при 200 видимых ячейках, масштабирование CSS-высоты при `300k–1M` строк против потолка DOM `~16M px`, закреплённые столбцы и `pinned_footer_rows`, нативный `Ctrl+F` vs серверный поиск).
   - Визуальная эстетика таблиц уровня **Linear / Stripe / Apple Numbers / Airtable** (чистые горизонтальные линии без вертикальной сетки, правое выравнивание денег с `tnum`, ненавязчивый hover/active row, компактные inline-бейджи статусов).
2. **Vue 3.5 + Nuxt UI v4 (`@nuxt/ui/vite`) + Reka UI + Tailwind CSS v4 + Web Components (`defineCustomElement` / Vanilla TS):**
   - Как правильно собрать standalone SPA на Vue 3.5 + Nuxt UI v4 с нашим `@themeply/vue` и `@themeply/tailwind`, и как собрать ультра-лёгкий Shadow DOM Web Component `<aifina-deal-invoices>` (`<= 25 KiB` gzipped — лучше чистый Vanilla TS без таскания Vue runtime в бандл embed!).
3. **Браузерная подпись УКЭП в 2026 (Chrome Local Network Access [LNA] + КриптоПро / Рутокен / МЧД):**
   - Технические детали Native Messaging API (Chrome/Edge/Yandex Browser/Firefox) + `127.0.0.1` fallback (`targetAddressSpace: 'loopback'`) + подписанный `SigningIntentEnvelope` + защита от XSS blind-signing.

---

# КОНКРЕТНЫЕ ВОПРОСЫ И ОБЯЗАТЕЛЬНЫЕ ВЫХОДНЫЕ АРТЕФАКТЫ

## Блок 1. Полная спецификация рендеринга всех 12 компонентов `UiSchemaV2` (Flutter + Vue 3.5) (`C-03`)
- Для каждого из **12 компонентов `UiSchemaV2`** (`AfPage`, `AfSection`, `AfTabs`, `AfCard`, `AfForm`, `AfField` [все 7 подтипов: `text`, `money`, `date`, `qty`, `bool`, `enum`, `ref`], `AfDataGrid`, `AfToolbar`, `AfFilterBar`, `AfReportSkd`, `AfKpi`, `AfWebViewSlot`) спроектировать:
  - точную карту пропсов и привязки к JSON-Pointer (`/doc/...`, `/ext/...`);
  - реализацию в **Flutter (`aifina_ui`)** и в **Vue 3.5 (`apps/aifina-web`, поверх Nuxt UI v4 / Reka UI)**;
  - строгое форматирование `AfField(money)` (ввод копеек, разделители тысяч, знак минус, запрет `e`/`E`, округление/валидация только на стороне Rust, сохранение курсора при редактировании в середине числа!);
  - реализацию `AfField(ref)` (async keyset-поиск контрагента/номенклатуры с клавиатурным выбором, отображением ИНН/кода и кнопкой «Создать нового» без потери контекста!);
  - реализацию `AfReportSkd` (многоуровневая группировка ОСВ/ДДС, клик по ячейке → drill-down в карточку счёта/документ).
- **Обязательный артефакт:** Полная матрица `12 компонентов (18 подтипов) × Flutter виджет × Vue 3.5 компонент × Keyboard Shortcuts × Поведение с FormSession и uiElementId`.

## Блок 2. Инженерный и визуальный проект `AxDataGrid` (`100k–1M` строк, 120 FPS) (`DF-14`)
- Спроектировать **одинаковую по поведению и визуалу таблицу** на обоих клиентах:
  - **Flutter (`two_dimensional_scrollables`):** архитектура `AxDataGrid` + `AxWindowedGridSource` (3-оконный LRU по 80 строк, pre-fetch при скролле, `pinnedRowCount: 1`, `trailingPinnedRowCount: 1` для `pinned_footer_rows`, `pinnedColumnCount: 1..2`, изменение ширины колонок, фокус ячейки + переход `Tab`/`Shift+Tab`/`Enter`/`Arrows`/`F2`/`Esc`, `Tree Data` с индентацией и сворачиванием узлов через `toggle_tree_node`).
  - **Vue 3.5 (`@tanstack/vue-table` + `@tanstack/vue-virtual`):** архитектура с `shallowRef`, keyset-seek, виртуальное масштабирование CSS-высоты с потолком `10_000_000 px`, `position: sticky` для заголовка, левых колонок и подвала итогов, защита от утечек JS Heap за 8-часовую рабочую смену бухгалтера!
  - **Протокол `Epoch-Fenced Echo Suppression` и `PasteTsvRange`:** конкретный алгоритм в Flutter (`TextEditingValue` atomic update) и Vue (`nextTick` / `selectionStart` restoration) + парсинг TSV из Excel/LibreOffice Calc (русские запятые, неразрывные пробелы `U+00A0`, кавычки, пустые строки) в один пакет `PasteTsvRange`.
- **Обязательный артефакт:** Схема потоков `UI Input ↔ Coalescer ↔ FormSession/GridSession ↔ Patch Applier` (Mermaid `sequenceDiagram`) + алгоритм `Epoch-Fenced Echo Suppression` в псевдокоде (Flutter + Vue) + таблица бюджетов производительности (RAM / Frame time / Heap drift).

## Блок 3. Архитектура переезда `apps/aifina-web` на Vue 3.5 + `<aifina-deal-invoices>` (`C-03`)
- Спроектировать чистую структуру нового **`apps/aifina-web`** (Vue 3.5 + TS `strict` + Vite + Pinia + TanStack Vue Query + Nuxt UI v4 + `@themeply/vue` + `openapi-typescript`/`openapi-fetch`):
  - Разделение `src/` (transport, `FormSession` WS client с `state_token` recovery, `UiSchemaV2` renderer, `AxDataGrid`, shell 8 персон, AI chat slot, `SigningBridgePort`).
  - Отдельный независимый entry **`src/embed/dealInvoices.ts`** (чистый Vanilla TS Shadow DOM Custom Element `<= 25 KiB`, 0 Vue runtime внутри, 100% сохранение контракта `X-Sibling-Token` и событий `aifina:*` для будущего подключения во `FlexCRM`!).
  - Исправление `Containerfile.aifina-web` (отвязка от `../../../crates/aifina-studio/...` вне контекста сборки) + пошаговый план безболезненной замены ~2.4k LOC React на Vue 3.5 в `W1-M5`.
- **Обязательный артефакт:** Дерево каталогов нового `apps/aifina-web/` + план миграции React → Vue 3.5 с сохранением всех текущих тестовых сценариев (`dualPersonaParity`, `studioRollback`, `dealInvoices`, `AfIframeSandboxHost`).

## Блок 4. Браузерный крипто-мост УКЭП (`SigningBridgePort` + Chrome 2026 LNA) (`OQ-03`)
- Спроектировать **клиентский контракт `SigningBridgePort`** (одинаковый для Flutter Native [прямой FFI/PKCS#11] и Vue 3.5 Web [Native Messaging + `127.0.0.1` fallback]):
  - Поток подписания документа/платёжки: `aifina-api` выпускает `SigningIntentEnvelope` (канонический XML/PDF + метаданные суммы/контрагента + TTL 120с + Ed25519 подпись сервера) → Vue передаёт в `aifina-launcher` → `aifina-launcher` независимо пересчитывает хеш, парсит сумму/получателя и показывает нативное окно ОС с 4-значным SAS-кодом до запроса PIN КриптоПро/Рутокена → возвращает `CAdES-BES` → сервер апгрейдит до `CAdES-X Long / CAdES-A`.
  - Граница Волны 1 (`W1-M5`: чистый интерфейс `SigningBridgePort` + mock/desktop-handoff) vs Волна 2 (боевое расширение Chrome/Edge/Yandex + сертификация КриптоПро/ViPNet).
- **Обязательный артефакт:** Mermaid `sequenceDiagram` подписания УКЭП из Vue 3.5 через `SigningBridgePort` + TypeScript-интерфейс `SigningBridgePort` + матрица `[EXISTING] / [EXTEND] / [NEW/PROPOSED]` (Волна 1 vs Волна 2).

---

# ОБЯЗАТЕЛЬНЫЙ ЧЕКЛИСТ ГРАНИЧНЫХ СЦЕНАРИЕВ, РЕЖИМОВ ОТКАЗА И СЛЕПЫХ ЗОН

Для каждого сценария дай **детерминированное инженерное решение**:
1. **Стремительный ввод в 100-строчной накладной при облачном RTT 150 ms:** бухгалтер печатает `12500,50 → Tab → 3 → Enter` быстрее прихода `FormDeltaPatch` — как не потерять ни одного символа и не сдвинуть курсор.
2. **Вставка `500 × 6` ячеек из русского Excel в `AxDataGrid`:** ячейки содержат пробелы тысяч (`12 500,50 ₽`), запятые, невалидную дату в строке 312 и несуществующий артикул в строке 405 — как `PasteTsvRange` атомарно подсвечивает ошибки без зависания UI.
3. **8-часовая смена главбуха в браузере Vue 3.5:** 400 открытий карточек и таблиц по 100k строк — как гарантировать удержание JS Heap в плато (0 утечек реактивных watchers, отмена `AbortController` при закрытии вкладки, освобождение `GridSession`).
4. **Обрыв WebSocket в середине редактирования большой формы на 80 строк:** клиент переподключается к другому узлу `aifina-api` за балансировщиком — как `state_token` восстанавливает несохранённую `FormSession` без потери ввода.
5. **Числа `> 2^53 - 1` (`9007199254740993` минорных единиц) в Vue 3.5:** как гарантировать, что ни `JSON.parse`, ни `@tanstack/vue-table`, ни форматирование валюты нигде не пропустят сумму через JS `Number`.
6. **Пользователь открыл Vue 3.5 в Chrome 2026 без установленного расширения Native Messaging и нажал «Подписать УПД УКЭП»:** безопасный fallback на `127.0.0.1` (без краша `permissions.query`) либо понятный 1-клик экран установки `aifina-launcher` / «Открыть в Desktop-приложении».
7. **XSS-инъекция на странице браузера пытается подписать платёжку на 10 млн ₽ через локальный мост:** как `SigningIntentEnvelope` (серверная Ed25519 подпись + TTL 120с + нативное WYSIWYS-окно `aifina-launcher` с суммой и SAS-кодом) полностью срывает атаку blind-signing.

**Слепые зоны (What we didn't even think to ask):**
Назови **5 самых болезненных неочевидных рисков** на стыке `AxDataGrid`, `FormSession`, миграции на Vue 3.5 и браузерного крипто-моста, с приоритизацией `P0 / P1 / P2`.

---

# ПОЛИТИКА ИСТОЧНИКОВ, ТОЧНОСТИ И НЕИЗВЕСТНОГО

1. **Опора на первоисточники:** документация `two_dimensional_scrollables ^0.5.7`, Vue 3.5 / `@tanstack/vue-table` v9 / `@tanstack/vue-virtual` / Nuxt UI v4 / Reka UI / Tailwind CSS v4, RFC 6902 (JSON Patch), спецификация Chrome Local Network Access (2025–2026) и WebExtensions Native Messaging, КриптоПро / CAdES, актуальность на **2026-12-14**.
2. **Эпистемическая маркировка:** `[VERIFIED: <источник, версия/дата>]`, `[ASSUMPTION: <обоснование>]`, `[UNKNOWN / NEEDS EMPIRICAL TEST: <как проверить на стенде>]`.
3. **Точность идентификаторов:** сохранять `UiSchemaV2`, `CatalogGuard`, `FormSession`, `FormDeltaPatch`, `PasteTsvRange`, `AxDataGrid`, `GridSession`, `AfFormRenderer`, `apps/aifina-client`, `apps/aifina-web`, `<aifina-deal-invoices>`, `aifina-launcher`, `SigningBridgePort`, `Themeply` с тегами `[EXISTING]` / `[EXTEND]` / `[NEW/PROPOSED]`.

---

# ЖЁСТКИЕ ТРЕБОВАНИЯ К ФОРМАТУ ОТЧЁТА (СТРОГО ДЛЯ ИИ-АГЕНТА)

1. **Читатель отчёта — следующий ИИ-агент (архитектор/разработчик)**, реализующий полный рендерер `UiSchemaV2`, `AxDataGrid` и новый Vue 3.5 `apps/aifina-web`.
2. **СТРОГО ТОЛЬКО чистый GitHub-Flavored Markdown (GFM)** + валидный Mermaid (подписи со спецсимволами строго в двойных кавычках, **0 HTML-тегов**).
3. **АБСОЛЮТНЫЙ ЗАПРЕТ на интерактивную графику:** 0 HTML/JS-виджетов, SVG, Canvas, дашбордов и растровых картинок.
4. **НОЛЬ ВОДЫ с первой строки:** начинать сразу с `## 1. ...`.
5. **Обязательное фиксированное оглавление:**
   - `## 1. SOTA-бенчмарк Data Grids (`100k+`), Vue 3.5 + Nuxt UI v4 и браузерной криптографии (2026)`
   - `## 2. Вердикты по развилкам DF-14, C-03 и OQ-03`
   - `## 3. Полная матрица 12 компонентов `UiSchemaV2` и инженерный дизайн `AxDataGrid` + `FormSession``
   - `## 4. Архитектура Vue 3.5 `apps/aifina-web`, `<aifina-deal-invoices>` и `SigningBridgePort``
   - `## 5. Детерминированные решения 7 граничных сценариев`
   - `## 6. Слепые зоны (P0/P1/P2) и матрица [EXISTING] / [EXTEND] / [NEW/PROPOSED] (Волна 1 vs Волна 2)`
   - `## 7. Реестр первоисточников, допущений и открытых проверок`
