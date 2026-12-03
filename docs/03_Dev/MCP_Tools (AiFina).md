---
type: mcp-spec
project: AiFina
tags: [aifina, mcp, ai, sdk]
created: 2026-06-11
updated: 2026-06-11
---

# MCP Tools — AiFina

> AI-слой продукта: внутренний ассистент (web/mobile AI-чат) и внешние AI-клиенты (Claude, Cursor — F-AI-5) работают через **один** MCP-сервер (`axioma_mcp`) по одной tier-политике [[ADR-010 AI Write Tiers]]. Поглощает старый черновик `04_SDK_and_MCP.md` (имена tools сохранены). Декларация — `mcp_tools.dart`: tool без JSON-схемы аргументов или без tier не регистрируется ([[API_Standards (AxiomaErpSdk)]] §4).

## 1. Tier-политика

- **Дефолт организации — Tier 0 (read-only)**; Tier 1 включается настройкой `aiTier = 1` (owner, F-AI-4).
- Вызов вне разрешённого tier → `403` + инцидент в audit + видимость владельцу (F-AI-3, событие `ai.tier_violation`).
- **Запрещено всегда, на любом tier**: постинг (`Ledger.post`), удаление, изменение проведённых записей — таких tools не существует; Tier 1 — максимум для финансов ([[ADR-005 Finance Immutability]]).
- Tier 2 (operational-write) в AiFina отсутствует — это контур [[AiResto]].
- **Каждый вызов любого tier — в audit trail**: actor = AI + инициатор-человек, tool, аргументы, результат (`audit_record`, [[Database_Schema (AiFina)]] §2.4).
- Права — пересечение tier × роль инициатора: AI не видит больше, чем видит человек (manager → только свои направления; accountant → без `is_sensitive`-статей).

Имена tools — продуктовые, сохранены из v1-черновика; в реестре ядра они получают доменный префикс (`finance_get_account_balance`) по конвенции [[API_Standards (AxiomaErpSdk)]] §4.

## 2. Tools

| Tool | Аргументы | Tier | Роли | Описание |
|:---|:---|:---|:---|:---|
| `get_account_balance` | `account_id: ULID`, `date: ISO-дата` | 0 | все с чтением счёта | Остаток по счёту на дату (вывод из journal_entry) |
| `generate_pnl_report` | `period: {from, to}` | 0 | owner, fin_director, accountant, manager*, auditor | P&L: доходы − расходы по направлениям (F-RPT-2, F-AI-1) |
| `generate_cashflow_report` | `period: {from, to}` | 0 | те же | Cash Flow по категориям + остаток на конец (F-RPT-1) |
| `find_anomalies` | `period: {from, to}` | 0 | owner, fin_director, accountant | Подозрительные/дублирующиеся операции, отклонения (F-AI-2) |
| `compare_periods` | `p1: {from, to}`, `p2: {from, to}` | 0 | owner, fin_director, manager*, auditor | «Сравни прибыль Q1 и Q2»: P&L/CF период к периоду (F-RPT-5) |
| `get_network_dashboard` | — (опц. `period`) | 0 | owner, fin_director | Выручка/средний чек по точкам AiResto из `sync_inbox` (F-RPT-6) |
| `create_journal_entry` | `debit: ULID`, `credit: ULID`, `amount: {amountMinorUnits, currency}`, `description: string` | **1** (opt-in) | fin_director, accountant (инициатор) | **Создаёт DRAFT** (`draft_entry`, `source: ai_tool`) — постит только человек через `/drafts/{id}/approve` |
| `categorize_import_batch` | `batch_id: ULID` | **1** (opt-in) | fin_director, accountant | AI-категоризация строк выписки → черновики категорий/проводок (F-OPS-2, F-AI-4) |

\* manager — данные только своих направлений (`membership.direction_scope`).

## 3. Resources (read-only справочники)

| Resource | Содержимое | Роли |
|:---|:---|:---|
| `accounts://plan` | Управленческий план счетов организации | все |
| `counterparties://list` | Справочник контрагентов | все, кроме manager |
| `points://list` | Точки AiResto (имя, направление, статус sync, last_sync_at) | owner, fin_director |

## 4. SDK для интеграторов

Внешние системы (1С, банковские клиенты для загрузки выписок, CRM, BI) — тот же сервер, программный контур:

- **Аутентификация**: API-ключи (service accounts, per-organization, отзыв owner'ом) для B2B; OAuth2 client credentials — для платформенных партнёров. Ключи LLM-провайдера — только на сервере; провайдер абстрагирован в `axioma_mcp` и заменяем ([[BRD (AiFina)]] §8).
- **Методы** (из v1-черновика, семантика приведена к tier-инвариантам):

| Метод | Назначение | Запись |
|:---|:---|:---|
| `sync_counterparties` | Синхронизация справочника контрагентов (upsert по ИНН/имени) | справочник, не финансы |
| `get_accounts` | Чтение плана счетов | read-only |
| `create_journal_entry` | Импорт проводок из внешних систем | → `draft_entry` (default); auto-post — только флаг доверенного интегратора в настройках организации (аналог `auto_post_sync`, не AI-контур) |
| `generate_pnl_report` / `generate_cashflow_report` | Выгрузка сформированных отчётов (JSON/xlsx/csv) | read-only |

- Лимиты: rate limit per key; все вызовы SDK — в тот же `audit_record` (actor_kind = `system`, actor = key id).

## 5. Сценарии (срез)

1. **Владелец, mobile AI-чат**: «покажи расходы на маркетинг за апрель» → `generate_pnl_report` (фильтр статьи) → таблица. Tier 0, без настройки.
2. **Бухгалтер, импорт выписки**: upload → `categorize_import_batch` (Tier 1) → черновики → человек правит/подтверждает → постинг. AI ничего не постил.
3. **Внешний Claude через MCP**: те же tools, та же tier-политика организации, тот же audit — поведение не зависит от клиента (F-AI-5).
4. **Нарушение**: AI пытается `create_journal_entry` при `aiTier = 0` → `403` + audit-инцидент + уведомление владельцу.

## Связанные документы

- [[BRD (AiFina)]] §4.4 (F-AI) — требования; [[ADR-010 AI Write Tiers]] — политика tiers
- [[API_Standards (AxiomaErpSdk)]] §4 — конвенции MCP-tools ядра
- [[API_Endpoints (AiFina)]] §1.2, §1.5 — человеческий контур утверждения черновиков
- [[Database_Schema (AiFina)]] — `draft_entry`, `audit_record`
