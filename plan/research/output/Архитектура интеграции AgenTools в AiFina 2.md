# Единая каноническая архитектура интеграции протокола и SDK AgenTools в платформу AiFina 2.0 и экосистему Axioma

Единым транзакционным AI- и MCP-хребтом платформы AiFina 2.0 и базового erp-sdk назначается связка приватного протокола package:agentools/agentools.dart (spec/v1, уровень конформности **L3**, **213/213 векторов**) [AGENTOOLS CORE], транспортного адаптера package:agentools_mcp_dart поверх mcp_dart: ^2.4.4 (стандарт **MCP 2026-07-28**) [AGENTOOLS CORE]1 и промышленного моста package:axioma_agentools [UPSTREAM PR], заменяющего неотслеживаемый прототип erp-sdk/packages/agentools_bridge (INT-002 branch B, уровень L1). Эта консолидация ликвидирует параллельные несовместимые реализации подтверждений и реестров инструментов в axioma_assistant и axioma_mcp [EXISTING ERP-SDK], устраняет конфликт нативных биндингов sqlite3: ^2.9.0 против требуемого в erp-sdk sqlite3: ^3.5.0 и вторую базу BridgeDatabase4, а также обеспечивает побайтовую совместимость по канонизации **RFC 8785 (JCS)** между рантаймами **Dart 3.13/3.14** (AiFina, AiResto) и **PHP 8.6 / Laravel 13.44** (FlexCRM, Edufy)6.

Архитектура покрывает все три контура платформы при строгом соблюдении доменных инвариантов INV-ASSIST-1..7: (1) клиентский продуктовый контур собственника и бухгалтера с криптографически связанным двухфазным циклом prepare → edit → approve/reject → commit и линейными компенсируемыми сагами ScenarioRunner (до 64 шагов, обратная компенсация строго через «красное сторно» по п. 22 ФСБУ 27/2021)9; (2) контур ИИ-конструктора AiFina Studio и axioma_dev_mcp с превью диффа AxiomaIR, журналом отката ActionJournal и детерминированной автогенерацией 4-строчных ToolDescriptor для пользовательских и сторонних сущностей [NEW IN AIFINA]; (3) федеративный межпродуктовый контур экосистемы Axioma поверх безсессионного (stateless) транспорта **MCP 2026-07-28**10 и единого хранилища axioma_data (Standalone SQLite WAL ^3.5.0 и облачный/On-Prem **PostgreSQL 19.0** от 19.11.2026 с ENABLE + FORCE ROW LEVEL SECURITY)13.

## 1. Консолидация стека: AgenTools (L1–L3) как единое ядро вместо дублирования в axioma_assistant/mcp

### Разделение ответственности пакетов и ликвидация дублирования

Текущая раздвоенность между основным workspace erp-sdk (axioma_mcp + axioma_assistant) и изолированным прототипом erp-sdk/packages/agentools_bridge порождает расщепление состояния: кастомные структуры ConfirmationPackage и AssistantPendingActions не вычисляют канонических JCS-отпечатков аргументов и схем, не поддерживают линейные саги ScenarioRunner и несовместимы по проводу с PHP-реализацией agentools/sdk в FlexCRM и Edufy6. Консолидация выстраивает строгую пятислойную иерархию зависимостей без циклических ссылок:

- **package:agentools ([AGENTOOLS CORE], чистый Dart ^3.13.0 / 3.14.1, 0 зависимостей от Flutter и mcp_dart):** владеет нормативной моделью spec/v1 — интерфейсом ToolPort, дескрипторами ToolDescriptor с проверкой регулярного выражения имени ^[a-z][a-z0-9]*(_[a-z0-9]+)+$ (<= 64 символов) и обязательного 4-строчного описания, вычислением DescriptorDigest и ArgumentsFingerprint через RFC 8785 JCS, профилем ActionProfile в _meta["dev.agentools/action"], конечным автоматом ConfirmationService / ConfirmationProtocol (Proposal), оркестратором саг ScenarioRunner, координатором IdempotencyCoordinator, журналом ActionJournal / ActionReducer, SQL-контрактами (SqlEventStore, SqlIdempotencyStore, SqlConfirmationTokenStore) и строго proposal-only контрактом ModelTransport (platform_models.dart)8.

- **package:agentools_mcp_dart ([AGENTOOLS CORE]):** единственный проводной MCP-адаптер (McpDartTransport) поверх mcp_dart: ^2.4.42. Отвечает за проекцию ToolDescriptor в схемы JSON Schema 2020-12, маппинг ToolAnnotations и _meta["dev.agentools/action"], валидацию заголовков маршрутизации MCP 2026-07-28 (MCP-Protocol-Version, Mcp-Method, Mcp-Name), обслуживание server/discover и упаковку двухфазных пауз подтверждения в конверты Multi Round-Trip Requests (resultType: "input_required")11.

- **package:axioma_agentools ([UPSTREAM PR] в основной workspace erp-sdk, замена agentools_bridge):** промышленный мост уровня **L3** (declared_level: L3, spec_rev: v1). Реализует персистентные сторы поверх единого axioma_data, полностью stateless координатор AxiomaToolCoordinator, авторизатор коммита PdpCommitAuthorizer поверх axioma_authz, транзакционный адаптер CommandBusToolPort (объединяющий IdempotencyCoordinator с cmd_receipt в одной ACID-транзакции), генератор предметных превью StructuredDiffPreviewBuilder и биллинговый транспорт ControLlmModelTransport.

- **package:axioma_mcp ([EXISTING ERP-SDK], рефакторинг до тонкого транспортного фасада):** монтирует HTTP-эндпоинт /mcp (Streamable HTTP) и локальный stdio-сервер для внешних IDE/агентов (Claude Desktop, Cursor, Antigravity, axioma_dev_mcp) исключительно через McpDartTransport (McpProtocol.stable для dual-era клиентов и McpProtocol.require2026 для межсерверной федерации Axioma)3. Дублирующий HostMcpRegistry удаляется.

- **package:axioma_assistant ([EXISTING ERP-SDK] + [NEW IN AIFINA]):** продуктовый слой оркестрации диалога, изоляции недоверенного контекста первичных документов, карточек подтверждения UI (Verifiable Action Cards поверх редьюсера ActionReducer) и доменных правил INV-ASSIST-1..720. Собственные таблицы AssistantPendingActions и класс ConfirmationPackage удаляются.

Фрагмент кода

classDiagram
    direction TB
    class ToolPort {
        <<interface>>
        +call(String tool, Map~String,dynamic~ arguments, String idempotencyKey) Future~ToolExecutionResult~
    }
    class ToolDescriptor {
        +String name
        +String descriptionFourLines
        +Map~String,dynamic~ inputSchema
        +ToolAnnotations annotations
        +ActionProfile actionProfile
    }
    class ConfirmationService {
        +prepare(ToolDescriptor desc, Map~String,dynamic~ args, String principal) Future~Proposal~
        +edit(String proposalId, Map~String,dynamic~ newArgs, String principal) Future~Proposal~
        +reject(String proposalId, String principal, String reason) Future~void~
        +commit(String proposalId, String token, String principal) Future~ToolExecutionResult~
    }
    class ScenarioRunner {
        +run(ScenarioDoc doc, Map~String,dynamic~ input, String? idempotencyKey) Future~ScenarioOutcome~
        +runWithId(ScenarioDoc doc, Map~String,dynamic~ input, String runId) Future~ScenarioOutcome~
    }
    class ModelTransport {
        <<interface>>
        +complete(ModelRequest request) Future~ModelResponse~
        +stream(ModelRequest request) Stream~ModelEvent~
    }
    class McpDartTransport {
        +McpProtocol protocolProfile
        +serveToolCatalog(List~ToolDescriptor~ tools) void
        +handleStatelessRpc(Map~String,dynamic~ rpcPayload, Map~String,String~ headers) Future~Map~
    }
    class AxiomaToolCoordinator {
        +AxiomaSqlConfirmationTokenStore tokenStore
        +AxiomaSqlIdempotencyStore idempotencyStore
        +AxiomaSqlEventStore eventStore
        +PdpCommitAuthorizer commitAuthorizer
        +CommandBusToolPort toolPort
    }
    class CommandBusToolPort {
        +CommandBus commandBus
        +AxiomaUnitOfWork unitOfWork
        +StructuredDiffPreviewBuilder previewBuilder
    }
    class PdpCommitAuthorizer {
        +AxiomaAuthzPdp pdp
        +PeriodLockService periodGuard
        +authorizeCommit(Proposal proposal, String committerId, TxContext tx) Future~AuthzDecision~
    }
    class AxiomaAssistantFacade {
        +AxiomaToolCoordinator coordinator
        +ScenarioRunner scenarioRunner
        +ModelTransport modelTransport
        +ActionReducer journalReducer
    }

    CommandBusToolPort ..|> ToolPort : implements
    AxiomaToolCoordinator --> ConfirmationService : orchestrates
    AxiomaToolCoordinator --> CommandBusToolPort : dispatches
    AxiomaToolCoordinator --> PdpCommitAuthorizer : enforces at commit
    AxiomaToolCoordinator --> ToolDescriptor : validates digest
    McpDartTransport --> AxiomaToolCoordinator : routes MCP 2026-07-28
    AxiomaAssistantFacade --> AxiomaToolCoordinator : prepares and commits
    AxiomaAssistantFacade --> ScenarioRunner : runs sagas
    AxiomaAssistantFacade --> ModelTransport : proposal-only calls
    ScenarioRunner --> AxiomaToolCoordinator : executes steps

| **Существующий артефакт (erp-sdk)** | **Пакет-источник** | **Статус миграции** | **Каноническая замена в едином стеке** | **Маркировка** |
| --- | --- | --- | --- | --- |
| BridgeDatabase, DriftEventLog, DriftIdempotencyStore, DriftSessionStore | agentools_bridge (untracked) | **УДАЛЯЕТСЯ** | Таблицы agt_* внутри axioma_data (AxiomaSqlEventStore, AxiomaSqlIdempotencyStore, AxiomaSqlConfirmationTokenStore) | [UPSTREAM PR] |
| ErpToolCoordinator (_pendingToken, _invalidatedTokens, 'Create order') | agentools_bridge (untracked) | **ЗАМЕНЯЕТСЯ** | Полностью stateless AxiomaToolCoordinator + StructuredDiffPreviewBuilder в package:axioma_agentools | [UPSTREAM PR] |
| voice_order_orchestrator.dart, menu_order_store | agentools_bridge (untracked) | **ПЕРЕНОСИТСЯ В ПРОДУКТ** | Выносится из erp-sdk в продуктовый пакет airesto_pos_voice (ядро erp-sdk остаётся на 100% продуктово-нейтральным) | [UPSTREAM PR] |
| HostMcpRegistry | axioma_mcp | **ЗАМЕНЯЕТСЯ ФАСАДОМ** | AxiomaToolCatalog (List<ToolDescriptor> с DescriptorDigest) + McpDartTransport (package:agentools_mcp_dart) | [EXISTING ERP-SDK] |
| ConfirmationPackage | axioma_assistant | **УДАЛЯЕТСЯ** | Proposal (package:agentools) с типизированным Proposal.preview (StructuredDiffPreview) | [AGENTOOLS CORE] |
| AssistantPendingActions (таблица и стор) | axioma_assistant | **УДАЛЯЕТСЯ** | Таблица agt_confirmation_tokens (AxiomaSqlConfirmationTokenStore) + проекция ActionReducer из agt_events | [UPSTREAM PR] |
| Кастомный аудит-лог вызовов ассистента | axioma_assistant | **УДАЛЯЕТСЯ** | ActionJournal поверх AxiomaSqlEventStore (agt_events с JCS SHA-256 и лимитом 1 024 байт на строковые поля аудита) | [AGENTOOLS CORE] |
| Прямые HTTP-вызовы LLM из хендлеров axioma_assistant | axioma_assistant | **ЗАМЕНЯЕТСЯ** | Строго proposal-only ModelTransport (ControLlmModelTransport для облака и LocalOpenAiCompatibleModelTransport для On-Prem/Standalone) | [NEW IN AIFINA] |

### Инженерный и SOTA-бенчмарк 2026 года: почему AgenTools L3 превосходит рантайм-паузы агентных фреймворков

В индустриальном ландшафте 2026 года (таксономия **OWASP Top 10 for Agentic Applications 2026** ASI01–ASI10 и стандарт **MCP 2026-07-28**) стандартные механизмы Human-in-the-Loop в популярных агентных SDK оставляют четыре структурных зазора безопасности: отсутствие криптографической привязки решения к конкретному субъекту (*«одобряет тот, кто оказался у экрана»*), уязвимость к подделке карточки подтверждения текстом самой модели (*Dialog Forging / Lies-in-the-Loop*), уязвимость **TOCTOU** (ASI03: проверка прав в начале графа при их отзыве до коммита) и дрейф схемы/ревизии объекта во время ожидания20.

| **Критерий промышленной надёжности (на 12.2026)** | **LangGraph interrupt() + Checkpointer** | **OpenAI Agents SDK (needsApproval) / Claude canUseTool** | **Salesforce Agentforce Actions** | **Чистый MCP 2026-07-28 MRTR (InputRequiredResult)** | **AgenTools L3 + axioma_agentools** |
| --- | --- | --- | --- | --- | --- |
| **Криптографическое связывание токена с (principal, argsFingerprint, descriptorDigest, resourceRevision)** | Нет (состояние живёт в сериализованном графе потока)21 | Нет (решение хранится в эфемерном состоянии рана или колбэке)21 | Частично (ролевые политики; исследование Noma Security *ForcedLeak* в 2025 г. показало риск обхода без гейта на Web-to-Lead инъекции)24 | Опционально (требует ручной AEAD/HMAC-защиты requestState на стороне разработчика сервера)12 | **Обязательный закон протокола L2/L3:** подмена 1 байта аргументов или схемы выбрасывает DescriptorDrift / mismatch |
| **Защита от *****Lies-in-the-Loop***** (Dialog Forging, OWASP ASI09)** | Уязвим, если UI рендерит текстовый summary от LLM20 | Уязвим при отображении сырых аргументов или текста агента20 | Зависит от ручной конфигурации шаблона Action | В форме elicitation поле message не привязано стандартом к ground-truth диффу БД12 | **Защита по дизайну:** Proposal.preview строится детерминированным dry-run ядра (CommandBus.simulate), а не LLM20 |
| **Защита от TOCTOU (ASI03) в момент commit** | Нет встроенной повторной авторизации при resume21 | Нет встроенного PDP-хука при возобновлении сохранённого рана21 | Проверяется на уровне активной сессии пользователя | Документация безопасности фиксирует: ответ accept не заменяет решение PDP23 | **Встроено:** PermissionCommitAuthorizer повторно вызывает axioma_authz и проверяет замок периода внутри транзакции commit |
| **Режим edit с неизменяемой цепочкой правок (predecessor -> successor)** | Мутация state в памяти чекпоинтера без крипто-цепочки версий21 | Модификация входа в canUseTool без нормативного журнала версий21 | Нет стандартного протокола версионирования правок предложения | Требует нового цикла InputRequiredResult без встроенного аудита диффа | **Встроено:** ConfirmationProtocol.edit инвалидирует старый токен, выпускает successor и пишет дифф в ConfirmationJournalSupport |
| **Саги с детерминированной компенсацией без Тьюринг-полного хаоса** | Произвольный Python/TS граф (риск циклов и ошибок реплея)27 | Цикл агента управляется самой LLM (вероятностный граф) | Плейбуки Flow/Apex без кросс-языковой JCS-идемпотентности28 | Протокол MCP не оркестрирует саги и обратные компенсации | **Встроено:** линейный ScenarioRunner (<= 64 шагов, when, input_map, обратный compensate по JCS-ключам) |
| **Кросс-рантаймовая конформность (PHP 8.6 ↔ Dart 3.14)** | Только Python / JS | Python / TS | Проприетарное облако Salesforce | Проводной JSON-RPC совместим, но нет единой семантики идемпотентности и журнала | **213/213 общих векторов конформности (L1+L2+L3)** + оракул jcs-parity.json + отторжение 51 мутанта |

