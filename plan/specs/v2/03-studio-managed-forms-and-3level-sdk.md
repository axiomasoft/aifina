# Spec v2/03 — Конструктор решений «Управляемые формы 2.0» (`crates/aifina-rs/crates/aifina-studio`), 3-уровневый ERP SDK и AI-First AX-гейт

> **Статус:** Нормативная спецификация AiFina 2.0 (синтез `21`, `0_chatgpt` и перекрёстного синтеза `#22`, `#24`, `#27`, согласованная с [`v2/01`](01-rust-erp-sdk-structure-naming-and-pins.md), [`v2/07`](07-wasm-javy-sep1865-bridge-and-flutter-frb.md) и [`v2/08`](08-managed-forms-protocol-and-axdatagrid.md)).
> **Архитектурный принцип (Каскад `Platform ERP SDK → AiFina / AiResto`):** Движок Конструктора **`crates/aifina-rs/crates/aifina-studio`** (`#![forbid(unsafe_code)]`) принадлежит **Базовому Platform ERP SDK (`Уровень 2`, `0%` бухгалтерского и общепитовского кода!)** — он владеет метаданными, правами, `cel =0.16.1`, `cst_record`/`cst_module_link`, `FormSession` и renderer-agnostic схемами **Управляемых форм 2.0** ([`ui-schema-v2.schema.json`](../../examples/schemas/ui-schema-v2.schema.json)), а продуктовые калькуляторы и валидаторы (`DomainCalculator` и `PublishGateValidator` — напр. `GlBalancePublishValidator` в `AiFina` или `TtkRecipePublishValidator` в `AiResto`) подключаются через чистые SPI-трейты. **Два ультра-тонких клиента** (`apps/aifina-client` Native Flutter Desktop+Mobile и `apps/aifina-web` React 19 Web) рендерят один и тот же JSON-контракт без единой строчки бизнес-логики.

---

## 1. Три нерушимых запрета расширяемости (защита от судьбы 1С / Odoo / Frappe)

1. **0 monkey-patching ядра:** запрещено переписывать/перекрывать код, таблицы (`ALTER TABLE` системных таблиц) или процедуры проведения ядра (`&Вместо`, `_inherit` MRO).
2. **0 XPath-патчинга чужих форм:** UI расширяется строго через **именованные семантические слоты** (`doc.<type>.header.right`, `doc.<type>.tabs`, `doc.<type>.footer.summary`, `nav.sidebar.after`, `dashboard.top`).
3. **0 `last writer wins`:** все хуки проведения исполняются детерминированно по `(priority ASC, extension_id ASC)` и возвращают чистую композируемую дельту `PostingDelta` (с проверкой двойной записи на уровне ядра и триггеров БД `fin_entry_seal`).

---

## 2. Уровень 1 — Конструктор «Управляемые формы 2.0» (`crates/aifina-rs/crates/aifina-studio`, ~85–90% экранов ERP)

### 2.1 Единый Rust Builder API & Декларативный YAML (`0_chatgpt` + `21_Архитектура`)
Все типовые экраны модулей (`org`, `parties`, `ledger`, `tax`, `stock`, `assets`, `treasury`, `docs`, `analytics`) и пользовательские сущности Конструктора описываются декларативно в Rust или YAML (`studio/*.aifina.yaml`, хранится в БД/Git с версионированием и откатом):

```rust
// crates/aifina-rs/crates/aifina-studio/src/schema_builder.rs — эталонный Rust Builder API (генерирует UiSchemaV2 JSON)
FormSchema::new("docs.sales_invoice")
    .title("Счёт на оплату")
    .slot("doc.sales_invoice.header.right")
    .field(FieldDef::reference("party_id", "parties.party").label("Контрагент").required())
    .field(FieldDef::business_date("economic_date").label("Дата документа").required())
    .field(FieldDef::money("total_amount", "RUB").label("Итого").read_only())
    .table("lines", TableDef::new("InvoiceLine")
        .column("item_id", ColKind::Reference("stock.item"))
        .column("qty_scaled_11", ColKind::QtyScaled11)
        .column("price_minor", ColKind::Money)
        .column("vat_minor", ColKind::Money)
        .column("total_minor", ColKind::Money))
    .action(ActionDef::secondary("save_draft", "Сохранить"))
    .action(ActionDef::primary("post_doc", "Провести").command("docs.post_sales_invoice"))
    .build()?
```

