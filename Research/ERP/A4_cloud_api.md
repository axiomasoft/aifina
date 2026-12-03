---
title: "A4 — Серверная архитектура и публичное API для модулей и интеграций"
project: AxiomaErpSdk
type: research
phase: 2
date: 2026-07-07
status: done
tags: [axioma, serverpod, shelf, public-api, webhooks, modules, marketplace, multi-tenant, wasm, dart_eval]
related: [R6_flutter_extensibility, V2_tech_verification]
created: 2026-12-02
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/erp/research/A4_cloud_api.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Current/erp/research/A4_cloud_api.md"
archive_git_blob: 84498a527b2ea9bc239ec59d9c157d859a5df1e7
---

# A4 — Серверная архитектура и публичное API для модулей и интеграций

> Фаза 2 дизайн-программы Axioma. Тема: как ядро (Serverpod 3 в облаке AiFina, Shelf в локальном AiResto) обслуживает сторонние модули и интеграции: модульные endpoints, публичное REST API v1, webhooks, серверные расширения, мультитенантность и биллинг модулей.
> Все внешние факты проверены через perplexity-web 2026-07-07; источники внизу. Опирается на R6 (§4 Serverpod/Shelf) и V2 (Serverpod линия 3.4; оценка замедления dart_eval уточнена: 10–50x, см. §4 [corrected V4]) — не дублирует их.

## TL;DR

1. **Serverpod modules — рабочий механизм для «серверной половины» first-party модулей**: полноценные full-stack пакеты (endpoints + модели + таблицы + генерируемый клиент), namespace `client.modules.<nickname>.*`, префикс таблиц именем модуля. Но это **compile-time** механизм: модуль попадает в сборку сервера при `serverpod generate`, «горячей» установки нет — что идеально совпадает с нашей battery-included моделью v1 [1].
2. **«Drift владеет схемой» на Serverpod осуществимо и официально поддержано**: миграции применяются только с флагом `--apply-migrations`, per-table `managedMigration: false` выключает Serverpod-миграции для наших таблиц. Нюанс: у Serverpod есть **обязательные внутренние таблицы** (sessions/auth, future calls, cloud storage, health) — их SQL надо либо применить один раз его же мигратором, либо влить `definition.sql` в наш инструмент. Рекомендация: выделенная схема PG `serverpod_internal` под его таблицы, всё прикладное — Drift [4].
3. **Публичное REST API ≠ typed RPC**: у Serverpod два раздельных HTTP-контура — endpoint-сервер (RPC, порт 8080) и Relic web server (кастомные Route). Официальный путь для REST/webhooks — Relic-роуты `/api/v1/...`. Пакеты `serverpod_openapi` (0.0.3) и `serverpod_swagger` (позиционирован под 2.8) — фасады над RPC, **не** основа публичного контракта [5][6].
4. **Auth**: JWT + scopes встроены (serverpod_auth_core: token managers, `requiredScopes`, `issueToken`, extra claims). Готового OAuth2 client-credentials-сервера **нет** — machine-auth (API keys / CC-flow) строим сами поверх token manager. Это ~2–4 недели работы, не блокер [2].
5. **Webhooks делать по спеке Standard Webhooks 1.0** (Svix-инициатива): заголовки `webhook-id/-timestamp/-signature`, HMAC-SHA256 `msg_id.timestamp.payload`, ротация ключей списком подписей. В 2025–26 её приняли OpenAI, Anthropic, Google, Kong, Supabase — это де-факто стандарт, есть готовые верификационные библиотеки [9].
6. **Серверные расширения third-party модулей**: победитель для v1 — **(a) компиляция в сборку сервера** (RegHub CI, per-plan/per-tenant образы) + **(c) внешний сервис разработчика через public API + webhooks** (Shopify-модель) для тех, кому нужна своя инфраструктура. **(d) dart_eval** — только для узкого класса «формулы/правила» (есть permission-система, но не 1.0, нет isolates). **WASM (b/d)** — R&D: `wasm_run` полузаморожен (0.1.0+2, ~17 мес), официальных wasmtime-биндингов для Dart нет, dart2wasm не исполняется в wasmtime [11][12].
7. **Future calls** — durable (в БД), exactly-once across instances, но **без auto-retry** и **отключены в serverless**. Годятся как каркас webhook-доставки, но retry/backoff/DLQ пишем сами [3].
8. **Мультитенантность у Serverpod отсутствует как фича** (одна БД на сервер, official discussion: «поднимайте инстансы per-tenant»). Наша RLS-модель на PG — своя, Serverpod ей не мешает, но и не помогает. Entitlement-модель модулей (включение per-org, конфиг, usage-биллинг) — полностью наша, в Drift-схеме [7][8].

---

## 1. Serverpod 3: модульность, auth, streams, миграции, деплой

### 1.1 Механизм modules — что это на самом деле

Serverpod module = «Dart-пакет, но full-stack» [1]:

| Аспект | Как устроено |
|:---|:---|
| Создание | `serverpod create --template module <name>` → скаффолд из `_server` и `_client` пакетов (+ опц. Flutter-пакет) |
| Endpoints | Модуль несёт свои endpoint-классы; в клиенте доступны под namespace `client.modules.<nickname>.<endpoint>.<method>()` — коллизий с host-приложением нет |
| Модели | YAML-модели модуля; кросс-модульные ссылки `module:<name-or-nickname>:<ClassName>` |
| Таблицы | Модуль может нести таблицы; конвенция — **префикс именем модуля** |
| Nickname | В `config/generator.yaml` host-проекта: `modules: serverpod_auth_idp: nickname: auth` |
| Подключение | Добавить `_server`-пакет в сервер, `_client` — в клиент, `serverpod generate`, применить миграции модуля |
| Канонический пример | `serverpod_auth_core` / `serverpod_auth_idp` — сами построены как модули |

**Ключевые следствия для Axioma:**

- Это **ровно наша модель battery-included**: модуль third-party разработчика = Dart-пакет, RegHub собирает сервер с нужным набором модулей, активация — манифестом. Serverpod даёт готовые namespace-изоляцию endpoints и генерацию клиента per-module.
- **Ограничение**: механизм compile-time; установка модуля клиентом = пересборка/redeploy серверного образа (см. §4.1). Динамической загрузки нет — согласуется с AOT-выводами R6.
- Документация покрывает базовый сценарий; **гайда для сторонних авторов модулей нет** (packaging, layout, versioning, эволюция) — нашу спецификацию модуля для RegHub придётся писать самим и она станет частью DX-продукта [1].
- Модули не рассчитаны на глубокое subclass-расширение downstream-приложением — «открывать» ядро надо через наши интерфейсы (AxiomaContext), а не через наследование Serverpod-модулей [1].

### 1.2 Auth: JWT, scopes, machine-клиенты

Архитектура auth в 3.x двухслойная [2]:

- **serverpod_auth_core** — примитивы: auth-user, token managers (JWT: короткоживущие access + refresh с ротацией, `JwtConfig`), sessions, `AuthServices.instance.tokenManager.issueToken(...)`.
- **serverpod_auth_idp** — identity-провайдеры (email, Google, Apple, passkeys, кастомный OAuth2 authorization-code+PKCE **для входа пользователей**).

Готово из коробки:
- **Scopes на endpoint**: `requiredScopes` override, свои подклассы `Scope` — произвольные строки. Модель scope для нас: `tenant:{orgId}:orders.write`, `module:{moduleId}:config.read`.
- **Extra claims** в JWT (`extraClaimsProvider`) — кладём `tenant_id`, `client_id`, `subject_type: service`.

**Чего нет**: OAuth2 authorization server с client_credentials для сторонних серверов. Официальный путь — собрать самим [2]:

1. Таблица `integration_client` (id, tenantId, hashedSecret, allowedScopes, status, rotatedAt) — в **нашей** Drift-схеме.
2. Endpoint `integrations.issueToken(clientId, clientSecret)` → валидация → `issueToken(..., method: 'client_credentials', scopes: {...})`.
3. Downstream-endpoints защищены `requiredScopes`.
4. API key = та же таблица; либо ключ проверяется на каждый запрос, либо (чище) обменивается на короткоживущий JWT — вся авторизация остаётся унифицированной вокруг JWT+scopes.

### 1.3 Streams / WebSockets и future calls

**Method streams** [3]: одно мультиплексируемое WebSocket-соединение на клиента; streaming-endpoint — обычный типизированный endpoint со stream-параметрами (uni/bidirectional); `StreamingConnectionHandler` — авто-reconnect с обновлением auth key; `MessageCentral` — внутрикластерный fan-out (через Redis при >1 ноды).

Ограничения:
- **~64k соединений на ноду** (порт-лимит per-IP); официальная рекомендация при большем масштабе — HTTPS req/resp + push-уведомления (FCM) вместо WebSockets. Для AiFina (МСБ, десятки тысяч org максимум, не мессенджер) — не блокер.
- Idle-таймаут `streamingConnectionTimeout` — нужен keep-alive.
- Backpressure/throttling — на нас.

**Future calls** [3]: персистентный планировщик в БД (переживает рестарты), `callWithDelay`/`callAtTime`, отмена по string-идентификатору, гарантия **at-most-once across instances**. Критические минусы:
- **Нет auto-retry / backoff / DLQ** — «execution failures are not handled automatically», надзорный слой пишем сами;
- **Отключены в serverless-режиме** (нужен внешний cron с maintenance-ролью раз в минуту);
- Throughput ограничен БД; это «лёгкий планировщик», не Sidekiq.

→ Для webhook-доставки (§3) future calls годятся как таймер повторов, но state machine доставки (attempts, backoff, DLQ) — наша таблица.

### 1.4 Миграции: Drift владеет схемой — подтверждено, с нюансом

Проверка гипотезы `enableMigrations: false` [4]:

| Факт | Статус |
|:---|:---|
| Миграции применяются **только** при старте с `--apply-migrations` (или maintenance-роль с флагом); без флага Serverpod схему не трогает | ✅ подтверждено docs 3.3 |
| Per-table opt-out: `managedMigration: false` в YAML-модели → генерируемые миграции не содержат SQL для этой таблицы, ORM продолжает с ней работать | ✅ официальный паттерн «schema owned by another tool» |
| Serverpod **не работает без PG с корректными внутренними таблицами** (кроме mini): sessions/auth, future calls, cloud storage metadata, health/insights, реестр применённых миграций | ⚠️ нюанс |
| Одна БД на сервер; multi-database ORM нет (обходы: FDW, второй драйвер вручную) | ✅ discussion 3296 |