### Отображение AgenTools на безсессионный стандарт MCP 2026-07-28

Ревизия **MCP 2026-07-28** полностью удалила рукопожатие initialize и заголовок Mcp-Session-Id, переведя протокол на stateless-архитектуру с передачей версии и возможностей клиента в каждом запросе через _meta (io.modelcontextprotocol/protocolVersion, io.modelcontextprotocol/clientCapabilities) и обязательные HTTP-заголовки MCP-Protocol-Version: 2026-07-28, Mcp-Method и Mcp-Name10. Грамматика ключей _meta в MCP 2026-07-28 резервирует только префиксы со вторым сегментом modelcontextprotocol или mcp, поэтому нормативный ключ AgenTools _meta["dev.agentools/action"] полностью валиден в схеме 2026-07-2811.

Поскольку стандарт MCP 2026-07-28 прямо определяет ToolAnnotations (readOnlyHint, destructiveHint, idempotentHint, openWorldHint) как недоверенные подсказки, если сервер не верифицирован29, McpDartTransport синхронно публикует оба слоя: ToolAnnotations для корректного UX во внешних клиентах (Claude Desktop, Cursor, Antigravity)31 и _meta["dev.agentools/action"] как серверный принудительный контракт. Двухфазный цикл prepare → edit/approve/reject → commit отображается на stateless HTTP вызовы MCP 2026-07-28 в двух детерминированных режимах согласно io.modelcontextprotocol/clientCapabilities в _meta запроса12:

