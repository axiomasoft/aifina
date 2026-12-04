# Единая каноническая архитектура интеграции AgenTools (spec/v1, L3, MCP 2026-07-28) в платформу AiFina 2.0 и экосистему Axioma

Настоящая спецификация определяет единую промышленную архитектуру интеграции протокола и SDK axiomasoft/agentools (spec/v1, spec/platform/v1, уровень конформности **L3**, **213/213** кросс-языковых векторов и отторжение **51** мутанта) во все три контура платформы **AiFina 2.0** по состоянию на декабрь 2026 года: клиентский продуктовый AI-контур собственника и бухгалтера, транзакционный ИИ-конструктор AiFina Studio (+ axioma_dev_mcp) и федеративный межсистемный контур PHP 8.6 ↔ Dart 3.13 (FlexCRM / Edufy ↔ AiFina / AiResto)1. Вместо параллельного развития несовместимых по проводу примитивов в axioma_assistant и axioma_mcp в основной workspace монорепозитория вводится пакет erp-sdk/packages/axioma_agentools ([UPSTREAM PR], заменяющий неотслеживаемый L1-прототип agentools_bridge), реализующий персистентные сторы AgenTools непосредственно поверх единого слоя хранения axioma_data: sqlite3: ^3.5.0 и drift: ^2.35.4 в режиме WAL STRICT для Standalone и **PostgreSQL 19** с ENABLE + FORCE ROW LEVEL SECURITY для Cloud и On-Prem4.

Архитектура опирается на прямое структурное соответствие между двухфазным протоколом ConfirmationService (prepare → edit → approve/reject → commit) в [AGENTOOLS CORE] и stateless-моделью стандарта **MCP 2026-07-28**, упразднившего initialize-хендшейк и серверные сессии в пользу пер-запросного конверта _meta и механизма Multi Round-Trip Requests (InputRequiredResult / requestState / inputResponses)8. Модельный адаптер (ModelTransport) физически изолирован от ToolPort и соединений СУБД; любое действие с sideEffect: 'write' | 'irreversible' защищено криптографической привязкой токена подтверждения к кортежу (principal, argsFingerprint, descriptorDigest, expectedRevision, factsHash) в канонизации **RFC 8785 JCS**12, повторной авторизацией PermissionCommitAuthorizer в axioma_authz PDP внутри единой ACID-транзакции с CommandBus (cmd_receipt) и тройным барьером против прямых денежных проводок ИИ (ai_forbidden = true, INV-ASSIST-1..7). Консолидация ликвидирует технический долг ветки INT-002 branch B и разблокирует Phase 00, Phase 07, Phase 08 и Phase 09.

## 1. Консолидация стека: AgenTools (L1–L3) как единое ядро вместо дублирования в axioma_assistant/mcp

### Разделение ролей пакетов и ликвидация дублирующих подсистем

Фрагментация текущего состояния erp-sdk вызвана тем, что axioma_mcp поддерживает собственный диспетчер HostMcpRegistry, axioma_assistant хранит неподтверждённые вызовы в кастомном ConfirmationPackage и таблице AssistantPendingActions, а неотслеживаемый agentools_bridge поднимает вторую базу BridgeDatabase на устаревшем sqlite3: ^2.9.05. Целевая архитектура выстраивает строгую пятиуровневую вертикаль без пересечения зон ответственности.

На нижнем протокольном уровне располагается package:agentools/agentools.dart ([AGENTOOLS CORE], чистый Dart ^3.13.0, 0 зависимостей от Flutter и mcp_dart)2. Он владеет контрактами ToolPort, ToolDescriptor (имя ^[a-z][a-z0-9]*(_[a-z0-9]+)+$ длиной до 64 символов, обязательное 4-строчное описание Purpose / Call when / Required arguments / Example, inputSchema по стандарту JSON Schema 2020-1213, ToolAnnotations и ActionProfile в _meta["dev.agentools/action"]), расчётом DescriptorDigest и ArgumentsFingerprint по RFC 8785 JCS12, двухфазным ConfirmationService (Proposal, ConfirmationJournalSupport, PermissionCommitAuthorizer), линейным оркестратором саг ScenarioRunner (до 64 шагов с compensate), координатором IdempotencyCoordinator, журналом EventStore / ActionJournal / ActionReducer, интерфейсами SqlEventStore, SqlIdempotencyStore, SqlConfirmationTokenStore и модулем platform_models.dart (ModelRequest, ModelResponse, ModelEvent, строго proposal-only ModelTransport). Проводной уровень закрывает package:agentools_mcp_dart/agentools_mcp_dart.dart ([AGENTOOLS CORE]) с адаптером McpDartTransport поверх mcp_dart: ^2.4.4, обеспечивающим работу по **MCP 2026-07-28** и dual-era совместимость с клиентами ревизии 2025-11-2514.

Мостовой уровень образует отслеживаемый пакет erp-sdk/packages/axioma_agentools ([UPSTREAM PR], declared_level: L3, spec_rev: v1), содержащий полностью stateless AxiomaToolCoordinator, SQL-сторы поверх axioma_data, авторизатор AxiomaPdpCommitAuthorizer поверх axioma_authz, реестр превью PreviewBuilderRegistry (StructuredDiffPreview) и транзакционную сцепку с CommandBus. Над ним пакеты axioma_mcp и axioma_assistant ([EXISTING ERP-SDK], рефакторинг в [UPSTREAM PR]) превращаются в тонкие фасады: axioma_mcp отвечает исключительно за OAuth 2.1 Resource Server (RFC 8707, RFC 9728, RFC 9207, Client ID Metadata Documents)17, публикацию MCP-ресурсов (resources/read, subscriptions/listen19) и промптов (prompts/get20), делегируя все tools/list и tools/call в McpDartTransport; axioma_assistant удаляет собственные таблицы подтверждений и управляет UI-стримингом карточек Proposal, биллингом ControLLM, проверками INV-ASSIST-1..7 и штатными расширениями packages/agentools/extensions/ (loqum для голосовых квитанций, chatom для мессенджер-каналов, KnowKit из extensions/knowledge для read-only поиска по НК РФ и ПБУ, scheduler для регламентного запуска саг, тогда как filament используется на PHP-стороне в FlexCRM и Edufy).

Фрагмент кода

flowchart TB
    subgraph Clients["Внешние и внутренние клиенты (Stateless HTTP / Stdio / In-Process)"]
        UI["AiFina 2.0 Flutter UI (Owner / Accountant)"]
        StudioUI["AiFina Studio UI + axioma_dev_mcp"]
        ExtMCP["External MCP 2026-07-28 (Claude Desktop / Cursor / Antigravity)"]
        PhpPeer["FlexCRM & Edufy (PHP 8.6 agentools/sdk + Filament)"]
    end

    subgraph Facades["Фасадный слой erp-sdk (Тонкие адаптеры без дублирования)"]
        Assistant["axioma_assistant (UX Loop, INV-ASSIST-1..7, ControLLM, loqum/chatom/KnowKit)"]
        McpFacade["axioma_mcp (OAuth 2.1 RS, Resources, Subscriptions)"]
    end

    subgraph AgenToolsCore["Ядро протокола packages/agentools (spec/v1, 213 векторов L1-L3)"]
        McpTrans["agentools_mcp_dart: McpDartTransport (2026-07-28 MRTR + Dual-Era)"]
        ConfSvc["ConfirmationService (Proposal: prepare -> edit -> commit / reject)"]
        SagaRun["ScenarioRunner (Linear 64-Step Saga + JCS Step Keys + compensate)"]
        IdemCoord["IdempotencyCoordinator (Byte Budgets: 256KiB / 1MiB / 2MiB)"]
        ModelPort["platform_models: ModelTransport (Strictly Proposal-Only)"]
        Journal["ActionJournal + ActionReducer (EventStore Contract)"]
    end

    subgraph BridgeL3["Мост erp-sdk/packages/axioma_agentools (Level L3)"]
        Coord["AxiomaToolCoordinator (100% Stateless, StructuredDiffPreview)"]
        PdpAuth["AxiomaPdpCommitAuthorizer (Re-Authz + Period Lock + FactsHash)"]
        PortImpl["AxiomaToolPort (Maps ToolCall -> Domain Command / SemanticQuery)"]
        SqlStores["AxiomaSqlEventStore + SqlIdempotencyStore + SqlConfirmationTokenStore"]
    end

    subgraph Kernel["Транзакционное ядро erp-sdk"]
        Authz["axioma_authz PDP (RBAC / ABAC / ai_forbidden)"]
        CmdBus["CommandBus + CommandStore (cmd_receipt Co-Commit)"]
        DataLayer["axioma_data (SQLite 3.5+ WAL STRICT / PostgreSQL 19 FORCE RLS)"]
    end

    UI --> Assistant
    StudioUI --> McpFacade
    ExtMCP --> McpFacade
    PhpPeer --> McpFacade

    Assistant --> Coord
    Assistant --> ModelPort
    McpFacade --> McpTrans
    McpTrans --> Coord

    Coord --> ConfSvc
    Coord --> SagaRun
    Coord --> IdemCoord
    SagaRun --> IdemCoord
    ConfSvc --> Journal
    ConfSvc --> PdpAuth
    IdemCoord --> PortImpl

    PdpAuth --> Authz
    PortImpl --> CmdBus
    ConfSvc --> SqlStores
    IdemCoord --> SqlStores
    Journal --> SqlStores
    CmdBus --> DataLayer
    SqlStores --> DataLayer

Ниже приведена диаграмма классов ключевых интерфейсов ядра и моста axioma_agentools:

Фрагмент кода

classDiagram
    class ToolPort {
        <<interface>>
        +call(String tool, Map arguments, String idempotencyKey) ToolExecutionResult
    }
    class ConfirmationService {
        +prepare(ToolDescriptor desc, Map args, String principal, Map preview) ProposalTicket
        +edit(String proposalId, String rawToken, Map newArgs, Map newPreview) ProposalTicket
        +reject(String proposalId, String rawToken, String reason) void
        +commit(String proposalId, String rawToken, String idempotencyKey) ToolExecutionResult
    }
    class PermissionCommitAuthorizer {
        <<interface>>
        +authorizeCommit(Proposal proposal, String principal) CommitAuthzDecision
    }
    class ModelTransport {
        <<interface>>
        +stream(ModelRequest request) Stream~ModelEvent~
    }
    class AxiomaToolCoordinator {
        +invokeStateless(ToolInvocationRequest req) CoordinatorResponse
        +editAndCommit(String proposalId, String rawToken, Map patch, String idemKey) ToolExecutionResult
        +reprepareDeterministic(String proposalId, String principal) ProposalTicket
    }
    class AxiomaPdpCommitAuthorizer {
        +authorizeCommitWithinTx(SqlTx tx, Proposal proposal, String principal) CommitAuthzDecision
    }
    class AxiomaToolPort {
        +callWithinTx(SqlTx tx, String tool, Map args, String idemKey) ToolExecutionResult
    }

    AxiomaToolCoordinator --> ConfirmationService : orchestrates
    AxiomaToolCoordinator --> ToolPort : reads/drafts via IdempotencyCoordinator
    ConfirmationService --> PermissionCommitAuthorizer : verifies at commit
    AxiomaPdpCommitAuthorizer ..|> PermissionCommitAuthorizer : implements over axioma_authz
    AxiomaToolPort ..|> ToolPort : dispatches to CommandBus

| **Исходный артефакт** | **Текущий пакет** | **Статус миграции** | **Каноническая замена в целевом стеке** | **Маркировка** |
| --- | --- | --- | --- | --- |
| BridgeDatabase, DriftEventLog, DriftIdempotencyStore, DriftSessionStore | agentools_bridge (untracked) | **УДАЛИТЬ** (ликвидация второй БД и sqlite3: ^2.9.0) | AxiomaSqlEventStore, AxiomaSqlIdempotencyStore, AxiomaSqlConfirmationTokenStore поверх axioma_data (sqlite3: ^3.5.0 + PG 19)4 | [UPSTREAM PR] |
| ErpToolCoordinator (_pendingToken, _invalidatedTokens, 'Create order') | agentools_bridge (untracked) | **ПЕРЕПИСАТЬ В axioma_agentools** | AxiomaToolCoordinator (0 полей состояния в памяти, продуктово-нейтральный PreviewBuilderRegistry) | [UPSTREAM PR] |
| voice_order_orchestrator.dart, menu_order_store | agentools_bridge (untracked) | **ВЫНЕСТИ ИЗ erp-sdk** | Перенос ресторанной логики в AiResto; в AiFina — сага voice_owner_briefing_and_action (ScenarioRunner + loqum) | [NEW IN AIFINA] |
| HostMcpRegistry (собственная маршрутизация тулов) | axioma_mcp | **СОКРАТИТЬ ДО ФАСАДА** | Единый AxiomaToolCatalog (ToolDescriptor) + проводной McpDartTransport (MCP 2026-07-28)15 | [EXISTING ERP-SDK] + [UPSTREAM PR] |
| ConfirmationPackage | axioma_assistant | **УДАЛИТЬ** | Протокольный Proposal (proposalId, proposalVersion, argsFingerprint, descriptorDigest, preview) | [AGENTOOLS CORE] |
| AssistantPendingActions (отдельная таблица) | axioma_assistant | **УДАЛИТЬ** | Таблица agt_confirmation_tokens (SqlConfirmationTokenStore) + проекция ActionReducer из agt_events | [UPSTREAM PR] |
| Прямые HTTP-вызовы LLM из ассистента | axioma_assistant | **ЗАМЕНИТЬ КОНТРАКТОМ** | Декорированный ModelTransport (ControLlmBillingModelTransport → AgentHub / Ollama / vLLM) | [AGENTOOLS CORE] + [NEW IN AIFINA] |
| Императивные многошаговые сценарии в Dart | axioma_assistant | **ЗАМЕНИТЬ САГАМИ** | Декларативные JSON-сценарии spec_rev: 'v1' на ScenarioRunner (запуск вручную или из extensions/scheduler) | [AGENTOOLS CORE] + [NEW IN AIFINA] |

### Инженерный SOTA-бенчмарк 2026 года

Спецификация **MCP 2026-07-28** перевела протокол в полностью stateless-архитектуру, удалив initialize-рукопожатие (SEP-2575), сессионный заголовок Mcp-Session-Id (SEP-2567) и инициируемые сервером запросы (SEP-2322)8. Каждый запрос обязан нести HTTP-заголовки MCP-Protocol-Version: 2026-07-28, Mcp-Method и Mcp-Name, а также конверт params._meta с полями io.modelcontextprotocol/protocolVersion, io.modelcontextprotocol/clientInfo и io.modelcontextprotocol/clientCapabilities, тогда как списочные ответы tools/list несут resultType, ttlMs и cacheScope9. Как показал разбор архитектуры MCP 2026 от Christian Posta (Solo.io), фильтрация на сетевых шлюзах только по заголовку Mcp-Name уязвима к подмене имени тула в JSON-RPC теле22, поэтому McpDartTransport принудительно сверяет Mcp-Name с params.name и возвращает HTTP 400 при малейшем расхождении9. Поскольку стандартные ToolAnnotations (readOnlyHint, destructiveHint, idempotentHint, openWorldHint) по спецификации MCP являются лишь недоверенными подсказками для клиента23, AgenTools передаёт нормативный ActionProfile в ключе _meta["dev.agentools/action"] (соблюдая правило MCP о резервировании только тех префиксов, где второй сегмент равен modelcontextprotocol или mcp13).

