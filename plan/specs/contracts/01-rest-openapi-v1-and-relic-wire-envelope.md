# S03.01 — Спецификация REST OpenAPI 3.1 (`Relic ^2.0.1`), Конверта RFC 9457, Идемпотентности, WebSocket и Порта `RustComputePort`

> **Родительский хаб:** [`S03 — Межсистемные контракты, REST/Wire, MCP, .atcp v2 и FinBridge`](../S03-contracts-rest-wire-mcp-atcp-and-finbridge.md)
> **Источники истины:** [`DECISIONS.md`](../../DECISIONS.md), [`Кластер 01 (ADR-001..008)`](../../decisions/01-platform-stack-rust-and-3-contours.md), [`Кластер 02 (ADR-009..016)`](../../decisions/02-tenancy-access-licensing-and-whitelabel.md), [`Кластер 05 (ADR-033..040)`](../../decisions/05-edo-ukep-archive-and-bank-treasury.md), [`Кластер 09 (ADR-058..065)`](../../decisions/09-studio-sdk-agentools-and-ai.md).

---

## 1. Архитектура HTTP/WS-хоста `apps/aifina-server` (`Relic ^2.0.1`)

Серверная точка входа `apps/aifina-server` собирается командой `dart build cli --target bin/aifina_server.dart -o build/server` (`Dart ^3.13.0` AOT + Native Assets) поверх модульного HTTP/WS-хоста **`Relic ^2.0.1`** (`relic_core` + `relic_io`, опциональный `relic_native` при `AIFINA_HTTP_ADAPTER=native`). Монолитные фреймворки с собственной кодогенерацией (`Serverpod`, `build_runner`) физически исключены по правилу `D78` и `ADR-001`.

### 1.1 Детерминированный конвейер Middleware (`RelicPipeline`)

Каждый входящий HTTP-запрос (и транспорт `POST /mcp/v1`) проходит строго упорядоченный конвейер из **9 барьеров** до диспетчеризации в `CommandBusImpl` или `SemanticQuery`:

```mermaid
flowchart LR
    Req["HTTP/1.1, HTTP/2, WS или MCP"] --> M1["1. OtelTrace + 2. DeadlineAndSize (<= 4 MiB, <= 25s)"]
    M1 --> M3["3. AuthnContext (OAuth 2.1 / X-Flex-Sibling-Token)"]
    M3 --> M4["4. PersonaContext (|active_persona| = 1)"]
    M4 --> M5["5. PdpAndRlsPrologue (axioma_authz PDP + 8-GUC SET LOCAL)"]
    M5 --> M6["6. IdempotencyReplayProbe (read-only повтор completed квитанции!)"]
    M6 --> M7["7. KillSwitchAndLicenseGate (RegHub < 5 ms + 5-фазный .axlic / Tariffler)"]
    M7 --> M8["8. IdempotencyClaim (TX1 lease_token + fingerprint JCS)"]
    M8 --> M9["9. Handler (CommandBusImpl / SemanticQuery / McpDartTransport)"]
```

> **Почему `IdempotencyReplayProbe` (шаг 6) стоит строго ДО `KillSwitchAndLicenseGate` (шаг 7):** если мутирующая операция успешно зафиксировалась в БД за секунду до перехода лицензии в `EXPIRED_READ_EXPORT_ONLY` или парковки плагина по `Kill-Switch`, сетевой ретрай клиента с тем же `Idempotency-Key` и совпадающим `fingerprint` обязан вернуть уже сохранённую квитанцию (`200/201`, `idempotencyReplayed: true`), а не ложный отказ `402`/`503`. Новые же команды (`miss` на шаге 6) блокируются на шаге 7 до захвата `TX1` на шаге 8.

1. **Запрет контекста в теле/query (`Boundary-Free Payload Law`):** ни один клиентский маршрут `/api/v1/*` (кроме маршрута выбора активной организации `/api/v1/org/switch` и мультиклиентского радара бухфирмы `/api/v1/partner/*`) не принимает `org_id` или `tenant_id` из JSON-тела. Активный `OrgId` (`26`-символьный Crockford Base32 `ULID`) извлекается исключительно из верифицированного сессионного токена либо заголовка `X-Axioma-Org-Id`, сверенного с матрицей членства `Pdp`.
2. **1-RTT пролог PostgreSQL 19 `FORCE RLS` (`ADR-010`) и freeze-буфер вебхуков (`<= 4 с`):** перед выполнением SQL внутри транзакции `axioma_data` адаптер соединения выполняет пролог `SET LOCAL statement_timeout = '15000ms'` и 8 локальных параметров: `SELECT set_config('axioma.tenant_id', $1, true), set_config('axioma.org_id', $2, true), set_config('axioma.actor_id', $3, true), set_config('axioma.active_persona', $4, true), set_config('axioma.visible_direction_ids', $5, true), set_config('axioma.read_sensitive', $6, true), set_config('axioma.sandbox', $7, true), set_config('axioma.placement_epoch', $8, true);`. На время короткого окна переноса тенанта между шардами (`placement_epoch` cutover `<= 4 с`) входящие вебхуки (`/api/v1/webhooks/bank/*`, `/api/v1/seams/*`) буферизуются в edge-спуле либо получают `503 Service Unavailable` с `Retry-After: 5` без потери событий. Криптографические challenge подписания (`prepare-sign` / `GostSignerPort`) используют раздельный TTL: **`60 с`** для локального токена WebAuthn / Рутокен УКЭП и **`24 ч`** для асинхронного мобильного пуша МП «Госключ».
3. **Протокол Graceful Shutdown:** сигнал `SIGTERM` переводит `/readyz` в `503 Service Unavailable`, вызывает `relicServer.close(grace: Duration(seconds: 20))`, дренирует активные транзакции `WorkPersistence` (`10 с`), сбрасывает OTLP-буферы и закрывает пул БД (в SQLite-режиме On-Prem исполняет `PRAGMA wal_checkpoint(TRUNCATE)`).

