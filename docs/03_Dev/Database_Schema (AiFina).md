---
type: data-schema
project: AiFina
tags: [aifina, data-schema, postgresql, multi-tenant]
created: 2026-06-11
updated: 2026-06-11
---

# Database Schema — AiFina

> PostgreSQL, multi-tenant row-level. ID — ULID (строковые, [[API_Standards (AxiomaErpSdk)]] §5). Деньги — `amount_minor_units BIGINT` + `currency CHAR(3)` ([[ADR-008 Money Type]]), float запрещён. `org_id` — в каждой tenant-таблице. Миграции — декларативные через ядро (`axioma_data`), ручные ALTER запрещены.

## 1. ER-диаграмма

```mermaid
erDiagram
  ORGANIZATION ||--o{ MEMBERSHIP : ""
  USER ||--o{ MEMBERSHIP : ""
  ORGANIZATION ||--o{ ACCOUNT : ""
  ORGANIZATION ||--o{ ARTICLE : ""
  ORGANIZATION ||--o{ DIRECTION : ""
  ORGANIZATION ||--o{ COUNTERPARTY : ""
  ORGANIZATION ||--o{ POINT : ""
  ORGANIZATION ||--o{ BUDGET : ""
  ACCOUNT ||--o{ JOURNAL_ENTRY : "debit / credit"
  ARTICLE o|--o{ JOURNAL_ENTRY : ""
  DIRECTION o|--o{ JOURNAL_ENTRY : ""
  COUNTERPARTY o|--o{ JOURNAL_ENTRY : ""
  JOURNAL_ENTRY o|--o| JOURNAL_ENTRY : "reversal_of"
  DRAFT_ENTRY o|--o| JOURNAL_ENTRY : "постинг человеком"
  IMPORT_BATCH ||--o{ IMPORT_ROW : ""
  IMPORT_ROW o|--o| DRAFT_ENTRY : ""
  POINT ||--o{ SYNC_INBOX : ""
  SYNC_INBOX o|--o| JOURNAL_ENTRY : "payment.closed"
  BUDGET ||--o{ BUDGET_LINE : ""
  ARTICLE ||--o{ BUDGET_LINE : ""
  JOURNAL_ENTRY ||--o{ OPERATION_ATTACHMENT : ""
  DRAFT_ENTRY ||--o{ OPERATION_ATTACHMENT : ""
  EXCHANGE_RATE o|--o{ JOURNAL_ENTRY : "курс на дату"
  ORGANIZATION ||--o{ AUDIT_RECORD : ""

  JOURNAL_ENTRY {
    string id PK "ULID"
    string org_id FK
    string debit_account_id FK
    string credit_account_id FK
    bigint amount_minor_units
    string currency
    bigint rub_amount_minor_units
    timestamptz posted_at
    date occurred_on
    string reversal_of_id FK
    string origin "manual/import/sync_airesto/draft_ai/draft_ocr"
    string draft_id FK
  }
  DRAFT_ENTRY {
    string id PK
    string org_id FK
    string status "pending/approved/rejected"
    string source "ai_tool/ocr/import"
    int revision "optimistic locking"
  }
  SYNC_INBOX {
    string id PK
    string idempotency_key UK
    string point_id FK
    string schema_version
    string type
    jsonb payload
    string status
  }
```

## 2. Сущности

### 2.1 Tenancy и доступ

**organization** — tenant. `id`, `name`, `inn`, `settings JSONB` (`ai_tier` 0|1, `auto_post_sync` bool, `gap_threshold_days` default 7), `period_locked_until DATE` (закрытие периода, F-OPS-7), `deleted_at` (soft delete; данные хранятся 5 лет, полное удаление — письменный запрос, BRD §6), `created_at`. Несколько организаций на аккаунт — F-OPS-6.

**user** — глобальный (вне tenant): `id`, `email UNIQUE`, auth-поля Serverpod 3.x (sessions/JWT, 2FA), `name`, `status`.

**membership** — связь user×org: `id`, `org_id`, `user_id`, `role` ∈ {`owner`, `fin_director`, `accountant`, `manager`, `auditor`} (роли — [[BRD (AiFina)]] §2), `direction_scope TEXT[]` (для `manager` — read-only только свои направления), `created_at`. `UNIQUE(org_id, user_id)`. AI-ассистент — не membership: принципал `ai` действует от имени инициатора-человека (см. audit_record).

### 2.2 Справочники

**counterparty** — `id`, `org_id`, `name`, `inn`, `kpp`, `kind` (`company`/`person`/`bank`/`state`), `is_active`. Источник дедупликации выписки и SDK-метода `sync_counterparties`.

**account** — управленческий план счетов (не бухгалтерский): `id`, `org_id`, `name`, `kind` (`bank`/`cash`/`card_acquiring`/`virtual`), `currency`, `opening_balance_minor_units BIGINT`, `is_active`. Остатки не хранятся — выводятся из journal_entry.