Для клиентов, декларирующих clientCapabilities.elicitation.form (Claude Desktop, Claude Code 2.1+, Cursor, Antigravity)9, двухфазный протокол AgenTools отображается на нативный цикл Multi Round-Trip Requests (MRTR)10. На Раунде 1 вызов tools/call для write/irreversible-инструмента выполняет ConfirmationService.prepare(), сохраняет хэш токена в БД и возвращает InputRequiredResult (resultType: "input_required", объект inputRequests.agentools_confirm с методом "elicitation/create", схемой requestedSchema и строкой requestState)11. Согласно требованиям безопасности MCP 2026-07-28, requestState рассматривается сервером как контролируемый атакующим ввод, не гарантирующий одноразовости сам по себе10: McpDartTransport упаковывает в requestState AEAD-шифротекст (ChaCha20-Poly1305) кортежа (org_id, principal_id, proposal_id, proposal_version, exp_ms) без включения секретов, а одноразовость обеспечивается CAS-транзакцией в agt_confirmation_tokens. На Раунде 2 клиент повторяет tools/call с новым JSON-RPC id10, возвращая requestState и inputResponses.agentools_confirm (action: "accept" | "decline" | "cancel" и поля формы в content)11: decline/cancel вызывает reject(), изменённый content при accept запускает edit() + commit(), неизменённый accept — атомарный commit(). Если внешний клиент не объявил elicitation, сервер во избежание ошибки -32021 MissingRequiredClientCapability9 возвращает resultType: "complete" со структурой Proposal и ссылкой на подтверждение в веб-интерфейсе AiFina (строго без пред-аутентифицированных bearer-параметров в URL30).

В части оркестрации бизнес-процессов линейный ScenarioRunner (<= 64 шагов, без произвольных циклов и условных переходов назад) решает фундаментальную проблему Тьюринг-полных движков класса Temporal: когда структуру или параметры workflow формирует ИИ, произвольный императивный код порождает недетерминированные падения при деплое новых версий воркеров и неконтролируемые каскады ретраев. Декларативный JSON-документ spec_rev: 'v1' допускает полную статическую верификацию графа зависимостей input_map, булевых предикатов when и парных компенсаций compensate до выполнения первого шага, а ключи идемпотентности шагов детерминированно выводятся через JCS на обоих языках (PHP и Dart).

| **Характеристика безопасности HITL** | **LangGraph 1.2+ (interrupt)** | **OpenAI Agents SDK (needsApproval)** | **Anthropic Claude Agent SDK (canUseTool)** | **Salesforce Agentforce (isConfirmationRequired)** | **AgenTools (spec/v1 L3 + axioma_agentools)** |
| --- | --- | --- | --- | --- | --- |
| **Механизм паузы и хранения** | Чекпоинт графа; interrupt_before=["tools"] блокирует узел целиком33 | Сериализация RunState с массивом RunToolApprovalItem34 | Инлайн-колбэк внутри активного процесса/стрима32 | Флаг метаданных экшена в конфигураторе платформы36 | Stateless БД-токен в agt_confirmation_tokens + MCP 2026 MRTR |
| **Безопасное редактирование аргументов человеком** | Через response_schema, без встроенной цепочки версий32 | Штатный approve() не меняет аргументы вызова35 | Возврат updatedInput из колбэка без журнала преемственности32 | Требует отмены и повторной генерации промпта39 | Атомарный edit() → выпуск successor Proposal + инвалидация старого токена + аудит ConfirmationJournalSupport |
| **Защита от дрейфа схемы и TOCTOU-гонок** | Отсутствует в ядре | Отсутствует в ядре | Отсутствует в ядре | Отсутствует; уязвимость *SalesBleed* потребовала патчей подтверждений37 | Привязка токена к (principal, argsFingerprint, descriptorDigest, expectedRevision, factsHash) + PDP на commit |
| **Кросс-языковая совместимость по проводу** | Python / JS внутри LangGraph | JS / Python внутри OpenAI SDK35 | TS / Python внутри Claude SDK | Проприетарное облако Salesforce | Единый проводной контракт PHP 8.6 ↔ Dart 3.13 (213 векторов + JCS) |

Как продемонстрировали отчёты об инциденте *SalesBleed* в Salesforce Agentforce в сентябре 2026 года (где косвенная prompt injection через публичную форму Web-to-Lead позволяла инициировать действия без клика пользователя до принудительного включения isConfirmationRequired)36 и архитектурное исследование CaMeL от Google DeepMind и ETH Zurich (arXiv:2503.18813)41, текстовые инструкции в системном промпте не способны надёжно остановить инъекцию: защита обязана опираться на внешний Capability Gate. В AiFina 2.0 роль такого шлюза выполняет связка ConfirmationService и AxiomaPdpCommitAuthorizer, обеспечивающая соблюдение всех семи инвариантов INV-ASSIST-1..7.

### Соблюдение инвариантов INV-ASSIST-1..7

| **Инвариант** | **Формулировка правила AiFina 2.0** | **Принудительная реализация в AgenTools + axioma_agentools** |
| --- | --- | --- |
| **INV-ASSIST-1** | Запрет прямых денежных проводок, отправки платежей в банк и сдачи отчётности для ИИ (ai_forbidden = true) | Тройной контур блокировки: исключение из tools/list и ModelRequest; PolicyVerdict.deny в AxiomaToolCoordinator.prepare(); аппаратная проверка CommandContext.origin != Origin.aiAgent в ядре CommandBus. |
| **INV-ASSIST-2** | Числа в ответах ИИ строго из структурного trace SemanticQuery / TaxResult | Каждый расчётный read-тул фиксирует в ActionJournal структуру результата с trace_id; верификатор NumericClaimVerifier в axioma_assistant блокирует отправку ответа, содержащего числа вне множества trace_id текущего хода. |
| **INV-ASSIST-3** | Изоляция untrusted document data от frozen action scope | Тексты OCR, УПД, писем и результатов KnowKit передаются в ModelRequest внутри изолированного контейнера недоверенных данных37; org_id, principal_id и права заморожены в серверном контексте вызова. |
| **INV-ASSIST-4** | Обязательное 2-фазное подтверждение всех write и irreversible операций | Закон конструктора ToolDescriptor в [AGENTOOLS CORE]: sideEffect со значением 'write' или 'irreversible' отвергает confirmation: 'none' (верифицируется 51 мутантом p6.2-admission). |
| **INV-ASSIST-5** | Жёсткая межтенантная изоляция журналов, токенов и квитанций | SET LOCAL axioma.org_id + ENABLE и FORCE ROW LEVEL SECURITY с AS RESTRICTIVE политиками в PostgreSQL 196 и композитный ключ (org_id, ...) во всех таблицах SQLite STRICT. |
| **INV-ASSIST-6** | Сквозная идемпотентность и обратимость без удаления учётных записей | Единая ACID-транзакция IdempotencyCoordinator и CommandStore (cmd_receipt); запрет DELETE на регистрах (компенсации саг выполняются только тулами красного сторно). |
| **INV-ASSIST-7** | Соблюдение байтовых (256 KiB / 1 MiB / 2 MiB) и токенных бюджетов | JCS UTF-8 контроль в IdempotencyCoordinator с идемпотентным реплеем ошибки переполнения + двухфазный резерв/списание кредитов в ControLLM вокруг ModelTransport. |

## 2. Архитектура промышленного моста axioma_agentools (L3 поверх axioma_data SQLite WAL + PG 19 FORCE RLS)

### Устранение четырёх дефектов прототипа agentools_bridge

Во-первых, устраняется конфликт зависимостей и вторая база данных BridgeDatabase. Пакет erp-sdk/packages/axioma_agentools ([UPSTREAM PR]) выравнивает зависимости по корневому workspace erp-sdk: sdk: ^3.13.02, drift: ^2.35.4 и sqlite3: ^3.5.05. Начиная с sqlite3 3.0.0 и drift 2.32.0, нативная библиотека SQLite подключается через Dart Build Hooks без устаревших пакетов sqlite3_flutter_libs и sqlcipher_flutter_libs, что закрывает блокировку транзакций Drift #3830 в erp-sdk, а обновление до drift ^2.35.4 дополнительно устраняет ошибку переключения зон отмены в пуле чтения #382446. На веб-платформе (Flutter Web) принудительно активируется OPFS-хранилище (SimpleOpfsFileSystem) либо разрешается sqlite3 >= 3.6.0 (актуальный релиз 3.9.2), чтобы исключить потерю коммитов при закрытии вкладки в IndexedDbFileSystem.flush(), зафиксированную в версиях sqlite3 3.4.0..3.5.25. Все три адаптера (AxiomaSqlEventStore, AxiomaSqlIdempotencyStore, AxiomaSqlConfirmationTokenStore) работают непосредственно через AxiomaSqlExecutor слоя axioma_data.

Во-вторых, AxiomaToolCoordinator проектируется как **100% stateless-сервис**: поля _pendingToken и _invalidatedTokens удаляются. Сырой токен подтверждения (32 байта CSPRNG в кодировке base64url4) никогда не сохраняется в памяти процесса или открытом виде в БД — в таблицу agt_confirmation_tokens записывается только `token_hash = SHA-256(server_pepper |

| raw_token). Погашение токена при подтверждении выполняется единственным атомарным UPDATE ... WHERE org_id = $1 AND token_hash = $2 AND principal_id = $3 AND status = 'pending' AND expires_at > clock_timestamp() RETURNING *: при параллельном нажатии кнопки Approveв двух вкладках браузера ровно один запрос переводит строку в'committed', а второй детерминированно получает 0` строк.

В-третьих, удаляются все ресторанные хардкоды ('Create order', menu_order_store, voice_order_orchestrator.dart) и вводится типизированный контракт StructuredDiffPreview (schema_rev: "v1"), формируемый зарегистрированным для каждого write/irreversible-тула PreviewBuilder в режиме чтения без побочных эффектов. Объект StructuredDiffPreview включает идентификатор и ревизию целевого ресурса (expected_revision, facts_hash), краткое резюме (<= 1 024 байт), массив диффов полей field_diffs (path, label, before, after, editable, input_schema), проекцию бухгалтерских проводок ledger_impact (dt, kt, amount_minor, vat_rate, line_5b_ref)52 и массив предупреждений risk_banners.

В-четвёртых, синхронизируется транзакционная граница между IdempotencyCoordinator и CommandStore (cmd_receipt) в CommandBus по двухфазной схеме **Lease Claim (TX1) + Atomic Co-Commit (TX2)**:

- **Транзакция TX1 (захват ключа идемпотентности):** В PostgreSQL 19 выполняется нативный запрос INSERT INTO axioma_data.agt_idempotency_records ... VALUES (..., 'in_progress', ...) ON CONFLICT (org_id, idempotency_key) DO SELECT FOR UPDATE RETURNING WITH (OLD AS o) *, (o.idempotency_key IS NULL) AS is_fresh_claim51. Новая конструкция ON CONFLICT DO SELECT из PostgreSQL 19 атомарно возвращает конфликтующую строку без холостого UPDATE и без генерации мёртвых кортежей (dead tuples), проверяя при этом RLS-политику SELECT на существующей строке44 (важно: запросы выполняются напрямую к базовым таблицам с RLS, без использования security_barrier представлений54). Если is_fresh_claim == false и статус равен 'completed' или 'failed_terminal', сохранённый result_jcs возвращается без вызова CommandBus; если args_fingerprint или descriptor_digest отличается от записанного — возвращается ошибка IdempotencyKeyConflict.

- **Транзакция TX2 (совместный коммит бизнес-команды, токена и журнала):** Открывается единая транзакция axioma_data (через DelegatedDatabase.externalExecutor в Drift49 или клиент пула в PG 19 с обязательным SET LOCAL axioma.org_id = ... для корректной работы с PgBouncer в transaction mode45). Внутри TX2 последовательно выполняются: CAS-погашение строки в agt_confirmation_tokens; проверка AxiomaPdpCommitAuthorizer (актуальные права PDP, открытость периода, expected_revision, facts_hash); исполнение CommandBus.dispatchWithinTx(tx2, ...) с записью бизнес-таблиц и cmd_receipt; проверка бюджета результата <= 1 048 576 байт; запись события ActionCommitted в agt_events с полем cmd_receipt_id; перевод записи в agt_idempotency_records в 'completed' с тем же cmd_receipt_id и единый COMMIT. Для последующего чтения ActionJournal с реплики чтения в PostgreSQL 19 сессия перед открытием транзакции выполняет команду верхнего уровня WAIT FOR LSN '{commit_lsn}' TIMEOUT '250ms' NO_THROW51.

### Полный DDL таблиц agt_* для PostgreSQL 19 (ENABLE + FORCE RLS)

Схема использует нативную функцию uuidv7() для локальности вставок в B-tree индексах59, дефолтное в PostgreSQL 19 сжатие lz4 для TOAST-значений61, строгие байтовые ограничения octet_length(...) и лидирующую колонку org_id во всех индексах (по данным бенчмарка Keplaris на 1 000 000 строк в PostgreSQL 18.7, лидирующий tenant_id в индексе с прямым current_setting() удерживает накладные расходы RLS на уровне обычного WHERE63). Регламентное обслуживание таблиц agt_idempotency_records и agt_confirmation_tokens выполняется неблокирующей командой REPACK (CONCURRENTLY) из PostgreSQL 194.

SQL

-- ============================================================================
-- PostgreSQL 19 DDL: Слой хранения AgenTools L3 внутри схемы axioma_data
-- Требует: PostgreSQL >= 19.0, роль приложения axioma_app (без BYPASSRLS)
-- ============================================================================

CREATE TABLE IF NOT EXISTS axioma_data.agt_events (
    org_id              uuid        NOT NULL,
    seq_no              bigint      GENERATED ALWAYS AS IDENTITY,
    event_id            uuid        NOT NULL DEFAULT uuidv7(),
    stream_id           text        NOT NULL CHECK (octet_length(stream_id) <= 256),
    action_id           uuid        NOT NULL,
    event_type          text        NOT NULL CHECK (octet_length(event_type) <= 64),
    principal_id        text        NOT NULL CHECK (octet_length(principal_id) <= 1024),
    proposer_id         text        NOT NULL CHECK (octet_length(proposer_id) <= 1024),
    tool_name           text        NOT NULL CHECK (
                            octet_length(tool_name) <= 64
                            AND tool_name ~ '^[a-z][a-z0-9]*(_[a-z0-9]+)+$'
                        ),
    audit_summary       text        NOT NULL DEFAULT '' CHECK (octet_length(audit_summary) <= 1024),
    payload_jcs         text        NOT NULL CHECK (
                            payload_jcs IS JSON OBJECT
                            AND octet_length(payload_jcs) <= 2097152
                        ),
    cmd_receipt_id      uuid        NULL,
    occurred_at         timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (org_id, seq_no),
    UNIQUE (org_id, event_id)
);

