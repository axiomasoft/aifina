# ADR-PL-06: Встроенный ИИ-агент, Local/Cloud Dual-MCP, защита XPIA/152-ФЗ, `agenthub` OCR и биллинг `ControLLM`

> **Статус:** `ACCEPTED` (Синтез `DR-12 + DR-13`, критический арбитраж консилиума Gemini 4 Neon XHigh + GPT-6.3 Astra xH + Claude Opus 5.5)  
> **Закрывает развилки:** `DF-19`, `DF-20`, `DF-21`, `C-04`  
> **Связанные швы:** `DR-08 ↔ DR-12`, `DR-12 ↔ DR-13`, `DR-01 ↔ DR-13`  
> **Целевые вехи:** Слой 1 (`W1-M7`) · Слой 2 (`W2-06`)

---

## 1. Контекст и принятый вердикт

В живом `crates/aifina-api/src/mcp/mod.rs:300-405` из 128 объявленных бизнес-тулов реально обработаны лишь ~10 (остальные отдают `-32601`); в `crates/aifina-store-pg/src/licensing/credits.rs` зашит устаревший слот `addon:ai_autopilot` и подставляется текущий месяц при `SETTLE` (ломает стримы через 31 дек → 1 янв); в живом `pii_vault_pg` хранилище ПДн разделяет БД с прикладными таблицами (нарушение Приказа РКН № 140 при соседстве с чатами).

