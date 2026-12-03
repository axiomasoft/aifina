---
type: architecture
project: AiFina
tags: [aifina, architecture, serverpod, multi-tenant, on-premise, standalone, plugins, deployment-modes]
created: 2026-06-11
updated: 2026-07-07
---

# Architecture — AiFina

> Управленческий учёт МСБ на [[AxiomaErpSdk]]. Система поддерживает **три режима развёртывания** (Standalone, Local Server, Cloud SaaS — D28/ADR-015, [[00_MASTER_PLAN_V3|00 MASTER]] §5) и единый маркетплейс плагинов. Бизнес-требования — [[BRD (AiFina)]].

> [!warning] Правка R-13 (2026-07-07): D13 «два режима» superseded → D28 «три режима»
> Канон режимов деплоя — [[00_MASTER_PLAN_V3|MASTER PLAN v3]] §5 (`05-Projects/03-Packages/AxiomaErpSdk/plans/erp/00_MASTER_PLAN_V3.md`) + ADR-015 (draft, `05-Projects/03-Packages/AxiomaErpSdk/plans/erp/01_…` §7). §0/§1 ниже исправлены; глубокая переработка §2–§6 под три контура — задача IT-0/ADR-раунда (до генерации кода Этапа 3). При конфликте канон — 00 §5.

## 0. Принципы

1. **Один Dart-код — любой контур.** Разница между режимами — только конфигурация окружения (`DeployProfile`), а не отдельная кодовая база. Логическая модель данных **идентична** во всех трёх режимах (доказательство — `05-Projects/03-Packages/AxiomaErpSdk/plans/erp/01_…` §7.2); отличается только глубина defense-in-depth (RLS/EXCLUDE — PG-надстройки).
2. **~~Server ≠ Client всегда~~ → пересмотрено D28/ADR-015.** В режимах Local Server и Cloud сервер и клиент — отдельные процессы. В режиме **Standalone** — один процесс: Flutter Desktop + embedded ядро + SQLite (файловый аналог 1С; исходная аналогия «у 1С клиент всегда отдельно от агента сервера» была неполной — у 1С есть файловый режим).
3. **Плагин — Server-side пакет.** Клиент получает конфигурацию плагина от сервера; отдельного клиентского бандла нет. В standalone плагины battery-included.
4. **Общий SDK-слой (`axioma_*`) не зависит от режима деплоя** — переиспользуется целиком; контур виден коду только через `ShellCapabilities` (D38), модулям `DeployProfile` невидим.

---

## 1. Режимы развёртывания

| # | Режим | Где запускается | Целевая аудитория |
|:---|:---|:---|:---|
| **A** | **Standalone** (файловый) | Один процесс на ПК клиента: Flutter Desktop + embedded ядро + SQLite | ИП/микро «как 1С файловая», без Docker |
| **B** | **Local Server** (On-Premise) | Локальный сервер/ПК клиента: Shelf/Serverpod + SQLite/PG, 2–50 пользователей | Офис, Enterprise, закрытые контуры |
| **C** | **Cloud SaaS** | РФ-хостинг (Docker, 152-ФЗ), Serverpod multi-tenant | Большинство клиентов МСБ |

Полная матрица режимов (БД, изоляция, плагины, backup, auth, scheduler, лицензия, контент-пакеты) — [[00_MASTER_PLAN_V3|00 MASTER]] §5. Путь миграции «вверх» standalone → local server → cloud: потабельный Drift-ETL, ULID без remap (D29), сверка Σд=Σк.

### Режим C — Cloud SaaS

Облачный multi-tenant контур. Клиент открывает браузер или мобильное приложение, заходит на `app.aifina.ru`.

- Хостинг: Docker, РФ-серверы (152-ФЗ), at-rest AES-256, TLS in-transit.
- Multi-tenancy: row-level изоляция `org_id` + PG RLS.
- Плагины: устанавливаются администратором SaaS через Marketplace API → активируются для организации → доступны клиенту немедленно.

### Режим A — Standalone (файловый)

Один процесс: Flutter Desktop + embedded ядро + SQLite (WAL, локальный диск; instance-lock + детект сетевой ФС). Один пользователь; плагины battery-included; backup `VACUUM INTO`; лицензия RSA offline; контент-пакеты — импорт файлом (air-gap). Детали — [[00_MASTER_PLAN_V3|00 MASTER]] §5, ADR-015/018.

### Режим B — Local Server (On-Premise)

Сервер и клиент поднимаются на оборудовании клиента. Это **не монолитный процесс** — два независимых приложения:

| Компонент | Тип | Запуск |
|:---|:---|:---|
| `aifina_server` | Serverpod-сервер | `docker compose up` или `.exe`/бинарный пакет |
| `aifina_desktop` | Flutter Desktop | Отдельный установщик (`.exe`, `.deb`, `.dmg`) |