```yaml
# studio/construction_site.aifina.yaml — Level 1 (0 строк кода, 0 ALTER TABLE ядра!)
schema: aifina.studio/v2
namespace: acme.construction

entity:
  name: site
  id_prefix: cst
  label: "Объект строительства"
  fields:
    code:    { type: string, unique: true, pattern: "^OBJ-[0-9]{4}$" }
    name:    { type: string, required: true }
    manager: { type: ref, target: parties.party, filter: { role: employee } }
    budget:  { type: money, currency: RUB, min_minor: "0" }

extend:
  - target: docs.sales_invoice
    module_link: { table: cst_link_invoice_site, field: site_id, ref: acme.construction.site, required: false }
    slot: doc.sales_invoice.header.right
    ui_nodes:
      - id: card_construction_site
        component: AfCard
        title: "Строительный объект"
        children:
          - id: fld_site_id
            component: AfField
            bind: "/ext/site_id"
            fieldKind: ref
            refEntity: acme.construction.site
            label: "Объект"
          - id: kpi_site_budget_left
            component: AfKpi
            label: "Остаток бюджета"
            metricKey: acme.construction.site_budget_left
```

### 2.2 Zero-DDL хранение расширений (`Module Links` + `cst_record`)

Физические колонки, ограничения и индексы определяет [DDL 04 §1](../ddl/04-studio-ai-seams-and-configurations-tables.md).
- Пользовательские сущности живут в `cst_record (id, org_id, is_sandbox, entity_key, data_json, created_at, updated_at, …)` с Paired `FORCE RLS`, `GIN (data_json jsonb_path_ops)` в PG 19 и частичными индексами `json_extract` в SQLite `STRICT`.
- Расширение системной сущности (`extend[].module_link`) создаёт связь в изолированной link-таблице `cst_module_link (id, org_id, is_sandbox, source_entity, source_id, link_name, target_entity, target_id, ext_json)` — **0 `ALTER TABLE` на таблицах ядра**!
- Автоматическое отражение: добавленное в Studio поле/связь автоматически появляется в `GET /api/v1/openapi.json`, в `DocEvent.ext` для WASM-хуков Уровня 2A и в UI-схеме Управляемых форм 2.0.

### 2.3 Единый JSON-контракт UI-каталога для обоих тонких рендереров (Flutter + React 19)
Каталог `aifina-studio` публикует жёсткий набор компонентов с **двухуровневой проверкой вложенности (`allowedParents` / `allowedChildren`)** — нарушение возвращает `UNALLOWED_PARENT` / `UNALLOWED_CHILD` и на этапе валидации (`aifina check`), и в клиентском рендерере:

| Компонент схемы (`UiSchemaV2` / A2UI 1.0) | Flutter Native (`apps/aifina-client`) | React 19 Web (`apps/aifina-web`) | Обязательные инварианты |
|---|---|---|---|
| `AfPage` (`<= 9` разделов, глубина `<= 2`, `<= 1` `primary` action) | `AfPageScaffold` | `<AfPage />` | Бюджет композиции `AXF v1` (`L07`) |
| `AfForm` / `AfSection` / `AfTabs` / `AfCard` | Нативные виджеты с Impeller-анимациями | Семантический HTML/CSS DOM | Горячие клавиши `Ctrl+Enter` (провести), `Esc` (закрыть) |
| `AfField` (`text`, `money`, `date`, `qty`, `bool`, `enum`, `ref`) | `AfMoneyInput` (строковый `minor`), `AfEntityPicker` | `<AfMoneyInput />` (строковый `minor`), `<AfEntityPicker />` | `0` `double`/`number` для денег; форматирование по ISO 4217 |
| `AfDataGrid` (журналы 100k–1M строк, табличные части, ОСВ) | `two_dimensional_scrollables ^0.5.7` (`TableView.builder`, 3-оконный LRU-кэш 80 строк) поверх `RustOpaque<GridSession>` | `@tanstack/react-table ^9.3.1` + `@tanstack/react-virtual ^3.14.31` (100% MIT, keyset-seek, CSS-высота `<= 10_000_000 px`) | `F2` edit, `F4` picker, `Ins`/`Del` row, Excel `PasteTsvRange`, `pinned_footer_rows`, `0` передачи 100k строк за раз (детали: [`v2/08`](./08-managed-forms-protocol-and-axdatagrid.md)) |
| `AfReportSkd` / `AfKpi` / `AfToolbar` / `AfFilterBar` | Нативный рендерер `SemanticQuery` | React рендерер `SemanticQuery` | Drill-down до первичного документа `doc_01J...` |
| `AfWebViewSlot` (Escape Hatch 5%) | Единый `telosnex_inappwebview ^1.0.5` (`CoreWebView2` / `WKWebView` nonPersistent / WPE WebKit 2.54.3+ или fail-closed при PARSEC / `WebViewAssetLoader`) | Cross-origin Sandbox Proxy + `<iframe sandbox="allow-scripts">` (БЕЗ `allow-same-origin`!) / MF 2.0 для 1st-party `configs/*` | Протокол `af-app-bridge` (MCP Apps SEP-1865 `2026-01-26`, [`af-app-bridge-sep1865.schema.json`](../../examples/schemas/af-app-bridge-sep1865.schema.json)) + возврат фокуса `Tab` (детали: [`v2/07`](./07-wasm-javy-sep1865-bridge-and-flutter-frb.md)) |

