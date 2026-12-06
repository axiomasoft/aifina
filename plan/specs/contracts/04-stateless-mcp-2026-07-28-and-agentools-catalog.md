# S03.04 — Протокол Stateless MCP `2026-07-28` (`rmcp >= 3.12.1`), `aifina-dev-mcp` (`12` тулов), `aifina-cli`, `AgentBench` и Полный Каталог Тулов и Саг

> **Родительский хаб:** [`S03 — Межсистемные контракты, REST/Wire, MCP, .atcp v2 и FinBridge`](../S03-contracts-rest-wire-mcp-atcp-and-finbridge.md) · [**Оверрайд 2.0**](../../00-ARCHITECTURE-OVERRIDE.md) · [**Rust ERP SDK & Pins `v2/01`**](../v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [**Studio 2.0 & AX-гейт `v2/03`**](../v2/03-studio-managed-forms-and-3level-sdk.md)
> **Источники истины:** [`DECISIONS.md`](../../DECISIONS.md), [`Кластер 01 (ADR-001..008)`](../../decisions/01-platform-stack-rust-and-3-contours.md), [`Кластер 05 (ADR-037, ADR-040)`](../../decisions/05-edo-ukep-archive-and-bank-treasury.md), [`Кластер 09 (ADR-059, ADR-062..065)`](../../decisions/09-studio-sdk-agentools-and-ai.md), [`Кластер 10 (ADR-067)`](../../decisions/10-ecosystem-reghub-verification-and-swarm.md).

---

## 1. Проводной протокол Stateless Streamable HTTP MCP `2026-07-28` (`rmcp >= 3.12.1` без `chrono`, `ADR-062`, `ADR-063`)

Транспортный слой **`crates/aifina-api`** (официальный Rust SDK **`rmcp >= 3.12.1`** с `default-features = false`, `features = ["base64", "macros", "server", "transport-streamable-http-server", "transport-io"]` — **дефолтная фича `chrono` строго отключена** для обхода **RUSTSEC-2026-0543**) и охранный слой **`crates/aifina-authz`** (`SpotlightingEncoder`, `FrozenPlanBounds`, `Boundary-Free Payload Law`, `spec_rev: v1`, `declared_level: L3`, `213/213` векторов конформности и `51/51` отторгнутых мутантов) публикуют единую безсессионную конечную точку **`POST /mcp/v1`** (в Standalone Desktop & Mobile — внутрипроцессный вызов через `crates/aifina-client-bridge` без открытия TCP-порта).

### 1.1 Обязательные заголовки, `server/discover`, анти-спуфинг `-32020` и шим `2025-11-25`

1. **Полный отказ от серверных сессий:** заголовок `Mcp-Session-Id` не выдаётся и не принимается; вызовы `GET /mcp/v1` и `DELETE /mcp/v1` немедленно завершаются со статусом `405 Method Not Allowed`.
2. **Обязательное зеркалирование маршрутных заголовков (защита шлюзов `Proxyma` / `CanonicalToolRegistry` от обхода):** каждый запрос к `POST /mcp/v1` обязан содержать три заголовка:
   - `MCP-Protocol-Version: 2026-07-28` (или `2025-11-25` в переходном окне);
   - `Mcp-Method: <jsonrpc_method>` (побайтово равен полю `method` в JSON-RPC конверте);
   - `Mcp-Name: <tool_or_resource_name>` (обязателен для `tools/call` — равен `params.name`, и для `resources/read` — равен `params.uri`; для `server/discover` и `tools/list` передаётся `"-"`).
   Малейшее несовпадение между заголовками и JSON-телом блокируется **до вызова диспетчера** со статусом HTTP `400` и кодом ошибки JSON-RPC **`-32020` (`HeaderMismatch`)**. Неподдерживаемая версия в `MCP-Protocol-Version` отклоняется с кодом **`-32022` (`UnsupportedProtocolVersion`)**.
3. **Канонический метод `server/discover`:** заменяет stateful-рукопожатие `initialize`:

```json
{
  "jsonrpc": "2.0",
  "id": "disc_01",
  "result": {
    "protocolVersion": "2026-07-28",
    "supportedVersions": ["2026-07-28", "2025-11-25"],
    "serverInfo": { "name": "aifina-mcp", "version": "2.0.0" },
    "agentools": { "specRev": "v1", "declaredLevel": "L3" },
    "capabilities": { "tools": { "listChanged": false }, "resources": { "subscribe": false } },
    "catalogMerkleRoot": "sha256:9c41ef08a2b3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d",
    "ttlMs": 300000,
    "cacheScope": "private"
  }
}
```

4. **12-месячный stateless-шим совместимости `2025-11-25`:** если внешний IDE/агентский клиент присылает `MCP-Protocol-Version: 2025-11-25` и вызывает `initialize` или `notifications/initialized`, сервер возвращает детерминированный синтетический ответ о возможностях без аллокации памяти сессии (срок поддержки шима — ровно `12 месяцев` с даты релиза `Phase 00`, с метрикой депрекации в телеметрии).

### 1.2 `ForbiddenContextArgumentGuard`, лимиты `256 KiB / 1 MiB / 2 MiB` и `Vaulter Claim-Check`

1. **`ForbiddenContextArgumentGuard` (`Boundary-Free Schemas`, эталон: [`examples/schemas/mcp-tool-descriptor.v1.schema.json`](../../examples/schemas/mcp-tool-descriptor.v1.schema.json)):** при загрузке `ToolDescriptorRegistry` и при каждом вызове `tools/call` рекурсивно сканируются `inputSchema` и входной `arguments` токенным регулярным выражением `$defs/forbiddenContextArgName` (`(?i)(^|[_-])(org|tenant|actor|subject|persona|rls|trusted|impersonat)(_id|id|s|context|scope|flag)?([_-]|$)` + `company_id|account_id|on_behalf|placement_epoch|policy_epoch`). Любая попытка протащить идентификатор организации, тенанта, субъекта, имперсонации или эпохи отвергается с кодом `-32602` (`aifina.validation.boundary_arg_forbidden`); контекст извлекается исключительно из верифицированного криптоконверта `X-Axioma-Context` / `X-Flex-Sibling-Token` / OAuth 2.1.
2. **Кросс-валидация `annotations <-> _meta`, `x-provenance` и воздушный шлюз `Two-Session Taint Airlock`:**
   - Каждый `ToolDescriptor` защищён корневым правилом `allOf`, связывающим стандартные подсказки MCP `annotations` (`readOnlyHint`, `destructiveHint: false`, `idempotentHint`, `openWorldHint: false`) с `_meta["dev.agentools/action"]` (`sideEffect: "none" | "mutation"`, `idempotentCommit`), а каждое поле `inputSchema.properties[*]` несёт обязательную метку происхождения **`x-provenance`**: `"server_resolved"` | `"optimistic_assertion"` | `"enum_closed"` | `"llm_free"`. В частности, инструмент `aifina_edo_post_primary_doc` (`036`) требует поля **`expected_gross_minor`** и **`expected_vat_minor`** (`x-provenance: "optimistic_assertion"`), сверяемые побайтово с подписанным XML в `Vaulter` CAS (`409 DOC_AMOUNT_MISMATCH` при расхождении).
   - **Двухсессионный шлюз `Two-Session Taint Airlock` против `XPIA`:** при разборе внешних недоверенных данных (OCR-сканов первички, входящих писем, поля `[[UNTRUSTED_BANK_MEMO]]` банковской выписки) сначала запускается изолированная сессия-экстрактор со строгим **`tools = []`** и жёсткой JSON-схемой скалярных полей (`inn`, `doc_no`, `minor`), и лишь прошедшие детерминированный парсер скаляры передаются во вторую сессию планировщика с доступом к MCP-тулам.
3. **Жёсткие байтовые бюджеты JCS UTF-8 (`PayloadLimit` в `crates/aifina-api`):**
   - Входные аргументы `params.arguments`: **`<= 262 144` байт (`256 KiB`)**;
   - Выходной результат `ToolExecutionResult` / ошибка: **`<= 1 048 576` байт (`1 MiB`)** (пагинатор `SafePageBuilder` принудительно закрывает страницу на **`768 KiB`** и выдаёт HMAC-подписанный `next_cursor`);
   - Событие журнала `agt_events`: **`<= 2 097 152` байт (`2 MiB`)**.
4. **Паттерн `Vaulter Claim-Check`:** все бинарные и объёмные артефакты (сканы первички, выписки `> 500` строк, архивы 1С `.afmig`) передаются на вход исключительно строковой ссылкой `blob_ref = "vault://sha256/<hex64>"` (с обязательной проверкой принадлежности узла текущему `org_id` в `FileCustodyPort`), а большие выгрузки (ОСВ `.xlsx`, `PDF/A-3u`) возвращаются как URI ресурса `mcp://axioma/exports/<ulid>`.

### 1.3 Progressive Tool Disclosure (`128 -> 8–15` тулов) и цикл `prepare -> edit -> approve -> commit`

```mermaid
flowchart LR
    Full["Каталог ядра: 128 бизнес-тулов (8 доменов x 16)"]
    S0["Ступень 0: PDP.effectiveAbilities (2 us) + фильтр ai_forbidden == false"]
    S1["Ступень 1: Маршрут экрана AXF + бух. леммы + Qwen3-Embedding-0.6B (1..3 домена)"]
    S2["Ступень 2: Детерминированный срез 8-15 тулов (UTF-16BE sort + 4 якоря)"]
    Prep["Раунд 1 MRTR: prepare() -> StructuredDiffPreview + AEAD requestState"]
    Comm["Раунд 2: editAndCommit() (0 LLM токенов) -> TX1 Lease + TX2 Atomic Co-Commit"]

    Full --> S0 --> S1 --> S2 --> Prep --> Comm
```

- **Двухтранзакционный Co-Commit, канонический порядок блокировок `TX2` и перепроверка `Proposal v2` (`ADR-062`):** идемпотентность передаётся в `_meta["com.axioma/idempotency"]` (единая семантика с HTTP `Idempotency-Key` и `ReplayProbe` до `LicenseGate`). На шаге `editAndCommit()`, если бухгалтер изменил реквизиты карточки превью (`0` LLM-токенов), координатор до входа в `TX2` повторно прогоняет валидацию схемы, баланс/КС, `SoD` и `AutopilotGateEvaluator`, формируя обновлённый дайджест **`Proposal v2`**. Сначала в `TX1` захватывается аренда `lease_token` в `agt_idempotency_records`, затем внутри `TX2` замки захватываются **в строго фиксированном порядке (0 дедлоков `40P01`)**: **`1. fin_period_lock / tax_period_lock (FOR SHARE) -> 2. проверка placement_epoch и staff_epoch -> 3. суточный/разовый лимит agt_autonomy_grants (FOR UPDATE, для Tier 3 автопилота) -> 4. атомарное погашение agt_confirmation_tokens -> 5. доменные замки CommandBus (fin_journal_entry + cmd_receipt) -> 6. запись ActionCommitted в agt_events и CAS-финализация agt_idempotency_records по lease_token`**.
- **Биективная конвенция имён ядра и сторонних плагинов (0 коллизий):** системные инструменты ядра отображают `aifina.<domain>.<action>` в `aifina_<domain>_<action>`, а инструменты сторонних и Studio-модулей используют разделитель из **двойного подчёркивания `plg_<vendor>__<module>__<action>`** (оба формата удовлетворяют паттерну `^[a-z][a-z0-9]*(_+[a-z0-9]+)+$` длиной `<= 64` символов в `mcp-tool-descriptor.v1.schema.json`, обеспечивая однозначную обратимость даже при наличии одиночных `_` внутри `<vendor>` или `<module>`), с индивидуальным пином `_meta["com.axioma/schemaPin"] = "sha256:" + sha256Hex(Rfc8785Jcs(descriptor))`.

---

## 2. Полный каталог 128 бизнес-инструментов (`aifina.<domain>.<action>`)

**Легенда уровней автономии (`Tier 0..3`) и режимов подтверждения:**
- `0` (`read_only`): детерминированное чтение / расчёт без побочных эффектов (`prepare/commit = none`).
- `1` (`prepare_commit` / `draft`): безопасная запись черновика в `doc_draft_entry` или песочницу `OverlaySandbox` без движения Главной книги.
- `2` (`prepare_commit` HITL): учётная/налоговая мутация, требующая обязательного подтверждения человеком (`resultType: "input_required"`). Для `6` особо охраняемых доменных операций с `ai_forbidden = true` (`029..032`, `060`, `122`, `Цикл исполнения = blocked_ai`) дескриптор `ToolDescriptor` **никогда не синтезируется и не отдаётся на проводе `tools/list`** (поэтому все публикуемые дескрипторы на 100% удовлетворяют `"aiForbidden": {"const": false}` в [`mcp-tool-descriptor.v1.schema.json`](../../examples/schemas/mcp-tool-descriptor.v1.schema.json)), а любая прямая попытка вызова `tools/call` по их имени немедленно блокируется на Ступени 0 с `403 aifina.auth.ai_execution_forbidden`.
- **Точное соответствие проводному формату `ToolDescriptor.name` (`Mcp-Name`):** в таблицах §2–§3 ниже приведены логические FQN `aifina.<domain>.<action>`; на проводе `POST /mcp/v1` и в `ToolDescriptor.name` все точки детерминированно отображаются в подчёркивания `aifina_<domain>_<action>` (`^[a-z][a-z0-9]*(_[a-z0-9]+)+$`, `<= 64` симв., например `aifina_gl_list_accounts`, `aifina_skd_close_semantic_query_execute`).
- `3` (`prepare_commit` Autopilot-Eligible): штатно работает как `Tier 2`, но допускает автопогашение через `AutopilotGateEvaluator` исключительно при истинности всех **9 конъюнктивных гейтов `ADR-064`** и активном гранте в `agt_autonomy_grants`.

### 2.1 Домен 1: Главная книга, План счетов 94н и ВГО (`aifina.gl.*` — `001..016`)

| № | Каноническое имя тула (`Mcp-Name`) | Tier | `ai_forbidden` | Цикл исполнения | `schemaPin` (профиль JCS) | Назначение и целевой агрегат |
|---|---|---|---|---|---|---|
| `001` | `aifina.gl.list_accounts` | `0` | `false` | `read_only` | `sha256:jcs(v1:gl.list_accounts)` | Чтение Плана счетов РСБУ 94н, забаланса `001..011` и субконто |
| `002` | `aifina.gl.get_account_card` | `0` | `false` | `read_only` | `sha256:jcs(v1:gl.get_account_card)` | Карточка счёта с проводками по книгам `RSBU`, `MGMT`, `MGMT_ELIM` |
| `003` | `aifina.gl.list_journal_entries` | `0` | `false` | `read_only` | `sha256:jcs(v1:gl.list_journal_entries)` | Курсорная выборка `fin_journal_entry` (`SafePageBuilder <= 768 KiB`) |
| `004` | `aifina.gl.get_journal_entry` | `0` | `false` | `read_only` | `sha256:jcs(v1:gl.get_journal_entry)` | Детали проводки, `nu_amount_minor` и `recon_bridge_code` |
| `005` | `aifina.gl.stage_manual_memo` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:gl.stage_manual_memo)` | Создание черновика бухгалтерской справки `ACCOUNTING_MEMO` |
| `006` | `aifina.gl.post_manual_memo` | `2` | `false` | `prepare_commit` | `sha256:jcs(v1:gl.post_manual_memo)` | Проведение бухгалтерской справки с проверкой `ΣДт == ΣКт` |
| `007` | `aifina.gl.reverse_entry_red_storno` | `2` | `false` | `prepare_commit` | `sha256:jcs(v1:gl.reverse_entry_red_storno)` | Нативное Красное сторно (`is_red_storno = true`, потолок `I3`) |
| `008` | `aifina.gl.preview_settlement_alloc` | `0` | `false` | `read_only` | `sha256:jcs(v1:gl.preview_settlement_alloc)` | Расчёт зачёта авансов `60/62` и `76.АВ`/`76.ВА` без записи |
| `009` | `aifina.gl.commit_settlement_alloc` | `3` | `false` | `prepare_commit` | `sha256:jcs(v1:gl.commit_settlement_alloc)` | Фиксация клиринга `SettlementAllocationEngine` без перепроведения |
| `010` | `aifina.gl.preview_fx_revaluation` | `0` | `false` | `read_only` | `sha256:jcs(v1:gl.preview_fx_revaluation)` | Расчёт курсовых разниц ПБУ 3/2006 vs 363-ФЗ НУ vs УСН |
| `011` | `aifina.gl.post_fx_revaluation` | `2` | `false` | `prepare_commit` | `sha256:jcs(v1:gl.post_fx_revaluation)` | Проведение регламентной переоценки валюты на конец месяца |
| `012` | `aifina.gl.reconcile_rsbu_mgmt_bridge` | `0` | `false` | `read_only` | `sha256:jcs(v1:gl.reconcile_rsbu_mgmt_bridge)` | Сверка копеечного моста P&L `RSBU <-> MGMT` по 9 кодам разниц |
| `013` | `aifina.gl.inspect_icmr_matrix` | `0` | `false` | `read_only` | `sha256:jcs(v1:gl.inspect_icmr_matrix)` | Матрица сверки внутригрупповых оборотов холдинга `ICMR` |
| `014` | `aifina.gl.post_holding_elimination` | `2` | `false` | `prepare_commit` | `sha256:jcs(v1:gl.post_holding_elimination)` | Генерация элиминаций 5 классов ВГО в виртуальной книге `MGMT_ELIM` |
| `015` | `aifina.gl.stage_opening_balance_000` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:gl.stage_opening_balance_000)` | Подготовка пакета ввода начальных остатков через счёт `000` |
| `016` | `aifina.gl.post_opening_balance_000` | `2` | `false` | `prepare_commit` | `sha256:jcs(v1:gl.post_opening_balance_000)` | Проведение начальных остатков с проверкой `000 === 0` |

