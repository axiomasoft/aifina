# Спецификация V2.08 — Конструктор «Управляемые формы 2.0» (`aifina-studio`), протокол `FormSession`, `AxDataGrid` и каскад `Base Platform ERP SDK`

> **Статус:** Нормативная спецификация AiFina 2.0 (синтез Deep Research `#22` и швов `#27`/`#29`; обязательна для `P1.6`, `P7.3`, `P7.4`, `P7.5`, `P8.1..P8.6`).
> **Иерархия:** Подчиняется [`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md), [`v2/01`](./01-rust-erp-sdk-structure-naming-and-pins.md) и [`v2/03`](./03-studio-managed-forms-and-3level-sdk.md).
> **Запрещённые технологии (жёстко отброшены):** `trina_grid` (мутирует состояние в Dart, ~177–273 МБ RAM), `ag-grid-enterprise` (EULA запрещает встраивание в конструктор Studio), `ag-grid-community` (нет Tree Data/SSRM/clipboard), `cel-interpreter 0.10.0` (устарел), `serde_yaml` / `serde_yml` (депрецированы), `unsafe_code` внутри `crates/aifina-studio`, любая бухгалтерская/налоговая логика внутри `crates/aifina-studio`.

---

## 1. Архитектурная чистота каскада `Base Platform ERP SDK → Product SDKs`

1. **`crates/aifina-studio` (`#![forbid(unsafe_code)]`) принадлежит базовому платформенному слою `Base Platform ERP SDK`** и содержит **`0%` бухгалтерского, налогового или ресторанного кода** (0 зависимостей от `aifina-ledger`, `aifina-tax`, `aifina-assets`).
2. **Встраивание доменной логики строго через SPI-трейты в `aifina-studio`:**
   - `pub trait DomainCalculator: Send + Sync` — вызывается из `FormSession` на синхронном шаге T0 для доменных пересчётов (например, `aifina-docs` + `aifina-tax` регистрируют реализацию пересчёта НДС/итогов строк, а `AiResto` — расчёт ТТК и фудкоста).
   - `pub trait PublishGateValidator: Send + Sync` — вызывается на 7-стадийном гейте публикации Studio; продуктовый пакет `aifina-ledger` регистрирует `GlBalancePublishValidator`, проверяющий баланс счетов и маппинг проводок до публикации формы.
3. **Изоляция `unsafe` FRB:** `crates/aifina-studio` не содержит C-FFI; единственным владельцем `frb_generated.rs` является [`crates/aifina-client-bridge`](./07-wasm-javy-sep1865-bridge-and-flutter-frb.md).

---

## 2. Закрытый каталог `UiSchemaV2`, `CatalogGuard` и бюджет `AXF v1`

Нормативная JSON Schema Draft 2020-12: [`plan/examples/schemas/ui-schema-v2.schema.json`](../../examples/schemas/ui-schema-v2.schema.json).

### 2.1. 12 закрытых компонентов и 31-рёберная симметричная матрица `CatalogGuard`

1. **Закрытый алфавит (ровно 12 компонентов, `additionalProperties: false`):**
   `AfPage`, `AfSection`, `AfTabs`, `AfCard`, `AfForm`, `AfField`, `AfDataGrid`, `AfToolbar`, `AfFilterBar`, `AfReportSkd`, `AfKpi`, `AfWebViewSlot`.
2. **Симметричная матрица вложенности (31 разрешённое ребро `allowedParents`/`allowedChildren`; остальные 113 пар жёстко отклоняются кодами `UNALLOWED_PARENT` / `UNALLOWED_CHILD`):**
   - `AfPage` → `AfToolbar`, `AfFilterBar`, `AfSection`, `AfTabs`, `AfCard`, `AfForm`, `AfDataGrid`, `AfReportSkd`, `AfKpi`, `AfWebViewSlot` (10)
   - `AfSection` → `AfToolbar`, `AfFilterBar`, `AfCard`, `AfForm`, `AfDataGrid`, `AfReportSkd`, `AfKpi`, `AfField`, `AfWebViewSlot` (9)
   - `AfTabs` → `AfSection`, `AfCard`, `AfForm`, `AfDataGrid`, `AfReportSkd`, `AfWebViewSlot` (6)
   - `AfCard` → `AfForm`, `AfField`, `AfKpi`, `AfToolbar` (4)
   - `AfForm` → `AfField`, `AfDataGrid` (2)
   - Листья (`0` детей): `AfField`, `AfDataGrid`, `AfToolbar`, `AfFilterBar`, `AfReportSkd`, `AfKpi`, `AfWebViewSlot`.
3. **Когнитивный бюджет `AXF v1` (проверяется в `CatalogGuard`):**
   - `<= 9` секций (`AfSection`) на страницу;
   - глубина контейнеров (`AfSection` / `AfTabs` / `AfCard`) `<= 2`;
   - `<= 1` кнопка `primary` в `AfToolbar`;
   - **`0` модальных окон поверх модального окна** (`modal-on-modal` запрещён).
4. **Парсинг YAML и формул видимости/валидации в `aifina-studio`:**
   - Десериализация с защитой от alias-bomb DoS: **`serde-saphyr`** (YAML 1.2 с явными лимитами узлов/глубины; `serde_yaml`/`serde_yml` запрещены).
   - Сохранение комментариев при Git-диффах Studio: **`oneyaml = "1.2.0"`**.
   - Движок выражений `visible_if`, `readonly_if`, `required_if`, `computed`: единый с `aifina-tax` **`cel = { version = "=0.16.1", default-features = false }`** (с `VariableResolver` — `21.2 ns` на вызов против `147 ns` в `cel-interpreter 0.10.0` — и `RuntimeOptions::with_max_iterations(1_024)` + 3-слойный Zero-Float гейт).

---

## 3. Реактивный протокол `FormSession`, 2-уровневый пересчёт и сохранение фокуса

### 3.1. Двухуровневый пересчёт (T0 Sync + T1 Async) и DAG-конус грязных полей

1. **T0 Sync In-Memory (`< 1 ms` на правку ячейки):**
   - `FormSession` строит ациклический граф зависимостей полей методом Кана (**Kahn DAG**, циклы отклоняются при публикации `CYCLIC_FORMULA_DEP`).
   - При изменении поля пересчитывается только **dirty cone** (достижимые узлы DAG) + вызывается зарегистрированный `DomainCalculator` с **`O(1)` инкрементальными аккумуляторами** итогов (без `O(N)` пересчёта 500 строк на каждое нажатие клавиши).
   - Выход: `FormDeltaPatch` со списком **RFC 6902** операций (`json-patch = "5.0.0"`), картой `recalculated_money: BTreeMap<String, MoneyDto>`, валидациями `issues`, флагами `is_dirty`/`can_post`, а также эхо-метками `ack_client_op_id: u64` и `cascade_gen: u64`.
2. **T1 Async Tokio Side-Effects (с отменой устаревших каскадов):**
   - Сетевые/БД-проверки (остаток товара на складе, кредитный лимит контрагента, проверка ИНН) запускаются фоновой задачей с `AbortHandle` и монотонным `cascade_gen`.
   - При новом вводе пользователя старый `AbortHandle` немедленно прерывается, а опоздавший патч с `cascade_gen < current_gen` отбрасывается.
3. **Коалесцирование ввода, массовая вставка из Excel и Stateless Failover:**
   - Дебаунс/коалесцирование на клиенте: **`16 ms`** на локальном FRB v2 и **`48–60 ms`** на Cloud WebSocket; **`0 ms`** (немедленная отправка) на `Enter`, `Tab`, `Blur`, `Ctrl+Enter`, `Paste`.
   - Вставка диапазона из Excel/Calc (например, `200 × 6` ячеек) отправляется **одной атомарной командой `PasteTsvRange`** (не `1 200` одиночными правками).
   - При обрыве WebSocket в Cloud/On-Prem `FormSession` восстанавливается на любом узле `aifina-api` без sticky-sessions через подписанный `BLAKE3` + сжатый `zstd` **`state_token`** (TTL `30 min`).

### 3.2. Epoch-Fenced Echo Suppression (нулевая потеря курсора при наборе)

Для исключения «прыгающего курсора» во время быстрого набора цифр при одновременном пересчёте НДС и итогов:
1. Клиент хранит `FocusAnchor`, привязанный к **иммутабельному `PrefixedUlid` строки** (никогда к индексу строки!) + монотонный счётчик `local_op_seq`.
2. Каждая команда правки передаёт `client_op_id = ++local_op_seq`; `FormSession` возвращает `ack_client_op_id` в `FormDeltaPatch`.
3. **Правило подавления эха:** пока `ack_client_op_id < local_op_seq`, патч **не перезаписывает текст** активного поля в фокусе, но **немедленно применяет** все RFC 6902 обновления соседних ячеек (сумма НДС, итог строки) и закреплённого подвала (`pinned_footer_rows`).
4. **Атомарная правка выделения на UI:**
   - **Flutter:** строго `controller.value = TextEditingValue(text: ..., selection: ...)` (прямое присваивание `controller.text = ...` ЗАПРЕЩЕНО, так как сбрасывает курсор в конец).
   - **React 19:** восстановление `selectionStart`/`selectionEnd` в `useLayoutEffect` при совпадении `FocusAnchor`.

---

## 4. Единый `AxDataGrid` для `100k–1M` строк (Flutter Native + React 19)

Оба тонких клиента реализуют идентичный виртуальный контракт `GridSession` / `GridWindowDto` (ключевой курсор keyset-seek, `0` клиентской сортировки и агрегации):

| Параметр | Flutter Native (`apps/aifina-client`) | React 19 Web (`apps/aifina-web`) |
| --- | --- | --- |
| **Зафиксированная библиотека** | **`two_dimensional_scrollables: ^0.5.7`** (`TableView.builder`, `FixedTableSpanExtent`, `pinnedRowCount: 1`, `trailingPinnedRowCount: 1` для `pinned_footer_rows`, `pinnedColumnCount: 1..2`). | **`@tanstack/react-table: ^9.3.1`** + **`@tanstack/react-virtual: ^3.14.31`** (100% MIT, `@tanstack/store` совместим с React 19 Compiler, `cellSelectionFeature` + `cellSpanningFeature`). |
| **Окно данных и кэш памяти** | 3-оконный LRU-кэш по `80` строк поверх `RustOpaque<GridSession>` (~`1.3–1.9 MiB` Dart heap против ~`177–273 MiB` в `trina_grid`). | Виртуальный скроллер с keyset-seek через `aifina-api` и масштабированием CSS-высоты с потолком **`10_000_000 px`** (обходит лимит DOM-высоты браузеров на `300k–1M` строк). |
| **Закреплённые итоги и Tree Data** | `pinned_footer_rows` вычисляются в Rust (`GridWindowDto`) и рисуются в `trailingPinnedRowCount`; сворачивание узлов ОСВ/групп через `toggle_tree_node(node_id)` на стороне Rust. | Идентичный `GridWindowDto` с `pinned_footer_rows` и серверным `toggle_tree_node(node_id)`; `0` `number` для денег (`MoneyDto.minor: string`). |

---

## 5. `OverlaySandbox`, ИИ-соавтор A2UI 1.0 и 7-стадийный `PublishGatekeeper` (`< 100 ms`, `0 ALTER TABLE`)

1. **Изоляция предпросмотра (`OverlaySandbox`):** дизайнер и ИИ-агент тестируют черновик схемы поверх реальной транзакции с GUC `axioma.sandbox = true` (все записи видны только внутри песочной сессии и откатываются без загрязнения рабочей ГК).
2. **Формат вывода ИИ-соавтора:** AI-генератор форм выдаёт либо полный документ **A2UI 1.0 Express** (`UiSchemaV2`), либо минимальный **RFC 6902** JSON Patch, который проходит ту же валидацию, что и правка человека.
3. **7-стадийный `PublishGatekeeper` (SLA `< 100 ms`, `0` даунтайма, `0 ALTER TABLE`):**
   - **Стадия 1:** JSON Schema Draft 2020-12 (`ui-schema-v2.schema.json`, `additionalProperties: false`).
   - **Стадия 2:** `CatalogGuard` (12 компонентов, 31-рёберная матрица, когнитивный бюджет `AXF v1`).
   - **Стадия 3:** Zero-Float CEL-аудит (`cel 0.16.1`) всех выражений `visible_if`/`readonly_if`/`computed` + проверка ацикличности **Kahn DAG**.
   - **Стадия 4:** Проверка привязок полей (`data_bindings`) к `cst_*` / метаданным сущности и типов `MoneyDto`/`PrefixedUlid`.
   - **Стадия 5:** Вызов всех зарегистрированных продуктовых `PublishGateValidator` (например, `GlBalancePublishValidator` из `aifina-ledger`).
   - **Стадия 6:** Проверка прав (`aifina-authz`) и обязательная подпись ревизии (`studio_schema_revision`).
   - **Стадия 7:** Атомарное переключение указателя `studio_schema_head` + lock-free обновление в памяти через **`ArcSwap`** (`rollback < 10 ms` переключением на предыдущий `revision_id`).