---

## 3. Уровень 2 — Изолированный код рядом с ядром (Трек 2A и Трек 2B)

### 3.1 Трек 2A — In-Process WASM-хуки проведения ([`plan/examples/wit/aifina-docs.wit`](../../examples/wit/aifina-docs.wit), WASI 0.2 sync)
- **Языки разработки хуков:** Rust (`wasm32-wasip2`, Tier-1, 1.6 КБ – 1.2 МБ) и TypeScript/JS через **Javy v9.1.0 dynamic linking** поверх `aifina-js-runtime.wasm` (`BigInt`-only `Money`, размер плагина `1–16 КБ`). **Запрещены** `rquickjs` на хосте, `componentize-js` (~8 МБ) и `componentize-py` (~10–22 МБ)!
- **Обязательная конфигурация `aifina-wasm-host` (`Wasmtime =51.0.1` + `wasmtime-wasi =51.0.1` `p2` ONLY, детали в [`v2/07`](./07-wasm-javy-sep1865-bridge-and-flutter-frb.md)):**
  - TOCTOU-безопасная AOT `.cwasm` (проверка `precompile_compatibility_hash` + SHA-256 + Ed25519 в RAM / `memfd_create` с `F_ADD_SEALS`) + `PoolingAllocationConfig` + 7-интерфейсный WASI linker (0 ФС/сети/HTTP).
  - Детерминизм: `cranelift_nan_canonicalization(true)`, `wasm_relaxed_simd(false)`, `wasm_memory64(false)`, `memory_init_cow(false)` в `aifina replay`.
  - Тройной лимит на каждый `Store`: `INIT_FUEL = 1_000_000` → сброс `set_fuel(10_000_000)` перед WIT-вызовом, `max_memory_bytes <= 16_777_216` (`16 MiB`, `1` линейная память; `64 MiB` в `BatchEngine`), `1 ms` epoch ticker с дедлайном `15` тиков + `SAVEPOINT` БД.

```wit
package aifina:docs@1.0.0;

interface posting {
    record money { minor: s64, currency: string }
    record entry-line {
        side: string,              // "DEBIT" | "CREDIT"
        account-code: string,
        amount: money,
        dims: list<tuple<string, string>>,
    }
    record doc-event {
        doc-id: string,            // "doc_01J..."
        doc-type: string,
        org-id: string,            // "org_01J..."
        party-id: option<string>,  // "pty_01J..."
        economic-date: string,     // "YYYY-MM-DD"
        total-amount: money,
        tags: list<tuple<string, string>>,
        ext-json: string,          // Канонический JCS полей Studio / Module Links
        org-settings-jcs: string,  // Батч нужных настроек организации (0 N+1!)
    }
    record posting-error {
        code: string,              // "aifina.ext.<reason>"
        detail: string,
        hint: string,              // Точная инструкция исправления для пользователя и ИИ
    }
    record posting-delta {
        entries: list<entry-line>,
        warnings: list<string>,
    }
}

world doc-posting-hook {
    use posting.{doc-event, posting-delta, posting-error};
    export before-post: func(ev: doc-event) -> result<_, posting-error>;
    export on-post: func(ev: doc-event) -> result<posting-delta, posting-error>;
}
```

### 3.2 Трек 2B — Out-of-Process Apps (Python, Go, C#, Java, TS, PHP)
- **REST API контракт (`aifina-api`):** OpenAPI 3.1.0, версионирование заголовком `AiFina-Version: 2026-10-01`, раскрытие связей `expand[]=party&expand[]=lines.item` (до 4 уровней глубины), строго курсорная пагинация, обязательный `Idempotency-Key` (окно хранения **30 дней** в `cmd_receipt`).
- **Исходящие события:** **Standard Webhooks** (`webhook-id`, `webhook-timestamp`, `webhook-signature` с бесшовной ротацией секретов) публикуются асинхронно из таблицы **Transactional Outbox** (запись в одной транзакции с документом).
- **Синхронные вебхуки (`pre_enrich`):** допускаются **СТРОГО ДО открытия DB-транзакции проведения** и защищены per-app **Circuit Breaker** (состояния `Closed` / `Open` / `Half-Open`, порог размыкания **35% ошибок** при минимуме **100 событий за 5 мин**, `cooldown = 2 мин`, таймаут ответа `<= 3 с`; для асинхронных вебхуков таймаут `20 с`).

