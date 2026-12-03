---
title: "U4 — Одна оболочка × три контура деплоя: startup/lifecycle и вариации навигации"
project: AxiomaErpSdk
type: research
date: 2026-07-07
status: done
tags: [axioma, research, phase04, shell, deploy-profile, startup, lifecycle, offline, multi-tenant, capabilities]
created: 2026-12-02
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/erp/research/U4_cross_deploy_shell.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Current/erp/research/U4_cross_deploy_shell.md"
archive_git_blob: 3e04e92d20b4e516e083cf53c9eb8139d434d2d9
---

# U4. Одна Flutter-оболочка (axioma_ui) на три контура: standalone / self-hosted / cloud

> Исследование для Фазы 04 дизайн-программы Axioma (UI Shell & Extensible Interface).
> Грунт: `research/R6_flutter_extensibility.md` (§3 «файловый режим без стыда», §5 RustDesk/AppFlowy, §6 матрица деплой→архитектура→БД), Фаза 02 (`deploy_profile.dart` D28, kernelBootstrap-стадии, `aifina_client` bootstrap, mode-migration ETL), Фаза 03 §3 (каталог extension points, именованные слоты, `requiresCapability`-кандидат), `R4_1c_analysis.md` §1 (три режима 1С), AiFina 1C-Pain (§2.1 «меню без конца», P-6 жёсткие UX-правила, лестница AI-автономии Tier 0–3).
> Внешние факты о чужих системах — с источниками (раздел «Источники»).

## TL;DR — ключевые выводы

1. **Контур деплоя — НЕ ветка в коде оболочки, а набор именованных возможностей (`ShellCapabilities`).** Фаза 02 уже имеет `DeployProfile{standalone|localServer|cloud}` с «матрицей возможностей». Фаза 04 обязана превратить эту матрицу в **декларативный контракт-грань `AxiomaContext`**, к которому шелл-регионы и contributions привязываются предикатами (`caps.multiOrg`, `caps.remoteSync`, `caps.hostedBilling`, `caps.instanceAdmin`), а не через `if (deployMode == cloud)`, размазанный по виджетам. Прецедент Sentry/Mattermost: **один build-артефакт, различия — рантайм-фичефлаги, привязанные к edition/plan, а не build-time `#ifdef CLOUD`** [5].
2. **Два ортогональных источника возможностей, не путать.** (a) **Deploy-capabilities** — структурные, выводятся из `DeployProfile` (есть ли org-switcher, remote-sync, instance-admin). (b) **Plan-entitlements** — per-org, из подписки/RegHub (какие модули оплачены, AI-tier). Sentry/Mattermost-урок прямо предупреждает: billing/admin-UI гейтить по **edition/plan**-флагам, зависящим от тарифа тенанта, чтобы self-hosted-enterprise видел те же экраны, что облако, но с другим источником данных [5]. Axioma: `ShellCapabilities = f(DeployProfile) ⊕ Entitlements(org)`.
3. **Startup — единый staged-конвейер, часть стадий = no-op в конкретном контуре.** Общий позвоночник: `launch → resolve DeployProfile → kernelBootstrap(profile) → establish identity/session → resolve org-context → home-by-persona`. Стадии `resolve org-context` и `establish identity` в standalone схлопываются в near-no-op (одна орг, локальный credential/лицензия), в cloud разворачиваются полностью (сетевой auth, org-селектор). Разработчик модуля НЕ пишет startup-код ни в одном контуре.
4. **Двухфазный клиентский bootstrap (урок Linear): «нарисуй раму мгновенно → гидратируй».** Фаза 1 — мгновенный рендер шелл-каркаса (тема/токены/скелет навигации из кэша), фаза 2 — гидрация данных + подключение sync/сети [3]. Критично для standalone (offline-старт без сети обязан быть мгновенным) и для cloud-клиента на плохом канале. `kernelBootstrap` (config→db→migrations→plugins→projections→ready) — это фаза 2; фазу 1 добавляем на клиентском слое (`aifina_client/bootstrap`).
5. **Org-switcher: «single-org невидим, multi-org явен» (Slack/Notion/Linear).** Все три держат селектор в верх-лево, но при одной орг НЕ навязывают взаимодействие — виден лишь текущий контекст [4]. Для Axioma: standalone (`multiOrg=false`) вообще без селектора — прямая контрмера «меню без конца» 1С для микро-ИП; cloud/self-hosted с ≥2 орг у пользователя — явный top-left switcher. `multiOrg` — **capability, а не синоним cloud**: self-hosted с несколькими юрлицами тоже multiOrg.
6. **Инверсия admin-UI (урок GitLab): instance-admin присутствует в standalone/self-hosted и ОТСУТСТВУЕТ в cloud.** На GitLab.com SaaS пользователю недоступна Admin Area целиком — инстанс-настройки/бэкапы/интеграции ведёт провайдер; в self-managed — полный `/admin` [1]. Значит в Axioma два разных admin-яруса: **instance-admin** (`caps.instanceAdmin`: бэкапы, лицензия, локальные интеграции, users-инстанса — true для standalone/self-hosted, false для cloud) и **org-admin** (члены/роли/настройки орг — гейтится ролью, есть везде). Наивное «в облаке больше админки» — неверно.
7. **Offline-affordance: честный единый индикатор синка или НИЧЕГО (урок Obsidian).** Один status-icon с состояниями synced/syncing/paused/disconnected; **у чисто-локального vault иконки нет вообще** [2]. Для Axioma: sync-индикатор рендерится только при `caps.remoteSync` (self-hosted-клиент, cloud-клиент с offline-кэшем); standalone (нет remote-sync) — БЕЗ индикатора, вместо него ничего/тихий локальный режим. Ключ: индикатор обязан показывать **реальное** состояние (Obsidian-баг «красный→зелёный при упавшем сервере» — антипример), что прямо ложится на P-6 «никакого "что-то крутится в фоне"».
8. **«Cloud vs self-hosted — не два продукта, а два endpoint одного клиента» (RustDesk/AppFlowy, R6 §5).** Переключение контура — смена адреса бэкенда + способа его подъёма, не форк UI. Axioma усиливает это `ShellCapabilities`: клиент не знает, локальный бэкенд или облако — знает лишь набор возможностей.
9. **Home-by-persona — общий инвариант всех контуров.** Owner cockpit vs «Бухгалтер» (P-6) резолвится из роли/персоны, а не из контура. Это единственная «одинаковая везде» финальная стадия startup — держать её контур-инвариантной.