**Рабочая схема для AiFina cloud** (закрепить в ADR «один владелец схемы»):

1. PG-схема `serverpod_internal` (или отдельная логическая БД) — внутренние таблицы Serverpod; их SQL применяется его мигратором **отдельным maintenance-job в CI/CD** (`--role maintenance --apply-migrations`), не app-контейнерами. Либо стратегия «никогда не запускать его миграции»: влить `definition.sql`/`migration.sql` в наш инструмент — рабоче, но мы берём на себя lock-step с апгрейдами Serverpod. Первый вариант дешевле.
2. Все прикладные таблицы: Drift-миграции Axioma; там, где нужен Serverpod ORM поверх наших таблиц — модели с `managedMigration: false`. Практично: Serverpod ORM для его внутренних нужд, весь домен — через наш data-слой (AxiomaContext → Drift), т.е. ORM-дуализм минимизирован.
3. Порядок деплоя: наши Drift-миграции → maintenance-job Serverpod → rollout app-подов [4].

История багов миграций (FK до создания таблиц, параллельный запуск с нескольких нод — исправлены в 3.x) подтверждает: миграционный движок «дозрел, но фреймворк-специфичен» — ещё один аргумент не отдавать ему домен [10].

### 1.5 Docker-деплой (2026 baseline)

Из docs + практики [4]:
- Multi-stage: `serverpod generate` в CI → AOT-бинарь; порты 8080 (API), 8081 (Insights), 8082 (web) — наружу только 8080 через reverse-proxy/LB, 8081/8082 — VPN/admin.
- `passwords.yaml` — только secret volume/env, не в образ; `runmode`, `serverid`, `role` — env.
- Роли: `monolith` (обычные ноды) / `maintenance` (миграции + future calls, отдельный deployment) / `serverless`.
- Health probe — `/` на 8080.

### 1.6 Известные ограничения/жалобы (2026)

Из production-опыта и обсуждений [10]:
- **Lock-in в конвенции**: codegen + model-first workflow «целиком»; частичная интеграция в существующую инфраструктуру трудна (нам ок — мы и так строим Dart end-to-end, а схему забрали себе).
- **Breaking changes между линиями**: 2.x→3.0 — auth и HTTP-слой; `session.authenticated` стал sync; userId int→String; удаление SerializableEntity/legacy streaming. Апгрейды планировать как фреймворк-миграции, пиннить версию.
- **Relic молод**: в составе Serverpod работает (роутинг, middleware, static), но сам по себе близок к 1.0, API двигался в 2024–25 → наши Relic-роуты прятать за своим тонким слоем.
- **Multi-tenancy — DIY** (см. §5). Официально: «one database per server», рекомендация из discussion — инстансы per-tenant; наша модель pooled PG+RLS реализуется своим data-слоем, Serverpod не мешает [7].
- Docs отстают от релизов; scaling best practices не кодифицированы.
- **grpc-dart** (для варианта b, §4): жив и сопровождаем — 4.2.0 (август 2025), server interceptors добавлены; это низкоуровневый транспорт без «батареек» [10].

---

## 2. Публичное REST/OpenAPI поверх Serverpod

### 2.1 Два HTTP-контура — архитектурный факт

RPC-endpoints и Relic web server — **разные поверхности на разных портах/URL**; кастомный путь на endpoint-сервере задать нельзя (позиция мейнтейнеров, discussion 3111) [5]. Официальный путь для REST/webhooks — web server: `pod.webServer.addRoute(...)`, роутинг поддерживает `/api/v1/users/:id`, wildcard, группировку модулей через `injectIn()`, порядок регистрации = порядок матчинга [5].

Состояние OpenAPI-тулинга [6]:

| Пакет | Статус 2026 | Суть |
|:---|:---|:---|
| `serverpod_openapi` | 0.0.3, ранняя стадия | Монтирует RouteOpenApi, REST-фасад над RPC: инферит verb из имени метода, но **прозрачно конвертит всё обратно в POST-RPC** — документационный адаптер, не контракт |
| `serverpod_swagger` | заявлена совместимость ~2.8.0+ | OpenAPI 3.0 + Swagger UI над endpoints; не Serverpod-3-first |

Вывод: **не строить публичный контракт на этих пакетах**. Честная архитектура — два параллельных API из одного сервисного слоя.

### 2.2 Рекомендованная топология public API v1

```
                 ┌────────────────────────────────────────────┐
Flutter-клиенты ─► Serverpod endpoints (typed RPC, generated) │
                 │                 │                          │
                 │        Domain services (ядро,              │
                 │        AxiomaContext, Drift)               │
                 │                 │                          │
3rd-party ──────► Relic routes /api/v1/** (REST, OpenAPI 3.1) │
integrations     └────────────────────────────────────────────┘
```

