---
type: api-design
project: AiFina
tags: [aifina, api, rest, sync]
created: 2026-06-11
updated: 2026-06-11
---

# API Endpoints — AiFina

> Два контракта: клиентский REST (web/mobile/desktop + SDK интеграторов) и **приёмный sync API** для точек [[AiResto]]. Конвенции [[API_Standards (AxiomaErpSdk)]] §5 обязательны: конверт `{ data, meta, errors[] }`, ошибки RFC 7807-стиля (`code`, `detail`, `field`), ULID-идентификаторы, деньги `{ amountMinorUnits: int, currency }`, даты ISO 8601 UTC. Схема данных — [[Database_Schema (AiFina)]].

База: `https://api.aifina.example/api/v1`.

## 1. Клиентский REST API

Аутентификация: сессии Serverpod 3.x (email + пароль, 2FA опционально) → Bearer-токен. Все запросы — в контексте организации: заголовок `X-Org-Id` (членство проверяется по `membership`, роль ограничивает доступ). Интеграторы — API-ключи/OAuth2 ([[MCP_Tools (AiFina)]] §4).

### 1.1 Auth и организации

| Метод | Путь | Роль | Описание |
|:---|:---|:---|:---|
| POST | `/auth/login` | — | email+password (+2FA) → session token |
| POST | `/auth/logout` | любая | инвалидация сессии |
| GET | `/organizations` | любая | организации пользователя (мультиорганизационность, F-OPS-6) |
| POST | `/organizations` | — | создать организацию (создатель → `owner`) |
| PATCH | `/organizations/{id}/settings` | owner | `aiTier` (0/1, F-AI-4 opt-in), `autoPostSync`, `gapThresholdDays` |
| POST | `/organizations/{id}/period-lock` | fin_director, owner | закрытие периода `lockedUntil` (F-OPS-7) |
| GET/POST/PATCH | `/organizations/{id}/members` | owner, fin_director | роли BRD §2; owner — управление подпиской |

### 1.2 Operations (проводки и черновики)

| Метод | Путь | Роль | Описание |
|:---|:---|:---|:---|
| GET | `/operations?from&to&articleId&directionId&counterpartyId&accountId&page` | все (manager — свой scope) | список проводок, фильтры F-RPT-4 |
| POST | `/operations` | accountant, fin_director, owner | ручной ввод (F-OPS-1) → постинг сразу (человек) |
| GET | `/operations/{id}` | по ролям | проводка + вложения + цепочка сторно |
| POST | `/operations/{id}/reversal` | accountant, fin_director | сторно: корректирующая запись со ссылкой, удаления нет (F-OPS-5) |
| GET | `/drafts?status=pending&source=` | accountant, fin_director | очередь черновиков (AI/OCR/импорт/sync) |
| PATCH | `/drafts/{id}` | accountant, fin_director | правка черновика; `revision` обязателен (optimistic locking, BRD §6) |
| POST | `/drafts/{id}/approve` | accountant, fin_director | **постинг человеком** → `journal_entry` (инвариант draft ≠ posted) |
| POST | `/drafts/{id}/reject` | accountant, fin_director | отклонение с причиной → audit |

В закрытом периоде `POST /operations` и `approve` с `occurredOn ≤ lockedUntil` → `409 period_locked`; обход — право fin_director + поле `reason` (в audit).

### 1.3 Reports

| Метод | Путь | Описание |
|:---|:---|:---|
| GET | `/reports/cashflow?from&to&directionId&articleId` | приход/расход по категориям + остаток на конец (F-RPT-1) |
| GET | `/reports/pnl?from&to&groupBy=direction\|article` | доходы − расходы по направлениям (F-RPT-2) |
| GET | `/reports/balance?onDate` | баланс на дату (F-RPT-3) |
| GET | `/reports/plan-vs-fact?budgetId` | план vs факт (F-RPT-5) |
| GET | `/reports/compare?p1From&p1To&p2From&p2To` | период vs период (F-RPT-5) |
| GET | `/reports/network-dashboard?from&to` | выручка/средний чек по точкам AiResto (F-RPT-6); источник — `sync_inbox` |

Роли: auditor — read-only всё; manager — только свои направления (`direction_scope`).

### 1.4 Forecast и Budgets

| Метод | Путь | Описание |
|:---|:---|:---|
| GET | `/forecast/balance?days=30` | прогноз остатка (F-FCST-1), материализован фоновым job ([[Architecture_AiFina]] §6) |
| GET | `/forecast/gaps` | прогнозируемые разрывы в горизонте порога |
| GET/POST/PATCH | `/budgets`, `/budgets/{id}` | бюджеты + `lines[]` (статья × направление × план) |