---

## 1. Startup / lifecycle flow по контурам

### 1.1 Единый staged-конвейер (общий позвоночник)

Фаза 02 уже определяет `kernel_bootstrap.dart`: стадии `config → db → migrations → plugins → projections → ready`. Это **серверная/ядровая** часть. Фаза 04 надстраивает **клиентский shell-bootstrap** и объединяет всё в один конвейер, где контур влияет только на наполнение стадий, не на их состав:

```
S0  launch / splash (фаза-1 рендер: тема+токены+скелет из кэша)   ← общий, мгновенный
S1  resolve DeployProfile                                          ← общий (D28)
S2  build ShellCapabilities = f(profile) ⊕ entitlements            ← общий контракт, разное наполнение
S3  kernelBootstrap(profile): config→db→migrations→plugins→proj    ← общий каркас, разные адаптеры (§02)
S4  establish identity / session                                   ← разворачивается по контуру
S5  resolve org-context                                            ← разворачивается по контуру
S6  hydrate + attach sync/network (фаза-2)                         ← условно (caps.remoteSync)
S7  home-by-persona                                                ← общий инвариант
```

Стадии S4–S6 — «аккордеон»: в standalone схлопнуты почти в no-op, в cloud раскрыты полностью. Разработчик модуля не участвует ни в одной стадии startup — он лишь публикует contributions, которые host размещает после S7.

### 1.2 Standalone desktop (offline, Drift/SQLite, одна орг)