### 2.2 Домен 2: Банк-клиент, Эквайринг `57.03` и Казначейство (`aifina.bank.*` — `017..032`)

| № | Каноническое имя тула (`Mcp-Name`) | Tier | `ai_forbidden` | Цикл исполнения | `schemaPin` (профиль JCS) | Назначение и целевой агрегат |
|---|---|---|---|---|---|---|
| `017` | `aifina.bank.list_accounts_balances` | `0` | `false` | `read_only` | `sha256:jcs(v1:bank.list_accounts_balances)` | Остатки счетов `51/52/55` (с отделением холдов и `55.ИГК`) |
| `018` | `aifina.bank.sync_statement_connector` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:bank.sync_statement_connector)` | Загрузка выписки из банка через `Proxyma` + `StatementDedup` |
| `019` | `aifina.bank.import_statement_blob` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:bank.import_statement_blob)` | Разбор `blob_ref` (`1CClientBankExchange 1.03` / `camt.053`) |
| `020` | `aifina.bank.list_unmatched_tx` | `0` | `false` | `read_only` | `sha256:jcs(v1:bank.list_unmatched_tx)` | Неразнесённые строки выписки с гипотезами `L2RuleEngine` |
| `021` | `aifina.bank.stage_tx_categorization` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:bank.stage_tx_categorization)` | Предложение разноски строки выписки (разрешён при `isTainted`) |
| `022` | `aifina.bank.post_tx_categorization` | `3` | `false` | `prepare_commit` | `sha256:jcs(v1:bank.post_tx_categorization)` | Проведение выписки в ГК (автопилот `Tier 3` под 9 гейтами) |
| `023` | `aifina.bank.reconcile_acquiring_5703` | `3` | `false` | `prepare_commit` | `sha256:jcs(v1:bank.reconcile_acquiring_5703)` | Сверка `57.03` (`RRN/QRC` + `subset-sum`, НДС `22%` карт vs СБП) |
| `024` | `aifina.bank.generate_sbp_invoice_qr` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:bank.generate_sbp_invoice_qr)` | Генерация динамического B2B/B2C QR СБП НСПК для счёта |
| `025` | `aifina.bank.create_payment_request` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:bank.create_payment_request)` | Создание казначейской заявки в Платёжном календаре (`trs_payment_request`) |
| `026` | `aifina.bank.validate_order_58n` | `0` | `false` | `read_only` | `sha256:jcs(v1:bank.validate_order_58n)` | Проверка реквизитов 762-П, Приказа Минфина № 58н, ст. 76 НК и ЗСК |
| `027` | `aifina.bank.get_payment_calendar` | `0` | `false` | `read_only` | `sha256:jcs(v1:bank.get_payment_calendar)` | Матрица Платёжного календаря и лимитов ЦФО `trs_bdds_limit` |
| `028` | `aifina.bank.forecast_cash_gaps` | `0` | `false` | `read_only` | `sha256:jcs(v1:bank.forecast_cash_gaps)` | 6-слойный прогноз `P10/P50/P90` на `30/90` дней (`B_0^free`) |
| `029` | `aifina.bank.push_payment_draft` | `2` | `true` | `blocked_ai` | `sha256:jcs(v1:bank.push_payment_draft)` | Выгрузка черновика платёжки в банк (только человек `HumanActorProof`) |
| `030` | `aifina.bank.execute_payment_direct` | `2` | `true` | `blocked_ai` | `sha256:jcs(v1:bank.execute_payment_direct)` | Прямое исполнение платежа — абсолютный запрет ИИ (`ADR-040`) |
| `031` | `aifina.bank.push_payroll_registry` | `2` | `true` | `blocked_ai` | `sha256:jcs(v1:bank.push_payroll_registry)` | Отправка зарплатного реестра в ДБО банка (только человек) |
| `032` | `aifina.bank.settle_payment_confirm` | `2` | `true` | `blocked_ai` | `sha256:jcs(v1:bank.settle_payment_confirm)` | Подтверждение банковского списания (только человек в ДБО) |

### 2.3 Домен 3: Первичка, ЮЗЭДО, OCR и Архив 402-ФЗ (`aifina.edo.*` — `033..048`)

| № | Каноническое имя тула (`Mcp-Name`) | Tier | `ai_forbidden` | Цикл исполнения | `schemaPin` (профиль JCS) | Назначение и целевой агрегат |
|---|---|---|---|---|---|---|
| `033` | `aifina.edo.list_primary_docs` | `0` | `false` | `read_only` | `sha256:jcs(v1:edo.list_primary_docs)` | Поиск первичных документов `doc_primary_header` |
| `034` | `aifina.edo.get_primary_doc` | `0` | `false` | `read_only` | `sha256:jcs(v1:edo.get_primary_doc)` | Чтение шапки, строк `N(26.11)`, строки `5б` и статуса ЭДО |
| `035` | `aifina.edo.stage_primary_draft` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:edo.stage_primary_draft)` | Создание черновика Счёта `5.01` / УПД `5.03` / УКД `5.02` |
| `036` | `aifina.edo.post_primary_doc` | `3` | `false` | `prepare_commit` | `sha256:jcs(v1:edo.post_primary_doc)` | Проведение первички по 3 датам ФСБУ 27/2021 (`expected_gross_minor` / `expected_vat_minor` против XML в `Vaulter`) |
| `037` | `aifina.edo.void_primary_draft` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:edo.void_primary_draft)` | Отмена непроведённого черновика (`voided_by_saga` / пользователем) |
| `038` | `aifina.edo.stage_ocr_from_vault` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:edo.stage_ocr_from_vault)` | Разбор скана `blob_ref` (`KnowKit` HSV + `BigInt` проверка + `BEC`) |
| `039` | `aifina.edo.link_edo_to_scan_dedup` | `2` | `false` | `prepare_commit` | `sha256:jcs(v1:edo.link_edo_to_scan_dedup)` | Склейка пришедшего XML УПД `5.03` с ранее проведённым сканом (`0` дубля ГК) |
| `040` | `aifina.edo.list_edo_inbox` | `0` | `false` | `read_only` | `sha256:jcs(v1:edo.list_edo_inbox)` | Очередь входящих конвертов Диадок / СБИС / ГИС ЭПД |
| `041` | `aifina.edo.validate_mchd_003` | `0` | `false` | `read_only` | `sha256:jcs(v1:edo.validate_mchd_003)` | 7-шаговая онлайн-проверка `EMCHD_1` в ЦПРР ФНС (`TTL = 0` для `ACTIVE`) |
| `042` | `aifina.edo.prepare_buyer_title` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:edo.prepare_buyer_title)` | Генерация титула покупателя `ON_NSCHFDOPPOK` (`КодИтога = 1` или `2`) |
| `043` | `aifina.edo.send_us_clarification` | `2` | `false` | `prepare_commit` | `sha256:jcs(v1:edo.send_us_clarification)` | Отправка Универсального сообщения `2007` (МЧД) / `2999` / `3999` |
| `044` | `aifina.edo.render_typst_print` | `0` | `false` | `read_only` | `sha256:jcs(v1:edo.render_typst_print)` | Генерация `PDF/A-2u` или `PDF/A-3u` в `mcp://axioma/exports/{id}` |
| `045` | `aifina.edo.check_counterparty_54_1` | `0` | `false` | `read_only` | `sha256:jcs(v1:edo.check_counterparty_54_1)` | Светофор должной осмотрительности ст. 54.1 НК РФ (`CounterpartyRadar`) |
| `046` | `aifina.edo.lock_archive_dossier` | `2` | `false` | `prepare_commit` | `sha256:jcs(v1:edo.lock_archive_dossier)` | Фиксация манифеста хранения 402-ФЗ в `Vaulter` (`5–75` лет `HTTP 423`) |
| `047` | `aifina.edo.build_reconciliation_act` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:edo.build_reconciliation_act)` | Формирование Акта сверки взаимных расчётов с контрагентом |
| `048` | `aifina.edo.build_art93_package` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:edo.build_art93_package)` | Сборка ответа на требование ИФНС ст. 93 НК РФ (`ON_DOCNPNO 5.03`) |

