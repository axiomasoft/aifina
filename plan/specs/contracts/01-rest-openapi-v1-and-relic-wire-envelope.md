# S03.01 — Спецификация REST OpenAPI 3.1 (`crates/aifina-api`: `Axum 0.8 + utoipa 6 + rmcp`), Конверта RFC 9457 (+ `hint`), Идемпотентности, WebSocket и Моста `aifina-client-bridge`

> **Родительский хаб:** [`S03 — Межсистемные контракты, REST/Wire, MCP, .atcp v2 и FinBridge`](../S03-contracts-rest-wire-mcp-atcp-and-finbridge.md) · [**Оверрайд 2.0**](../../00-ARCHITECTURE-OVERRIDE.md) · [**Rust ERP SDK & Pins `v2/01`**](../v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [**Studio 2.0 `v2/03`**](../v2/03-studio-managed-forms-and-3level-sdk.md)
> **Источники истины:** [`DECISIONS.md`](../../DECISIONS.md), [`Кластер 01 (ADR-001..008)`](../../decisions/01-platform-stack-rust-and-3-contours.md), [`Кластер 02 (ADR-009..016)`](../../decisions/02-tenancy-access-licensing-and-whitelabel.md), [`Кластер 05 (ADR-033..040)`](../../decisions/05-edo-ukep-archive-and-bank-treasury.md), [`Кластер 09 (ADR-058..065)`](../../decisions/09-studio-sdk-agentools-and-ai.md).

---

## 1. Архитектура единого Rust HTTP/WS/MCP хоста `crates/aifina-api` + `crates/aifina-server` (`Axum 0.8 + utoipa 6 + rmcp >= 3.12.1`)

Серверная точка входа **`crates/aifina-server`** собирается как единый нативный Rust-бинарник (`Rust Edition 2024`, `rustc >= 1.99.1`, `cargo build --release`) поверх **`crates/aifina-api`** (`Axum 0.8`, `Tower 0.5`, `tower-http 0.6`, `utoipa >= 6.0` для автогенерации `contracts/openapi/aifina-v1.openapi.json` и `rmcp >= 3.12.1` с `default-features = false` — без `chrono` для обхода **RUSTSEC-2026-0543**). Серверный Dart (`Relic`, `Shelf`, `apps/aifina-server` на Dart, `dart build cli`, `Serverpod`) и HTTP-sidecar бизнес-логики физически исключены ([`00-ARCHITECTURE-OVERRIDE.md §1`](../../00-ARCHITECTURE-OVERRIDE.md)).

### 1.1 Детерминированный 9-барьерный Tower-конвейер (`ApiPipeline`)

Каждый входящий HTTP-запрос (и транспорт `POST /mcp/v1`) проходит строго упорядоченный конвейер из **9 барьеров Tower** до диспетчеризации в `CommandBus` (`crates/aifina-ports`) или `SemanticQuery`:

```mermaid
flowchart LR
    Req["HTTP/1.1, HTTP/2, WS или MCP (apps/aifina-web, apps/aifina-client Cloud, Apps 2B)"] --> M1["1. OtelTrace + 2. DeadlineAndSize (<= 4 MiB, <= 25s)"]
    M1 --> M3["3. AuthnContext (OAuth 2.1 / X-Flex-Sibling-Token / AiFina-Version)"]
    M3 --> M4["4. PersonaContext (|active_persona| = 1)"]
    M4 --> M5["5. PdpAndRlsPrologue (aifina-authz PDP + TenantTx 1-RTT 8-GUC sqlx 0.9)"]
    M5 --> M6["6. IdempotencyReplayProbe (read-only повтор completed квитанции!)"]
    M6 --> M7["7. KillSwitchAndLicenseGate (RegHub < 5 ms + 5-фазный aifina-licensing .axlic)"]
    M7 --> M8["8. IdempotencyClaim (TX1 lease_token + fingerprint JCS)"]
    M8 --> M9["9. Handler (CommandBus / SemanticQuery / rmcp Stateless MCP)"]
```

> **Почему `IdempotencyReplayProbe` (шаг 6) стоит строго ДО `KillSwitchAndLicenseGate` (шаг 7):** если мутирующая операция успешно зафиксировалась в БД за секунду до перехода лицензии в `EXPIRED_READ_EXPORT_ONLY` или парковки плагина по `Kill-Switch`, сетевой ретрай клиента с тем же `Idempotency-Key` и совпадающим `fingerprint` обязан вернуть уже сохранённую квитанцию (`200/201`, `idempotencyReplayed: true`), а не ложный отказ `402`/`503`. Новые же команды (`miss` на шаге 6) блокируются на шаге 7 до захвата `TX1` на шаге 8.

1. **Запрет контекста в теле/query (`Boundary-Free Payload Law`) и контракт Apps 2B (`v2/03 §3.2`):** ни один клиентский маршрут `/api/v1/*` (кроме `/api/v1/org/switch` и `/api/v1/partner/*`) не принимает `org_id` или `tenant_id` из JSON-тела. Активный `OrgId` (**Префиксный ULID** `org_01J...`, `30–31` симв., `^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$`) извлекается исключительно из верифицированного токена либо заголовка `X-Axioma-Org-Id`, сверенного с `aifina-authz` PDP. Поддерживаются версионирование заголовком **`AiFina-Version: 2026-10-01`**, раскрытие связей `expand[]=party&expand[]=lines.item` (до 4 уровней), курсорная пагинация и окно хранения `Idempotency-Key` **30 дней** в `cmd_receipt`.
2. **1-RTT пролог `TenantTx` (`aifina-store-pg`, `sqlx 0.9`, PG 19 `FORCE RLS`) и freeze-буфер вебхуков (`<= 4 с`):** перед выполнением SQL внутри транзакции `TenantTx` выставляет `SET LOCAL statement_timeout = '15000ms'` и 8 локальных параметров `set_config('axioma.*', ..., true)` + `pg_advisory_xact_lock_shared(hashtextextended('org:' || org_id, 0))`. На время cutover-окна переноса тенанта (`<= 4 с`) входящие вебхуки буферизуются или получают `503 Service Unavailable` с `Retry-After: 5`. Криптографические challenge подписания (`GostSignerPort`) используют раздельный TTL: **`60 с`** для локального токена (`cryptoki` / КриптоПро / Рутокен) и **`24 ч`** для асинхронного мобильного пуша МП «Госключ».
3. **Протокол Rust `GracefulShutdown` (`crates/aifina-server`, POSIX `SIGTERM`/`SIGINT` + Windows SCM):** переводит `/readyz` в `503 Service Unavailable`, активирует graceful drain `axum::serve(...).with_graceful_shutdown(...)` (`20 с`), дренирует активные `TenantTx` / `Outbox` задачи (`10 с`), сбрасывает OTLP-буферы и закрывает пул БД (в On-Prem SQLite-режиме `aifina-store-sqlite` исполняет `PRAGMA wal_checkpoint(TRUNCATE)`).

---

## 2. Полный бесколлизионный реестр маршрутов OpenAPI 3.1.0

Все маршруты используют единый префикс `/api/v1` (за исключением проб готовности `/healthz`, `/readyz`, живого канала `/ws/v1/intents` и транспорта `/mcp/v1`). Каждая мутирующая операция (`POST`, `PUT`, `PATCH`, `DELETE`, кроме read-only `POST .../query` и `POST /mcp/v1` `tools/list`) **требует** заголовок `Idempotency-Key` и диспетчеризуется в соответствующий `CommandSpec<P, R>`.

### 2.1 Системные пробы и транспортные корни

| Метод | Канонический путь | Auth / Scope | Идемпотентность | Назначение и целевой компонент |
|---|---|---|---|---|
| `GET` | `/healthz` | Public (Liveness) | Нет | Проверка живости процесса `aifina-server` (`200 OK`) |
| `GET` | `/readyz` | Public (Readiness) | Нет | Готовность `KernelReadiness`, БД (`aifina-store-*`), `.atcp` и `aifina-wasm-host` (`200` / `503`) |
| `GET` | `/api/v1/openapi.json` | `authenticated` | Нет | Автогенерируемая `utoipa 6` спецификация OpenAPI `3.1.0` с JCS `schemaHash` |
| `POST` | `/mcp/v1` | OAuth 2.1 / Sibling JWS | Внутри `McpToolInvocation` | Stateless Streamable HTTP MCP `2026-07-28` (`rmcp >= 3.12.1` без `chrono`: `server/discover`, `tools/*`, `resources/*`) |
| `GET` | `/mcp/v1` | Любой | Нет | Жёсткий отказ `405 Method Not Allowed` (запрет SSE-сессий по `ADR-063`) |
| `DELETE` | `/mcp/v1` | Любой | Нет | Жёсткий отказ `405 Method Not Allowed` (отсутствие `Mcp-Session-Id`) |
| `GET` | `/ws/v1/intents` | Upgrade + Ticket (`30s`) | По `event_id` (`PrefixedUlid`) | Мультиплексированный WebSocket живых интентов и статусов задач |

### 2.2 Группа 1: Организации, контрагенты и идентификаторы (`/api/v1/org/*`)

| Метод | Канонический путь | Ability (`aifina-authz`) | CommandSpec / Query | Описание контракта |
|---|---|---|---|---|
| `GET` | `/api/v1/org/current` | `org.profile.read` | `OrgProfileQuery` | Профиль текущей `core_organization`, налоговый режим, активные слоты `.axlic` |
| `POST` | `/api/v1/org/switch` | `org.session.switch` | `SwitchActiveOrgCommand` | Атомарное переключение активной организации в сессии и ротация `8-GUC` контекста |
| `PATCH` | `/api/v1/org/accounting-policy` | `org.profile.update` | `UpdateAccountingPolicyCommand` | Темпоральное обновление учётной политики (`FIFO/AVCO`, лимит ОС, УСН `5%/7%/22%`) |
| `GET` | `/api/v1/org/entitlements` | `lic.envelope.read` | `EntitlementStatusQuery` | Снимок 3 плоскостей и 5 фаз лицензии (`ACTIVE`, `WARN_EXPIRING`, `GRACE_FULL_ACCESS`, `LEGACY_STATUTORY_COMPLETION`, `EXPIRED_READ_EXPORT_ONLY`) |
| `POST` | `/api/v1/org/entitlements/activate-axlic` | `lic.envelope.override` (`ai_forbidden`) | `ActivateAxlicEnvelopeCommand` | Офлайн-загрузка подписанного конверта `.axlic` (`AxiomaEntitlementEnvelope v1`) |
| `GET` | `/api/v1/org/parties` | `org.party.read` | `PartyListQuery` | Keyset-пагинация контрагентов `party_party` + `party_identifier` (ИНН/КПП/ЭДО ID) |
| `POST` | `/api/v1/org/parties` | `org.party.upsert` | `CreatePartyCommand` | Создание контрагента с автообогащением ЕГРЮЛ/ЕГРИП через `Proxyma` |
| `GET` | `/api/v1/org/parties/{partyId}` | `org.party.read` | `PartyDetailQuery` | Карточка контрагента (SCD2 история реквизитов + светофор ст. 54.1 НК РФ) |
| `PATCH` | `/api/v1/org/parties/{partyId}` | `org.party.upsert` | `UpdatePartyTemporalCommand` | Запись новой темпоральной версии реквизитов (смена БИК/р/с проверяет `org.party.bank_account.upsert` и BEC) |
| `POST` | `/api/v1/org/parties/{partyId}/radar-check` | `org.party.read` | `RunCounterpartyRadarCommand` | Формирование и архивация в `Vaulter` досье должной осмотрительности `DueDiligenceDossier` |
| `POST` | `/api/v1/org/pii/subjects/{subjectId}/revoke` | `pii.subject.shred` (`ai_forbidden`) | `RevokePiiConsentCommand` | Перевод субъекта 152-ФЗ в `RESTRICTED_LEGAL_HOLD` или `CRYPTO_SHREDDED` (`ADR-013`, `ADR-036`) |

### 2.3 Группа 2: Персоны сессии, права PDP, SoD и 4-глаза (`/api/v1/personas/*`, `/api/v1/authz/*`)

| Метод | Канонический путь | Ability (`aifina-authz`) | CommandSpec / Query | Описание контракта |
|---|---|---|---|---|
| `GET` | `/api/v1/personas/available` | `authz.role.read` | `AvailablePersonasQuery` | Список доступных пользователю персон из 8 канонических ролей (`ADR-012`) |
| `POST` | `/api/v1/personas/activate` | `authz.persona.switch` | `ActivatePersonaCommand` | Закон `\|active_persona\| = 1`: смена активной персоны и выпуск нового `policy_epoch` |
| `GET` | `/api/v1/personas/effective-abilities` | `authz.role.read` | `EffectiveAbilitiesQuery` | Битовая маска разрешённых `AbilityKey`, активных `SoD`-правил и флагов `ai_forbidden` |
| `POST` | `/api/v1/personas/ws-ticket` | `authz.role.read` | `IssueWsIntentTicketCommand` | Выпуск одноразового 30-секундного тикета апгрейда `/ws/v1/intents` без утечки Bearer в URL |
| `GET` | `/api/v1/personas/approvals` | `authz.role.read` | `PendingApprovalsQuery` | Очередь запросов двухфакторного согласования `DualControlObligation` (`authz_approval`) |
| `POST` | `/api/v1/personas/approvals/{approvalId}/decide` | `authz.approval.decide` | `DecideDualControlCommand` | Одобрение или отклонение операции 4-глаз вторым уполномоченным лицом (`actor != initiator`) |
| `GET` | `/api/v1/personas/decisions/{decisionRef}/explain` | `authz.role.read` | `ExplainAuthzDecisionQuery` | Детерминированная трасса решения PDP `CanonicalDecisionTrace` |
| `POST` | `/api/v1/authz/roles/clone` | `authz.role.clone_edit` | `CloneCustomRoleCommand` | Клонирование системной роли (`cloned_from_role_id`) и настройка позитивных ABAC-условий `condition_axf` |

### 2.4 Группа 3: Мультикнижная Главная книга и Закрытие периода (`/api/v1/ledger/*`)

| Метод | Канонический путь | Ability (`aifina-authz`) | CommandSpec / Query | Описание контракта |
|---|---|---|---|---|
| `GET` | `/api/v1/ledger/accounts` | `ledger.coa.read` | `ChartOfAccountsQuery` | План счетов РСБУ 94н + забаланс `001..011` (`000.OB`) и разрезы `fin_dimension_set` |
| `GET` | `/api/v1/ledger/entries` | `ledger.entry.read` | `JournalEntriesQuery` | Курсорный журнал проводок `fin_journal_entry` по книгам `RSBU`, `MGMT`, `MGMT_ELIM` |
| `GET` | `/api/v1/ledger/entries/{entryId}` | `ledger.entry.read` | `JournalEntryDetailQuery` | Проводка со всеми корреспонденциями, `nu_amount_minor`, `recon_bridge_code` и первичкой |
| `POST` | `/api/v1/ledger/manual-operations` | `ledger.entry.post` | `PostManualMemoCommand` | Проведение бухгалтерской справки `ACCOUNTING_MEMO` с проверкой `ΣДт == ΣКт` |
| `POST` | `/api/v1/ledger/entries/{entryId}/red-storno` | `ledger.entry.reverse` | `ReverseJournalEntryCommand` | Нативное Красное сторно (`is_red_storno = true`, инвариант потолка `I3`, `ADR-020`) |
| `POST` | `/api/v1/ledger/settlements/allocate` | `ledger.entry.post` | `RunSettlementAllocationCommand` | Запуск `SettlementAllocationEngine` (`60/62` + `76.АВ`/`76.ВА` без перепроведения, `ADR-021`) |
| `POST` | `/api/v1/ledger/fx/revalue` | `ledger.month_close.run` | `RunFxRevaluationCommand` | Переоценка валютных статей `FxRevaluation` (ПБУ 3/2006 vs 363-ФЗ НУ vs УСН, `ADR-023`) |
| `GET` | `/api/v1/ledger/periods` | `ledger.entry.read` | `PeriodCloseStatusQuery` | Статусы периодов (`OPEN`, `SOFT_CLOSED`, `HARD_CLOSED`, `BFO_APPROVED_SEALED`) |
| `POST` | `/api/v1/ledger/periods/{periodKey}/preflight` | `ledger.month_close.run` | `MonthClosePreflightQuery` | Запуск 36 детерминированных проверок `MC-01..MC-36` и превью «ОСВ до / ОСВ после» |
| `POST` | `/api/v1/ledger/periods/{periodKey}/close` | `ledger.period.soft_close` | `ExecuteMonthCloseDagCommand` | Идемпотентный прогон `MonthCloseDAG` (`Stage 0..11`; для `HARD_CLOSED` дополнительно проверяется `ledger.period.hard_seal`) |
| `POST` | `/api/v1/ledger/periods/{periodKey}/reopen` | `ledger.period.soft_close` | `ReopenPeriodCommand` | Контролируемое переоткрытие периода (строго запрещено для `BFO_APPROVED_SEALED`) |
| `POST` | `/api/v1/ledger/holding/eliminate` | `ledger.holding.consolidate` | `RunHoldingEliminationCommand` | Сверка матрицы `ICMR` и генерация элиминационных проводок ВГО в книге `MGMT_ELIM` (`ADR-016`) |

### 2.5 Группа 4: Первичные документы, печать `Typst` и архив 402-ФЗ (`/api/v1/docs/*`)

| Метод | Канонический путь | Ability (`aifina-authz`) | CommandSpec / Query | Описание контракта |
|---|---|---|---|---|
| `GET` | `/api/v1/docs/primary` | `doc.primary.read` | `PrimaryDocsListQuery` | Реестр первички `doc_primary_header` (`INVOICE`, `UPD`, `UKD`, `ETRN`, `KS2_KS3`, `CASH_*`) |
| `POST` | `/api/v1/docs/primary` | `doc.primary.draft` | `CreatePrimaryDocDraftCommand` | Создание черновика первичного документа (`qty_scaled_11`, `price_scaled_11`, `int64` копейки) |
| `GET` | `/api/v1/docs/primary/{docId}` | `doc.primary.read` | `PrimaryDocDetailQuery` | Полная карточка документа, строки `N(26.11)`, связи авансовых СФ (строка `5б`), КИЗ/РНПТ |
| `PUT` | `/api/v1/docs/primary/{docId}` | `doc.primary.draft` | `UpdatePrimaryDocDraftCommand` | Обновление черновика с оптимистической блокировкой по `expected_revision` |
| `POST` | `/api/v1/docs/primary/{docId}/post` | `doc.primary.post` | `PostPrimaryDocCommand` | Проведение по паттерну Recorder (3 даты ФСБУ 27/2021: `document_date`, `economic_date`, `posted_at`) |
| `POST` | `/api/v1/docs/primary/{docId}/render-pdf` | `doc.primary.read` | `RenderPrimaryDocPdfCommand` | Генерация `PDF/A-2u` или гибридного `PDF/A-3u` (с вложенным XML УПД `5.03` + `lopdf` XMP + `veraPDF`) через `DocumentRenderPort` (`Typst 0.15.1`) |
| `POST` | `/api/v1/docs/ocr/intake` | `doc.primary.draft` | `StageOcrDocumentCommand` | Приём `blob_ref` из `Vaulter` на разбор в `KnowKit`/`AgentHub` с проверкой `BEC` и `deal_fingerprint` |
| `GET` | `/api/v1/docs/archive/{docId}/manifest` | `doc.archive.export_93nk` | `ArchiveManifestQuery` | Неизменяемый манифест хранения 402-ФЗ `doc_archive_manifest` (`retention_until` 5–75 лет) |

### 2.6 Группа 5: ЮЗЭДО, ГОСТ УКЭП и МЧД 003 (`/api/v1/edo/*`)

| Метод | Канонический путь | Ability (`aifina-authz`) | CommandSpec / Query | Описание контракта |
|---|---|---|---|---|
| `GET` | `/api/v1/edo/envelopes` | `edo.envelope.read` | `EdoEnvelopesListQuery` | Входящие и исходящие пакеты Диадок / СБИС / ГИС ЭПД (`doc_edo_envelope`) |
| `POST` | `/api/v1/edo/sync/trigger` | `edo.envelope.stage_reply` | `TriggerEdoBoxSyncCommand` | Принудительный опрос курсора `GetNewEvents V8` / 4-кортежа `СБИС.СписокИзменений` |
| `POST` | `/api/v1/edo/envelopes/{envId}/prepare-sign` | `edo.envelope.stage_reply` | `PrepareEdoDigestToSignCommand` | Формирование канонического буфера `windows-1251` и Стрибог-256 хеша под клиентский `CAdES-BES` |
| `POST` | `/api/v1/edo/envelopes/{envId}/submit-signature` | `edo.document.sign_ukep` (`ai_forbidden`) | `SubmitDetachedCadesBesCommand` | Приём клиентского `CAdES-BES`, серверное дообогащение до `CAdES-X Long Type 1` и отправка ОЭД |
| `POST` | `/api/v1/edo/envelopes/{envId}/universal-message` | `edo.envelope.stage_reply` | `SendEdoUniversalMessageCommand` | Отправка УС `1999` / `2007` (карантин МЧД) / `2999` (уточнение) / `3999` (отказ) |
| `POST` | `/api/v1/edo/mchd/validate` | `edo.mchd.manage` | `ValidateMchd003Command` | Онлайн 7-шаговая проверка `EMCHD_1` в ЦПРР ФНС по 3-кортежу (`TTL = 0` для `ACTIVE`) |
| `GET` | `/api/v1/edo/mchd` | `edo.envelope.read` | `MchdRegistryListQuery` | Реестр зарегистрированных МЧД `003` / ФНС `5.03` / СФР `2.0` с контролем лимитов сделок |

### 2.7 Группа 6: Открытый банкинг, Выписки и Эквайринг `57.03` (`/api/v1/bank/*`, `/api/v1/webhooks/bank/*`)

| Метод | Канонический путь | Ability (`aifina-authz`) | CommandSpec / Query | Описание контракта |
|---|---|---|---|---|
| `GET` | `/api/v1/bank/connections` | `bank.statement.read` | `BankConnectionsQuery` | Статусы коннекторов Топ-6 банков РФ + ЦБ ФАПИ в `Proxyma` и `bank_daily_balance` |
| `POST` | `/api/v1/bank/connections/{connId}/sync` | `bank.statement.import_match` | `SyncBankStatementCommand` | Загрузка выписки с 4-уровневой дедупликацией `StatementDedup` и сверкой сальдо `51` |
| `POST` | `/api/v1/bank/statements/import-file` | `bank.statement.import_match` | `ImportOfflineStatementCommand` | Импорт `1CClientBankExchange 1.03` (автодетект UTF-8/CP1251/CP866) или `ISO 20022 camt.053` |
| `GET` | `/api/v1/bank/transactions` | `bank.statement.read` | `BankTransactionsQuery` | Лента `bank_transaction` (`PENDING_HOLD` vs `POSTED_SETTLED`) и предложения `L2RuleEngine` |
| `POST` | `/api/v1/bank/transactions/{txId}/categorize` | `bank.statement.post` | `CategorizeBankTxCommand` | Утверждение разноски выписки в ГК и дообучение `org_categorization_memory` |
| `POST` | `/api/v1/bank/payment-orders` | `bank.draft.create` | `CreatePaymentOrderDraftCommand` | Создание платёжки с жёсткой валидацией 762-П и Приказа Минфина № 58н (`КПП=0` для ЕНП) |
| `POST` | `/api/v1/bank/payment-orders/{orderId}/push-draft` | `bank.draft.push_unsigned` (`ai_forbidden`) | `PushPaymentDraftToBankCommand` | Выгрузка черновика `for-sign` в ДБО банка (требует `HumanActorProof`, `DraftOnlyPayloadGuard`) |
| `POST` | `/api/v1/bank/acquiring/reconcile` | `bank.statement.post` | `ReconcileAcquiring5703Command` | Двухступенчатая автосверка `57.03` (`RRN/QRC` + `subset-sum`, НДС `22%` карт vs льгота СБП) |
| `POST` | `/api/v1/bank/sbp/qr` | `bank.draft.create` | `GenerateSbpQrCommand` | Выпуск динамического B2B/B2C QR СБП НСПК и связка со счётом на оплату |
| `POST` | `/api/v1/webhooks/bank/{provider}` | `PxmWebhookVerifier` (ГОСТ JWS / RS256) | `IngestBankWebhookCommand` | Приём подписанного push-уведомления банка через шлюз `Proxyma` в очередь дедупликации |

### 2.8 Группа 7: Казначейство, БДДС и Прогноз кассовых разрывов (`/api/v1/treasury/*`)

| Метод | Канонический путь | Ability (`aifina-authz`) | CommandSpec / Query | Описание контракта |
|---|---|---|---|---|
| `GET` | `/api/v1/treasury/calendar` | `treasury.calendar.read` | `PaymentCalendarMatrixQuery` | Матрица `Дни × Юрлица × Счета` (очерёдность ст. 855 ГК РФ, обособление `55.ИГК`) |
| `POST` | `/api/v1/treasury/requests` | `treasury.payment_request.create` | `CreatePaymentRequestCommand` | Создание заявки на расходование ДС (`SOLO_FASTTRACK` или `CONTROLLED_MATRIX` с проверкой БДДС) |
| `POST` | `/api/v1/treasury/requests/{reqId}/approve` | `treasury.payment_request.approve` | `ApprovePaymentRequestCommand` | Согласование заявки казначеем/CFO с проверкой `SoD` и автоэскалацией 24ч |
| `GET` | `/api/v1/treasury/bdds-limits` | `treasury.calendar.read` | `BddsLimitsQuery` | Исполнение лимитов ЦФО (`consumed_minor + reserved_minor` vs лимит статьи) |
| `PUT` | `/api/v1/treasury/bdds-limits` | `treasury.bdds_limit.manage` | `UpsertBddsLimitsCommand` | Установка бюджетов БДДС и режима контроля (`SIGNAL` / `BLOCKING_ESCALATE`) |
| `GET` | `/api/v1/treasury/forecast` | `treasury.calendar.read` | `CashGapForecastQuery` | 6-слойный квантильный прогноз `P10 / P50 / P90` на `30 / 90` дней со свободным остатком `B_0^free` |

### 2.9 Группа 8: Налоги РФ 2026+, БФО ФСБУ 4/2023, `.atcp` и ЕНС (`/api/v1/tax/*`)

| Метод | Канонический путь | Ability (`aifina-authz`) | CommandSpec / Query | Описание контракта |
|---|---|---|---|---|
| `GET` | `/api/v1/tax/obligations` | `tax.register.read` | `TaxCalendarObligationsQuery` | Налоговый календарь `tax_obligation` (ЕНС `25/28`, НДФЛ `3/5` и `30.12`, СФР `15`, АУСН `25`) |
| `POST` | `/api/v1/tax/calculations/run` | `tax.calculation.run` | `CalculatePeriodTaxesCommand` | Битемпоральный расчёт налогов периода по правилам `.atcp` v2 (`tax_calculation` + `facts_hash`) |
| `GET` | `/api/v1/tax/vat/books` | `tax.register.read` | `VatBooksQuery` | Книга покупок и Книга продаж 2026+ (ставка `22%`, `5%/7%`, графы `7а / 11а / 14а / 17а`, доп. листы) |
| `GET` | `/api/v1/tax/usn/kudir` | `tax.register.read` | `UsnKudirQuery` | КУДиР по коммутативной решётке 3 условий и монитор порога `20 млн ₽` (`425-ФЗ` с 2026 г.; пролонгация 2027–2029 по `228-ФЗ`) |
| `POST` | `/api/v1/tax/returns/generate` | `tax.ens_notification.prepare` | `GenerateStatutoryReturnCommand` | Сборка XML декларации / уведомления `КНД 1110355` + офлайн-проверка XSD и `KsRuleAst` |
| `POST` | `/api/v1/tax/returns/{returnId}/submit` | `tax.declaration.sign_submit` (`ai_forbidden`) | `SubmitTaxReturnTksCommand` | Отправка подписанного клиентом транспортного контейнера ТКС через `TaxSubmissionPort` |
| `GET` | `/api/v1/tax/ens/state` | `tax.register.read` | `EnsStateAndReconciliationQuery` | Сальдо `68.90` (свободное), `68.90.R` (резерв) и `68.90.P` (камеральный карантин) + сверка `КНД 1160082 / 1120502` |
| `POST` | `/api/v1/tax/ens/reconcile` | `tax.calculation.run` | `RunEnsReconciliationCommand` | Запуск 4-проходного `EnsReconciliationEngine` по ИОН-ответу ФНС |
| `GET` | `/api/v1/tax/demands` | `tax.register.read` | `FnsDemandsListQuery` | Требования ИФНС (`КНД 1165050`) со сторожевыми таймерами `6 + 5` и `10` рабочих дней |
| `POST` | `/api/v1/tax/demands/{demandId}/build-package` | `doc.archive.export_93nk` | `BuildArt93PackageCommand` | Автосборка ответа `ON_OTTRNDS 5.04` или архива ст. 93 НК РФ с описью `ON_DOCNPNO 5.03` |
| `POST` | `/api/v1/tax/regcontent/apply-bundle` | `plugin.org.enable` | `ApplyAtcpBundleCommand` | Установка подписанного Ed25519 пакета `.atcp` v2 / `.atcp-bundle` с прогоном `golden_tests` в `SAVEPOINT` |
| `POST` | `/api/v1/tax/bfo/generate` | `tax.calculation.run` | `GenerateBfoFsbu4Command` | Сборка годовой БФО по ФСБУ 4/2023 (`КНД 0710099` XSD `5.11` ГИР БО, нетто-балансировщик тыс. руб.) |
| `POST` | `/api/v1/tax/bfo/seal-year` | `ledger.period.hard_seal` (`ai_forbidden`) | `SealApprovedBfoYearCommand` | Необратимая печать утверждённой годовой БФО (`BFO_APPROVED_SEALED`, блокирует `reopen`) |

### 2.9a Группа 8a: Основные средства, НМА и Лизинг ФСБУ 6/26/14/25 (`/api/v1/assets/*`, `/api/v1/leases/*`)

| Метод | Канонический путь | Ability (`aifina-authz`) | CommandSpec / Query | Описание контракта |
|---|---|---|---|---|
| `GET` | `/api/v1/assets` | `assets.card.read` | `FixedAssetsListQuery` | Реестр ОС (`01`), НМА (`04`), капвложений (`08`) и малоценных объектов `012` |
| `POST` | `/api/v1/assets` | `assets.lifecycle.post` | `CommissionFixedAssetCommand` | Ввод ОС/НМА в эксплуатацию (`no_partial_split = true` для НДС `19.01/19.02`) |
| `POST` | `/api/v1/assets/{assetId}/revise` | `assets.lifecycle.post` | `SupersedeAssetRevisionCommand` | Темпоральный пересмотр СПИ, ликвидационной стоимости, модернизация и IAS 36 (`TemporalRepository.supersede`) |
| `GET` | `/api/v1/leases` | `assets.card.read` | `LeaseContractsListQuery` | Реестр договоров аренды и лизинга ФСБУ 25/2018 (`01.03`, `76.07.1/.5/.9`) |
| `POST` | `/api/v1/leases` | `assets.lifecycle.post` | `RecognizeLeaseFsbu25Command` | Первоначальное признание ППА и дисконтирование ОА на `Decimal(scale=28)` без `float` |
| `POST` | `/api/v1/leases/{leaseId}/modify` | `assets.lifecycle.post` | `ModifyOrTerminateLeaseCommand` | Проспективная модификация графика/ставки (п. 21 ФСБУ 25) или досрочное закрытие (п. 23) |

### 2.10 Группа 9: Аналитика СКД 2.0, Кокпит Владельца и Экспорт (`/api/v1/reports/*`)

| Метод | Канонический путь | Ability (`aifina-authz`) | CommandSpec / Query | Описание контракта |
|---|---|---|---|---|
| `GET` | `/api/v1/reports/owner-cockpit` | `report.mgmt.read` | `OwnerCockpitSignalsQuery` | 5 ключевых сигналов собственника за `<= 10 с` (свободные деньги `B_0^free`, копилка налогов, P&L, AR/AP, риски) |
| `POST` | `/api/v1/reports/semantic/describe` | `report.mgmt.read` | `SemanticDescribeQuery` | Метаданные доступных мер, измерений и обязательств `ReportingObligations` |
| `POST` | `/api/v1/reports/semantic/query` | `report.statutory.read` | `ExecuteSemanticQuery` | Выполнение `SemanticQuery` (`rpt_rollup` + PG 19 `ROLLUP/CUBE` + `FORCE RLS`, `p95 <= 150 мс`, 0 `DuckDB` на M1) |
| `GET` | `/api/v1/reports/drilldown/{traceId}` | `report.statutory.read` | `ReportDrilldownQuery` | Сквозная расшифровка любого показателя до проводки `fin_journal_entry` и скана в `Vaulter` |
| `POST` | `/api/v1/reports/export/xlsx` | `report.export.download` | `StreamReportXlsxCommand` | Потоковая генерация `.xlsx` через `DocumentRenderPort` (`rust_xlsxwriter >= 0.105`, `constant_memory`, барьер `10^15-1`, экранирование формул) |
| `POST` | `/api/v1/reports/what-if/simulate` | `ai.copilot.query` | `SimulateWhatIfScenarioQuery` | Эфемерное CoW-моделирование `ScenarioSandboxEngine` (`0` записей в БД, матрица налоговых режимов) |

### 2.11 Группа 10: Конструктор `AiFina Studio` и `AxiomaIR v2.0` (`/api/v1/studio/*`)

| Метод | Канонический путь | Ability (`aifina-authz`) | CommandSpec / Query | Описание контракта |
|---|---|---|---|---|
| `GET` | `/api/v1/studio/packages` | `studio.package.read` | `StudioPackagesListQuery` | Список кастомизаций тенанта (`zero_ddl_cst` и `plugin_physical`), ревизии и статус индексов |
| `GET` | `/api/v1/studio/packages/{pkgKey}/ir` | `studio.package.read` | `ExportAxiomaIrBundleQuery` | Выгрузка канонического `AxiomaIrBundle` v2.0 + `ir_keys.json` (`Rfc8785Jcs`) |
| `POST` | `/api/v1/studio/packages/{pkgKey}/sandbox-apply` | `studio.package.edit_sandbox` | `ApplyStudioSandboxPatchCommand` | Монтирование патча `AxiomaIR` в песочницу `OverlaySandbox` (`is_sandbox = 1`) через 4 гейта |
| `POST` | `/api/v1/studio/packages/{pkgKey}/publish` | `studio.package.publish_prod` | `PublishStudioRevisionCommand` | Атомарное переключение `active_version` за `< 10 мс` и постановка задач `CREATE INDEX CONCURRENTLY` |
| `POST` | `/api/v1/studio/packages/{pkgKey}/rollback` | `studio.package.publish_prod` | `RollbackStudioRevisionCommand` | Мгновенный forward-откат на предыдущую ревизию без потери накопленных колонок |
| `POST` | `/api/v1/studio/packages/{pkgKey}/promote` | `studio.package.publish_prod` | `StartPromoteToModuleCommand` | Запуск 3-фазного онлайн-перехода `cst_* -> plg_*` (`Dual-Write -> Backfill -> Cutover`, `ADR-061`) |

### 2.12 Группа 11: Промышленная миграция из 1С и `ModeMigration` (`/api/v1/migration/*`)

| Метод | Канонический путь | Ability (`aifina-authz`) | CommandSpec / Query | Описание контракта |
|---|---|---|---|---|
| `POST` | `/api/v1/migration/1c/intake` | `org.migration.execute` | `Intake1cArchiveCommand` | Приём архива `.afmig` / `EnterpriseData` из `AiFina_Extractor.epf` на разбор в `aifina-xml-xsd` |
| `GET` | `/api/v1/migration/1c/runs/{runId}/coa-map` | `ledger.coa.read` | `MigrationCoaMappingQuery` | Предложения `AiCoaMapper` по маппингу кастомных субсчетов и субконто 1С |
| `POST` | `/api/v1/migration/1c/runs/{runId}/post-opening` | `org.migration.execute` | `PostOpeningBalances000Command` | Ввод начальных остатков через двойной счёт `000` (`suspense_balancing === 0`, `ADR-056`) |
| `POST` | `/api/v1/migration/1c/runs/{runId}/verify-3gate` | `org.migration.execute` | `VerifyMigration3GateCommand` | 3-Gate сверка `INV-MIG-3` в `crates/aifina-migration` (`mig_3gate_recon.rs` поверх PG 19 `ROLLUP/CUBE`, 0 `DuckDB` на M1) и режим `Parallel Run` |
| `POST` | `/api/v1/migration/mode/export-snapshot` | `org.migration.execute` | `ExportModeMigrationCommand` | Детерминированная выгрузка `MigrationSnapshot` (`SQLite WAL <-> PostgreSQL 19`, `ADR-009`) |

### 2.13 Группа 12: Мультибухгалтерия и Консоль Партнёра B2B2C (`/api/v1/partner/*`)

| Метод | Канонический путь | Ability (`aifina-authz`) | CommandSpec / Query | Описание контракта |
|---|---|---|---|---|
| `GET` | `/api/v1/partner/radar` | `partner.radar.read` | `PartnerClientRadarQuery` | Матрица `cp_partner_client_radar` на 500 клиентских баз по 4 участкам (Банк, Первичка, ЗП, Налоги) |
| `POST` | `/api/v1/partner/staff/{staffId}/revoke-instant` | `partner.pool.manage` | `RevokePartnerStaffAccessCommand` | Отзыв доступа сотрудника бухфирмы за `< 1 с` инкрементом `staff_epoch` во всех клиентских базах |
| `POST` | `/api/v1/partner/clients/{clientOrgId}/handover` | `partner.engagement.handover` | `ExecuteClientHandoverCommand` | Бесшовная передача базы клиенту в 1 клик (`Handover` без потери истории и архива 402-ФЗ, `ADR-011`) |
| `PUT` | `/api/v1/partner/whitelabel/theme` | `partner.pool.manage` | `UpdateWhiteLabelTokensCommand` | Обновление цветовых токенов W3C DTCG `oklch` партнёрской витрины |

### 2.14 Группа 13: Экосистемные швы `FinBridge`, `FlexCRM`, `AiResto`, `Agelto` (`/api/v1/seams/*`)

| Метод | Канонический путь | AuthN / Ability контура | CommandSpec / Query | Описание контракта (детально в `S03.02`) |
|---|---|---|---|---|
| `POST` | `/api/v1/seams/finbridge/wakeup` | `X-Axioma-Wire-Signature` | `NotifyFinBridgeFactsCommand` | Асинхронный сигнал `billing.aifina.fact_emitted` от `Billium` для немедленного pull-чтения |
| `GET` | `/api/v1/seams/finbridge/quarantine` | `seams.finbridge.read` | `FinBridgeQuarantineQuery` | Список неблокирующего карантина `finbridge_quarantine` и статус сверки счёта `62` |
| `POST` | `/api/v1/seams/finbridge/quarantine/{id}/replay` | `seams.finbridge.manage` | `ReplayQuarantinedFactCommand` | Штатное перепроигрывание карантинного факта после обновления схемы или справочника |
| `GET` | `/api/v1/seams/flexcrm/deals/{dealUuid}/invoices` | `X-Flex-Sibling-Token` (`45s`) | `DealInvoicesSummaryQuery` | Компактный срез счетов, оплат и УПД сделки для Web Component `<aifina-deal-invoices>` |
| `POST` | `/api/v1/seams/flexcrm/deals/{dealUuid}/invoices` | `X-Flex-Sibling-Token` (`45s`) | `CreateDealInvoiceCommand` | Выставление счёта из сделки со штрихкодом ГОСТ `ST00012` / СБП и фиксацией У.Е. |
| `POST` | `/api/v1/seams/flexcrm/sagas/step` | `X-Flex-Sibling-Token` (`45s`) | `ExecuteSiblingSagaStepCommand` | Прямой шаг федеративной саги `ScenarioRunner` (`agt_step_` 5-key JCS-05) |
| `POST` | `/api/v1/seams/flexcrm/sagas/compensate` | `X-Flex-Sibling-Token` (`45s`) | `CompensateSiblingSagaStepCommand` | Идемпотентная компенсация шага саги (`voided_by_saga` / `Ledger.reverse`) |
| `POST` | `/api/v1/seams/flexcrm/attendance/batches` | `X-Axioma-Wire-Signature` | `IngestAttendanceBatchCommand` | Приём батча `attendance.payroll_batch.v1` (`SUMMARY_GL_POSTINGS` или `RAW_TIMESHEET_T13`) |
| `POST` | `/api/v1/seams/construction/ks-packages` | `X-Axioma-Wire-Signature` | `IngestConstructionKsCommand` | Приём подписанных актов `КС-2/КС-3` (`construction.ks_package.signed.v1`) из `vert_construction` |
| `POST` | `/api/v1/seams/construction/m15-reports` | `X-Axioma-Wire-Signature` | `IngestConstructionM15Command` | Приём накладных и отчётов давальческого сырья `М-15` (`003` / `10.07`) |
| `POST` | `/api/v1/seams/airesto/shifts` | `X-Axioma-Wire-Signature` | `IngestAiRestoShiftCommand` | Приём закрытия кассовой смены `airesto.shift_close.v1`, списаний ТТК и счётчика `<= 3 млрд ₽` |
| `GET` | `/api/v1/seams/airesto/tax-delta` | `X-Axioma-Wire-Signature` | `AiRestoCatalogTaxDeltaQuery` | Выдача дельты ставок НДС ФФД 1.2 при смене порога `20 млн ₽` / `3 млрд ₽` |
| `POST` | `/api/v1/seams/airesto/export` | `X-Axioma-Wire-Signature` | `ExportAiRestoEnterpriseDataCommand` | Двунаправленная выгрузка первички/накладных общепита в формат `EnterpriseData 1.20` |
| `POST` | `/api/v1/seams/agelto/contracts` | `X-Axioma-Wire-Signature` | `IngestAgeltoIgkContractCommand` | Регистрация госконтракта `agelto.igk_contract.v1` (`44-ФЗ/223-ФЗ`, спецсчета `55.ИГК`, ЕИС приёмка) |

---

## 3. Единый конверт ответов, строковый барьер `int64` и каталог ошибок RFC 9457

### 3.1 Правила сериализации чисел и денег (`ADR-003`, `v2/01 §5`, `Premortem К2`)

На всех HTTP JSON, WebSocket, MCP и FRB швах действует жёсткий стандарт **RFC 8785 JCS** (проверенный на всех **440 тест-векторах RFC 8785**; крейт `serde_jcs 0.1` **запрещён** в `deny.toml` из-за ~4,7% брака UTF-16) и **I-JSON (RFC 7493)**:
1. Числа с плавающей точкой (`f32`/`f64`/`double`/`number`/экспоненциальная запись `1e5`) в денежных суммах, ставках, количествах и курсах **физически запрещены** (`Zero-Float`).
2. Любое целое число в JSON-полях разрешено только внутри точного диапазона IEEE-754 `[-9007199254740991, +9007199254740991]` (`±(2^53 - 1)`). Попытка сериализовать `i64` за этим барьером числовым литералом отклоняется ошибкой `aifina.validation.unsafe_integer`.
3. **Каноническое представление денег на проводе:** объект **`{"currency": "RUB", "minor": "1250050"}`** (знаковые `i64` минорные единицы ISO 4217 **всегда** десятичной строкой без ведущих нулей; `0 number` в `apps/aifina-web`, `0 Int64List`). Масштабированные количества `QtyScaled11` (`i128`, `10^11`), складские `QtyMicro` (`i64`, `10^6`), `rate_nano` (`10^9`) и внешние `BIGINT` сериализуются строками десятичных цифр; на шве с `Billium` поддерживается совместимый объект `MoneyWire` (`{"amount": "154000.00", "currency": "RUB"}`).

### 3.2 Успешный конверт ответа (`application/json; charset=utf-8`)

```json
{
  "data": {
    "entryId": "jrn_01JEF8V9K2M4N6P8Q0R2S4T6V8",
    "bookCode": "RSBU",
    "totalDebit": {
      "currency": "RUB",
      "minor": "12200000"
    },
    "postedAt": "2026-04-15T09:12:04.118Z"
  },
  "meta": {
    "requestId": "cmd_01JEF8V9J0A1B2C3D4E5F6G7H8",
    "cmdReceiptId": "cmd_01JEF8V9K3Z9Y8X7W6V5U4T3S2",
    "idempotencyReplayed": false,
    "policyEpoch": 42,
    "nextCursor": null
  }
}
```

### 3.3 Конверт ошибок **RFC 9457 Problem Details** (`application/problem+json`, с обязательным `hint` для ИИ и UI)

Все ошибки во всех поверхностях (HTTP `aifina-api`, `aifina check --json`, `aifina-wasm-host`, рендереры `aifina-studio`) возвращаются строго со структурой RFC 9457 (`crates/aifina-core::ProblemDetails`), включая поле **`hint`** (`v2/03 §5`):

```json
{
  "type": "urn:aifina:problem:ledger:period_closed",
  "title": "Accounting period is closed for mutations",
  "status": 409,
  "detail": "Period 2026-Q1 is in HARD_CLOSED state; post adjustment in 2026-Q2 per PBU 22/2010.",
  "instance": "/api/v1/docs/primary/doc_01JEF8R1A2B3C4D5E6F7G8H9J0/post",
  "code": "aifina.ledger.period_closed",
  "category": "period_closed",
  "retryable": false,
  "ownerActionRequired": false,
  "hint": "Set occurredOn to an open period >= 2026-04-01 or submit a DualControl reopen request if period is not BFO_APPROVED_SEALED.",
  "sameKey": false,
  "correlationId": "cmd_01JEF8V9J0A1B2C3D4E5F6G7H8",
  "decisionRef": "dec_01JEF8V9J5K6L7M8N9P0Q1R2S3",
  "violations": [
    {
      "field": "economicDate",
      "code": "date_in_hard_closed_period",
      "message": "2026-03-30 belongs to closed period 2026-Q1"
    }
  ]
}
```

### 3.4 Полный каталог 40 канонических кодов ошибок (`aifina.<domain>.<reason>`)

| Код ошибки (`code`) | HTTP | Категория `aifina-core::ProblemKind` | `retryable` | Условие возникновения |
|---|---|---|---|---|
| `aifina.validation.invalid_payload` | `400` | `ValidationFailure` | `false` | Нарушение JSON Schema 2020-12, одиночный UTF-16 суррогат или `float` в денежном поле |
| `aifina.validation.unsafe_integer` | `422` | `ValidationFailure` | `false` | Числовой JSON литерал вне диапазона I-JSON `±(2^53-1)` вместо строки |
| `aifina.validation.money_scale_invalid` | `422` | `ValidationFailure` | `false` | Нарушение шкалы валюты ISO 4217 или невязка `net + vat != gross` |
| `aifina.validation.boundary_arg_forbidden` | `400` | `ValidationFailure` | `false` | Попытка передать `org_id` / `tenant_id` / `actor_id` в клиентском payload |
| `aifina.auth.unauthenticated` | `401` | `PermissionFailure` | `false` | Отсутствует, истёк или криптографически невалиден Bearer / `X-Flex-Sibling-Token` |
| `aifina.auth.permission_denied` | `403` | `PermissionFailure` | `false` | Отказ `aifina-authz` PDP (`Effect::Deny`, ссылка `decisionRef` и `hint` в ответе) |
| `aifina.auth.ai_execution_forbidden` | `403` | `PermissionFailure` | `false` | Сработал барьер `ai_forbidden = true` (`Money Execution Ban` / ТКС без человека) |
| `aifina.auth.sod_conflict` | `403` | `PermissionFailure` | `false` | Нарушение правила разделения обязанностей `authz_sod_rule` (`strict`) |
| `aifina.auth.dual_control_required` | `428` | `PermissionFailure` | `false` | Требуется акцепт второго лица `DualControlObligation` в `/api/v1/personas/approvals` |
| `aifina.auth.policy_epoch_stale` | `409` | `ConflictFailure` | `true` | `policy_epoch` или `staff_epoch` клиента отстал от актуального состояния PDP |
| `aifina.auth.partner_staff_revoked` | `403` | `PermissionFailure` | `false` | Сотрудник бухфирмы `L0` отозван инкрементом `staff_epoch` (`< 1 с` на всех клиентских базах) |
| `aifina.auth.tax_hygiene_cross_inn_ban` | `403` | `PermissionFailure` | `false` | Сработал неотключаемый запрет ст. 86 НК РФ на пакетную подпись по разным ИНН (`SOD-08`) |
| `aifina.license.read_only_grace_expired` | `402` | `PermissionFailure` | `false` | Коммерческая лицензия `.axlic` / `Tariffler` или квота перешла в `LEGACY_STATUTORY_COMPLETION` (для новой первички) либо `EXPIRED_READ_EXPORT_ONLY` (`GET` и экспорт `.xlsx`/XML остаются `200 OK`; коды `403` зарезервированы строго под RBAC/SoD/отзыв/подделку подписи) |
| `aifina.license.slot_not_entitled` | `402` | `PermissionFailure` | `false` | Целевая модульная конфигурация (`conf:*` / `addon:*`) или квота `ControLLM` не покрыта коммерческим планом `planeCTariffler` |
| `aifina.license.clock_rollback_detected` | `403` | `PermissionFailure` | `false` | `MonotonicClockGuard` зафиксировал откат системных часов или подделку подписи `.axlic` (`TAMPER_FAIL_CLOSED`) |
| `aifina.sys.fenced_reconciliation` | `423` | `ConflictFailure` | `false` | Карантин `RuntimeAuthority` при обнаружении PITR-отката БД относительно внешнего анкера (`F06`) |
| `aifina.resource.not_found` | `404` | `NotFoundFailure` | `false` | Целевой агрегат отсутствует или скрыт политикой `FORCE RLS` |
| `aifina.archive.legal_hold_locked` | `423` | `ConflictFailure` | `false` | Попытка удаления объекта под защитой 402-ФЗ `Legal Hold` (`retention_until > today`) |
| `aifina.idempotency.key_missing` | `400` | `ValidationFailure` | `false` | Мутирующий HTTP-запрос отправлен без заголовка `Idempotency-Key` |
| `aifina.idempotency.command_in_progress` | `409` | `ConflictFailure` | `true` | Параллельный запрос с тем же `(org_id, command_key, idempotency_key)` ещё исполняется (`Retry-After: 1`) |
| `aifina.idempotency.fingerprint_mismatch` | `422` | `ConflictFailure` | `false` | Повторное использование `Idempotency-Key` с другим JCS `payload_sha256` |
| `aifina.conflict.revision_mismatch` | `409` | `ConflictFailure` | `false` | Гонка TOCTOU: версия агрегата или `facts_hash` изменились с момента `prepare` |
| `aifina.ledger.unbalanced_entry` | `422` | `ValidationFailure` | `false` | Нарушение фундаментального тождества `Σ debit_minor != Σ credit_minor` |
| `aifina.ledger.period_closed` | `409` | `PeriodClosedFailure` | `false` | Попытка записи в период со статусом `HARD_CLOSED` или `BFO_APPROVED_SEALED` |
| `aifina.ledger.storno_ceiling_exceeded` | `422` | `ValidationFailure` | `false` | Сумма частичных красных сторно превысила исходную проводку (инвариант `I3`) |
| `aifina.bank.payment_58n_invalid` | `422` | `ValidationFailure` | `false` | Ошибка реквизитов Приказа Минфина № 58н, ключа БИК ЦБ № 515 или УИН |
| `aifina.bank.bec_account_quarantined` | `409` | `ConflictFailure` | `false` | Карантин `BEC_BANK_ACCOUNT_MISMATCH`: новый р/с поставщика из незащищённого канала |
| `aifina.treasury.earmarked_igk_violation` | `422` | `ValidationFailure` | `false` | Попытка коммерческого платежа с целевого спецсчёта госконтракта `55.ИГК` |
| `aifina.edo.mchd_invalid_or_revoked` | `422` | `ValidationFailure` | `false` | МЧД `003` не прошла 7-шаговую проверку ЦПРР ФНС или отозвана (`REVOKED`) |
| `aifina.tax.ks_critical_refusal` | `422` | `ValidationFailure` | `false` | Сработало блокирующее контрольное соотношение (Google CEL / `KsRuleAst` `critical_refusal`) или XSD (`libxml2`) |
| `aifina.tax.unverified_territory_coverage` | `422` | `ValidationFailure` | `false` | Для территории/ОКТМО статус покрытия в `coverage_registry.json` равен `UNVERIFIED_NO_PACK_COVERAGE` (отсутствует региональный оверлей `.atcp`) |
| `aifina.marking.fbs_kiz_scan_required` | `422` | `ValidationFailure` | `false` | Отгрузка FBS/DBS по маркируемой группе без валидного `kiz_full_gs1_crypto` (`inv_marking_unit`) |
| `aifina.construction.netting_gen_fee_prohibited` | `422` | `ValidationFailure` | `false` | Попытка сальдировать генподрядный процент внутри `КС-2` вместо встречного УПД `5.03` и акта зачёта |
| `aifina.regcontent.pack_rejected` | `422` | `ContentPackRejected` | `false` | Нарушение подписи TUF, откат версии, инвариант `P9` (код в архиве) или падение `golden_tests` `.atcp` |
| `aifina.regcontent.sdk_upgrade_required` | `422` | `ContentPackRejected` | `false` | Пакет `.atcp` v2 требует обновления ядра (`manifest.minSdkVersion > currentSdkVersion`) |
| `aifina.plugin.incompatible_or_parked` | `503` | `PluginIncompatible` | `true` | Плагин остановлен 4-барьерным `Kill-Switch` (`PARKED_BY_KILL_SWITCH`; при `SECURITY_REVOKED` `retryable: false`) или не прошёл `CompatGate` |
| `aifina.query.missing_index_or_budget` | `422` | `ValidationFailure` | `false` | `QueryCostGuard` отклонил запрос без покрывающего индекса с лидирующим `org_id` |
| `aifina.infra.storage_unsafe_fs` | `503` | `InfraFailure` | `false` | `StorageSafetyGate` заблокировал открытие SQLite на сетевой/облачной ФС (`SMB/NFS/OneDrive/Яндекс.Диск`) |
| `aifina.infra.upstream_unavailable` | `502` | `InfraFailure` | `true` | Внешний шлюз ОЭД / Банка / ЦПРР недоступен (сработал Circuit Breaker `Proxyma`) |
| `aifina.infra.rate_limited` | `429` | `InfraFailure` | `true` | Превышена квота GCRA (возвращается заголовок `Retry-After`) |

---

## 4. Протокол идемпотентности мутаций (`Idempotency-Key` + `lease_token` CAS + `streaming_artifact`)

Идемпотентность всех HTTP-мутаций и MCP-вызовов опирается на таблицу `cmd_receipt` (`crates/aifina-store-pg` / `crates/aifina-store-sqlite`: уникальный индекс `cmd_receipt_identity (org_id, command_key, idempotency_key)`, окно хранения **30 дней**) и расширение OpenAPI `x-aifina-idempotency: unary | streaming_artifact | saga_step | wire_event`.

1. **Формат ключа (REST и MCP):** в HTTP передаётся заголовок `Idempotency-Key: <ascii_printable_16..128>` (`ULID` / `UUIDv7`); на проводе `POST /mcp/v1` передаётся эквивалентный блок `_meta["com.axioma/idempotency"] = {"key": "<16..128>", "phase": "prepare" | "commit"}`, обрабатываемый единым координатором.
2. **Полный 6-компонентный дайджест запроса (`Request Tuple Fingerprint`):** во избежание коллизий при переиспользовании ключа на другом URL или с другими параметрами сервер вычисляет отпечаток над всеми значимыми компонентами запроса в алфавитном порядке ключей RFC 8785 JCS:
   `fingerprint = sha256Hex(utf8.encode(Rfc8785Jcs({"b": parsedBodyOrNull, "m": httpMethod, "o": orgId, "p": routeTemplate, "q": canonicalSortedQuery, "r": routePathParams})))`
   и сохраняет его в `cmd_receipt.fingerprint`.
3. **Защита от гонок по `lease_token` CAS и потоковый реплей `streaming_artifact`:**
   - **Монотонный `lease_token`:** на шаге `IdempotencyClaim` (`TX1`) запись захватывается с уникальным `lease_token = nextUlid()` и `lease_expires_at = now + 30s` (продлеваемым heartbeat для тяжёлых батчей). Пока аренда активна (`now < lease_expires_at`), параллельный дубликат немедленно получает **`409 aifina.idempotency.command_in_progress`** с заголовком `Retry-After: 2` (никогда не блокируя пул потоков ожидания БД). Фиксация бизнес-транзакции `TX2` выполняет `UPDATE cmd_receipt SET state = 'completed', result = $res WHERE org_id = $o AND command_key = $c AND idempotency_key = $k AND lease_token = $claimed_token` — если аренда истекла и была перехвачена другим воркером, `ROW_COUNT == 0` принудительно откатывает `TX2` (`0` двойных проводок!).
   - **Реплей больших выгрузок `streaming_artifact` (`> 1 MiB`):** для потоковых генераторов (`POST /api/v1/reports/export/xlsx`, `render-pdf`) тело не буферизуется в JSON-колонке `cmd_receipt.result`; вместо этого поток пишется в `Vaulter` CAS, в `cmd_receipt.result` сохраняется дескриптор `{blobRef: "vault://sha256/...", sha256, contentLength, pinnedWatermark}`, а повторный запрос с тем же `Idempotency-Key` отдаёт байты напрямую из CAS со сквозным `RSS <= 32 MiB`.

```mermaid
stateDiagram-v2
    [*] --> ReplayProbe: "Шаг 6 конвейера (до KillSwitch/License)"
    ReplayProbe --> ReplayStored: "state == 'completed' & fingerprint == match"
    ReplayProbe --> Mismatch422: "fingerprint != request_jcs_sha256"
    ReplayProbe --> GateCheck: "Записи нет или in_progress -> Шаг 7 LicenseGate"
    GateCheck --> ClaimLease: "Шаг 8 TX1: INSERT/STEAL expired с новым lease_token"
    GateCheck --> Conflict409: "state == 'in_progress' & now < lease_expires_at"
    ClaimLease --> CommitCas: "TX2 Co-Commit: бизнес-проводки + UPDATE WHERE lease_token == claimed"
    ClaimLease --> ReleaseOnTransientErr: "Rollback TX2 и освобождение lease при 5xx / ValidationFailure"
    Conflict409 --> [*]: "HTTP 409 aifina.idempotency.command_in_progress (Retry-After: 2)"
    Mismatch422 --> [*]: "HTTP 422 aifina.idempotency.fingerprint_mismatch"
    ReplayStored --> [*]: "HTTP 200/201 из cmd_receipt / Vaulter CAS (idempotencyReplayed: true)"
    CommitCas --> [*]: "HTTP 200/201 (idempotencyReplayed: false)"
```

---

## 5. WebSocket-каналы живых интентов (`/ws/v1/intents`)

Чтобы исключить передачу Bearer-токена в URL query string (утечка в access-логах прокси), подключение к `/ws/v1/intents` выполняется по **двухшаговому обмену одноразового тикета**:
1. Клиент запрашивает `POST /api/v1/personas/ws-ticket` (или передаёт заголовок `Sec-WebSocket-Protocol: aifina.intents.v1, ticket.<32_byte_base64url>` с `TTL = 30 с`, одноразовое погашение в памяти/Redis).
2. Все сообщения фреймируются в UTF-8 JSON с монотонным `seq` и `eventId` (`PrefixedUlid`), позволяя клиенту при переподключении дозапросить пропущенные события (`{"op": "resume", "lastEventId": "cmd_01JEF..."}`) из кольцевого буфера `RingBuffer` (`crates/aifina-core`).

| Топик (`channel`) | Направление | События (`intentType`) | Назначение в UX (`AXF v1`) |
|---|---|---|---|
| `org.{orgId}.session` | Server -> Client | `persona.epoch_bumped`, `license.state_changed`, `killswitch.engaged` | Мгновенный сброс прав PDP (`< 1 с` отзыв сотрудника бухфирмы) и баннер `Grace/Read-Only` |
| `org.{orgId}.doc.{docId}` | Bi-directional | `doc.presence_cursor`, `doc.revision_committed`, `doc.pdf_ready` | Защита от тихого затирания черновика другим бухгалтером и готовность `Typst` PDF |
| `org.{orgId}.inbox` | Server -> Client | `ocr.draft_staged`, `edo.envelope_received`, `bank.statement_synced` | Живое обновление счётчиков входящей первички, требований ФНС и выписок без поллинга |
| `org.{orgId}.ai.{turnId}` | Bi-directional | `ai.proposal_ready`, `ai.saga_step_progress`, `ai.cancel_turn` | Потоковый прогресс `AssistantTurn`, карточка `StructuredDiffPreview` и кооперативная отмена |
| `partner.{firmId}.radar` | Server -> Client | `radar.cell_updated`, `radar.demand_urgent_6d` | Живая подсветка 500 клиентских баз на пульте мультибухгалтерии |

---

## 6. Транспортные границы Unified Rust Core: прямые вызовы крейтов, `aifina-parser-sandbox` и мост `crates/aifina-client-bridge` (FRB v2 Native ONLY)

> **Архитектурный статус (AiFina 2.0, [`00-ARCHITECTURE-OVERRIDE.md §3, §5`](../../00-ARCHITECTURE-OVERRIDE.md)):**
> Поскольку 100% бизнес-логики и сервер `crates/aifina-api` / `crates/aifina-server` работают нативно в Rust, устаревшие прослойки `RustComputePort`, ручной C11 FFI `crates/aifina-ffi/src/lib.rs`, Dart-пакет `packages/aifina_rust_bridge` и HTTP бизнес-роуты в `crates/aifina-sidecar` **удалены** (историческая заглушка [`examples/rust/aifina_rs_ffi.h`](../../examples/rust/aifina_rs_ffi.h) сохранена только с уведомлением о депрекации; модули `storage_safety_gate.rs` и `pkcs11_bridge.rs` перенесены в `crates/aifina-store-sqlite` и `crates/aifina-crypto-gost`).

### 6.1 Распределение адаптеров внутри `crates/aifina-rs` (`Reuse First`, порог `<= 250 LOC`)

| Поверхность / Порт (`crates/aifina-ports`) | Целевой Rust-крейт | Утверждённый движок / библиотека (`v2/01 §4.1`) | Изоляция и лимиты |
|---|---|---|---|
| `DocumentRenderPort` (PDF/A-2u/3u) | `crates/aifina-render` | **`Typst 0.15.1`** (`typst-pdf`/`krilla`) + ~100 LOC XMP-патчер `lopdf` + гейт `veraPDF` | Прямой вызов внутри Rust (`SLA < 30 ms p99`, 0 `WeasyPrint`) |
| `DocumentRenderPort` (XLSX) | `crates/aifina-render` | **`rust_xlsxwriter >= 0.105.0`** (`constant_memory`, `rust_decimal`, `zmij`) | Барьер `10^15-1`, экранирование формул `=+-@`, `TMPDIR` на диск (удаляет `xlsx_zip64_stream.rs`) |
| `XsdValidator` + `TabularParserPort` | `crates/aifina-xml-xsd` | Обёртка `<= 200 LOC` над **`libxml2`** (`NONET`, 0 `NOENT`/`DTDLOAD`/`<!DOCTYPE>`, `encoding_rs`) + shadow CI `uppsala >= 0.12.1` + **`calamine >= 0.39.0`** | Строго внутри **`crates/aifina-parser-sandbox`** (`bwrap` Linux / `sandbox-exec` macOS / `JobObject` Windows), анти-Zip-bomb `<= 50x` |
| `CryptoProvider` (`GostSignerPort`) | `crates/aifina-crypto-gost` | КриптоПро `libcades`/DSS + **`cryptoki >= 0.12.1`** + RustCrypto (`cms`, `x509-cert >= 0.3`, `der >= 0.8`, `streebog >= 0.11`) + OpenSSL 3.5 `gost-provider` в CI | Удаляет самописные `gost_verify.rs`, `cades_enhancer.rs`, `gost3410`; `mchd_003` сжат до `<= 250 LOC` в `packs/ru` |
| `StorageSafetyGate` | `crates/aifina-store-sqlite` | `storage_safety_gate.rs` + `rusqlite` + upstream амальгамация **`sqlite3mc 2.7.1`** поверх SQLite `>= 3.54` (резерв `sqlcipher-src v421`) | Блок `SMB/NFS/WebDAV/OneDrive/iCloud/Яндекс.Диск` + `.aifina.lock` + 3 барьера PRAGMA |
| Страновые алгоритмы и хуки 2A | `crates/aifina-wasm-host` | **`Wasmtime >= 49.0.3 / 51.x`** (WASI 0.2 sync, `contracts/wit/aifina-{tax,docs}.wit`) | AOT `.cwasm`, `PoolingAllocationConfig`, `Fuel <= 10M`, `RAM <= 16 MiB` (`64 MiB` batch), `Epoch <= 15 ms`, 0 WASI Preview 0/1 |
| Аналитика и 3-Gate сверка 1С | `crates/aifina-analytics` + `crates/aifina-migration` | PostgreSQL 19 `ROLLUP/CUBE` + `FORCE RLS` + `mig_3gate_recon.rs` | **`0 DuckDB` на M1** (удаляет раскол `arrow 54/60`) |

### 6.2 Транспорт между Rust Core и двумя ультра-тонкими UI-рендерерами (`0%` бизнес-логики в UI)

1. **`apps/aifina-client` (Thin Flutter Native Desktop & Mobile ONLY):**
   - **Offline-режим:** вызывает **`crates/aifina-client-bridge`** через **`flutter_rust_bridge >= 2.13.0` (Native C-ABI ONLY)**: `RustOpaque<GridSession>` для `AxDataGrid` (окно 50–100 строк без копирования 100k+ записей), `ZeroCopyBuffer<Vec<u8>>` для PDF/XLSX/вложений, денежный wire `{"currency":"RUB","minor":"1250050"}`.
   - **Cloud/On-Prem режим:** типизированный HTTPS + WS клиент к `crates/aifina-api` (`/api/v1/*`, `/ws/v1/intents`).
   - **Жёсткий запрет:** `0%` Flutter Web (`dart2wasm`/`skwasm`/`main_web.dart`), `0%` FRB-WASM, `0%` прямого `sqlite3`/`drift`/`postgres`.
2. **`apps/aifina-web` (Thin React 19 / TypeScript SPA, Cloud & On-Prem Browser):**
   - Общается с `crates/aifina-api` строго по **HTTPS + WS** через автогенерированный из `contracts/openapi/aifina-v1.openapi.json` (`utoipa 6`) типизированный TS-клиент (`tsc --strict`, `0 any`, `0 number` для денег — строго `MoneyDto { minor: string; currency: string }`).
   - Отрисовывает те же самые JSON-схемы Управляемых форм 2.0 из `aifina-studio`, поддерживает `<iframe sandbox>` (SEP-1865) для сторонних плагинов, `Module Federation 2.0` только для 1st-party `configs/*` и поставляет Web Component `<aifina-deal-invoices>` для `FlexCRM`.