Startup-цепочка (после S0-каркаса):
- **S1/S2:** `DeployProfile.standalone`; `caps = {multiOrg:false, remoteSync:false, hostedBilling:false, instanceAdmin:true, offlineNative:true, licenseKind:offlineRSA}`.
- **S3 kernelBootstrap:** открытие SQLite (`NativeDatabase`, WAL) на **локальном диске** — детект сетевой ФС и отказ (R6 §3.2), instance-lock (lock-файл+PID), SQLCipher-разблокировка (ADR-015/018), in-process scheduler (isolate/timer — регламентные задачи живут в процессе, а не «пока открыт UI» — контрмера боли 1С §1.1). Миграции ядра применяются локально при старте.
- **S4 identity:** **без сети.** Локальный credential (single-user или несколько локальных пользователей файла) + **лицензия = RSA offline + анти-копирование** (ADR-018). Нет OpenID, нет round-trip.
- **S5 org-context:** **auto-select** единственной организации — селектора нет вообще (Slack/Notion single-org-невидимость [4]; контрмера «меню без конца» для микро-ИП).
- **S6 hydrate:** данные уже локальны → гидрация мгновенна; sync-attach пропускается (`remoteSync=false`). Опционально: фоновый backup (`VACUUM INTO` / Litestream в облако как платная фича) — это backup-статус, НЕ sync-индикатор.
- **S7 home:** owner cockpit / персона.
- **Staleness-контур:** баннер устаревания регуляторного контент-пакета (`.atcp`, D26) + связь с истечением подписки на контент (X7) — вместо облачного billing-виджета.

### 1.3 Self-hosted server (своя команда, on-prem, ≥1 орг)

- **S1/S2:** `DeployProfile.localServer`; `caps = {multiOrg: (orgs>1), remoteSync:true, hostedBilling:false, instanceAdmin:true, offlineNative:false, licenseKind:offlineRSA}`. `multiOrg` — **вычисляемая** возможность (несколько юрлиц компании), не привязана к cloud.
- **S3 kernelBootstrap:** клиент (Flutter desktop/mobile) **не** открывает БД — он конфигурируется адресом LAN-endpoint (Shelf/Serverpod локально). «Cloud vs self-hosted = два endpoint одного клиента» (RustDesk/AppFlowy, R6 §5): onboarding рабочего места = конфиг-строка/QR адреса сервера. БД трогает только сервер (R6 §6 инвариант «один процесс — владелец БД»).
- **S4 identity:** auth против локального сервера; серверная лицензия (RSA offline). Роли/membership значимы (команда).
- **S5 org-context:** если у пользователя одна орг — auto-select; если несколько — top-left switcher (multi-org явен [4]).
- **S6 hydrate + attach sync:** локально-first клиент с offline-кэшем и sync к серверу по LAN; sync-индикатор присутствует (`remoteSync=true`); при обрыве LAN — offline-баннер + degrade-policy (D16/D21 по классу сбоя).
- **S7 home:** by persona.
- **Admin:** полный instance-admin (`caps.instanceAdmin=true`): бэкапы, интеграции, users-инстанса, лицензия — как self-managed GitLab [1].

### 1.4 Cloud multi-tenant (Serverpod, PostgreSQL, RLS, org_id)

- **S1/S2:** `DeployProfile.cloud`; `caps = {multiOrg: (memberships>1), remoteSync:true, hostedBilling:true, instanceAdmin:false, offlineNative:false, licenseKind:subscription}`.
- **S3 kernelBootstrap:** клиент конфигурируется адресом облака; сервер = Serverpod-кластер (multi-tenant, RLS, `org_id`). Схема — та же Drift-модель (D28), владелец схемы — наши миграции, не Serverpod ORM (R6 §4.1).
- **S4 identity:** полный сетевой auth (OpenID-класс); **лицензия = подписка/entitlement** (RegHub, ADR-030/035), не файл-ключ.
- **S5 org-context:** пользователь ∈ N орг → **org-селектор top-left** (Slack Enterprise Grid-паттерн: «семья орг» vs «жёсткий свитч» [4]); контекст «липкий» до явной смены. Смена орг = смена tenant-scope (org_id/RLS) + инвалидация кэша.
- **S6 hydrate + attach sync:** local-first клиент (IndexedDB/Drift-web/desktop-кэш) + delta-sync к облаку (Linear-модель [3]); offline-affordance при обрыве интернета.
- **S7 home:** by persona.
- **Admin:** instance-admin **отсутствует** (`caps.instanceAdmin=false`) — инстанс ведёт провайдер (Axioma), пользователю доступен только **org-admin** (члены/роли/настройки орг) + billing/usage-виджеты (`hostedBilling=true`). Прямая калька GitLab.com [1].