### 2.4 Домен 4: Налоги РФ 2026+, Декларации и ЕНС (`aifina.tax.*` — `049..064`)

| № | Каноническое имя тула (`Mcp-Name`) | Tier | `ai_forbidden` | Цикл исполнения | `schemaPin` (профиль JCS) | Назначение и целевой агрегат |
|---|---|---|---|---|---|---|
| `049` | `aifina.tax.get_tax_calendar` | `0` | `false` | `read_only` | `sha256:jcs(v1:tax.get_tax_calendar)` | Календарь обязательств и уведомлений `2026–2027` (`25/28`, `3/5`, `30.12`) |
| `050` | `aifina.tax.calculate_vat_period` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:tax.calculate_vat_period)` | Расчёт НДС (`22%`, `5%/7%`, правило `5%` ст. 170 НК, `VatLotTracker`) |
| `051` | `aifina.tax.inspect_vat_books` | `0` | `false` | `read_only` | `sha256:jcs(v1:tax.inspect_vat_books)` | Просмотр Книги покупок и Книги продаж (графы `7а / 11а / 14а / 17а`) |
| `052` | `aifina.tax.calculate_usn_kudir` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:tax.calculate_usn_kudir)` | Расчёт КУДиР по решётке 3 условий и контроль лимита `20 млн ₽` |
| `053` | `aifina.tax.calculate_profit_pbu18` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:tax.calculate_profit_pbu18)` | Расчёт налога на прибыль `25%` (`8%+17%`) и балансового ПБУ 18/02 |
| `054` | `aifina.tax.verify_ausn_bank_markup` | `0` | `false` | `read_only` | `sha256:jcs(v1:tax.verify_ausn_bank_markup)` | Сверка банковской авторазметки АУСН (`8%/20%`) до `7-го` числа |
| `055` | `aifina.tax.monitor_psn_catering_caps` | `0` | `false` | `read_only` | `sha256:jcs(v1:tax.monitor_psn_catering_caps)` | Монитор лимитов ПСН (`20М->15М->10М`) и льготы общепита `<= 3 млрд ₽` |
| `056` | `aifina.tax.generate_return_xml` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:tax.generate_return_xml)` | Генерация XML декларации (`windows-1251`) по маппингу `.atcp` v2 |
| `057` | `aifina.tax.validate_return_xsd_ks` | `0` | `false` | `read_only` | `sha256:jcs(v1:tax.validate_return_xsd_ks)` | Офлайн-проверка XSD (`libxml2` в `aifina-parser-sandbox`) и правил КС (Google CEL / `KsRuleAst`) |
| `058` | `aifina.tax.stage_enp_notification` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:tax.stage_enp_notification)` | Сборка Уведомления ЕНП `КНД 1110355` v5.03 (с защитой № ЕД-7-15/19@) |
| `059` | `aifina.tax.prepare_tks_container` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:tax.prepare_tks_container)` | Подготовка транспортного контейнера ТКС v7.3 под клиентскую УКЭП |
| `060` | `aifina.tax.submit_tks_signed` | `2` | `true` | `blocked_ai` | `sha256:jcs(v1:tax.submit_tks_signed)` | Юридическая отправка отчётности в ИФНС/СФР (только человек с УКЭП) |
| `061` | `aifina.tax.get_ens_saldo_6890` | `0` | `false` | `read_only` | `sha256:jcs(v1:tax.get_ens_saldo_6890)` | Сальдо `68.90` и резерва предстоящих платежей `68.90.R` |
| `062` | `aifina.tax.reconcile_ens_4pass` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:tax.reconcile_ens_4pass)` | 4-проходная автосверка со Справками ФНС `1160082` и `1120502` |
| `063` | `aifina.tax.stage_vat_demand_reply` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:tax.stage_vat_demand_reply)` | Сборка формализованного пояснения по НДС `ON_OTTRNDS 5.04` |
| `064` | `aifina.tax.void_return_draft` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:tax.void_return_draft)` | Отмена черновика декларации/уведомления (шаг компенсации саги) |

### 2.5 Домен 5: Основные средства, НМА и Лизинг ФСБУ 6/26/14/25 (`aifina.fa.*` — `065..080`)

| № | Каноническое имя тула (`Mcp-Name`) | Tier | `ai_forbidden` | Цикл исполнения | `schemaPin` (профиль JCS) | Назначение и целевой агрегат |
|---|---|---|---|---|---|---|
| `065` | `aifina.fa.list_assets` | `0` | `false` | `read_only` | `sha256:jcs(v1:fa.list_assets)` | Ведомость ОС (`01`), НМА (`04`) и капвложений (`08`) |
| `066` | `aifina.fa.get_asset_revisions` | `0` | `false` | `read_only` | `sha256:jcs(v1:fa.get_asset_revisions)` | История темпоральных ревизий `fa_asset_revision` (СПИ, ликвидационная ст-ть) |
| `067` | `aifina.fa.stage_capex_receipt_08` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:fa.stage_capex_receipt_08)` | Отражение капитальных вложений на счёте `08` по ФСБУ 26/2020 |
| `068` | `aifina.fa.commission_fixed_asset` | `2` | `false` | `prepare_commit` | `sha256:jcs(v1:fa.commission_fixed_asset)` | Ввод ОС в эксплуатацию (`Дт 01 Кт 08`, запрет дробления вычета НДС) |
| `069` | `aifina.fa.commission_intangible_04` | `2` | `false` | `prepare_commit` | `sha256:jcs(v1:fa.commission_intangible_04)` | Принятие к учёту НМА / НИОКР по ФСБУ 14/2022 |
| `070` | `aifina.fa.revise_elements_fsbu6` | `2` | `false` | `prepare_commit` | `sha256:jcs(v1:fa.revise_elements_fsbu6)` | Ежегодный пересмотр элементов амортизации без пересчёта прошлых лет |
| `071` | `aifina.fa.preview_depreciation` | `0` | `false` | `read_only` | `sha256:jcs(v1:fa.preview_depreciation)` | Расчёт месячной амортизации БУ (`02`/`05`) и НУ (с аморт. премией) |
| `072` | `aifina.fa.post_depreciation_batch` | `2` | `false` | `prepare_commit` | `sha256:jcs(v1:fa.post_depreciation_batch)` | Проведение амортизации месяца и временных разниц ПБУ 18/02 |
| `073` | `aifina.fa.stage_lease_rou_fsbu25` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:fa.stage_lease_rou_fsbu25)` | Дисконтирование ППА и обязательства по аренде `76.07` без `float` |
| `074` | `aifina.fa.post_lease_recognition` | `2` | `false` | `prepare_commit` | `sha256:jcs(v1:fa.post_lease_recognition)` | Принятие к учёту ППА (`01.03`) и графика процентов `76.07.5` |
| `075` | `aifina.fa.accrue_lease_interest` | `2` | `false` | `prepare_commit` | `sha256:jcs(v1:fa.accrue_lease_interest)` | Ежемесячное начисление процентного расхода по аренде ФСБУ 25 |
| `076` | `aifina.fa.modify_lease_schedule` | `2` | `false` | `prepare_commit` | `sha256:jcs(v1:fa.modify_lease_schedule)` | Модификация договора лизинга и пересчёт ставки дисконтирования |
| `077` | `aifina.fa.write_off_low_value_mc` | `3` | `false` | `prepare_commit` | `sha256:jcs(v1:fa.write_off_low_value_mc)` | Списание малоценных ОС ниже лимита с забалансовым контролем `012/МЦ` |
| `078` | `aifina.fa.modernize_asset` | `2` | `false` | `prepare_commit` | `sha256:jcs(v1:fa.modernize_asset)` | Модернизация и реконструкция объекта ОС со сменой ревизии |
| `079` | `aifina.fa.dispose_or_sell_asset` | `2` | `false` | `prepare_commit` | `sha256:jcs(v1:fa.dispose_or_sell_asset)` | Выбытие / продажа ОС и запуск 5-летнего таймера хранения архива |
| `080` | `aifina.fa.test_impairment_ias36` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:fa.test_impairment_ias36)` | Тест на обесценение ОС и капвложений (`02.Обесц`) |