---

## 2. Полный бесколлизионный реестр маршрутов OpenAPI 3.1.0

Все маршруты используют единый префикс `/api/v1` (за исключением проб готовности `/healthz`, `/readyz`, живого канала `/ws/v1/intents` и транспорта `/mcp/v1`). Каждая мутирующая операция (`POST`, `PUT`, `PATCH`, `DELETE`, кроме read-only `POST .../query` и `POST /mcp/v1` `tools/list`) **требует** заголовок `Idempotency-Key` и диспетчеризуется в соответствующий `CommandSpec<P, R>`.

### 2.1 Системные пробы и транспортные корни

| Метод | Канонический путь | Auth / Scope | Идемпотентность | Назначение и целевой компонент |
|---|---|---|---|---|
| `GET` | `/healthz` | Public (Liveness) | Нет | Проверка живости процесса Dart VM/AOT (`200 OK`) |
| `GET` | `/readyz` | Public (Readiness) | Нет | Готовность `KernelReadiness`, БД, `.atcp` и `RustComputePort` (`200` / `503`) |
| `GET` | `/api/v1/openapi.json` | `authenticated` | Нет | Каноническая спецификация OpenAPI `3.1.0` с JCS `schemaHash` |
| `POST` | `/mcp/v1` | OAuth 2.1 / Sibling JWS | Внутри `McpToolInvocation` | Stateless Streamable HTTP MCP `2026-07-28` (`server/discover`, `tools/*`, `resources/*`) |
| `GET` | `/mcp/v1` | Любой | Нет | Жёсткий отказ `405 Method Not Allowed` (запрет SSE-сессий по `ADR-063`) |
| `DELETE` | `/mcp/v1` | Любой | Нет | Жёсткий отказ `405 Method Not Allowed` (отсутствие `Mcp-Session-Id`) |
| `GET` | `/ws/v1/intents` | Upgrade + Ticket (`30s`) | По `event_id` (`ULID`) | Мультиплексированный WebSocket живых интентов и статусов задач |

### 2.2 Группа 1: Организации, контрагенты и идентификаторы (`/api/v1/org/*`)

| Метод | Канонический путь | Ability (`axioma_authz`) | CommandSpec / Query | Описание контракта |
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

| Метод | Канонический путь | Ability (`axioma_authz`) | CommandSpec / Query | Описание контракта |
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

| Метод | Канонический путь | Ability (`axioma_authz`) | CommandSpec / Query | Описание контракта |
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

| Метод | Канонический путь | Ability (`axioma_authz`) | CommandSpec / Query | Описание контракта |
|---|---|---|---|---|
| `GET` | `/api/v1/docs/primary` | `doc.primary.read` | `PrimaryDocsListQuery` | Реестр первички `doc_primary_header` (`INVOICE`, `UPD`, `UKD`, `ETRN`, `KS2_KS3`, `CASH_*`) |
| `POST` | `/api/v1/docs/primary` | `doc.primary.draft` | `CreatePrimaryDocDraftCommand` | Создание черновика первичного документа (`qty_scaled_11`, `price_scaled_11`, `int64` копейки) |
| `GET` | `/api/v1/docs/primary/{docId}` | `doc.primary.read` | `PrimaryDocDetailQuery` | Полная карточка документа, строки `N(26.11)`, связи авансовых СФ (строка `5б`), КИЗ/РНПТ |
| `PUT` | `/api/v1/docs/primary/{docId}` | `doc.primary.draft` | `UpdatePrimaryDocDraftCommand` | Обновление черновика с оптимистической блокировкой по `expected_revision` |
| `POST` | `/api/v1/docs/primary/{docId}/post` | `doc.primary.post` | `PostPrimaryDocCommand` | Проведение по паттерну Recorder (3 даты ФСБУ 27/2021: `document_date`, `economic_date`, `posted_at`) |
| `POST` | `/api/v1/docs/primary/{docId}/render-pdf` | `doc.primary.read` | `RenderPrimaryDocPdfCommand` | Генерация `PDF/A-2u` или гибридного `PDF/A-3u` (с вложенным XML УПД `5.03`) через `RustComputePort` |
| `POST` | `/api/v1/docs/ocr/intake` | `doc.primary.draft` | `StageOcrDocumentCommand` | Приём `blob_ref` из `Vaulter` на разбор в `KnowKit`/`AgentHub` с проверкой `BEC` и `deal_fingerprint` |
| `GET` | `/api/v1/docs/archive/{docId}/manifest` | `doc.archive.export_93nk` | `ArchiveManifestQuery` | Неизменяемый манифест хранения 402-ФЗ `doc_archive_manifest` (`retention_until` 5–75 лет) |