### 1.5 Что общее, что различается (сводка)

| Стадия | standalone | self-hosted | cloud |
|:---|:---|:---|:---|
| S0 shell-каркас (фаза-1) | ✅ общий, мгновенный | ✅ | ✅ |
| S3 БД-открытие | клиент открывает SQLite сам | только сервер | только сервер (PG) |
| S4 identity | локальный credential + RSA-лицензия | auth к LAN-серверу + RSA | сетевой auth + подписка |
| S5 org-context | auto (одна орг, без селектора) | auto или switcher (multiOrg) | switcher (multiOrg) |
| S6 sync-attach | пропуск (нет remote) | LAN-sync + кэш | cloud delta-sync + кэш |
| S7 home-by-persona | ✅ общий инвариант | ✅ | ✅ |
| instance-admin | ✅ | ✅ | ❌ (провайдер) |
| license/staleness баннер | ✅ контент-пакет | ✅ | ❌ (подписка) |
| billing/usage виджет | ❌ | ❌ | ✅ |

---

## 2. Вариации навигации / оболочки по контуру

### 2.1 Каталог условных shell-регионов и их предикаты

Оболочка = набор **регионов** (по образцу Salesforce named regions, A3 §112). Часть регионов безусловны (нав-рельс, home, action-center, command-palette), часть — условны по capability-предикату. Ключевое: предикат — это `ShellCapabilities`, а НЕ `deployMode`.

| Shell-регион | Предикат (capability) | standalone | self-hosted | cloud | Прецедент |
|:---|:---|:---:|:---:|:---:|:---|
| **Org-switcher** (top-left) | `multiOrg` | ❌ | ○ | ✅ | Slack/Notion/Linear [4] |
| **Instance-admin** (users, backups, интеграции, лицензия инстанса) | `instanceAdmin` | ✅ | ✅ | ❌ | GitLab self-managed vs SaaS [1] |
| **Org-admin** (члены, роли, настройки орг) | `role=orgAdmin` | ✅ | ✅ | ✅ | GitLab group-level [1] |
| **Billing/Usage-виджет** | `hostedBilling` | ❌ | ❌ | ✅ | Sentry/GitLab: billing по namespace/plan [1][5] |
| **License/staleness-баннер** (контент-пакет `.atcp`, лицензия RSA) | `licenseKind=offlineRSA` | ✅ | ✅ | ❌ | 1С:ИТF-паттерн (D26/X7) |
| **Sync-status-индикатор** | `remoteSync` | ❌ | ✅ | ✅ | Obsidian sync icon [2] |
| **Offline-баннер / degrade** | `remoteSync && !connected` | n/a | ✅ | ✅ | AppFlowy offline-first (R6 §5) |
| **«Работает локально»-affordance** | `offlineNative` | ○(тихо) | ❌ | ❌ | Obsidian local-only = нет иконки [2] |
| **Update-available** (обновление клиента/схемы) | `installerVersion` lane | ✅ | ✅ | ○(canary) | — |
| **Support-console / diagnostic** | безусловно (P-7) | ✅ | ✅ | ✅ | AiFina P-7 |

○ = условно (зависит от вторичного признака: число орг / роль / канал доставки).

### 2.2 Offline-affordances и деградации (детально)

- **Индикатор синка — только при `remoteSync`.** Единый статус-элемент, состояния: `synced / syncing / paused / disconnected` (калька Obsidian [2]). У standalone (`remoteSync=false`) индикатора **нет вообще** — не показываем «offline» там, где offline — норма (Obsidian local-only = нет иконки [2]). Инвариант: индикатор показывает **реальное** состояние, никакого фейкового «зелёного» при упавшем бэкенде (Obsidian-баг [2]) — это ровно P-6 «видимый статус, ETA, история; никакого "что-то крутится в фоне"».
- **Деградации при обрыве бэкенда** (self-hosted LAN / cloud internet) — по D16 (offline-модель по классу сбоя) и D21 (degrade-policy на device-class). Что деградирует и как показывается:
  - **AI/ассистент:** AiFina AI-runtime = российская облачная LLM. Offline standalone/при обрыве → AI-функции (Tier 0 ответы, Tier 1 черновики) недоступны → регион ассистента показывает явную причину на языке бизнеса («AI недоступен офлайн, вернётся при подключении»), НЕ молчаливое исчезновение (P-4 explainability + P-6). Read-only локальная аналитика остаётся.
  - **Контент-пакеты (`.atcp`):** обновление правил недоступно офлайн → staleness-баннер; расчёт по последним применённым правилам продолжается (read-only контент остаётся при неоплате — этика §02).
  - **Marketplace/RegHub, remote-отчёты, webhook-доставка:** гейтятся `connected`; в оффлайне — disabled с причиной, очередь на отправку (outbox, Linear-паттерн [3]).
  - **Тяжёлые операции:** видимый статус + очередь (P-6), не блокировка UI.
