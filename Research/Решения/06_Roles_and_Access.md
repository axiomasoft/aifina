---
title: "06 — Roles & Access: ролевая система и единый PDP"
project: Axioma (AxiomaErpSdk / AiFina / AiResto / RegHub)
type: design-spec
status: "reviewed (RV-2 2026-07-07 — правки внесены: 1 blocker / 14 issue / 8 nit; RV-8 2026-07-07 — Δ06-1 spot+staleness, INV-AZ-4 реконсиляция, +§6.6 manifest∩PDP)"
created: 2026-07-07
inputs: [00_MASTER_PLAN_V3, 01_Data_Model_and_Tax_Engine, 03_Developer_SDK_and_Module_Platform, 04_UI_Shell_and_Interface, U7_roles_access, R4_1c_analysis, "03_1C_Pain_Analysis (AiFina)", "ADR-010 AI Write Tiers"]
tags: [axioma, authz, rbac, abac, rebac, pdp, rls, delegation, sod, axioma_authz, phase-06]
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/erp/06_Roles_and_Access.md"
archive_git_blob: b5e9ad68f66435addb0854a9e05d916d6f86ee68
---

# 06. Roles & Access: ролевая система и единый PDP

> **Назначение.** Самодостаточная спецификация системы прав Axioma на SDK-уровне: модуль
> **`axioma_authz`** (№16), гибридная модель RBAC+ABAC+узкий ReBAC, модель данных `authz_*`,
> единый Policy Decision Point `can(subject, action, resource, context) → Decision` и его
> четыре потребителя+аудит (UI composition-gate, command-bus, MCP tier-gate, генерация PG RLS,
> read-audit). Документ **финализирует D42** (был провизорным) и закрывает Фазу 06
> дизайн-программы (00 §2.3).
>
> **Место в каноне.** Подчиняется `00_MASTER_PLAN_V3.md` (D28 три контура, D30 иерархия SDK,
> D42) и `01_Data_Model_and_Tax_Engine.md` (принципы P1–P10, конвенции таблиц §1.1, инварианты
> §9.1). Достраивает `03_…` §7 (manifest-permissions, deny-by-default) и `04_…` §1.3/§2.3/§5.1/§7
> (персоны, admin-ярусы, composition-gate, INV-ASK-1) — **не пересматривает, а формализует**
> модель, на которую они ссылались словом «роль». Грунт-исследование: `research/U7_roles_access.md`
> (верифицировано 2026-07-07, REFUTED нет). Анти-канон: 1С-боль §3.6 «RLS в бизнес-логике,
> всё-или-ничего, нет read-аудита, нет делегирования» ([[03_1C_Pain_Analysis (AiFina)]]).
>
> **Ключевой тезис.** Права — это **данные, не код**: та же философия, что P1 rules-as-data
> для налогов. Одна декларация прав в `axioma_data` → одна функция решения → четыре потребителя.
> Дублирование логики прав (роли отдельно, RLS отдельно, UI-скрытие отдельно — как в 1С)
> **запрещено конструкцией**: у потребителей физически нет собственной модели прав, только
> вызов PDP. Deny-by-default — сквозной: незаявленное право не существует, не назначенное —
> не действует, не разрешённое — не рендерится.
>
> **Скоуп.** Авторизация (authorization). Аутентификация (кто это) — вне скоупа: subject
> приходит из грани `Session` (`axioma_contracts`), её реализация per-контур зафиксирована
> в 00 §5 (локальный пользователь / JWT / JWT+2FA) и здесь не пересматривается.

---

> **⚠ Ретро-дельта Фазы 07 (Internationalization) → `07_Internationalization.md` §10.3 (Δ06-1).**
> Атрибутный словарь §4.2 += `resource.currency`; шаблон «Лимит суммы» — только same-currency
> либо конверсия в functional currency org по **последнему spot-курсу со staleness-guard**
> (+obligation); устаревший или отсутствующий курс → deny (RV-8: closing-курс давал
> stale-rate-обход SoD — 07 §3.4); лимиты ролей номинируются в functional currency org.
> Канон дельт — 07 §10.

## 0. Обзорная карта: один PDP, четыре потребителя + аудит

```
                        axioma_data (P-1 Policy-First)
                        роли · abilities · политики · рёбра
                        делегирования/ownership — ЗАПИСИ в БД
                                      │
                                      ▼
                 ┌─────────────────────────────────────────┐
                 │  axioma_authz (№16) — единый PDP         │
                 │  can(subject, action, resource, context)  │
                 │        → Decision{effect, obligations,    │
                 │                   reason, trace}          │
                 │  pure Dart · offline · детерминизм        │
                 └───────┬──────────┬──────────┬────────┬───┘
                         ▼          ▼          ▼        ▼
                  UI composition  command-bus  MCP    PG RLS
                  gate (04 §5.1   permission   tier-  предикаты
                  шаг 2, hide     гейт (03     gate   ГЕНЕРИРУЮТСЯ
                  не disable)     §7.1, единый (ADR-  из тех же
                                  write-path)  010,   политик
                                               INV-   (cloud/PG —
                                               ASK-1) вторая линия)
                         └──────────┴──────────┴────────┘
                                      │
                                      ▼
                          read/decision-audit (P-1):
                          sensitive-чтения и все write-решения
                          — в журнал; аудитор видит «кто смотрел»
```

Пять свойств конструкции, каждое — прямой ответ на боль 1С §3.6:

| Боль 1С | Ответ Axioma | Где |
|:---|:---|:---|
| RLS — собственная реализация в бизнес-логике; ошибка условия → утечка | RLS-предикаты **генерируются** из тех же политик, руками не пишутся | §6.4, ADR-050 |
| Права «всё или ничего» на объект конфигурации | ability-гранулярность (resource × action) + ABAC-условия (статус/сумма/канал) | §3, §4 |
| Нет «кто что читал» | read-audit как obligation PDP по sensitivity-уровню | §6.5 |
| Делегирование = правка роли в конфигураторе | first-class ребро `delegate_of` с обязательным `expires_at`, авто-истечение | §7.4 |
| Изоляция shared-базы на совести разработчика | `org_id`-scope — инвариант I8 + RLS вторая линия; кросс-org решение невыразимо | §5.4, INV-AZ-2 |

---

## 1. Модель авторизации: три слоя (финализация D42)

### 1.1 Решение

**D42 финализируется без изменения сути**: гибрид **RBAC (пол) + ABAC (оверлей) + узкий ReBAC
(рёбра владения/делегирования)** в собственном pure-Dart пакете `axioma_authz`. Индустриальный
консенсус 2025–2026 «слоить, а не выбирать» (U7 §1.1) подтверждён; внешние Zanzibar-движки
(OpenFGA/SpiceDB) дисквалифицированы standalone-контуром (сетевые), cedar-dart незрел
(prototype, нет релизов), Dart-`casbin` — 0.1.0/дормант 3 года (RV-2 I9), Serverpod-scopes —
не модель прав (U7 §2–3, все факты SUPPORTED; версии перепроверены Perplexity 2026-07-07).

| Слой | Что кодирует | Носитель | Пример |
|:---|:---|:---|:---|
| **RBAC** | стабильные должностные полномочия + SoD | `authz_role` → `authz_role_ability` | Главбух может `fin.entry.post` |
| **ABAC** | контекст: статус, сумма, канал, ai_tier, время | AXF-предикат в `authz_policy` | «post разрешён, если `resource.state == draft` и `resource.amount_minor <= subject.post_limit_minor`» |
| **ReBAC (узкий)** | владение и делегирование | рёбра `authz_resource_grant`, `authz_delegation` | Сотрудник видит **свои** авансовые; главбух делегирует закрытие месяца зам-у до 15.08 |

Разграничение ответственности слоёв — нормативное (антидоты к вырождению модели):

- **Не выражать контекст ролями** (анти-role-explosion): роль «бухгалтер-до-100тыс» запрещена —
  лимит это ABAC-условие на назначении/политике, не новая роль.
- **Не выражать должность атрибутами** (анти-attribute-explosion): «если у пользователя стаж > N
  и отдел = бухгалтерия, то…» запрещено — должностные полномочия только через роль, понятную
  аудитору и владельцу.
- **Не расширять ReBAC до графа шаринга**: только предзаданные типы рёбер (`owner_of`,
  `delegate_of`, `grant_on`), без транзитивных вычислений по графу (Zanzibar-класс задач
  вне скоупа v1 — Обсуждение §13.3).

### 1.2 Словарь терминов (нормативный)

