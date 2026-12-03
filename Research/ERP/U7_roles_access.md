---
title: "U7 — Ролевая система и модель доступа (Фаза 06)"
project: AxiomaErpSdk
type: research
date: 2026-07-07
status: done
tags: [axioma, research, authz, rbac, abac, rebac, authorization, rls, policy-first, axioma_authz, phase-06]
created: 2026-12-02
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/erp/research/U7_roles_access.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Current/erp/research/U7_roles_access.md"
archive_git_blob: 04f4c62927063a6fa95a3c4c1d9fd5b918146244
---

# U7. Ролевая система и модель доступа

> Исследование для дизайн-программы Axioma (AxiomaErpSdk / AiFina / AiResto), вход в Фазу 06 «Roles & Access».
> State of art на середину 2026. Внешние факты — с источниками (раздел «Источники»).
> Контекст-инварианты (НЕ пересматриваются): P-1 Policy-First (права декларативно в `axioma_data`),
> `org_id`-scope как инвариант, PG RLS как вторая линия tenant-изоляции, полный read-audit, делегирование
> `expires_at` встроено в модель ролей. Три контура деплоя (D28): standalone (offline, SQLite) / local-server / cloud (Serverpod+PG).

## TL;DR — ключевые выводы

1. **Индустрия 2025-2026 не выбирает «RBAC vs ABAC vs ReBAC» — она их слоит.** Консенсус: RBAC как «пол, а не потолок» (стабильные должностные роли + SoD, понятно аудитору), ABAC-оверлей для контекста (тенант, юрлицо, состояние workflow, сумма, время, канал UI/API/agent), ReBAC-оверлей для владения/шаринга/делегирования (owner-of, approver-for, delegate-of). Для ERP с org-tenancy + custom-роли + resource-level + делегирование целевая модель — **гибрид RBAC+ABAC с точечным ReBAC на владение/делегирование**, а не чистая одна парадигма. → Axioma Фаза 06: `axioma_authz` = RBAC-ядро (роли→abilities) + ABAC-условия (AXF-предикаты над атрибутами subject/resource/context) + узкий ReBAC на ownership/delegation. Источники [1][2].
2. **Внешний authz-сервис (OpenFGA/SpiceDB/Zanzibar) архитектурно несовместим со standalone-контуром.** Это сетевые сервисы (HTTP/gRPC), Dart-пакеты `openfga` — лишь клиенты к внешнему серверу, offline не работают. Для Axioma, где standalone = один процесс Flutter+SQLite без сети, **сетевой PDP — дисквалификатор** (тот же класс запрета, что «нет сетевой ФС для SQLite» в R6). → Zanzibar-движки отвергаются как основа; максимум — опциональный внешний кэш для cloud-контура, но не источник истины. Источники [2][4][6].
3. **Из embedded-движков в Dart реально существуют только два: `casbin` (dart) и `cedar-dart`.** Oso/Polar, SpiceDB — Dart-портов НЕТ. `casbin` dart — активно поддерживается (v1.8.0 дек 2025, обновление май 2026, ACL/RBAC/ABAC, чистая библиотека, offline). `cedar-dart` (celest-dev) — pure-Dart реализация Cedar, но **экспериментальна: нет релизов, нет пакета на pub.dev, prototype-stage** — только spike/fork-and-harden. Референсный Cedar (Rust) — production-grade, но втягивать Rust-FFI/микросервис ломает Dart-native + offline. → Готовый движок «as-is» под наши инварианты не ложится; casbin-dart годен как **внутренний матчер-компонент**, не как весь пакет. Источники [4][5][8][10].
4. **Serverpod даёт только scopes, не RBAC.** Из коробки: `requireLogin`, `requiredScopes` (AND-семантика), scope = произвольная строка на `UserInfo`, `updateUserScopes()`. Ролей/permissions как отдельных концептов НЕТ — их моделируешь сам, транслируя роли→scopes при логине. Это дыра: нет resource-level, нет ABAC-условий, нет делегирования, нет custom-ролей UX, нет единого PDP для UI/MCP/RLS. → Serverpod-scopes = тонкий транспорт результата решения на endpoint-гейт, но **не** модель прав. Источник [3].
5. **AzGuard (Laravel, CoreX) — концептуальный референс, код НЕ портируется.** Ценная модель: code-first (роли/permissions/panels = enums/классы, не magic strings), refactor-safe, декларативные атрибуты (`#[CheckPermission]`, policy autodiscovery), multi-panel scopes. → В Dart переиспользуем именно **паттерн «права как типизированный код, ревьюится в PR, deny-by-default»** — он идеально ложится на manifest-permissions модулей (03 §7: `plg_wms.receipt.post` как объявленная ability). Код (PHP/Laravel-Gate) не берём.
6. **Ключевое архитектурное следствие: единый Policy Decision Point (PDP) — обязателен.** Инвариант P-1 (права в `axioma_data`) + требование «UI + API + MCP + RLS из одного источника прав» ⇒ `axioma_authz` должен экспонировать **одну функцию решения** `can(subject, action, resource, context) → Decision` и один источник декларации ролей/политик. UI composition-gate (04 §5.1 фильтр «роль/персона»), command-bus permission-гейт (03 §7.1), MCP-tier gating (04 INV-ASK-1) и генерация PG RLS-предикатов — все четыре потребителя одного PDP, а не четыре параллельные реализации (иначе повторяем боль 1С §3.6 «RLS в бизнес-логике, любая ошибка → утечка»). Источники [1][2].
7. **Рекомендация (с оговоркой — финал в Фазе 06): собственный пакет `axioma_authz` = RBAC+ABAC-гибрид, где ABAC-условия выражены на уже существующем AXF-DSL, а casbin-dart рассматривается как опциональный внутренний матчер, не как каркас.** Чистые Serverpod-scopes недостаточны (п.4), Cedar-подобный внешний движок под Dart-offline незрел/тяжёл (п.3). Собственный пакет даёт: контроль над offline-инвариантом, единый PDP, нативную стыковку с manifest-permissions и AXF, генерацию RLS из тех же политик.