- **Local-first как общий клиентский слой (Linear [3]):** во ВСЕХ контурах с клиентом чтения/записи идут против локального кэша, sync — в фоне через outbox с идемпотентностью (D7 SyncQueue). Это делает «обрыв бэкенда» не аварией, а деградацией; для standalone это вырождается в «локальный кэш = и есть БД».

### 2.3 Single-org vs multi-org навигация

- **standalone:** нав без org-измерения — сразу разделы одной орг. Ноль когнитивной нагрузки на микро-ИП (контрмера «меню без конца»).
- **self-hosted/cloud, 1 орг:** switcher скрыт, виден лишь текущий контекст-ярлык (Slack/Notion/Linear: «single-org невидим» [4]).
- **≥2 орг:** явный top-left switcher; «липкий» контекст; при иерархии (org-family) — разделять «обзор семьи орг» и «жёсткий свитч» (Slack Enterprise Grid [4]). Внутриорговая навигация (разделы/сущности) НЕ мешается с org-switch (Linear: teams внутри workspace, не лишние тенанты [4]).

---

## 3. Прецеденты «one codebase, self-hosted + cloud»

| Продукт | Модель shell/deploy | Урок для Фазы 04 Axioma |
|:---|:---|:---|
| **GitLab** (self-managed / GitLab.com / Dedicated) [1] | Один продукт, edition Free/Premium/Ultimate одинаков; но **Admin Area (`/admin`) доступна в self-managed и ОТСУТСТВУЕТ на SaaS** (инстанс ведёт провайдер); billing на SaaS привязан к top-level namespace (usage/minutes/storage-экраны), в self-managed — license-файл + license-статус, без usage-квот UI. Feature-matrix одинаков, **различается администрирование и потребление** | Два admin-яруса Axioma: `instanceAdmin` (standalone/self-hosted) vs `orgAdmin` (везде). Billing-регион ≠ license-регион. «В облаке меньше инстанс-админки» — держать этот контр-интуитивный инвариант |
| **Obsidian Sync** [2] | Единый sync-status-icon в статус-баре, состояния synced/syncing/paused/disconnected; **local-only vault → иконки нет вообще**; offline-правки в локальной очереди, не показаны отдельным бейджем; клик → activity-log/version-history | Sync-индикатор только при `remoteSync`; standalone без индикатора; показывать реальное состояние (не фейк-зелёный); клик-в-детали (log/история) |
| **Linear** [3] | Local-first: двухфазный shell (мгновенная рама с inline-CSS/темой → гидрация из IndexedDB → attach WebSocket-sync); reactive in-memory граф; outbox-очередь мутаций с идемпотентностью; CRDT точечно (описания), LWW для остального; single-workspace-first | Двухфазный `aifina_client/bootstrap` (S0 рама → S3/S6 гидрация); local-first клиентский слой во всех контурах; outbox = D7 SyncQueue; LWW (D7) с точечным усилением |
| **Slack / Notion / Linear** org-switcher [4] | Селектор top-left, привязан к аккаунту; **single-org невидим, multi-org явен**; контекст липкий; Slack Enterprise Grid разделяет «семья орг» и «внешний свитч»; Notion/Linear: меньше workspace, больше внутренней структуры | `multiOrg`-capability гейтит switcher; standalone без него; иерархия орг → «обзор» vs «свитч» |
| **Sentry / Mattermost** editions [5] | **Один build-артефакт**, различия cloud/self-hosted — **рантайм-фичефлаги**, привязанные к edition/plan/cluster-конфигу, НЕ build-time `#ifdef`. Billing/admin-UI гейтятся edition/plan-флагами (зависят от тарифа тенанта), чтобы self-hosted-enterprise видел те же экраны с другим источником данных | `ShellCapabilities` = рантайм-флаги; НЕ форкать «cloud edition» сборку; разделить deploy-capabilities (структура) и plan-entitlements (тариф) как два ортогональных источника |
| **RustDesk / AppFlowy** (R6 §5, подтв. ранее) | Клиент один; self-hosted = смена endpoint + ключ/адрес сервера; AppFlowy local-режим vs cloud-режим = тот же клиент + адрес бэкенда; offline-first, фоновая синхронизация | «Контур = endpoint, не форк UI»; onboarding рабочего места self-hosted = конфиг-строка/QR адреса |