- **Режим Native MRTR (clientCapabilities включает поддержку форм inputRequests):** при вызове tools/call для инструмента с sideEffect: 'write' | 'irreversible' сервер не исполняет мутацию, а вызывает ConfirmationService.prepare, сохраняет Proposal в agt_confirmation_tokens и возвращает нормативный для MCP 2026-07-28 конверт resultType: "input_required" (InputRequiredResult, разрешённый стандартом на tools/call, prompts/get и resources/read)11. В inputRequests["agentools_confirm"] передаётся схема решения (decision: "approve" | "edit" | "reject", опциональный edited_arguments) и отрендеренный StructuredDiffPreview, а в requestState — зашифрованный ключом сервера AEAD-блоб (XChaCha20-Poly1305 с AAD `org_id |

| principal_id | | tool_name), содержащий (proposalId, proposalVersion, token)[cite: 12, 23]. Когда клиент повторяетtools/callсinputResponsesи байт-в-байт неизменнымrequestState[cite: 12, 33],McpDartTransportпроверяет AEAD-тег, сверяет OAuth 2.1 субъекта (включая проверкуissпо RFC 9207) [cite: 12] сprincipal_idи маршрутизирует вызов вConfirmationService.commit, edit(возвращая новыйinput_requiredсsuccessorверсией) илиreject. 2. **Режим Explicit Handle Fallback (клиент не объявил поддержку интерактивных inputRequests):** вызов мутирующего тула завершается на транспортном уровне с resultType: "complete", а в structuredContentвозвращается детерминированный дескриптор состояния{"status": "confirmation_required", "proposal_id": "...", "proposal_version": 1, "expires_at_ms": ..., "preview": {...}}[cite: 29, 34]. Повторный шаг выполняется через системные инструментыagentools_commit_proposal, agentools_edit_proposalиagentools_reject_proposalлибо через out-of-band подтверждение в доверенном UI AiFina [cite: 20, 23]. Во всех ответахserver/discoverиtools/listпринудительно выставляются обязательные для MCP2026-07-28поля кэшированияcacheScope: "private"иttlMs: 60000`, исключающие утечку метаданных арендатора через общие кэши12.

### Соблюдение инвариантов INV-ASSIST-1..7 в объединённом стеке

Перевод axioma_assistant на AgenTools закрепляет все семь архитектурных инвариантов на уровне типов и транзакций СУБД. По INV-ASSIST-1 (ai_forbidden = true) операции прямой отправки денег в банк, подписания налоговых деклараций УКЭП, выплаты зарплаты и фискализации чеков исключены из AxiomaToolCatalog, блокируются в PDP до prepare и отвергаются в CommandBus при origin == ActorOrigin.aiProposal. По INV-ASSIST-2 все аналитические и налоговые read-тулы (bi_run_semantic_query, tax_compute_period, gl_query_osv) возвращают суммы в целых минорных единицах (amount_minor в копейках) вместе с массивом структурных ссылок fact_refs (query_hash, snapshot_lsn, cell_id), по которым пост-фильтр axioma_assistant верифицирует каждое число в тексте ответа. По INV-ASSIST-3 извлечённый из счетов и писем текст изолируется в контейнере UntrustedDocumentEnvelope (Provenance Fencing)20, тогда как FrozenActionScope (org_id, разрешённые инструменты, лимит суммы) фиксируется из сессии пользователя до вызова модели. Инварианты INV-ASSIST-4 (обязательное 2-фазное подтверждение write/irreversible), INV-ASSIST-5 (запрет прямого SQL/DDL для модели за счёт proposal-only ModelTransport), INV-ASSIST-6 (повторная авторизация при коммите + PostgreSQL 19 FORCE RLS)15 и INV-ASSIST-7 (неотчуждаемый крипто-журнал agt_events) обеспечиваются непосредственно примитивами AgenTools L3.

## 2. Архитектура промышленного моста axioma_agentools (L3 поверх axioma_data SQLite WAL + PG 19 FORCE RLS)

### Устранение четырёх архитектурных дефектов прототипа agentools_bridge

- **Единый слой хранения axioma_data вместо BridgeDatabase и старого sqlite3:** пакет axioma_agentools [UPSTREAM PR] удаляет отдельную BridgeDatabase и зависимость sqlite3: ^2.9.0. В режиме Standalone/Desktop/Mobile он работает поверх общего AxiomaDatabase с sqlite3: ^3.5.0 (совместимым с веткой 3.5.x–3.9.1, включающей SQLite 3.53.4+ / 3.54.0, нативные build hooks и SQLITE_ENABLE_BATCH_ATOMIC_WRITE) и drift: ^2.35.4 (транзакции BEGIN IMMEDIATE с 2.34.0 и исправления сохранения RETURNING / вложенных транзакций, закрывающие класс блокировок транзакций Drift #3830, зафиксированный в требованиях erp-sdk)4. В режимах Cloud и On-Prem те же контракты работают поверх **PostgreSQL 19**13.

- **Полная stateless-архитектура AxiomaToolCoordinator:** поля памяти _pendingToken и _invalidatedTokens удаляются. Координатор не хранит состояния между HTTP/MCP-вызовами и горизонтально масштабируется за обычным балансировщиком18. Погашение токена выполняется одной атомарной SQL-командой UPDATE agt_confirmation_tokens SET status = 'committed', resolved_at_ms = $now WHERE org_id = $org AND token_hash = $hash AND principal_id = $user AND status = 'pending' AND expires_at_ms > $now RETURNING .... При одновременном нажатии approve в двух вкладках браузера ровно один поток получает строку из RETURNING, а конкурирующий поток получает 0 строк.

- **Удаление ресторанных хардкодов и введение StructuredDiffPreview:** строки 'Create order', ссылки на menu_order_store и voice_order_orchestrator.dart вычищаются из erp-sdk. Вводится типизированный построитель StructuredDiffPreviewBuilder, который на фазах prepare и edit запускает CommandBus.simulate(command, savepoint) внутри SAVEPOINT dry_run с обязательным ROLLBACK TO SAVEPOINT dry_run и формирует предметный дифф до/после: LedgerPostingPreview (дебет/кредит, субконто, суммы в копейках), CatalogMutationDiff, DocumentLinesDiff или AxiomaIrDiff. Доверенный UI карточки подтверждения рендерит параметры исключительно из StructuredDiffPreview, исключая атаки подмены текста подтверждения моделью (*Lies-in-the-Loop*)20.

- **Согласование транзакционной границы IdempotencyCoordinator и CommandBus (cmd_receipt):** чтобы устранить риск падения воркера между коммитом бизнес-транзакции в CommandBus и записью результата в SqlEventStore / SqlIdempotencyStore, все три стора AgenTools принимают дескриптор активной транзакции AxiomaUnitOfWork. Идентификатор команды в ядре детерминированно выводится как cmd_id = uuidv5(AXIOMA_AGENTOOLS_NS, "toolName:$idempotencyKey"). Атомарное погашение токена в agt_confirmation_tokens, повторная проверка прав в PdpCommitAuthorizer, исполнение доменной команды с записью cmd_receipt в CommandStore, добавление события в agt_events и запись финального result_jcs в agt_idempotency выполняются **в одной физической ACID-транзакции** СУБД.

### Полный DDL таблиц agt_* для PostgreSQL 19 (Cloud / On-Prem) с FORCE RLS

В схеме под **PostgreSQL 19** (релиз 19.11.2026) задействуются три профильные возможности этой версии СУБД: (1) атомарная инструкция INSERT INTO agt_idempotency ... ON CONFLICT (org_id, tool_name, idempotency_key) DO SELECT FOR UPDATE RETURNING ... для захвата или чтения квитанции идемпотентности за один round-trip без фиктивного DO UPDATE36; (2) регламентное сжатие высокочастотных таблиц REPACK (CONCURRENTLY) agt_idempotency без блокировки чтения и записи36; (3) чтение своих записей на горячих репликах через WAIT FOR LSN с обязательным TIMEOUT и NO_THROW при построении превью сразу после записи36. Все бюджеты проверяются в байтах UTF-8 через octet_length(...), а мультитенантная изоляция принудительно обеспечивается ENABLE + FORCE ROW LEVEL SECURITY (действующим даже на владельца таблицы) и fail-closed выражением NULLIF(current_setting('axioma.org_id', true), '')::uuid15.

SQL

-- [UPSTREAM PR] Миграция axioma_data (PostgreSQL 19): промышленный контур L3 для axioma_agentools

CREATE TABLE agt_events (
    org_id              UUID        NOT NULL,
    event_seq           BIGINT      GENERATED ALWAYS AS IDENTITY,
    event_id            UUID        NOT NULL,
    stream_id           TEXT        NOT NULL CHECK (octet_length(stream_id) BETWEEN 1 AND 256),
    stream_version      BIGINT      NOT NULL CHECK (stream_version >= 1),
    event_type          TEXT        NOT NULL CHECK (octet_length(event_type) BETWEEN 1 AND 128),
    action_id           TEXT        CHECK (action_id IS NULL OR octet_length(action_id) <= 256),
    proposal_id         TEXT        CHECK (proposal_id IS NULL OR octet_length(proposal_id) <= 256),
    run_id              TEXT        CHECK (run_id IS NULL OR octet_length(run_id) <= 256),
    actor_principal_id  TEXT        NOT NULL CHECK (octet_length(actor_principal_id) BETWEEN 1 AND 1024),
    proposer_id         TEXT        NOT NULL CHECK (octet_length(proposer_id) BETWEEN 1 AND 1024),
    audit_reason        TEXT        CHECK (audit_reason IS NULL OR octet_length(audit_reason) <= 1024),
    payload_jcs         TEXT        NOT NULL CHECK (octet_length(payload_jcs) <= 2097152),
    payload_sha256      CHAR(64)    NOT NULL CHECK (payload_sha256 ~ '^[0-9a-f]{64}$'),
    occurred_at_ms      BIGINT      NOT NULL CHECK (occurred_at_ms > 0),
    PRIMARY KEY (org_id, event_seq),
    UNIQUE (org_id, event_id),
    UNIQUE (org_id, stream_id, stream_version)
);

CREATE INDEX idx_agt_events_org_action ON agt_events (org_id, action_id, event_seq) WHERE action_id IS NOT NULL;
CREATE INDEX idx_agt_events_org_run    ON agt_events (org_id, run_id, event_seq)    WHERE run_id IS NOT NULL;

CREATE OR REPLACE FUNCTION fn_agt_events_forbid_mutation()
RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'AGT_EVENTS_APPEND_ONLY_VIOLATION: mutation of agt_events is forbidden';
END;
$$;

CREATE TRIGGER trg_agt_events_immutable
BEFORE UPDATE OR DELETE OR TRUNCATE ON agt_events
FOR EACH STATEMENT EXECUTE FUNCTION fn_agt_events_forbid_mutation();

ALTER TABLE agt_events ENABLE ROW LEVEL SECURITY;
ALTER TABLE agt_events FORCE ROW LEVEL SECURITY;

CREATE POLICY pol_agt_events_tenant_isolation ON agt_events
    USING (org_id = NULLIF(current_setting('axioma.org_id', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), '')::uuid);


CREATE TABLE agt_idempotency (
    org_id              UUID        NOT NULL,
    tool_name           TEXT        NOT NULL CHECK (tool_name ~ '^[a-z][a-z0-9]*(_[a-z0-9]+)+$' AND octet_length(tool_name) <= 64),
    idempotency_key     TEXT        NOT NULL CHECK (octet_length(idempotency_key) BETWEEN 1 AND 256),
    args_fingerprint    CHAR(64)    NOT NULL CHECK (args_fingerprint ~ '^[0-9a-f]{64}$'),
    descriptor_digest   CHAR(64)    NOT NULL CHECK (descriptor_digest ~ '^[0-9a-f]{64}$'),
    status              TEXT        NOT NULL CHECK (status IN ('in_flight', 'completed_ok', 'completed_err')),
    cmd_id              UUID,
    result_jcs          TEXT        CHECK (result_jcs IS NULL OR octet_length(result_jcs) <= 1048576),
    result_sha256       CHAR(64)    CHECK (result_sha256 IS NULL OR result_sha256 ~ '^[0-9a-f]{64}$'),
    lease_expires_at_ms BIGINT      NOT NULL,
    created_at_ms       BIGINT      NOT NULL,
    completed_at_ms     BIGINT,
    PRIMARY KEY (org_id, tool_name, idempotency_key),
    FOREIGN KEY (org_id, cmd_id) REFERENCES cmd_receipt (org_id, cmd_id) DEFERRABLE INITIALLY DEFERRED
);

CREATE INDEX idx_agt_idemp_org_lease ON agt_idempotency (org_id, status, lease_expires_at_ms)
    WHERE status = 'in_flight';

ALTER TABLE agt_idempotency ENABLE ROW LEVEL SECURITY;
ALTER TABLE agt_idempotency FORCE ROW LEVEL SECURITY;

CREATE POLICY pol_agt_idempotency_tenant_isolation ON agt_idempotency
    USING (org_id = NULLIF(current_setting('axioma.org_id', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), '')::uuid);


CREATE TABLE agt_confirmation_tokens (
    org_id                  UUID        NOT NULL,
    proposal_id             TEXT        NOT NULL CHECK (octet_length(proposal_id) BETWEEN 1 AND 128),
    proposal_version        INTEGER     NOT NULL CHECK (proposal_version >= 1),
    token_hash              CHAR(64)    NOT NULL CHECK (token_hash ~ '^[0-9a-f]{64}$'),
    action_id               TEXT        NOT NULL CHECK (octet_length(action_id) BETWEEN 1 AND 128),
    tool_name               TEXT        NOT NULL CHECK (tool_name ~ '^[a-z][a-z0-9]*(_[a-z0-9]+)+$' AND octet_length(tool_name) <= 64),
    proposer_id             TEXT        NOT NULL CHECK (octet_length(proposer_id) BETWEEN 1 AND 1024),
    principal_id            TEXT        NOT NULL CHECK (octet_length(principal_id) BETWEEN 1 AND 1024),
    args_jcs                TEXT        NOT NULL CHECK (octet_length(args_jcs) <= 262144),
    args_fingerprint        CHAR(64)    NOT NULL CHECK (args_fingerprint ~ '^[0-9a-f]{64}$'),
    descriptor_digest       CHAR(64)    NOT NULL CHECK (descriptor_digest ~ '^[0-9a-f]{64}$'),
    resource_type           TEXT        NOT NULL CHECK (octet_length(resource_type) <= 128),
    resource_id             TEXT        NOT NULL CHECK (octet_length(resource_id) <= 256),
    resource_revision       BIGINT      NOT NULL CHECK (resource_revision >= 0),
    facts_hash              CHAR(64)    NOT NULL CHECK (facts_hash ~ '^[0-9a-f]{64}$'),
    preview_jcs             TEXT        NOT NULL CHECK (octet_length(preview_jcs) <= 1048576),
    status                  TEXT        NOT NULL CHECK (status IN ('pending', 'superseded', 'committed', 'rejected', 'expired', 'dropped_offline')),
    predecessor_proposal_id TEXT,
    successor_proposal_id   TEXT,
    committed_cmd_id        UUID,
    expires_at_ms           BIGINT      NOT NULL,
    created_at_ms           BIGINT      NOT NULL,
    resolved_at_ms          BIGINT,
    PRIMARY KEY (org_id, proposal_id, proposal_version),
    UNIQUE (org_id, token_hash)
);

CREATE INDEX idx_agt_tokens_org_pending_principal
    ON agt_confirmation_tokens (org_id, principal_id, expires_at_ms)
    WHERE status = 'pending';

ALTER TABLE agt_confirmation_tokens ENABLE ROW LEVEL SECURITY;
ALTER TABLE agt_confirmation_tokens FORCE ROW LEVEL SECURITY;

CREATE POLICY pol_agt_tokens_tenant_isolation ON agt_confirmation_tokens
    USING (org_id = NULLIF(current_setting('axioma.org_id', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), '')::uuid);


CREATE TABLE agt_scenario_runs (
    org_id              UUID        NOT NULL,
    run_id              TEXT        NOT NULL CHECK (octet_length(run_id) BETWEEN 1 AND 128),
    scenario_id         TEXT        NOT NULL CHECK (octet_length(scenario_id) BETWEEN 1 AND 128),
    spec_rev            TEXT        NOT NULL CHECK (spec_rev = 'v1'),
    scenario_digest     CHAR(64)    NOT NULL CHECK (scenario_digest ~ '^[0-9a-f]{64}$'),
    principal_id        TEXT        NOT NULL CHECK (octet_length(principal_id) BETWEEN 1 AND 1024),
    outcome             TEXT        NOT NULL CHECK (outcome IN ('Running', 'AwaitingConfirmation', 'Compensating', 'Completed', 'Failed', 'Compensated', 'CompensationFailed')),
    current_step_idx    INTEGER     NOT NULL CHECK (current_step_idx BETWEEN 0 AND 64),
    context_jcs         TEXT        NOT NULL CHECK (octet_length(context_jcs) <= 1048576),
    started_at_ms       BIGINT      NOT NULL,
    updated_at_ms       BIGINT      NOT NULL,
    PRIMARY KEY (org_id, run_id)
);

ALTER TABLE agt_scenario_runs ENABLE ROW LEVEL SECURITY;
ALTER TABLE agt_scenario_runs FORCE ROW LEVEL SECURITY;

CREATE POLICY pol_agt_scenarios_tenant_isolation ON agt_scenario_runs
    USING (org_id = NULLIF(current_setting('axioma.org_id', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), '')::uuid);

### Полный DDL таблиц agt_* для Standalone SQLite WAL (^3.5.0)

В SQLite стандартная функция length(text) считает символы Unicode, а не байты UTF-8 (для 9-буквенного русского слова Бухгалтер length возвращает 9, тогда как размер в UTF-8 равен 18 байт). Поскольку бюджеты AgenTools нормированы строго в байтах UTF-8 (262 144, 1 048 576, 2 097 152, 1 024), в SQLite DDL используется выражение length(CAST(... AS BLOB)) (эквивалентное octet_length(...) в SQLite 3.53+ внутри sqlite3: ^3.5.0)4, обеспечивающее 100% побайтовый паритет ограничений с PostgreSQL 19.

SQL

-- [UPSTREAM PR] Миграция axioma_data (Standalone SQLite ^3.5.0 WAL): паритетный контур L3
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA foreign_keys = ON;
PRAGMA busy_timeout = 5000;

CREATE TABLE IF NOT EXISTS agt_events (
    org_id              TEXT    NOT NULL,
    event_seq           INTEGER PRIMARY KEY AUTOINCREMENT,
    event_id            TEXT    NOT NULL,
    stream_id           TEXT    NOT NULL CHECK (length(CAST(stream_id AS BLOB)) BETWEEN 1 AND 256),
    stream_version      INTEGER NOT NULL CHECK (stream_version >= 1),
    event_type          TEXT    NOT NULL CHECK (length(CAST(event_type AS BLOB)) BETWEEN 1 AND 128),
    action_id           TEXT    CHECK (action_id IS NULL OR length(CAST(action_id AS BLOB)) <= 256),
    proposal_id         TEXT    CHECK (proposal_id IS NULL OR length(CAST(proposal_id AS BLOB)) <= 256),
    run_id              TEXT    CHECK (run_id IS NULL OR length(CAST(run_id AS BLOB)) <= 256),
    actor_principal_id  TEXT    NOT NULL CHECK (length(CAST(actor_principal_id AS BLOB)) BETWEEN 1 AND 1024),
    proposer_id         TEXT    NOT NULL CHECK (length(CAST(proposer_id AS BLOB)) BETWEEN 1 AND 1024),
    audit_reason        TEXT    CHECK (audit_reason IS NULL OR length(CAST(audit_reason AS BLOB)) <= 1024),
    payload_jcs         TEXT    NOT NULL CHECK (length(CAST(payload_jcs AS BLOB)) <= 2097152),
    payload_sha256      TEXT    NOT NULL CHECK (length(payload_sha256) = 64),
    occurred_at_ms      INTEGER NOT NULL CHECK (occurred_at_ms > 0),
    UNIQUE (org_id, event_id),
    UNIQUE (org_id, stream_id, stream_version)
);

CREATE TRIGGER IF NOT EXISTS trg_agt_events_no_update
BEFORE UPDATE ON agt_events
BEGIN
    SELECT RAISE(ABORT, 'AGT_EVENTS_APPEND_ONLY_VIOLATION');
END;

CREATE TRIGGER IF NOT EXISTS trg_agt_events_no_delete
BEFORE DELETE ON agt_events
BEGIN
    SELECT RAISE(ABORT, 'AGT_EVENTS_APPEND_ONLY_VIOLATION');
END;

CREATE TABLE IF NOT EXISTS agt_idempotency (
    org_id              TEXT    NOT NULL,
    tool_name           TEXT    NOT NULL CHECK (length(CAST(tool_name AS BLOB)) <= 64),
    idempotency_key     TEXT    NOT NULL CHECK (length(CAST(idempotency_key AS BLOB)) BETWEEN 1 AND 256),
    args_fingerprint    TEXT    NOT NULL CHECK (length(args_fingerprint) = 64),
    descriptor_digest   TEXT    NOT NULL CHECK (length(descriptor_digest) = 64),
    status              TEXT    NOT NULL CHECK (status IN ('in_flight', 'completed_ok', 'completed_err')),
    cmd_id              TEXT,
    result_jcs          TEXT    CHECK (result_jcs IS NULL OR length(CAST(result_jcs AS BLOB)) <= 1048576),
    result_sha256       TEXT    CHECK (result_sha256 IS NULL OR length(result_sha256) = 64),
    lease_expires_at_ms INTEGER NOT NULL,
    created_at_ms       INTEGER NOT NULL,
    completed_at_ms     INTEGER,
    PRIMARY KEY (org_id, tool_name, idempotency_key),
    FOREIGN KEY (org_id, cmd_id) REFERENCES cmd_receipt (org_id, cmd_id) DEFERRABLE INITIALLY DEFERRED
);

CREATE TABLE IF NOT EXISTS agt_confirmation_tokens (
    org_id                  TEXT    NOT NULL,
    proposal_id             TEXT    NOT NULL CHECK (length(CAST(proposal_id AS BLOB)) BETWEEN 1 AND 128),
    proposal_version        INTEGER NOT NULL CHECK (proposal_version >= 1),
    token_hash              TEXT    NOT NULL CHECK (length(token_hash) = 64),
    action_id               TEXT    NOT NULL CHECK (length(CAST(action_id AS BLOB)) BETWEEN 1 AND 128),
    tool_name               TEXT    NOT NULL CHECK (length(CAST(tool_name AS BLOB)) <= 64),
    proposer_id             TEXT    NOT NULL CHECK (length(CAST(proposer_id AS BLOB)) BETWEEN 1 AND 1024),
    principal_id            TEXT    NOT NULL CHECK (length(CAST(principal_id AS BLOB)) BETWEEN 1 AND 1024),
    args_jcs                TEXT    NOT NULL CHECK (length(CAST(args_jcs AS BLOB)) <= 262144),
    args_fingerprint        TEXT    NOT NULL CHECK (length(args_fingerprint) = 64),
    descriptor_digest       TEXT    NOT NULL CHECK (length(descriptor_digest) = 64),
    resource_type           TEXT    NOT NULL CHECK (length(CAST(resource_type AS BLOB)) <= 128),
    resource_id             TEXT    NOT NULL CHECK (length(CAST(resource_id AS BLOB)) <= 256),
    resource_revision       INTEGER NOT NULL CHECK (resource_revision >= 0),
    facts_hash              TEXT    NOT NULL CHECK (length(facts_hash) = 64),
    preview_jcs             TEXT    NOT NULL CHECK (length(CAST(preview_jcs AS BLOB)) <= 1048576),
    status                  TEXT    NOT NULL CHECK (status IN ('pending', 'superseded', 'committed', 'rejected', 'expired', 'dropped_offline')),
    predecessor_proposal_id TEXT,
    successor_proposal_id   TEXT,
    committed_cmd_id        TEXT,
    expires_at_ms           INTEGER NOT NULL,
    created_at_ms           INTEGER NOT NULL,
    resolved_at_ms          INTEGER,
    PRIMARY KEY (org_id, proposal_id, proposal_version),
    UNIQUE (org_id, token_hash)
);

CREATE TABLE IF NOT EXISTS agt_scenario_runs (
    org_id              TEXT    NOT NULL,
    run_id              TEXT    NOT NULL CHECK (length(CAST(run_id AS BLOB)) BETWEEN 1 AND 128),
    scenario_id         TEXT    NOT NULL CHECK (length(CAST(scenario_id AS BLOB)) BETWEEN 1 AND 128),
    spec_rev            TEXT    NOT NULL CHECK (spec_rev = 'v1'),
    scenario_digest     TEXT    NOT NULL CHECK (length(scenario_digest) = 64),
    principal_id        TEXT    NOT NULL CHECK (length(CAST(principal_id AS BLOB)) BETWEEN 1 AND 1024),
    outcome             TEXT    NOT NULL CHECK (outcome IN ('Running', 'AwaitingConfirmation', 'Compensating', 'Completed', 'Failed', 'Compensated', 'CompensationFailed')),
    current_step_idx    INTEGER NOT NULL CHECK (current_step_idx BETWEEN 0 AND 64),
    context_jcs         TEXT    NOT NULL CHECK (length(CAST(context_jcs AS BLOB)) <= 1048576),
    started_at_ms       INTEGER NOT NULL,
    updated_at_ms       INTEGER NOT NULL,
    PRIMARY KEY (org_id, run_id)
);

### Атомарный двухфазный цикл prepare → edit → commit с участием CommandBus и PDP

Фрагмент кода

sequenceDiagram
    autonumber
    participant UI as "Клиент UI / MCP 2026-07-28"
    participant Coord as "AxiomaToolCoordinator (Stateless)"
    participant PDP as "PdpCommitAuthorizer (axioma_authz)"
    participant TokDB as "agt_confirmation_tokens"
    participant Bus as "CommandBus + cmd_receipt"
    participant EvDB as "agt_events + agt_idempotency"

    UI->>Coord: "prepare(tool: ap_post_supplier_act, args_v1: {acc: '26'})"
    Coord->>PDP: "checkPrePrepare(principal, org_id, tool, ai_forbidden == false)"
    PDP-->>Coord: "PolicyVerdict.allow"
    Coord->>Bus: "simulateInSavepoint(args_v1) -> StructuredDiffPreview v1"
    Bus-->>Coord: "preview_v1 + resource_revision + facts_hash"
    Coord->>TokDB: "TX1: INSERT Proposal(P1, v1, status='pending', token_hash=H1)"
    Coord->>EvDB: "TX1: INSERT agt_events(ProposalPrepared, P1, v1)"
    Coord-->>UI: "Proposal P1 (v1, token T1, StructuredDiffPreview: Дт 26 Кт 60.01)"

    UI->>Coord: "edit(P1, T1, args_v2: {acc: '44.01', vat_rate: '22%'})"
    Coord->>Bus: "simulateInSavepoint(args_v2) -> StructuredDiffPreview v2"
    Bus-->>Coord: "preview_v2 (Дт 44.01 100 000 + Дт 19.04 22 000 Кт 60.01 122 000)"
    Coord->>TokDB: "TX2: UPDATE P1 SET status='superseded', successor=P2 WHERE token_hash=H1 AND status='pending'"
    Coord->>TokDB: "TX2: INSERT Proposal(P2, v2, status='pending', token_hash=H2, predecessor=P1)"
    Coord->>EvDB: "TX2: INSERT agt_events(ConfirmationJournalSupport.editJournalPayloads)"
    Coord-->>UI: "Successor Proposal P2 (v2, token T2, StructuredDiffPreview v2)"

    UI->>Coord: "commit(P2, T2, idempotencyKey: K_commit)"
    rect rgb(235, 245, 255)
        Note over Coord,EvDB: "Единая ACID-транзакция TX3 (AxiomaUnitOfWork + SET LOCAL axioma.org_id)"
        Coord->>TokDB: "UPDATE P2 SET status='committed' WHERE token_hash=H2 AND principal=U AND status='pending' AND expires_at_ms > now RETURNING *"
        Coord->>Coord: "Проверка DescriptorDigest == activeRegistryDigest (иначе DescriptorDrift)"
        Coord->>PDP: "authorizeCommit(U, org_id, P2, period_open?, resource_revision == current?)"
        PDP-->>Coord: "AuthzDecision.allow"
        Coord->>EvDB: "INSERT agt_idempotency(status='in_flight', cmd_id=UUIDv5(K_commit)) ON CONFLICT DO SELECT FOR UPDATE"
        Coord->>Bus: "dispatchInTx(cmd_id, FrozenActionScope, args_v2) -> запись ГК + cmd_receipt"
        Bus-->>Coord: "CommandResult(doc_id, ledger_tx_id, facts_hash_after)"
        Coord->>EvDB: "INSERT agt_events(ProposalCommitted, P2, cmd_id)"
        Coord->>EvDB: "UPDATE agt_idempotency SET status='completed_ok', result_jcs=JCS(res)"
    end
    Coord-->>UI: "ToolExecutionResult.success(doc_id, ledger_tx_id)"

## 3. Матрица безопасности: AI Tiers 0–3, PDP PermissionCommitAuthorizer, цикл prepare→edit→commit и ai_forbidden

### Матрица трансляции ActionProfile ↔ ToolAnnotations ↔ AI Autonomy Tiers (0..3)

Центральная архитектурная задача маппинга уровней автономии AiFina (Tier 0..3) на [AGENTOOLS CORE] состоит в том, что нормативный закон AgenTools запрещает ослаблять подтверждение (confirmation: 'none') для любого инструмента с sideEffect: 'write' или 'irreversible'. Попытка обойти это правило ради Tier 3 нарушила бы конформность L2/L3 (отторжение 51 мутанта p6.2-admission).

Архитектурное решение сохраняет 100% чистоту протокола AgenTools: для операций, допущенных к Tier 3, инструмент сохраняет sideEffect: 'write', confirmation: 'confirm'. На фазе prepare создаётся полноценный Proposal, после чего детерминированный серверный контроллер Tier3PolicyCommitDaemon [NEW IN AIFINA] проверяет наличие подписанного собственником организации правила OrgTier3AutoCommitRule. Если все детерминированные условия правила выполнены (confidence >= threshold, amount_minor <= rule_max_minor, контрагент без стоп-факторов ст. 54.1 НК РФ41, период открыт, инструмент помечен tier3_eligible: true и ai_forbidden: false), демон вызывает штатный ConfirmationService.commit(...) от имени сервисного принципала правила "svc:tier3_rule:<rule_id>@rev<N>" с полной записью в ActionJournal. При невыполнении любого предиката Proposal остаётся в очереди pending уровня Tier 2 для ручного подтверждения бухгалтером.

| **Продуктовый уровень AiFina** | **ActionProfile в _meta["dev.agentools/action"]** | **Стандартные ToolAnnotations MCP 2026-07-28** | **Механика выполнения в ConfirmationService и PdpCommitAuthorizer** | **Эталонные бухгалтерские примеры** |
| --- | --- | --- | --- | --- |
| **Tier 0: Чтение, ОСВ, сверка, аналитика** | sideEffect: "read", confirmation: "none", idempotentCommit: true | readOnlyHint: true, openWorldHint: false (БД учёта) или true (сервисы ФНС/ЕГРЮЛ) | Прямое выполнение через ToolPort с RBAC/RLS-проверкой чтения, запись вызова в телеметрию | gl_query_osv, bi_run_semantic_query, fns_check_counterparty |
| **Tier 1: Черновики без влияния на ГК и налоги** | sideEffect: "draft", confirmation: "none", idempotentCommit: true | readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false | Прямое создание документа со статусом draft (0 проводок в Главной книге), дедупликация через agt_idempotency | ap_create_receipt_draft, treasury_draft_payment_req, ar_issue_invoice_draft |
| **Tier 2: Проведение в ГК, мутация справочников, Studio IR** | sideEffect: "write", confirmation: "confirm", idempotentCommit: true | readOnlyHint: false, destructiveHint: false (или true для сторно/отката), idempotentHint: true | Обязательный 2-фазный цикл prepare → [edit] → approve/reject → commit человеком-принципалом + PdpCommitAuthorizer | ap_post_supplier_act, gl_commit_month_close_run, studio_publish_revision |
| **Tier 3: Пред-авторизованные организацией авто-правила** | sideEffect: "write", confirmation: "confirm", idempotentCommit: true (tier3_eligible: true) | readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false | Фаза prepare выпускает Proposal; Tier3PolicyCommitDaemon проверяет предикаты суммы/confidence/54.1 НК и вызывает commit; иначе деградация в Tier 2 | Авто-разнесение регулярных комиссий РКО банка или услуг связи до 50 000 ₽ по белому ИНН |
| **Tier 2 Strict: Необратимые операции с внешним миром / cutover** | sideEffect: "irreversible", confirmation: "confirm", idempotentCommit: true (tier3_eligible: false всегда) | readOnlyHint: false, destructiveHint: true, idempotentHint: true, openWorldHint: true | Строго ручной commit принципалом с ролью owner / chief_accountant + step-up аутентификация; авто-правила Tier 3 запрещены | mig_promote_cutover_ledger, edo_send_signed_title_buyer |
| **AI_FORBIDDEN (INV-ASSIST-1): Платёжные и фискальные операции** | **Не публикуется в AI/MCP каталоге** (ai_forbidden: true в ядре CommandBus) | Заблокировано на уровне сервера | PolicyVerdict.deny('AI_FORBIDDEN_OPERATION') до prepare + безусловный отказ в CommandBus для любого ActorOrigin.aiProposal | bank_send_payment_order, fns_sign_send_declaration, payroll_execute_payout, kkt_punch_receipt |

### Реализация PdpCommitAuthorizer поверх axioma_authz

Для полной нейтрализации атак класса **OWASP ASI03 (TOCTOU — Time-of-Check-to-Time-of-Use)**22 класс PdpCommitAuthorizer [NEW IN AIFINA] имплементирует контракт PermissionCommitAuthorizer из package:agentools и вызывается непосредственно внутри открытой транзакции commit после захвата строки токена:

- **Верификация субъекта и сессии:** проверяется совпадение committerPrincipalId == proposal.principal (либо наличие явного делегирования agentools.commit_delegated у главбуха того же org_id), активность учётной записи и членства в org_id на текущую миллисекунду now_ms.

- **Повторный расчёт политики axioma_authz:** выполняется pdp.evaluate(subject: committer, action: proposal.toolName, resource: proposal.targetResource, attributes: parsedArgs). Если между утренним prepare и вечерним approve у бухгалтера отозвали роль accountant_gl, коммит детерминированно отклоняется с кодом PERMISSION_REVOKED_AT_COMMIT.

- **Контроль открытости учётного периода (PeriodLockGuard):** по учётной дате accounting_date из parsedArgs проверяется таблица gl_accounting_periods (FOR SHARE). Если период был закрыт до момента нажатия approve, возвращается отказ PERIOD_CLOSED_AT_COMMIT.

- **Контроль неизменности базовых фактов (Optimistic Concurrency):** сверяется current_resource_revision == proposal.resourceRevision и current_facts_hash == proposal.factsHash. При обнаружении конкурентной ручной правки документа возвращается RESOURCE_REVISION_CONFLICT.

### Режим edit (_reprepare) в бухгалтерском UX: правка счёта 26 на 44.01 и НДС 22%

С 1 января 2026 года базовая ставка НДС в РФ составляет 22% (Федеральный закон от 28.11.2025 № 425-ФЗ)42. В штатном сценарии ИИ распознаёт акт поставщика на транспортные услуги на сумму 122 000,00 ₽ и формирует Proposal P1 (v1) для тула ap_post_supplier_act со счётом затрат 26 и ставкой "без НДС". Главный бухгалтер видит в карточке предложения StructuredDiffPreview (Дт 26 Кт 60.01 = 122 000,00 ₽), прямо в форме карточки меняет счёт на 44.01 и ставку НДС на "22%", после чего нажимает **«Исправить и провести»**:

Фрагмент кода

stateDiagram-v2
    state "Pending v1 (счёт 26, без НДС)" as Pending_v1
    state "Superseded v1 (токен H1 погашен)" as Superseded_v1
    state "Pending v2 (счёт 44.01, НДС 22%)" as Pending_v2
    state "Superseded v2 (токен H2 погашен)" as Superseded_v2
    state "Pending v3" as Pending_v3
    state "Committed (проведено в ГК)" as Committed
    state "Rejected (отклонено)" as Rejected
    state "Expired (истёк TTL)" as Expired
    state "DroppedOffline (дрейф facts_hash)" as DroppedOffline

    [*] --> Pending_v1 : prepare
    Pending_v1 --> Superseded_v1 : edit v1 -> v2
    Superseded_v1 --> Pending_v2 : выпуск successor P2 + editJournalPayloads
    Pending_v2 --> Superseded_v2 : повторный edit v2 -> v3
    Superseded_v2 --> Pending_v3 : выпуск successor P3
    Pending_v1 --> Rejected : reject
    Pending_v2 --> Rejected : reject
    Pending_v1 --> Expired : TTL истёк
    Pending_v2 --> Committed : commit + PdpCommitAuthorizer allow
    Pending_v3 --> Committed : commit + PdpCommitAuthorizer allow
    Pending_v1 --> DroppedOffline : обрыв сети с изменением facts_hash
    Committed --> [*]
    Rejected --> [*]
    Expired --> [*]
    DroppedOffline --> [*]

Кнопка **«Исправить и провести»** вызывает метод AxiomaToolCoordinator.editAndCommit(...), последовательно исполняющий оба нормативных перехода ConfirmationProtocol: сначала ConfirmationService.edit переводит токен H1 в статус superseded, пересчитывает через CommandBus.simulate новое превью проводок (Дт 44.01 Кт 60.01 = 100 000,00 ₽ и Дт 19.04 Кт 60.01 = 22 000,00 ₽)43, выпускает successor Proposal P2 (proposalVersion: 2, tokenHash: H2) и сохраняет структурный дифф правок человека в ConfirmationJournalSupport.editJournalPayloads; затем ConfirmationService.commit атомарно погашает H2, проверяет PdpCommitAuthorizer и фиксирует проводку в Главной книге.

## 4. Детерминированные бухгалтерские и межсистемные (PHP↔Dart) саги на ScenarioRunner

### Линейный детерминизм ScenarioRunner против Тьюринг-полных движков (Temporal)

Движки класса Temporal разделяют бизнес-логику на произвольный код Workflow и внешние Activities, восстанавливая состояние через детерминированное проигрывание (replay) истории событий на воркерах27. Для мультирежимной ERP-платформы, работающей одновременно в облаке, закрытом контуре On-Prem, десктопном Standalone SQLite и межъязыковой федерации PHP 8.6 ↔ Dart 3.14, Тьюринг-полный граф создаёт избыточную операционную сложность, риск поломки реплея при обновлении версий кода и невозможность статически ограничить траекторию сценария. Оркестратор ScenarioRunner в [AGENTOOLS CORE] (spec_rev: 'v1') заменяет произвольный код линейным детерминированным документом до **64 шагов** без циклов и прыжков, с декларативным input_map, булевыми гвардами when и автоматическим выведением JCS-ключа идемпотентности каждого прямого и компенсирующего шага6: step_idempotency_key = sha256_hex(JCS({"phase": "execute" | "compensate", "run_id": runId, "scenario_id": scenarioId, "spec_rev": "v1", "step_id": stepId})). Так, для прообраза {"phase":"execute","run_id":"019afe12-8b40-7d10-9a11-001122334455","scenario_id":"federated_crm_deal_to_invoice_v1","spec_rev":"v1","step_id":"step_02_ar_invoice"} реализации на Dart 3.14 и PHP 8.6 порождают идентичный 64-символьный SHA-256 ключ 04644aa6f32fbaf37f5183ca856a48b8b984f17f36b1eb454e94b5d92f9969d5.

### Правила проектирования компенсирующих тулов в append-only бухгалтерии (ФСБУ 27/2021)

Согласно ч. 8 ст. 10 Федерального закона № 402-ФЗ и пп. 19–22 **ФСБУ 27/2021 «Документы и документооборот в бухгалтерском учёте»**, несанкционированные исправления, подчистки и физическое удаление записей (DELETE) в регистрах бухгалтерского учёта запрещены: исправление ошибки в электронном регистре выполняется исключительно методом **«Красное сторно»** (запись по тем же счетам и субконто со знаком минус) либо методом дополнительной записи, а корректировка электронного первичного документа — выпуском нового электронного документа взамен первоначального с сохранением связки и даты исправления9. В силу этого все компенсирующие инструменты саг в AiFina проектируются по четырём законам:

- **Отмена черновика (sideEffect: 'draft'):** компенсирующий тул *_void_*_draft переводит черновик в статус voided_by_saga без DELETE и без касания регистров Главной книги.

- **Компенсация проведённого регистра (sideEffect: 'write'):** компенсирующий тул *_storno_* создаёт документ сторнирования с отрицательными суммами по тем же счетам и аналитикам (storno_of_doc_id), обнуляя сальдо незавершённой саги при полном сохранении хронологического следа по п. 22 ФСБУ 27/20219.

- **Компенсация архивной привязки Vaulter:** тул vaulter_supersede_dossier_link создаёт замещающую запись об аннулировании черновой связки, сохраняя неизменным подлинник электронного документа в формате поступления (пп. 20, 23, 24 ФСБУ 27/2021)48.

- **Терминальное правило irreversible:** шаг с sideEffect: 'irreversible' допускается размещать только финальным шагом сценария после успешного прохождения всех проверочных read-гейтов.

### Пять эталонных спецификаций Scenario (spec_rev: v1)

Все имена инструментов в пяти сценариях строго удовлетворяют регулярному выражению ^[a-z][a-z0-9]*(_[a-z0-9]+)+$ и длине <= 64 символов.

#### Сценарий 1: month_close_assisted_saga (Закрытие месяца с учётом НДС 22% и цепочки авансов 7а/11а)

Шаги s02–s06 формируют расчётные проводки в изолированном пакете регламентного прогона (close_batch_id = run_id, sideEffect: 'draft'), контролируя расчётную ставку 22/122 и заполнение граф 7а книги покупок / 11а книги продаж по зачёту авансов (Приказ ФНС № ЕД-1-26/186@, обязательный с 01.07.2026)42, а шаг s07_commit_month_close_run (sideEffect: 'write') формирует сводный Proposal закрытия месяца со сторно-компенсацией при отказе.

JSON

{
  "spec_rev": "v1",
  "scenario_id": "month_close_assisted_saga",
  "version": "1.0.0",
  "steps": [
    {
      "step_id": "s01_reconcile_subledgers",
      "tool": "gl_reconcile_subledgers",
      "input_map": {
        "org_id": "$.input.org_id",
        "period_ym": "$.input.period_ym"
      }
    },
    {
      "step_id": "s02_offset_advances_60_62",
      "tool": "gl_offset_advances",
      "when": "$.steps.s01_reconcile_subledgers.output.blocking_discrepancies == 0 && $.steps.s01_reconcile_subledgers.output.open_advances_count > 0",
      "input_map": {
        "org_id": "$.input.org_id",
        "period_ym": "$.input.period_ym",
        "close_batch_id": "$.run_id",
        "enforce_vat_22_advance_chain": true
      },
      "compensate": {
        "tool": "gl_storno_advance_offset",
        "input_map": {
          "org_id": "$.input.org_id",
          "offset_doc_id": "$.steps.s02_offset_advances_60_62.output.doc_id",
          "reason": "Красное сторно зачёта авансов при откате саги закрытия месяца"
        }
      }
    },
    {
      "step_id": "s03_post_depreciation_fsbu6",
      "tool": "fa_post_depreciation",
      "when": "$.steps.s01_reconcile_subledgers.output.blocking_discrepancies == 0 && $.steps.s01_reconcile_subledgers.output.depreciable_assets_count > 0",
      "input_map": {
        "org_id": "$.input.org_id",
        "period_ym": "$.input.period_ym",
        "close_batch_id": "$.run_id"
      },
      "compensate": {
        "tool": "fa_storno_depreciation",
        "input_map": {
          "org_id": "$.input.org_id",
          "depr_doc_id": "$.steps.s03_post_depreciation_fsbu6.output.doc_id"
        }
      }
    },
    {
      "step_id": "s04_revalue_fx_balances",
      "tool": "fx_revalue_balances",
      "when": "$.steps.s01_reconcile_subledgers.output.blocking_discrepancies == 0 && $.steps.s01_reconcile_subledgers.output.has_fx_positions == true",
      "input_map": {
        "org_id": "$.input.org_id",
        "period_ym": "$.input.period_ym",
        "close_batch_id": "$.run_id"
      },
      "compensate": {
        "tool": "fx_storno_revaluation",
        "input_map": {
          "org_id": "$.input.org_id",
          "fx_doc_id": "$.steps.s04_revalue_fx_balances.output.doc_id"
        }
      }
    },
    {
      "step_id": "s05_allocate_cost_accounts",
      "tool": "gl_allocate_period_costs",
      "when": "$.steps.s01_reconcile_subledgers.output.blocking_discrepancies == 0",
      "input_map": {
        "org_id": "$.input.org_id",
        "period_ym": "$.input.period_ym",
        "close_batch_id": "$.run_id",
        "accounts": ["20", "25", "26", "44"]
      },
      "compensate": {
        "tool": "gl_storno_period_costs",
        "input_map": {
          "org_id": "$.input.org_id",
          "alloc_doc_id": "$.steps.s05_allocate_cost_accounts.output.doc_id"
        }
      }
    },
    {
      "step_id": "s06_compute_period_taxes",
      "tool": "tax_compute_period",
      "when": "$.steps.s01_reconcile_subledgers.output.blocking_discrepancies == 0",
      "input_map": {
        "org_id": "$.input.org_id",
        "period_ym": "$.input.period_ym",
        "close_batch_id": "$.run_id"
      },
      "compensate": {
        "tool": "tax_storno_computation",
        "input_map": {
          "org_id": "$.input.org_id",
          "tax_calc_id": "$.steps.s06_compute_period_taxes.output.tax_calc_id"
        }
      }
    },
    {
      "step_id": "s07_commit_month_close_run",
      "tool": "gl_commit_month_close_run",
      "when": "$.steps.s01_reconcile_subledgers.output.blocking_discrepancies == 0",
      "input_map": {
        "org_id": "$.input.org_id",
        "period_ym": "$.input.period_ym",
        "close_batch_id": "$.run_id",
        "tax_calc_id": "$.steps.s06_compute_period_taxes.output.tax_calc_id",
        "lock_period_after_post": true
      },
      "compensate": {
        "tool": "gl_storno_month_close_run",
        "input_map": {
          "org_id": "$.input.org_id",
          "close_batch_id": "$.run_id"
        }
      }
    }
  ]
}

#### Сценарий 2: edo_incoming_upd_processing (Входящий УПД 5.03 + проверка по ст. 54.1 НК РФ + Vaulter)

Сценарий разбирает XML УПД 5.03 / Приказ ФНС № ЕД-1-26/186@ (включая реквизиты ОГРНИП для ИП и ставку 22%)43 или OCR-скан, выполняет проверку должной осмотрительности по ст. 54.1 НК РФ на дату сделки41, сопоставляет номенклатуру с договором, создаёт черновик поступления и запечатывает досье в Vaulter.

JSON

{
  "spec_rev": "v1",
  "scenario_id": "edo_incoming_upd_processing",
  "version": "1.0.0",
  "steps": [
    {
      "step_id": "s01_parse_upd",
      "tool": "edo_parse_upd",
      "input_map": {
        "org_id": "$.input.org_id",
        "vaulter_raw_blob_id": "$.input.vaulter_raw_blob_id"
      }
    },
    {
      "step_id": "s02_check_counterparty_54_1",
      "tool": "fns_check_counterparty",
      "input_map": {
        "org_id": "$.input.org_id",
        "seller_inn": "$.steps.s01_parse_upd.output.seller_inn",
        "seller_kpp": "$.steps.s01_parse_upd.output.seller_kpp",
        "doc_date": "$.steps.s01_parse_upd.output.doc_date"
      }
    },
    {
      "step_id": "s03_match_contract_items",
      "tool": "scm_match_contract_items",
      "when": "$.steps.s02_check_counterparty_54_1.output.has_critical_stop_factor == false",
      "input_map": {
        "org_id": "$.input.org_id",
        "counterparty_id": "$.steps.s02_check_counterparty_54_1.output.counterparty_id",
        "line_hashes_ref": "$.steps.s01_parse_upd.output.parsed_artifact_id"
      }
    },
    {
      "step_id": "s04_create_ap_draft",
      "tool": "ap_create_receipt_draft",
      "when": "$.steps.s02_check_counterparty_54_1.output.has_critical_stop_factor == false",
      "input_map": {
        "org_id": "$.input.org_id",
        "parsed_artifact_id": "$.steps.s01_parse_upd.output.parsed_artifact_id",
        "mapping_artifact_id": "$.steps.s03_match_contract_items.output.mapping_artifact_id",
        "due_diligence_report_id": "$.steps.s02_check_counterparty_54_1.output.report_id"
      },
      "compensate": {
        "tool": "ap_void_receipt_draft",
        "input_map": {
          "org_id": "$.input.org_id",
          "draft_doc_id": "$.steps.s04_create_ap_draft.output.draft_doc_id"
        }
      }
    },
    {
      "step_id": "s05_seal_vaulter_dossier",
      "tool": "vaulter_seal_dossier",
      "when": "$.steps.s02_check_counterparty_54_1.output.has_critical_stop_factor == false",
      "input_map": {
        "org_id": "$.input.org_id",
        "vaulter_raw_blob_id": "$.input.vaulter_raw_blob_id",
        "draft_doc_id": "$.steps.s04_create_ap_draft.output.draft_doc_id",
        "due_diligence_report_id": "$.steps.s02_check_counterparty_54_1.output.report_id"
      },
      "compensate": {
        "tool": "vaulter_supersede_dossier_link",
        "input_map": {
          "org_id": "$.input.org_id",
          "dossier_id": "$.steps.s05_seal_vaulter_dossier.output.dossier_id"
        }
      }
    }
  ]
}

#### Сценарий 3: onec_migration_cutover_saga (Миграция из 1С с 3-гейтовой сверкой ОСВ suspense == 0)

JSON

{
  "spec_rev": "v1",
  "scenario_id": "onec_migration_cutover_saga",
  "version": "1.0.0",
  "steps": [
    {
      "step_id": "s01_ingest_epf_bundle",
      "tool": "mig_ingest_epf_bundle",
      "input_map": {
        "org_id": "$.input.org_id",
        "bundle_vaulter_id": "$.input.bundle_vaulter_id",
        "cutover_date": "$.input.cutover_date"
      },
      "compensate": {
        "tool": "mig_drop_staging_bundle",
        "input_map": {
          "org_id": "$.input.org_id",
          "staging_id": "$.steps.s01_ingest_epf_bundle.output.staging_id"
        }
      }
    },
    {
      "step_id": "s02_dedup_counterparties",
      "tool": "mdm_dedup_counterparties",
      "input_map": {
        "org_id": "$.input.org_id",
        "staging_id": "$.steps.s01_ingest_epf_bundle.output.staging_id"
      },
      "compensate": {
        "tool": "mdm_revert_dedup_batch",
        "input_map": {
          "org_id": "$.input.org_id",
          "dedup_batch_id": "$.steps.s02_dedup_counterparties.output.dedup_batch_id"
        }
      }
    },
    {
      "step_id": "s03_map_subkonto_ai",
      "tool": "mig_map_subkonto_ai",
      "input_map": {
        "org_id": "$.input.org_id",
        "staging_id": "$.steps.s01_ingest_epf_bundle.output.staging_id"
      },
      "compensate": {
        "tool": "mig_clear_subkonto_map",
        "input_map": {
          "org_id": "$.input.org_id",
          "map_id": "$.steps.s03_map_subkonto_ai.output.map_id"
        }
      }
    },
    {
      "step_id": "s04_post_sandbox_journal",
      "tool": "mig_post_sandbox_journal",
      "input_map": {
        "org_id": "$.input.org_id",
        "staging_id": "$.steps.s01_ingest_epf_bundle.output.staging_id",
        "map_id": "$.steps.s03_map_subkonto_ai.output.map_id"
      },
      "compensate": {
        "tool": "mig_storno_sandbox_journal",
        "input_map": {
          "org_id": "$.input.org_id",
          "sandbox_ledger_id": "$.steps.s04_post_sandbox_journal.output.sandbox_ledger_id"
        }
      }
    },
    {
      "step_id": "s05_verify_three_osv_gates",
      "tool": "mig_verify_osv_gates",
      "input_map": {
        "org_id": "$.input.org_id",
        "sandbox_ledger_id": "$.steps.s04_post_sandbox_journal.output.sandbox_ledger_id"
      }
    },
    {
      "step_id": "s06_promote_cutover_ledger",
      "tool": "mig_promote_cutover_ledger",
      "when": "$.steps.s05_verify_three_osv_gates.output.gate1_active_eq_passive == true && $.steps.s05_verify_three_osv_gates.output.gate2_subkonto_reconciled == true && $.steps.s05_verify_three_osv_gates.output.suspense_000_balance_minor == 0",
      "input_map": {
        "org_id": "$.input.org_id",
        "sandbox_ledger_id": "$.steps.s04_post_sandbox_journal.output.sandbox_ledger_id",
        "verification_cert_hash": "$.steps.s05_verify_three_osv_gates.output.cert_sha256"
      }
    }
  ]
}

#### Сценарий 4: voice_owner_briefing_and_action (Голосовой контур собственника с расширением loqum)

В строгом соответствии с INV-ASSIST-1 голосовой запрос собственника верифицирует квитанцию сегмента транскрибации loqum, извлекает проверенные финансовые метрики через bi_run_semantic_query и ставит заявку в платёжный календарь (но никогда не отправляет прямой платёж в банк).

JSON

{
  "spec_rev": "v1",
  "scenario_id": "voice_owner_briefing_and_action",
  "version": "1.0.0",
  "steps": [
    {
      "step_id": "s01_verify_loqum_segment",
      "tool": "loqum_verify_segment",
      "input_map": {
        "org_id": "$.input.org_id",
        "audio_segment_id": "$.input.audio_segment_id",
        "transcript_sha256": "$.input.transcript_sha256"
      }
    },
    {
      "step_id": "s02_run_semantic_query",
      "tool": "bi_run_semantic_query",
      "input_map": {
        "org_id": "$.input.org_id",
        "metric_ids": "$.steps.s01_verify_loqum_segment.output.requested_metrics",
        "as_of_date": "$.input.as_of_date"
      }
    },
    {
      "step_id": "s03_draft_payment_calendar_req",
      "tool": "treasury_draft_payment_req",
      "when": "$.steps.s01_verify_loqum_segment.output.has_calendar_action == true",
      "input_map": {
        "org_id": "$.input.org_id",
        "payee_id": "$.steps.s01_verify_loqum_segment.output.payee_id",
        "amount_minor": "$.steps.s01_verify_loqum_segment.output.amount_minor",
        "planned_date": "$.steps.s01_verify_loqum_segment.output.planned_date",
        "loqum_receipt_id": "$.steps.s01_verify_loqum_segment.output.receipt_id"
      },
      "compensate": {
        "tool": "treasury_void_payment_req_draft",
        "input_map": {
          "org_id": "$.input.org_id",
          "req_draft_id": "$.steps.s03_draft_payment_calendar_req.output.req_draft_id"
        }
      }
    },
    {
      "step_id": "s04_commit_calendar_slot",
      "tool": "treasury_commit_calendar_slot",
      "when": "$.steps.s01_verify_loqum_segment.output.has_calendar_action == true",
      "input_map": {
        "org_id": "$.input.org_id",
        "req_draft_id": "$.steps.s03_draft_payment_calendar_req.output.req_draft_id",
        "free_cash_fact_ref": "$.steps.s02_run_semantic_query.output.primary_fact_ref"
      },
      "compensate": {
        "tool": "treasury_storno_calendar_slot",
        "input_map": {
          "org_id": "$.input.org_id",
          "calendar_slot_id": "$.steps.s04_commit_calendar_slot.output.calendar_slot_id"
        }
      }
    }
  ]
}

#### Сценарий 5: federated_crm_deal_to_invoice_v1 (Кросс-рантаймовая сага FlexCRM PHP 8.6 ↔ AiFina Dart 3.14)

При закрытии сделки в FlexCRM (PHP 8.6.0 / Laravel 13.44.0, пакет agentools/sdk)7 оркестратор вызывает ScenarioRunner::runWithId($doc, $input, $runId). Локальные шаги crm_* исполняются в FlexCRM, а удалённые шаги ar_* и inv_* вызываются в AiFina (Dart 3.14.1) через FederatedMcpToolPort по протоколу **MCP 2026-07-28** (McpProtocol.require2026) с передачей JCS-ключа идемпотентности в _meta["dev.agentools/idempotencyKey"]3.

Для сохранения побайтового JCS-паритета (jcs-parity.json) между PHP 8.6 и Dart 3.14 соблюдаются три инварианта RFC 8785: (1) пустой JSON-объект в PHP кодируется как new \stdClass(), а не [], чтобы не сериализоваться в пустой список []53; (2) ключи объектов сортируются по 16-битным кодовым единицам **UTF-16** (String.codeUnits в Dart и JcsCanonicalizer в agentools/sdk), а не по байтам UTF-8 наивного ksort(..., SORT_STRING), который инвертирует порядок между символами BMP U+E000..U+FFFF и суррогатными парами U+10000+6; (3) метки времени передаются целыми миллисекундами Unix (int), а не строками RFC 333945.

JSON

{
  "spec_rev": "v1",
  "scenario_id": "federated_crm_deal_to_invoice_v1",
  "version": "1.0.0",
  "steps": [
    {
      "step_id": "step_01_crm_lock",
      "tool": "crm_lock_won_deal",
      "input_map": {
        "org_id": "$.input.org_id",
        "deal_id": "$.input.deal_id",
        "expected_deal_rev": "$.input.expected_deal_rev"
      },
      "compensate": {
        "tool": "crm_reopen_deal_lock",
        "input_map": {
          "org_id": "$.input.org_id",
          "deal_id": "$.input.deal_id"
        }
      }
    },
    {
      "step_id": "step_02_ar_invoice",
      "tool": "ar_issue_customer_invoice",
      "input_map": {
        "org_id": "$.input.org_id",
        "crm_deal_id": "$.input.deal_id",
        "buyer_inn": "$.steps.step_01_crm_lock.output.buyer_inn",
        "items_jcs": "$.steps.step_01_crm_lock.output.items",
        "vat_rate": "22%"
      },
      "compensate": {
        "tool": "ar_storno_customer_invoice",
        "input_map": {
          "org_id": "$.input.org_id",
          "invoice_id": "$.steps.step_02_ar_invoice.output.invoice_id"
        }
      }
    },
    {
      "step_id": "step_03_inv_reserve",
      "tool": "inv_commit_stock_reserve",
      "when": "$.steps.step_01_crm_lock.output.has_physical_goods == true",
      "input_map": {
        "org_id": "$.input.org_id",
        "invoice_id": "$.steps.step_02_ar_invoice.output.invoice_id",
        "warehouse_id": "$.input.warehouse_id",
        "items_jcs": "$.steps.step_01_crm_lock.output.items"
      },
      "compensate": {
        "tool": "inv_release_stock_reserve",
        "input_map": {
          "org_id": "$.input.org_id",
          "reserve_id": "$.steps.step_03_inv_reserve.output.reserve_id"
        }
      }
    },
    {
      "step_id": "step_04_crm_bind",
      "tool": "crm_attach_billing_ref",
      "input_map": {
        "org_id": "$.input.org_id",
        "deal_id": "$.input.deal_id",
        "aifina_invoice_id": "$.steps.step_02_ar_invoice.output.invoice_id",
        "aifina_invoice_number": "$.steps.step_02_ar_invoice.output.invoice_number"
      },
      "compensate": {
        "tool": "crm_detach_billing_ref",
        "input_map": {
          "org_id": "$.input.org_id",
          "deal_id": "$.input.deal_id",
          "aifina_invoice_id": "$.steps.step_02_ar_invoice.output.invoice_id"
        }
      }
    }
  ]
}

Фрагмент кода

sequenceDiagram
    autonumber
    participant CRM as "FlexCRM (PHP 8.6 agentools/sdk)"
    participant MCP as "MCP 2026-07-28 Stateless HTTP"
    participant FIN as "AiFina 2.0 (Dart 3.14 axioma_agentools)"

    Note over CRM,FIN: "Единый сквозной run_id = 019afe12-8b40-7d10-9a11-001122334455"
    CRM->>CRM: "step_01_crm_lock (execute) -> OK"
    CRM->>MCP: "POST /mcp (Mcp-Method: tools/call, Mcp-Name: ar_issue_customer_invoice, key=04644aa6...)"
    MCP->>FIN: "AxiomaToolCoordinator -> ar_issue_customer_invoice -> cmd_receipt"
    FIN-->>CRM: "resultType: complete (invoice_id: INV-904)"
    CRM->>MCP: "POST /mcp (Mcp-Method: tools/call, Mcp-Name: inv_commit_stock_reserve)"
    MCP->>FIN: "inv_commit_stock_reserve -> Недостаток остатка на складе"
    FIN-->>CRM: "ToolExecutionResult.failure(INSUFFICIENT_STOCK)"
    Note over CRM,FIN: "Автоматический запуск обратной цепочки compensate по JCS-ключам"
    CRM->>MCP: "POST /mcp (Mcp-Name: ar_storno_customer_invoice, phase=compensate)"
    MCP->>FIN: "Сторнирование счёта INV-904 (ФСБУ 27/2021) + запись в agt_idempotency"
    FIN-->>CRM: "resultType: complete (storno_doc_id: STR-904)"
    CRM->>CRM: "crm_reopen_deal_lock (phase=compensate) -> OK"
    CRM->>CRM: "ScenarioOutcome.Compensated"

## 5. AgenTools в контуре AiFina Studio (ИИ-конструирование доработок) и автогенерация 4-строчных ToolDescriptor

### Системные инструменты studio_* для транзакционного конструирования AxiomaIR

В контуре AiFina Studio и внешнего MCP-сервера разработчика axioma_dev_mcp [NEW IN AIFINA] ИИ никогда не генерирует неконтролируемый исполняемый код и не подаёт прямых DDL-запросов (нейтрализация класса угроз **OWASP ASI05: Unexpected Code Execution**)22. Все доработки оформляются как типизированные изменения метамодели AxiomaIR через семейство системных инструментов studio_*, проходящих через ConfirmationService и ActionJournal:

| **Имя инструмента (<= 64 симв.)** | **sideEffect** | **Назначение на фазе prepare (Dry-Run превью)** | **Действие на фазе commit (AxiomaIR + ActionJournal)** |
| --- | --- | --- | --- |
| studio_inspect_ir_schema | read | Чтение текущей ревизии AxiomaIR, списка справочников, документов, страниц .axf и отчётов | Не мутирует состояние |
| studio_propose_catalog | write | Валидация схемы нового пользовательского справочника, генерация AxiomaIrDiff и UI-мокапа формы | Сохраняет определение справочника в черновой ветке ревизии AxiomaIR |
| studio_propose_field | write | Проверка совместимости типов, отсутствия потери данных и RLS-индексов нового реквизита | Добавляет типизированное поле в целевую сущность черновой ревизии |
| studio_propose_document | write | Валидация реквизитов шапки, табличных частей и формул проводок ГК/НУ документа | Регистрирует схему пользовательского документа и шаблон проводок в AxiomaIR |
| studio_propose_axf_page | write | Компиляция декларативного дерева виджетов .axf в песочнице и возврат live-превью экрана в Proposal.preview | Атомарно сохраняет определение экрана .axf в ревизию AxiomaIR |
| studio_propose_report | write | Проверка корректности SemanticQuery-выражений, группировок и лимита пагинации отчёта | Регистрирует декларативный отчёт в каталоге аналитики организации |
| studio_publish_revision | write | Сводная верификация целостности всей ревизии R+1, расчёт новых DescriptorDigest затронутых тулов | Атомарно переключает активный указатель active_ir_revision = R + 1 и пересобирает AxiomaToolCatalog |
| studio_rollback_revision | write | Превью обратного диффа между текущей ревизией R+1 и целевой стабильной ревизией R | Публикует новую append-only ревизию R + 2, идентичную состоянию R, без потери записей данных |

### Алгоритм детерминированной автогенерации 4-строчных ToolDescriptor для пользовательских сущностей

При публикации любой новой сущности в AiFina Studio или в стороннем пакете axioma_dev_sdk (например, документа ПутевойЛист) сервис AxiomaEntityToolSynthesizer [NEW IN AIFINA] автоматически генерирует полный набор конформных ToolDescriptor (list, get, draft, post, storno для документов и list, get, upsert для справочников) по трём детерминированным правилам:

- **Нормализация имени под ^[a-z][a-z0-9]*(_[a-z0-9]+)+$ (<= 64 символов):** синтезатор разбивает границы слов в CamelCase/PascalCase (ПутевойЛист → Путевой_Лист), выполняет табличную ГОСТ-транслитерацию в нижнем регистре (путевой_лист → putevoy_list), заменяет спецсимволы одиночным _, экранирует ведущую цифру префиксом n (1СНоменклатура → n1_s_nomenklatura) и формирует полное имя <ns>_<kind>_<verb>_<slug> (usr_doc_post_putevoy_list, длина 25). Если длина превышает 64 символа, берётся префикс до 55 символов (без завершающего _) плюс '_' + sha256_utf8(rawEntityFqn).substring(0, 8), что гарантирует <= 64 символов и отсутствие коллизий.

- **Синтез строго 4-строчного description (Purpose / Call when / Required arguments / Example):** из пользовательских названий вычищаются переводы строк \r/\n, формируются ровно 4 строки с нормативными префиксами, а в четвёртую строку Example: подставляется канонический JCS-минифицированный JSON с валидными примерами для каждого обязательного поля из AxiomaIR.

- **Мгновенный пересчёт DescriptorDigest и барьер DescriptorDrift:** при публикации новой ревизии AxiomaIR синтезатор пересчитывает DescriptorDigest.forDescriptor(descriptor, jcsCanonicalizer), автоматически инвалидируя любые старые неподтверждённые Proposal через механизм DescriptorDrift и защищая систему от подмены метаданных инструментов (**OWASP ASI04**)22.

JSON

{
  "name": "usr_doc_post_putevoy_list",
  "description": "Purpose: Проводит пользовательский документ «ПутевойЛист» с формированием проводок списания ГСМ в Главной книге.\nCall when: Пользователь просит утвердить и провести проверенный черновик документа «ПутевойЛист» в открытом учётном периоде.\nRequired arguments: org_id (UUID организации), doc_id (UUID черновика), accounting_date (YYYY-MM-DD), expected_revision (int).\nExample: {\"accounting_date\":\"2026-12-03\",\"doc_id\":\"019afe10-0000-7000-8000-000000000001\",\"expected_revision\":1,\"org_id\":\"019afe00-0000-7000-8000-000000000001\"}",
  "inputSchema": {
    "$schema": "https://json-schema.org/draft/2020-12/schema",
    "type": "object",
    "additionalProperties": false,
    "required": ["org_id", "doc_id", "accounting_date", "expected_revision"],
    "properties": {
      "org_id": { "type": "string", "format": "uuid" },
      "doc_id": { "type": "string", "format": "uuid" },
      "accounting_date": { "type": "string", "format": "date" },
      "expected_revision": { "type": "integer", "minimum": 1 }
    }
  },
  "annotations": {
    "title": "Провести документ: Путевой лист",
    "readOnlyHint": false,
    "destructiveHint": false,
    "idempotentHint": true,
    "openWorldHint": false
  },
  "_meta": {
    "dev.agentools/action": {
      "sideEffect": "write",
      "confirmation": "confirm",
      "idempotentCommit": true
    },
    "com.axiomasoft.aifina/ir": {
      "entity_fqn": "usr.doc.ПутевойЛист",
      "ir_revision": 14,
      "tier3_eligible": false
    }
  }
}

## 6. Пагинация под бюджеты 256KiB/1MiB, ModelTransport, ControLLM и работа в Air-Gap / Offline

### Инженерный расчёт и паттерны пагинации под бюджеты 256 KiB / 1 MiB

Нормативные бюджеты [AGENTOOLS CORE] жёстко ограничивают канонический UTF-8 JSON: **262 144 байт (256 KiB)** на аргументы тула, **1 048 576 байт (1 MiB)** на результат или ошибку, **2 097 152 байт (2 MiB)** на событие в EventStore и **1 024 байта** на строковое поле аудита. Для кириллических бухгалтерских структур РФ одна строка ОСВ с наименованием счёта и двумя субконто (контрагент с ИНН + договор с НДС 22%) занимает в каноническом UTF-8 JSON **631 байт**, поэтому выгрузка ОСВ на 50 000 строк весит **31 550 000 байт (~31,55 МБ)** — более чем в **30 раз** выше лимита 1 048 576 байт. Аналогично, одно платёжное поручение банка с кириллическим полем НазначениеПлатежа занимает **631 байт** в UTF-8, так что передача пачки из 500 платёжек инлайн в arguments даёт **315 500 байт**, пробивая бюджет аргументов 262 144 байт (максимум инлайн без запаса — 415 документов).

Для 100% соблюдения бюджетов во всех инструментах AiFina 2.0 действуют три обязательных паттерна [NEW IN AIFINA]:

- **Snapshot Keyset Pagination (page_size <= 500, по умолчанию 200, целевой потолок страницы <= 512 KiB):** списочные и отчётные тулы фиксируют снимок чтения (snapshot_lsn в PostgreSQL 19 с WAIT FOR LSN36 или snapshot_tx_id в SQLite), возвращают на первой странице точные общие итоги (grand_totals_minor) + до 200 строк (~126 КБ) + непрозрачный next_cursor, а в inputSchema закрепляют maximum: 500 для параметра limit (~315 КБ).

- **Content-Addressed ссылки Vaulter (ArtifactRef) вместо инлайн-пачек:** реестры из 500 банковских платёжек или выгрузки на 50 000 строк размещаются в блоб-хранилище Vaulter, а через ToolPort передаётся компактный дескриптор {"vaulter_artifact_id": "vlt_019afe...", "sha256": "...", "row_range": {"offset": 0, "limit": 500}} размером ~190 байт и URI ресурса MCP29.

- **Идемпотентный перехват и реплей RESULT_BUDGET_EXCEEDED:** если кастомный плагин формирует ответ тяжелее 1 048 576 байт UTF-8, CommandBusToolPort отбрасывает payload до записи в транспорт, формирует нормативный ToolError(code: 'RESULT_BUDGET_EXCEEDED', retryable: false) размером < 512 байт и сохраняет его в agt_idempotency (status = 'completed_err'), гарантируя мгновенный идемпотентный реплей ошибки при ретраях согласно требованиям L3.

### Интеграция ModelTransport с ControLLM, облачными РФ-моделями и локальным Air-Gap контуром

Контракт ModelTransport (package:agentools/platform_models.dart) [AGENTOOLS CORE] является строго proposal-only: реализация принимает ModelRequest и возвращает ModelResponse / Stream<ModelEvent>, не имея доступа к ToolPort или CommandBus (контролируется правилом custom_lint в CI). Поверх этого контракта работают две реализации [NEW IN AIFINA].

В облачном контуре ControLlmModelTransport маршрутизирует запросы в шлюз РФ-моделей AgentHub через двухфазный протокол резервирования квот ControLLM (reserve → settle / release)54. До отправки сетевого запроса к провайдеру вычисляется потолок стоимости хода max_credits и создаётся удержание ControLLM.reserve(idempotencyKey: turnRequestId, orgId: orgId, maxCredits: max_credits); при недостатке квоты запрос отклоняется до обращения к LLM с нулевым расходом55. После завершения ответа (или при обрыве клиентского стрима после генерации части токенов провайдером) вызывается ControLLM.settle(reservationId, actualCredits) с возвратом неизрасходованной разницы (max_credits - actualCredits), а при сетевом сбое или HTTP 5xx до начала генерации вызывается ControLLM.release(reservationId) со 100% разблокировкой резерва55.

В закрытом On-Prem Air-Gap и десктопном Standalone контуре подключается LocalOpenAiCompatibleModelTransport, работающий с локальным сервером инференса **vLLM (v0.34.0+**, в связке с библиотеками грамматически управляемого декодирования XGrammar / Outlines по JSON Schema 2020-12)58 или локальным **Ollama (2026)** со встроенной поддержкой structured outputs и streaming + tool calling60, переводя биллинг в режим локальной телеметрии agt_events.

### Обработка потери сети на мобильном и десктопе: dropPendingForConnectivityGap против facts_hash

Фрагмент кода

sequenceDiagram
    autonumber
    participant App as "Мобильный / Десктоп клиент AiFina"
    participant Coord as "AxiomaToolCoordinator"
    participant CLLM as "ControLLM (Quota Ledger)"
    participant Hub as "AgentHub / Локальный vLLM"

    App->>Coord: "Отправка сообщения пользователя (turn_id = T_77)"
    Coord->>CLLM: "1. reserve(idempotencyKey: T_77, maxCredits: 600)"
    CLLM-->>Coord: "reservation_id: RSV_77 (held: 600)"
    Coord->>Hub: "ModelTransport.stream(ModelRequest)"
    Hub-->>Coord: "ModelEvent(text_delta + partial_tool_call)"
    Coord-->>App: "SSE чанки стрима"
    Note over App,Coord: "Обрыв мобильной сети LTE/Wi-Fi"
    alt "Сценарий А: Обрыв ДО фиксации Proposal в agt_confirmation_tokens"
        App->>App: "dropPendingForConnectivityGap(turn_id: T_77) — сброс неполного чанка"
        Hub-->>Coord: "Завершение генерации на сервере (actualCredits: 340)"
        Coord->>CLLM: "2. settle(RSV_77, actual: 340, refund: 260)"
    else "Сценарий Б: Proposal P_88 уже сохранён в БД до потери связи"
        App->>Coord: "Реконнект -> syncPendingProposals(org_id, principal_id)"
        Coord->>Coord: "Сверка expires_at_ms > now И current_facts_hash == P_88.facts_hash"
        alt "facts_hash и ревизия документа НЕ изменились"
            Coord-->>App: "Proposal P_88 остаётся валидным для мгновенного approve"
        else "Данные в учёте изменились за время офлайна (facts_hash drift)"
            Coord->>Coord: "UPDATE P_88 SET status='dropped_offline' + авто-вызов _reprepare -> P_89"
            Coord-->>App: "Новый Proposal P_89 со свежим расчётом"
        end
    end

## 7. План Upstream-PR в packages/agentools и erp-sdk, CI-гейт на 213+ векторов и разбор 8 аварийных сценариев

### План продуктово-нейтральных Upstream-PR и разблокировка фаз (Phase 00, 07, 08, 09)

Все изменения в ~/projects/packages/agentools сохраняют 100% продуктовую нейтральность и синхронно обновляют инфраструктуру для AiResto, FlexCRM и Edufy:

| **ID PR** | **Целевой репозиторий** | **Состав изменений (строго продуктово-нейтральный)** | **Разблокируемые фазы** | **Маркировка** |
| --- | --- | --- | --- | --- |
| **PR-AGT-01** | packages/agentools (dart/) | Верификация под **Dart 3.13 / 3.14.1** (Flutter 3.50, релиз 11.11.2026)8; обновление agentools_mcp_dart до **mcp_dart: ^2.4.4** (McpProtocol.stable и McpProtocol.require2026, лимит входящего фрейма 10 MiB, AEAD-упаковка requestState для MRTR InputRequiredResult)2 | Phase 00, Phase 08 | [UPSTREAM PR] |
| **PR-AGT-02** | packages/agentools (php/) | Подъём матрицы agentools/sdk и agentools/laravel до **PHP 8.6.0** (релиз 19.11.2026: замена deprecated spl_object_hash() на spl_object_id(), контроль отсутствия SORT_LOCALE_STRING, обработка exit code 134 при OOM в воркерах очередей)61, **Laravel ^13.44.0** (поддержка PHP 8.6 от 25.11.2026)7 и **PostgreSQL 19** (ON CONFLICT DO SELECT и FORCE RLS)15 для FlexCRM и Edufy | Phase 00, Phase 09 | [UPSTREAM PR] |
| **PR-AGT-03** | packages/agentools (dart/ + php/) | Добавление опционального дескриптора внешней транзакции SqlTransactionHandle? externalTx в SqlEventStore, SqlIdempotencyStore и SqlConfirmationTokenStore, позволяющего объединять все 3 стора с бизнес-транзакцией хоста (AxiomaUnitOfWork / Laravel DB::transaction) | Phase 00, Phase 07, Phase 08 | [UPSTREAM PR] |
| **PR-AGT-04** | packages/agentools (conformance/) | Расширение канонического корпуса конформности с **213 до 225 векторов** (+12 векторов L3: откат внешнего externalTx, кросс-рантаймовый PHP 8.6 ↔ Dart 3.14 обмен ScenarioRunner step_key и отторжение модифицированного requestState в MCP 2026-07-28 MRTR) | Phase 00, Phase 09 | [UPSTREAM PR] |
| **PR-ERP-01** | packages/erp-sdk | Удаление неотслеживаемого прототипа packages/agentools_bridge; включение в основной workspace пакета **packages/axioma_agentools** (declared_level: L3, spec_rev: v1, sqlite3: ^3.5.0, drift: ^2.35.4, миграции agt_* в axioma_data)4 | Phase 00 | [UPSTREAM PR] |
| **PR-ERP-02** | packages/erp-sdk | Перевод axioma_mcp и axioma_assistant на axioma_agentools: удаление HostMcpRegistry, ConfirmationPackage и AssistantPendingActions; подключение PdpCommitAuthorizer, StructuredDiffPreviewBuilder и AxiomaEntityToolSynthesizer | Phase 07, Phase 08 | [UPSTREAM PR] |
| **PR-ERP-03** | packages/erp-sdk (.github/workflows/) | Блокирующий CI-гейт agentools-l3-conformance: прогон всех **213+ векторов (L1: 126 + L2: 56 + L3: 31+)**, оракула jcs-parity.json, проверки отторжения **51 мутанта (p6.2-admission)** и запрета импорта agentools_testkit.dart в lib/ параллельно на **SQLite ^3.5.0 WAL** и **PostgreSQL 19.0** под ролью axioma_app (NOSUPERUSER NOBYPASSRLS)13 | Phase 00, Phase 07, Phase 08, Phase 09 | [UPSTREAM PR] |

### Инженерный разбор 8 граничных аварийных сценариев (Failure Modes)

- **Гонка двух параллельных approve одного токена в двух вкладках браузера:** оба stateless HTTP-запроса одновременно выполняют UPDATE agt_confirmation_tokens SET status = 'committed', resolved_at_ms = $now WHERE org_id = $org AND token_hash = $H AND principal_id = $U AND status = 'pending' AND expires_at_ms > $now RETURNING committed_cmd_id, proposal_id. Блокировка строки СУБД пропускает ровно один запрос (1 строка в RETURNING), который проводит команду в CommandBus. Второй запрос получает 0 строк: при совпадении idempotency_key он идемпотентно возвращает закэшированный ToolExecutionResult из agt_idempotency, а при различии ключей — детерминированный ToolError(code: 'TOKEN_ALREADY_REDEEMED'), полностью исключая задвоение проводки в Главной книге.

- **Дрейф схемы плагина или доработки Studio (DescriptorDrift) между prepare и commit:** если после подготовки Proposal P1 (descriptor_digest = D_v14) администратор публикует ревизию 15 в AiFina Studio (меняя inputSchema тула usr_doc_post_putevoy_list на D_v15), вызов ConfirmationService.commit обнаруживает несовпадение D_v14 != D_v15 до обращения к ToolPort, выбрасывает нормативный DescriptorDrift, переводит старый токен в терминальный отказ с записью в agt_events и инициирует в UI чистый _reprepare по схеме ревизии 15.

- **Пробой бюджета 1 MiB (1 048 576 байт) на большом отчёте или стороннем плагине:** если инструмент пытается вернуть канонический UTF-8 JSON размером 1 450 000 байт, CommandBusToolPort перехватывает превышение лимита 1 048 576 байт до сериализации ответа, отбрасывает объёмный объект, формирует ToolError(code: 'RESULT_BUDGET_EXCEEDED', retryable: false) и сохраняет его в agt_idempotency (status = 'completed_err'). Повторные вызовы с тем же idempotencyKey мгновенно воспроизводят сохранённую ошибку без повторного выполнения тяжёлого SQL-запроса.

- **Падение шага 4 из 6 в ScenarioRunner и сбой обратной компенсации (CompensationFailed):** при отказе на шаге s04_revalue_fx_balances в month_close_assisted_saga раннер запускает обратную цепочку compensate (s03, затем s02) с детерминированными JCS-ключами phase: "compensate". Если после исчерпания ретраев компенсация s02 завершается сбоем соединения или инварианта, ScenarioRunner фиксирует в agt_scenario_runs терминальный исход **ScenarioOutcome.CompensationFailed**, блокирует повторное закрытие периода, пишет событие инцидента в agt_events и формирует карточку ручного разбора главбуху с точным перечнем уже сторнированных (s03) и ожидающих сторно (s02) документов.

- **Косвенная Prompt Injection из текста счёта с попыткой вызвать write или ai_forbidden тул без токена:** вредоносная инструкция в поле НаименованиеТовара входящего УПД (**OWASP ASI01 / ASI02**)22 блокируется эшелонированно: ModelTransport является proposal-only и физически не может исполнить ToolPort; платёжный тул bank_send_payment_order закрыт флагом ai_forbidden = true (INV-ASSIST-1); а попытка вызвать легитимный write-тул ap_post_supplier_act лишь порождает Proposal в статусе pending, на карточке которого ProvenanceGate подсвечивает происхождение реквизитов из недоверенного внешнего документа (UntrustedDocumentEnvelope), требуя явного человеческого commit20.

- **Отзыв прав бухгалтера или закрытие учётного периода до момента commit (TOCTOU, OWASP ASI03):** если между утренним prepare и вечерним approve финансовый директор закрыл период 2026-11 или администратор отозвал у сотрудника роль accountant_gl, вызов PdpCommitAuthorizer внутри транзакции commit перепроверяет живое состояние axioma_authz и gl_accounting_periods (FOR SHARE)22, откатывает бизнес-транзакцию и фиксирует в agt_events.audit_reason (<= 1 024 байт) детерминированный отказ PERIOD_CLOSED_AT_COMMIT или PERMISSION_REVOKED_AT_COMMIT.

- **Межтенантная подмена requestState / proposalId по MCP 2026-07-28 (Confused Deputy):** попытка клиента из организации org_B подтвердить перехваченный requestState или proposal_id организации org_A23 пресекается на трёх независимых уровнях: проверкой AEAD-тега requestState с привязкой к AAD `org_B |

| principal_B[cite: 12, 23], предикатомWHERE org_id = $org_B AND principal_id = doc, $input, $runId)отправляет вAiFinaтот же самый JCS SHA-256 ключ04644aa6..., получает сохранённый invoice_idчерезON CONFLICT DO SELECT[cite: 37, 38] изagt_idempotencyбез создания дубликата счёта и штатно доводит сагу доScenarioOutcome.Completed`.

#### Источники

- MCP Specification Version Tracker (2026), [https://nhimg.org/mcp-spec-version-tracker](https://nhimg.org/mcp-spec-version-tracker)

- [https://pub.dev/packages/mcp_dart/versions](https://pub.dev/packages/mcp_dart/versions)

- [https://pub.dev/packages/mcp_dart](https://pub.dev/packages/mcp_dart)

- sqlite3 3.9.1 changelog | Dart package - pub.dev, [https://pub.dev/packages/sqlite3/versions/3.9.1/changelog](https://pub.dev/packages/sqlite3/versions/3.9.1/changelog)

- [https://pub.dev/packages/drift/changelog](https://pub.dev/packages/drift/changelog)

- RFC 8785: JSON Canonicalization Scheme (JCS), [https://www.rfc-editor.org/info/rfc8785/](https://www.rfc-editor.org/info/rfc8785/)

- Form Request Model Lookups and PHP 8.6 Support in Laravel 13.44, [https://laravel-news.com/laravel-13-44-0](https://laravel-news.com/laravel-13-44-0)

- Dart language evolution, [https://dart.dev/resources/language/evolution](https://dart.dev/resources/language/evolution)

- ФСБУ 27/2021 - документы и документооборот - Правовест Аудит, [https://pravovest-audit.ru/nashi-statii-nalogi-i-buhuchet/fsbu-27-2021-6-pravil-dlya-dokumentov-i-dokumentooborota/](https://pravovest-audit.ru/nashi-statii-nalogi-i-buhuchet/fsbu-27-2021-6-pravil-dlya-dokumentov-i-dokumentooborota/)

- MCP Specification Version History and Changelog - eSEOspace, [https://eseospace.com/blog/mcp-specification-changelog/](https://eseospace.com/blog/mcp-specification-changelog/)

- Overview - What is the Model Context Protocol (MCP)?, [https://modelcontextprotocol.io/specification/2026-07-28/basic](https://modelcontextprotocol.io/specification/2026-07-28/basic)

- [https://www.maximem.ai/blog/mcp-2026-07-28-migration-errors](https://www.maximem.ai/blog/mcp-2026-07-28-migration-errors)

- PostgreSQL 19 Released!, [https://www.postgresql.org/about/news/postgresql-19-released-3449/](https://www.postgresql.org/about/news/postgresql-19-released-3449/)

- PostgreSQL 19: что нового и как обновиться с 17 или 18 - Tproger, [https://tproger.ru/articles/postgresql-19-chto-novogo-i-kak-obnovitsya-s-17-ili-18](https://tproger.ru/articles/postgresql-19-chto-novogo-i-kak-obnovitsya-s-17-ili-18)

- PostgreSQL Row-Level Security With EF Core and Npgsql, [https://milanjovanovic.tech/blog/postgres-row-level-security-with-ef-core](https://milanjovanovic.tech/blog/postgres-row-level-security-with-ef-core)

- REST API Documentation for Developers - Cigo Tracker, [https://app.cigotracker.com/api](https://app.cigotracker.com/api)

- Flutter 3.50 Release Date: Out November 11, What Changed, [https://devopen.io/flutter-3-50-release-date/](https://devopen.io/flutter-3-50-release-date/)

- The 2026-07-28 MCP Specification Becomes Stateless-First, [https://azukiazusa.dev/en/blog/mcp-stateless/](https://azukiazusa.dev/en/blog/mcp-stateless/)

- [https://pub.dev/packages/mcp_dart/versions/2.4.2/changelog](https://pub.dev/packages/mcp_dart/versions/2.4.2/changelog)

- [https://arxiv.org/pdf/2609.18411](https://arxiv.org/pdf/2609.18411)

- LangGraph interrupts, SDK approvals and MCP elicitation - Deliverd, [https://deliverd.dev/vs/framework-pauses](https://deliverd.dev/vs/framework-pauses)

- OWASP Top 10 for Agentic Applications (2026): How to Actually Test, [https://www.cisoplatform.com/profiles/blogs/owasp-top-10-agentic-applications-2026-ai-agent-testing-guide](https://www.cisoplatform.com/profiles/blogs/owasp-top-10-agentic-applications-2026-ai-agent-testing-guide)

- MCP Tasks, Elicitation and Skills: Authorization Checks - Permit.io, [https://www.permit.io/blog/mcp-tasks-elicitation-authorization](https://www.permit.io/blog/mcp-tasks-elicitation-authorization)

- When Does an AI Agent Need a Human in the Loop? - AvePoint, [https://www.avepoint.com/blog/strategy-blog/human-in-the-loop-ai](https://www.avepoint.com/blog/strategy-blog/human-in-the-loop-ai)

- Noma researchers showed an Agentforce CRM data leak · Above, [https://www.above.security/insider-threat-cases/salesforce-agentforce-forcedleak](https://www.above.security/insider-threat-cases/salesforce-agentforce-forcedleak)

- Salesforce Vulnerability Chain Exposes AI Agent Risks - Security Buzz, [https://securitybuzz.com/cybersecurity-news/salesforce-vulnerability-chain-exposes-ai-agent-risks/](https://securitybuzz.com/cybersecurity-news/salesforce-vulnerability-chain-exposes-ai-agent-risks/)

- System Design: A Breakdown of Temporal's Internal Architecture by, [https://medium.com/data-science-collective/system-design-series-a-step-by-step-breakdown-of-temporals-internal-architecture-52340cc36f30](https://medium.com/data-science-collective/system-design-series-a-step-by-step-breakdown-of-temporals-internal-architecture-52340cc36f30)

- What to Expect in Salesforce in 2026: The Year of Agentic Execution, [https://www.intigris.nl/blog-posts/salesforce-in-2026](https://www.intigris.nl/blog-posts/salesforce-in-2026)

- Tools - What is the Model Context Protocol (MCP)?, [https://modelcontextprotocol.io/specification/draft/server/tools](https://modelcontextprotocol.io/specification/draft/server/tools)

- MCP Tool Annotations: Hints, Defaults and Trust, [https://mcp-beast.ai/blog/mcp-tool-annotations](https://mcp-beast.ai/blog/mcp-tool-annotations)

- MCP Tool Annotations: What readOnlyHint and destructiveHint Mean, [https://mcp.tc/blog/mcp-tool-annotations](https://mcp.tc/blog/mcp-tool-annotations)

- MCP Tool Annotations: Every Hint and Its Default Value - Marc Nuri, [https://blog.marcnuri.com/mcp-tool-annotations-introduction](https://blog.marcnuri.com/mcp-tool-annotations-introduction)

- Support MCP protocol version 2026-07-28 (v4) · Issue #7024 - GitHub, [https://github.com/Effect-TS/effect/issues/7024](https://github.com/Effect-TS/effect/issues/7024)

- MCP-2026-07-28-版本修订解读 - AutoBOM, [https://autobom.cn/archives/mcp-2026-07-28-ban-ben-xiu-ding-jie-du](https://autobom.cn/archives/mcp-2026-07-28-ban-ben-xiu-ding-jie-du)

- Agent Security: Prompt Injection and the OWASP Agentic Top 10, [https://agentengineering.org/articles/agent-security-prompt-injection-and-the-owasp-agentic-top-10/](https://agentengineering.org/articles/agent-security-prompt-injection-and-the-owasp-agentic-top-10/)

- PostgreSQL® 19 and native trusted extensions now available on, [https://aiven.io/blog/postgresqlr-19-and-native-trusted-extensions-now-available-on-aiven](https://aiven.io/blog/postgresqlr-19-and-native-trusted-extensions-now-available-on-aiven)

- PostgreSQL 19 Released! - Medium, [https://medium.com/@asacrew/postgresql-19-released-b0f0c1aff1d8](https://medium.com/@asacrew/postgresql-19-released-b0f0c1aff1d8)

- PostgreSQL 19: What's New, What Breaks and When to Upgrade, [https://getvoroa.com/blog/postgresql-19-whats-new/](https://getvoroa.com/blog/postgresql-19-whats-new/)

- Top 100 Technical Product Manager Interview Questions & Answers, [https://www.techinterviewprep.io/roles/technical-product-manager/qa](https://www.techinterviewprep.io/roles/technical-product-manager/qa)

- Postgres Row Level Security (RLS) | PostgreSQL How-to Guide, [https://www.bytebase.com/reference/postgres/how-to/postgres-row-level-security/](https://www.bytebase.com/reference/postgres/how-to/postgres-row-level-security/)

- Как проверять контрагента в 2026 году. Новый стандарт - Главбух, [https://www.glavbukh.ru/news/55155-kak-proveryat-kontragenta-v-2026-godu-novyy-standart](https://www.glavbukh.ru/news/55155-kak-proveryat-kontragenta-v-2026-godu-novyy-standart)

- Как исчислять НДС по новым правилам с 2026 года | ФНС России, [https://www.nalog.gov.ru/rn25/news/activities_fts/16590316/](https://www.nalog.gov.ru/rn25/news/activities_fts/16590316/)

- Расчеты с поставщиками в 2026 году: счет 60, НДС 22% и УПД 5.03, [https://www.fd.ru/articles/166377-raschety-s-postavshchikami-v-2026-godu-schet-60-nds-22-i-upd-5-03-statgb](https://www.fd.ru/articles/166377-raschety-s-postavshchikami-v-2026-godu-schet-60-nds-22-i-upd-5-03-statgb)

- Glossary | Temporal Documentation, [https://docs.temporal.io/glossary](https://docs.temporal.io/glossary)

- JCS Canonicalisation Discipline for Agentic-Payment Receipts - IETF, [https://www.ietf.org/archive/id/draft-hopley-x402-canonicalisation-jcs-v1-02.html](https://www.ietf.org/archive/id/draft-hopley-x402-canonicalisation-jcs-v1-02.html)

- Как исправить ошибку в регистре бухучета, [https://e.glavbukh.ru/977385](https://e.glavbukh.ru/977385)

- Всё об исправлениях в бухгалтерских документах: правила, [https://ab-express.ru/articles/vsyo-ob-ispravleniyah-v-buhgalterskih-dokumentah-pravila-sposoby-primery/](https://ab-express.ru/articles/vsyo-ob-ispravleniyah-v-buhgalterskih-dokumentah-pravila-sposoby-primery/)

- ФСБУ 27/2021 «Документы и документооборот в бухгалтерском, [https://www.v2b.ru/articles/fsbu-27-2021-dokumenty-i-dokumentooborot-v-buhgalterskom-uchete/](https://www.v2b.ru/articles/fsbu-27-2021-dokumenty-i-dokumentooborot-v-buhgalterskom-uchete/)

- Новые форматы НДС с 1 июля 2026 года: что изменилось, [https://www.1cbit.ru/blog/novye-formaty-nds-s-1-iyulya-2026-goda-chto-izmenitsya-i-kak-podgotovitsya/](https://www.1cbit.ru/blog/novye-formaty-nds-s-1-iyulya-2026-goda-chto-izmenitsya-i-kak-podgotovitsya/)

- Проверка контрагентов — должная осмотрительность по ст. 54.1, [https://background-check.ru/contragent/](https://background-check.ru/contragent/)

- ТОП-15 сервисов проверки контрагентов: лучшие программы в, [https://okocrm.com/blog/top-servisov-proverki-kontragentov-luchshie-programmy/](https://okocrm.com/blog/top-servisov-proverki-kontragentov-luchshie-programmy/)

- PHP 8.6 Is Out: Should Your Laravel App Upgrade Now? - CodeBrisk, [https://codebrisk.com/blog/php-8-6-laravel-upgrade](https://codebrisk.com/blog/php-8-6-laravel-upgrade)

- summae/docs/handbuch/README.md at main - GitHub, [https://github.com/Superheld/summae/blob/main/docs/handbuch/README.md](https://github.com/Superheld/summae/blob/main/docs/handbuch/README.md)

- AI & Infrastructure - Alguna Docs, [https://alguna.com/docs/quickstarts/ai](https://alguna.com/docs/quickstarts/ai)

- Reserve-and-Settle: Never Overspend a Credit Balance - nRouter, [https://nrouter.ai/blog/engineering/reserve-and-settle-credit-safety](https://nrouter.ai/blog/engineering/reserve-and-settle-credit-safety)

- AI FinOps: The Complete Guide to Controlling AI Agent Costs, [https://praesidia.ai/guides/ai-finops](https://praesidia.ai/guides/ai-finops)

- draft-das-ai-inference-exposure-settlement-00 - IETF Datatracker, [https://datatracker.ietf.org/doc/draft-das-ai-inference-exposure-settlement/](https://datatracker.ietf.org/doc/draft-das-ai-inference-exposure-settlement/)

- vLLM 上手：让开源大模型跑出生产级吞吐 - 霏乐科技, [https://www.finer.net.cn/blog/vllm-local-deploy-guide](https://www.finer.net.cn/blog/vllm-local-deploy-guide)

- Daily Papers - Hugging Face, [https://huggingface.co/papers?q=blueprint](https://huggingface.co/papers?q=blueprint)

- Ollama 2026 工具链实践：本地大模型接入OpenAI 兼容API 与Agent, [https://blog.csdn.net/weixin_35750483/article/details/171366244](https://blog.csdn.net/weixin_35750483/article/details/171366244)

- Laravel 13 on PHP 8.6: What Composer Says Today - NiharDaily, [https://www.nihardaily.com/posts/laravel-13-on-php-86-what-composer-says-today](https://www.nihardaily.com/posts/laravel-13-on-php-86-what-composer-says-today)

- PHP 8.6: New Features, Breaking Changes, and Why Laravel Isn't, [https://blog.authon.dev/whats-new-in-php-8-6-features-deprecations-bc-breaks](https://blog.authon.dev/whats-new-in-php-8-6-features-deprecations-bc-breaks)

- Laravel: первый проект с нуля и CRUD на SQLite в 2026 году, [https://proglib.io/p/sozdaem-pervyy-proekt-na-laravel-13-s-nulya-i-crud-zametok-v-2026-godu-2026-11-29](https://proglib.io/p/sozdaem-pervyy-proekt-na-laravel-13-s-nulya-i-crud-zametok-v-2026-godu-2026-11-29)