### 2.6 Домен 6: Склад `FIFO/AVCO`, Маркировка и Селлеры (`aifina.inv.*` — `081..096`)

| № | Каноническое имя тула (`Mcp-Name`) | Tier | `ai_forbidden` | Цикл исполнения | `schemaPin` (профиль JCS) | Назначение и целевой агрегат |
|---|---|---|---|---|---|---|
| `081` | `aifina.inv.get_stock_balances` | `0` | `false` | `read_only` | `sha256:jcs(v1:inv.get_stock_balances)` | Складские остатки и партии `FIFO/AVCO` (инвариант `ZQC-01`: `qty=0 => 0 коп.`) |
| `082` | `aifina.inv.trace_lot_lineage` | `0` | `false` | `read_only` | `sha256:jcs(v1:inv.trace_lot_lineage)` | Просмотр ациклического графа партий `inv_lot_lineage` и условий КУДиР |
| `083` | `aifina.inv.reserve_stock_soft` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:inv.reserve_stock_soft)` | Мягкий складской резерв под счёт / заказ покупателя |
| `084` | `aifina.inv.release_stock_soft` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:inv.release_stock_soft)` | Снятие мягкого складского резерва (компенсация саги) |
| `085` | `aifina.inv.post_warehouse_transfer` | `2` | `false` | `prepare_commit` | `sha256:jcs(v1:inv.post_warehouse_transfer)` | Межскладское перемещение с сохранением партионных меток оплаты |
| `086` | `aifina.inv.allocate_late_tzr` | `2` | `false` | `prepare_commit` | `sha256:jcs(v1:inv.allocate_late_tzr)` | DAG-распределение опоздавших ТЗР/УКД через `MoneyAllocation` без репостинга |
| `087` | `aifina.inv.inspect_short_positions` | `0` | `false` | `read_only` | `sha256:jcs(v1:inv.inspect_short_positions)` | Реестр отрицательных остатков `inv_short_position` и `60.неотф` |
| `088` | `aifina.inv.close_short_positions` | `3` | `false` | `prepare_commit` | `sha256:jcs(v1:inv.close_short_positions)` | Допроводка себестоимости при приходе накладной на дефицитную позицию |
| `089` | `aifina.inv.verify_marking_kiz` | `0` | `false` | `read_only` | `sha256:jcs(v1:inv.verify_marking_kiz)` | Контроль кодов Честный ЗНАК (`FBO 00005` vs вывод на `FBS/DBS`) |
| `090` | `aifina.inv.list_rnpt_traceability` | `0` | `false` | `read_only` | `sha256:jcs(v1:inv.list_rnpt_traceability)` | Реестр прослеживаемости РНПТ (Разделы 8–9 НДС vs КНД `1169010`) |
| `091` | `aifina.inv.stage_fsbu28_sheet` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:inv.stage_fsbu28_sheet)` | Сличительная ведомость инвентаризации по ФСБУ 28/2023 |
| `092` | `aifina.inv.post_fsbu28_results` | `2` | `false` | `prepare_commit` | `sha256:jcs(v1:inv.post_fsbu28_results)` | Проведение излишков (`91.01`) и недостач (`94 -> 20/44/73.02/91.02`) |
| `093` | `aifina.inv.ingest_seller_report` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:inv.ingest_seller_report)` | Загрузка отчёта WB / Ozon / Я.Маркет (`BLAKE3 IDEMP-08`, `calamine >= 0.39` в `aifina-parser-sandbox`) |
| `094` | `aifina.inv.post_seller_report` | `2` | `false` | `prepare_commit` | `sha256:jcs(v1:inv.post_seller_report)` | Проведение отчёта селлера (СПП ст. 162 НК, баллы Ozon, `КВО 26 ⊔ КВО 01`) |
| `095` | `aifina.inv.check_eaeu_stat_queue` | `0` | `false` | `read_only` | `sha256:jcs(v1:inv.check_eaeu_stat_queue)` | Контроль продаж в ЕАЭС (выкуп МП `<= 7 дн.` vs статформа ФТС) |
| `096` | `aifina.inv.post_tolling_m15` | `2` | `false` | `prepare_commit` | `sha256:jcs(v1:inv.post_tolling_m15)` | Отражение давальческого сырья по `М-15` (`003.01/003.02` и `10.07`) |