---

## 4. Проектные следствия для Фазы 04

### 4.1 `ShellCapabilities` — новый контракт-грань `AxiomaContext`

- Ввести грань `ShellCapabilities` в `axioma_contracts` (рядом с `Session`, `RouterRegistry`, `UiRegistry`). Поля-возможности: `multiOrg`, `remoteSync`, `hostedBilling`, `instanceAdmin`, `offlineNative`, `licenseKind{subscription|offlineRSA}`, `connected` (live). Значения выводятся: **структурные — из `DeployProfile`** (D28, `deploy_profile.dart` уже несёт «матрицу возможностей» — формализовать её в этот контракт), **тарифные — из entitlements(org)** (RegHub/подписка). Два ортогональных источника (Sentry/Mattermost-урок [5]) — не смешивать в одном enum.
- **Композиция:** `caps = deployCaps(profile) ⊕ entitlementCaps(org)`. Наполнение mapping'а живёт в продуктовом SDK (`aifina_sdk/deploy/{standalone,local_server,cloud}.dart` — D30, там уже `List<Override>` per DeployProfile), host читает готовый `ShellCapabilities` из context.

### 4.2 Условные регионы как capability-gated слоты (composition engine)

- Composition engine Фазы 04 уже сливает ядро+contributions в лаконичную оболочку. Добавить **capability-gate как слой-фильтр перед рендером** региона/слота — по аналогии с permission-guards навигации (`axioma_router/guards`). Регион с невыполненным предикатом **не рендерится** (hide, не disable), как billing на self-hosted [5].
- Реестр shell-регионов (`axioma_ui/slots`) расширить полем `requiredCapability` (предикат над `ShellCapabilities`). Безусловные регионы (nav-рельс, home, action-center, command-palette, support-console) — без предиката.

### 4.3 Contributions модулей: `requiresCapability` (декларативно, dev не думает про контур)

- В каталог extension points (Фаза 03 §3: `screens/menu/slots/dashboardWidgets/reports/commands`) добавить **опциональное поле `requiresCapability`** в манифесте contribution. Пример: виджет «расход бюджета на подписку» контрибутится с `requiresCapability: hostedBilling` → host покажет его только в cloud, сам, без ветвлений в коде модуля. Разработчик декларирует потребность, host решает размещение (VS Code-инвариант «декларация ≠ активация», host владеет рендером).
- **Инвариант анти-контурности:** в коде модуля (и в AXF-выражениях) **запрещено** ветвление по deploy-mode; единственный санкционированный способ условности — `requiresCapability` в манифесте + capability-предикаты в AXF-rules (whitelist-контекст `expressions`). Custom-lint-гейт: `deployMode`/`DeployProfile` недоступны из плагин-API-поверхности (только `ShellCapabilities`-грань read-only).

### 4.4 Startup: state-machine клиентского shell-bootstrap (двухфазный)

- Формализовать S0–S7 как **staged startup state-machine** на клиенте (`aifina_client/bootstrap`), надстроенную над `kernelBootstrap` (S3). Фаза-1 (S0) — мгновенный рендер каркаса из кэша темы/токенов/скелета навигации (Linear [3]); фаза-2 (S3–S6) — гидрация. Стадии S4/S5/S6 — pluggable-шаги, часть = no-op по `ShellCapabilities` (standalone: identity=local, org=auto, sync=skip).
- Шаги startup — не в коде модулей; модуль включается только на S3 (`plugins`) и появляется в UI после S7. Единый конвейер для трёх контуров (различие — наполнение, не состав стадий).