| Термин | Определение |
|:---|:---|
| **subject** | Принципал решения: `{user_id, org_id, roles[], attrs{}}` + акторный оверлей (см. actor) |
| **actor** | Кто физически действует: `user` / `ai` (+обязательный `initiator_user_id`) / `system` / `vendor` (Law Watch, ADR-010-amendment). AI никогда не субъект прав сам по себе — права всегда ⊆ прав инициатора |
| **ability** | Атом права: строка `<ns>.<resource>.<action>` (`fin.entry.post`, `plg_wms.receipt.post`). **Ability ≡ manifest-permission** (03 §7.1): у ядра и модулей один каталог |
| **role** | Именованный набор abilities (+опц. условия): builtin или custom |
| **policy** | ABAC-правило: (ability | role) × AXF-предикат × effect/obligations |
| **grant** | ReBAC-ребро: ownership или ресурсный допуск конкретному субъекту |
| **delegation** | Временная передача роли/ability с обязательным `expires_at` |
| **Decision** | Результат PDP: `{effect: allow/deny, obligations[], reason, trace}` |
| **obligation** | Обязательство, сопровождающее allow: `confirm` (Tier ≥ 2), `auditRead`, `reasonRequired`, `dualControl` |
| **PDP / PEP** | Decision point — `axioma_authz`; enforcement points — четыре потребителя §6. PEP не принимает решений, только исполняет Decision |

### 1.3 Чего в модели НЕТ (by design)

- **Нет иерархии ролей** (наследование role-extends-role): плоские роли + композиция abilities.
  Иерархия — источник непрозрачности для аудитора и role-explosion через полшага; повторное
  использование — клонированием шаблона (§7.3), связь остаётся видимой в данных.
- **Нет negative-permissions** («всё, кроме X»): только аддитивные allow поверх deny-by-default.
  Deny-правила существуют лишь как **SoD-констрейнты времени сборки** (§7.5), не как runtime-слой —
  иначе порядок применения политик становится семантикой (боль «priority sorcery», ср. 04 §5.1).
  **Единственное санкционированное исключение (RV-9, канон 09 §3.1):** `ai_forbidden`-abilities
  (§2.2) — при регистрации каталога SDK автоприкрепляет guard `context.actor_kind != 'ai'` ко всем
  их политикам (§3.4); это каталожный deny-паттерн времени регистрации (носитель money-exclusion
  INV-ASSIST-3), не runtime-слой приоритетов.
- **Нет прав на поля UI**: гранулярность — resource × action (+ sensitivity-маскирование §3.3).
  «Скрыть кнопку» — следствие решения PDP через composition-gate, не самостоятельное право.
- **Нет доступа политик к `DeployProfile`**: анти-контурный инвариант 04 §2.3 распространяется
  на policy-язык (INV-AZ-7). Контурная разница выражается только наличием/отсутствием ролей
  (`instanceAdmin`) и глубиной defense-in-depth, не ветвлением условий.

---

## 2. Модель данных: bounded context `authz_*`

Новый префикс `authz_` (канон 01 §1.1: префикс = bounded context). Все таблицы: `id ULID PK`,
`created_at`; tenant-таблицы: `org_id NOT NULL` (I8). Хранение — `axioma_data`; `axioma_authz`
владеет схемой своего контекста (миграции в цепочке ядра, D31). Изменения назначений/ролей —
обычные версионируемые записи + полный след в audit (append-only только сам audit и delegation).

### 2.1 ER-обзор

```mermaid
erDiagram
  authz_role ||--o{ authz_role_ability : "состав"
  authz_ability ||--o{ authz_role_ability : ""
  authz_role ||--o{ authz_user_role : "назначения"
  authz_user_role }o--|| core_user : ""
  authz_ability ||--o{ authz_policy : "условия"
  authz_role ||--o{ authz_policy : "условия"
  core_user ||--o{ authz_delegation : "делегирует"
  authz_delegation }o--|| authz_role : "scope: роль"
  authz_delegation }o--|| authz_ability : "scope: ability"
  core_user ||--o{ authz_resource_grant : "владеет/допущен"
  authz_ability ||--o{ authz_sod_rule : "несовместимости"
  authz_role ||--o{ authz_role_review : "рецертификация"
```

### 2.2 Таблицы (нормативно)

| Таблица | Ключевые поля | Примечания |
|:---|:---|:---|
| ★ `authz_role` | `key` (стабильный строковый id: `builtin.accountant` / `custom.<org>.<slug>`), `kind` (builtin/custom), `org_id` (NULL для builtin — глобальны, поставляются SDK), `title` JSON (l10n), `cloned_from_role_id`, `status` (active/archived) | builtin-роли read-only для org; custom — только в своём org |
| ★ `authz_ability` | `key` UNIQUE (`fin.entry.post`), `source` (core-модуль / `plg_<key>`), `resource_type`, `action`, `sensitivity` (§3.3), `risk_class` (low/high), `ai_forbidden` BOOL (RV-9: каталожное свойство — money-exclusion 09 §3.1/INV-ASSIST-3; SDK автоприкрепляет guard `context.actor_kind != 'ai'`, §3.4), `title` JSON, `status` (active/orphaned) | каталог; строки создаются регистрацией деклараций (§3.4), руками не вставляются. Деактивация модуля ⇒ `orphaned`, не delete (D33) |
| ★ `authz_role_ability` | `role_id`, `ability_id`, `condition_axf` (NULL = безусловно) | состав роли; условие — узкое (per-role), общее — в `authz_policy` |
| ★ `authz_user_role` | `org_id`, `user_id`, `role_id`, `valid_from`, `valid_to` (NULL = бессрочно), `granted_by`, `grant_reason` | назначение; `[from, to)` — конвенция 01 §1.1; история назначений не удаляется (valid_to закрывается) |
| ★ `authz_policy` | `org_id` (NULL = поставляется SDK/модулем), `target_kind` (ability/role/resource_type), `target_key`, `condition_axf`, `effect` (allow-if / obligation), `obligations` JSON, `priority` только для детерминированной сортировки trace, `source` | ABAC-слой; эффект только allow-if/obligation — deny-правил нет (§1.3) |
| ★ `authz_delegation` | `org_id`, `from_user_id`, `to_user_id`, `scope_kind` (role/ability/resource), `role_id`/`ability_id`/`resource_ref`, **`expires_at` NOT NULL**, `granted_at`, `reason`, `revoked_at`, `revoked_by` | **append-only + revoke-полем** (I2-класс); делегировать можно только то, чем владеешь сам на момент решения (§7.4) |
| `authz_resource_grant` | `org_id`, `subject_user_id`, `edge_kind` (owner_of/grant_on), `resource_type`, `resource_id`, `ability_id` (для grant_on), `granted_by`, `valid_to` | узкий ReBAC. `owner_of` обычно деривируется из `created_by` ресурса и материализуется здесь только при передаче владения |
| `authz_sod_rule` | `ability_a_id`, `ability_b_id`, `severity` (block/warn), `scope` (same-role/same-user), `rationale`, `source` | несовместимости (§7.5); поставляются SDK + модулями, org может добавлять |
| `authz_role_review` | `org_id`, `role_id`/`user_role_id`, `reviewed_by`, `reviewed_at`, `verdict` (confirm/revoke), `next_due` | рецертификация (§7.6), governance-требование U7 §1.1 |
| `authz_read_audit` | `org_id`, `user_id`, `actor_kind`, `initiator_user_id`, `resource_type`, `resource_id`, `sensitivity`, `occurred_at`, `channel` | append-only; отдельно от `sys_audit_record` — см. Обсуждение §13.2 |
| `authz_approval` | `org_id`, `resource_type`, `resource_id`, `ability_id`, `first_approver_id`, `first_approved_at`, `required_count` (дефолт 2), `status` (pending/satisfied/void), `reason` | RV-2 I7: состояние `dualControl` — command-bus пишет первый approve, второй от `!= first_approver_id` переводит в satisfied; append-only на решениях |
| `authz_rules_version` | `org_id`, `subject_user_id NULL`, `version` (монотонный счётчик), `bumped_at`, `cause` | инвалидация кэша PDP (§5.5): адресная — мутация метит затронутых субъектов (`subject_user_id`); глобальные policy-изменения бьют org-версию (`subject_user_id IS NULL`) — RV-2 I2 |

Write-решения **allow** (команда исполнилась) попадают в `sys_audit_record` вместе с самой
командой (03 §7.1 «command bus + MCP → sys_audit_record»), c полем `authz_trace_ref`. Write-решения
**deny** (команда отклонена, мутации нет) пишутся туда же как запись `action=<cmd>, outcome=denied,
authz_trace_ref` — попытка без мутации всё равно аудируется (RV-2 N2: security-релевантно, `sys_audit_record`
несёт и не-мутационные решения по командам, не только old/new).