### 3.3 Трек 2 UI — Изолированный WebView / iframe (SEP-1865 `2026-01-26`, 5% экранов)
- **Desktop/Mobile Flutter (`apps/aifina-client`):** единый плагин **`telosnex_inappwebview ^1.0.5`** (`CoreWebView2` на Windows без смешивания `TrySuspendAsync` и ручного `MemoryUsageTargetLevel.Low`; `WKWebView` nonPersistent + iOS 26 `touchBlockingOnly` на macOS/iOS; бандлированный WPE WebKit 2.54.3+ поверх `bwrap` на Linux либо fail-closed отключение при блокировке `bwrap` PARSEC; `WebViewAssetLoader` на Android). Полная спецификация `af-app-bridge` и 4-барьерного Kill-Switch (`< 5 ms`): [`v2/07 §2`](./07-wasm-javy-sep1865-bridge-and-flutter-frb.md).
- **Web React (`apps/aifina-web`):** все 3rd-party виджеты `RegHub` строго через cross-origin Sandbox Proxy + **`<iframe sandbox="allow-scripts">`** (0 `allow-same-origin`, 0 `Access-Control-Allow-Origin: null`); `Module Federation 2.0` разрешён **только** для first-party `configs/*`.

---

## 4. Уровень 3 — Чистый Headless OEM SDK

1. **Native Rust Local API:** корпоративный заказчик подключает `aifina-core`, `aifina-org`, `aifina-parties`, `aifina-ledger`, `aifina-tax`, `aifina-stock` и `packs/ru` напрямую в свой Rust-бинарник с общим `UnitOfWork` (0 HTTP-оверхеда; баланс и иммутабельность страхуются и в Rust `JournalBuilder::build()`, и триггером `fin_entry_seal` в БД).
2. **Полиглотные нативные биндинги (`crates/aifina-oem-uniffi`):** **Mozilla `uniffi = "=0.31.0"`** строго **БЕЗ фичи `uniffi/tokio`** (во избежание однопоточного deadlock `async-compat`): собственный multi-thread `tokio::runtime::Runtime` в `EngineHandle`, синхронный `#[uniffi::constructor]`, 30-секундный TTL watchdog и `Drop`-откат на `UnitOfWorkHandle`. Синхронизированные генераторы на 6 языков: Python/Swift/Kotlin `0.31.0`, Go `v0.7.1+v0.31.0`, C# `v0.11.1+v0.31.0`, Node.js `@ubjs/node >= 0.31.0-5`.
3. **HTTP SDK генератор (0 AGPL / `Speakeasy` запрещён!):**
   - В OpenAPI 3.1 `MoneyDto.minor` объявляется строго как `type: "string"`, `pattern: "^(?:0|-?[1-9][0-9]{0,18})$"`, **БЕЗ атрибута `format`** (Kiota преобразует `format: "decimal"` в `float64` и предупреждает на `string+int64`!), с расширением `x-aifina-semantic-type: "int64_minor_units"`.
   - **C#, Go, Java, Python:** **Microsoft `Kiota >= 1.36.1`** (MIT, закрывает `CVE-2026-105796` и `CVE-2026-59863/59866/59867`; фиксированный порядок middleware `[AiFinaVersionHandler, IdempotencyKeyHandler, RetryHandler, RedirectHandler]`; запрет `x-ms-primary-error-message`).
   - **TypeScript:** **`openapi-generator = 7.28.0`** (Apache-2.0, генератор `typescript-fetch`).
   - **Обязательная CI-канарейка OEM:** во всех 5 сгенерированных SDK проверяется, что `"9007199254740993"` (`2^53 + 1`) остаётся точной строкой без потери бита.

---

## 5. AI-First AX-гейт (12 обязательных требований релизного качества)