### 2.6 Группа 5: ЮЗЭДО, ГОСТ УКЭП и МЧД 003 (`/api/v1/edo/*`)

| Метод | Канонический путь | Ability (`axioma_authz`) | CommandSpec / Query | Описание контракта |
|---|---|---|---|---|
| `GET` | `/api/v1/edo/envelopes` | `edo.envelope.read` | `EdoEnvelopesListQuery` | Входящие и исходящие пакеты Диадок / СБИС / ГИС ЭПД (`doc_edo_envelope`) |
| `POST` | `/api/v1/edo/sync/trigger` | `edo.envelope.stage_reply` | `TriggerEdoBoxSyncCommand` | Принудительный опрос курсора `GetNewEvents V8` / 4-кортежа `СБИС.СписокИзменений` |
| `POST` | `/api/v1/edo/envelopes/{envId}/prepare-sign` | `edo.envelope.stage_reply` | `PrepareEdoDigestToSignCommand` | Формирование канонического буфера `windows-1251` и Стрибог-256 хеша под клиентский `CAdES-BES` |
| `POST` | `/api/v1/edo/envelopes/{envId}/submit-signature` | `edo.document.sign_ukep` (`ai_forbidden`) | `SubmitDetachedCadesBesCommand` | Приём клиентского `CAdES-BES`, серверное дообогащение до `CAdES-X Long Type 1` и отправка ОЭД |
| `POST` | `/api/v1/edo/envelopes/{envId}/universal-message` | `edo.envelope.stage_reply` | `SendEdoUniversalMessageCommand` | Отправка УС `1999` / `2007` (карантин МЧД) / `2999` (уточнение) / `3999` (отказ) |
| `POST` | `/api/v1/edo/mchd/validate` | `edo.mchd.manage` | `ValidateMchd003Command` | Онлайн 7-шаговая проверка `EMCHD_1` в ЦПРР ФНС по 3-кортежу (`TTL = 0` для `ACTIVE`) |
| `GET` | `/api/v1/edo/mchd` | `edo.envelope.read` | `MchdRegistryListQuery` | Реестр зарегистрированных МЧД `003` / ФНС `5.03` / СФР `2.0` с контролем лимитов сделок |

### 2.7 Группа 6: Открытый банкинг, Выписки и Эквайринг `57.03` (`/api/v1/bank/*`, `/api/v1/webhooks/bank/*`)

| Метод | Канонический путь | Ability (`axioma_authz`) | CommandSpec / Query | Описание контракта |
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

| Метод | Канонический путь | Ability (`axioma_authz`) | CommandSpec / Query | Описание контракта |
|---|---|---|---|---|
| `GET` | `/api/v1/treasury/calendar` | `treasury.calendar.read` | `PaymentCalendarMatrixQuery` | Матрица `Дни × Юрлица × Счета` (очерёдность ст. 855 ГК РФ, обособление `55.ИГК`) |
| `POST` | `/api/v1/treasury/requests` | `treasury.payment_request.create` | `CreatePaymentRequestCommand` | Создание заявки на расходование ДС (`SOLO_FASTTRACK` или `CONTROLLED_MATRIX` с проверкой БДДС) |
| `POST` | `/api/v1/treasury/requests/{reqId}/approve` | `treasury.payment_request.approve` | `ApprovePaymentRequestCommand` | Согласование заявки казначеем/CFO с проверкой `SoD` и автоэскалацией 24ч |
| `GET` | `/api/v1/treasury/bdds-limits` | `treasury.calendar.read` | `BddsLimitsQuery` | Исполнение лимитов ЦФО (`consumed_minor + reserved_minor` vs лимит статьи) |
| `PUT` | `/api/v1/treasury/bdds-limits` | `treasury.bdds_limit.manage` | `UpsertBddsLimitsCommand` | Установка бюджетов БДДС и режима контроля (`SIGNAL` / `BLOCKING_ESCALATE`) |
| `GET` | `/api/v1/treasury/forecast` | `treasury.calendar.read` | `CashGapForecastQuery` | 6-слойный квантильный прогноз `P10 / P50 / P90` на `30 / 90` дней со свободным остатком `B_0^free` |

### 2.9 Группа 8: Налоги РФ 2026+, БФО ФСБУ 4/2023, `.atcp` и ЕНС (`/api/v1/tax/*`)

| Метод | Канонический путь | Ability (`axioma_authz`) | CommandSpec / Query | Описание контракта |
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