**article** — статья доходов/расходов: `id`, `org_id`, `name`, `kind` (`income`/`expense`), `parent_id` (иерархия), `is_sensitive BOOL` (зарплатные/чувствительные — скрыты от роли `accountant`, BRD §2), `sort`.

**direction** — направление/проект (P&L-аналитика, F-RPT-2): `id`, `org_id`, `name`, `is_active`.

**point** — точка [[AiResto]] (справочник принимающей стороны): `id`, `org_id`, `direction_id` (точка ↦ направление для P&L), `name`, `device_key_hash` (в БД только хэш, [[API_Endpoints (AiResto)]] §3.1), `default_revenue_article_id`, `status` (`active`/`revoked`), `last_sync_at`.

### 2.3 Финансовое ядро

**journal_entry** — проводка, **append-only** (из `axioma_finance`, [[ADR-005 Finance Immutability]]):

| Поле | Тип | Примечание |
|:---|:---|:---|
| `id` | ULID PK | |
| `org_id` | ULID FK | tenant |
| `debit_account_id` / `credit_account_id` | ULID FK | двойная запись, сбалансировано по построению |
| `amount_minor_units` | BIGINT | > 0 всегда; направление задаёт корреспонденция |
| `currency` | CHAR(3) | оригинальная валюта |
| `rub_amount_minor_units` | BIGINT | рублёвый эквивалент по курсу ЦБ на дату — фиксируется в проводке |
| `exchange_rate_id` | ULID FK NULL | NULL для RUB |
| `occurred_on` | DATE | дата операции (отчётный разрез) |
| `posted_at` | TIMESTAMPTZ | момент постинга |
| `description` | TEXT | |
| `article_id` / `direction_id` / `counterparty_id` | ULID FK NULL | аналитики |
| `reference` | TEXT | источник: id `sync_inbox` / `import_row` / внешний документ |
| `reversal_of_id` | ULID FK NULL | сторно: ссылка на исходную проводку (F-OPS-5) |
| `origin` | ENUM | `manual` / `import` / `sync_airesto` / `draft_ai` / `draft_ocr` |
| `draft_id` | ULID FK NULL | draft-флаг Tier 1: проводка рождена из черновика, запостил человек |
| `posted_by` | ULID FK | user; для `sync_airesto` при auto-post — системный принципал |

**draft_entry** — черновики AI/OCR/импорта **до** постинга (мутабельная staging-зона, единственная пишется AI на Tier 1):

`id`, `org_id`, `status` (`pending`/`approved`/`rejected`), предлагаемые поля (`debit_account_id`, `credit_account_id`, `amount_minor_units`, `currency`, `occurred_on`, `description`, `article_id`, `direction_id`, `counterparty_id`), `source` (`ai_tool`/`ocr`/`import`/`sync_airesto`), `source_ref` (batch/row/inbox/tool-call id), `created_by_kind` (`ai`/`user`/`system`) + `initiator_user_id`, `reviewed_by`, `reviewed_at`, `journal_entry_id` (заполняется при approve → постинг), `revision INT` (optimistic locking: правка двумя бухгалтерами — конфликт, BRD §6).

**operation_attachment** — первичка в S3 (≥5 лет, F-OCR-3): `id`, `org_id`, `journal_entry_id` NULL, `draft_entry_id` NULL (ровно одна ссылка — CHECK), `s3_key`, `mime`, `size_bytes`, `sha256`, `ocr_result JSONB` NULL, `uploaded_by`, `uploaded_at`, `retention_until DATE` (≥ uploaded_at + 5 лет).

### 2.4 План, курсы, импорт, sync

**budget** — `id`, `org_id`, `name`, `period_start`/`period_end DATE`, `status` (`draft`/`active`/`archived`). **budget_line** — `id`, `org_id`, `budget_id`, `article_id`, `direction_id` NULL, `planned_amount_minor_units BIGINT`, `currency`. План vs факт — F-RPT-5.

**exchange_rate** — курсы ЦБ (глобальная, без `org_id`): `id`, `currency CHAR(3)`, `rate_date DATE`, `rate_nano BIGINT` (курс × 10⁹ — без float), `source` = `cbr`, `fetched_at`. `UNIQUE(currency, rate_date)`. На выходные/праздники — курс последнего опубликованного дня.

**import_batch** — загрузка выписки: `id`, `org_id`, `account_id`, `source` (`csv`/`onec`/`bank_api`), `file_s3_key`, `status` (`uploaded`/`parsed`/`categorized`/`confirmed`/`failed`), `rows_total`/`rows_duplicates INT`, `created_by`, `created_at`. **import_row** — строка: `id`, `org_id`, `batch_id`, `raw JSONB`, `occurred_on`, `amount_minor_units`, `currency`, `counterparty_name`, `bank_transaction_id` NULL, `dedup_hash` (hash(дата, сумма, контрагент, bank_transaction_id) — граничный случай «дубли в выписке», BRD §6), `status` (`new`/`duplicate`/`drafted`/`posted`/`skipped`), `draft_entry_id` NULL.