### 4.5 Анти-1С инварианты Фазы 04 (держать)

- **Один артефакт, один shell (Sentry [5]):** не форкать «cloud/standalone edition» сборку UI; различия — рантайм-`ShellCapabilities`. (Контраст с 1С:Фреш, где облако вынужденно ЗАПРЕЩАЕТ кастомизацию из-за несовместимости модели расширения — R4 §1.3; наша plugin/capability-модель sandbox-friendly одинаково во всех контурах.)
- **Offline-честность (Obsidian [2] + P-6):** реальный статус или ничего; никакого фейкового индикатора; деградация всегда с причиной на языке бизнеса (P-4/P-6), не молчаливое исчезновение регионов.
- **Single-org-невидимость (Slack/Notion/Linear [4] + «меню без конца» §2.1):** standalone-микро-ИП не видит org-switcher, admin-глубин, billing — минимальная когнитивная нагрузка; сложность раскрывается прогрессивно по capability/роли.
- **Home-by-persona контур-инвариантен:** owner cockpit vs бухгалтер резолвится ролью, не деплоем — единая точка выхода startup во всех трёх.
- **Instance-admin инверсия (GitLab [1]):** в cloud инстанс-админки НЕТ (провайдер ведёт) — не тащить инстанс-настройки в клиентский shell облака; там только org-admin.

---

## Источники

1. GitLab self-managed vs GitLab.com SaaS — Admin Area presence/absence, billing по namespace vs license-файл, feature-matrix vs администрирование — https://docs.gitlab.com/subscriptions/choosing_subscription/ ; https://docs.gitlab.co.jp/ee/install/migrate/compare_sm_to_saas.html ; https://about.gitlab.com/pricing/feature-comparison/
2. Obsidian Sync — единый status-icon (synced/syncing/paused/disconnected), local-only = нет иконки, offline-очередь, баг «фейк-зелёный» — https://obsidianmd-obsidian-help.mintlify.app/sync/introduction ; https://forum.obsidian.md/t/when-sync-server-is-unavailable-sync-status-is-misleadingly-shown-as-working-green/44556
3. Linear local-first архитектура — двухфазный shell (inline-CSS рама → гидрация IndexedDB → WebSocket-sync), reactive in-memory граф, outbox-очередь, CRDT точечно/LWW — https://performance.dev/how-is-linear-so-fast-a-technical-breakdown ; https://hellouchit.com/teardowns/linear.html
4. Org/workspace switcher UX (Slack/Notion/Linear) — top-left, single-org невидим/multi-org явен, липкий контекст, Enterprise Grid «семья орг» vs свитч — https://slack.com/help/articles/1500002200741-Switch-between-workspaces ; https://slack.com/help/articles/212596808-Adjust-your-sidebar-preferences (NB: в UI 2024-2025 полный workspace-rail скрыт по умолчанию, включается тоглом — «multi-org явен» у Slack = opt-in, см. §Верификация) ; Notion/Linear workspace docs (single-workspace-first) — [UNVERIFIED] по прямому первоисточнику, обобщение через синтез
5. Sentry / Mattermost editions — один build-артефакт + рантайм-фичефлаги по edition/plan, billing/admin гейтятся plan-флагами не build-time, self-hosted-enterprise = те же экраны с другим источником — https://sentry.io/resources/self-hosted-vs-cloud/ ; https://gander.pl/solutions/self-hosted/sentry/feature-flags ; https://developers.mattermost.com/contribute/more-info/server/feature-flags/
6. RustDesk / AppFlowy (контур = endpoint, offline-first, фоновая синхронизация) — перенос из R6 §5: https://rustdesk.com/docs/en/self-host/ ; https://docs.appflowy.io/docs/documentation/appflowy-cloud/deployment

---

## Верификация (adversarial) — 2026-07-07

Проверка ключевых внешних фактов о чужих системах (скептический RAG, попытка опровергнуть). Итог: ядро выводов подтверждено; одно уточнение по Slack, один citation-gap (Notion/Linear) — вынесены явно.