---

## 1. Модель авторизации: RBAC / ABAC / ReBAC / гибрид

### 1.1 Что говорит индустрия 2025-2026

Практика IAM/ERP сместилась от «выбери одну парадигму» к **слоёной композиции** (источники [1][2]):

| Слой | Роль в модели | Что кодирует | Пример для ERP |
|:---|:---|:---|:---|
| **RBAC** (баз) | «пол» — стабильные entitlements | должностные/тенант-роли, SoD | Главбух, Бухгалтер, Оператор-кассир, orgAdmin |
| **ABAC** (оверлей) | динамический контекст | тенант, юрлицо, состояние документа, сумма, время, канал (UI/API/agent), риск | «провести платёж можно только в статусе draft и сумма ≤ лимита роли» |
| **ReBAC** (узкий) | владение/шаринг/делегирование | owner-of, approver-for, delegate-of, member-of | «видит только контрагентов своего ЦФО, если не делегировано» |

Почему не одна парадигма:
- **Чистый RBAC** → role explosion (роль на каждый тенант×отдел×статус), плохо выражает resource-level и временное делегирование — ровно требование заказчика (custom-роли + доступ к конкретным ресурсам) ломает RBAC-only.
- **Чистый ABAC** → attribute explosion, тяжело аудитору и не-техническому админу; но незаменим для контекстных условий.
- **Чистый ReBAC** (Zanzibar) → лучший для графа шаринга, но требует граф-хранилища и обычно отдельного сервиса (дисквалификатор для offline, §2).