| Метод | Канонический путь | Ability (`axioma_authz`) | CommandSpec / Query | Описание контракта |
|---|---|---|---|---|
| `GET` | `/api/v1/assets` | `assets.card.read` | `FixedAssetsListQuery` | Реестр ОС (`01`), НМА (`04`), капвложений (`08`) и малоценных объектов `012` |
| `POST` | `/api/v1/assets` | `assets.lifecycle.post` | `CommissionFixedAssetCommand` | Ввод ОС/НМА в эксплуатацию (`no_partial_split = true` для НДС `19.01/19.02`) |
| `POST` | `/api/v1/assets/{assetId}/revise` | `assets.lifecycle.post` | `SupersedeAssetRevisionCommand` | Темпоральный пересмотр СПИ, ликвидационной стоимости, модернизация и IAS 36 (`TemporalRepository.supersede`) |
| `GET` | `/api/v1/leases` | `assets.card.read` | `LeaseContractsListQuery` | Реестр договоров аренды и лизинга ФСБУ 25/2018 (`01.03`, `76.07.1/.5/.9`) |
| `POST` | `/api/v1/leases` | `assets.lifecycle.post` | `RecognizeLeaseFsbu25Command` | Первоначальное признание ППА и дисконтирование ОА на `Decimal(scale=28)` без `float` |
| `POST` | `/api/v1/leases/{leaseId}/modify` | `assets.lifecycle.post` | `ModifyOrTerminateLeaseCommand` | Проспективная модификация графика/ставки (п. 21 ФСБУ 25) или досрочное закрытие (п. 23) |

### 2.10 Группа 9: Аналитика СКД 2.0, Кокпит Владельца и Экспорт (`/api/v1/reports/*`)

| Метод | Канонический путь | Ability (`axioma_authz`) | CommandSpec / Query | Описание контракта |
|---|---|---|---|---|
| `GET` | `/api/v1/reports/owner-cockpit` | `report.mgmt.read` | `OwnerCockpitSignalsQuery` | 5 ключевых сигналов собственника за `<= 10 с` (свободные деньги `B_0^free`, копилка налогов, P&L, AR/AP, риски) |
| `POST` | `/api/v1/reports/semantic/describe` | `report.mgmt.read` | `SemanticDescribeQuery` | Метаданные доступных мер, измерений и обязательств `ReportingObligations` |
| `POST` | `/api/v1/reports/semantic/query` | `report.statutory.read` | `ExecuteSemanticQuery` | Выполнение `SemanticQuery` (`rpt_rollup` + Lambda Tail Merge / `aifina-olap`, `p95 <= 150 мс`) |
| `GET` | `/api/v1/reports/drilldown/{traceId}` | `report.statutory.read` | `ReportDrilldownQuery` | Сквозная расшифровка любого показателя до проводки `fin_journal_entry` и скана в `Vaulter` |
| `POST` | `/api/v1/reports/export/xlsx` | `report.export.download` | `StreamReportXlsxCommand` | Потоковая генерация `ZIP64 OOXML .xlsx` батчами через `AifinaRsXlsxWriter` (`O(1)` сквозной `RSS <= 32 MiB`, живые `SUBTOTAL(9, ...)`) |
| `POST` | `/api/v1/reports/what-if/simulate` | `ai.copilot.query` | `SimulateWhatIfScenarioQuery` | Эфемерное CoW-моделирование `ScenarioSandboxEngine` (`0` записей в БД, матрица налоговых режимов) |

### 2.11 Группа 10: Конструктор `AiFina Studio` и `AxiomaIR v2.0` (`/api/v1/studio/*`)

| Метод | Канонический путь | Ability (`axioma_authz`) | CommandSpec / Query | Описание контракта |
|---|---|---|---|---|
| `GET` | `/api/v1/studio/packages` | `studio.package.read` | `StudioPackagesListQuery` | Список кастомизаций тенанта (`zero_ddl_cst` и `plugin_physical`), ревизии и статус индексов |
| `GET` | `/api/v1/studio/packages/{pkgKey}/ir` | `studio.package.read` | `ExportAxiomaIrBundleQuery` | Выгрузка канонического `AxiomaIrBundle` v2.0 + `ir_keys.json` (`Rfc8785Jcs`) |
| `POST` | `/api/v1/studio/packages/{pkgKey}/sandbox-apply` | `studio.package.edit_sandbox` | `ApplyStudioSandboxPatchCommand` | Монтирование патча `AxiomaIR` в песочницу `OverlaySandbox` (`is_sandbox = 1`) через 4 гейта |
| `POST` | `/api/v1/studio/packages/{pkgKey}/publish` | `studio.package.publish_prod` | `PublishStudioRevisionCommand` | Атомарное переключение `active_version` за `< 10 мс` и постановка задач `CREATE INDEX CONCURRENTLY` |
| `POST` | `/api/v1/studio/packages/{pkgKey}/rollback` | `studio.package.publish_prod` | `RollbackStudioRevisionCommand` | Мгновенный forward-откат на предыдущую ревизию без потери накопленных колонок |
| `POST` | `/api/v1/studio/packages/{pkgKey}/promote` | `studio.package.publish_prod` | `StartPromoteToModuleCommand` | Запуск 3-фазного онлайн-перехода `cst_* -> plg_*` (`Dual-Write -> Backfill -> Cutover`, `ADR-061`) |

### 2.12 Группа 11: Промышленная миграция из 1С и `ModeMigration` (`/api/v1/migration/*`)