### 1.5 Import (выписки)

| Метод | Путь | Описание |
|:---|:---|:---|
| POST | `/import/batches` | multipart upload CSV/1C-файла (`accountId`, `source`); парсинг + дедупликация (F-OPS-2) |
| GET | `/import/batches/{id}` | статус, `rowsTotal`, `rowsDuplicates`; дубли — отдельным списком (BRD §6) |
| GET | `/import/batches/{id}/rows?status=` | строки: `new` / `duplicate` / `drafted` / `posted` |
| POST | `/import/batches/{id}/categorize` | AI-категоризация → черновики (Tier 1, opt-in; зеркало MCP-tool `categorize_import_batch`) |
| POST | `/import/batches/{id}/confirm` | массовое утверждение отмеченных черновиков → постинг человеком |

### 1.6 Export и Attachments

| Метод | Путь | Описание |
|:---|:---|:---|
| POST | `/export?format=xlsx\|csv\|1c&from&to` | async job → `jobId` (F-EXP-1/2); `1c` — XML/CommerceML ⚠️ формат уточнить у пилотов |
| GET | `/export/{jobId}` | статус + signed S3-URL готового файла |
| POST | `/export/offboarding` | полный экспорт данных организации (F-EXP-3): проводки, справочники, аудит, вложения |
| POST | `/attachments` | multipart → S3; привязка `draftEntryId` либо `journalEntryId`; хранение ≥5 лет (F-OCR-3) |
| GET | `/attachments/{id}` | метаданные + signed URL оригинала |

### 1.7 Примеры

**Создание операции** — `POST /api/v1/operations`:

```json
{
  "debitAccountId": "01JFINACC0000000000000001",
  "creditAccountId": "01JFINACC0000000000000007",
  "amount": { "amountMinorUnits": 4500000, "currency": "RUB" },
  "occurredOn": "2026-06-10",
  "articleId": "01JFINART000000000000MARK",
  "directionId": "01JFINDIR00000000000COFFEE",
  "counterpartyId": "01JFINCP0000000000000YNDX",
  "description": "Яндекс Директ, июнь",
  "attachmentIds": ["01JFINATT0000000000000042"]
}
```

Ответ `201`:

```json
{
  "data": {
    "id": "01JFINJE00000000000000915",
    "orgId": "01JFINORG0000000000000001",
    "amount": { "amountMinorUnits": 4500000, "currency": "RUB" },
    "rubAmount": { "amountMinorUnits": 4500000, "currency": "RUB" },
    "occurredOn": "2026-06-10",
    "postedAt": "2026-06-11T09:14:02Z",
    "origin": "manual",
    "reversalOfId": null
  },
  "meta": {},
  "errors": []
}
```

Конфликт optimistic locking при `PATCH /drafts/{id}` → `409`: `errors: [{ "code": "revision_conflict", "detail": "Черновик изменён другим пользователем", "field": "revision" }]`.

**Ответ P&L** — `GET /reports/pnl?from=2026-04-01&to=2026-06-30&groupBy=direction`:

```json
{
  "data": {
    "period": { "from": "2026-04-01", "to": "2026-06-30" },
    "currency": "RUB",
    "groups": [
      {
        "directionId": "01JFINDIR00000000000COFFEE",
        "name": "Кофейня на Тверской",
        "income": { "amountMinorUnits": 1240000000, "currency": "RUB" },
        "expense": { "amountMinorUnits": 873000000, "currency": "RUB" },
        "profit": { "amountMinorUnits": 367000000, "currency": "RUB" }
      }
    ],
    "total": {
      "income": { "amountMinorUnits": 1240000000, "currency": "RUB" },
      "expense": { "amountMinorUnits": 873000000, "currency": "RUB" },
      "profit": { "amountMinorUnits": 367000000, "currency": "RUB" }
    }
  },
  "meta": { "generatedAt": "2026-06-11T09:20:00Z", "draftsExcluded": true },
  "errors": []
}
```

## 2. Приёмный sync API (точки AiResto)

> **Зеркало зафиксированного контракта** [[API_Endpoints (AiResto)]] §3 — AiFina — принимающая сторона, контракт не меняется здесь. Схема элемента — `SyncItem { idempotencyKey, schemaVersion, type, payload, occurredAt }` ([[API_Standards (AxiomaErpSdk)]] §5). Хранилище — `sync_inbox` ([[Database_Schema (AiFina)]] §2.4).

### 2.1 `POST /sync/batch`