**sync_inbox** — принятые SyncItem от точек AiResto (зеркало контракта [[API_Endpoints (AiResto)]] §3.2): `id`, `org_id`, `point_id`, `idempotency_key UNIQUE` (дедуп F-INT-AIRESTO-2), `schema_version`, `type` (`payment.closed`/`shift.closed`/`order.archived`), `occurred_at TIMESTAMPTZ`, `payload JSONB`, `status` (`accepted`/`processed`/`rejected`), `reject_reason` NULL, `journal_entry_id` NULL (созданная проводка для `payment.closed`), `received_at`. Payload `order.archived` не разворачивается в проводки — сырьё аналитики (средний чек, дашборд сети).

**audit_record** — неизменяемый лог (F-OPS-4): `id`, `org_id`, `actor_kind` (`user`/`ai`/`system`), `actor_id`, `initiator_user_id` NULL (для AI — кто инициировал, [[ADR-010 AI Write Tiers]]), `action`, `object_type`, `object_id`, `old JSONB`/`new JSONB`, `reason` (основание корректировки/обхода lock), `created_at`. Экспорт — роль `auditor`.

## 3. Инварианты

1. **Append-only**: `journal_entry` и `audit_record` — `REVOKE UPDATE, DELETE` + триггер-запрет; исправление проводки — только сторно (`reversal_of_id`), физического удаления нет (F-OPS-5, ADR-005).
2. **Draft ≠ posted**: AI (Tier 1), OCR и импорт пишут **только** в `draft_entry`; `journal_entry` создаётся постингом, который выполняет **человек** (`POST /drafts/{id}/approve`). Исключение — `origin = sync_airesto` с `auto_post_sync = true`: машинный фискальный источник, не AI ([[API_Endpoints (AiFina)]] §2.3).
3. **Двойная запись**: каждая проводка — корреспонденция debit/credit; единственная точка создания — `Ledger.post()` ядра.
4. **Курс в проводке**: `rub_amount_minor_units` и `exchange_rate_id` фиксируются при постинге, ретроактивный пересчёт запрещён (BRD §6 «валютная операция»).
5. **Закрытый период**: `occurred_on ≤ organization.period_locked_until` → постинг блокируется; обход — право `fin_director` + `audit_record.reason` обязателен (F-OPS-7).
6. **Optimistic locking**: `draft_entry.revision` — конкурентная правка отклоняется с «изменено другим пользователем» (BRD §6).
7. **Soft delete организации**: каскадного удаления нет; данные 5 лет.

## 4. Row-level security

- `org_id NOT NULL` во всех tenant-таблицах (все, кроме `user`, `exchange_rate`).
- Первая линия — репозитории `axioma_data`: tenant-scope навязан, raw SQL запрещён ([[API_Standards (AxiomaErpSdk)]] §2).
- Вторая линия — PG RLS: `POLICY org_isolation USING (org_id = current_setting('app.org_id'))`; Serverpod выставляет `app.org_id` per-session перед запросами. Defense in depth: ошибка в коде не утечёт данные чужого tenant.
- Роль `manager` дополнительно фильтруется по `membership.direction_scope` на уровне репозитория (не RLS).

## 5. Индексы (горячие запросы)

| Таблица | Индекс | Запрос |
|:---|:---|:---|
| journal_entry | `(org_id, occurred_on)` | отчёты за период (CF/P&L/баланс) |
| journal_entry | `(org_id, article_id, occurred_on)`, `(org_id, direction_id, occurred_on)` | P&L по статьям/направлениям, план-факт |
| journal_entry | `(org_id, debit_account_id)`, `(org_id, credit_account_id)` | остаток по счёту на дату |
| journal_entry | `(reversal_of_id)` partial WHERE NOT NULL | цепочки сторно |
| sync_inbox | `UNIQUE (idempotency_key)` | дедуп `/sync/batch` — INSERT ... ON CONFLICT |
| sync_inbox | `(org_id, point_id, occurred_at)`; `(status)` partial WHERE `status='rejected'` | дашборд сети; тревоги |
| import_row | `UNIQUE (org_id, dedup_hash)`; `(batch_id, status)` | дедупликация выписки; экран батча |
| draft_entry | `(org_id, status)` partial WHERE `status='pending'` | очередь на утверждение |
| exchange_rate | `UNIQUE (currency, rate_date)` | курс на дату операции |
| audit_record | `(org_id, created_at)`; `(object_type, object_id)` | аудит-просмотр, история объекта |
| membership | `UNIQUE (org_id, user_id)` | авторизация |
| operation_attachment | `(retention_until)` | контроль сроков хранения |

## Связанные документы

- [[BRD (AiFina)]] §4, §6 — требования и граничные случаи
- [[Architecture_AiFina]] §4 — слои SDK; [[API_Endpoints (AiFina)]] — контракты поверх схемы
- [[ADR-005 Finance Immutability]] · [[ADR-008 Money Type]] · [[ADR-010 AI Write Tiers]]