| Метод | Канонический путь | Ability (`axioma_authz`) | CommandSpec / Query | Описание контракта |
|---|---|---|---|---|
| `POST` | `/api/v1/migration/1c/intake` | `org.migration.execute` | `Intake1cArchiveCommand` | Приём архива `.afmig` / `EnterpriseData` из `AiFina_Extractor.epf` на разбор в `aifina-xml-xsd` |
| `GET` | `/api/v1/migration/1c/runs/{runId}/coa-map` | `ledger.coa.read` | `MigrationCoaMappingQuery` | Предложения `AiCoaMapper` по маппингу кастомных субсчетов и субконто 1С |
| `POST` | `/api/v1/migration/1c/runs/{runId}/post-opening` | `org.migration.execute` | `PostOpeningBalances000Command` | Ввод начальных остатков через двойной счёт `000` (`suspense_balancing === 0`, `ADR-056`) |
| `POST` | `/api/v1/migration/1c/runs/{runId}/verify-3gate` | `org.migration.execute` | `VerifyMigration3GateCommand` | Векторизованная 3-Gate сверка `INV-MIG-3` в `aifina-olap` и режим `Parallel Run` |
| `POST` | `/api/v1/migration/mode/export-snapshot` | `org.migration.execute` | `ExportModeMigrationCommand` | Детерминированная выгрузка `MigrationSnapshot` (`SQLite WAL <-> PostgreSQL 19`, `ADR-009`) |

### 2.13 Группа 12: Мультибухгалтерия и Консоль Партнёра B2B2C (`/api/v1/partner/*`)

| Метод | Канонический путь | Ability (`axioma_authz`) | CommandSpec / Query | Описание контракта |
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

### 3.1 Правила сериализации чисел и денег (`ADR-003`, `Premortem К2`)

На всех HTTP JSON, WebSocket и MCP швах действует жёсткий стандарт **RFC 8785 JCS** (`Rfc8785Jcs`) и **I-JSON (RFC 7493)**:
1. Числа с плавающей точкой (`double` / `float` / экспоненциальная запись `1e5`) в денежных суммах, ставках, количествах и курсах **физически запрещены** (`AxiomaNoDoubleMoney`).
2. Любое целое число в JSON-полях `int` разрешено только внутри точного диапазона IEEE-754 `[-9007199254740991, +9007199254740991]` (`±(2^53 - 1)`). Попытка сериализовать `int` за этим барьером выбрасывает `JcsUnsafeIntegerException`.
3. **Каноническое представление денег на проводе:** все знаковые `int64` копейки (`[-9223372036854775808, +9223372036854775807]`), масштабированные количества `qty_scaled_11` (`10^11`), курсы `rate_nano` (`10^9`) и внешние `BIGINT` идентификаторы сериализуются **исключительно строками десятичных цифр без ведущих нулей** (`"amountMinor": "15400000"`, `"currency": "RUB"`), а на шве с `Billium` — в совместимом объекте `MoneyWire` (`{"amount": "154000.00", "currency": "RUB"}`).

### 3.2 Успешный конверт ответа (`application/json; charset=utf-8`)

```json
{
  "data": {
    "entryId": "01JEF8V9K2M4N6P8Q0R2S4T6V8",
    "bookCode": "RSBU",
    "totalDebitMinor": "12200000",
    "currency": "RUB",
    "postedAt": "2026-04-15T09:12:04.118Z"
  },
  "meta": {
    "requestId": "01JEF8V9J0A1B2C3D4E5F6G7H8",
    "cmdReceiptId": "01JEF8V9K3Z9Y8X7W6V5U4T3S2",
    "idempotencyReplayed": false,
    "policyEpoch": 42,
    "nextCursor": null
  }
}
```

### 3.3 Конверт ошибок **RFC 9457 Problem Details** (`application/problem+json`)

Все ошибки возвращаются строго со структурой RFC 9457, согласованной с иерархией `Failure` (`axioma_contracts`) и `Problem` (`billium_contracts`):