> **Почему в multi-user контуре не объединять в один процесс?**
> Встроенный сервер внутри Flutter-приложения не позволяет запустить несколько клиентов (разные сотрудники), обновлять сервер отдельно, изолировать плагины от жизненного цикла UI. Поэтому при >1 пользователя — всегда два процесса.
> **Поправка D28:** это НЕ означает «Server ≠ Client всегда» — для single-user существует режим Standalone (один процесс), как файловый режим у 1С; исходная аналогия «1С = клиент + Агент сервера» была неполной.

Клиент подключается к серверу по `localhost:8080` (или настроенному хосту). С точки зрения кода — тот же HTTP/WebSocket к Serverpod, что и в Cloud; меняется только `baseUrl` в конфиге.

---

## 2. Структура кодовой базы

```
aifina/
├── packages/
│   └── axioma_*          ← Общий SDK (finance, data, events, sync, mcp, ui, …)
│                           Не зависит от режима деплоя.
│
├── aifina_server/        ← Serverpod-сервер (Cloud И On-Premise — ОДИН пакет)
│   ├── lib/
│   │   ├── src/endpoints/
│   │   ├── src/services/
│   │   └── src/plugins/   ← PluginRegistry, загрузка плагинов
│   └── Dockerfile
│
├── aifina_client/        ← Flutter-клиент (web + mobile + desktop — ОДИН пакет)
│   ├── lib/
│   │   ├── src/screens/
│   │   └── src/plugin_shell/  ← Оболочка для рендеринга plugin-фрагментов
│   └── pubspec.yaml
│
└── aifina_plugins/       ← Официальные плагины маркетплейса
    ├── plugin_salary/
    ├── plugin_inventory/
    └── plugin_crm_sync/
```

**Общая кодовая база** — `axioma_*` SDK и сам `aifina_server`/`aifina_client` — используется в обоих режимах. **Различие — только `runtime_config`**: переменные окружения (`.env`) и `deploy_mode: cloud | on_premise`.

---

## 3. Контур исполнения (Cloud)

| Аспект | Решение | Основание |
|:---|:---|:---|
| Backend | Serverpod 3.x: ORM, миграции, auth (JWT/sessions, 2FA), future calls, streaming | [[ADR-003 Dual Backend Serverpod-Shelf]] |
| БД | PostgreSQL (self-hosted Docker) | ADR-003 |
| Tenancy | Row-level по `org_id` в `axioma_data` + PG RLS | ADR-003; [[Database_Schema (AiFina)]] §4 |
| Файлы | S3-совместимое хранилище (OCR-оригиналы ≥5 лет) | BRD F-OCR-3 |
| Хостинг | РФ-серверы (152-ФЗ); uptime 99.5% в 8:00–20:00 МСК | BRD §5 |
| Offline | Не требуется для Cloud-контура | BRD §5 |

### Контур On-Premise

| Аспект | Решение |
|:---|:---|
| БД | PostgreSQL (локальный Docker или системный PG) |
| Файлы | Локальная файловая система или MinIO |
| Auth | Режим `local`: JWT без внешнего identity provider |
| Обновления сервера | `docker compose pull && docker compose up -d` или GUI-installer |
| Лицензия | License key, валидируется offline-подписью (RSA); интернет не обязателен |
| Multi-tenancy | Опционально: одна организация (single-tenant) или несколько (`org_id` схема работает без изменений) |

---

## 4. Клиенты

| Клиент | Режим | Скоуп |
|:---|:---|:---|
| **Flutter Web** | Cloud | Основной: ввод, выписки, отчёты, бюджеты, настройки |
| **Mobile владельца (iOS/Android)** | Cloud | Дашборд, push (прогноз разрыва), AI-чат |
| **Flutter Desktop** | On-Premise | Та же Flutter-база; дополнительно: локальный сервер-статус, installer helper |
| **AI-клиенты (Claude, Cursor)** | Оба | Через MCP-сервер по tier-политике [[ADR-010 AI Write Tiers]] |

---

## 5. Схема — полная