Аутентификация: `Authorization: Bearer <deviceKey>` + `X-Point-Id`; сервер сверяет хэш ключа с `point.device_key_hash`, точка должна быть `active` (отозванный ключ → `401 device_key_revoked`). Пакет ≤ 100 элементов.

**Серверная обработка (pipeline):**

1. **Device key + точка**: хэш-сверка, `point.org_id` задаёт tenant всего батча; `pointId` элементов обязан совпадать с `X-Point-Id`.
2. **Версия схемы**: текущая и предыдущая мажорная `schemaVersion` принимаются ([[ADR-009 Versioning Policy]], F-INT-AIRESTO-3); старее → `rejected: schema_version_unsupported` + тревога администратору.
3. **Идемпотентность**: `INSERT INTO sync_inbox ... ON CONFLICT (idempotency_key) DO NOTHING`; конфликт → элемент в `duplicates`, операция **не создаётся повторно** (F-INT-AIRESTO-2, BRD §6).
4. **Обработка по `type`**:

| `type` | Маппинг | Результат |
|:---|:---|:---|
| `payment.closed` | Доход по точке: debit = счёт по `method` (`cash` → касса точки, `card`/`sbp` → эквайринг), credit = `point.default_revenue_article_id` (статья «Выручка»), direction = `point.direction_id`. Возврат (`amountMinorUnits` < 0, `refundRef`) → обратная корреспонденция | `auto_post_sync = true` (default): постинг `journal_entry` (`origin: sync_airesto`) — источник фискальный, это **не** AI-постинг; `false`: `draft_entry` на утверждение |
| `shift.closed` | Сводка смены: сверка `totalsByMethod` против суммы принятых `payment.closed` смены; расхождение → тревога | Проводки не создаёт; аналитика + контроль |
| `order.archived` | Сырьё аналитики (средний чек, позиции) | Хранится в `sync_inbox.payload`, проводок нет |

5. **Ответ** — `{ accepted, duplicates, rejected }` (semantics зафиксирована контрактом: `accepted`/`duplicates` → точка делает markSynced; `rejected` не блокирует остальной батч):

```json
{
  "data": {
    "accepted": ["01J9ZXPAY0000000000000042-closed"],
    "duplicates": ["01J9ZXSHIFT0000000000003-closed"],
    "rejected": [
      { "key": "01J9ZXORD000000000000099-archived", "reason": "schema_version_unsupported" }
    ]
  },
  "meta": { "receivedAt": "2026-06-11T23:11:02Z" },
  "errors": []
}
```

Ошибки уровня запроса (401/413 батч > 100/невалидный JSON) → конверт `errors[]`, точка ретраит с экспоненциальным backoff (её сторона контракта).

### 2.2 `GET /catalog/delta` — v1.1, catalog-push для сетей

`GET /catalog/delta?since=<cursor>` (тот же device key). AiFina — источник централизованного каталога сети (меню/цены, F-INT-AIRESTO-4): ответ `{ changes[] {entity, op: upsert|delete, id, attributes}, nextSince }`, `since` — непрозрачный курсор, пустой = полный снапшот. Формат и правила конфликтов (LWW по серверному timestamp) — зафиксированы в [[API_Endpoints (AiResto)]] §3.3; локальные операционные данные точки этот поток не трогает никогда.

## 3. Вебхуки и нотификации

| Событие | Триггер | Канал | Получатель |
|:---|:---|:---|:---|
| `forecast.gap_detected` | Прогноз разрыва в горизонте `gapThresholdDays` (default 7, F-FCST-2) | Push (FCM/APNs/RuStore ⚠️) + in-app | owner |
| `draft.created` | Новые черновики (AI/OCR/импорт/sync) | In-app badge, дайджест-push | accountant, fin_director |
| `sync.rejected` | `rejected` в `/sync/batch` (схема/валидация) | In-app тревога + email | owner, fin_director |
| `ai.tier_violation` | AI-вызов вне разрешённого tier (403, F-AI-3) | In-app, видимость владельцу | owner |

Исходящие вебхуки для интеграторов (подписка на события по URL) — v1.1 ⚠️.

## Связанные документы

- [[BRD (AiFina)]] §4.6 (F-INT-AIRESTO), §4.7 (F-EXP) — требования
- [[API_Endpoints (AiResto)]] §3 — первоисточник sync-контракта (отправляющая сторона)
- [[Database_Schema (AiFina)]] — `sync_inbox`, `draft_entry`, `import_batch`
- [[MCP_Tools (AiFina)]] — AI-слой поверх этого же API