```json
{
  "type": "urn:aifina:problem:ledger.period_closed",
  "title": "Accounting period is closed for mutations",
  "status": 409,
  "detail": "Period 2026-Q1 is in HARD_CLOSED state; post adjustment in 2026-Q2 per PBU 22/2010.",
  "instance": "/api/v1/docs/primary/01JEF8R1A2B3C4D5E6F7G8H9J0/post",
  "code": "aifina.ledger.period_closed",
  "category": "period_closed",
  "retryable": false,
  "sameKey": false,
  "correlationId": "01JEF8V9J0A1B2C3D4E5F6G7H8",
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

| Код ошибки (`code`) | HTTP | Класс `Failure` в `erp-sdk` | `retryable` | Условие возникновения |
|---|---|---|---|---|
| `aifina.validation.invalid_payload` | `400` | `ValidationFailure` | `false` | Нарушение JSON Schema 2020-12, одиночный UTF-16 суррогат или `float` в денежном поле |
| `aifina.validation.unsafe_integer` | `422` | `ValidationFailure` | `false` | Числовой JSON литерал вне диапазона I-JSON `±(2^53-1)` вместо строки |
| `aifina.validation.money_scale_invalid` | `422` | `ValidationFailure` | `false` | Нарушение шкалы валюты ISO 4217 или невязка `net + vat != gross` |
| `aifina.validation.boundary_arg_forbidden` | `400` | `ValidationFailure` | `false` | Попытка передать `org_id` / `tenant_id` / `actor_id` в клиентском payload |
| `aifina.auth.unauthenticated` | `401` | `PermissionFailure` | `false` | Отсутствует, истёк или криптографически невалиден Bearer / `X-Flex-Sibling-Token` |
| `aifina.auth.permission_denied` | `403` | `PermissionFailure` | `false` | Отказ `axioma_authz` PDP (`Effect.deny`, ссылка `decisionRef` в ответе) |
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
| `aifina.tax.ks_critical_refusal` | `422` | `ValidationFailure` | `false` | Сработало блокирующее контрольное соотношение `KsRuleAst` (`critical_refusal`) или XSD |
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

Идемпотентность всех HTTP-мутаций и MCP-вызовов опирается на таблицу `cmd_receipt` (`CommandSchemaModule` в `packages/axioma_data`: уникальный индекс `cmd_receipt_identity (org_id, command_key, idempotency_key)`) и расширение OpenAPI `x-aifina-idempotency: unary | streaming_artifact | saga_step | wire_event`.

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
2. Все сообщения фреймируются в UTF-8 JSON с монотонным `seq` и `eventId` (`ULID`), позволяя клиенту при переподключении дозапросить пропущенные события (`{"op": "resume", "lastEventId": "01JEF..."}`) из кольцевого буфера `RingBuffer` (`axioma_data`).

| Топик (`channel`) | Направление | События (`intentType`) | Назначение в UX (`AXF v1`) |
|---|---|---|---|
| `org.{orgId}.session` | Server -> Client | `persona.epoch_bumped`, `license.state_changed`, `killswitch.engaged` | Мгновенный сброс прав PDP (`< 1 с` отзыв сотрудника бухфирмы) и баннер `Grace/Read-Only` |
| `org.{orgId}.doc.{docId}` | Bi-directional | `doc.presence_cursor`, `doc.revision_committed`, `doc.pdf_ready` | Защита от тихого затирания черновика другим бухгалтером и готовность `Typst` PDF |
| `org.{orgId}.inbox` | Server -> Client | `ocr.draft_staged`, `edo.envelope_received`, `bank.statement_synced` | Живое обновление счётчиков входящей первички, требований ФНС и выписок без поллинга |
| `org.{orgId}.ai.{turnId}` | Bi-directional | `ai.proposal_ready`, `ai.saga_step_progress`, `ai.cancel_turn` | Потоковый прогресс `AssistantTurn`, карточка `StructuredDiffPreview` и кооперативная отмена |
| `partner.{firmId}.radar` | Server -> Client | `radar.cell_updated`, `radar.demand_urgent_6d` | Живая подсветка 500 клиентских баз на пульте мультибухгалтерии |

---

## 6. Единый контракт Dart <-> Rust `crates/aifina-rs` (`RustComputePort`)

В соответствии с `ADR-002` все 5 функциональных Rust-крейтов (`aifina-render`, `aifina-xml-xsd`, `aifina-crypto-gost`, `aifina-wasm-host`, `aifina-olap`; `Edition 2024`, `rustc 1.99.1`, `unwrap_used = "deny"`, `arrow = "54.2"` с `features = ["ipc", "ipc_compression"]`, `[profile.release] panic = "unwind"`) закрыты единым портом `RustComputePort` в `packages/aifina_ports` (`0%` бухгалтерской, налоговой или `KsRuleAst` логики в Rust!). Доменный код Dart не знает, в каком контуре он запущен:
- **Контуры `Standalone Desktop` и `Local Server On-Prem` (Linux, Windows, macOS):** адаптер `FfiRustComputeAdapter` вызывает `crates/aifina-ffi` (`libaifina_rs.{so,dll,dylib}`, `15` экспортируемых C11-символов) через Dart `@Native` FFI (`hook/build.dart`) внутри выделенного пула рабочих `Isolate` (`0` блокировок UI-потока и `event loop` Relic). Песочница `wasmtime` (`module_hooks.wasm` WASI 0.2 с квотами fuel `<= 10M` и памяти `<= 16 MiB`) и memory-safe парсеры (`#![forbid(unsafe_code)]`, `BoundedZipReader <= 50x`) работают идентично на всех 3 ОС; при этом `bwrap` (`bubblewrap` Linux namespaces) применяется строго на Linux (`Cloud SaaS` / Linux `On-Prem`, без ложного заявления `bwrap` на Windows/macOS). За счёт обязательного `[profile.release] panic = "unwind"` любая непредвиденная паника в транзитивных крейтах перехватывается `std::panic::catch_unwind` на границе `extern "C"` и возвращается кодом `AIFINA_RS_ERR_PANIC_CAUGHT (255)` без аварийного завершения хост-процесса.
- **Контур `Cloud SaaS`:** адаптер `SidecarRustComputeAdapter` обращается по локальному Unix domain socket `/run/aifina/sidecar.sock` (HTTP/2 over UDS с бинарными телами `application/vnd.apache.arrow.stream` / `application/cbor` / `application/json` и `CatchPanicLayer -> 255`) к сервису `crates/aifina-sidecar` (`Axum 0.8`), запускающему разбор недоверенных входов внутри ядерной песочницы `bwrap --die-with-parent --new-session --unshare-all --unshare-net --cap-drop ALL --tmpfs /tmp --tmpfs /run`.

### 6.1 Канонический Dart-интерфейс `RustComputePort` (9 методов)