### 2.3 Что НЕ темпорально

Роли/abilities/политики **не** битемпоральны (P3 — только для регуляторных данных): вопрос
«какие права были у X на дату D» отвечается из истории `authz_user_role.[valid_from, valid_to)` +
append-only аудита изменений, а не через knowledge time. Ретро-пересчёт прав не существует как
операция — решение PDP всегда «на сейчас». (Замер «кто мог видеть это в марте» — форензика по
аудиту, не функция PDP.)

---

## 3. Таксономия ресурсов, действий, чувствительности

### 3.1 Resource-типы

Ресурс = сущность данных или команда. Типы образуются из bounded contexts 01 §8 + `plg_*`:

| Группа | resource_type (примеры) | Источник каталога |
|:---|:---|:---|
| Финансы | `fin.entry`, `fin.account`, `fin.period` | декларации ядра (§3.4) |
| Документы | `doc.document`, `doc.draft`, `doc.attachment` | ядро |
| Контрагенты | `party.party` | ядро |
| Налоги/контент | `tax.rule` (read-only для всех кроме regcontent-акторов), `regc.package` | ядро |
| Отчёты | `rpt.definition`, `rpt.run` | ядро |
| Администрирование | `authz.role`, `authz.delegation`, `ext.plugin`, `core.org`, `sys.instance` | ядро |
| Плагины | `plg_wms.goods_receipt`, … | manifest `permissions.entities` |

### 3.2 Action-словарь (конечный, расширяется только ADR-заявкой)

| Action | Семантика | Примечания |
|:---|:---|:---|
| `read` / `list` | чтение записи / выборка | list ≠ read: список может показывать маскированный срез |
| `create` | создание (draft-статусы включительно) | |
| `update` | правка **мутабельных** сущностей | на append-only типах (I2) ability `update` невыразима — каталог её не содержит |
| `post` | проведение (Ledger.post, фискализация) | всегда `risk_class: high` |
| `reverse` | сторно | high |
| `approve` | подтверждение чужого draft | ключевой SoD-контрагент к `create` |
| `close` / `reopen` | период-закрытие (I6) | reopen ⇒ obligation `reasonRequired` |
| `post_locked` | проведение в soft-closed период (обход I6, 01 §6.3) | RV-2 I11: отдельная ability `fin.period.post_locked` (не роль `fin_director` — той в каталоге 06 нет); в builtin несёт `chief_accountant`/`owner`; всегда ⇒ obligation `reasonRequired` + high risk_class |
| `export` | выгрузка вовне (файл/API) | на sensitive-типах ⇒ `auditRead` |
| `delegate` | право делегировать (мета) | §7.4 |
| `manage` | админ-операции над типом (настройка, назначение ролей) | `authz.role.manage` — только orgAdmin |

Command-permissions модулей (03 §7.1 «permission обязателен на command») отображаются в этот же
словарь: команда `plg_wms.postGoodsReceipt` требует ability `plg_wms.receipt.post` — **никакой
второй таксономии действий у команд нет**.

### 3.3 Sensitivity-уровни (для read-audit и маскирования)

| Уровень | Примеры | Следствие |
|:---|:---|:---|
| `public` | справочники `ref_*` | — |
| `internal` | документы, проводки | обычный режим |
| `sensitive` | зарплатные данные, ПДн контрагентов, себестоимость | read/list/export ⇒ obligation `auditRead` (§6.5); в list-выдаче маскирование значений для ролей без `read` |
| `critical` | ключи/секреты модулей, лицензия | только `manage`-abilities, всегда `auditRead` + `reasonRequired` |

Sensitivity — атрибут **ability и колонок-групп** (декларация поля `sensitivity:` в схеме/`ext_field_def`),
не runtime-эвристика.

### 3.4 Регистрация каталога abilities

Единый механизм для ядра и плагинов (мост к 03 §7.1):

1. **Модуль**: `manifest.yaml → permissions` (entities/reads/commands/tools) при активации
   компилируется в строки `authz_ability` с `source = plg_<key>`. Stage A уже проверяет
   «код ⊆ декларация»; незадекларированное право **не существует** в каталоге ⇒ его нельзя
   выдать роли даже вручную.
2. **Ядро**: каждый core-модуль несёт декларацию abilities в том же формате (contributions-паттерн),
   регистрируемую на kernelBootstrap. Никаких строковых литералов прав в бизнес-коде —
   custom-lint (класс SP-9) ловит проверку права мимо констант каталога.
3. **Ретро-правка 03**: в манифест добавляется необязательная секция `permissions.abilities`
   для тонкой настройки (title/sensitivity/risk_class/SoD-пары) — см. §11.
4. **RV-9 — `ai_forbidden`-abilities**: при регистрации каталога SDK автоприкрепляет guard
   `context.actor_kind != 'ai'` ко всем политикам ability с `ai_forbidden=true` — единственный
   санкционированный deny-паттерн, явное исключение из «нет negative permissions» (§1.3). Носитель
   money-exclusion (09 §3.1/INV-ASSIST-3): все execution-class money-abilities (`payment.execute`/
   `bank.transfer.*`/`payment.settle`) декларируются с `ai_forbidden=true` — contract-тест §10.3.

---

## 4. ABAC-условия на AXF-DSL

### 4.1 Решение: один язык выражений на всю платформу

Policy-предикаты пишутся на **том же AXF-expression-DSL**, что `visibleWhen`/validation-правила
форм (03 §4, 04 §2.3) — второго языка политик не появляется (D42). Свойства AXF-выражений,
критичные для authz: whitelist-функции, нет I/O, нет рекурсии, детерминизм, сериализуемость
в данные (политика = запись в БД, P-1).

### 4.2 Атрибутный словарь (конечный, нормативный)