- **Один сервисный слой** — RPC-endpoints и REST-роуты тонкие, оба зовут те же domain services (иначе контракты разъедутся) [5].
- **OpenAPI 3.1 spec — source of truth** публичного API: ручное/полуавтоматическое авторство (свой генератор из аннотаций роутов), из спеки — docs, SDK, contract-тесты [6].
- **Версионирование path-based** `/api/v1`; v1 стабилен, изменения только аддитивные; `v2` — только на реальный слом; экспериментальное — через заголовки (`X-Api-Preview`); deprecation — в спеке + `X-Deprecation-Notice`, окно 6–12 мес [6].
- **Ошибки**: RFC 9457 problem details + trace id; тенант-контекст **явный** (в claims токена), без скрытого «current tenant» для third-party.
- **Идемпотентность мутаций**: заголовок `Idempotency-Key` (Stripe-паттерн) — обязателен для интеграций, пишущих финансовые документы.
- **Shelf-паритет (AiResto local server)**: те же `/api/v1`-роуты на `shelf_router` поверх того же сервисного слоя — контракт один, транспорта два. Это дёшево именно потому, что handlers не привязаны к Relic.

### 2.3 Auth и gateway-паттерны для v1

Консенсус 2026 для малого B2B SaaS [6]:

| Вопрос | Рекомендация v1 | Эволюция |
|:---|:---|:---|
| Credentials интеграций | **API keys** per-integration per-tenant: hashed, scoped, ротация, audit; обмен ключа на короткоживущий JWT (§1.2) | OAuth2 client credentials (свой мини-issuer поверх token manager) — «v1.1 enterprise», когда появятся серьёзные маркетплейс-интеграции |
| Rate limiting | **Token bucket per key + per tenant**, in-app middleware, Redis-счётчики (cloud); лимиты по планам из БД; строже — на дорогих роутах (отчёты, поиск); usage и лимиты видны в ответах/дашборде (без «mystery 429») | — |
| API gateway | **Не нужен**: один основной бэкенд, политики связаны с доменом (tenant isolation). Cloud edge (TLS, DDoS) — у провайдера | Выделенный gateway (Kong/Traefik/cloud) — только при нескольких независимо деплоимых публичных сервисах или сетевых комплаенс-требованиях |
| Scopes | `tenant:{orgId}:{resource}.{action}` — маппится 1:1 на `requiredScopes` | добавить `module:{id}:*` для publisher-доступа (§5) |

---

## 3. Webhooks для сторонних сервисов

### 3.1 Стандарт: Standard Webhooks 1.0 — принять как есть

Спека standardwebhooks.com (Svix-инициатива, TSC: Zapier, Twilio, Kong, Supabase, ngrok, Mux и др.): v1.0.0 — конец 2025, 1.0.1/1.0.2 — начало 2026, активно сопровождается. **Приняли OpenAI, Anthropic, Google Gemini, Kong, Supabase, Vanta, Etsy** — фактический отраслевой стандарт [9]. Реализация:

| Элемент | Спека |
|:---|:---|
| `webhook-id` | Уникален per событие, **стабилен между retry** → ключ идемпотентности получателя |
| `webhook-timestamp` | Unix-секунды момента **попытки**; получатель отвергает вне окна допуска (replay-защита) |
| `webhook-signature` | Список версионированных подписей через пробел: `v1,<base64 HMAC-SHA256>` (+ опц. `v1a` ed25519). Подписывается строка `msg_id.timestamp.payload` — ротация ключей без даунтайма (две подписи в переходный период) |
| Секреты | `whsec_` 24–64 байта; сравнение constant-time; подписанное представление == wire payload байт-в-байт (никакой ре-сериализации) |
| Envelope (рекомендация) | `{type: "invoice.paid", timestamp: ISO8601, data: {...}}`; типы dot-delimited иерархические |
| Thin vs full payload | Для мультитенантной финансовой системы — **thin** (id + минимум) + доступ к деталям через API: меньше утечек, проще права |

### 3.2 Уроки Stripe/Shopify (провайдер-сторона, мы = провайдер)

- **Stripe**: `Stripe-Signature: t=...,v1=...` — HMAC-SHA256 над `timestamp.raw_body`, допуск ~5 минут, несколько активных секретов при ротации [9].
- **Shopify**: `X-Shopify-Hmac-Sha256: base64(hmac(raw_body))` без timestamp — replay-защита переложена на идемпотентность получателя [9]. Standard Webhooks объединяет лучшее из обоих.
- **Retry-политика провайдера**: at-least-once, экспоненциальный backoff с jitter, ограниченное окно (у крупных платформ ~24–72 ч / N попыток), не-2xx = fail, **порядок не гарантируется** → получатели сверяются по версии ресурса, не по порядку событий [9].
- **Наша механика доставки**: таблица `webhook_endpoint` (url, secret, event-фильтры, status), `webhook_delivery` (event_id, attempt, next_retry_at, status) — attempts через future calls как таймер + свой backoff/cap/DLQ (§1.3); авто-disable endpoint'а после длительной серии фейлов + уведомление разработчику (Shopify-паттерн); admin/CLI-replay из DLQ.
- **Event catalog**: реестр событий = часть OpenAPI/AsyncAPI-документации; версионирование типов (`invoice.paid.v2` при сломе), каталог генерится из того же реестра, что и event-типы MCP/шины ядра (axioma_events) — один источник.

### 3.3 Webhooks в трёх режимах деплоя