**Тренды, прямо релевантные Axioma:**
- **Authorization governance как first-class**: версионирование политик, объяснимость решения («почему разрешено?»), audit-trail на каждое решение, периодическая рецертификация ролей владельцем-бизнесом — не только централизованным IT. → ложится на наш read-audit (P-1) и на «custom-роли UX» Фазы 06.
- **Централизованный PDP вместо inline-логики**: контекстные решения выносятся из кода приложения в единый policy-слой, логирующий каждое решение. → прямое подтверждение необходимости единого PDP (п.6 TL;DR), антипаттерн — «скрытые tenant-проверки в коде» = боль 1С §3.6.
- **Agentic/AI-workflow → runtime authorization**: AI-агент, зовущий tool («провести счёт»), требует scoped-решения на каждое действие, а не login-time роль; «человек vs агент», «high-risk», «anomaly» — как атрибуты. → это **уже** заложено в AI-Tier (04 §7, INV-ASK-1): tier команды = атрибут в ABAC-решении PDP.

### 1.2 Проектное следствие для Axioma

Целевая модель Фазы 06 — **RBAC+ABAC гибрид с узким ReBAC**:
- **RBAC-ядро**: предопределённые роли (главбух / бухгалтер / сотрудник / orgAdmin) + **custom-роли** (админ org собирает роль из набора abilities; ability = manifest-permission модуля, напр. `plg_wms.receipt.post`, 03 §7.1).
- **ABAC-условия** на роль/ability: предикаты над атрибутами (`resource.state`, `resource.amount`, `subject.cost_center`, `context.channel`, `context.ai_tier`) — выражены на **AXF-DSL** (тот же язык constraint-contract UI, 04), а не на новом языке политик.
- **Узкий ReBAC**: ownership-рёбра (`owner_of`, `delegate_of` c `expires_at`) — не полный граф Zanzibar, а таблицы рёбер в `axioma_data`, проверяемые тем же PDP.

---

## 2. Готовые движки и стандарты: пригодность под 3 контура

Оценка сквозь жёсткий фильтр Axioma: **Dart-native + offline standalone**. Внешний сетевой authz-сервис в standalone **недоступен** — это дисквалификатор (аналог запрета сетевой ФС для SQLite в R6).

| Движок | Модель | Dart-поддержка | Offline/embedded | Вердикт для Axioma |
|:---|:---|:---|:---|:---|
| **Cedar** (AWS) | RBAC+ABAC, policy-as-code, формально верифицирован | `cedar-dart` (celest-dev) — pure-Dart, но **нет релизов/пакета, prototype** [8] | ✅ если дозреет (pure-Dart) | Референс семантики; как код — **spike-only**, не прод. Rust-ядро — production, но FFI/сервис ломает Dart-native |
| **OpenFGA** (Zanzibar, CNCF) | ReBAC-граф | пакет `openfga` = **клиент** к серверу [6] | ❌ нужен запущенный сервер+PG | **Отвергнут**: сетевой сервис, offline невозможен |
| **SpiceDB** (Authzed) | ReBAC-граф | Dart-клиента нет (ручной gRPC) [4] | ❌ сервис-центричный | **Отвергнут**: то же + нет Dart SDK |
| **Oso / Polar** | policy-язык, embedded | **Dart-порта НЕТ** (Rust/Go/Py/JS/…) [4] | ✅ в других языках | **Отвергнут**: нет Dart, порт Polar-парсера/эвалуатора нетривиален |
| **Casbin** (`casbin` dart) | ACL/RBAC/ABAC, matcher-выражения | ✅ нативный пакет, v1.8.0 дек 2025, upd май 2026 [5][10] | ✅ чистая библиотека, offline | **Кандидат во внутренний матчер** (не каркас): ReBAC слабее, семантика классическая, но зрелость лучшая среди embedded-Dart |

**Вывод по движкам:** ни один готовый движок не ложится «as-is» под все три контура одновременно.
- Zanzibar-класс (OpenFGA/SpiceDB) — вне игры из-за offline.
- Cedar-Dart — правильная семантика (policy-as-code, верифицируемость — ценно для фискального домена), но незрел; ставить прод на него сейчас рискованно.
- Casbin-Dart — единственный зрелый embedded-Dart, но это **компонент** (matcher + policy storage adapters), а не готовая ERP-модель ролей: custom-роли UX, resource-taxonomy, делегирование `expires_at`, интеграцию с manifest/RLS/MCP всё равно строим сами.