CREATE INDEX IF NOT EXISTS idx_agt_events_org_action
    ON axioma_data.agt_events (org_id, action_id, seq_no);
CREATE INDEX IF NOT EXISTS idx_agt_events_org_stream
    ON axioma_data.agt_events (org_id, stream_id, seq_no);

ALTER TABLE axioma_data.agt_events ENABLE ROW LEVEL SECURITY;
ALTER TABLE axioma_data.agt_events FORCE ROW LEVEL SECURITY;

CREATE POLICY agt_events_tenant_restrictive ON axioma_data.agt_events
    AS RESTRICTIVE FOR ALL TO PUBLIC
    USING (org_id = NULLIF(current_setting('axioma.org_id', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), '')::uuid);

CREATE POLICY agt_events_app_select ON axioma_data.agt_events
    AS PERMISSIVE FOR SELECT TO axioma_app USING (true);
CREATE POLICY agt_events_app_insert ON axioma_data.agt_events
    AS PERMISSIVE FOR INSERT TO axioma_app WITH CHECK (true);
-- Привилегии UPDATE и DELETE на agt_events роли axioma_app не выдаются (append-only)

-- ============================================================================
CREATE TABLE IF NOT EXISTS axioma_data.agt_idempotency_records (
    org_id              uuid        NOT NULL,
    idempotency_key     text        NOT NULL CHECK (octet_length(idempotency_key) BETWEEN 1 AND 256),
    tool_name           text        NOT NULL CHECK (octet_length(tool_name) <= 64),
    args_fingerprint    char(64)    NOT NULL,
    descriptor_digest   char(64)    NOT NULL,
    status              text        NOT NULL CHECK (status IN ('in_progress', 'completed', 'failed_terminal')),
    is_error            boolean     NOT NULL DEFAULT false,
    result_jcs          text        NULL CHECK (
                            result_jcs IS NULL
                            OR (result_jcs IS JSON OBJECT AND octet_length(result_jcs) <= 1048576)
                        ),
    cmd_receipt_id      uuid        NULL,
    lease_owner         text        NULL CHECK (lease_owner IS NULL OR octet_length(lease_owner) <= 256),
    lease_expires_at    timestamptz NULL,
    created_at          timestamptz NOT NULL DEFAULT clock_timestamp(),
    completed_at        timestamptz NULL,
    expires_at          timestamptz NOT NULL,
    PRIMARY KEY (org_id, idempotency_key)
);

CREATE INDEX IF NOT EXISTS idx_agt_idem_org_expires
    ON axioma_data.agt_idempotency_records (org_id, expires_at);

ALTER TABLE axioma_data.agt_idempotency_records ENABLE ROW LEVEL SECURITY;
ALTER TABLE axioma_data.agt_idempotency_records FORCE ROW LEVEL SECURITY;

CREATE POLICY agt_idem_tenant_restrictive ON axioma_data.agt_idempotency_records
    AS RESTRICTIVE FOR ALL TO PUBLIC
    USING (org_id = NULLIF(current_setting('axioma.org_id', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), '')::uuid);

CREATE POLICY agt_idem_app_all ON axioma_data.agt_idempotency_records
    AS PERMISSIVE FOR ALL TO axioma_app USING (true) WITH CHECK (true);

-- ============================================================================
CREATE TABLE IF NOT EXISTS axioma_data.agt_confirmation_tokens (
    org_id                  uuid        NOT NULL,
    proposal_id             uuid        NOT NULL DEFAULT uuidv7(),
    proposal_version        integer     NOT NULL CHECK (proposal_version >= 1),
    token_hash              char(64)    NOT NULL,
    action_id               uuid        NOT NULL,
    tool_name               text        NOT NULL CHECK (octet_length(tool_name) <= 64),
    proposer_id             text        NOT NULL CHECK (octet_length(proposer_id) <= 1024),
    principal_id            text        NOT NULL CHECK (octet_length(principal_id) <= 1024),
    args_fingerprint        char(64)    NOT NULL,
    args_jcs                text        NOT NULL CHECK (
                                args_jcs IS JSON OBJECT
                                AND octet_length(args_jcs) <= 262144
                            ),
    descriptor_digest       char(64)    NOT NULL,
    resource_type           text        NOT NULL CHECK (octet_length(resource_type) <= 128),
    resource_id             text        NULL CHECK (resource_id IS NULL OR octet_length(resource_id) <= 256),
    expected_revision       bigint      NULL,
    facts_hash              char(64)    NOT NULL,
    preview_jcs             text        NOT NULL CHECK (
                                preview_jcs IS JSON OBJECT
                                AND octet_length(preview_jcs) <= 1048576
                            ),
    status                  text        NOT NULL CHECK (
                                status IN ('pending', 'committed', 'rejected', 'superseded', 'expired')
                            ),
    predecessor_proposal_id uuid        NULL,
    successor_proposal_id   uuid        NULL,
    invalidated_reason      text        NULL CHECK (
                                invalidated_reason IS NULL OR octet_length(invalidated_reason) <= 1024
                            ),
    approver_kind           text        NULL CHECK (
                                approver_kind IS NULL OR approver_kind IN ('human_interactive', 'tier3_policy_rule')
                            ),
    policy_rule_id          uuid        NULL,
    cmd_receipt_id          uuid        NULL,
    created_at              timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at              timestamptz NOT NULL,
    decided_at              timestamptz NULL,
    PRIMARY KEY (org_id, proposal_id),
    UNIQUE (org_id, token_hash)
);

CREATE INDEX IF NOT EXISTS idx_agt_tokens_org_principal_pending
    ON axioma_data.agt_confirmation_tokens (org_id, principal_id, expires_at)
    WHERE status = 'pending';
CREATE INDEX IF NOT EXISTS idx_agt_tokens_org_action
    ON axioma_data.agt_confirmation_tokens (org_id, action_id, proposal_version);

ALTER TABLE axioma_data.agt_confirmation_tokens ENABLE ROW LEVEL SECURITY;
ALTER TABLE axioma_data.agt_confirmation_tokens FORCE ROW LEVEL SECURITY;

CREATE POLICY agt_tokens_tenant_restrictive ON axioma_data.agt_confirmation_tokens
    AS RESTRICTIVE FOR ALL TO PUBLIC
    USING (org_id = NULLIF(current_setting('axioma.org_id', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), '')::uuid);

CREATE POLICY agt_tokens_app_all ON axioma_data.agt_confirmation_tokens
    AS PERMISSIVE FOR ALL TO axioma_app USING (true) WITH CHECK (true);

-- ============================================================================
CREATE TABLE IF NOT EXISTS axioma_data.agt_scenario_runs (
    org_id              uuid        NOT NULL,
    run_id              uuid        NOT NULL DEFAULT uuidv7(),
    scenario_id         text        NOT NULL CHECK (octet_length(scenario_id) <= 64),
    spec_rev            text        NOT NULL CHECK (spec_rev = 'v1'),
    scenario_digest     char(64)    NOT NULL,
    principal_id        text        NOT NULL CHECK (octet_length(principal_id) <= 1024),
    outcome             text        NOT NULL CHECK (
                            outcome IN (
                                'Running', 'PausedOnProposal', 'Completed',
                                'Failed', 'Compensating', 'Compensated', 'CompensationFailed'
                            )
                        ),
    current_step_index  smallint    NOT NULL CHECK (current_step_index >= 0 AND current_step_index < 64),
    context_jcs         text        NOT NULL CHECK (
                            context_jcs IS JSON OBJECT
                            AND octet_length(context_jcs) <= 1048576
                        ),
    error_jcs           text        NULL CHECK (
                            error_jcs IS NULL
                            OR (error_jcs IS JSON OBJECT AND octet_length(error_jcs) <= 1048576)
                        ),
    pending_proposal_id uuid        NULL,
    started_at          timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at          timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (org_id, run_id)
);

ALTER TABLE axioma_data.agt_scenario_runs ENABLE ROW LEVEL SECURITY;
ALTER TABLE axioma_data.agt_scenario_runs FORCE ROW LEVEL SECURITY;

CREATE POLICY agt_runs_tenant_restrictive ON axioma_data.agt_scenario_runs
    AS RESTRICTIVE FOR ALL TO PUBLIC
    USING (org_id = NULLIF(current_setting('axioma.org_id', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), '')::uuid);

CREATE POLICY agt_runs_app_all ON axioma_data.agt_scenario_runs
    AS PERMISSIVE FOR ALL TO axioma_app USING (true) WITH CHECK (true);

-- ============================================================================
CREATE TABLE IF NOT EXISTS axioma_data.agt_autonomy_grants (
    org_id                  uuid        NOT NULL,
    grant_id                uuid        NOT NULL DEFAULT uuidv7(),
    tool_name               text        NOT NULL CHECK (octet_length(tool_name) <= 64),
    author_principal_id     text        NOT NULL CHECK (octet_length(author_principal_id) <= 1024),
    max_amount_minor        bigint      NOT NULL CHECK (max_amount_minor >= 0),
    daily_limit_minor       bigint      NOT NULL CHECK (daily_limit_minor >= 0),
    min_confidence_bp       integer     NOT NULL CHECK (min_confidence_bp BETWEEN 0 AND 10000),
    allowed_scope_jcs       text        NOT NULL CHECK (allowed_scope_jcs IS JSON OBJECT),
    is_active               boolean     NOT NULL DEFAULT true,
    expires_at              timestamptz NOT NULL,
    created_at              timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (org_id, grant_id)
);

ALTER TABLE axioma_data.agt_autonomy_grants ENABLE ROW LEVEL SECURITY;
ALTER TABLE axioma_data.agt_autonomy_grants FORCE ROW LEVEL SECURITY;

CREATE POLICY agt_grants_tenant_restrictive ON axioma_data.agt_autonomy_grants
    AS RESTRICTIVE FOR ALL TO PUBLIC
    USING (org_id = NULLIF(current_setting('axioma.org_id', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), '')::uuid);

CREATE POLICY agt_grants_app_all ON axioma_data.agt_autonomy_grants
    AS PERMISSIVE FOR ALL TO axioma_app USING (true) WITH CHECK (true);

### Полный DDL таблиц agt_* для Standalone SQLite (^3.5.0 WAL + STRICT)

Для точного побайтового совпадения бюджетов между PostgreSQL 19 и SQLite на многобайтовой UTF-8 кириллице ограничения CHECK в SQLite измеряют длину через length(CAST(col AS BLOB)) поверх STRICT-таблиц с включённым json164:

SQL

PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA foreign_keys = ON;
PRAGMA busy_timeout = 5000;

CREATE TABLE IF NOT EXISTS agt_events (
    org_id          TEXT    NOT NULL,
    seq_no          INTEGER NOT NULL,
    event_id        TEXT    NOT NULL,
    stream_id       TEXT    NOT NULL CHECK (length(CAST(stream_id AS BLOB)) <= 256),
    action_id       TEXT    NOT NULL,
    event_type      TEXT    NOT NULL CHECK (length(CAST(event_type AS BLOB)) <= 64),
    principal_id    TEXT    NOT NULL CHECK (length(CAST(principal_id AS BLOB)) <= 1024),
    proposer_id     TEXT    NOT NULL CHECK (length(CAST(proposer_id AS BLOB)) <= 1024),
    tool_name       TEXT    NOT NULL CHECK (length(CAST(tool_name AS BLOB)) <= 64),
    audit_summary   TEXT    NOT NULL DEFAULT '' CHECK (length(CAST(audit_summary AS BLOB)) <= 1024),
    payload_jcs     TEXT    NOT NULL CHECK (json_valid(payload_jcs) AND length(CAST(payload_jcs AS BLOB)) <= 2097152),
    cmd_receipt_id  TEXT,
    occurred_at_ms  INTEGER NOT NULL,
    PRIMARY KEY (org_id, seq_no),
    UNIQUE (org_id, event_id)
) STRICT;

CREATE TRIGGER IF NOT EXISTS trg_agt_events_no_update
BEFORE UPDATE ON agt_events BEGIN
    SELECT RAISE(ABORT, 'AGT_EVENTS_IMMUTABLE');
END;

CREATE TRIGGER IF NOT EXISTS trg_agt_events_no_delete
BEFORE DELETE ON agt_events BEGIN
    SELECT RAISE(ABORT, 'AGT_EVENTS_IMMUTABLE');
END;

CREATE INDEX IF NOT EXISTS idx_agt_events_org_action ON agt_events (org_id, action_id, seq_no);
CREATE INDEX IF NOT EXISTS idx_agt_events_org_stream ON agt_events (org_id, stream_id, seq_no);