### 2.7 Домен 7: Зарплата, Кадры (ЗУП), НДФЛ и Взносы (`aifina.payroll.*` — `097..112`)

| № | Каноническое имя тула (`Mcp-Name`) | Tier | `ai_forbidden` | Цикл исполнения | `schemaPin` (профиль JCS) | Назначение и целевой агрегат |
|---|---|---|---|---|---|---|
| `097` | `aifina.payroll.list_employments` | `0` | `false` | `read_only` | `sha256:jcs(v1:payroll.list_employments)` | Список договоров `hr_employment` (с k-анонимностью `k >= 3` без прав FLS) |
| `098` | `aifina.payroll.stage_hiring_order` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:payroll.stage_hiring_order)` | Черновик приёма на работу и события подраздела 1.1 `ЕФС-1` |
| `099` | `aifina.payroll.import_timesheet_t13` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:payroll.import_timesheet_t13)` | Загрузка табеля Т-13 (вручную или из `FlexCRM Attendance`) |
| `100` | `aifina.payroll.calc_advance_first_half` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:payroll.calc_advance_first_half)` | Расчёт зарплаты за первую половину месяца с удержанием НДФЛ |
| `101` | `aifina.payroll.calc_monthly_payroll` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:payroll.calc_monthly_payroll)` | Полный расчёт месяца в `pay_calc_register` (`in_period × for_period`) |
| `102` | `aifina.payroll.calc_vacation_pp922` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:payroll.calc_vacation_pp922)` | Средний заработок ПП № 922 с выделением доли РК/СН код `2006` |
| `103` | `aifina.payroll.process_sfr_sedo_eln` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:payroll.process_sfr_sedo_eln)` | Расчёт больничного ЭЛН СЭДО СФР (первые 3 дня за счёт работодателя) |
| `104` | `aifina.payroll.calculate_ndfl_5tier` | `0` | `false` | `read_only` | `sha256:jcs(v1:payroll.calculate_ndfl_5tier)` | Проверка кассового НДФЛ (`13..22%`, РК/СН `13..15%`, вычеты `450k ₽`) |
| `105` | `aifina.payroll.calculate_rsv_msp` | `0` | `false` | `read_only` | `sha256:jcs(v1:payroll.calculate_rsv_msp)` | Расчёт взносов (`1.5 МРОТ` МСП № 4125-р, ИТ `15%/7.6%`, ЕИО МРОТ, `69.11`) |
| `106` | `aifina.payroll.verify_fssp_waterfall` | `0` | `false` | `read_only` | `sha256:jcs(v1:payroll.verify_fssp_waterfall)` | Контроль лимитов удержаний ст. 99/101/111 229-ФЗ и ст. 137 ТК РФ |
| `107` | `aifina.payroll.post_payroll_summary` | `2` | `false` | `prepare_commit` | `sha256:jcs(v1:payroll.post_payroll_summary)` | Проведение начислений зарплаты и взносов (`is_sensitive = true`) |
| `108` | `aifina.payroll.accrue_vacation_96_01` | `2` | `false` | `prepare_commit` | `sha256:jcs(v1:payroll.accrue_vacation_96_01)` | Начисление оценочного обязательства по отпускам на счёте `96.01` |
| `109` | `aifina.payroll.generate_6ndfl_xml` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:payroll.generate_6ndfl_xml)` | Формирование расчёта `6-НДФЛ` (`КНД 1151100`) с разбивкой по КБК |
| `110` | `aifina.payroll.generate_rsv_xml` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:payroll.generate_rsv_xml)` | Формирование `РСВ` v5.08 (`КНД 1151111` с Приложением 3.1) |
| `111` | `aifina.payroll.generate_efs1_xml` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:payroll.generate_efs1_xml)` | Формирование сведений `ЕФС-1` для СФР |
| `112` | `aifina.payroll.audit_pii_retention` | `0` | `false` | `read_only` | `sha256:jcs(v1:payroll.audit_pii_retention)` | Проверка сроков хранения `hr_pii_vault` (`50/75` лет 125-ФЗ vs 152-ФЗ) |

### 2.8 Домен 8: СКД 2.0, Закрытие месяца, `What-If`, Юр. RAG и Миграция (`aifina.skd_close.*` — `113..128`)

Инструменты `113..116` являются **4 постоянными якорными тулами**, всегда присутствующими в срезе `Progressive Tool Disclosure` любого хода.

| № | Каноническое имя тула (`Mcp-Name`) | Tier | `ai_forbidden` | Цикл исполнения | `schemaPin` (профиль JCS) | Назначение и целевой агрегат |
|---|---|---|---|---|---|---|
| `113` | `aifina.skd_close.semantic_query_describe` | `0` | `false` | `read_only` | `sha256:jcs(v1:skd_close.semantic_query_describe)` | **[Якорь 1]** Каталог мер, измерений и прав `SemanticQuery` |
| `114` | `aifina.skd_close.semantic_query_execute` | `0` | `false` | `read_only` | `sha256:jcs(v1:skd_close.semantic_query_execute)` | **[Якорь 2]** Выполнение аналитического запроса с `SemanticTrace` (`NumberSlot`) |
| `115` | `aifina.skd_close.explain_tax_calculation` | `0` | `false` | `read_only` | `sha256:jcs(v1:skd_close.explain_tax_calculation)` | **[Якорь 3]** Пошаговая трасса `CalculationTrace` со ссылками на нормы `.atcp` |
| `116` | `aifina.skd_close.expand_tool_domain` | `0` | `false` | `read_only` | `sha256:jcs(v1:skd_close.expand_tool_domain)` | **[Якорь 4]** Явный дозапрос инструментов смежного учётного домена |
| `117` | `aifina.skd_close.run_month_checks_36` | `0` | `false` | `read_only` | `sha256:jcs(v1:skd_close.run_month_checks_36)` | Запуск всех `36` детерминированных проверок `MC-01..MC-36` (`0` токенов LLM) |
| `118` | `aifina.skd_close.preview_month_close_osv` | `0` | `false` | `read_only` | `sha256:jcs(v1:skd_close.preview_month_close_osv)` | Симуляция `MonthCloseDAG` (`Stage 0..11`) с таблицей «ОСВ до / ОСВ после» |
| `119` | `aifina.skd_close.execute_soft_close` | `2` | `false` | `prepare_commit` | `sha256:jcs(v1:skd_close.execute_soft_close)` | Идемпотентное проведение `MonthCloseDAG` и перевод периода в `SOFT_CLOSED` |
| `120` | `aifina.skd_close.execute_hard_close` | `2` | `false` | `prepare_commit` | `sha256:jcs(v1:skd_close.execute_hard_close)` | Перевод периода в `HARD_CLOSED` (проверка `0` записей в `finbridge_quarantine`) |
| `121` | `aifina.skd_close.generate_bfo_fsbu4` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:skd_close.generate_bfo_fsbu4)` | Сборка годовой БФО по ФСБУ 4/2023 (`КНД 0710099` XSD `5.11` + `PDF417`) |
| `122` | `aifina.skd_close.seal_bfo_period` | `2` | `true` | `blocked_ai` | `sha256:jcs(v1:skd_close.seal_bfo_period)` | Необратимая печать годового баланса `BFO_APPROVED_SEALED` (только человек) |
| `123` | `aifina.skd_close.simulate_what_if` | `0` | `false` | `read_only` | `sha256:jcs(v1:skd_close.simulate_what_if)` | Эфемерный CoW-прогон `ScenarioSandboxEngine` (шок ФОТ/цен/налоговых режимов) |
| `124` | `aifina.skd_close.search_legal_rag_r0` | `0` | `false` | `read_only` | `sha256:jcs(v1:skd_close.search_legal_rag_r0)` | Битемпоральный поиск НПА в `KnowKit R0/R1/R2` под защитой `R0SubstringGuard` |
| `125` | `aifina.skd_close.export_osv_xlsx` | `0` | `false` | `read_only` | `sha256:jcs(v1:skd_close.export_osv_xlsx)` | Потоковая выгрузка ОСВ/карточки через `rust_xlsxwriter >= 0.105` (`mcp://axioma/exports/{id}`) |
| `126` | `aifina.skd_close.unpack_1c_afmig` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:skd_close.unpack_1c_afmig)` | Распаковка выгрузки `AiFina_Extractor.epf` в `aifina-parser-sandbox` и запуск `AiCoaMapper` |
| `127` | `aifina.skd_close.verify_1c_3gate` | `0` | `false` | `read_only` | `sha256:jcs(v1:skd_close.verify_1c_3gate)` | 3-Gate сверка `INV-MIG-3` в `crates/aifina-migration` (`mig_3gate_recon.rs`, PG 19 `ROLLUP/CUBE`) |
| `128` | `aifina.skd_close.stage_studio_ir_patch` | `1` | `false` | `prepare_commit` | `sha256:jcs(v1:skd_close.stage_studio_ir_patch)` | Применение патча `StudioVibeAgent` строго в песочницу `OverlaySandbox` (`is_sandbox = 1`) |

---

## 3. Федеративные инструменты `aifina.federation.*` для `FlexCRM` (`ADR-067`)

В `FlexCRM` (`CanonicalToolRegistry.php`) JCS-манифест `pinnedMcpTools()` **физически отсекает все 128 внутренних тулов `aifina.<domain>.*` от общего CRM-ассистента**, публикуя для менеджеров продаж и межсистемного `ScenarioRunner` ровно **6 изолированных фасадов**. Каждый вызов аутентифицируется `X-Flex-Sibling-Token` (`45s`) и исполняется строго под правами `PDP.can()` самого сотрудника CRM (запрет `superuser`-делегирования, защита от `Confused Deputy`):

| Код | Каноническое имя тула (`Mcp-Name`) | Tier | Цикл исполнения | Политика блокировки мутаций ГК из CRM-бота |
|---|---|---|---|---|
| `F01` | `aifina.federation.get_deal_settlement_status` | `0` | `read_only` | Чтение статуса оплаты счёта, авансов У.Е. `ADVANCE_LOCK` и дебиторки по `dealUuid` |
| `F02` | `aifina.federation.list_counterparty_acts_and_upd` | `0` | `read_only` | Список выставленных счетов и статусов подписания УПД `5.03` в ЭДО (без чувствительных проводок) |
| `F03` | `aifina.federation.check_counterparty_compliance_54_1` | `0` | `read_only` | Выдача светофора ст. 54.1 НК РФ (`GREEN / YELLOW / RED`) и блокировок ст. 76 НК для карточки клиента CRM |
| `F04` | `aifina.federation.reserve_deal_stock_soft` | `1` | `prepare_commit` | Мягкое резервирование свободного остатка склада под выигранную сделку (`0` проводок в `fin_journal_entry`) |
| `F05` | `aifina.federation.release_deal_stock_soft` | `1` | `prepare_commit` | Компенсирующее снятие мягкого резерва при откате межсистемной саги `ScenarioRunner` |
| `F06` | `aifina.federation.propose_deal_closing_request` | `1` | `prepare_commit` | Создаёт исключительно **безопасный черновик** счёта / УПД в очереди Главбуха (`doc_draft_entry`); прямая проводка в ГК из CRM-бота невозможна |

---

## 4. Локальный IDE-сервер `aifina-dev-mcp` (`12` тулов + `4` ресурса), `crates/aifina-cli` и `AiFina AgentBench` (`v2/03 §5`, `ADR-059`)

Сервер **`aifina-dev-mcp`** (запускается командой **`aifina mcp dev`** поверх `rmcp >= 3.12.1` `transport-io`, stdio без авторизации) предназначен исключительно для локальной среды разработчика и ИИ-агентов IDE и удерживает число активных примитивов строго ниже порога деградации внимания (`12 + 4 = 16 < 20`). В комплекте поставляются `llms.txt` (`<= 50 000` симв.), `llms-full.txt`, `.md` суффиксы, `/.well-known/api-catalog` (RFC 9727), пакеты `SKILL.md` и автогенерация `AGENTS.md` + `CLAUDE.md` (`@AGENTS.md`) командой `aifina init`.

### 4.1 Четыре канонических ресурса (`resources/read`)

| Код | URI шаблона ресурса | Источник данных (`0` рассинхрона с `Cargo.lock`) |
|---|---|---|
| `R01` | `aifina://sdk/docs/{topic}` | Документация, `llms.txt`, `SKILL.md` и компилируемые примеры из подключённой версии `crates/aifina-*` |
| `R02` | `aifina://core/catalog-and-slots` | Справочник сущностей 9 Core SDK, слотов Управляемых форм 2.0 (`UiSchemaV2`), `allowedParents`/`allowedChildren` и WIT-контрактов |
| `R03` | `aifina://workspace/ir-snapshot` | Текущие `studio/*.aifina.yaml`, `AxiomaIrBundle` v2.0 и реестр `ir_keys.json` разрабатываемого пакета |
| `R04` | `aifina://playground/last-error` | Последний RFC 9457 (`+ hint`), отказ `DecisionTrace`, невязка проводки или трасса WASM-хука из `aifina dev` |