| # | Проверяемый факт | Вердикт | Примечание / источник |
|:--|:--|:--|:--|
| [1] | GitLab.com SaaS: Admin Area (`/admin`) недоступна клиенту (ведёт провайдер); self-managed/Dedicated — полный `/admin`; billing на SaaS = namespace-уровень, не `/admin` | **SUPPORTED** | Подтверждено дословно: на GitLab.com Admin Area «не существует для клиентских аккаунтов даже при Owner+Ultimate», всё instance-wide ведут внутр. админы GitLab; billing/seats/CI-minutes управляются на уровне группы (namespace). docs.gitlab.com Administration-страницы помечены «Self-managed / Dedicated». Инверсия admin-UI (вывод §1.4/§4.5) стоит. |
| [2] | Obsidian Sync: единый status-icon (synced/syncing/paused/disconnected); local-only vault — иконки нет; баг «фейк-статус при недоступном сервере» | **SUPPORTED** | Подтверждено: 4 состояния статус-бар-иконки; при неконфигурированном Sync иконки нет (либо красный disconnected при включённом core-plugin без remote); клик → activity-log/version-history; зафиксированы баги «stuck syncing при tooltip fully-synced». Вывод «индикатор только при `remoteSync`, реальный статус или ничего» стоит. |
| [3] | Linear: local-first, двухфазный клиент (мгновенная рама → гидрация из IndexedDB → WebSocket-sync), in-memory reactive граф, outbox-очередь мутаций с персистом, selective hydration | **SUPPORTED** | Подтверждено (hellouchit teardown + доклад Artman 2025): RAM in-memory граф (MobX/React), IndexedDB как durable cache + persisted transaction queue, WebSocket-delta, «локальная мутация первой → ack позже», переход к selective/lazy hydration при росте объёма. Двухфазный bootstrap (вывод S0/S6, §4.4) стоит. NB: подробность «CRDT точечно (описания)/LWW» в этой проверке отдельно не подтверждена — деталь не несёт проектной нагрузки. |
| [5] | Sentry/Mattermost: один build-артефакт + рантайм-фичефлаги/edition-plan-чеки, НЕ build-time `#ifdef`/разные бинари; self-hosted-enterprise = те же экраны, гейт по license/plan | **SUPPORTED** | Подтверждено: Mattermost релизит один артефакт (Cloud rings → self-managed T-0), edition-различия — license/subscription-чеки + feature flags в рантайме; Sentry self-hosted «functionally the same codebase», гейт — config/flags/optional-компоненты. Вывод «не форкать cloud edition, `ShellCapabilities` = рантайм-флаги» (§4.1/§4.5) стоит. |
| [4] | Slack/Notion/Linear org-switcher: top-left; «single-org невидим, multi-org явен»; липкий контекст; Enterprise Grid «семья орг» vs свитч | **SUPPORTED c уточнением** | Top-left-иконка и разделение «which org» vs «which workspace scope» (All-workspaces-фильтр vs workspace-rail) подтверждены для Enterprise Grid. **Уточнение:** в UI Slack 2024-2025 полный workspace-switcher-рельс **скрыт по умолчанию** и включается тоглом/шорткатом (⌘/Ctrl+Shift+S) — то есть «multi-org явен» у Slack слабее буквального: явен top-left-контекст, но rail — opt-in. Проектный вывод Axioma (switcher появляется при `multiOrg`) не страдает, но формулировку «жёстко явен во всех трёх» смягчаем. Источник: slack.com/help/articles/212596808. |

**Citation-gap (не фактическая ошибка, честно фиксируем):** источник [4] цитирует Notion/Linear workspace-switcher-паттерн через синтез без отдельного прямого URL на каждую доку — прямо подтверждён только Slack. Single-org-невидимость для Notion/Linear — правдоподобное обобщение, но `[UNVERIFIED]` по прямому первоисточнику.

**Итог:** ни один load-bearing внешний факт не опровергнут (REFUTED=0). 4/5 — SUPPORTED дословно; Slack-switcher — SUPPORTED с уточнением (rail opt-in, формулировка смягчена); Notion/Linear-цитата помечена `[UNVERIFIED]` по первоисточнику. Проектные следствия Фазы 04 (инверсия admin-UI, sync-индикатор по `remoteSync`, двухфазный bootstrap, один артефакт + `ShellCapabilities`) остаются в силе.