| Пространство | Атрибуты (v1) | Источник |
|:---|:---|:---|
| `subject.*` | `id`, `org_id`, `roles[]`, `cost_center`, `post_limit_minor` (+`post_limit_currency` = functional org, Δ06-1), custom-attrs из профиля | Session + `core_user` |
| `subject.org.*` | **(Δ06 от 09, формализовано PF-1)** org-настройки инициатора: `ai_max_tier[ability]` (per-ability потолок автономии, дефолт из ADR-069), `ai_tier3_enabled` (bool, org-opt-in Tier 3); расширение — только через словарь (та же дисциплина). RV-9: per-ability маппинг резолвит **PEP** в скаляр `context.ai_max_tier_for_action` (по action-параметру `can()`); AXF map-индексацию по ability НЕ делает; отсутствие записи в `org_setting` → дефолт Tier 1 (read/draft), инжектится PEP'ом (не null) — 09 §3.2 | **`org_setting`** (01 §8, PF-1); резолвит PEP/AZ8 в снапшот политик |
| `resource.*` | `type`, `id`, `org_id`, `state`, `amount_minor`, **`currency`** (Δ06-1), `amount_in_functional_minor` (PEP пред-конвертирует по последнему spot-курсу со staleness-guard 07 §3.4, если валюта ≠ functional — см. §4.3), `created_by`, `party_id`, `period`, `sensitivity`, `ext.*` (задекларированные) | DTO ресурса, передаётся PEP'ом |
| `context.*` | `channel` (ui/api/mcp/sync/system), `actor_kind` (user/ai/system/vendor — RV-2 I3), `ai_tier` (0–3; **`0` для actor=user**, не null, иначе fail-closed гасит человека; RV-9: детерминированная функция PEP/executor от {ability-class, `ai_max_tier[ability]`, `ai_tier3_enabled`} — НЕ выбор LLM-planner'а, 09 §3.1), `ai_max_tier_for_action` (RV-9: скаляр, резолвит PEP из `subject.org.ai_max_tier[ability]`; нет записи → Tier 1), `now`, `device_kind`, `confirmation_present` (bool) | PEP |
| `env.*` | — (зарезервировано; **НЕ содержит** deploy-атрибутов — INV-AZ-7) | |

Атрибут вне словаря = ошибка валидации политики при сохранении (та же дисциплина, что
словарь блоков 04 §6: отсутствие примитива, не запрет).

### 4.3 Библиотека типовых предикатов (поставляется SDK)

| Шаблон | AXF-выражение (эскиз) | Использование |
|:---|:---|:---|
| Статусный гейт | `resource.state == 'draft'` | Tier-1 AI пишет только в draft (ADR-010) |
| Лимит суммы (Δ06-1) | `resource.currency == subject.post_limit_currency ? resource.amount_minor <= subject.post_limit_minor : resource.amount_in_functional_minor <= subject.post_limit_minor` — конверсию по **последнему spot-курсу** (staleness-guard 07 §3.4: курс старше порога = курса нет; closing не используется — RV-8) делает PEP ДО вызова (AXF без I/O, §4.1: курса в предикате нет); нет/устарел курс ⇒ PEP не заполняет `amount_in_functional_minor` ⇒ атом = false ⇒ deny (deny-by-default) | платежи/проводки |
| Своё подразделение | `resource.cost_center == subject.cost_center` | сотрудник видит свой ЦФО |
| Только AI-контур | `context.actor_kind != 'ai' || <ограничение>` | как выразить «правило только для AI» (RV-2 I3): без `actor_kind` человек и AI неразличимы иначе как через ai_tier |
| Владение | `resource.created_by == subject.id` | employee-selfservice (§7.2) |
| Четыре глаза | `resource.created_by != subject.id` | approve не своим создателем (runtime-половина SoD) |
| AI-гейт | `context.ai_tier <= 1 || context.confirmation_present` | INV-ASK-1 |
| Канал | `context.channel != 'api'` | операции только с устройства |

Шаблоны — именованные записи (policy library), org-админ применяет их параметрами в UI
custom-ролей (§7.3), не пишет выражения руками.

### 4.4 Evaluator

Исполняет предикаты **сам `axioma_authz`** (pure-Dart evaluator AXF-подмножества — тот же
компонент, что валидатор форм из `axioma_ui`, размещённый в `axioma_utils/src/expr/` —
ADR-097 / ERP-IMPL D41). Это приватный core-подмодуль, не логика публичных contracts;
PDP и словарь policy-атрибутов остаются в authz. Реализация общая, не две копии.
`casbin-dart` в качестве матчера **не берём** (закрытие опции U7 §6) — два языка политик
хуже одного; обоснование и условия пересмотра — Обсуждение §13.1.

---

## 5. PDP-контракт `axioma_authz`

### 5.1 Сигнатура (грань `Authz` в `axioma_contracts/context/`)

```dart
abstract interface class Authz {              // грань AxiomaContext (ретро-правка 02 §3.1)
  Decision can(Subject subject, AbilityKey action, ResourceRef resource, AuthzContext ctx);
  List<Decision> canBatch(Subject s, List<(AbilityKey, ResourceRef)> pairs, AuthzContext ctx);
  AuthzExplanation explain(DecisionRef ref);   // governance: «почему разрешено/запрещено»
  Set<AbilityKey> effectiveAbilities(Subject s, AuthzContext ctx); // для composition-gate/scopes
}

class Decision {
  final Effect effect;                  // allow | deny (третьего нет)
  final List<Obligation> obligations;   // confirm | auditRead | reasonRequired | dualControl
  final String reason;                  // машинный код причины (deny.no_ability / deny.condition / …)
  final DecisionTrace trace;            // роли→ability→политика→предикат→вход (аналог eval trace P10)
}
```

### 5.2 Алгоритм решения (нормативный, детерминированный)

```
0. resource.org_id задан И resource.org_id != subject.org_id → deny (жёсткий, необсуждаемый;
   INV-AZ-2). Глобальные/org-less ресурсы (`resource.org_id IS NULL`: `tax.rule`, `ref_*`,
   `regc.package`) шаг 0 ПРОПУСКАЮТ — изоляция к ним неприменима, доступ решают ability+условия
   (RV-2 B1: без этого чтение глобального налогового правила/справочника отклоняется всем).
1. ability ∈ каталоге? нет → deny (deny.no_such_ability — защита от опечаток/отозванных модулей)
2. Собрать источники права: роли subject (user_role, активные по [from,to))
   + delegation-рёбра (не истёкшие, не отозванные) + resource_grant.
   Для КАЖДОГО delegation-ребра — рекурсивно проверить, что делегант всё ещё обладает
   делегированным правом на «сейчас» (§7.4); делегант потерял право ⇒ ребро мёртвое, не источник
   (RV-2 I1: нормативный алгоритм несёт эту проверку, не только прозой §7.4). Делегированная РОЛЬ
   разворачивается в её ТЕКУЩИЙ состав; изменение состава роли меняет делегированный набор.
3. ability покрыта хотя бы одним источником? нет → deny (deny.no_ability)
4. Вычислить условия: condition_axf на role_ability источника + все authz_policy, применимые
   к источнику. Привязка политики к источнику по `target_kind`: `ability` → гасит только источники
   этой ability; `role` → источники этой роли; `resource_type` → все источники на этом типе
   (RV-2 I6: resource_type-политика с allow-if гасит ВСЕ ability типа — применять осознанно,
   не для точечных гейтов). ЛЮБОЕ ложное allow-if условие гасит данный источник; источник без
   живого условия остаётся
5. Ни один источник не выжил → deny (deny.condition)
6. Собрать obligations всех применимых policy (объединение, идемпотентно)
7. allow + obligations + trace (все шаги 2–6 с версиями записей)
```

Свойства: **deny-overrides по построению** (нет allow, способного перекрыть шаг 0–1);
**перестановочная инвариантность** (порядок политик не влияет на effect/obligations, только
на порядок строк trace — сортируется по `priority, id`); **тотальность** (PDP не бросает
исключений на валидных входах; неизвестный атрибут в предикате = false + warning в trace,
не crash — fail-closed).

### 5.3 Obligations — контракт PEP

| Obligation | Кто исполняет | Семантика |
|:---|:---|:---|
| `confirm` | command palette / UI (04 INV-ASK-1) | structured confirmation до исполнения; для `context.channel == mcp` c tier ≥ 2 — обязателен всегда |
| `auditRead` | repository-слой | запись в `authz_read_audit` ДО выдачи данных |
| `reasonRequired` | command-bus | команда без непустого `reason` отклоняется (пример: reopen периода, I6) |
| `dualControl` | command-bus | требуется второй approve ДРУГИМ пользователем (runtime-SoD §7.5). Состояние подтверждений — таблица `authz_approval` (RV-2 I7): PDP.can() безсостоятелен, «второго глаза» он не помнит; command-bus сверяет `first_approver_id != subject.id` по этой таблице |

PEP, не умеющий исполнить obligation, обязан трактовать её как deny (fail-closed) — контрактный
тест в `PluginContractTests`.

### 5.4 Мультиарендность и два admin-яруса

- Решение всегда внутри одного org (шаг 0). `multiOrg`-пользователь (04 §2.3) держит N
  независимых наборов ролей; переключение org = смена subject, не «сумма прав».
- **`instanceAdmin` ≠ доступ к данным org**: ярус даёт только `sys.instance.*`-abilities
  (бэкапы, лицензия, обновления, включение модулей). Чтение данных организации —
  break-glass-процедура: явная ability `sys.instance.break_glass` (RV-2 I13 — механизм, не только
  прозой: это задекларированное право яруса instance, не обход INV-AZ-8), которая РАЗРЕШАЕТ
  разовое самоназначение org-роли с обязательным `reasonRequired`, TTL-ограничением, баннером в UI
  org («в вашу организацию вошёл администратор инстанса») и записью в аудит. Само назначение —
  через тот же PDP (break_glass покрывает `authz.role.manage` этого org на срок сессии), а не в
  обход каталога (GitLab-урок, Обсуждение §13.4).
- `orgAdmin` управляет ролями/делегированием **внутри** org; выдать ability, которой нет
  в каталоге org (незадекларированной модулем), невозможно физически (§3.4).

### 5.5 Производительность и кэш

| Параметр | Бюджет (NFR, стиль 01 §9.4) |
|:---|:---|
| `can()` по прогретому кэшу | **p99 < 1 мс** (in-process; write-path command-bus — SP-authz-2) |
| Компиляция снапшота прав subject | p99 < 50 мс, амортизируется |
| `canBatch()` на композицию экрана (~200 пар) | p99 < 10 мс |
| Инвалидация | по `authz_rules_version` org; смена ролей видна ≤ 1 транзакции (нет TTL-окна привилегий) |

Механика: compiled snapshot per (org, user, rules_version) — предвычисленный набор
`effectiveAbilities` + скомпилированные предикаты; ресурсозависимые условия вычисляются
на вызове. **Гранулярность инвалидации (RV-2 I2)**: org-широкий `authz_rules_version` инвалидирует
снапшоты ВСЕХ пользователей org на любой authz-мутации — на busy-тенанте (частые делегирования)
это кэш-шторм, бьющий p99<1мс/SP-authz-2. Норматив: инвалидация адресная — мутация метит
затронутых субъектов (изменённая роль → её носители; делегирование → делегат; policy без org →
все), `authz_rules_version` держит и per-subject счётчик; org-счётчик — только для глобальных
policy-изменений. Подтверждение стоимости — часть SP-authz-2. Offline-часы (standalone/POS): `expires_at` делегирований сравнивается с локальными
часами, анкерённые к монотонному маркеру лицензии/последнего sync — подкрутка часов назад
не воскрешает истёкшее делегирование (маркер только растёт).

---

## 6. Четыре потребителя + аудит (интеграционные мосты)

### 6.1 UI composition-gate (04 §5.1, шаг 2)

Шаг 2 алгоритма слияния («роль/персона × лицензия × ShellCapabilities, deny-by-default»)
формализуется как вызов `canBatch()`/`effectiveAbilities()`:

- contribution несёт `permission:` (уже в манифесте — 03 §2.1 menu/commands) → вклад без allow
  **не рендерится** (hide, не disable — канон 04 §2.3);
- деталь: для list-экранов used ability `X.list`; кнопки действий — ability команд;
- **персона ≠ роль** (04 §1.3): персона — visibility-профиль (что показать из разрешённого),
  роль — права (что вообще можно). Порядок фильтров: PDP (может?) → персона (уместно?) →
  бюджет композиции (влезает?). Персона никогда не расширяет права (INV-AZ-4).

### 6.2 Command-bus permission-гейт (03 §7.1)

Единый write-path (UI/AI/API/auto): диспетчер перед handler'ом вызывает `can()` с
`resource` из типизированного target команды; deny → `PermissionFailure` (sealed-таксономия
02 §7.3), obligations исполняются диспетчером (confirm уже собран UI — флаг
`confirmation_present`; `reasonRequired`/`dualControl` — на этом уровне). Жизненный цикл `confirm` (RV-2 N1): PEP зовёт
`can()` с `confirmation_present=false` → allow+obligation `confirm` → UI собирает structured
confirmation → повторный вызов с `confirmation_present=true`; obligation-policy `confirm` несёт
условие `!context.confirmation_present`, поэтому на втором вызове не эмитится (нет двойного
запроса, нет исполнения без подтверждения). Результат решения (trace-ref) пишется в
`sys_audit_record` вместе с командой. **Handler не проверяет права сам** —
custom-lint запрещает обращения к `Authz` из domain-кода (PEP — только диспетчер).

### 6.3 MCP tier-gate (ADR-010, 04 INV-ASK-1)

- Subject MCP-вызова = **инициатор-человек**; actor = `ai` (`context.actor_kind == 'ai'`). Права AI
  ⊆ прав инициатора всегда; tier сужает дальше: `context.ai_tier` — атрибут решения (SDK-политика
  AI-гейта §4.3). Для actor=user `ai_tier = 0` (не null — RV-2 I3), иначе fail-closed на любой
  ai_tier-политике гасит человека.
- Tier-матрица ADR-010 выражается **политиками, не кодом**: Tier 1 → allow только при
  `resource.state == draft` (или ability вида `*.create` на draft-типах); Tier 2/3 →
  obligation `confirm` (structured confirmation INV-ASK-1); Tier 3 — только при org-настройке
  (policy c `subject.org.ai_tier3_enabled`). RV-9: для Tier 3 obligation `confirm` удовлетворяется
  standing pre-authorization + post-hoc review-очередью — канон 09 §3.1; см. амендмент INV-AZ-10 (§9).
- MCP-tool `explain_access` (Tier 0): рендерит `explain()` — «почему AI не смог провести
  документ» отвечается из trace, не из LLM (P10-дисциплина).
- Вендорский актор Law Watch (ADR-010-amendment) — actor_kind `vendor`, свой узкий набор
  abilities (`regc.package.*`), не пересекается с org-ролями.

### 6.4 Генерация PG RLS из политик (ADR-050; спайк SP-authz-1)

Ключевой анти-1С ход: RLS-предикаты **компилируются** из той же декларации, что PDP — рукописные
`CREATE POLICY` на tenant-таблицах запрещены (CI-гейт сверяет: политика в БД == вывод компилятора).

| Аспект | Норматив |
|:---|:---|
| Компилируемое подмножество | tenant-изоляция (`org_id = current_setting('axioma.org_id')`) — всегда; resource-scope предикаты, выразимые по колонкам строки: ownership (`created_by`), `cost_center`, статус |
| Некомпилируемое (лимиты сумм с subject-атрибутами, ai_tier, каналы) | НЕ попадает в RLS. Правило корректности: **RLS-allow ⊇ PDP-allow** (RLS — консервативная вторая линия, грубая сеть; точное решение всегда PDP). RLS никогда не строже PDP — иначе рассинхрон даёт ложные отказы, диагностируемые хуже утечек |
| Сессионный контекст | Serverpod middleware выставляет `axioma.org_id`/`axioma.user_id` per-connection транзакционно. Приложение подключается к PG **не-owner-ролью** и таблицы несут `FORCE ROW LEVEL SECURITY` (RV-2 I8: owner/superuser обходит RLS по умолчанию — без FORCE «вторая линия» молча выключена) |
| Область защиты | Кросс-org RLS режет ТОЧНО (org_id всегда компилируется). Within-org resource-scope (ownership/cost_center) — RLS-суперсет PDP (грубее): прямой SQL внутри org видит больше, чем PDP-allow. Sensitive within-org защищён на прикладной линии PDP, не на линии RLS — анти-1С «изоляция» закрыт для тенант-границы, не для внутриорг-чувствительного (RV-2 I8, осознанно) |
| Контуры | cloud: обязательна (D28); local-PG: включена; SQLite: отсутствует — PDP несёт всю нагрузку одной линией (принято, ADR-015) |
| Эквивалентность | property-тест SP-authz-1: ∀ (subject, row) из генеративного корпуса: `PDP.allow ⇒ RLS.allow` и `RLS.deny ⇒ PDP.deny`; кросс-org: RLS блокирует независимо от PDP |

### 6.5 Read-audit (P-1)

- Триггер — obligation `auditRead` (sensitivity ≥ `sensitive`, §3.3), исполняет repository-слой
  **до** выдачи данных; batch-чтения агрегируются одной записью со счётчиком (анти-шум).
- `authz_read_audit` append-only; retention — конфигурируемый (дефолт 3 года), в отличие от
  бессрочного `sys_audit_record` (Обсуждение §13.2).
- Экран аудитора «кто смотрел X» — ядровый инвентарь (архетип list + detail-split, 04 §3.1),
  ability `authz.audit.read` (сама sensitive — смотреть кто смотрел тоже логируется).

### 6.6 Модули: manifest-гейт ∩ PDP (норматив RV-8; закрывает open RV-4-d)

Модуль — **не принципал**: собственного subject у него нет, права ему не назначаются.
Доступ кода модуля к данным = пересечение двух независимых fail-closed гейтов:

1. **Manifest-гейт (статический):** `permissions.entities`/`reads:`/commands/tools манифеста
   задают ПОВЕРХНОСТЬ — незаявленное отклоняется PluginRegistry (deny-by-default 03 §7.1,
   INV-AZ-8). Декларация даёт доступ к КЛАССУ сущности, не к строкам.
2. **PDP-гейт (динамический):** subject любого вызова = инициатор (человек / api-client /
   actor `ai` с `initiator_user_id`); row-level решения, ABAC-условия и obligations — PDP
   по этому субъекту, ровно как для ядрового кода.

Эффективный доступ = `manifest ∩ PDP(subject)`; порядок — manifest-гейт до PDP (дешевле).
Все три PEP-поверхности модуля — Repository API (`reads:`), MCP-tool, slot-`visibleIf` —
применяют ОБА гейта: Tier-0 tool модуля не читает строки мимо ABAC-политик инициатора, даже
если entity заявлена в `reads:`. «Права модуля ⊆ прав вызывающего принципала» — та же
дисциплина, что INV-AZ-10 для AI. Отдельного «module principal» в v1 нет (system-акторы
фоновых задач модуля работают под actor `system` + org-scope, без расширения прав).

---

## 7. Роли: builtin, custom, делегирование, governance

### 7.1 Builtin-роли (поставляются SDK/продуктовым слоем)

| Роль (key) | Продукт | Ядро полномочий | Замечания |
|:---|:---|:---|:---|
| `builtin.owner` | AiFina | всё в org, кроме instance-операций; терминология без дебет/кредит — персона Owner (04 §1.3) | владелец = superuser org'а по умолчанию. **SoD-исключение (RV-2 I5)**: owner держит и `create`, и `approve` — block-пары для него понижены до warn (иначе under strict/cloud роль неассайнима); самопроведение крупных платежей = warn-баннер, не блок |
| `builtin.chief_accountant` | AiFina | fin.* полностью: post/reverse/close/reopen, tax.*, rpt.* | цель делегирования №1 |
| `builtin.accountant` | AiFina | create/update draft, post до лимита (ABAC), read всё internal | лимит — параметр назначения; **не задан ⇒ post-предикат false ⇒ deny всех проведений** (RV-2 N4, fail-closed). «Без лимита» = явный sentinel `unlimited`, не пустое поле — UI назначения обязано выбрать |
| `builtin.employee` | AiFina | create свои doc.draft (авансовые, заявки), read only своё (`created_by == subject.id`) | selfservice; ReBAC-ownership |
| `builtin.auditor` | оба | read internal+sensitive (с auditRead), НИКАКОЙ записи | для внешнего аудита/ФНС-проверки |
| `builtin.operator` | AiResto | POS: `sale.*`, `shift.open/close`, возврат — с `dualControl` старшего | |
| `builtin.senior_operator` | AiResto | + возвраты, скидки сверх лимита, X/Z-отчёты | |
| `builtin.org_admin` | оба | authz.role.manage, ext.plugin.manage, core.org.manage; **по умолчанию БЕЗ fin.entry.post** (SoD: админ прав ≠ операции) | |
| `builtin.instance_admin` | standalone/self-hosted | sys.instance.* только; НЕТ в cloud (04 §2.3) | break-glass §5.4 |

Builtin-роли — данные SDK (регистрация на bootstrap), org их не редактирует — клонирует (§7.3).
Продуктовый слой (`aifina_sdk`/`airesto_sdk`, D30) выбирает поставляемый поднабор.

### 7.2 Роль ↔ персона ↔ Home

Назначение роли автоматически предлагает персону (owner→Owner-cockpit, accountant→рабочая
очередь — 04 §1.3, S7 «Home по персоне»), но связь мягкая: персона переключаема в рамках
разрешённого, роли — только через orgAdmin.

### 7.3 Custom-роли (требование заказчика)

- **Сборка**: экран role-builder (архетип record-form) — каталог abilities, сгруппированный
  по модулям-источникам, с бейджами `risk_class`/`sensitivity`; ABAC-параметры — из библиотеки
  шаблонов §4.3 (форма «лимит суммы: [поле]»), не свободный ввод выражений.
- **Клонирование**: старт с копии builtin (фиксируется `cloned_from_role_id` — аудитор видит
  родословную и diff).
- **SoD-linter на сохранении** (RV-2 I4/I5 — точка enforcement по `scope` пары): `same-role`
  block — не дают собрать роль; `same-user` block — проверяется на назначении/делегировании по
  СУММАРНОМУ набору пользователя (роли + активные делегирования + grants), включая будущедатированные
  `valid_from`-назначения, которые со-активируются позже; warn-пары требуют подтверждения с reason.
  `builtin.owner` — явное исключение (warn вместо block).
- **Незадекларированное невыразимо**: каталог — только зарегистрированные abilities (§3.4);
  деактивация модуля переводит его abilities в `orphaned` — роли остаются валидны, но
  orphaned-права не участвуют в решении (deny) и подсвечиваются в role-review.

### 7.4 Делегирование (`delegate_of`, expires_at NOT NULL)

| Правило | Норматив |
|:---|:---|
| Что делегируется | роль целиком / отдельная ability / допуск к ресурсу |
| Кто может | обладатель ability `X` + ability `X.delegate`-мета (или `authz.delegation.manage` у orgAdmin). Делегат НЕ может ре-делегировать (нет транзитивности — v1) |
| Проверка на решении | делегирование живо (`now < expires_at`, не revoked) **и делегант всё ещё обладает правом** — отзыв роли у деланта мгновенно гасит его делегирования (нет «осиротевших» прав) |
| Срок | `expires_at` обязателен; максимум — org-политика (дефолт 90 дней); продление = новая запись (append-only след) |
| UX | диалог «передать права» из карточки роли/пользователя; активные делегирования — на Home делеганта (signal-карточка «вы делегировали X до D») и в admin-консоли |
| Аудит | выдача/отзыв/истечение — в `sys_audit_record`; использование делегированного права помечается в trace (`via: delegation <id>`) |

### 7.5 Separation of Duties

Двухуровневая механика:

1. **Времени сборки** (`authz_sod_rule`, block/warn): несовместимые abilities в одной роли или
   у одного пользователя суммарно. Стартовый набор: `fin.payment.create ⊥ fin.payment.approve`
   (block same-user); `fin.entry.post ⊥ authz.role.manage` (warn); `fin.period.close ⊥
   fin.entry.reverse` задним числом (warn); `sale.refund ⊥ shift.close` для operator (block
   same-role — AiResto). Проверяется при сохранении роли/назначения/делегирования.
2. **Runtime** (obligation `dualControl` + предикат «четырёх глаз» §4.3): approve не своим
   автором; возврат — подтверждение старшего.

Для микро-бизнеса (1 человек = все роли) SoD-block вырождается: org-настройка
`sod_enforcement: strict|advisory` (дефолт standalone — advisory c warn-баннером, cloud
multi-user — strict). Честный компромисс, не молчаливое отключение.

### 7.6 Governance: рецертификация и обзор доступа

- **Access-review**: отчёт «кто → какие роли/делегирования → почему (grant_reason) → когда
  последний раз использовал» (из аудита); архетип report c narrative (INV-REPORT-1).
- **Рецертификация**: org-политика периодичности (дефолт: quarterly для ролей с high-abilities);
  просроченный review → signal-карточка orgAdmin'у (Action-center, INV-ACTION-3), НЕ авто-отзыв
  (см. Обсуждение §13.5).
- **Stale-права**: неиспользование high-ability > N дней → кандидат на отзыв в review-отчёте.

---

## 8. Контуры деплоя (D28): одна модель, разная глубина обороны

| | Standalone | Local server | Cloud |
|:---|:---|:---|:---|
| Логическая модель прав | **идентична** | **идентична** | **идентична** |
| PDP | in-process, единственная линия | in-process на сервере | in-process на сервере |
| PG RLS | — (нет PG) | если PG — включена (генерится) | **обязательна** (генерится) |
| Serverpod scopes | — | опц. | endpoint-транспорт: `requiredScopes` заполняются из `effectiveAbilities` (свёртка до крупных scope-групп), НЕ модель (ADR-051). Правило корректности (RV-2 I14, зеркало RLS §6.4): **scope-allow ⊇ PDP-allow** — свёртка не должна отклонять на транспорте то, что PDP разрешает; фолдинг ability→scope только расширяющий, точное решение всегда PDP за гейтом |
| instanceAdmin | есть (= владелец машины) | есть | НЕТ (провайдер) |
| Типовой состав | 1 user = owner (+ instance_admin), роли всё равно активны | ресторан/офис: operator/senior/accountant | полный |
| Offline-риск часов | анкер лицензии (§5.5) | анкер последнего sync | — |

Доказательство «модель не меняется» — то же, что 01 §7.2: PDP один бинарно во всех контурах,
PG-механизмы строго аддитивны (сужают допущенное движком, не меняют достижимое через SDK).
Serverpod-scopes несут **результат** решения, не источник (U7 §3: scopes = плоские строки,
AND-семантика, resource-level нет — дыра закрыта тем, что модель живёт не там).

---

## 9. Инварианты (машинно-проверяемые; нарушение = блокировка мержа)

| ID | Инвариант | Enforcement |
|:---|:---|:---|
| **INV-AZ-1** | Deny-by-default тотально: нет ability в каталоге → deny; нет назначения → deny; PDP недоступен → deny (fail-closed) | конструкция PDP §5.2 + contract-тесты |
| **INV-AZ-2** | Кросс-org allow невыразим: `resource.org_id != subject.org_id → deny` до всех политик | шаг 0 алгоритма + property-тест + RLS |
| **INV-AZ-3** | Ровно один PDP: проверка прав вне `Authz`-грани (чтение `authz_*`-таблиц из domain-кода, `if(role == …)` в handler'ах/UI) запрещена | custom-lint + ревью-гейт |
| **INV-AZ-4** | Персона/визуальный фильтр никогда не расширяет права: `visibility ⊆ eligibility` **и** `visibility ⊆ PDP-allow` — два независимых включения; транзитивной цепочки `eligibility ⊆ PDP-allow` НЕТ (eligibility и PDP — ортогональные оси, модуль бывает eligible-но-denied; алгебра — 04 §5.4, реконсиляция RV-8) | composition-gate зовёт PDP первым (§6.1) |
| **INV-AZ-5** | `authz_delegation.expires_at NOT NULL`; истёкшее/отозванное делегирование = deny в том же вызове (без TTL-кэш-окна) | схема + §5.5 инвалидация + property-тест |
| **INV-AZ-6** | RLS-политики на tenant-таблицах только сгенерированные: ручной `CREATE POLICY` = fail CI (diff компилятор-вывод ↔ pg_policies) | CI-гейт SP-authz-1 |
| **INV-AZ-7** | Policy-язык не видит `DeployProfile`/deploy-атрибутов (анти-контурность 04 §2.3) | атрибутный словарь §4.2 + валидатор политик |
| **INV-AZ-8** | Ability ≡ manifest-permission: право, отсутствующее в декларации (манифест модуля / декларация core-модуля), не существует и не назначаемо | регистрация каталога §3.4 + Stage A |
| **INV-AZ-9** | Каждое allow несёт непустой trace; каждое write-решение — в audit; каждое sensitive-чтение — в read-audit до выдачи данных | Decision-конструктор + PEP-контракты §5.3 |
| **INV-AZ-10** | AI-права ⊆ прав инициатора-человека; RV-9: Tier 2 без pre-confirmation = deny; Tier 3 — obligation `confirm` = standing pre-authorization (org opt-in `ai_tier3_enabled` + per-ability потолок `ai_max_tier[ability]` + post-hoc review + обратимость; канон 09 §3.1); деньги исключены (INV-ASSIST-3, `ai_forbidden` §2.2) | subject-модель §6.3 + INV-ASK-1 + SDK-guard §3.4 |

---

## 10. Тест-стратегия и спайки

### 10.1 Property-тесты (обязательный CI-lane, стиль 01 §9.2)

| Свойство | Формулировка |
|:---|:---|
| Deny-by-default | ∀ (subject, ability) без покрытия источником: deny; ∀ ability ∉ каталога: deny |
| Детерминизм | ∀ вход: can() дважды → идентичный Decision и trace-hash |
| Перестановочность | permutация порядка политик/ролей не меняет effect и obligations |
| Кросс-org | ∀ генерируемая комбинация ролей/grants: resource чужого org → deny, включая instanceAdmin |
| Делегирование | ∀ цепочка grant→revoke/expire: после revoke/expire → deny; отзыв права у деланта → deny у делегата; часы назад → не воскрешает |
| Монотонность отзыва | удаление любого источника права не может превратить чей-то deny в allow |
| SoD | ∀ block-пара: собрать роль/назначение с обеими abilities невозможно (ошибка), advisory-режим даёт warn-след |
| RLS-эквивалентность | SP-authz-1: PDP.allow ⇒ RLS.allow; RLS.deny ⇒ PDP.deny; кросс-org режется RLS всегда |
| Fail-closed | неизвестный атрибут/ошибка предиката → false (deny-контрибуция) + warning, не исключение |
| Trace-полнота | ∀ allow: trace содержит источник (роль/делегирование/grant) и все прошедшие условия |
| Кэш-когерентность | ∀ мутация authz-данных: следующий can() видит новую версию (адресный rules_version bump — RV-2 I2); снапшоты несатронутых субъектов не инвалидируются |
| Глобальные ресурсы (RV-2 B1) | ∀ subject: `can(read, <org-less resource: tax.rule/ref_*/regc.package>)` не отклоняется шагом 0; кросс-org на ресурсе С org_id — deny |
| Делегант-рецек (RV-2 I1) | ∀ delegation: отзыв права у деланта ⇒ deny у делегата в том же вызове, без отзыва самого ребра |
| Лимит с валютой (Δ06-1) | resource.currency ≠ functional: сравнение по `amount_in_functional_minor` (последний spot); нет курса ИЛИ курс старше staleness-порога (RV-8) ⇒ deny; same-currency ⇒ прямое сравнение |
| SoD-темпоральность (RV-2 I4) | два будущедатированных назначения block-same-user пары ⇒ конфликт ловится (на со-активации или на второй вставке), не проходит молча |

Golden-набор: матрица builtin-роли × ключевые сценарии (проведение, закрытие периода, возврат,
AI-draft, делегированное закрытие месяца) — «права как тест», версионируется с SDK.

### 10.2 Спайки (входят в IT-1 борда 00 §9 как SP-12/SP-13)

| Спайк | Вопрос | Критерий «подтверждён» |
|:---|:---|:---|
| **SP-authz-1** (SP-12) | RLS реально выводится из декларативных политик? | Компилятор policy→`CREATE POLICY` для tenant+ownership+cost_center предикатов; property-тест эквивалентности зелёный на PG; ручная политика ломает CI-diff |
| **SP-authz-2** (SP-13) | Латентность PDP в горячем write-path | p99 < 1 мс на can() по прогретому снапшоту при 50 ролях × 500 политиках × 10k решений; canBatch 200 пар < 10 мс; компиляция снапшота < 50 мс |

### 10.3 Contract-тесты платформы

В `PluginContractTests` (03 §2.4) добавляются: «незаявленная ability → PermissionFailure»,
«contribution без permission не проходит валидацию манифеста», «PEP исполняет/фейлит obligations»,
«модуль не дотягивается до authz_* таблиц напрямую». RV-9: «каждая `payment.*`-execution
(`payment.execute`/`payment.settle`) и `bank.transfer.*` ability несёт `ai_forbidden=true`» —
появление новой money-ability без флага = красный тест (носитель INV-ASSIST-3, 09 §3.1).

---

## 11. Ретро-дельты предыдущих фаз (адресные, канон не пересматривают)

| Документ | Дельта |
|:---|:---|
| **00 §4.1/§4.2** | Модуль №16 `axioma_authz` (слой core→data): граф — `axioma_data → axioma_authz`; потребители: router-guards, ui, mcp, finance (гейт I6), command-bus. Критпуть Этапа 1 не меняется (authz параллелен tax после data); итог «16 модулей SDK» |
| **00 §8/§9** | Спайки SP-12/SP-13 в IT-1; эпик **AZ** (`axioma_authz`) в Этап 1 после эпика D (data), до UI/MCP-эпиков |
| **02 §3.1 contracts** | Грань `Authz` в `AxiomaContext` (contracts/context/); `Subject`/`Decision`/`Obligation` в values/result-таксономию; `PermissionFailure` уже есть — уточнить конструктор `reason+traceRef` |
| **03 §2.1 манифест** | Опц. секция `permissions.abilities[]` (title/sensitivity/risk_class/sod_pairs) — тонкая настройка каталога; ADR-025 amendment |
| **03 §7.1** | Таблица-строка «Пользовательские права» дополняется: «встраиваются в RBAC ядра» → «регистрируются в каталоге `authz_ability`; решение — PDP `axioma_authz` (06 §5)». **+RV-2 I10**: `mcpTool.tier` в манифесте расширяется `0\|1\|2\|3` (сейчас `0\|1\|2`) — Tier 3 введён ADR-010-amendment (06 §11); tool tier=3 иначе не декларируется |
| **04 §5.1** | Шаг 2 формализован: фильтр «роль/персона» = `canBatch()` PDP + persona-visibility после него (порядок §6.1) |
| **04 §2.3** | org-admin регион: предикат — ability `authz.role.manage` (не «роль» словом); break-glass instanceAdmin — баннер-регион |
| **ADR-010** | Amendment: +Tier 3 (существовал в P-4-лестнице, в ADR не был внесён), +tier = `context.ai_tier` атрибут PDP-решения, +актор `vendor` (Law Watch), +«права AI ⊆ прав инициатора» как нормативная строка |
| **01 §8** | Перечень таблиц: +bounded context `authz_*` (§2.2 этого дока); индексы: `(org_id, user_id)` на user_role/delegation; частичный `WHERE revoked_at IS NULL AND expires_at > now` |
| **01 §9.1** | I8 дополняется ссылкой: «repository scope + RLS (PG), RLS генерится из политик — 06 INV-AZ-6» |

---

## 12. Проекты ADR (продолжение нумерации за 04 §10)

| ADR | Решение (одной строкой) | Основание |
|:---|:---|:---|
| **ADR-048 Hybrid Authorization Model** | RBAC-пол (builtin+custom роли, SoD block/warn) + ABAC-оверлей (AXF-предикаты над конечным атрибутным словарём) + узкий ReBAC (owner_of/delegate_of/grant_on с `expires_at NOT NULL`); без иерархии ролей, без negative-permissions, без графового шаринга | §1–§4, §7; U7 §1; D42-финал |
| **ADR-049 Unified PDP `axioma_authz`** | Модуль №16, pure-Dart, offline-by-design; `can()→Decision{effect, obligations, reason, trace}`; deny-by-default + deny-overrides + перестановочная инвариантность + fail-closed; единственный источник решений для UI/command-bus/MCP/RLS/audit (INV-AZ-3); p99 < 1 мс по снапшоту | §5, §6, §9; U7 §5–6 |
| **ADR-050 RLS Generated from Policies** | PG RLS-предикаты компилируются из тех же политик (tenant + компилируемый resource-scope); правило корректности RLS-allow ⊇ PDP-allow; ручной `CREATE POLICY` = fail CI; SQLite-контуры — PDP одной линией (принято ADR-015) | §6.4; SP-authz-1; 1С-боль §3.6 |
| **ADR-051 Serverpod Scopes as Transport** | `requiredScopes` — транспорт свёрнутого результата PDP на endpoint-гейт cloud-контура; моделью прав не являются и не расширяются в неё | §8; U7 §3 |
| **ADR-052 Authz Engine Strategy** | Внешние сетевые PDP (OpenFGA/SpiceDB) отвергнуты (offline); casbin-dart НЕ включается (один язык политик — AXF; условия пересмотра в 06 §13.1); Cedar — референс-семантика для будущей верифицируемости fiscally-sensitive политик | §4.4; §13.1; U7 §2/§6 |

**Амендменты существующих:** ADR-010 (§11), ADR-025 (+`permissions.abilities`), ADR-006
(+«права на чужие сущности = abilities `*.read` в каталоге» — закрывает amendment-строку 00 §3.3).

---

## 13. Обсуждение — развилки

### 13.1 casbin-dart как внутренний матчер vs собственный AXF-evaluator

U7 держал casbin-dart «кандидатом во внутренний матчер». Разбор:

| | casbin-dart матчер | Собственный AXF-evaluator (рекоменд.) |
|:---|:---|:---|
| Зрелость evaluator'а | ⚠️ Dart-порт `casbin` = **0.1.0, 3 года назад**, дормант (RV-2 I9, Perplexity 2026-07-07; v1.8.0 — это Go-casbin, не Dart) — как fallback это не «взять готовое», а «портировать/вендорить» | ⚠️ пишем сами |
| Языки политик в стеке | ❌ ДВА: casbin model/policy + AXF в UI | ✅ ОДИН (AXF уже нужен формам/visibleWhen) |
| Стыковка с manifest/каталогом | ⚠️ трансляция ability→casbin policy CSV | ✅ нативно |
| Trace/explain (INV-AZ-9) | ❌ enforcement-результат, трассировку строить поверх | ✅ trace встроен by design |
| Deny-overrides/obligations | ⚠️ семантика casbin-модели, obligations нет | ✅ наша семантика §5.2 |

**Рекомендация: собственный evaluator.** AXF-подмножество (сравнения, булева логика, in/`[]`,
арифметика без циклов) — маленький интерпретатор, он всё равно нужен `axioma_ui`; obligations и
trace в casbin пришлось бы строить сбоку, съедая главный выигрыш «готовый evaluator». Условие
пересмотра: если SP-authz-2 покажет, что наш evaluator не влезает в p99 < 1 мс, или AXF-подмножество
начнёт разрастаться к полноте casbin-матчера — компилировать AXF в casbin-модель. NB (RV-2 I9):
Dart-`casbin` 0.1.0/дормант, так что этот fallback — не «подключить пакет», а полноценный порт;
реальная альтернатива при провале — Cedar-семантика (§13.1/ADR-052), тоже без готового Dart-порта.
Итог не меняется (пишем свой), но fallback честно дороже, чем звучало.

### 13.2 Read-audit: `sys_audit_record` vs отдельная `authz_read_audit`

| | В `sys_audit_record` | Отдельная таблица (рекоменд.) |
|:---|:---|:---|
| Единый журнал | ✅ один экран аудита | ⚠️ два источника (склеиваются в UI) |
| Объём | ❌ read-поток на порядки больше write; бессрочный retention I2 раздувает базу standalone | ✅ свой retention (дефолт 3 года), партиционируемость |
| Семантика | ❌ audit мутаций (old/new JSON) не ложится на чтения | ✅ узкая схема (кто/что/когда/канал) |

**Рекомендация: отдельная `authz_read_audit`** с конфигурируемым retention; `sys_audit_record`
остаётся бессрочным журналом мутаций и решений по командам. Экран аудитора объединяет оба.

### 13.3 Глубина ReBAC: ownership/delegation vs полный шаринг-граф

Полный граф (шаринг документа произвольному юзеру/группе, transitive membership) — Zanzibar-класс:
требует граф-вычислений, усложняет RLS-генерацию и explain. **Рекомендация: v1 = три типа рёбер**
(`owner_of`, `delegate_of`, `grant_on`) без транзитивности; группы/отделы моделируются
атрибутом `subject.cost_center` (ABAC), не рёбрами. Если продуктовая потребность в шаринге
вырастет (FlexCRM-опыт говорит — вырастет в коллаборативных доменах, но ERP-документы не он) —
отдельный ADR с пересмотром `authz_resource_grant` в edge-таблицу с `relation`-типами; схема §2.2
это расширение допускает без миграции существующих рёбер.

### 13.4 instanceAdmin и данные организаций (break-glass)

Альтернатива A: instanceAdmin видит всё (просто, но = боль 1С «изоляция на совести», и в
self-hosted-у-клиента это дыра комплаенса). Альтернатива B (рекоменд., §5.4): instanceAdmin —
только инфраструктурные abilities; доступ к данным org — явное самоназначение org-роли с
`reasonRequired`, баннером в UI org («в вашу организацию вошёл администратор инстанса») и
аудитом. Цена — лишний шаг в поддержке; выигрыш — честная история доступа и продаваемый
комплаенс-аргумент (152-ФЗ, аудит ФНС).

### 13.5 Рецертификация: напоминание vs авто-отзыв просроченных

Авто-отзыв (страховка забытых прав) в ERP опасен: отозванное право главбуха в день закрытия
периода = операционный инцидент. **Рекомендация: напоминание + эскалация** (signal → Action-center
→ блокировка выдачи НОВЫХ прав при просроченном review), авто-отзыв — только для делегирований
(там `expires_at` и так обязателен). Пересмотр — если появится enterprise-сегмент с жёстким
комплаенс-требованием.

### 13.6 Employee-selfservice в MVP AiFina?

Роль `builtin.employee` (авансовые/заявки) тянет за собой workflow подтверждений — это не MVP-скоуп
AiFina (D35: «расчёт-для-прогноза»). **Рекомендация:** роль в модель включить (дизайн дешёв,
таблицы те же), в продуктовый поднабор `aifina_sdk` MVP — НЕ включать (поставляемый список ролей —
конфигурация продуктового слоя, D30). AiResto operator-роли — в MVP AiResto обязательны.

---

## 14. Провенанс

| Раздел | Источники |
|:---|:---|
| §1 модель, §4 AXF-условия | U7 §1 (слоёная композиция, тренды governance/agentic), §6 (options A/B/C); D42; 04 §2.3/§6 (AXF whitelist) |
| §2 таблицы | 01 §1.1 (конвенции), §8 (перечень/индексы); U7 §7 п.1–2, 4 |
| §3 таксономия | 03 §2.1/§7.1 (manifest-permissions, «код ⊆ декларация»); U7 §7 п.2 |
| §5 PDP | U7 §5 (схема потребителей), §7 п.5; 01 P10 (trace-дисциплина), §9.4 (стиль NFR); 1С-боль §3.6 |
| §6 мосты | 04 §5.1/§5.4 (composition, eligibility≠visibility), §7 INV-ASK-1; 03 §7.1 (command-bus, deny-by-default); ADR-010 + P-4 лестница Tier 0–3; D28/01 §7 (RLS-контуры) |
| §7 роли/SoD/делегирование | 1С-боль §3.6 (делегирование, read-audit); 04 §1.3 (персоны); U7 §1.1 (governance/рецертификация), §7 п.7 |
| §8 контуры | D28; 01 §7.2 (доказательство); U7 §3 (Serverpod-scopes — SUPPORTED факты) |
| §10 спайки | U7 §7 п.9, «Осталось для PoC» |
| §12–13 ADR/развилки | U7 §2 (движки — все вердикты SUPPORTED, верификация 2026-07-07), §6; AzGuard-референс U7 §4 (концепт code-first/deny-by-default, код не портируется) |

Внешние факты этого документа не добавлялись сверх верифицированных в U7 (adversarial-проверка
2026-07-07, REFUTED нет); новых `[UNVERIFIED]` нет.