| Режим | Исходящие webhooks | Входящие callbacks |
|:---|:---|:---|
| Cloud | ✅ полноценно | ✅ `/api/v1/webhooks/...` |
| Local server (AiResto) | ⚠️ только при наличии интернета; очередь доставки обязана переживать оффлайн (та же `webhook_delivery`) | ❌ извне в LAN недостижим; паттерн — polling наружу или relay через облако (v2+) |
| Standalone | ❌ (нет постоянного процесса-сервера); события копятся, интеграции — через sync в облако | ❌ |

---

## 4. Серверные расширения third-party модулей

### 4.1 Оценка вариантов (a)–(d)

| | (a) Компиляция в сборку сервера per-tenant/per-plan | (b) Изолированный процесс/контейнер + gRPC | (c) Внешний сервис разработчика: public API + webhooks (Shopify-модель) | (d1) dart_eval-скрипты | (d2) WASM-функции (Shopify Functions-модель) |
|:---|:---|:---|:---|:---|:---|
| **Безопасность** | ⚠️ Код third-party в нашем процессе с полными правами → компенсируется **модерацией RegHub** (two-stage AI + review), подписью сборок, кодом только через AxiomaContext (raw SQL запрещён — статически линтуется при приёме) | ✅ Процессная изоляция, seccomp/cgroups в облаке; поверхность = gRPC-контракт | ✅✅ Код вообще не у нас; поверхность = scoped API key | ⚠️➕ Permission-система dart_eval реальна (fs/network/process гейтится, default-deny) [11], но пакет не 1.0 — не считать её security boundary для враждебного кода; ок для «полудоверенного» | ✅✅ Лучший sandbox в теории: детерминизм, лимиты памяти/инструкций, нет ambient I/O (прецедент: Shopify Functions — 256 kB бинарь, 11 M инструкций, вход 128 kB/выход 20 kB, сети нет) [13] |
| **DX разработчика** | ✅✅ Обычный Dart-пакет, полный AxiomaContext, локальный dev-сервер из SDK | ⚠️ Свой процесс, .proto-контракт, деплой-артефакт — высокий порог | ✅ Знакомая модель (как Shopify/Stripe apps): любой стек, свой хостинг | ✅ Dart-синтаксис, но: нет isolates/generators, 10–50x медленнее AOT (~10x на простых циклах, README dart_eval) [corrected V4: было 10–20x], отладка ограничена | ❌ Пока нет тулчейна: dart2wasm **не исполняется в wasmtime/wasmer** (dart.dev, issue #53884) → писать на Rust/AssemblyScript — чужой язык для нашей аудитории [12] |
| **Реализуемость на Serverpod** | ✅✅ Нативно: Serverpod modules (§1.1) + RegHub CI собирает образ с набором модулей; активация манифестом | ✅ grpc-dart 4.2.0 жив [10]; но per-tenant контейнеры = оркестрация+кост | ✅✅ Только public API v1 + webhooks (§2–3) — ничего специального | ✅ Встраивается in-process; компиляция в EVC-байткод при публикации, `Runtime` per module | ⚠️ `wasm_run` 0.1.0+2 (~17 мес без релизов), обёртка wasmtime 14/wasmi через flutter_rust_bridge; официальных биндингов нет [12] |
| **Реализуемость на Shelf (AiResto, оффлайн)** | ✅✅ Тот же пакет компилится в локальный AOT-бинарь (дистрибутив собирает RegHub) | ✅ Уже канон для драйверов ККТ (R6): subprocess+gRPC на localhost | ❌ Требует интернет и доступность сервиса разработчика — противоречит offline-first | ✅ Работает оффлайн in-process | ✅ технически (native lib), но тот же тулчейн-блок |
| **Стоимость для нас** | Средняя: конвейер сборки RegHub (нужен и так для клиентов), матрица образов | Высокая в облаке (изоляция, биллинг ресурсов, оркестрация) | Низкая: API v1 и webhooks нужны в любом случае | Средняя: bindings-слой ограниченного API, лимиты CPU/памяти сами | Высокая + R&D-риск |
| **Вердикт v1** | **Основной путь** | Нишевый: локальные драйверы устройств (уже канон); в облаке — v2+ для "enterprise-изоляции" | **Второй официальный путь** | Ограниченно: формулы/правила/валидации как «скрипты», не «модули» | **R&D-трек**, пересмотреть при появлении зрелого рантайма |

### 4.2 Ключевые прецеденты

**Shopify — двухполосная модель** [13]: (1) обычные apps работают на инфраструктуре разработчика через Admin API + webhooks + UI-extensions; (2) hot-path логика (скидки, валидация корзины, доставка) — Shopify Functions: детерминированный WASM внутри платформы, вход подготовлен заранее (GraphQL input query ≤3000 байт), выход — **декларативные операции**, которые применяет платформа (код не мутирует состояние напрямую). Уроки, переносимые на Axioma дословно:
- Разделить классы расширений: «интеграции/оркестрация» (remote) vs «политики на горячем пути» (локальный детерминированный артефакт) — у них разные capabilities, SLA и trust boundary.
- Hot path должен быть чистым: если расширение может заблокировать проведение документа/чека — только sandbox с бюджетами и без I/O.
- Декларативные выходы безопаснее прямых мутаций; версионировать схемы extension-точек агрессивно; артефакт расширения привязан к установившему модулю (нет cross-module capability leakage).
- Control plane (установки, биллинг, scopes, модерация, rollout) отделён от data plane (исполнение).

**Odoo.sh — цена per-tenant сборок** [14]: репозиторий+build per проект, кастомные аддоны per БД. Даёт глубокую кастомизацию и тривиальный offboarding, но: миграции гоняются per-tenant (на 100+ тенантах — оркестрация с канарейками/ретраями), зоопарк версий, RAM-оверхед per-DB, support-матрица. Вывод для нас: **per-tenant образы — не дефолт**. Дефолт cloud — небольшой набор **standard-образов per plan** (все модули плана в сборке, активация entitlement-флагом per org); истинно кастомная сборка per-tenant — платная enterprise-опция с явной ценой сопровождения. Это снимает 90 % боли Odoo.sh, сохраняя battery-included.

### 4.3 dart_eval — уточнённая ниша

Статус 2026 [11]: 0.8.x активен (Dart 3, patterns, records), permission-система (fs/network/process, default-deny, `runtime.grant/checkPermission`), CLI-компиляция в EVC-байткод (компилировать при публикации в RegHub, хранить blob), interop через wrapper/bridge-классы + binding generator. Минусы: не 1.0, нет isolates/generators (также нет mixins/extension methods), 10–50x медленнее AOT — ~10x на простых циклах, уровень Ruby-интерпретатора [corrected V4: было 10–20x]. Ниша в Axioma: **«скрипты» как отдельный тип контента маркетплейса** — прайс-правила, валидации, вычисляемые поля; API-поверхность = узкий биндинг (RequestContext, типизированные значения), без fs/network/process вовсе. hetu_script — dormant (0.4.2+1, ~3 года) — исключить [11].

### 4.4 Итог: три официальных типа серверных расширений v1

1. **Compiled module** (Dart-пакет → RegHub → сборка сервера/клиента) — полный доступ через AxiomaContext, модерация как security-механизм. Работает во всех трёх режимах.
2. **External service** (Shopify-模型: свой хостинг + public API v1 + webhooks + scoped API key) — cloud-only (local server: деградация при оффлайне).
3. **Script** (dart_eval EVC, узкий биндинг, бюджеты CPU/памяти) — «лёгкие» правила, все режимы, включая mobile.

- WASM-функции — R&D-трек с триггером пересмотра «появился сопровождаемый wasmtime-биндинг для Dart или официальная поддержка dart2wasm вне браузера».
- Sidecar gRPC — остаётся каноном для локальных драйверов оборудования (R6), в облаке — отложено.

---

## 5. Мультитенантность модулей: включение, конфиг, биллинг

Serverpod ничего из этого не даёт (§1.6) — модель полностью наша, в Drift-схеме. Консенсус-паттерн 2026 [8]:

### 5.1 Entitlement — источник истины

**«Модуль включён» никогда не выводится напрямую из «подписка в биллинге активна»**: события биллинга двигают state machine entitlement'а, а runtime гейтит доступ по таблице entitlement [8]. Каркас схемы (наша, Drift, переносимая SQLite/PG):

| Таблица | Назначение |
|:---|:---|
| `marketplace_module` / `module_version` / `module_plan` / `module_publisher` | Глобальный каталог (в RegHub), стратегия тарификации, условия revenue share |
| `tenant_module_entitlement` | Per-org: status (pending/active/suspended/uninstalled), installed_version, причина suspension. **Runtime-гейт** endpoints/jobs/UI/scopes модуля |
| `tenant_module_config` | Per-org per-module конфиг: типизированный blob + **encrypted secrets envelope**, audit history, изоляция от конфигов других модулей и ядра |
| `usage_event` (immutable) → `usage_rollup_daily` | Сырые события метрик (api-calls, документы, storage) → агрегаты per tenant×module×metric×period |
| `external_billing_object`, `billing_webhook_event`, `reconciliation_diff` | Маппинг на объекты платёжного провайдера + сверка |
| `publisher_settlement`, `publisher_payout_batch` | Субледжер revenue share: gross → комиссия платформы → комиссия процессинга → налоги → net публикатора, per module × tenant × период |

Флоу включения (6 шагов): клик «включить» → pending entitlement → provisioning (config namespace, secrets, дефолт-политики; для compiled-модуля — проверка, что модуль есть в образе плана, иначе — заявка на апгрейд плана/пересборку) → биллинг-approval → webhook активирует entitlement → runtime открывает поверхность модуля [8].

Права — три слоя: platform admin (install/suspend), tenant admin (enable/configure своей org), **publisher service account** — scoped-доступ только к операционным данным своего модуля (`module:{id}:*`-scopes из §2.3) [8].

### 5.2 Usage-биллинг и revenue share

- **Dual-write metering**: сначала immutable `usage_event` у нас, потом нормализованные события — провайдеру платежей; внешний биллинг — «execution backend», не система записи. Расчёт доли публикатора — из нашего же канонического usage-леджера [8].
- Четыре стратегии тарификации модуля: flat recurring / per-seat / metered / hybrid base+metered — нормализованный биллинг-контракт платформы (утверждённые метрики, формулы, капы, refund-правила); **не** давать публикаторам определять произвольные правила напрямую против процессинга [8].
- Shopify-паттерны к заимствованию: **capped amount** (кап расходов на цикл, одобренный клиентом) + webhook «approaching capped amount»; idempotency key на постинге usage-чарджа [8].
- РФ-специфика (Stripe/Metronome недоступны): механика та же с ЮKassa/CloudPayments/банковскими API; вычисление и капы — всё равно наши, зависимость от возможностей провайдера минимальна. `[UNVERIFIED — конкретный платёжный провайдер РФ для маркетплейс-выплат (нужен агентский/сплит-эквайринг: ЮKassa «Сплитование», Т-Банк) — отдельное исследование фазы биллинга]`.
- Odoo-урок: продавать модули можно и «в составе плана» (per-seat пакетирование) — entitlement-модель выше поддерживает оба варианта без изменений [8].

---

## 6. Итоговая матрица и рекомендации

### 6.1 Матрица «тип расширения → исполнение → канал → доступность»

| Тип расширения | Где исполняется код | Канал к ядру | Standalone | Local server | Cloud |
|:---|:---|:---|:---:|:---:|:---:|
| **Данные/DSL** (правила, формы, налоговые темпоральные правила) | Ядро интерпретирует записи БД | БД (Drift) | ✅ | ✅ | ✅ |
| **Compiled module — клиентская часть** (Dart-пакет, UI+логика) | В AOT-сборке клиента | AxiomaContext (in-process) | ✅ | ✅ | ✅ |
| **Compiled module — серверная часть** (Serverpod module / Shelf-mount) | В AOT-сборке сервера (RegHub CI; cloud: standard-образ per plan) | AxiomaContext (in-process); endpoints в namespace модуля | ✅ (в сборке единственного процесса) | ✅ | ✅ |
| **Script** (dart_eval EVC: формулы, валидации, прайс-правила) | Интерпретатор in-process, permission default-deny, бюджеты | Узкий типизированный биндинг (не полный AxiomaContext) | ✅ | ✅ | ✅ |
| **Sidecar-процесс** (драйверы ККТ/оборудования, тяжёлые интеграции) | Отдельный процесс/бинарь на машине | gRPC (localhost) | ✅ | ✅ | ⚠️ v2+ (контейнер-изоляция, кост) |
| **External service** (Shopify-модель: сервис разработчика) | Инфраструктура разработчика | Public REST `/api/v1` (scoped API key/JWT) + webhooks (Standard Webhooks) | ❌ | ⚠️ только при онлайне; входящих callbacks в LAN нет | ✅ |
| **WASM-функция** (детерминированная hot-path политика) | Sandbox-рантайм in-process | Подготовленный вход → декларативный выход | 🔬 R&D | 🔬 R&D | 🔬 R&D |

Инвариант (из R6, подтверждён здесь): compile-time-типы расширений идентичны во всех режимах; сетевые типы деградируют изящно; ни один тип не требует динамической загрузки кода в AOT-образ.

### 6.2 Рекомендации по public API v1 (в ADR фазы 2)

1. **Транспортная топология**: typed RPC (Serverpod endpoints) — только для first-party клиентов; `/api/v1` REST — Relic-роуты (cloud) и shelf_router (local) поверх **общего сервисного слоя**; serverpod_openapi/swagger не использовать как основу контракта.
2. **Контракт**: OpenAPI 3.1 — source of truth; path-версионирование; аддитивная эволюция; RFC 9457-ошибки; `Idempotency-Key` на мутациях; thin-payload события.
3. **Auth**: API keys (hashed, scoped, per-tenant) с обменом на короткоживущий JWT через собственный issuer поверх serverpod_auth_core token manager; scopes `tenant:{orgId}:{resource}.{action}` + `module:{id}:*`; OAuth2 CC — v1.1.
4. **Rate limiting**: token bucket per key + per tenant, in-app middleware (Redis в cloud, память в local); лимиты — атрибут плана; выделенный API gateway не вводить до появления второго независимого публичного сервиса.
5. **Webhooks**: Standard Webhooks 1.0 дословно (`webhook-id/-timestamp/-signature`, HMAC-SHA256 `id.ts.payload`, ротация списком подписей); своя таблица доставки + future calls как таймер, retry/backoff/DLQ/auto-disable — свои; event catalog из единого реестра событий ядра.
6. **Схема БД**: ADR «один владелец схемы»: прикладное — Drift; внутренние таблицы Serverpod — изолированная PG-схема, мигрируются его maintenance-job'ом в CI/CD; `managedMigration: false` для любых Serverpod-моделей над нашими таблицами.
7. **Серверные расширения v1**: официально три типа — compiled module (осн.), external service (Shopify-модель), script (dart_eval); cloud-сборки — standard-образы per plan (не per tenant), кастомная per-tenant сборка — enterprise-опция; WASM — R&D-триггер.
8. **Entitlement-модель** (§5.1) — в ядро (axioma_plugins/axioma_data) с самого начала: она общая для всех типов расширений и всех режимов деплоя, и именно она, а не биллинг-провайдер, гейтит runtime.

---

## Источники

1. Serverpod Modules (docs 3.0/3.x): https://docs.serverpod.dev/3.0.0/concepts/modules ; cross-module модели: https://docs.serverpod.dev/concepts/database/relations/modules ; https://docs.serverpod.dev/concepts/models ; shared packages: https://docs.serverpod.dev/concepts/shared-packages
2. Serverpod auth 3.x: https://docs.serverpod.dev/concepts/authentication/basics ; JWT token manager: https://docs.serverpod.dev/3.3.0/concepts/authentication/token-managers/jwt-token-manager ; managing tokens: https://docs.serverpod.dev/concepts/authentication/token-managers/managing-tokens ; Serverpod 3.0 blog: https://serverpod.dev/blog/serverpod-3-0
3. Streams/future calls: https://docs.serverpod.dev/3.3.0/concepts/scheduling/setup ; StreamingSession: https://pub.dev/documentation/serverpod/latest/serverpod/StreamingSession-class.html ; scalability discussion: https://github.com/serverpod/serverpod/issues/1718 ; Client class: https://pub.dev/documentation/serverpod_service_client/latest/serverpod_service_client/Client-class.html
4. Миграции/managedMigration/деплой: https://docs.serverpod.dev/3.3.0/concepts/database/migrations ; deployment: https://docs.serverpod.dev/3.0.0/get-started/deployment ; multi-DB discussion: https://github.com/serverpod/serverpod/discussions/3296 ; https://docs.serverpod.dev/2.0.0/deployments/general
5. REST поверх Serverpod / Relic routing: https://docs.serverpod.dev/3.0.0/concepts/webserver/routing ; https://docs.serverpod.dev/concepts/webserver/overview ; позиция мейнтейнеров (два контура): https://github.com/serverpod/serverpod/discussions/3111
6. OpenAPI-пакеты и API-практики: https://pub.dev/documentation/serverpod_swagger/latest/ ; serverpod_openapi 0.0.3 (pub.dev); API keys vs OAuth: https://requestly.com/blog/api-key-vs-oauth/ ; https://skycloak.io/blog/api-key-vs-oauth-when-to-use/ ; B2B auth design: https://letsbuildsolutions.com/blog/web-engineering/designing-api-authentication-for-b2b-saas-api-keys-oauth-client-credentials-and-scoped-access-tokens/ ; API-практики 2026: https://www.promoteproject.com/article/213950/api-development-guide-for-2026-best-practices-and-architecture ; https://acquaintsoft.com/blog/saas-public-api-development
7. Serverpod multi-tenancy: https://github.com/serverpod/serverpod/discussions/338
8. Биллинг/entitlement модулей: Shopify usage records: https://shopify.dev/docs/apps/launch/billing/manual-pricing/subscription-billing/create-usage-based-subscriptions ; https://shopify.dev/docs/api/admin-graphql/2026-10/objects/AppUsageRecord ; https://shopify.dev/docs/api/shopify-app-remix/latest/apis/billing
9. Webhooks: Standard Webhooks: https://www.standardwebhooks.com/ ; https://github.com/standard-webhooks/standard-webhooks ; Svix verification: https://docs.svix.com/receiving/verifying-payloads/how-manual ; Stripe-практики: https://hookray.com/blog/stripe-webhook-best-practices-2026 ; HMAC-практики: https://hooksense.com/blog/webhook-security-hmac-best-practices ; Shopify HMAC/retries: https://ecosire.com/es/blog/shopify-webhooks-hmac-verification-retries ; state of webhooks: https://hookwatch.dev/blog/state-of-webhooks-2026
10. Serverpod production-опыт/ограничения: https://engineering.monstar-lab.com/en/post/2026/02/03/Serverpod-for-a-Weekend-The-Good-The-Bad-and-The-Surprising/ ; upgrade to 3.0: https://docs.serverpod.dev/upgrading/upgrade-to-three ; CLI changelog: https://pub.dev/packages/serverpod_cli/changelog ; Relic: https://forum.itsallwidgets.com/t/introducing-relic-a-highly-polished-web-server-for-dart/3664 ; grpc-dart: https://github.com/grpc/grpc-dart
11. dart_eval / hetu_script: https://github.com/ethanblake4/dart_eval ; https://pub.dev/packages/dart_eval/changelog ; hetu_script (pub.dev, 0.4.2+1)
12. WASM в Dart: https://pub.dev/packages/wasm_run/example ; dart2wasm ограничения: https://dart.dev/web/wasm (issue https://github.com/dart-lang/sdk/issues/53884)
13. Shopify Functions/extensibility: https://shopify.dev/docs/api/functions/latest ; production-опыт: https://no7software.co.uk/blog/shopify-functions-production
14. Odoo.sh per-tenant модель: https://www.odoo.com/forum/help-1/first-time-installing-deploying-custom-addon-in-odoo-sh-269490 ; https://oec.sh/solutions/multi-tenant ; https://deploymonkey.com/blog/odoo-multi-tenant-hosting

> Запросы perplexity-web (10 шт., 2026-07-07): Serverpod modules; Serverpod auth JWT/scopes/machine-clients; streams+future calls; миграции/managedMigration/Docker; REST/OpenAPI поверх Relic; public API v1 паттерны (keys/OAuth2 CC/rate limit/gateway); webhook-практики Stripe/Shopify; Standard Webhooks статус/адопция; dart_eval/hetu_script 2026; WASM-рантаймы в Dart; Shopify Functions/apps-модель; per-tenant биллинг модулей; Odoo.sh per-tenant builds; Serverpod production-опыт + grpc-dart.