1. **`llms.txt` (`<= 50 000` симв.) + `llms-full.txt` + `.md` суффиксы + `/.well-known/api-catalog` (RFC 9727).**
2. **Пакеты навыков `SKILL.md`** (decision tables «когда использовать / когда НЕ использовать», рецепты миграции).
3. **Автогенерация `AGENTS.md` + `CLAUDE.md` (`@AGENTS.md`)** командой `aifina init`.
4. **Локальный `aifina-dev-mcp` (`aifina mcp dev`, stdio без авторизации, схема: [`aifina-dev-mcp-tools.v1.schema.json`](../../examples/schemas/aifina-dev-mcp-tools.v1.schema.json)) — ровно 12 компактных тулов (`additionalProperties: false`):**
   - `aifina_search_docs`, `aifina_get_schema`, `aifina_inspect_sdk`, `aifina_plan_extension`, `aifina_validate_studio_yaml`, `aifina_validate_ui_schema`, `aifina_validate_wit`, `aifina_check_double_entry`, `aifina_run_tests`, `aifina_replay_hook`, `aifina_explain_error`, `aifina_generate_fixture`.
5. **Боевой Stateless MCP `2026-07-28` (`POST /mcp/v1` на `rmcp = "=3.12.1"`, 0 `chrono`, 0 `rmcp/auth`):**
   - `405` на GET/DELETE, `403` на недоверенный `Origin`, **Progressive Discovery (`<= 12` мета-тулов** вместо 128+, экономия `~89.6%` токенов контекста без сброса LLM prefix cache).
6. **XPIA-безопасность и 2-TX `Prepare → Edit → Approve → Commit`:**
   - `SpotlightingEncoder` + HMAC `x-provenance` на недоверенном вводе (OCR/письма/файлы) + **`FrozenPlanBounds`** (`plan_sha256` поверх RFC 8785 JCS).
   - 2-TX фиксация: `SELECT ... FOR UPDATE` с проверкой ревизии (при конфликте → `409 Conflict` с `changed_fields` + `hint`). `HumanActorProof` обязателен при `op_requires_human_approval || derived_from_untrusted || total_minor > auto_approve_limit_minor`, со строгим неравенством **`proof.human_actor_id != actor.actor_id`**.
   - `tenant_id`, `org_id`, `actor_id` никогда не принимаются от LLM-агента (`Boundary-Free Payload Law`).
7. **Poka-Yoke схемы:** во всех JSON Schema `additionalProperties: false`, строгие `enum`, `minimum`/`maximum`/`pattern`, семантические суффиксы имён (`*_id`, `*_minor`, `*_date`).
8. **Единый RFC 9457 (`application/problem+json`) везде** (HTTP, `aifina check --json`, WASM-хост, рендерер Studio) с каноническим `type: "urn:aifina:problem:<domain>:<reason>"`, `code: "aifina.<domain>.<reason>"`, `status`, `title`, `detail`, `instance`, `category`, `retryable`, `retryAfter`, `ownerActionRequired` и **`hint`**.
9. **Двухуровневая защита каталогов UI-схем (`CatalogGuard` 12 компонентов / 31 ребро, [`v2/08`](./08-managed-forms-protocol-and-axdatagrid.md)).**
10. **Единый Rust CLI `crates/aifina-cli` (`aifina`):**
   - `aifina init`, `aifina add page`, `aifina add hook`, `aifina dev` (`< 1 s` локальный SQLite + live-reload), `aifina check --json` (SLA `<= 2 s`: WIT + UI Schema + OpenAPI + scopes + размер бандла), `aifina test` (реальный `.wasm` + 0-баланс + `instructionCount`, `memoryUsageKiB`, `moduleSizeKiB`), `aifina replay <doc_id>`, `aifina inspect sdk`, `aifina pack`, `aifina publish`, `aifina upgrade <from> <to> --explain`, `aifina mcp dev`.
11. **Эталонный бенчмарк `AiFina AgentBench` (24 конкретные задачи + адаптивный гейт `K=3 -> K=5`):**
   - 24 гермет. задачи: `AB-L1-01..08` (Studio YAML, `cst_*`, слоты, CEL, `CatalogGuard`), `AB-L2-01..08` (WASM-хуки `aifina:docs@1.0`, Javy `BigInt`, Webhooks, SEP-1865), `AB-L3-01..08` (Headless OEM `UniFFI`/`Kiota`, СКД 2.0, `AmendmentProposal`, 1С-миграция).
   - 6-стадийный детерминированный грейдер + адаптивный CI-гейт **`K=3 -> K=5`**: `FPR < 80%` или `0/3` канарейки → немедленный fail; `>= 89%` → pass; серая зона `[80%, 89%)` расширяется до `K=5` с порогом `85%` (вероятность ложной блокировки `0.1%`).