```mermaid
flowchart LR
  subgraph Clients["Клиенты"]
    WEB["Flutter Web"]
    MOB["Mobile (iOS/Android)"]
    DESK["Flutter Desktop\n(On-Premise)"]
    AICL["AI-клиенты\nClaude / Cursor"]
  end

  subgraph Server["Serverpod — aifina_server\n(Cloud: РФ-хостинг | On-Premise: localhost)"]
    SP["Endpoints\nREST + WS"]
    MCP["MCP-сервер\naxioma_mcp"]
    PLUG["PluginRegistry\nзагрузка dart:mirror / FFI"]
    FCST["Прогнозный движок\nfuture calls"]
    PG[("PostgreSQL")]
    S3[("S3 / MinIO\n/ local FS")]
  end

  subgraph Inbound["Входящие потоки"]
    RESTO["AiResto\nPOST /sync/batch"]
    BANKF["Выписки CSV/1C / API банков"]
    CBR["API ЦБ РФ — курсы"]
  end

  subgraph Marketplace["Маркетплейс плагинов"]
    MKTPL["Plugin Repository\n(Cloud: aifina.ru/marketplace)\n(On-Premise: local bundle / offline ZIP)"]
  end

  WEB --> SP
  MOB --> SP
  DESK --> SP
  AICL --> MCP --> SP
  RESTO --> SP
  BANKF --> SP
  SP --> CBR
  SP --> PG
  SP --> S3
  FCST --> PG
  FCST -- "push gap forecast" --> MOB
  MKTPL -- "install plugin" --> PLUG
  PLUG -- "plugin manifest\n→ client config" --> SP
  SP -- "plugin_manifest.json" --> WEB
  SP -- "plugin_manifest.json" --> DESK
```

---

## 6. Маркетплейс плагинов

### Концепция

Плагин в AiFina — это **серверный Dart-пакет**, который:
1. Регистрируется на сервере (`PluginRegistry.register(plugin)`).
2. Добавляет новые Serverpod-эндпоинты и/или обработчики событий (`axioma_events`).
3. Публикует `plugin_manifest.json` — описание UI-фрагментов, маршрутов и прав доступа.

Клиент (Flutter Web / Desktop) **не хранит код плагина**. Он получает `plugin_manifest.json` с сервера и рендерит плагин через оболочку `PluginShell` (remote widgets или Dart-регистрация маршрутов).

### Механизм установки по режимам

#### Cloud SaaS

```
Админ → Marketplace UI
  → POST /marketplace/install {pluginId, version}
  → Server скачивает .dart_bundle с aifina.ru/marketplace
  → PluginRegistry.load() — hot-load через isolate
  → Сервер публикует обновлённый plugin_manifest.json
  → Клиент получает обновление (WebSocket push / polling)
  → Новые маршруты/экраны появляются у пользователей без перезапуска клиента
```

**Важно:** Скачивание бандла и hot-load происходят в изолированном Dart isolate; ошибка плагина не роняет основной сервер.

#### On-Premise

```
Админ:
  Вариант 1 (Online): та же Marketplace UI → сервер сам тянет .dart_bundle
  Вариант 2 (Offline): скачать plugin-{id}-{version}.zip на aifina.ru/marketplace
                       → распаковать в plugins/ директорию сервера
                       → POST /admin/plugins/reload  (или перезапуск сервера)
```

Клиент Desktop при следующем запуске / WebSocket-событии получает обновлённый `plugin_manifest.json` — никаких дополнительных обновлений Flutter-приложения не требуется.

### plugin_manifest.json — структура

```json
{
  "pluginId": "plugin_salary",
  "version": "1.2.0",
  "requiredPermissions": ["salary.read", "salary.write"],
  "routes": [
    { "path": "/salary", "label": "Зарплата", "icon": "people" }
  ],
  "menuItems": [
    { "section": "operations", "label": "Начисления", "route": "/salary/accruals" }
  ],
  "serverEndpoints": [
    "SalaryEndpoint"
  ]
}
```

Клиентская оболочка `PluginShell` читает `routes` и добавляет их в `axioma_router`. UI плагина реализован как **Dart-модуль**, статически или динамически скомпонованный с клиентом (см. стратегию ниже).

### Стратегия клиентского кода плагинов

Проблема: Flutter Web / Desktop компилируется AOT — hot-load серверного кода не транслируется автоматически в клиентский UI.

**Решение для v1 (MVP):** "Battery-included" модель — официальные плагины из маркетплейса уже скомпонованы в сборке клиента; `plugin_manifest.json` только **активирует/деактивирует** их. Новый плагин появляется в клиенте при обновлении версии приложения.

**Решение для v2+ (Pro):** Remote UI через `flutter_remote_widgets` или micro-frontend подход — плагин поставляет JS-бандл (Flutter Web compilation), который вставляется в iframe/WebView. Только для Web-клиента в первой итерации.

| Стратегия | Применимость | Плюсы | Ограничения |
|:---|:---|:---|:---|
| **Battery-included** (v1) | Web + Desktop | Простота, нет рантайм-безопасности | Обновление клиента при новом плагине |
| **Remote Widget** (v2) | Web только | Истинный hot-load, сторонние плагины | Sandbox, ограниченный Flutter API |
| **Offline ZIP** | On-Premise | Нет интернета, контроль ИБ | Ручная установка |