```dart
abstract interface class RustComputePort {
  /// 1. Вёрстка госбланков РФ (УПД 5.03, УКД 5.02, Счёт QR ST00012, КУДиР, БФО PDF417)
  /// в PDF/A-2u или гибридный PDF/A-3u со вшитым XML через Typst 0.15.1 (< 30 мс p99).
  Future<Result<RenderedPdfArtifact>> renderTypstPdfA(TypstRenderRequest request);

  /// 2. Чанковая потоковая генерация ZIP64 OOXML .xlsx через сессионный дескриптор AifinaRsXlsxWriter
  /// (aifina_rs_xlsx_begin / push_batch / finish / abort, батчи <= 256 KiB / 1 000 строк NDJSON,
  /// сквозной пик Dart+Rust RSS <= 32 MiB на 350 000+ строках, живые формулы SUBTOTAL(9, ...)).
  Stream<Uint8List> streamXlsxZip64(XlsxStreamSpec spec, Stream<XlsxRowBatch> rows);

  /// 3. Чистая офлайн-валидация структуры и кодировки XML ФНС/СФР/ЭДО (windows-1251 / UTF-8,
  /// запрет XXE/DOCTYPE) по государственным XSD из .atcp v2. Контрольные соотношения KsRuleAst
  /// исполняются исключительно в Dart (StatutoryKsValidationService, ADR-002).
  Future<Result<XmlXsdValidationReport>> validateXmlXsd(XmlXsdValidationRequest request);

  /// 4. Потоковая распаковка и нормализация контейнеров 1С V8 (.afmig, EnterpriseData,
  /// 1CClientBankExchange 1.03 с байтовым автодетектом кодировки, .xlsx через calamine =0.26.1).
  Stream<Unpacked1cRecordBatch> unpack1cContainer(Unpack1cRequest request);

  /// 5. Серверное дообогащение клиентской откреплённой подписи ГОСТ 34.10-2012 CAdES-BES
  /// штампами RFC 3161 TSP и OCSP/CRL до CAdES-X Long Type 1 и перештамповка CAdES-A.
  Future<Result<EnhancedCadesContainer>> enhanceCadesXLong(CadesEnhanceRequest request);

  /// 6. Криптографическая и структурная проверка машиночитаемой доверенности МЧД 003 (EMCHD_1),
  /// цепочки передоверия и полномочий ЕСНСИ на момент T_sig из штампа TSP.
  Future<Result<MchdCryptoVerdict>> validateMchd003(MchdValidationRequest request);

  /// 7. Системный барьер до sqlite3_open_v2: блокировка сетевых и облачных папок
  /// (SMB/CIFS/NFS/WebDAV/CFAPI OneDrive/iCloud/Dropbox/Яндекс.Диск) и захват .aifina.lock.
  Future<Result<StorageSafetyVerdict>> checkStorageSafety(StorageSafetyCheckRequest request);

  /// 8. Детерминированное исполнение пользовательского хука module_hooks.wasm (WASI 0.2 wasmtime,
  /// fuel <= 10M инструкций, RAM <= 16 MiB, epoch <= 15 мс, 0 ФС и сети).
  Future<Result<WasmHookOutput>> runWasmHook(WasmHookInvocation invocation);

  /// 9. Векторизованный аналитический запрос и 3-Gate сверка миграции на Apache Arrow 54.2 / DuckDB
  /// поверх колоночных срезов (> 10M строк проводок, арифметика строго i64 / Decimal128).
  Future<Result<ArrowIpcBatchResult>> queryArrowOlap(ArrowOlapQueryRequest request);
}
```

### 6.2 Бинарный протокол FFI C-ABI (`15` C11-символов) и сопоставление с `Axum 0.8` Sidecar

В `crates/aifina-rs/crates/aifina-ffi` передача буферов между Dart `Isolate` и Rust организована через единый **32-байтовый на 64-bit (`LP64`/`LLP64`) дескриптор `AifinaRsBuffer`** без копирования входных `Uint8List` (`AifinaRsSlice` заимствует память read-only на время вызова), со строгим освобождением выходного буфера аллокатором Rust (`aifina_rs_free_buffer`) и потоковым хэндлом `AifinaRsXlsxWriter` (привязанным к Dart `NativeFinalizer` через `aifina_rs_xlsx_abort` для защиты от утечек при отмене стрима). Полный эталон заголовка из **15 экспортируемых C11-функций** зафиксирован в [`examples/rust/aifina_rs_ffi.h`](../../examples/rust/aifina_rs_ffi.h):