### 4.2 Двенадцать канонических инструментов `aifina-dev-mcp` (`tools/call`, `< 20`)

| Код | Имя тула (`Mcp-Name`) | Назначение и вызываемый верификатор (`v2/03 §5`) |
|---|---|---|
| `D01` | `aifina_search_docs` | Поиск по локальной документации SDK, спецификациям `UiSchemaV2`, WIT и `SKILL.md` |
| `D02` | `aifina_get_schema` | Выдача канонической JSON Schema 2020-12 (OpenAPI 3.1, Studio YAML, `UiSchemaV2`, `.atcp` v2, `additionalProperties: false`) |
| `D03` | `aifina_inspect_sdk` | Инспекция крейтов 9 Core + 5 Platform SDK, префиксных ULID, слотов `aifina-studio` и доступных WIT-портов |
| `D04` | `aifina_plan_extension` | Генерация плана расширения L1 (Studio YAML + `cst_module_link`) / L2A (WASM hook) / L2B (Webhook App) без monkey-patching |
| `D05` | `aifina_validate_studio_yaml` | Статическая проверка `studio/*.aifina.yaml` (`cst_record`, `cst_module_link`, Google CEL, RFC 9457 + `hint`) |
| `D06` | `aifina_validate_ui_schema` | Валидация JSON-схемы Управляемых форм 2.0 (`allowedParents`/`allowedChildren`, бюджет `<= 9` секций, `0` `number` для денег) |
| `D07` | `aifina_validate_wit` | Проверка совместимости `.wasm` (Rust `wasm32-wasip2` / Javy) с `contracts/wit/aifina-{tax,docs}.wit`, квотами Fuel/RAM/Epoch и размером бандла |
| `D08` | `aifina_check_double_entry` | Статическая и прогонная проверка двойной записи (`ΣДт == ΣКт`, `fin_entry_seal`, `MoneyAllocation`) |
| `D09` | `aifina_run_tests` | Запуск реального `.wasm` и контрактных тестов на локальном SQLite (`aifina-store-sqlite`), вывод `instructionCount`, `memoryUsageKiB`, `moduleSizeKiB` |
| `D10` | `aifina_replay_hook` | Точный воспроизводимый replay снимка документа (`doc_01J...`), версий `.atcp`, WASM-хуков и курсов валют |
| `D11` | `aifina_explain_error` | Расшифровка любого RFC 9457 кода `aifina.*`, `DecisionRef` или ошибки `aifina-ci` с точным планом исправления (`hint`) |
| `D12` | `aifina_generate_fixture` | Генерация детерминированной Poka-Yoke тестовой фикстуры (`PrefixedUlid`, строковый `Money`, `BusinessDate`, `QtyScaled11`) |