---

## 7. Слои поверх SDK-модулей

| Слой AiFina | SDK-модуль | Использование |
|:---|:---|:---|
| Контекст, DI, lifecycle | `axioma_core` | Регистрация модулей продукта, конфигурация per-tenant, `deploy_mode` |
| Репозитории + tenant-scope | `axioma_data` | Row-level изоляция `org_id`; raw SQL запрещён |
| Финансовое ядро | `axioma_finance` | `Ledger.post()` — единственная точка постинга; сторно `Reversal.of(entry)`; иммутабельность ([[ADR-005 Finance Immutability]]) |
| События | `axioma_events` | `EntryPostedEvent`, `DraftCreatedEvent`, `GapForecastedEvent`, `SyncBatchReceivedEvent`, **`PluginInstalledEvent`** |
| Приём синхронизации | `axioma_sync` | Inbox-сторона контракта: дедупликация `idempotencyKey` |
| AI-слой | `axioma_mcp` | MCP-сервер, tier-политика, абстракция LLM-провайдера |
| Money, пагинация, фильтры | `axioma_utils` | `Money`, `Pagination`, `Filter` |
| UI | `axioma_ui` + `axioma_router` | `CoreResponsiveGrid`, декларативные точки встраивания для плагин-фрагментов |
| **Расширения** | **`axioma_plugins`** | **PluginRegistry, PluginShell, plugin_manifest, isolate-sandbox** |
| — не используются | `axioma_fiscal`, `axioma_receipt` | Фискализация — контур [[AiResto]] |

---

## 8. Входящие потоки данных

| Поток | Транспорт | Семантика |
|:---|:---|:---|
| Точки AiResto | `POST /sync/batch` (device key) | At-least-once, дедуп по `idempotencyKey`; `payment.closed` → доход (draft или auto-post) |
| Банковские выписки | Upload CSV/1C (MVP); API банков (v1.1 ⚠️) | Парсинг → `import_row` → AI-категоризация (Tier 1) → черновики → подтверждение |
| Курсы валют | API ЦБ РФ, ежедневный future call | Курс фиксируется в проводке на дату операции |
| OCR-первичка | Upload → S3/local → OCR-провайдер | Карточка-черновик; постинг — только после подтверждения |

---

## 9. Прогнозный движок (F-FCST)

Фоновый job на **Serverpod future calls** (персистентный, переживает рестарт):

- **Ночной пересчёт** per org: прогноз остатка на 30 дней.
- **Инкрементальный триггер**: постинг операции / подтверждение импорта → перепланирование (debounce).
- **Детект разрыва**: прогнозируемый отрицательный остаток в горизонте порога → `GapForecastedEvent` → push.
- Результат — материализованная таблица; `GET /forecast` читает её.

---

## 10. Безопасность и изоляция

- Row-level security: `org_id` в каждой tenant-таблице; PG RLS — вторая линия.
- AI: дефолт Tier 0; прямой постинг для AI запрещён всегда ([[ADR-010 AI Write Tiers]]).
- Аудит-лог append-only, бессрочно read-only.
- **Плагины**: исполняются в отдельном Dart isolate; нет прямого доступа к БД — только через `axioma_data` API с принудительным `org_id` scope.
- **On-Premise лицензия**: RSA offline-подпись; при истечении → read-only режим (не блокировка).
- Device key точек AiResto: в БД только хэш.

---

## 11. ADR и связанные документы

- [[BRD (AiFina)]] — требования v2
- [[Database_Schema (AiFina)]] · [[API_Endpoints (AiFina)]] · [[MCP_Tools (AiFina)]] · [[Integrations (AiFina)]] · [[Glossary Dev (AiFina)]]
- ADR ядра: [[ADR-003 Dual Backend Serverpod-Shelf]], [[ADR-005 Finance Immutability]], [[ADR-008 Money Type]], [[ADR-009 Versioning Policy]], [[ADR-010 AI Write Tiers]]
- **Связанные ADR** (нумерация исправлена 2026-07-07 — прежние «ADR-011/012/013» коллидировали с принятыми ADR ядра):
  - изоляция плагинов (isolate-sandbox) — амендмент принятого [[ADR-006 Plugin Isolation]], не новый ADR;
  - **ADR-013** Client Plugin Strategy (battery-included → SDUI → shell) — draft, `05-Projects/03-Packages/AxiomaErpSdk/plans/erp/01_…` §11;
  - **ADR-015** Standalone Mode + 3 профиля деплоя (D28) — draft, `05-Projects/03-Packages/AxiomaErpSdk/plans/erp/01_…` §7;
  - **ADR-018** License Model (on-prem + standalone) — todo, реестр [[00_MASTER_PLAN_V3|00 MASTER]] §3.3.