```c
// C-ABI заголовок crates/aifina-rs/crates/aifina-ffi/include/aifina_rs_ffi.h
typedef struct AifinaRsSlice {
  const uint8_t* ptr;
  size_t         len;
} AifinaRsSlice;

typedef struct AifinaRsBuffer {
  uint8_t* ptr;
  size_t   len;
  size_t   cap;
  int32_t  status_code; // 0 = OK, >0 = AifinaRsStatus (255 = AIFINA_RS_ERR_PANIC_CAUGHT при catch_unwind)
  uint32_t _reserved;   // Явное выравнивание: sizeof(AifinaRsBuffer) == 32 на 64-bit
} AifinaRsBuffer;

typedef struct AifinaRsXlsxWriter AifinaRsXlsxWriter;

int32_t aifina_rs_xlsx_begin(AifinaRsSlice workbook_spec_jcs, const char* nullable_output_utf8_path,
                             AifinaRsXlsxWriter** out_writer, AifinaRsBuffer* out_diagnostic_jcs);
int32_t aifina_rs_xlsx_push_batch(AifinaRsXlsxWriter* writer, AifinaRsSlice rows_ndjson_batch, AifinaRsBuffer* out_zip_chunk);
int32_t aifina_rs_xlsx_finish(AifinaRsXlsxWriter* writer, AifinaRsBuffer* out_final_zip_chunk, AifinaRsBuffer* out_stats_jcs);
void    aifina_rs_xlsx_abort(AifinaRsXlsxWriter* writer);

int32_t aifina_rs_validate_xml_xsd(AifinaRsSlice xml_bytes, AifinaRsSlice xsd_catalog_pack, AifinaRsBuffer* out_report_jcs);

int32_t aifina_rs_call_unary(
    uint16_t op_code, AifinaRsSlice req_jcs, AifinaRsSlice req_blob,
    AifinaRsBuffer* out_resp_jcs, AifinaRsBuffer* out_resp_blob);
void aifina_rs_free_buffer(AifinaRsBuffer buffer);
```

| № | Метод `RustComputePort` | `op_code` FFI (`AifinaRsOpCode`) | C11-символ(ы) `aifina-ffi` | Маршрут `aifina-sidecar` (`Axum 0.8`) | Крейт-владелец | Формат Wire / Потолок ресурсов |
|---|---|---|---|---|---|---|
| 1 | `renderTypstPdfA` | `0x0101` (`AIFINA_OP_RENDER_TYPST_PDFA`) | `aifina_rs_render_typst_pdfa` | `POST /v1/render/typst-pdfa` | `aifina-render` | JCS метаданные + `.atcp` RAM кэш -> `PDF/A-2u` или `PDF/A-3u` (`SLA < 30 ms p99`) |
| 2 | `streamXlsxZip64` (`+ parseCalamineSheet`) | `0x0102` (`0x0103`) | `aifina_rs_xlsx_{begin,push_batch,finish,abort}` (`+ parse_calamine_sheet`) | `POST /v1/render/xlsx-stream` (`/calamine-parse`) | `aifina-render` | Чанки NDJSON `<= 256 KiB` -> `ZIP64 .xlsx` (сквозной `RSS <= 32 MiB`, архиватор `<= 1.58 MiB`) |
| 3 | `validateXmlXsd` | `0x0201` (`AIFINA_OP_VALIDATE_XML_XSD`) | `aifina_rs_validate_xml_xsd` | `POST /v1/xml/validate-xml-xsd` | `aifina-xml-xsd` | Только XML/кодировка/XSD (`0` логики КС в Rust; `KsRuleAst` в Dart; `bwrap` для внешних файлов) |
| 4 | `unpack1cContainer` | `0x0202` (`AIFINA_OP_UNPACK_1C_CONTAINER`) | `aifina_rs_unpack_1c_container` | `POST /v1/xml/unpack-1c` | `aifina-xml-xsd` | Поток архива (`<= 128 MiB`, анти-Zip-bomb `<= 50x` в `bwrap`) -> NDJSON / Arrow батчи |
| 5 | `enhanceCadesXLong` | `0x0301` (`AIFINA_OP_ENHANCE_CADES_X_LONG`) | `aifina_rs_enhance_cades_x_long` | `POST /v1/crypto/cades-enhance` | `aifina-crypto-gost` | Detached CMS `CAdES-BES` + TSP/OCSP ответы -> `CAdES-X Long Type 1` / `CAdES-A` |
| 6 | `validateMchd003` | `0x0302` (`AIFINA_OP_VALIDATE_MCHD_003`) | `aifina_rs_validate_mchd_003` | `POST /v1/crypto/mchd-validate` | `aifina-crypto-gost` | `EMCHD_1.xml` + `.sig` + `T_sig` -> `MchdCryptoVerdict` (`zeroize`, `forbid(unsafe_code)`) |
| 7 | `checkStorageSafety` | `0x0303` (`AIFINA_OP_STORAGE_SAFETY_CHECK`) | `aifina_rs_check_storage_safety` | Локальный FFI (N/A в Cloud) | `aifina-ffi` | Путь к `.aifina` -> `statfs` / `CfGetSyncRootInfoByPath` / `flock` (до `sqlite3_open_v2`) |
| 8 | `runWasmHook` | `0x0401` (`AIFINA_OP_WASM_EVAL_HOOK`) | `aifina_rs_run_wasm_hook` | `POST /v1/wasm/run-hook` | `aifina-wasm-host` | Снимок `prefetch` JCS + `module_hooks.wasm` (`wasm32-wasip2`, `fuel <= 10M`, `RAM <= 16 MiB`, `<= 15 ms`) |
| 9 | `queryArrowOlap` | `0x0501` (`AIFINA_OP_QUERY_ARROW_OLAP`) | `aifina_rs_query_arrow_olap` | `POST /v1/olap/query-arrow` | `aifina-olap` | План `AxiomaQueryCompiler` -> `Arrow 54.2 IPC Stream` (`ipc_compression`, `Decimal128` / `Int64`, `0 f64`) |