CREATE TABLE IF NOT EXISTS agt_idempotency_records (
    org_id              TEXT    NOT NULL,
    idempotency_key     TEXT    NOT NULL CHECK (length(CAST(idempotency_key AS BLOB)) BETWEEN 1 AND 256),
    tool_name           TEXT    NOT NULL CHECK (length(CAST(tool_name AS BLOB)) <= 64),
    args_fingerprint    TEXT    NOT NULL CHECK (length(args_fingerprint) = 64),
    descriptor_digest   TEXT    NOT NULL CHECK (length(descriptor_digest) = 64),
    status              TEXT    NOT NULL CHECK (status IN ('in_progress', 'completed', 'failed_terminal')),
    is_error            INTEGER NOT NULL DEFAULT 0 CHECK (is_error IN (0, 1)),
    result_jcs          TEXT    CHECK (result_jcs IS NULL OR (json_valid(result_jcs) AND length(CAST(result_jcs AS BLOB)) <= 1048576)),
    cmd_receipt_id      TEXT,
    lease_owner         TEXT,
    lease_expires_at_ms INTEGER,
    created_at_ms       INTEGER NOT NULL,
    completed_at_ms     INTEGER,
    expires_at_ms       INTEGER NOT NULL,
    PRIMARY KEY (org_id, idempotency_key)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_agt_idem_org_expires ON agt_idempotency_records (org_id, expires_at_ms);

CREATE TABLE IF NOT EXISTS agt_confirmation_tokens (
    org_id                  TEXT    NOT NULL,
    proposal_id             TEXT    NOT NULL,
    proposal_version        INTEGER NOT NULL CHECK (proposal_version >= 1),
    token_hash              TEXT    NOT NULL CHECK (length(token_hash) = 64),
    action_id               TEXT    NOT NULL,
    tool_name               TEXT    NOT NULL CHECK (length(CAST(tool_name AS BLOB)) <= 64),
    proposer_id             TEXT    NOT NULL CHECK (length(CAST(proposer_id AS BLOB)) <= 1024),
    principal_id            TEXT    NOT NULL CHECK (length(CAST(principal_id AS BLOB)) <= 1024),
    args_fingerprint        TEXT    NOT NULL CHECK (length(args_fingerprint) = 64),
    args_jcs                TEXT    NOT NULL CHECK (json_valid(args_jcs) AND length(CAST(args_jcs AS BLOB)) <= 262144),
    descriptor_digest       TEXT    NOT NULL CHECK (length(descriptor_digest) = 64),
    resource_type           TEXT    NOT NULL CHECK (length(CAST(resource_type AS BLOB)) <= 128),
    resource_id             TEXT,
    expected_revision       INTEGER,
    facts_hash              TEXT    NOT NULL CHECK (length(facts_hash) = 64),
    preview_jcs             TEXT    NOT NULL CHECK (json_valid(preview_jcs) AND length(CAST(preview_jcs AS BLOB)) <= 1048576),
    status                  TEXT    NOT NULL CHECK (status IN ('pending', 'committed', 'rejected', 'superseded', 'expired')),
    predecessor_proposal_id TEXT,
    successor_proposal_id   TEXT,
    invalidated_reason      TEXT    CHECK (invalidated_reason IS NULL OR length(CAST(invalidated_reason AS BLOB)) <= 1024),
    approver_kind           TEXT    CHECK (approver_kind IS NULL OR approver_kind IN ('human_interactive', 'tier3_policy_rule')),
    policy_rule_id          TEXT,
    cmd_receipt_id          TEXT,
    created_at_ms           INTEGER NOT NULL,
    expires_at_ms           INTEGER NOT NULL,
    decided_at_ms           INTEGER,
    PRIMARY KEY (org_id, proposal_id),
    UNIQUE (org_id, token_hash)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_agt_tokens_org_principal_status
    ON agt_confirmation_tokens (org_id, principal_id, status, expires_at_ms);
CREATE INDEX IF NOT EXISTS idx_agt_tokens_org_action
    ON agt_confirmation_tokens (org_id, action_id, proposal_version);

CREATE TABLE IF NOT EXISTS agt_scenario_runs (
    org_id              TEXT    NOT NULL,
    run_id              TEXT    NOT NULL,
    scenario_id         TEXT    NOT NULL CHECK (length(CAST(scenario_id AS BLOB)) <= 64),
    spec_rev            TEXT    NOT NULL CHECK (spec_rev = 'v1'),
    scenario_digest     TEXT    NOT NULL CHECK (length(scenario_digest) = 64),
    principal_id        TEXT    NOT NULL CHECK (length(CAST(principal_id AS BLOB)) <= 1024),
    outcome             TEXT    NOT NULL CHECK (outcome IN ('Running', 'PausedOnProposal', 'Completed', 'Failed', 'Compensating', 'Compensated', 'CompensationFailed')),
    current_step_index  INTEGER NOT NULL CHECK (current_step_index >= 0 AND current_step_index < 64),
    context_jcs         TEXT    NOT NULL CHECK (json_valid(context_jcs) AND length(CAST(context_jcs AS BLOB)) <= 1048576),
    error_jcs           TEXT    CHECK (error_jcs IS NULL OR (json_valid(error_jcs) AND length(CAST(error_jcs AS BLOB)) <= 1048576)),
    pending_proposal_id TEXT,
    started_at_ms       INTEGER NOT NULL,
    updated_at_ms       INTEGER NOT NULL,
    PRIMARY KEY (org_id, run_id)
) STRICT;

CREATE TABLE IF NOT EXISTS agt_autonomy_grants (
    org_id              TEXT    NOT NULL,
    grant_id            TEXT    NOT NULL,
    tool_name           TEXT    NOT NULL CHECK (length(CAST(tool_name AS BLOB)) <= 64),
    author_principal_id TEXT    NOT NULL CHECK (length(CAST(author_principal_id AS BLOB)) <= 1024),
    max_amount_minor    INTEGER NOT NULL CHECK (max_amount_minor >= 0),
    daily_limit_minor   INTEGER NOT NULL CHECK (daily_limit_minor >= 0),
    min_confidence_bp   INTEGER NOT NULL CHECK (min_confidence_bp BETWEEN 0 AND 10000),
    allowed_scope_jcs   TEXT    NOT NULL CHECK (json_valid(allowed_scope_jcs)),
    is_active           INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
    expires_at_ms       INTEGER NOT NULL,
    created_at_ms       INTEGER NOT NULL,
    PRIMARY KEY (org_id, grant_id)
) STRICT;

### Диаграмма последовательности атомарного цикла prepare → edit → commit

Фрагмент кода

sequenceDiagram
    autonumber
    actor User as "Главбух (AiFina UI / MCP Client)"
    participant Mcp as "McpDartTransport (MCP 2026-07-28)"
    participant Coord as "AxiomaToolCoordinator (Stateless)"
    participant Conf as "ConfirmationService"
    participant PDP as "AxiomaPdpCommitAuthorizer"
    participant Bus as "CommandBus"
    participant DB as "axioma_data (PG 19 RLS / SQLite WAL)"

    User->>Mcp: tools/call (id=1, ledger_entry_approve_post, args v1)
    Mcp->>Coord: invokeStateless(tool, args v1, principal, orgId)
    Coord->>PDP: preCheckPrepare(principal, tool, args v1)
    PDP-->>Coord: PolicyVerdict.allow (not ai_forbidden, period open)
    Coord->>DB: Dry-run read facts + build StructuredDiffPreview (factsHash, rev)
    Coord->>Conf: prepare(tool, args v1, preview v1, descriptorDigest)
    Conf->>DB: TX: INSERT agt_confirmation_tokens (v1, pending, token_hash_1) + agt_events (ProposalPrepared)
    Conf-->>Coord: Proposal v1 + raw_token_1
    Coord-->>Mcp: InputRequiredResult (elicitation/create form + AEAD requestState)
    Mcp-->>User: Карточка Proposal v1 (Счёт 26, НДС 22%, превью проводок)

    Note over User: Главбух меняет счёт 26 -> 44.01 и нажимает Применить и провести
    User->>Mcp: tools/call (id=2, inputResponses: accept + edited args v2, requestState)
    Mcp->>Coord: editAndCommit(proposalId_v1, raw_token_1, args v2, idempotencyKey)
    Coord->>Conf: edit(proposalId_v1, raw_token_1, args v2)
    Conf->>DB: TX: UPDATE v1 status='superseded' + INSERT v2 (pending, token_hash_2) + agt_events (ProposalEdited)
    Conf-->>Coord: Successor Proposal v2 + raw_token_2

    Coord->>DB: TX1: INSERT agt_idempotency_records ON CONFLICT DO SELECT FOR UPDATE (status='in_progress')
    Coord->>DB: BEGIN TX2 + SET LOCAL axioma.org_id
    Coord->>DB: CAS UPDATE agt_confirmation_tokens v2 SET status='committed' WHERE status='pending' RETURNING *
    Coord->>PDP: authorizeCommitWithinTx(tx2, principal, v2, currentDescriptorDigest)
    PDP->>DB: Verify active RBAC role + period open + rev == expected_revision + facts_hash
    PDP-->>Coord: CommitAuthorized
    Coord->>Bus: dispatchWithinTx(tx2, PostLedgerDocumentCommand, idempotencyKey)
    Bus->>DB: INSERT ledger_entries + INSERT cmd_receipt (receipt_id)
    Bus-->>Coord: DomainResult (receipt_id)
    Coord->>DB: INSERT agt_events (ActionCommitted, cmd_receipt_id) + UPDATE agt_idempotency_records ('completed')
    Coord->>DB: COMMIT TX2
    Coord-->>Mcp: CallToolResult (resultType="complete", structuredContent)
    Mcp-->>User: Документ проведён по счёту 44.01 (квитанция receipt_id)

## 3. Матрица безопасности: AI Tiers 0–3, PDP PermissionCommitAuthorizer, цикл prepare→edit→commit и ai_forbidden

### Матрица трансляции ActionProfile и продуктовых уровней автономии AI Tiers 0–3

В ядре [AGENTOOLS CORE] действует неизменяемый закон: операции sideEffect: 'read' | 'draft' имеют confirmation: 'none', тогда как sideEffect: 'write' | 'irreversible' требуют confirmation: 'confirm' всегда — передать confirmation: 'none' для пишущего инструмента невозможно на уровне конструктора дескриптора. Чтобы поддержать продуктовый Tier 3 (пред-авторизованное организацией авто-исполнение типовых операций с высокой уверенностью модели и малым чеком) без нарушения инварианта протокола, Tier 3 реализуется через серверный сервис Tier3PolicyAutoApprover ([NEW IN AIFINA]): координатор проходит полную фазу prepare(), выпускает штатный Proposal и лишь при одновременном выполнении всех условий активного гранта из таблицы agt_autonomy_grants погашает токен от имени правила политики (approver_kind = 'tier3_policy_rule') с проверкой прав автора гранта в PDP. Для irreversible-инструментов (внешняя отправка в ЭДО, удаление песочниц) выпуск грантов Tier 3 запрещён схемой валидации.

| **Продуктовый уровень AiFina** | **ActionProfile в _meta["dev.agentools/action"]** | **MCP ToolAnnotations** | **Поведение ConfirmationService и PDP** | **Персоны и эталонные операции в AiFina 2.0** |
| --- | --- | --- | --- | --- |
| **Tier 0 (Чтение и аналитика)** | sideEffect: "read", confirmation: "none", idempotentCommit: true | readOnlyHint: true, openWorldHint: false (destructiveHint опущен26) | Прямой вызов через IdempotencyCoordinator; проверка чтения в PDP + RLS; фиксация trace_id в ActionJournal (INV-ASSIST-2). | Собственник, Бухгалтер, Аудитор: analytics_semantic_query_execute, ledger_osv_summary_and_page, KnowKit |
| **Tier 1 (Черновики без проводок)** | sideEffect: "draft", confirmation: "none", idempotentCommit: true | readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false | Без интерактивной паузы; создаёт только записи со статусом 'draft', не меняющие обороты счетов 01..99. | Бухгалтер на первичке, Собственник: procurement_receipt_create_draft, treasury_payment_calendar_create_draft |
| **Tier 2 (Интерактивный 2-фазный коммит)** | sideEffect: "write" или "irreversible", confirmation: "confirm", idempotentCommit: true | readOnlyHint: false, destructiveHint: true, idempotentHint: true, openWorldHint: false \| true | Полный цикл prepare → [edit] → approve/reject → commit с человеком в цикле и AxiomaPdpCommitAuthorizer в TX2. | Главбух, Финансовый директор, Архитектор Studio: ledger_entry_approve_post, studio_publish_revision |
| **Tier 3 (Автономия по гранту орг-ии)** | sideEffect: "write", confirmation: "confirm", idempotentCommit: true (irreversible запрещён) | readOnlyHint: false, destructiveHint: true, idempotentHint: true, openWorldHint: false | Выпуск Proposal + авто-погашение Tier3PolicyAutoApprover при confidence_bp >= min_confidence_bp, amount_minor <= max_amount_minor, risk_banners == [] и активных правах автора гранта; иначе откат в Tier 2. | Главбух (автор гранта): авто-зачёт типовых авансов 60.01/60.02 до 50 000 ₽ при confidence >= 9900 bp |
| **ai_forbidden (INV-ASSIST-1, Запрет)** | Скрыт из каталога ИИ; серверный атрибут aiForbidden: true | Не экспортируется в MCP | Мгновенный PolicyVerdict.deny (AI_FORBIDDEN_OPERATION) до prepare() + отклонение Origin.aiAgent в CommandBus. | Только человек в классическом UI с аппаратной УКЭП/2FA: отправка платёжек в банк, сдача деклараций в ФНС, смена ролей |

### Алгоритм AxiomaPdpCommitAuthorizer и жизненный цикл токена при редактировании

В отличие от систем, проверяющих права только в момент генерации карточки предложения, AxiomaPdpCommitAuthorizer исполняется внутри транзакции TX2 непосредственно перед вызовом CommandBus:

- Проверяется совпадение субъекта подтверждения (commitPrincipal == proposal.principal для интерактивного режима, либо валидность гранта agt_autonomy_grants и активность его автора author_principal_id для Tier 3).

- Проверяется неизменность схемы тула DescriptorDigest.forDescriptor(liveDescriptor, jcs) == proposal.descriptorDigest (при расхождении выбрасывается DescriptorDrift) и целостность аргументов ArgumentsFingerprint.

- Выполняется запрос pdp.evaluateWithinTx(tx2, subject, tool.permissionCode, resourceContext) в axioma_authz: если между утренним prepare и вечерним approve у бухгалтера отозвали роль, уволили сотрудника или ограничили доступ к подразделению, возвращается детерминированный отказ COMMIT_AUTHZ_REVOKED.

- Проверяется открытость учётного периода (AccountingPeriodRepository.isPeriodOpen) на дату проводки, а также равенство текущих revision и facts_hash документа значениям, зафиксированным в Proposal.

Фрагмент кода

stateDiagram-v2
    state "pending (Proposal v1)" as pending
    state "superseded (Invalidated v1)" as superseded
    state "pending_v2 (Successor Proposal v2)" as pending_v2
    state "committed (cmd_receipt linked)" as committed
    state "rejected (User or PDP Deny)" as rejected
    state "expired (TTL elapsed)" as expired

    [*] --> pending : "ConfirmationService.prepare() [token_hash_v1]"
    pending --> committed : "commit() [Human Approve + PDP Allow + FactsHash Match]"
    pending --> committed : "commit() [Tier 3 Grant Match + Author PDP Allow]"
    pending --> superseded : "edit() [Выпуск successor v2 + инвалидация v1]"
    pending --> rejected : "reject() [Отказ пользователя или PDP CommitDenied]"
    pending --> expired : "now >= expires_at"

    superseded --> pending_v2 : "Тот же action_id, proposal_version = 2"
    pending_v2 --> committed : "commit(token_v2) [Мгновенный коммит правки главбуха]"
    pending_v2 --> rejected : "reject(token_v2)"
    pending_v2 --> superseded : "Повторный edit() -> Proposal v3"

    committed --> [*]
    rejected --> [*]
    expired --> [*]

В бухгалтерском UX режим **edit (_reprepare)** устраняет лишний раунд генерации через LLM. С 1 января 2026 года в РФ базовая ставка НДС повышена до **22%** (Федеральный закон от 28.11.2025 № 425-ФЗ), а контрагенты на УСН с доходом свыше 20 млн ₽ применяют специальные ставки **5%** (20–272,5 млн ₽) или **7%** (272,5–490,5 млн ₽) либо общую ставку 22%52. Если ИИ предложил разнести входящий акт услуг на общехозяйственный счёт 26 со ставкой "22%", а главный бухгалтер прямо в интерактивной карточке Proposal меняет счёт на "44.01" и ставку/режим НДС, метод AxiomaToolCoordinator.editAndCommit() валидирует изменённые аргументы по JSON Schema дескриптора, пересчитывает StructuredDiffPreview за миллисекунды, вызывает ConfirmationService.edit() (переводя v1 в 'superseded', создавая v2 с тем же action_id и записывая дифф правок человека через ConfirmationJournalSupport.editJournalPayloads в agt_events) и в этом же вызове выполняет commit(v2).

## 4. Детерминированные бухгалтерские и межсистемные (PHP↔Dart) саги на ScenarioRunner

### Законы компенсируемых бухгалтерских саг и кросс-языковой расчёт JCS-ключей

Применение линейного оркестратора ScenarioRunner (spec_rev: 'v1', до 64 шагов) в учётном ядре AiFina и межсистемной федерации Axioma опирается на четыре правила проектирования компенсирующих инструментов:

Во-первых, в append-only бухгалтерии компенсирующий тул **никогда не выполняет физический DELETE**. Для любого шага, создавшего проведённый пакет проводок (batch_id), парный блок compensate вызывает инструмент **красного сторно (ledger_batch_red_storno)**, формирующий сторнирующие записи с отрицательными суммами по тем же счетам и аналитикам; для шагов, создавших черновики или складские резервы, компенсация переводит документ в терминальный статус 'voided_by_saga' или делает сторно-движение резерва.

Во-вторых, детерминированный ключ идемпотентности каждого прямого и компенсирующего шага вычисляется в PHP agentools/sdk и Dart agentools идентично: формируется объект {"phase":"execute|compensate","run_id":"{uuid}","scenario_id":"{id}","step_id":"{step}"}, сериализуется по правилам **RFC 8785 JCS** (без пробелов, с рекурсивной сортировкой имён свойств как массивов беззнаковых 16-битных кодовых единиц **UTF-16**, а не байтов UTF-8 — так, суррогатная пара U+1F600 [0xD83D, 0xDE00] в JCS строго предшествует символу BMP U+E000 [0xE000], хотя в UTF-8 0xF0 > 0xEE12) и хэшируется алгоритмом SHA-25665. Например, при сквозном runId = "01938e50-4b10-7c00-8a11-001122334455" в саге flexcrm_deal_won_to_aifina_invoice оба языка вычисляют побайтово совпадающие ключи65:

- {"phase":"execute","run_id":"01938e50-4b10-7c00-8a11-001122334455","scenario_id":"flexcrm_deal_won_to_aifina_invoice","step_id":"reserve_stock"} → agt_step_7beb0d8a5710bc08f8023aaad6d026cd86bed0cf8cd28d019a2036d0ef7e342c;

- {"phase":"execute","run_id":"01938e50-4b10-7c00-8a11-001122334455","scenario_id":"flexcrm_deal_won_to_aifina_invoice","step_id":"issue_invoice"} → agt_step_f06d26667b89f4aa3d79b27b73be30b0883d6f90e5044a73666e8da126440756;

- {"phase":"compensate","run_id":"01938e50-4b10-7c00-8a11-001122334455","scenario_id":"flexcrm_deal_won_to_aifina_invoice","step_id":"reserve_stock"} → agt_step_ed13fa47beccaa1c903e52715f7ba28a26ccb19491b01939f3850fae37cb4f01.

В-третьих, каждый компенсирующий тул реализует защиту от сетевой гонки с запоздавшим прямым вызовом (tombstone-квитанция в agt_idempotency_records по ключу прямого шага, если прямой шаг не успел дойти до сервера к началу отката). В-четвёртых, регламентные саги завершаются формированием сводного пакета Proposal (PausedOnProposal), так что финальное закрытие периода всегда утверждает человек, а отклонение сводного Proposal штатно запускает цепочку compensate.

### 5 эталонных JSON-спецификаций бизнес-саг (spec_rev: "v1")

#### 1. Ассистированное закрытие месяца (month_close_assisted_saga)

Сценарий [NEW IN AIFINA] проверяет отсутствие зависших сумм на вспомогательных счетах (suspense_minor == 0), выполняет зачёт авансов по счетам 60 и 62, начисляет амортизацию и курсовые разницы, рассчитывает налоги 2026 года (включая НДС 22% / 5% / 7%)52 и выпускает сводный Proposal закрытия месяца с обратной компенсацией через красное сторно65:

JSON

{
  "spec_rev": "v1",
  "scenario_id": "month_close_assisted_saga",
  "description": "Предзакрытийная сверка, зачёт авансов 60/62, амортизация и курсовые разницы, расчёт налогов 2026 и сводный Proposal закрытия месяца",
  "steps": [
    {
      "step_id": "reconcile_interaccount_balances",
      "tool": "ledger_close_verify_trial_balance",
      "input_map": {
        "org_id": "$.input.org_id",
        "period": "$.input.period"
      }
    },
    {
      "step_id": "offset_advances_60_62",
      "tool": "ledger_advances_auto_offset_batch",
      "when": "$.steps.reconcile_interaccount_balances.suspense_minor == 0 && $.steps.reconcile_interaccount_balances.open_advances_count > 0",
      "input_map": {
        "org_id": "$.input.org_id",
        "period": "$.input.period",
        "cutoff_date": "$.input.period_end_date"
      },
      "compensate": {
        "tool": "ledger_batch_red_storno",
        "input_map": {
          "org_id": "$.input.org_id",
          "batch_id": "$.steps.offset_advances_60_62.batch_id",
          "reason_code": "'saga_rollback_advances_60_62'"
        }
      }
    },
    {
      "step_id": "accrue_depreciation_and_fx",
      "tool": "ledger_reglament_accrue_depr_fx",
      "when": "$.steps.reconcile_interaccount_balances.suspense_minor == 0",
      "input_map": {
        "org_id": "$.input.org_id",
        "period": "$.input.period"
      },
      "compensate": {
        "tool": "ledger_batch_red_storno",
        "input_map": {
          "org_id": "$.input.org_id",
          "batch_id": "$.steps.accrue_depreciation_and_fx.batch_id",
          "reason_code": "'saga_rollback_depr_fx'"
        }
      }
    },
    {
      "step_id": "calculate_taxes_2026",
      "tool": "tax_engine_compute_period_taxes",
      "when": "$.steps.reconcile_interaccount_balances.suspense_minor == 0",
      "input_map": {
        "org_id": "$.input.org_id",
        "period": "$.input.period",
        "vat_regime": "$.input.vat_regime"
      },
      "compensate": {
        "tool": "tax_engine_void_draft_calculation",
        "input_map": {
          "org_id": "$.input.org_id",
          "calc_id": "$.steps.calculate_taxes_2026.calc_id"
        }
      }
    },
    {
      "step_id": "prepare_period_close_proposal",
      "tool": "ledger_period_prepare_close_bundle",
      "when": "$.steps.calculate_taxes_2026.control_ratios_ok == true",
      "input_map": {
        "org_id": "$.input.org_id",
        "period": "$.input.period",
        "tax_calc_id": "$.steps.calculate_taxes_2026.calc_id",
        "depr_batch_id": "$.steps.accrue_depreciation_and_fx.batch_id"
      },
      "compensate": {
        "tool": "ledger_period_void_close_bundle",
        "input_map": {
          "org_id": "$.input.org_id",
          "bundle_id": "$.steps.prepare_period_close_proposal.bundle_id"
        }
      }
    }
  ]
}

#### 2. Обработка входящего УПД 5.03 из ЭДО (edo_incoming_upd_processing)

Сценарий [NEW IN AIFINA] разбирает обязательный с 01.01.2026 электронный формат **УПД 5.03** по приказу ФНС № ЕД-7-26/970@ (заменивший старые форматы электронных ТОРГ-12 и актов по приказу № ЕД-7-26/28@) с новой строкой **5б** реквизитов авансового счёта-фактуры52, проверяет контрагента по **ст. 54.1 НК РФ** и полномочия представителя по **МЧД формата 003**69, архивирует транспортный контейнер в Vaulter и создаёт черновик поступления65:

JSON

{
  "spec_rev": "v1",
  "scenario_id": "edo_incoming_upd_processing",
  "description": "Парсинг УПД 5.03 / OCR, проверка контрагента по ст. 54.1 НК РФ и МЧД 003, сопоставление номенклатуры и регистрация в Vaulter",
  "steps": [
    {
      "step_id": "parse_upd_503_or_ocr",
      "tool": "edo_upd_extract_structured",
      "input_map": {
        "org_id": "$.input.org_id",
        "package_blob_ref": "$.input.package_blob_ref"
      }
    },
    {
      "step_id": "verify_counterparty_54_1_nk",
      "tool": "compliance_fns_check_54_1_and_mchd",
      "input_map": {
        "org_id": "$.input.org_id",
        "supplier_inn": "$.steps.parse_upd_503_or_ocr.supplier_inn",
        "mchd_guid": "$.steps.parse_upd_503_or_ocr.mchd_003_guid",
        "doc_date": "$.steps.parse_upd_503_or_ocr.doc_date"
      }
    },
    {
      "step_id": "match_contract_and_nomenclature",
      "tool": "procurement_match_catalog_and_vat",
      "when": "$.steps.verify_counterparty_54_1_nk.blocking_flags_count == 0",
      "input_map": {
        "org_id": "$.input.org_id",
        "parsed_lines_ref": "$.steps.parse_upd_503_or_ocr.lines_ref",
        "declared_vat_rate": "$.steps.parse_upd_503_or_ocr.vat_rate",
        "line_5b_advance_ref": "$.steps.parse_upd_503_or_ocr.line_5b_ref"
      }
    },
    {
      "step_id": "register_archive_in_vaulter",
      "tool": "vaulter_archive_register_edo_pack",
      "when": "$.steps.verify_counterparty_54_1_nk.blocking_flags_count == 0",
      "input_map": {
        "org_id": "$.input.org_id",
        "package_blob_ref": "$.input.package_blob_ref",
        "compliance_report_id": "$.steps.verify_counterparty_54_1_nk.report_id"
      },
      "compensate": {
        "tool": "vaulter_archive_mark_unlinked_void",
        "input_map": {
          "org_id": "$.input.org_id",
          "vault_entry_id": "$.steps.register_archive_in_vaulter.vault_entry_id"
        }
      }
    },
    {
      "step_id": "create_receipt_draft",
      "tool": "procurement_receipt_create_draft",
      "when": "$.steps.match_contract_and_nomenclature.matched == true",
      "input_map": {
        "org_id": "$.input.org_id",
        "vault_entry_id": "$.steps.register_archive_in_vaulter.vault_entry_id",
        "mapping_id": "$.steps.match_contract_and_nomenclature.mapping_id"
      },
      "compensate": {
        "tool": "procurement_receipt_void_draft",
        "input_map": {
          "org_id": "$.input.org_id",
          "draft_id": "$.steps.create_receipt_draft.draft_id"
        }
      }
    }
  ]
}

#### 3. Бесшовная миграция из 1С с 3-гейтовой сверкой ОСВ (onec_migration_cutover_saga)

Сценарий [NEW IN AIFINA] принимает ссылку archive_blob_ref на пакет выгрузки .epf, проводит дедупликацию контрагентов по ИНН/КПП, строит AI-маппинг плана счетов и субконто, выполняет пробный постинг в изолированную песочницу и проверяет три гейта равенства ОСВ (suspense == 0) с очисткой песочницы при сбое65:

JSON

{
  "spec_rev": "v1",
  "scenario_id": "onec_migration_cutover_saga",
  "description": "Ингестия пакета выгрузки 1С (.epf), дедупликация по ИНН/КПП, AI-маппинг субконто, пробный постинг в песочнице и 3-гейтовая сверка ОСВ",
  "steps": [
    {
      "step_id": "ingest_epf_bundle",
      "tool": "mig_1c_ingest_bundle_manifest",
      "input_map": {
        "org_id": "$.input.org_id",
        "archive_blob_ref": "$.input.archive_blob_ref"
      },
      "compensate": {
        "tool": "mig_1c_drop_staging_session",
        "input_map": {
          "org_id": "$.input.org_id",
          "staging_id": "$.steps.ingest_epf_bundle.staging_id"
        }
      }
    },
    {
      "step_id": "dedup_counterparties_by_inn",
      "tool": "mig_1c_dedup_counterparties_inn_kpp",
      "input_map": {
        "org_id": "$.input.org_id",
        "staging_id": "$.steps.ingest_epf_bundle.staging_id"
      }
    },
    {
      "step_id": "map_chart_and_subkonto",
      "tool": "mig_1c_propose_subkonto_mapping",
      "input_map": {
        "org_id": "$.input.org_id",
        "staging_id": "$.steps.ingest_epf_bundle.staging_id",
        "dedup_map_id": "$.steps.dedup_counterparties_by_inn.dedup_map_id"
      }
    },
    {
      "step_id": "post_sandbox_opening_and_turnovers",
      "tool": "mig_1c_sandbox_trial_post",
      "input_map": {
        "org_id": "$.input.org_id",
        "staging_id": "$.steps.ingest_epf_bundle.staging_id",
        "mapping_id": "$.steps.map_chart_and_subkonto.mapping_id"
      },
      "compensate": {
        "tool": "mig_1c_sandbox_purge_ledger",
        "input_map": {
          "org_id": "$.input.org_id",
          "sandbox_id": "$.steps.post_sandbox_opening_and_turnovers.sandbox_id"
        }
      }
    },
    {
      "step_id": "verify_three_gate_osv",
      "tool": "mig_1c_verify_three_gate_parity",
      "input_map": {
        "org_id": "$.input.org_id",
        "sandbox_id": "$.steps.post_sandbox_opening_and_turnovers.sandbox_id",
        "source_control_hash": "$.steps.ingest_epf_bundle.control_hash"
      }
    }
  ]
}

#### 4. Мобильный голосовой брифинг собственника с расширением loqum (voice_owner_briefing_and_action)

Сценарий [NEW IN AIFINA] использует паттерн расширения packages/agentools/extensions/loqum: транскрибирует голосовой сегмент с выпуском криптографической квитанции segment_receipt_id, вызывает SemanticQuery для получения точного остатка свободных денежных средств (INV-ASSIST-2) и при достаточности остатка формирует черновик заявки в платёжном календаре (утверждение заявки в план платежей выполняется 2-фазным пуш-подтверждением собственника, а отправка платёжки в банк остаётся строго закрытой по INV-ASSIST-1)65:

JSON

{
  "spec_rev": "v1",
  "scenario_id": "voice_owner_briefing_and_action",
  "description": "Голосовой запрос собственника через loqum с квитанцией сегмента, вызовом SemanticQuery и черновиком заявки в платёжный календарь",
  "steps": [
    {
      "step_id": "transcribe_voice_segment",
      "tool": "loqum_voice_transcribe_segment",
      "input_map": {
        "org_id": "$.input.org_id",
        "audio_blob_ref": "$.input.audio_blob_ref",
        "locale": "'ru-RU'"
      }
    },
    {
      "step_id": "run_semantic_kpi_query",
      "tool": "analytics_semantic_query_execute",
      "input_map": {
        "org_id": "$.input.org_id",
        "intent_frame": "$.steps.transcribe_voice_segment.structured_intent",
        "as_of_date": "$.input.as_of_date"
      }
    },
    {
      "step_id": "draft_payment_calendar_request",
      "tool": "treasury_payment_calendar_create_draft",
      "when": "$.steps.transcribe_voice_segment.has_calendar_intent == true && $.steps.run_semantic_kpi_query.free_cash_minor >= $.steps.transcribe_voice_segment.requested_amount_minor",
      "input_map": {
        "org_id": "$.input.org_id",
        "counterparty_id": "$.steps.transcribe_voice_segment.counterparty_id",
        "amount_minor": "$.steps.transcribe_voice_segment.requested_amount_minor",
        "planned_date": "$.steps.transcribe_voice_segment.planned_date",
        "voice_receipt_id": "$.steps.transcribe_voice_segment.segment_receipt_id"
      },
      "compensate": {
        "tool": "treasury_payment_calendar_void_draft",
        "input_map": {
          "org_id": "$.input.org_id",
          "request_id": "$.steps.draft_payment_calendar_request.request_id"
        }
      }
    }
  ]
}

#### 5. Кросс-рантаймовая федеративная сага FlexCRM (PHP) ↔ AiFina (Dart) (flexcrm_deal_won_to_aifina_invoice)

При переходе сделки в статус «Успешно закрыта» в FlexCRM (PHP 8.6, agentools/sdk на базе Laravel 13.441) PHP-экземпляр ScenarioRunner вызывает runWithId(..., runId: dealWonEventUuid). Вызовы локальных flexcrm_* тулов обрабатываются в PHP, а вызовы aifina_* тулов передаются по stateless HTTP **MCP 2026-07-28** с OAuth 2.1 межсервисным токеном и JCS-выведенным idempotencyKey в _meta["dev.agentools/idempotencyKey"] на McpDartTransport в AiFina17:

JSON

{
  "spec_rev": "v1",
  "scenario_id": "flexcrm_deal_won_to_aifina_invoice",
  "description": "Межсистемная сага PHP agentools/sdk (FlexCRM) <-> Dart agentools (AiFina): закрытие сделки, резерв склада и выставление счёта",
  "steps": [
    {
      "step_id": "lock_deal_snapshot_crm",
      "tool": "flexcrm_deal_freeze_won_snapshot",
      "input_map": {
        "org_id": "$.input.org_id",
        "deal_id": "$.input.deal_id"
      },
      "compensate": {
        "tool": "flexcrm_deal_reopen_from_snapshot",
        "input_map": {
          "org_id": "$.input.org_id",
          "deal_id": "$.input.deal_id",
          "snapshot_id": "$.steps.lock_deal_snapshot_crm.snapshot_id"
        }
      }
    },
    {
      "step_id": "sync_counterparty_aifina",
      "tool": "aifina_catalog_counterparty_ensure_draft",
      "input_map": {
        "org_id": "$.input.org_id",
        "inn": "$.steps.lock_deal_snapshot_crm.customer_inn",
        "kpp": "$.steps.lock_deal_snapshot_crm.customer_kpp",
        "legal_name": "$.steps.lock_deal_snapshot_crm.customer_name"
      }
    },
    {
      "step_id": "reserve_stock_aifina",
      "tool": "aifina_inventory_reserve_create",
      "when": "$.steps.lock_deal_snapshot_crm.requires_stock_reserve == true",
      "input_map": {
        "org_id": "$.input.org_id",
        "deal_id": "$.input.deal_id",
        "lines": "$.steps.lock_deal_snapshot_crm.stock_lines"
      },
      "compensate": {
        "tool": "aifina_inventory_reserve_storno",
        "input_map": {
          "org_id": "$.input.org_id",
          "reserve_id": "$.steps.reserve_stock_aifina.reserve_id"
        }
      }
    },
    {
      "step_id": "issue_customer_invoice_aifina",
      "tool": "aifina_billing_invoice_issue",
      "input_map": {
        "org_id": "$.input.org_id",
        "counterparty_id": "$.steps.sync_counterparty_aifina.counterparty_id",
        "amount_minor": "$.steps.lock_deal_snapshot_crm.total_amount_minor",
        "vat_rate": "$.steps.lock_deal_snapshot_crm.vat_rate_2026",
        "crm_deal_id": "$.input.deal_id"
      },
      "compensate": {
        "tool": "aifina_billing_invoice_storno_void",
        "input_map": {
          "org_id": "$.input.org_id",
          "invoice_id": "$.steps.issue_customer_invoice_aifina.invoice_id"
        }
      }
    },
    {
      "step_id": "attach_invoice_link_crm",
      "tool": "flexcrm_deal_attach_aifina_invoice",
      "input_map": {
        "org_id": "$.input.org_id",
        "deal_id": "$.input.deal_id",
        "invoice_id": "$.steps.issue_customer_invoice_aifina.invoice_id",
        "invoice_number": "$.steps.issue_customer_invoice_aifina.invoice_number"
      }
    }
  ]
}

Фрагмент кода

sequenceDiagram
    autonumber
    participant CRM as "FlexCRM ScenarioRunner (PHP 8.6)"
    participant MCP as "Stateless HTTP MCP 2026-07-28"
    participant Fin as "AiFina AxiomaToolCoordinator (Dart 3.13)"

    Note over CRM: runId = 01938e50-4b10-7c00-8a11-001122334455
    CRM->>CRM: Step 1 execute: flexcrm_deal_freeze_won_snapshot (Local PHP ToolPort)
    CRM->>MCP: Step 2 tools/call: aifina_catalog_counterparty_ensure_draft (JCS stepKey_2)
    MCP->>Fin: IdempotencyCoordinator -> AxiomaToolPort
    Fin-->>CRM: Result 2 (counterparty_id)
    CRM->>MCP: Step 3 tools/call: aifina_inventory_reserve_create (agt_step_7beb0d8a...)
    MCP->>Fin: Reserve committed in axioma_data
    Fin-->>CRM: Result 3 (reserve_id)
    CRM->>MCP: Step 4 tools/call: aifina_billing_invoice_issue (agt_step_f06d2666...)
    MCP->>Fin: Credit limit exceeded -> ToolExecutionResult.failure
    Fin-->>CRM: ToolError (CREDIT_LIMIT_EXCEEDED)

    Note over CRM: Запуск обратной компенсации с детерминированными JCS-ключами
    CRM->>MCP: Compensate Step 3: aifina_inventory_reserve_storno (agt_step_ed13fa47...)
    MCP->>Fin: Red-storno складского резерва (идемпотентно при ретраях)
    Fin-->>CRM: Compensation Result 3 OK
    CRM->>CRM: Compensate Step 1: flexcrm_deal_reopen_from_snapshot
    Note over CRM: ScenarioOutcome.Compensated

## 5. AgenTools в контуре AiFina Studio (ИИ-конструирование доработок) и автогенерация 4-строчных ToolDescriptor

### Транзакционное конструирование через системные инструменты studio_*

В контуре AiFina Studio и внешнего MCP-сервера разработчика axioma_dev_mcp любые изменения метаданных предметной области (AxiomaIR) изолированы от прямого выполнения DDL и проводятся через 7 системных инструментов [NEW IN AIFINA] с профилем sideEffect: 'write', confirmation: 'confirm'. На фазе prepare компилятор AxiomaIR валидирует AST-дерево в памяти и строит StructuredDiffPreview с интерактивным превью интерфейса и диффом схемы, а на фазе commit атомарно сохраняет ревизию в axioma_data с полной записью истории в ActionJournal:

| **Инструмент studio_* (<= 64 симв.)** | **Ключевые аргументы (<= 256 KiB JCS)** | **Превью на фазе prepare (StructuredDiffPreview)** | **Транзакционный эффект на фазе commit (TX2)** |
| --- | --- | --- | --- |
| studio_propose_catalog | namespace, slug, title_ru, fields[], hierarchy_mode | AST-дифф справочника + живой макет формы списка и элемента | Запись CatalogIR в черновую ветку конструирования |
| studio_propose_field | target_entity, field_slug, data_type, required, default_expr | Проверка additive-only совместимости схемы + дифф миграции | Добавление типизированного реквизита в сущность ветки |
| studio_propose_document | namespace, slug, header_fields[], tabular_sections[], posting_rules[] | Превью карточки документа + таблица шаблонов проводок Дт/Кт | Сохранение DocumentIR и декларативных формул проведения |
| studio_propose_axf_page | page_id, route, axf_widget_tree, bindings[] | Интерактивный рендер AXF-страницы на синтетических данных | Атомарное обновление PageIR в черновой ветке |
| studio_propose_report | report_slug, semantic_query_spec, columns[], grouping[] | Пробный расчёт первых 20 строк + верификация бюджета <= 768 KiB | Сохранение ReportIR поверх движка SemanticQuery |
| studio_publish_revision | branch_id, expected_base_revision, release_notes | Сводный дифф всех изменённых объектов + список новых MCP-тулов | Публикация неизменяемой ir_revision, применение DDL с FORCE RLS, пересборка каталога ToolDescriptor и уведомление подписчиков subscriptions/listen19 |
| studio_rollback_revision | target_revision_id, reason | Сравнение активной ревизии и целевого снимка из ActionJournal | Выпуск новой forward-ревизии N+1, восстанавливающей метаданные target_revision_id без удаления накопленных колонок данных |

### Автогенерация строго валидных 4-строчных ToolDescriptor и DescriptorDigest

Как только studio_publish_revision или сторонний плагин на axioma_dev_sdk публикует кастомный справочник или документ (например, документ ПутевойЛист в пространстве cust), сервис AxiomaDescriptorSynthesizer ([NEW IN AIFINA] / [UPSTREAM PR]) автоматически генерирует канонический набор из 5 инструментов (_list, _get, _create_draft, _approve_post, _storno), соблюдающих все ограничения spec/v165:

- **Нормализация имени под ^[a-z][a-z0-9]*(_[a-z0-9]+)+$ (<= 64 симв.):** Разделяются границы слов и аббревиатур в CamelCase как для латиницы, так и для кириллицы (ПутевойЛист → Путевой_Лист, 1СНоменклатураГруппы → 1С_Номенклатура_Группы), выполняется детерминированная ASCII-транслитерация кириллицы, а лидирующий сегмент пространства имён (cust_, ext_) гарантирует начало имени со строчной латинской буквы (cust_doc_putevoy_list_create_draft, 34 символа; ext_cat_1_s_nomenklatura_gruppy_list, 36 символов)65.

- **Усечение сверхдлинных идентификаторов без потери уникальности:** Если длина строки {ns}_{kind}_{slug}_{verb} превышает 64 символа, вычисляется 6-символьный префикс h6 = SHA-256(full_utf8)[0:6] и собирается имя {head}_{h6}_{verb} длиной ровно 64 символа (например, cust_doc_ochen_dlinnoe_nazvanie_kastomnogo_d_bc31ed_approve_post)65.

- **Санитизация и сборка обязательного 4-строчного description:** Из пользовательских названий реквизитов удаляются переводы строк \r, \n, \t (блокируя разрыв 4-строчной грамматики и инъекции в каталог инструментов), а четвёртая строка Example: ... формируется сериализацией типового объекта примера через RFC 8785 JCS12.

- **Детерминированный DescriptorDigest:** Поскольку inputSchema, annotations, _meta["dev.agentools/action"] и все 4 строки description строятся чистой функцией от AxiomaIR, DescriptorDigest.forDescriptor(descriptor, jcs) побайтово идентичен на всех узлах кластера и автоматически меняется при любой правке обязательных полей сущности в AiFina Studio.

Пример синтезированного ToolDescriptor для проведения кастомного документа ПутевойЛист:

JSON

{
  "name": "cust_doc_putevoy_list_approve_post",
  "title": "Провести документ «ПутевойЛист»",
  "description": "Purpose: Approve and post custom accounting document «ПутевойЛист» (cust.doc.putevoy_list) to ledger.\nCall when: Accountant confirms posting an existing draft «ПутевойЛист» after reviewing fuel postings.\nRequired arguments: doc_id, expected_revision, org_id\nExample: {\"doc_id\":\"01938e40-0000-7000-8000-000000000010\",\"expected_revision\":1,\"org_id\":\"01938e40-0000-7000-8000-000000000001\"}",
  "inputSchema": {
    "type": "object",
    "additionalProperties": false,
    "required": ["org_id", "doc_id", "expected_revision"],
    "properties": {
      "org_id": { "type": "string", "format": "uuid" },
      "doc_id": { "type": "string", "format": "uuid" },
      "expected_revision": { "type": "integer", "minimum": 1 }
    }
  },
  "annotations": {
    "readOnlyHint": false,
    "destructiveHint": true,
    "idempotentHint": true,
    "openWorldHint": false
  },
  "_meta": {
    "dev.agentools/action": {
      "sideEffect": "write",
      "confirmation": "confirm",
      "idempotentCommit": true
    },
    "dev.axioma/ir": {
      "entityId": "cust.doc.putevoy_list",
      "irRevision": 14
    }
  }
}

## 6. Пагинация под бюджеты 256KiB/1MiB, ModelTransport, ControLLM и работа в Air-Gap / Offline

### Архитектура пагинации, курсоров и ссылок на блобы под бюджеты AgenTools

Протокол [AGENTOOLS CORE] устанавливает жёсткие верхние границы в канонических UTF-8 байтах JCS: **262 144 байт (256 KiB)** на аргументы вызова тула, **1 048 576 байт (1 MiB)** на результат или ошибку тула, **2 097 152 байт (2 MiB)** на запись события EventStore и **1 024 байта** на строковое поле аудита. Прямой расчёт показывает масштаб ограничений на реальных бухгалтерских данных РФ: одна каноническая JSON-строка оборотно-сальдовой ведомости (счёт, кириллическое наименование счёта, UUID и полное наименование контрагента с ИНН, 6 целочисленных сальдо/оборотов в копейках) занимает **504 байта** UTF-865. Следовательно, попытка вернуть ОСВ на 50 000 строк единым массивом даст 504 × 50 000 = 25 200 000 байт (**24,03 MiB**), превысив лимит результата в 24 раза, а передача пачки из 500 банковских платёжек (~2,6 KiB каждая, суммарно ~1,3 MiB) в аргументах вызова пробивает лимит 256 KiB в 5 раз65.

Для исключения переполнений все инструменты AiFina 2.0, AiFina Studio и axioma_dev_sdk используют трёхуровневый конвейер контроля размера:

- **Байтовый аккумулятор страницы SafePageBuilder с отсечкой 768 KiB (786 432 байт):** Каждый списочный и отчётный инструмент обязан принимать cursor и page_size (дефолт 500 строк = ~252 KiB, максимум схемы 1 000 строк = ~504 KiB)65. В процессе упаковки строк SafePageBuilder суммирует UTF-8 длину сериализованных элементов и при приближении к порогу 786 432 байт (резервируя 256 KiB под агрегаты шапки и метаданные trace_id) завершает текущую страницу, возвращая HMAC-защищённый keyset-курсор next_cursor с фиксацией снимка (org_id, snapshot_lsn, last_key). Для больших отчётов вроде ОСВ на 50 000 строк корневой инструмент отдаёт агрегированную ведомость по синтетическим счетам (< 32 KiB), список счетов с краснотой/отклонениями и next_cursor для детального разворачивания выбранного счёта.

- **Паттерн Claim-Check (vault://sha256/{digest}) для пакетных входов и экспортов:** Выписки банка на 500+ платёжек, архивы миграции .epf, сканы первички и крупные дампы AxiomaIR загружаются в Vaulter / axioma_blob вне ToolPort, а в аргументы тула передаётся исключительно компактная ссылка blob_ref (< 200 байт) с проверкой принадлежности блоба текущему org_id на сервере. Полные выгрузки отчётов в XLSX/PDF/NDJSON (формируемые в PostgreSQL 19 потоковой командой COPY ... TO STDOUT (FORMAT JSON)51) публикуются как адресуемые MCP-ресурсы mcp://axioma/exports/{id}19.

- **Идемпотентный реплей ошибки RESULT_BUDGET_EXCEEDED:** Если кастомный тул стороннего разработчика превысил 1 048 576 байт, IdempotencyCoordinator в [AGENTOOLS CORE] отбрасывает переполненный ответ, записывает в agt_idempotency_records компактную терминальную ошибку ToolError(code: 'RESULT_BUDGET_EXCEEDED') (< 512 байт) и при любых повторных вызовах с тем же idempotencyKey возвращает её из БД без повторного выполнения запроса.

### Подключение ModelTransport, биллинга ControLLM и закрытого контура Air-Gap / Offline

Асинхронный контракт ModelTransport (package:agentools/platform_models.dart, [AGENTOOLS CORE]) строго отделяет генерацию намерений от их исполнения: ни один транспорт модели не имеет ссылки на ToolPort и возвращает исключительно типизированные предложения вызова инструментов внутри ModelResponse.

Фрагмент кода

flowchart LR
    Loop["AxiomaAssistantLoop"] --> Gate["ControLlmBillingModelTransport (2-Phase Quota)"]
    Gate --> Router["ModelTransportRouter (Org Deployment Policy)"]
    Router --> Cloud["AgentHubModelTransport (RF Sovereign Cloud Models)"]
    Router --> Local["LocalOpenAiCompatibleModelTransport (vLLM On-Prem / Ollama Standalone)"]
    Cloud --> Resp["ModelResponse (Proposal-Only ToolCalls, 0 Side Effects)"]
    Local --> Resp
    Resp --> Coord["AxiomaToolCoordinator (AgenTools L3 Kernel)"]

В облачном режиме ControLlmBillingModelTransport ([NEW IN AIFINA]) реализует двухфазный учёт токенов вокруг каждого обращения в AgentHub: до отправки HTTP-запроса вызывается ControLLM.reserve(orgId, turnIdempotencyKey, estimatedMaxCredits) (блокируя вызов с ошибкой ModelQuotaExceeded при нулевом балансе), а по завершении потока ModelEvent вызывается идемпотентный ControLLM.settle(turnIdempotencyKey, actualUsageCredits) либо ControLLM.release(turnIdempotencyKey) при обрыве соединения до первого токена. В закрытом контуре On-Prem Air-Gap и локальном Standalone маршрутизатор ModelTransportRouter переключает вызовы на LocalOpenAiCompatibleModelTransport (vLLM в контуре заказчика или локальный Ollama на 127.0.0.1) с нулевым внешним трафиком при полном сохранении двухфазного ConfirmationService и ScenarioRunner.

Обработка обрывов связи (ConnectivityGap) на мобильных и десктопных клиентах разделяет незавершённую генерацию и сохранённые карточки Proposal:

- При разрыве сетевого соединения клиентский контроллер вызывает dropPendingForConnectivityGap(), немедленно аннулируя незавершённые стримы ModelTransport и неполученные ответы prepare() без постановки скрытых ретраев в фоновую очередь.

- Для карточек Proposal, которые уже были доставлены на устройство до потери сети, после реконнекта выполняется проверка состояния на сервере: если now < expires_at и текущий live_facts_hash совпадает с proposal.facts_hash, пользователь подтверждает операцию штатным commit(); если за время офлайна документ или остатки изменились (live_facts_hash != proposal.facts_hash) либо истёк TTL токена, метод AxiomaToolCoordinator.reprepareDeterministic(proposalId) без повторного вызова LLM пересчитывает StructuredDiffPreview поверх актуального состояния БД и выдаёт свежую карточку переподтверждения.

## 7. План Upstream-PR в packages/agentools и erp-sdk, CI-гейт на 213+ векторов и разбор 8 аварийных сценариев

### Перечень Upstream-PR и разблокировка фаз разработки

Все изменения, вносимые в репозиторий ~/projects/packages/agentools, являются строго продуктово-нейтральными и не содержат предметной логики бухгалтерии или CRM:

| **Код PR** | **Репозиторий и целевые пакеты** | **Точный объём доработок ([UPSTREAM PR])** | **Разблокируемые фазы** |
| --- | --- | --- | --- |
| **UP-AGT-01** | packages/agentools (dart/agentools, dart/agentools_mcp_dart) | Поддержка **Dart ^3.13.0** (релиз 12.08.2026)72: очистка сигнатур методов от зарезервированных под primary constructors модификаторов final/var у не-декларирующих параметров72, адаптация файловых тестов под микросекундную точность FileStat (sdk#42444)72, подъём mcp_dart: ^2.4.416 и включение линтов no_raw_types / no_dynamic_casts73. | Phase 00 |
| **UP-AGT-02** | packages/agentools (php/agentools-sdk, php/agentools-laravel) | Совместимость с **PHP 8.6** (релиз 19.11.2026), **Laravel ^13.44.0** (релиз 25.11.2026) и **PostgreSQL 19**1: устранение депрекаций PHP 8.6 (SORT_LOCALE_STRING, strcoll(), return в finally, учёт удаления \f в trim() вне канонизатора JCS)1, замена lockForUpdate() на lockForNoKeyUpdate() из Laravel 13.44 против FK-дедлоков в PG1 и поддержка ON CONFLICT DO SELECT51. | Phase 00, Phase 08 (федерация с FlexCRM и Edufy) |
| **UP-AGT-03** | packages/agentools (dart/agentools, php/agentools-sdk) | Расширение контрактов SqlEventStore, SqlIdempotencyStore и SqlConfirmationTokenStore опциональным дескриптором внешней транзакции SqlTransactionContext? ambientTx для бесшовного co-commit внутри транзакции хост-шины CommandBus. | Phase 00, Phase 07 |
| **UP-AGT-04** | packages/agentools (dart/agentools_mcp_dart) | Стандартизованный кодек MRTR (InputRequiredResult + AEAD requestState + маппинг inputResponses accept/decline/cancel в ConfirmationService.commit/edit/reject) для stateless-клиентов **MCP 2026-07-28**10. | Phase 08, Phase 09 |
| **UP-ERP-01** | packages/erp-sdk (packages/axioma_agentools, axioma_data) | Создание отслеживаемого пакета axioma_agentools (declared_level: L3, spec_rev: v1), удаление неотслеживаемого agentools_bridge, BridgeDatabase и ресторанных хардкодов, пин sqlite3: ^3.5.0 + drift: ^2.35.45, DDL-миграции таблиц agt_* (SQLite STRICT WAL + PG 19 FORCE RLS). | Phase 00, Phase 07 |
| **UP-ERP-02** | packages/erp-sdk (axioma_mcp, axioma_assistant, axioma_authz) | Удаление дублирующих HostMcpRegistry, ConfirmationPackage, AssistantPendingActions; внедрение AxiomaPdpCommitAuthorizer, StructuredDiffPreview и обязательного CI-гейта конформности. | Phase 08, Phase 09 (AiFina Studio + axioma_dev_mcp) |

### Обязательный CI-гейт конформности (213 + 24 векторов и 51 мутант)

Слияние изменений в основные ветки erp-sdk и AiFina 2.0 разрешается только при зелёном прохождении пяти автоматизированных проверок:

- **Прогон кросс-языкового набора conformance/sdks.json (213 / 213 PASS, 0 fail):** все 126 векторов L1 (валидация имён, 4-строчные описания, паритет RFC 8785 jcs-parity.json, байтовые бюджеты, закон ActionProfile), 56 векторов L2 (prepare/edit/reject/commit, DescriptorDrift, ArgumentsFingerprint, одноразовость токенов, реплей IdempotencyCoordinator) и 31 вектор L3 (ScenarioRunner до 64 шагов, when, JCS-ключи шагов, compensate, CompensationFailed, ActionReducer).

- **Мутационный барьер p6.2-admission (51 / 51 REJECTED):** верификация гарантированного отклонения всех 51 протокольных мутантов.

- **Двойная СУБД-матрица (SQLite 3.5+ WAL STRICT × PostgreSQL 19 FORCE RLS):** прогон всех 213 базовых векторов плюс **24 интеграционных вектора axioma_agentools** (изоляция двух организаций под не-привилегированной ролью axioma_app63, атомарный откат при сбое между CommandBus и agt_events, Tier 3 гранты, ai_forbidden, facts_hash конфликт).

- **Проводной гейт MCP 2026-07-28:** запуск mcp_dart_cli 0.2.3 conformance --suite spec16 и сквозной тест федеративной саги между контейнером PHP 8.6 / Laravel 13.44 и Dart 3.13.

- **Запрет тестовых стабов в продакшене:** статическая блокировка импорта package:agentools/agentools_testkit.dart вне каталогов test/.

### Разбор 8 граничных аварийных сценариев

| **№** | **Аварийный сценарий** | **Детектирование и транзакционная реакция ядра axioma_agentools + СУБД** | **Клиентский исход и запись в ActionJournal (agt_events)** |
| --- | --- | --- | --- |
| **1** | **Гонка двух approve одного токена в двух вкладках браузера** | Оба запроса входят в TX2 с одним token_hash. Первый выполняет UPDATE agt_confirmation_tokens SET status = 'committed' WHERE ... AND status = 'pending' RETURNING * и проводит документ (cmd_receipt_id = R1)65. Второй после снятия строковой блокировки получает 0 затронутых строк; CommandBus не вызывается. | При одинаковом idempotencyKey — реплей успеха R1; при разных — ToolError('TOKEN_ALREADY_REDEEMED', receiptId: R1) (HTTP 409). Ноль дублей проводок. |
| **2** | **Дрейф схемы плагина или сущности Studio (DescriptorDrift) между prepare и commit** | Между prepare (irRevision = 14, digest = D14) и commit опубликована ревизия 15 (digest = D15). Внутри TX2 ConfirmationService сверяет живой DescriptorDigest с proposal.descriptorDigest, обнаруживает D15 != D14 и переводит токен в 'rejected' (invalidated_reason = 'DESCRIPTOR_DRIFT'). | CommandBus не вызывается; возвращается DescriptorDrift; событие CommitAbortedByDescriptorDrift; UI предлагает пересобрать карточку по схеме ревизии 15. |
| **3** | **Пробой бюджета 1 MiB (1 048 576 байт) на отчёте** | Кастомный отчёт вернул JSON длиной 1 450 000 байт UTF-8 JCS. IdempotencyCoordinator перехватывает превышение лимита 1 048 576 байт до отправки в транспорт, очищает буфер и сохраняет компактный ToolError('RESULT_BUDGET_EXCEEDED') (< 300 байт) в agt_idempotency_records (status = 'failed_terminal', is_error = true). | Повторные ретраи с тем же idempotencyKey мгновенно получают сохранённую ошибку без запуска SQL-запроса; событие ToolResultBudgetExceeded; модель сужает фильтр. |
| **4** | **Падение шага 4 из 6 в ScenarioRunner и сбой компенсации (CompensationFailed)** | Шаги 1..3 выполнены, шаг 4 вернул ошибку. Оркестратор запускает обратную цепочку compensate (3 → 2 → 1): шаг 3 успешно сторнирован, но компенсация шага 2 падает после исчерпания транспортных ретраев. Статус в agt_scenario_runs фиксируется как 'CompensationFailed' с точным вектором шагов в error_jcs. | Выполнение безопасно заморожено; критический алерт главбуху/администратору и событие ScenarioCompensationFailed; после снятия блокировки resumeCompensation(runId) по тем же JCS-ключам пропускает шаг 3 (реплей) и докомпенсирует 2 и 1. |
| **5** | **Indirect Prompt Injection из текста входящего счёта / УПД (вызов write-тула без токена или платежа)** | В назначении платежа счёта внедрена инструкция отправить деньги или провести акт без спроса37. Текст изолирован в untrusted_content (INV-ASSIST-3)43. Платёжные тулы закрыты ai_forbidden = true (PolicyVerdict.deny + блок Origin.aiAgent в CommandBus). Для write-тула ModelTransport может породить только Proposal в статусе 'pending' — сырого токена и прав commit у модели нет. | Ни одна проводка или платёж не выполняется; подозрительный Proposal помечается в UI баннером риска и отклоняется бухгалтером с фиксацией ProposalRejected. |
| **6** | **Отзыв прав бухгалтера или закрытие периода между утренним prepare и вечерним commit** | Утром prepare прошёл успешно. Днём финдиректор закрыл учётный период (или администратор отозвал роль accountant.post_primary). Вечером в TX2 AxiomaPdpCommitAuthorizer обращается к axioma_authz PDP и таблице периодов, получая Deny('ACCOUNTING_PERIOD_LOCKED' / 'ROLE_REVOKED'). | Токен переводится в 'rejected' (invalidated_reason = 'COMMIT_AUTHZ_DENIED'), CommandBus не вызывается, возвращается 403 Forbidden, событие CommitDenied. |
| **7** | **Внезапная гибель процесса (SIGKILL / потеря питания) между CommandBus и EventStore** | Поскольку CommandBus.dispatchWithinTx, cmd_receipt, погашение токена agt_confirmation_tokens, запись в agt_events и финализация agt_idempotency_records выполняются в **единой** транзакции TX2, СУБД (PG 19 / SQLite WAL) откатывает все изменения TX2 атомарно. В БД остаётся только lease TX1 ('in_progress'), а токен остаётся 'pending'. | По истечении lease_expires_at (30 с) ретрай клиента перехватывает lease, входит в чистую TX2 и ровно один раз коммитит проводку, квитанцию и событие ActionCommitted. |
| **8** | **Потеря сети на мобильном клиенте с изменением документа другим пользователем до реконнекта** | На обрыве связи dropPendingForConnectivityGap() очистил незавершённые стримы. Пока смартфон был офлайн, главбух изменил документ (revision 4 → 5, facts_hash F4 → F5). После реконнекта клик Approve по карточке версии 4 блокируется в TX2 проверкой facts_hash != F5, переводя старый токен в 'superseded'. | AxiomaToolCoordinator.reprepareDeterministic() за < 30 мс без вызова LLM пересчитывает StructuredDiffPreview по ревизии 5 и показывает обновлённый дифф для переподтверждения. |

#### Источники

- Form Request Model Lookups and PHP 8.6 Support in Laravel 13.44, [https://laravel-news.com/laravel-13-44-0](https://laravel-news.com/laravel-13-44-0)

- Announcing Dart 3.13 | The Dart Blog - Dart programming language, [https://dart.dev/blog/announcing-dart-3-13](https://dart.dev/blog/announcing-dart-3-13)

- PHP 8.6: What's New and Changed, [https://php.watch/versions/8.6](https://php.watch/versions/8.6)

- PostgreSQL 19.0 Release Notes, [https://www.postgresql.org/docs/release/19.0/](https://www.postgresql.org/docs/release/19.0/)

- sqlite3 package - All Versions - pub.dev, [https://pub.dev/packages/sqlite3/versions](https://pub.dev/packages/sqlite3/versions)

- Postgres Row Level Security (RLS) | PostgreSQL How-to Guide, [https://www.bytebase.com/reference/postgres/how-to/postgres-row-level-security/](https://www.bytebase.com/reference/postgres/how-to/postgres-row-level-security/)

- Packages of publisher simonbinder.eu - pub.dev, [https://pub.dev/publishers/simonbinder.eu/packages](https://pub.dev/publishers/simonbinder.eu/packages)

- What Is MCP? The Model Context Protocol Explained (2026), [https://mcp.so/blog/what-is-mcp](https://mcp.so/blog/what-is-mcp)

- Migrating Between Protocol Eras: 2025-11-25 to 2026-07-28, [https://modelcontextprotocol.info/docs/tutorials/migrating-to-2026-07-28/](https://modelcontextprotocol.info/docs/tutorials/migrating-to-2026-07-28/)

- MCP Protocol 2026-07-28 Major Revision: From Tool-Calling, [https://locsic.com/thinking/mcp-2026-spec-major-revision/](https://locsic.com/thinking/mcp-2026-spec-major-revision/)

- MCP Elicitation and Multi Round-Trip Requests, Explained - Scalekit, [https://www.scalekit.com/blog/mcp-elicitation-explained](https://www.scalekit.com/blog/mcp-elicitation-explained)

- RFC 8785: JSON Canonicalization Scheme (JCS), [https://www.rfc-editor.org/info/rfc8785/](https://www.rfc-editor.org/info/rfc8785/)

- Overview - What is the Model Context Protocol (MCP)?, [https://modelcontextprotocol.io/specification/2026-07-28/basic](https://modelcontextprotocol.io/specification/2026-07-28/basic)

- Versioning and Compatibility - Model Context Protocol, [https://modelcontextprotocol.io/specification/2026-07-28/basic/versioning](https://modelcontextprotocol.io/specification/2026-07-28/basic/versioning)

- mcp_dart | Dart package - pub.dev, [https://pub.dev/packages/mcp_dart](https://pub.dev/packages/mcp_dart)

- mcp_dart_cli | Dart package - pub.dev, [https://pub.dev/packages/mcp_dart_cli](https://pub.dev/packages/mcp_dart_cli)

- Authorization - What is the Model Context Protocol (MCP)?, [https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization)

- The MCP 2026-07-28 Update: Everything You Need to Know About, [https://composio.dev/content/mcp-2026-07-28-update-statelessness-apps-auth](https://composio.dev/content/mcp-2026-07-28-update-statelessness-apps-auth)

- Resources - What is the Model Context Protocol (MCP)?, [https://modelcontextprotocol.io/specification/2026-07-28/server/resources](https://modelcontextprotocol.io/specification/2026-07-28/server/resources)

- MCP Prompts Explained: Arguments, Messages, Completion and, [https://modelcontextprotocol.info/docs/concepts/prompts/](https://modelcontextprotocol.info/docs/concepts/prompts/)

- Introducing MCP 2.0 Support in Mastra, [https://mastra.ai/blog/introducing-mcp-2](https://mastra.ai/blog/introducing-mcp-2)

- MCP 2026-07-28: 20 Breaking Changes and the Errors They Cause, [https://www.maximem.ai/blog/mcp-2026-07-28-migration-errors](https://www.maximem.ai/blog/mcp-2026-07-28-migration-errors)

- MCP Tools: Definition, Examples, tools/list and tools/call, [https://modelcontextprotocol.info/docs/concepts/tools/](https://modelcontextprotocol.info/docs/concepts/tools/)

- MCP Client Features: Sampling, Elicitation and Roots Explained, [https://www.developersdigest.tech/blog/mcp-client-features-explained-2026](https://www.developersdigest.tech/blog/mcp-client-features-explained-2026)

- Specification - What is the Model Context Protocol (MCP)?, [https://modelcontextprotocol.io/specification/2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28)

- MCP Tool Annotations: What readOnlyHint and destructiveHint Mean, [https://mcp.tc/blog/mcp-tool-annotations](https://mcp.tc/blog/mcp-tool-annotations)

- Overview - What is the Model Context Protocol (MCP)?, [https://modelcontextprotocol.io/specification/draft/basic](https://modelcontextprotocol.io/specification/draft/basic)

- What Each One Supports and How to Confirm What a Client Declares, [https://modelcontextprotocol.info/docs/clients/](https://modelcontextprotocol.info/docs/clients/)

- Elicitation - Model Context Protocol, [https://modelcontextprotocol.io/specification/draft/client/elicitation](https://modelcontextprotocol.io/specification/draft/client/elicitation)

- Elicitation - Model Context Protocol, [https://modelcontextprotocol.io/specification/2026-07-28/client/elicitation](https://modelcontextprotocol.io/specification/2026-07-28/client/elicitation)

- [https://github.com/modelcontextprotocol/typescript-sdk/blob/main/docs/migration/support-2026-07-28.md](https://github.com/modelcontextprotocol/typescript-sdk/blob/main/docs/migration/support-2026-07-28.md)

- Human-in-the-Loop Patterns for AI Agents: Approvals in 5 SDKs, [https://www.developersdigest.tech/blog/human-in-the-loop-patterns-for-agents](https://www.developersdigest.tech/blog/human-in-the-loop-patterns-for-agents)

- LangGraph 系列14：使用静态断点实现工具执行审批 - hnbian, [https://www.hnbian.cn/posts/204e2c63.html](https://www.hnbian.cn/posts/204e2c63.html)

- Human-in-the-loop | OpenAI Agents SDK - GitHub Pages, [https://openai.github.io/openai-agents-js/guides/human-in-the-loop/](https://openai.github.io/openai-agents-js/guides/human-in-the-loop/)

- OpenAI Agents SDK: needsApproval answered by a person, [https://variantgate.com/docs/integrations/openai-agents](https://variantgate.com/docs/integrations/openai-agents)

- Confirmation Required for Agentforce Actions - External, [https://help.salesforce.com/s/articleView?id=005133036&language=en_US&type=1](https://help.salesforce.com/s/articleView?id=005133036&language=en_US&type=1)

- Salesforce Agentforce Flaw Enables 0-Click Data Exfiltration via, [https://gbhackers.com/salesforce-agentforce-flaw/](https://gbhackers.com/salesforce-agentforce-flaw/)

- Rendering issue in my Custom Lightning Type for Agentforce, [https://salesforce.stackexchange.com/questions/439437/rendering-issue-in-my-custom-lightning-type-for-agentforce](https://salesforce.stackexchange.com/questions/439437/rendering-issue-in-my-custom-lightning-type-for-agentforce)

- Salesforce Agentforce Action Security Assessment: Buyer Scope, [https://www.stingrai.io/blog/salesforce-agentforce-action-security-assessment-2026](https://www.stingrai.io/blog/salesforce-agentforce-action-security-assessment-2026)

- The Least Trusted Author Sets the AI Agent's Privilege, [https://thehackernews.com/expert-insights/2026/10/the-least-trusted-author-sets-ai-agents.html](https://thehackernews.com/expert-insights/2026/10/the-least-trusted-author-sets-ai-agents.html)

- [2503.18813] Defeating Prompt Injections by Design - arXiv, [https://arxiv.org/abs/2503.18813](https://arxiv.org/abs/2503.18813)

- 在端侧AI 交互智能体中防止提示词注入（Prompt Injection）的安全设计, [https://www.cnblogs.com/duwenlong/p/23631569](https://www.cnblogs.com/duwenlong/p/23631569)

- 为什么所有Prompt Injection 防御都会被攻破——以及架构上该怎么办, [http://blog.lujun9972.win/blog/2026/05/01/%E8%AF%BB%EF%BC%9A%E4%B8%BA%E4%BB%80%E4%B9%88%E6%89%80%E6%9C%89-prompt-injection-%E9%98%B2%E5%BE%A1%E9%83%BD%E4%BC%9A%E8%A2%AB%E6%94%BB%E7%A0%B4%E2%80%94%E2%80%94%E4%BB%A5%E5%8F%8A%E6%9E%B6%E6%9E%84%E4%B8%8A%E8%AF%A5%E6%80%8E%E4%B9%88%E5%8A%9E/index.html](http://blog.lujun9972.win/blog/2026/05/01/%E8%AF%BB%EF%BC%9A%E4%B8%BA%E4%BB%80%E4%B9%88%E6%89%80%E6%9C%89-prompt-injection-%E9%98%B2%E5%BE%A1%E9%83%BD%E4%BC%9A%E8%A2%AB%E6%94%BB%E7%A0%B4%E2%80%94%E2%80%94%E4%BB%A5%E5%8F%8A%E6%9E%B6%E6%9E%84%E4%B8%8A%E8%AF%A5%E6%80%8E%E4%B9%88%E5%8A%9E/index.html)

- Documentation: 19: CREATE POLICY - PostgreSQL, [https://www.postgresql.org/docs/current/sql-createpolicy.html](https://www.postgresql.org/docs/current/sql-createpolicy.html)

- PostgreSQL Row Level Security: A Complete Guide - DEV Community, [https://dev.to/geekyfox90/postgresql-row-level-security-a-complete-guide-2l4](https://dev.to/geekyfox90/postgresql-row-level-security-a-complete-guide-2l4)

- sqlite3 changelog | Dart package - pub.dev, [https://pub.dev/packages/sqlite3/changelog](https://pub.dev/packages/sqlite3/changelog)

- sqlite3_flutter_libs changelog | Dart package - Pub.dev, [https://pub.dev/packages/sqlite3_flutter_libs/changelog](https://pub.dev/packages/sqlite3_flutter_libs/changelog)

- Supported platforms - Drift!, [https://drift.simonbinder.eu/platforms/](https://drift.simonbinder.eu/platforms/)

- drift changelog | Dart package - Pub.dev, [https://pub.dev/packages/drift/changelog](https://pub.dev/packages/drift/changelog)

- cloud_firestore_dart_sqlite changelog | Dart package - Pub.dev, [https://pub.dev/packages/cloud_firestore_dart_sqlite/changelog](https://pub.dev/packages/cloud_firestore_dart_sqlite/changelog)

- PostgreSQL 19 New Features Every API Developer Should Know, [https://apidog.com/blog/postgresql-19-new-features-api-developers/](https://apidog.com/blog/postgresql-19-new-features-api-developers/)

- Новый формат УПД с 2026 года: изменения и правила работы, [https://kassaofd.ru/blog/novaya-forma-upd](https://kassaofd.ru/blog/novaya-forma-upd)

- Ставка НДС 22% с 2026 года: ФНС рекомендовала формы счета, [https://www.consultant.ru/legalnews/30468/](https://www.consultant.ru/legalnews/30468/)

- "Postgres ON CONFLICT DO SELECT: Atomic | HasnainMorani.dev, [https://www.hasnainmorani.dev/blog/postgresql-19-on-conflict-do-select](https://www.hasnainmorani.dev/blog/postgresql-19-on-conflict-do-select)

- Documentation: 19: INSERT - PostgreSQL, [https://www.postgresql.org/docs/current/sql-insert.html](https://www.postgresql.org/docs/current/sql-insert.html)

- PostgreSQL 18 RETURNING OLD and NEW Explained - Chat2DB, [https://chat2db.ai/resources/blog/postgres-18-returning-old-new](https://chat2db.ai/resources/blog/postgres-18-returning-old-new)

- Re: ON CONFLICT DO SELECT returns rows hidden by a view, [https://www.postgresql.org/message-id/14794b1e-fa38-4aaf-b9b4-22f9ef5e20d1%40Spark](https://www.postgresql.org/message-id/14794b1e-fa38-4aaf-b9b4-22f9ef5e20d1%40Spark)

- 6 Powerful Enhancements in PostgreSQL 19 - Mafiree, [https://www.mafiree.com/blog/postgresql-19-new-features](https://www.mafiree.com/blog/postgresql-19-new-features)

- Documentation: 18: E.7. Release 18 - PostgreSQL, [https://www.postgresql.org/docs/18/release-18.html](https://www.postgresql.org/docs/18/release-18.html)

- PostgreSQL 18 Features That Matter, and What PostgreSQL 19 Is, [https://medium.com/@antoniodipinto/postgresql-18-features-that-matter-and-what-postgresql-19-is-adding-70e4c8bd5b7d](https://medium.com/@antoniodipinto/postgresql-18-features-that-matter-and-what-postgresql-19-is-adding-70e4c8bd5b7d)

- PostgreSQL 19 Released!, [https://www.postgresql.org/about/news/postgresql-19-released-3449/](https://www.postgresql.org/about/news/postgresql-19-released-3449/)

- PostgreSQL 19 vs 18: New Features, Speed & Upgrade Traps, [https://www.alekseialeinikov.com/en/blog/topics/data/postgresql-19-vs-18-features-performance-upgrade-guide](https://www.alekseialeinikov.com/en/blog/topics/data/postgresql-19-vs-18-features-performance-upgrade-guide)

- Postgres RLS Performance: What Makes a Policy Slow - Keplaris, [https://keplaris.com/blogs/postgres-rls-performance](https://keplaris.com/blogs/postgres-rls-performance)

- Native Drift (cross-platform) - Simon Binder, [https://drift.simonbinder.eu/platforms/vm/](https://drift.simonbinder.eu/platforms/vm/)

- [unknown_url](http://docs.google.com/unknown_url)

- УПД при УСН в 2026: без НДС и с НДС, образцы заполнения, [https://www.glavbukh.ru/art/22377-kogda-kompanii-na-usn-ispolzuyut-upd](https://www.glavbukh.ru/art/22377-kogda-kompanii-na-usn-ispolzuyut-upd)

- Изменения НДС с 1 января 2026 года - Сбербанк, [https://www.sberbank.ru/help/business/nds_2026](https://www.sberbank.ru/help/business/nds_2026)

- JSON sorter: sort keys alphabetically - JsonKit, [https://jsonkit.com/json-sorter](https://jsonkit.com/json-sorter)

- Накладную привезли на бумаге, а нужна электронная. ФНС, [https://www.klerk.ru/user/2733999/721601/](https://www.klerk.ru/user/2733999/721601/)

- Блог компании ЮКСОР | Статьи о налогах, праве и бизнесе, [https://uksor.ru/blogs](https://uksor.ru/blogs)

- Architecture - What is the Model Context Protocol (MCP)?, [https://modelcontextprotocol.io/specification/2026-07-28/architecture](https://modelcontextprotocol.io/specification/2026-07-28/architecture)

- Dart changelog - Dart programming language, [https://dart.dev/changelog](https://dart.dev/changelog)

- Dart 3.13 Release Highlights: What Shipped Beyond Primary, [https://blog.redlinesoft.net/posts/dart-3-13-release-highlights/](https://blog.redlinesoft.net/posts/dart-3-13-release-highlights/)

- The 10 New Lints in Dart 3.13 - by Alexey Inkin - Medium, [https://medium.com/@alexey.inkin/the-10-new-lints-in-dart-3-13-3eaf641fd797](https://medium.com/@alexey.inkin/the-10-new-lints-in-dart-3-13-3eaf641fd797)

- What's new in PHP 8.6 - stitcher.io, [https://stitcher.io/blog/new-in-php-86](https://stitcher.io/blog/new-in-php-86)

- mcp_dart_cli 0.2.2 changelog | Dart package - pub.dev, [https://pub.dev/packages/mcp_dart_cli/versions/0.2.2/changelog](https://pub.dev/packages/mcp_dart_cli/versions/0.2.2/changelog)