## 3. Serverpod-native: что даёт, где дыра

Из коробки (источник [3]):
- `requireLogin` (гейт «залогинен»), `requiredScopes` на endpoint (**AND**-семантика при списке).
- Scope = произвольная строка на `UserInfo`; `Users.updateUserScopes()` заменяет набор; новый юзер — без scopes.
- Кастомные scopes через расширение `Scope` (напр. `userRead`, `userWrite`).

**Дыры (для ERP критичны):**
- Нет концептов «роль» и «permission» как отдельных сущностей — только плоские scopes.
- Нет resource-level (scope глобален, не «этот документ»).
- Нет ABAC-условий (состояние/сумма/канал).
- Нет делегирования с `expires_at`.
- Нет custom-роли UX (админ org не может собрать роль в UI — scopes хардкодятся в коде).
- Нет единого PDP: scope-проверка живёт на endpoint, UI/MCP/RLS о ней не знают.

**Проектное следствие:** Serverpod-scopes оставляем как **тонкий транспортный гейт на endpoint** (cloud-контур), куда `axioma_authz` кладёт уже вычисленный результат (напр. effective-scopes из решения PDP). Это НЕ модель прав — модель в `axioma_authz`. В standalone/local Serverpod-auth вообще может отсутствовать — тем важнее, что источник истины прав не в Serverpod.

## 4. AzGuard (CoreX/Laravel) — референс модели, не код

AzGuard = code-first RBAC для Laravel. Переиспользуем **концепт**, не код (Dart ≠ PHP):
- **Права как типизированный код** (enums/классы, не magic strings) → refactor-safe, ревьюится в PR. В Axioma-эквивалент: ability = объявленный manifest-permission (`plg_*.*`), проверяемый статически в RegHub Stage A (03 §7.1 «код ⊆ декларация»).
- **Декларативные атрибуты** (`#[CheckPermission]`, policy autodiscovery) → в Dart-эквивалент: аннотация/декларация permission на command-handler (уже канон 03 §7.1 «permission обязателен на command»).
- **Multi-panel scopes** → аналог двух admin-ярусов instanceAdmin/orgAdmin (04 §2.3) и persona-профилей.
- **deny-by-default** → сквозной инвариант Axioma (03 §7.1, 04 §5.1).

Явно: **код AzGuard (Laravel Gate/Policy, Eloquent) в Dart не портируется** — берём только структуру модели «roles → abilities → policies, code-first, deny-by-default».

## 5. Интеграция со стеком: единый источник прав

Требование Фазы 06: один источник прав для **UI + API + MCP + RLS**. Схема единого PDP:

```
                 ┌─────────────────────────────────────┐
                 │  axioma_authz (PDP)                  │
                 │  can(subject, action, res, ctx)      │
                 │  ← роли/policies декларативно в       │
                 │    axioma_data (P-1 Policy-First)     │
                 └───────────────┬─────────────────────┘
        ┌────────────┬───────────┼────────────┬─────────────┐
        ▼            ▼           ▼            ▼             ▼
   UI composition  command-bus   MCP tools   PG RLS       read-audit
   gate (04 §5.1)  permission    tier-gate   предикаты    (P-1: кто
   роль/персона    (03 §7.1)     (04 INV-    генерятся    читал)
   deny-by-default единый write  ASK-1)      из тех же
                   -path         Tier→ctx    policies
```