### 4.3 Единый Rust CLI `crates/aifina-cli` (`aifina`) и бенчмарк `AiFina AgentBench`

- **Команды `crates/aifina-cli` (`aifina`):** `aifina init` (генерирует `AGENTS.md` + `CLAUDE.md`), `aifina add page`, `aifina add hook`, `aifina dev` (локальный `aifina-store-sqlite` + live-reload + инспектор), `aifina check --json` (**SLA `<= 2 с`**: WIT + UI Schema + OpenAPI + scopes + размер бандла), `aifina test` (реальный `.wasm` + нулевой баланс + метрики ресурсов), `aifina replay <doc_id>`, `aifina inspect sdk`, `aifina pack`, `aifina publish`, `aifina upgrade <from> <to> --explain`, `aifina mcp dev`.
- **Эталонный бенчмарк `AiFina AgentBench` (`P8.6`):** автоматический прогон типовых задач L1/L2/L3 (добавить поле + слот Управляемой формы 2.0 + `cst_module_link`, написать WASM-хук проведения `aifina:docs@1.0.0`, собрать отчёт СКД) с замером `first_pass_rate` и числа шагов исправления.

---

## 5. Шесть компенсируемых саг `ScenarioRunner` (`ADR-064`)

Все саги исполняются детерминированным движком `ScenarioRunner` (`crates/aifina-api`, `<= 64` шагов, ациклический DAG; включение любого тула с `ai_forbidden = true` отклоняется компилятором саги) с кросс-языковым 5-полевым ключом идемпотентности каждого шага (`JCS-05`), формирующим раздельные ключи прямого хода **`K_exec` (`phase = "execute"`)** и компенсации **`K_comp` (`phase = "compensate"`)**:
`stepIdempotencyKey = "agt_step_" + sha256Hex(utf8.encode(Rfc8785Jcs({"phase": phase, "run_id": runId, "scenario_id": scenarioId, "spec_rev": "v1", "step_id": stepId})))`.
Каждый шаг в `AxiomaIR` явно объявляет семантику **`stepSemantics: "compensable" | "pivot" | "retriable"`** (после необратимого шага `pivot` допускаются только идемпотентно дожимаемые шаги `retriable`). Откат **никогда не выполняет `DELETE`**: проведённые записи компенсируются строго через `aifina_gl_reverse_entry_red_storno` по политике **`compensationPeriodPolicy = "same_or_next_open_period"`** (если исходный период успел закрыться `HARD_CLOSED` до отката саги, `ReclassDateRouter` проводит компенсацию на дату `max(origin_date, first_open_period)`), а черновики и резервы переводятся в `voided_by_saga` с записью tombstone-квитанции в `agt_idempotency_records`.