### Принятые решения
1. **Local App MCP (`crates/aifina-app-mcp`) и закрытие `C-04` (`DF-19`, `C-04`):**
   - Вместо 128 статических тулов (74–127K токенов, обвал точности) вводится компактный декларативный каталог из **16 канонических мета-тулов** (`app.*`, `ui.*`, `data.*`, `doc.*`, `copilot.*`; тул #16 переименован в нейтральный **`copilot.check_counterparty_risk`**, 0 страновых токенов в ядре; wire-маппинг через живой `wire_name` `__`, `rmcp =3.12.1` с feature `"request-state"`).
   - **Профилирование и лёгкий Слой 1 (арбитраж Astra xH + Opus 5.5):** декларативная схема каталога заморожена на 16 мета-тулов, но в `discovery` попадают только реально активные хендлеры профиля! В **Волне 1 (`W1-M7`)** в `discovery` активируется ровно **8 обработчиков** (`app.discover_capabilities`, `data.run_semantic_query`, `data.search_entities`, `ui.navigate`, `ui.open_report`, `ui.render_inline_table`, `doc.stage_draft`, `doc.propose_commit`), плюс внутренний UI-метод `ui.highlight_control` и app-only `app.commit_approved` (недоступный LLM без серверного `approval_token`!); остальные обработчики и `LegacyToolBridge` для `legacy_128` доподключаются в Волне 2.
   - **Критическая защита `app.commit_approved` (арбитраж Opus 5.5!):** аннотация `_meta.ui.visibility: ["app"]` — это лишь UI-подсказка, а НЕ контроль доступа! Вводится обязательный серверный одноразовый **`approval_token`**, выдаваемый **исключительно по физическому клику пользователя в UI с `HumanActorProof`**, привязанный к `(principal_id, JCS-hash черновика, nonce, exp)` и гасимый атомарно в `auth_jti_seen`. Без валидного `approval_token` любой вызов `app.commit_approved` возвращает **`403`** независимо от клиента! Все 9 команд `ai_forbidden = true` (платежи, УКЭП, ЭДО, ФНС) жёстко заблокированы в Rust — агент может только подсветить кнопку человеку.
   - **Типизированные `UiDirectiveV1` и анти-галлюцинация денег:** директивы идут в `CallToolResult._meta` (вырезаются до LLM) с OCC-проверкой (`expectedOrgId`, `expectedPersonaEpoch`, `expectedScreenEpoch`) + ACK/отмена на клиенте. Все денежные значения в `ui.render_metric_cards` и `MetricLedger` используют строго **`WireMoney { minor: string, currency }`** (0 `amountStr` и 0 JSON `"number"` в фильтрах!). Модель ссылается на числа строго через `{{metric_ref:...}}`; `ZeroRawNumberValidator` применяет **NFKC-нормализацию + удаление категории `Cf` (zero-width)** перед проверкой сырых цифр (закрывая обход fullwidth/арабскими цифрами и zero-width от Opus 5.5!).
   - **Dual-DB таблицы чата (`ai_chat_thread`, `ai_chat_message`, `ai_chat_tool_call`, `ai_chat_ui_directive`):** все PK — `PrefixedUlid` (`thr_`, `msg_`, `tcl_`, `uid_`); PG19 Paired **`FORCE RLS` строго на живых `axioma.*` GUC** (`axioma.tenant_id`, `axioma.org_id`, `axioma.actor_id`, `axioma.active_persona`); SQLite3MC `STRICT` + `sync_class`.

2. **Dual-MCP, XPIA и 152-ФЗ (`DF-20`):**
   - **Размещение:** Agent Loop всегда исполняется в доверенном контуре владельца БД (`aifina-api` в Cloud / локальный Rust-хост в Коробке). `aifina-cloud-mcp` — stateless read-only Rust-сервис с Zero-PII Outbound Gate на хосте, битемпоральным фильтром `(valid_from, valid_to)` и крипто-пиннингом `SHA-256(JCS(tools/list)) + Ed25519` (`SECURITY_QUARANTINE` при 1 байте расхождения). В Волне 1 запускается 1 базовый тул `knowledge.search` (поверх единой схемы 3 тулов `knowledge.*`, полный Tantivy+Qdrant RRF в W2).
   - **3 жёстких `PrivacyTier` в `ControLLM`:** `TIER_B_RF_LOCALIZED` (**дефолт W1**: Yandex AI Studio / Cloud.ru с договором поручения 152-ФЗ; GigaChat исключён без Enterprise DPA), `TIER_C_FOREIGN_ZDR_SCRUBBED` (W2 opt-in без ПДн/ИП), `TIER_A_AIRGAP` (W2 локальный Qwen3.5 `/run/aifina/llm.sock`). При исчерпании пула тира — `503`, комплаенс никогда не понижается!
   - **Физическое отделение `PII Vault` (Приказ РКН № 140) и защита плейсхолдеров (арбитраж Opus 5.5):**
     - Сервер: отдельный изолированный PG-кластер (свой порт, OS-пользователь, ключ, stanza `pgBackRest`) или RAM-only ephemeral Vault с TTL 15 мин; Desktop: отдельный зашифрованный файл SQLite3MC на отдельном секрете ОС-хранилища.
     - Плейсхолдеры строго в живом формате `aifina-authz::pii_scrubber` **`[[PERSON_01]]`**, карта ключуется **`(conversation_id, placeholder)`** (исключает утечку чужой сессии при галлюцинации `[[PERSON_07]]`!), неизвестный плейсхолдер → `[скрыто]`. В **Волне 1** используется **non-streaming unscrub** (буферизация ответа без потери 152-ФЗ, устраняет баги разрыва плейсхолдеров на чанках и падежей); стриминговый 24B unscrubber + морфология — в W2.
   - **Монотонный Taint и счёт 70 (арбитраж Opus 5.5):**
     - **Taint монотонен на весь разговор:** как только `UntrustedExternal` (документ/внешний текст) попал в контекст, любой последующий коммит требует HITL-дифф, построенный строго из `ServerResolved` данных БД (не из текста модели!).
     - **Политика данных ФОТ в Волне 1 (0 РФ-токенов в ядре!):** в `aifina-app-mcp` вводится ролевой запрет на нейтральную категорию данных **`payroll_compensation`** для не-`hr_payroll`/не-`chief_accountant` персон (вместо уязвимого к разностным запросам `k >= 3`), а отображение категории `payroll_compensation` на счёт `70` задаётся строго в `packs/ru`!

3. **Единый авторитетный бюджет ИИ, автомат `ControLLM` и `agenthub` OCR (`DF-21` — критический арбитраж Astra xH + Opus 5.5!):**
   - **Закрываем `P0-04` (два кошелька ИИ):** ровно **один авторитетный бюджет** на `(scope, billing_period)`. Выравниваем живой `credits.rs:76` (`addon:ai_autopilot` → поддержка канонических `addon:ai_subscription` / `addon:ai_metered`).
   - **Инварианты резервирования (не называть распределённым 2PC — это протокол резервирования с компенсациями!):** `billing_period`, тариф, валюта и `RoundingMode` **неизменяемы после `RESERVE`** (чинит баг `credits.rs:303` на границе 31 дек → 1 янв!); устаревший потребитель не может перезаписать `configured_limit_minor` (чинит `0004b_cp_licensing_credits.sql:59`).
   - **Единый автомат состояний (согласован с живым `Tariffler` `DispatchReservation.php:118` и расширением `CHECK` в обоих PG DDL `0004_cp_licensing.sql:122` и `0004b_licensing_credits.sql:36` + SQLite!):**
     `HELD → EXPIRED | DISPATCHING → SETTLED | PARTIALLY_SETTLED | PENDING_RECONCILIATION → SETTLED | RELEASED`.
   - **Точное целочисленное списание (`J4.3`, `P0-05`):** храним `i64` (в `i128` только промежуточные `checked_mul` с `D = 3_000_000`, `Result` без `.expect()`!), переходы строго через **`CAS UPDATE ... WHERE state = 'HELD'`** (или `WHERE state IN ('HELD','DISPATCHING','PENDING_RECONCILIATION')` для settle; коллизия `'RESERVED'` vs `'HELD'` полностью снята!); поздний `SETTLE` после `EXPIRE` проводится как `debt-debit` с отдельной проверкой задолженности; при отмене без подтверждённого `usage` операция переходит в `PENDING_RECONCILIATION`; `idempotency_key = UUIDv5(namespace, request_ulid || phase)` (PK = `PrefixedUlid` **`ail_...`** — отделён от `lse_` `SeatLease`!); оценочные коэффициенты (`1.05..1.30x + 64`) годятся только для `RESERVE` / `cap`, окончательный денежный расчёт опирается на подтверждённый `usage` провайдера либо явно прописанную в оферте методику; явное правило для остатка `carry_ticks` при закрытии периода/возврате (`Floor` в пользу клиента).
   - **Единая модель песочницы `agenthub-ingest` OCR (устранено противоречие!):** OCR-ингест выносится в **Волну 2 (`W2-06`)** за портом `IngestPort` (не требуется маршрутом `J4` в W1!). Модель песочницы строго по типу деплоя: **Cloud Docker** = in-process **Landlock LSM + seccomp** (`--network=none`, без вложенного `bwrap`), **Linux Desktop** = `aifina-bwrap-shim` + AppArmor, **Win/macOS** = AppContainer / App Sandbox.

### Отвергнутые альтернативы
- *Реализация 120 оставшихся статических тулов `domain_128_tools.rs`* (крах точности и Context Rot).
- *DOM / Computer-Use клики* (20% точность, 84% XPIA ASR, нет DOM во Flutter).
- *Доверие `_meta.ui.visibility: ["app"]` без серверного `approval_token`* (тривиальный обход).
- *LiteLLM Proxy* (PyPI supply-chain бэкдор 03.2026, потери биллинга при обрыве стрима) и *GigaChat API по умолчанию* (нет поручения 152-ФЗ).
- *Вложенный `bwrap` внутри Docker-контейнера `agenthub-ingest`* (ломается об AppArmor/seccomp).
- ***`Genkit Dart 1.0`* (`flutter.dev/blog/announcing-genkit-dart-1-0`):** отклонено по L0 Law #3 (0% AI/бизнес-логики в клиентском Dart; вся AI-оркестрация, 152-ФЗ `PII Vault`, биллинг `ControLLM` и паритет с Vue 3.5 живут строго в Rust). Для **inline-виджетов чата** (`ui.render_inline_table`, HITL/metric cards) фиксируем версионированный локальный каталог в стиле **A2UI 1.0** (`flutter.dev/blog/a2ui-launch`): `allowedParents`/`allowedChildren` whitelist, `surfaceId` + `functionCallId` корреляция, отказ неизвестному компоненту/функции, серверная проверка полномочий для `callAgentFunction`, **жёсткий запрет инициирования HITL-подтверждения через агентский RPC**, рендер строго на 0%-Material `aifina_ui` и Vue 3.5 (без базового Material-каталога `a2ui_flutter`!).

---

## 2. Фиксированные контракты

```mermaid
flowchart LR
    U["User (Flutter / Vue Multi-Chat)"] -->|"AiTurnRequest"| ORCH["Trusted Host Orchestrator (aifina-api / local)"]
    ORCH -->|"1. Zero-PII Outbound Gate"| CMCP["aifina-cloud-mcp (knowledge.search, Ed25519 pinned)"]
    ORCH -->|"2. RBAC + Monotonic Taint PEP"| LMCP["aifina-app-mcp (6-8 active / 16 schema)"]
    LMCP -->|"_meta UiDirectiveV1 + MetricLedger"| ORCH
    ORCH -->|"3. RESERVE -> DISPATCHING -> SETTLED"| CLLM["ControLLM / Authoritative AI Budget (i64/i128)"]
    ORCH -->|"4. Isolated PII Vault (RKN #140)"| PV["Separate PG Cluster / Encrypted SQLite"]
    U -->|"5. Physical Click + HumanActorProof"| APP["approval_token -> app.commit_approved"]
```

- **Унифицированные события стриминга `AiChatEvent`:** `text_delta`, `tool_status`, `ui_directive` (`applyIfBackground: false`), `hitl_card`, `elicitation_card`, `usage_update`, `done`, `error`. Отмена через `POST /api/v1/ai/runs/{id}/cancel` (Cloud/LAN) или явный RPC `cancel_ai_run` (FRB v2 + `ActiveRunRegistry` + `CancellationToken`).
- **Потеря ответа после `SETTLE` (`J4`):** повтор с тем же `idempotency_key = UUIDv5(namespace, request_ulid || phase)` возвращает исходную квитанцию без второго списания.

---

## 3. Критичные edge cases (детерминированные решения)
1. **Устаревший `screenEpoch` / смена персоны (`Alt+P`) посреди чата:** при смене `orgId`/`persona` — отказ `rejected_persona_mismatch`, отмена активного запуска, запечатывание ветки `sealed_persona_switch`, RLS изолирует ветки разных персон; при смене экрана — `stale_pending` с кнопкой возврата.
2. **Огромная выборка (45 000 проводок):** `SafePageBuilder` режет срез для LLM до `<= 15` строк + точные агрегаты `WireMoney` + `ClaimCheck` (`mcp://aifina/exports/...`) + кнопка открытия всех строк в `AxDataGrid`.
3. **Галлюцинация денежной суммы или плейсхолдера `[[PERSON_07]]`:** NFKC + strip `Cf` валидатор ловит сырые цифры → скрытый ретрай / принудительный `ui.render_metric_cards`; неизвестный плейсхолдер не попадает в чужой Vault и рендерится как `[скрыто]`.
4. **Гонка 10 сотрудников при остатке `cap_minor` 50 ₽:** `SELECT ... ORDER BY wallet_id ASC FOR UPDATE` + `CHECK (spent_minor + reserved_minor <= cap_minor)` строго сериализует до вызова LLM (`402 CAP_EXCEEDED`).
5. **Сбой или Rug-Pull `aifina-cloud-mcp`:** при 503 — Circuit Breaker → офлайн `KnowKit (.atcp)`; при 1 байте расхождения `SHA-256(JCS(tools/list))` — постоянный `SECURITY_QUARANTINE` без авторетрая.

---

## 4. Разделение Слой 1 (Волна 1 MVP) vs Слой 2 (Волна 2)

| Слой 1 — Волна 1 MVP (`W1-M7`) | Слой 2 — Волна 2 (`W2-06`, детализируется после W1) | Шов, удерживаемый открытым в W1 |
|---|---|---|
| Мульти-чат (Flutter + Vue), `aifina-app-mcp` (6–8 активных хендлеров под замороженной схемой 16 тулов), 3–4 базовых `UiDirectiveV1`, серверный `approval_token` + `HumanActorProof`, `ZeroRawNumberValidator` (NFKC), `ai_chat_*` (`axioma.*` RLS) | Полные 16 обработчиков + `LegacyToolBridge`, 8 `UiDirectiveV1`, SEP-1865 `ui://` экспорт, 5 автономных фоновых агентов, голосовой контур `Loqum` (`stt_ms`), синхронизация `actor_private_sync` | Замороженная схема 16 тулов и `UiDirectiveV1`, `sync_class`, `stt_ms`, `Provenance` в PEP |
| `aifina-cloud-mcp` (1 тул `knowledge.search` с битемпоральностью и Zero-PII Gate), `TIER_B_RF_LOCALIZED` (1 рабочий провайдер РФ), non-streaming unscrub + физически отделённый `PII Vault`, ролевой бан счёта 70, единый авторитетный бюджет (`HELD→DISPATCHING→SETTLED/PENDING_RECONCILIATION`) | 3 тула `knowledge.*` + полный Tantivy/Qdrant RRF, failover Yandex↔Cloud.ru + `TIER_C` + `TIER_A_AIRGAP` (Qwen3.5), стриминговый 24B unscrub + морфология, `agenthub-ingest` OCR (Cloud Landlock+seccomp / Linux bwrap / Win+macOS) | `PrivacyTier` enum, `LocalAiTransport` trait, `IngestPort`, `billingMode: "air_gap"` |

---

## 5. `[UNKNOWN / NEEDS EMPIRICAL TEST]` (1-часовые PoC)
1. **Юридическое подтверждение архитектуры раздельного `PII Vault` по Приказу РКН № 140** (отдельный PG-кластер / RAM-only TTL 15м) до промышленного запуска `W1-M7`.
2. **Точность выбора тулов и `0%` утечки ПДн на 50 тестовых сценариях `J4` (вкл. 9 `ai_forbidden` и XPIA-выписку)** (`W1-M7`).
3. **PG19 `EXPLAIN (ANALYZE)` на `ai_chat_*` под `axioma.*` `FORCE RLS` (`100k` строк):** подтвердить `InitPlan` + `Index Scan` (`W1-M7`).