| Потребитель | Как стыкуется | Канон |
|:---|:---|:---|
| **UI (composition-gate)** | шаг 2 алгоритма слияния «роль/персона × … deny-by-default» зовёт PDP → скрывает (не disable) неразрешённые вклады | 04 §5.1, §2.3 |
| **API / command-bus** | permission на каждой команде (единый write-path UI+auto+AI) → гейт вызывает PDP перед handler | 03 §7.1, §3 (§304) |
| **MCP** | tier команды (0/1/2/3) = атрибут `context.ai_tier` в ABAC-решении; Tier 2/3 write → structured confirmation | 04 §7, INV-ASK-1; 03 §7.1 |
| **PG RLS (вторая линия)** | RLS-предикаты **генерируются из тех же policies** (org_id + resource-scope), не пишутся вручную → лечит боль 1С §3.6 «RLS в бизнес-логике» | 00 D28, `01` §7; 1C-pain §3.6 |
| **read-audit** | PDP логирует каждое решение по sensitive-ресурсам (зарплата/контрагенты) | P-1; 1C-pain §3.6 |
| **manifest-permissions** | ability, объявленная модулем (`plg_wms.receipt.post`), автоматически попадает в каталог abilities для сборки custom-ролей | 03 §7.1 |
| **delegation** | ребро `delegate_of` c `expires_at` в `axioma_data` → PDP учитывает при решении, просрочка = авто-отзыв | P-1; 1C-pain §3.6 |

**Инвариант единственности:** одна декларация прав → четыре потребителя. Дублирование логики прав (как в 1С: отдельно роли конфигуратора + отдельно RLS-условия на языке запросов) — прямо запрещено; это источник утечек §3.6.

**Контурная асимметрия (defense-in-depth, D28):**
- standalone: PDP (одна линия) + repository-scope + SQLCipher; RLS отсутствует (нет PG) — PDP несёт всю нагрузку.
- local-server: + PG RLS если PG.
- cloud: + PG RLS **обязательна** (генерится из policies) + Serverpod-scopes как endpoint-транспорт.
Логическая модель прав **идентична** во всех трёх (как модель данных в D28) — отличается только глубина defense-in-depth.

## 6. Options: `axioma_authz` — готовое vs custom (финал в Фазе 06)

Сравнение трёх каркасных вариантов (детали см. `options_compared`):

| Критерий | A. Serverpod-scopes (+ своя DB-модель) | B. Cedar-подобный policy-движок (cedar-dart / Rust-FFI) | C. Собственный `axioma_authz` (RBAC+ABAC-гибрид, AXF-условия, casbin как опц. матчер) |
|:---|:---|:---|:---|
| Offline standalone | ✅ (своя модель) но scopes глобальны | ⚠️ cedar-dart незрел; Rust-FFI ломает Dart-native | ✅ pure-Dart, offline by design |
| Resource-level / ABAC | ❌ нет | ✅ сильная сторона Cedar | ✅ через AXF-предикаты |
| Custom-роли UX | ❌ строим сами | ⚠️ policy-язык не для не-тех админа | ✅ проектируется под заказчика |
| Единый PDP (UI/API/MCP/RLS) | ❌ scope только endpoint | ⚠️ движок есть, интеграцию строим | ✅ по замыслу единый |
| Стыковка с manifest/AXF | ❌ | ⚠️ второй язык политик | ✅ нативно (AXF уже в стеке) |
| Зрелость/риск | ✅ низкий, но недостаточен | ❌ высокий (prototype/FFI) | ⚠️ пишем сами, но контролируем |
| Верифицируемость политик | ❌ | ✅ формальная (Cedar) | ⚠️ через property-тесты |

**Рекомендация (оговорка: финал — Фаза 06):** вариант **C — собственный `axioma_authz`**, RBAC+ABAC-гибрид с ABAC-условиями на AXF-DSL и узким ReBAC (ownership/delegation-рёбра). `casbin-dart` держать в поле зрения как **опциональный внутренний matcher-компонент** (переиспользовать зрелый evaluator вместо написания своего), но не как каркас модели. Cedar-семантику держать как **референс для будущей верифицируемости** (если cedar-dart дозреет — точечно применить к фискально-чувствительным политикам). A (Serverpod-scopes) — только транспортный слой внутри C, не самостоятельное решение.