```mermaid
sequenceDiagram
    autonumber
    participant CRM as "FlexCRM ScenarioRunner (PHP 8.6)"
    participant MCP as "AiFina POST /mcp/v1 (Rust aifina-api + rmcp)"
    participant INV as "crates/aifina-stock + doc_draft_entry"
    participant GL as "Очередь Главбуха (Tier 2 HITL)"

    CRM->>MCP: "Step 1: aifina.federation.check_counterparty_compliance_54_1"
    MCP-->>CRM: "GREEN (score = 88)"
    CRM->>MCP: "Step 2: aifina.federation.reserve_deal_stock_soft (agt_step_...)"
    MCP->>INV: "Мягкий резерв партий под сделку"
    CRM->>MCP: "Step 3: aifina.federation.propose_deal_closing_request (agt_step_...)"
    alt "Успех: черновик Счёта QR ST00012 + УПД 5.03 создан"
        MCP->>GL: "Карточка превью в очереди Главбуха + PDF в Vaulter"
        MCP-->>CRM: "completed (invoiceDraftId: doc_01J...)"
    else "Сбой на шаге CRM (отмена сделки / сбой фискализации)"
        CRM->>MCP: "Compensate Step 3 -> void_primary_draft (tombstone)"
        CRM->>MCP: "Compensate Step 2 -> aifina.federation.release_deal_stock_soft"
    end
```

| Код | Идентификатор саги (`scenario_id`) | Контур | Цепочка прямых шагов (`execute`) | Цепочка строгих append-only компенсаций (`compensate`) |
|---|---|---|---|---|
| `S01` | `flexcrm_deal_won_to_aifina_invoice` | Межсистемная (`PHP 8.6 <-> Rust 1.99.1+`) | `check_counterparty_compliance_54_1` -> `reserve_deal_stock_soft` -> `propose_deal_closing_request` -> `render_typst_print` | `void_primary_draft` + `release_deal_stock_soft` + запись tombstone против опоздавшего повтора |
| `S02` | `edo_incoming_upd_processing` | Внутренняя (`AiFina`) | `validate_mchd_003` -> `check_counterparty_54_1` -> `link_edo_to_scan_dedup` / `stage_primary_draft` -> `post_primary_doc` (HITL / Tier 3) -> `lock_archive_dossier` | `reverse_entry_red_storno` + `void_primary_draft` + отправка `send_us_clarification` (`2999`) при расхождении |
| `S03` | `month_close_assisted_saga` | Внутренняя (`AiFina`) | `run_month_checks_36` -> `post_depreciation_batch` -> `post_fx_revaluation` -> `commit_settlement_alloc` -> `calculate_profit_pbu18` -> `execute_soft_close` | Обратный обход проведённых этапов `MonthCloseDAG` через `reverse_entry_red_storno` и возврат статуса `OPEN` |
| `S04` | `onec_migration_cutover_saga` | Внутренняя (`aifina-migration` + `aifina-parser-sandbox`) | `unpack_1c_afmig` -> `stage_opening_balance_000` -> `post_opening_balance_000` -> `verify_1c_3gate` (`INV-MIG-3`) | Пакетное красное сторно входящих остатков счёта `000` (`reverse_entry_red_storno`) без мутации справочников |
| `S05` | `voice_owner_briefing_and_action` | Внутренняя (`Loqum` + `AiFina`) | `semantic_query_execute` (`OwnerCockpit`) -> `forecast_cash_gaps` -> `create_payment_request` -> `generate_sbp_invoice_qr` | Аннулирование черновика казначейской заявки (`status = 'VOIDED_BY_SAGA'`); списание денег закрыто `ai_forbidden` |
| `S06` | `ens_reconciliation_and_demand_response_saga` | Внутренняя (`AiFina` + `packs/ru/connector`) | `get_ens_saldo_6890` -> `reconcile_ens_4pass` -> `stage_enp_notification` / `stage_vat_demand_reply` -> `build_art93_package` -> `prepare_tks_container` | `void_return_draft` и сброс неподписанного транспортного контейнера (отправка в ФНС требует человека `060`) |