## 7. Scope Roadmap Фазы 06

Что проектировать (артефакты дизайн-фазы, кода НЕ пишем):
1. **Модель ролей**: сущности `role` / `ability` / `role_ability` / `user_role`; предопределённые роли (главбух/бухгалтер/сотрудник/orgAdmin/instanceAdmin) + механизм custom-ролей; SoD-констрейнты. Ability ≡ manifest-permission (мост к 03 §7.1).
2. **Resource-taxonomy**: классификация ресурсов (entity-типы ядра + `plg_*` модулей) и action-набор (read/create/post/approve/export…); sensitivity-уровни (для read-audit).
3. **ABAC-условия**: как policy-предикат выражается на AXF (`resource.state`, `resource.amount`, `subject.cost_center`, `context.channel`, `context.ai_tier`); библиотека типовых предикатов.
4. **Delegation**: ребро `delegate_of` с `expires_at`, scope делегируемого (роль/ability/ресурс), авто-отзыв, аудит выдачи/отзыва.
5. **Единый PDP-контракт**: сигнатура `can(subject, action, resource, context) → Decision{allow, reason, obligations}`; explain-режим («почему разрешено/запрещено» — governance-требование §1.1); детерминизм и латентность (бюджет p99, аналог SP-11).
6. **Интеграция-мосты (4 потребителя)**: composition-gate (04 §5.1), command-bus permission (03 §7.1), MCP tier→context (04 INV-ASK-1), **генерация PG RLS-предикатов из policies** (ключевой спайк — доказать на PG, что RLS выводится из той же декларации, не пишется руками).
7. **Custom-роли UX**: экран сборки роли из каталога abilities (пришедших из manifest'ов модулей); delegation-UI (выдать право с датой); role-review/рецертификация (governance).
8. **ADR-набор Фазы 06**: «Единый PDP `axioma_authz`», «RBAC+ABAC-гибрид, ABAC на AXF», «RLS генерируется из policies», «Serverpod-scopes = транспорт, не модель», «casbin-dart как опц. matcher / cedar как референс-семантика».
9. **Спайк риска**: SP-authz-1 — генерация PG RLS из декларативных policies (эквивалентность решения PDP и RLS-фильтра на одинаковом наборе); SP-authz-2 — латентность PDP p99 в горячем write-path (command-bus).

**Предпосылки/зависимости:** зависит от `axioma_data` (D7/D8 — где живут декларации, P-1), manifest-модели (03 §7), AXF-DSL (04), AI-Tier (ADR-010, 04 §7). Блокирует: полноценный multi-tenant cloud (M3.1 RLS per org_id) и custom-роли — требование заказчика.

---

## Верификация (adversarial)

Adversarial-проверка несущих внешних фактов (RAG perplexity-web, 2026-07-07). Все ранее помеченные как «непроверенные» — **подтверждены**; REFUTED нет.

| Факт | Вердикт | Основание |
|:---|:---|:---|
| `casbin` (dart) v1.8.0; semver-тег дек 2025, обновление на pub.dev ~май 2026 | **SUPPORTED** | Flutter Gems: «Latest Version 1.8.0 (Dec, 2025)», «Last updated: May 18, 2026»; pub.dev publisher casbin.org — 1.8.0. Даты в тексте совпадают дословно. [5][10][11] |
| `casbin` (dart) — ACL/RBAC/ABAC, чистая in-process библиотека, offline | **SUPPORTED** | Порт Apache Casbin (upstream `apache/casbin-dart-casbin`); matcher-выражения ACL/RBAC (`g`)/ABAC (`eval`, атрибуты на `r.sub/r.obj`); решение считается локально, без сети. [5][10][11] |
| `cedar-dart` (celest-dev) — нет релизов, нет пакета на pub.dev, prototype | **SUPPORTED** | GitHub repo: «No releases published», «No packages published»; на pub.dev нет `cedar`/`cedar_dart` от celest-dev (Cedar используется внутри Celest Cloud Auth, но не как отдельная pure-Dart библиотека). [8] |
| Serverpod: `requiredScopes` — AND-семантика; нативного RBAC (роль/permission/resource-level) нет | **SUPPORTED** | docs.serverpod.dev/concepts/authentication/basics; отдельный issue #3267 подтверждает намеренную AND/intersection-семантику (не any-of); discussions #2119/#2668 — RBAC «на тебе», scopes = плоские строки. [3] |
| Oso/Polar — Dart-порта нет (Python/Node/Go/Java/Ruby/Rust; Oso Cloud +C#) | **SUPPORTED** | osohq.com/docs/reference/sdks/overview; ни локальной библиотеки, ни Cloud SDK для Dart/Flutter. [4] |
| OpenFGA — Dart-пакет = HTTP-клиент к внешнему серверу, offline невозможен | **SUPPORTED** | Пакет `openfga` на pub.dev — community `amondnet/openfga.dart`, клиент к remote OpenFGA-инстансу (не официальный от OpenFGA-org). Сам сервер OpenFGA требует запущенный процесс + БД. [6] |
| SpiceDB — готового Dart-клиента нет (генерация из gRPC/proto вручную) | **SUPPORTED** | Authzed офиц. SDK: Go/Java/Node/Python/Ruby — Dart отсутствует; community-список тоже без Dart; путь — генерить stub из `authzed/api` proto. [4] |

Уточнения точности (не меняют выводов): upstream casbin-dart — **Apache**-проект (`apache/casbin-dart-casbin`, publisher casbin.org), не отдельный сторонний форк; пакет `openfga` на pub.dev — **community** `amondnet/openfga.dart`, а не официальный от OpenFGA-org. На вердикты §2 (Zanzibar-класс отвергнут по offline; casbin — единственный зрелый embedded-Dart; cedar-dart незрел) это не влияет.

Осталось для PoC Фазы 06 (гипотезы интеграции, кодом не подтверждены): (а) пригодность casbin-dart как внутреннего matcher'а для ABAC-предикатов над AXF-DSL — SP-authz; (б) генерация PG RLS из тех же policies — SP-authz-1; (в) латентность PDP p99 в write-path — SP-authz-2.

---

## Источники

1. Sysgenpro — ERP Authorization Governance Model — https://sysgenpro.com/resources/erp-authorization-governance-model
2. Permit.io — MCP in ERP: runtime authorization — https://www.permit.io/blog/mcp-in-erp-runtime-authorization
3. Serverpod docs — Authentication basics (scopes / requiredScopes) — https://docs.serverpod.dev/concepts/authentication/basics
4. Oso — AWS Cedar alternatives / authorization tools — https://www.osohq.com/learn/aws-cedar-alternatives-authorization-tools
5. Casbin — overview (multi-language, Dart) — https://casbin.org/docs/overview/
6. OpenFGA — repositories (server + clients) — https://github.com/orgs/openfga/repositories · pub: https://pub.dev/packages/openfga/versions
7. sph.sh — External authorization management systems — https://sph.sh/en/posts/external-authorization-management-systems/
8. cedar-dart (celest-dev) — Dart implementation of Cedar — https://github.com/celest-dev/cedar-dart
9. Cedar policy engine (Rust reference) — https://github.com/cedar-policy/cedar · doc history https://docs.cedarpolicy.com/other/doc-history.html
10. casbin dart package — https://pub.dev/packages/casbin/versions · publisher https://pub.dev/publishers/casbin.org/packages · upstream https://github.com/apache/casbin-dart-casbin
11. Flutter Gems — casbin (Latest 1.8.0, Dec 2025; upd May 18 2026) — https://fluttergems.dev/packages/casbin/ · Serverpod requiredScopes AND-semantics issue — https://github.com/serverpod/serverpod/issues/3267 · OpenFGA Dart client — https://github.com/amondnet/openfga.dart
