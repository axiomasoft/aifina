# Архитектурная спецификация AI-Native Бухгалтерии, виртуального Финдиректора и автономного On-Premise AI-контура AiFina 2.0

Настоящая спецификация задаёт готовую к прямой кодогенерации архитектуру AI-контура платформы **AiFina 2.0**, в которой единый первичный факт хозяйственной жизни синхронно двигает Операционные субкниги, Управленческую книгу (CF, P&L, Баланс, Бюджеты) и Регламентированную книгу РСБУ (План счетов 94н, НУ по ПБУ 18/02, Книги покупок и продаж со ставкой НДС 22%, КУДиР УСН со ставками НДС 5%/7% и порогом 20 млн ₽1) для двух персон интерфейса AXF («Владелец/СЕО» и «Главбух/Аутсорсер») во всех трёх контурах развёртывания D28 (Standalone Desktop, Local Server / Air-Gap Box, Cloud SaaS finup.ru). Спецификация опирается на реализованный инвентарь packages/erp-sdk (axioma_mcp, axioma_assistant, axioma_authz [EXISTING SDK]) и сервисы экосистемы (KnowKit, ControLLM, Tariffler, AgentHub, Loqum, Proxyma, Vaulter [EXISTING SDK]), соблюдая инварианты INV-ASSIST-1..7, целочисленное представление денег Money(int amountMinor, String currencyCode) в int64/BigInt со ставками в nano = 10^9, режим append-only (fin_journal_entry, sys_audit_record, ai_action_trace — сторно только через Ledger.reverse), поставку ставок НК РФ подписанными Ed25519 пакетами .atcp (AxiomaNoTaxLiterals) и запрет text-to-SQL в пользу SemanticQuery.

Три архитектурных конфликта экосистемы разрешаются следующими инженерными контрактами:

- **Конфликт C-06 (Stateless MCP и канонизация JSON):** пакет axioma_mcp через [UPSTREAM PR] мигрирует с сессионного mcp_dart 2.4.2 и UTF-8 сортировки ключей на протокол **Stateless HTTP MCP 2026-07-28** без initialize и Mcp-Session-Id, с обязательными зеркалирующими заголовками MCP-Protocol-Version, Mcp-Method, Mcp-Name, двухфазным подтверждением через Multi Round-Trip Requests (MRTR, SEP-2322, resultType: "input_required")4, stateless-адаптером обратной совместимости 2025-11-257 и канонизацией **RFC 8785 JCS** по 16-битным кодовым единицам UTF-16BE8.

- **Конфликт C-16 / DF-14 (Prompt Injection в первичке, банковская тайна и ст. 21 152-ФЗ vs append-only):** строится четырёхслойный контур Information-Flow Control с пословной маркировкой недоверенного текста символами Unicode Private Use Area (Spotlighting Datamarking)11, потоковым обратимым токенизатором PiiScrubber [NEW/PROPOSED] перед AsyncLlmProvider и изолированным хранилищем **PII Vault** (pii_vault_subjects, pii_vault_keys, pii_tokens [NEW/PROPOSED]), где ключи AES-256-GCM разделены по законным срокам хранения (30 дней по согласию, 5 лет по пп. 8 п. 1 ст. 23 НК РФ и ст. 29 Закона № 402-ФЗ, 50/75 лет по ст. 301 Перечня Росархива)14, обеспечивая crypto-shredding без изменения байтов и хэшей fin_journal_entry.

- **Конфликт C-21 (лицензирование Air-Gapped On-Prem AI Pack):** схема RS256 JWT с 24-часовым phone-home упраздняется и заменяется офлайн-токеном **AxiomaOfflineLeaseToken (Ed25519 + RFC 8785 JCS)** с нечёткой привязкой к оборудованию по пороговой схеме Шамира (K=3, N=5) над простым полем GF(2^256 + 297)10, защитой от отката системных часов и этической деградацией Valid → Grace (7d) → Deterministic L2 при 100% доступности учёта и первичных данных клиента.

В части точности ИИ и юнит-экономики архитектура учитывает отсутствие независимых аудитов у маркетинговых заявлений зарубежных AP-систем (самоотчёты вендоров о 97–99% точности кодирования счетов17) и рецензируемые замеры юридических галлюцинаций Stanford RegLab (58–88% у базовых LLM и 17–33% у специализированных коммерческих правовых RAG-систем18). Вынос парсинга XML УПД 5.03, арифметики ставок .atcp и 34 проверок закрытия месяца в детерминированное ядро исключает вычисления в уме LLM и удерживает расчётный средневзвешенный портфельный COGS (LLM + OCR + STT + Embeddings) на уровне **186,71 ₽/орг/мес** (48,69 ₽/орг/мес на медианной нагрузке МСБ) в пределах целевого бюджета 250 ₽/орг/мес10.

## 1. SOTA-бенчмарк AI-First бухгалтерских платформ и уроки для AiFina 2.0

Сравнительный инженерный разбор ведущих мировых и российских решений выявляет проверенные продуктовые паттерны и архитектурные уязвимости, определяющие проектные решения AiFina 2.0.

| **Платформа / Контур** | **Архитектура пайплайна и памяти** | **Калибровка confidence и UX подтверждений** | **Защита от галлюцинаций и рисков проводок** | **Инженерный вывод для AiFina 2.0** |
| --- | --- | --- | --- | --- |
| **Pennylane AI** (Франция) & **Vic.ai** (США) | Pennylane объединяет операционный банк/счета МСБ и ревизионную схему бухгалтера (general_ledger_revision, trial_balance_revision с доступом только для роли бухгалтера) поверх единой Главной книги21. Vic.ai обучает модели на правках компании поверх вендорных паттернов17. | Vic.ai выводит до 3 прогнозов на поле с шагом 0.01 и цветовой шкалой (Green > 0.80, Yellow 0.40–0.80, Red < 0.40), сдвигая превью скана к координате поля по стрелкам клавиатуры24. Pennylane строит воронку Autopilot (eligible → enabled → expanded) для 1-click VAT25. | Внешний технический разбор Pennylane показывает, что чтение сырой ГК через LLM без фиксированного модельного слоя маппинга счетов и разделения actuals vs plan нарушает сопоставимость MoM26. Цифры 97–99% точности Vic.ai — самоотчёт вендора из FAQ17. | Исключить глобальный межтенантный граф проводок (банковская тайна РФ); изолировать память правок в RLS-таблице org_categorization_memory; поднять порог Tier 3 до калиброванного >= 0.96 плюс статистический фильтр выбросов сумм Z_MAD <= 3.010. |
| **Numeric**, **FloQast**, **Basis** & **Digits** | Numeric синхронизирует транзакции ГК в реальном времени, ведёт Transaction Monitors по уже сверенным счетам и генерирует Flux Analysis отклонений со связкой с рабочими таблицами27. Basis (getbasis.ai) маршрутизирует задачи через супервизор на reasoning-модели (o3 / GPT-5) к быстрым суб-агентам (GPT-4.1)30. Digits развивает Autonomous General Ledger и Write MCP31. | В отраслевом обзоре Basis указано, что налоговый конвейер запрашивает ревью человека при падении уверенности ниже порога (например, < 85%) и пишет неизменяемый лог по стандарту IRS Pub 583 (хэш документа, норма, скор, решение ревьюера)33. Digits закрывает запись через Locked Periods и встроенный human review32. | Практический аудит систем закрытия месяца фиксирует 5 типовых провалов: запись в ГК до аппрува, хрупкие макросы при смене структуры входа, бесхозные расхождения, слияние ролей составителя и контролёра, сбор первички после проводки35. Независимых продуктовых замеров точности Basis в открытом доступе нет34. | Выполнять все 34 проверки закрытия строго детерминированными SemanticQuery (0 вызовов LLM); использовать LLM только для сводки первопричин и текста flux-объяснений вокруг верифицированных слотов; проводить исправления единым пакетом через ConfirmationPackage. |
| **Ramp Intelligence** & **Brex AI** | Выделенный AP-инбокс, OCR шапки и строк счёта, 2-way/3-way сопоставление с заказом и приёмкой (блокировка оплаты при расхождении 100 ед. в инвойсе против 95 принятых), авто-кодирование счетов ГК по истории и правилам36. | Жёсткое разделение ролей утверждения счёта и исполнения платежа (segregation of duties), автоматический отказ по политикам расходов до списания средств37. | Детерминированные движки политик расходов поверх извлечённых атрибутов транзакции вместо свободной интерпретации текста чат-ботом40. | Проверять цена × кол-во + НДС == итого и остаток по договору в int64 до записи черновика; аппаратно блокировать платёжные тулы для ИИ через ai_forbidden = true (INV-ASSIST-3). |
| **Контур РФ** (1С:РПД, Точка / Т-Банк, Диадок, КонсультантПлюс / Гарант ИСКРА) | 1С:РПД разбирает многостраничные потоковые сканы, определяет «синюю» печать (оригинал/копия), сверяет QR чека (fn, i, fp) с ФНС, собирает комплекты (счёт + накладная + СФ) и запоминает соответствие номенклатуры поставщика номенклатуре покупателя42. Диадок создаёт черновики платёжек прямо из входящего УПД45. | 1С:РПД проверяет числа по формулам, подсвечивает ошибки красным и предлагает выбор при похожих наименованиях номенклатуры42. Гарант развивает ассистента «Искра» 2.0 (до 50 000 знаков контекста) и API Гарант Коннект; КонсультантПлюс в июле 2026 г. ввёл экспериментальную «Проверку ссылок» на актуальность актов46. | Базовые LLM галлюцинируют в 58–88% правовых вопросов, специализированный юридический RAG — в 17–33% (Stanford RegLab)18. На плохих сканах со штампами TableFormer строит ровную таблицу из неверно распознанных цифр48. | Применять HSV-подавление синего оттиска печати до OCR плюс арифметический гейт строк; для НК РФ соединить битемпоральный индекс KnowKit (посимвольная сверка цитат с R0) с криптографическими пакетами ставок .atcp. |

Рецензируемое исследование Stanford RegLab / HAI (Dahl, Magesh, Suzgun, & Ho, 2024) показало, что при ответах на проверяемые вопросы по судебным делам модели общего назначения выдают галлюцинации в **58% случаев у GPT-4 и до 88% у Llama 2** (и не менее 75% на сути правового вывода)18. Последующее пререгистрированное исследование коммерческих юридических систем с RAG (Dahl et al., 2025, *Journal of Empirical Legal Studies*) выявило **17% галлюцинаций у Lexis+ AI и 33% у Westlaw AI-Assisted Research** (включая misgrounding — цитирование реального, но утратившего силу или не подтверждающего тезис акта), причём вендоры не опубликовали независимых повторных замеров для версий 2025–2026 годов19. Ситуацию усугубляет зафиксированный исследователями MIT (январь 2025) парадокс калибровки: при генерации ложного утверждения LLM на 34% чаще используют лексику высокой уверенности20.

Применительно к НК РФ, ФСБУ и письмам Минфина/ФНС инженерный анализ выделяет пять корневых причин этих ошибок46. Во-первых, у нормативного текста в отличие от программного кода нет компилятора-арбитра, способного отвергнуть правдоподобный пересказ несуществующего пункта46. Во-вторых, замороженные веса LLM содержат огромный пласт текстов со ставкой НДС 20% (20/120) и лимитом освобождения УСН 60 млн ₽, тогда как с 01.01.2026 Федеральный закон от 28.11.2025 № 425-ФЗ ввёл ставку НДС 22% (22/122) и снизил порог УСН до 20 млн ₽, а Федеральный закон от 04.07.2026 № 228-ФЗ зафиксировал этот порог 20 млн ₽ на 2026–2029 годы вместо ежегодного снижения1. В-третьих, нормы НК РФ пронизаны перекрёстными бланкетными отсылками между статьями и приказами ФНС, которые теряются при обычном векторном поиске top-k46. В-четвёртых, разговорные формулировки предпринимателей не совпадают с номинализованной лексикой кодекса, а стандартные русские стеммеры Snowball с жёстким AND (plainto_tsquery) дают нулевую выдачу на паре глагол/отглагольное существительное46. В-пятых, интернет-корпуса смешивают дословный текст закона с вольными комментариями и устаревшими оговорками46. В AiFina 2.0 все пять причин нейтрализуются архитектурно: расчёт сумм и выбор ставок делегированы исключительно axioma_tax + .atcp, а правовой RAG обязан проходить битемпоральный фильтр редакции и проверку дословного вхождения цитаты в первичный текст R0.

## 2. Выравнивание axioma_mcp со Stateless MCP 2026-07-28 и Progressive Disclosure

### 2.1. Разрешение конфликта C-06: RFC 8785 JCS и Dual-Era Stateless HTTP транспорт

В существующем пакете axioma_mcp ([EXISTING SDK]) канонизатор CanonicalJson.canonicalize сортировал ключи JSON по UTF-8 кодовым точкам, тогда как knowkit/mcp-bridge, Tariffler и FlexCRM используют стандарт **RFC 8785 (JSON Canonicalization Scheme, JCS)**8. Согласно RFC 8785 §3.2.3, имена полей JSON-объекта в неэкранированной форме сортируются лексикографически как массивы беззнаковых **16-битных кодовых единиц UTF-16**8. Для символов вне базовой многоязычной плоскости (>= U+10000, кодируемых суррогатными парами 0xD800..0xDFFF) и символов верхнего BMP (U+E000..U+FFFF) порядок UTF-8 и UTF-16BE расходится: на контрольном наборе ["\uE000", "\U0001F600", "amountMinor", "currencyCode"] сортировка по кодовым точкам UTF-8 даёт ["amountMinor", "currencyCode", "\ue000", "😀"], а RFC 8785 (UTF-16BE) — ["amountMinor", "currencyCode", "😀", "\ue000"], так как старший суррогат 0xD83D < 0xE0009. Поскольку строки в Dart представлены массивами 16-битных UTF-16 единиц (String.codeUnits), вызов a.compareTo(b) воспроизводит эталонный порядок RFC 8785 при условии жёсткого отклонения одиночных суррогатов (lone surrogates, RFC 8785 §3.2.2.2) и запрета NaN/Infinity/-0.052.

Поверх HostMcpRegistry ([EXISTING SDK]) через [UPSTREAM PR] вводится транспортный слой StatelessMcpTransport в двух изоморфных адаптерах: StatelessMcpHttpServer (для Cloud SaaS и Local Server) и EmbeddedLoopbackMcpTransport (прямой вызов в памяти процесса для Standalone Desktop без открытия сетевого порта). Единая конечная точка /mcp реализует спецификацию **MCP 2026-07-28** (SEP-2575, SEP-2567, SEP-2322) с обратным stateless-shim для клиентов 2025-11-254:

| **Аспект протокола** | **Поведение в режиме MCP 2026-07-28 (основной)** | **Поведение в режиме 2025-11-25 Stateless Shim** | **Коды ошибок и защита** |
| --- | --- | --- | --- |
| **Управление сессией** | Рукопожатие initialize / notifications/initialized и заголовок Mcp-Session-Id отсутствуют; каждый POST /mcp полностью самодостаточен4. | Принимает initialize и возвращает InitializeResult **без** выдачи Mcp-Session-Id; игнорирует входящие Mcp-Session-Id и Last-Event-ID5. | HTTP GET и DELETE на /mcp отклоняются со статусом 405 Method Not Allowed5. |
| **Метаданные запроса _meta** | Обязательны params._meta["io.modelcontextprotocol/protocolVersion"] и clientCapabilities; рекомендуются clientInfo, traceparent4. | Клиент без _meta идентифицируется по заголовкам x-mcp-client-name и x-mcp-client-version7. | Отсутствие обязательного поля _meta → HTTP 400 и JSON-RPC -32602 (Invalid Params)5. |
| **Зеркалирующие HTTP-заголовки** | Обязательны MCP-Protocol-Version, Mcp-Method (равен method) и Mcp-Name (равен params.name или params.uri для tools/call, resources/read, prompts/get)5. | Проверяется MCP-Protocol-Version: 2025-11-25 при наличии; Mcp-Method / Mcp-Name опциональны7. | Несовпадение любого заголовка с телом JSON-RPC → HTTP 400 и код **-32020 (HeaderMismatch)**5; неизвестная версия → **-32022 (UnsupportedProtocolVersion)**5. |
| **Дискавери и кэш** | Обязательный RPC server/discover возвращает supportedVersions, capabilities, ttlMs: 300000, cacheScope: "private" и _meta["io.modelcontextprotocol/serverInfo"]5. | Поддерживается как probe-метод определения поколения сервера (включая STDIO/loopback)5. | Выдача tools/list сортируется строго по UTF-16BE имени тула для удержания prompt-cache LLM55. |
| **Двухфазный HITL (resultType)** | Каждый ответ содержит обязательное поле resultType ("complete" или "input_required"); Tier 2 возвращает InputRequiredResult с inputRequests и AEAD requestState5. | Stateless-клиенты 2025-11-25 не поддерживают MRTR56; доступны readOnly, Tier 1 (черновик) и Tier 3 (при активной StandingAuthorization). | Вызов Tier 2 клиентом 2025-11-25 детерминированно возвращает -32001 (ConfirmationRequiredOnModernMcp). |

Для соблюдения boundary-free изоляции тенантов (INV-MCP-BOUNDARY-1) метод HostMcpRegistry.register() ([UPSTREAM PR]) при регистрации любого HostTool рекурсивно обходит дерево inputSchema и выбрасывает SchemaBoundaryViolationError, если встречается любое имя свойства из запрещённого набора {"orgId", "org_id", "tenantId", "tenant_id", "actorId", "actor_id", "activeRoleId", "subjectId", "rlsContext"}. Контекст выполнения формируется исключительно из подписанного хостом заголовка X-Axioma-Context (Ed25519 подпись над JCS-конвертом {tenantId, orgId, actorId, activeRoleIds, aiTierCeiling, correlationId, issuedAt, expiresAt}), из которого транспорт материализует ToolActor(Subject, AuthzContext(channel: 'mcp', actorKind: 'ai')) и выставляет SET LOCAL app.current_org_id в транзакции PostgreSQL 19.

### 2.2. Двухфазный HITL через MRTR (input_required) + ConfirmationPackage v2 и защита от TOCTOU

В протоколе 2026-07-28 сервер никогда не инициирует обратные вызовы по открытому стриму; запрос подтверждения человека оформляется через **Multi Round-Trip Requests (SEP-2322)**5 поверх ConfirmationPackage v2 и оконного резерва ControLLM.

Фрагмент кода

sequenceDiagram
    autonumber
    participant UI as "AXF Client (Главбух / СЕО)"
    participant Orch as "AssistantOrchestrator"
    participant CLLM as "ControLLM (Wire v2)"
    participant MCP as "StatelessMcpHttpServer (2026-07-28)"
    participant Reg as "HostMcpRegistry + PDP"
    participant Bus as "CommandBus + PG19 RLS"

    UI->>Orch: "Зачти аванс по договору №14 с ООО Ромашка"
    Orch->>CLLM: "budget_preview + reserve_v2 (plan_id, window=2)"
    CLLM-->>Orch: "RESERVED (reservation_id, billableCreditsMinor)"
    Orch->>MCP: "POST /mcp [Mcp-Method: tools/call, Mcp-Name: aifina.ar.offset_advance]"
    Note over MCP: "Проверка заголовков (-32020) и Ed25519 X-Axioma-Context"
    MCP->>Reg: "dispatch(HostCallEnvelope, arguments)"
    Reg->>Reg: "PDP.can() [2 мкс] + JCS argsHash + inspectChanges()"
    Reg->>Bus: "Read Snapshot: ToolTarget(ctr_14, rev=14), fxHash"
    Bus-->>Reg: "Preview Diffs (Дт 62.02 Кт 62.01: 122 000,00 ₽) + factsHash"
    Reg-->>MCP: "ConfirmationPackage v2 + AES-256-GCM requestState"
    MCP-->>Orch: "HTTP 200 {resultType: 'input_required', inputRequests, requestState}"
    Orch->>CLLM: "capture_v2(round_1) + release_v2(unused_window)"
    Orch-->>UI: "Рендер карточки ConfirmationPackage (Diffs + ОСВ превью)"
    UI->>Orch: "Клик 'Подтвердить' (подпись userApprovalToken)"
    Orch->>MCP: "POST /mcp [new id, same args, inputResponses, echoed requestState]"
    MCP->>Reg: "AEAD decrypt requestState + verify AAD(orgId, actorId, argsHash)"
    Reg->>Bus: "executeCommand(cmd_id, expectedRev=14, expectedFactsHash, policyHash)"
    alt "Ревизия совпала (currentRev == 14) и период открыт"
        Bus-->>Reg: "cmd_receipt (newRev=15, journalEntryId)"
        Reg-->>MCP: "ToolResult + ai_action_trace"
        MCP-->>Orch: "HTTP 200 {resultType: 'complete', content: cmd_receipt}"
        Orch-->>UI: "Проводка проведена (чип drill-down #je_901)"
    else "TOCTOU конфликт (currentRev != 14 или курс/период изменён)"
        Bus-->>Reg: "OptimisticConcurrencyException (actualRev=15)"
        Reg-->>MCP: "Error -32009 RevisionMismatch"
        MCP-->>Orch: "HTTP 409 {error: {code: -32009, data: {expectedRev: 14, actualRev: 15}}}"
        Orch-->>UI: "Баннер 409: Документ изменён другим пользователем, обновить превью"
    end

Поскольку requestState проходит через клиента и трактуется спецификацией MCP 2026-07-28 как потенциально контролируемый атакующим вход54, его целостность и конфиденциальность защищаются схемой AEAD AES-256-GCM:

- **Раунд 1 (генерация превью и InputRequiredResult):** HostMcpRegistry проверяет право PDP.can(), вычисляет argsHash = sha256(jcs(arguments)) (например, для зачёта 122 000,00 ₽ по договору ctr_01JPK9X7M2R8V4B6N1Q3Z5W7Y9 каноническая строка JCS даёт argsHash = 9fd50b38bb2fe3eb0b046e81bad2391ed1ea13929994946ee9f8b4dadfbfdfa010), считывает ToolTarget(resourceType, resourceId, expectedRevision), запускает dry-run inspectChanges() для расчёта проводок diffs и дайджеста опорных остатков factsHash, фиксирует policyHash и fxSnapshotHash, после чего шифрует пакет в `requestState = "v2." + base64url(nonce12 |

| AES256GCM(K_mrtr, jcs(statePayload), AAD)), где AAD = sha256(jcs({orgId, actorId, toolName, argsHash})). Клиенту возвращается HTTP 200сresultType: "input_required"[cite: 6]. 2. **Раунд 2 (stateless-ретрай после подтверждения):** клиент генерирует **новый JSON-RPCid** [cite: 6, 57] и отправляет исходный method: "tools/call"с теми жеnameиarguments, добавляя в paramsобъектinputResponsesи неизменённыйrequestState[cite: 6]. Любая реплика сервера заново формируетAADиз заголовкаX-Axioma-Contextи присланныхarguments: любая модификация аргументов, попытка реплея другим actorId/orgIdили истечениеexpiresAt (TTL = 15 мин) отвергается до обращения к БД. 3. **Атомарная проверка TOCTOU в CommandBus:** команда записи передаёт в транзакцию БД кортеж (expectedRevision, factsHash, policyHash, fxSnapshotHash). Если целевой договор/документ был изменён (actualRevision != expectedRevision), курс валюты переоценился или период был закрыт через PeriodCloseService, транзакция откатывается и клиенту возвращается HTTP 409 Conflictс JSON-RPC ошибкой-32009 (RevisionMismatch`).

### 2.3. JSON Schema конверта Stateless MCP + ConfirmationPackage v2 и Dart-реализация RFC 8785 JCS

Ниже зафиксированы нормативные JSON Schema конверта двухфазного вызова tools/call (MRTR SEP-2322)5, структуры ConfirmationPackageV2 и pure-Dart канонизатора Rfc8785Jcs ([UPSTREAM PR] в axioma_mcp).

JSON

{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "$id": "https://schemas.axioma.ru/mcp/2026-07-28/stateless-mrtr-envelope.schema.json",
  "title": "AxiomaStatelessMcpMrtrEnvelope",
  "type": "object",
  "$defs": {
    "ConfirmationPackageV2": {
      "type": "object",
      "additionalProperties": false,
      "required": [
        "schemaVersion", "confirmationId", "toolName", "tier",
        "argsHash", "factsHash", "policyHash", "fxSnapshotHash",
        "target", "issuedAt", "expiresAt", "summary", "diffs"
      ],
      "properties": {
        "schemaVersion": { "const": "2.0" },
        "confirmationId": { "type": "string", "pattern": "^cnf_[0-9A-HJKMNP-TV-Z]{26}$" },
        "toolName": { "type": "string", "pattern": "^aifina\\.[a-z0-9_]+\\.[a-z0-9_]+$" },
        "tier": { "enum": ["tier2_pre_confirm", "tier3_downgraded"] },
        "argsHash": { "type": "string", "pattern": "^[0-9a-f]{64}$" },
        "factsHash": { "type": "string", "pattern": "^[0-9a-f]{64}$" },
        "policyHash": { "type": "string", "pattern": "^[0-9a-f]{64}$" },
        "fxSnapshotHash": { "type": "string", "pattern": "^[0-9a-f]{64}$" },
        "target": {
          "type": "object",
          "additionalProperties": false,
          "required": ["resourceType", "resourceId", "expectedRevision"],
          "properties": {
            "resourceType": { "type": "string" },
            "resourceId": { "type": "string" },
            "expectedRevision": { "type": "integer", "minimum": 0 }
          }
        },
        "issuedAt": { "type": "string", "format": "date-time" },
        "expiresAt": { "type": "string", "format": "date-time" },
        "summary": { "type": "string", "maxLength": 512 },
        "diffs": {
          "type": "array",
          "minItems": 1,
          "items": {
            "type": "object",
            "additionalProperties": false,
            "required": ["contour", "accountDebit", "accountCredit", "amountMinor", "currencyCode", "description"],
            "properties": {
              "contour": { "enum": ["OPERATIONAL", "MANAGEMENT", "RSBU_94N", "TAX_NU"] },
              "accountDebit": { "type": "string" },
              "accountCredit": { "type": "string" },
              "amountMinor": { "type": "integer" },
              "currencyCode": { "type": "string", "pattern": "^[A-Z]{3}$" },
              "description": { "type": "string" }
            }
          }
        }
      }
    },
    "InputRequiredResult": {
      "type": "object",
      "additionalProperties": false,
      "required": ["resultType", "inputRequests", "requestState", "_meta"],
      "properties": {
        "resultType": { "const": "input_required" },
        "inputRequests": {
          "type": "object",
          "additionalProperties": false,
          "required": ["axioma:confirm_package"],
          "properties": {
            "axioma:confirm_package": {
              "type": "object",
              "additionalProperties": false,
              "required": ["method", "params"],
              "properties": {
                "method": { "const": "elicitation/create" },
                "params": {
                  "type": "object",
                  "additionalProperties": false,
                  "required": ["message", "mode", "confirmationPackage", "requestedSchema"],
                  "properties": {
                    "message": { "type": "string" },
                    "mode": { "const": "form" },
                    "confirmationPackage": { "$ref": "#/$defs/ConfirmationPackageV2" },
                    "requestedSchema": {
                      "type": "object",
                      "additionalProperties": false,
                      "required": ["type", "properties", "required"],
                      "properties": {
                        "type": { "const": "object" },
                        "required": { "const": ["approved", "confirmationId", "argsHash"] },
                        "properties": {
                          "approved": { "type": "boolean" },
                          "confirmationId": { "type": "string" },
                          "argsHash": { "type": "string" }
                        }
                      }
                    }
                  }
                }
              }
            }
          }
        },
        "requestState": { "type": "string", "pattern": "^v2\\.[A-Za-z0-9_-]+$" },
        "_meta": {
          "type": "object",
          "required": ["io.modelcontextprotocol/serverInfo"],
          "properties": {
            "io.modelcontextprotocol/serverInfo": {
              "type": "object",
              "required": ["name", "version"],
              "properties": {
                "name": { "const": "aifina-mcp-host" },
                "version": { "type": "string" }
              }
            }
          }
        }
      }
    },
    "ToolsCallRetryRequest": {
      "type": "object",
      "additionalProperties": false,
      "required": ["jsonrpc", "id", "method", "params"],
      "properties": {
        "jsonrpc": { "const": "2.0" },
        "id": { "oneOf": [{ "type": "string" }, { "type": "integer" }] },
        "method": { "const": "tools/call" },
        "params": {
          "type": "object",
          "additionalProperties": false,
          "required": ["name", "arguments", "inputResponses", "requestState", "_meta"],
          "properties": {
            "name": { "type": "string" },
            "arguments": { "type": "object" },
            "inputResponses": {
              "type": "object",
              "additionalProperties": false,
              "required": ["axioma:confirm_package"],
              "properties": {
                "axioma:confirm_package": {
                  "type": "object",
                  "additionalProperties": false,
                  "required": ["action", "content"],
                  "properties": {
                    "action": { "enum": ["accept", "decline", "cancel"] },
                    "content": {
                      "type": "object",
                      "required": ["approved", "confirmationId", "argsHash"],
                      "properties": {
                        "approved": { "type": "boolean" },
                        "confirmationId": { "type": "string" },
                        "argsHash": { "type": "string" }
                      }
                    }
                  }
                }
              }
            },
            "requestState": { "type": "string", "pattern": "^v2\\.[A-Za-z0-9_-]+$" },
            "_meta": {
              "type": "object",
              "required": [
                "io.modelcontextprotocol/protocolVersion",
                "io.modelcontextprotocol/clientCapabilities"
              ],
              "properties": {
                "io.modelcontextprotocol/protocolVersion": { "const": "2026-07-28" },
                "io.modelcontextprotocol/clientCapabilities": { "type": "object" },
                "io.modelcontextprotocol/clientInfo": { "type": "object" },
                "traceparent": { "type": "string" }
              }
            }
          }
        }
      }
    }
  }
}

Dart

// [UPSTREAM PR] packages/erp-sdk/packages/axioma_mcp/lib/src/canonical/rfc8785_jcs.dart
import 'dart:convert';
import 'dart:typed_data';
import 'package:crypto/crypto.dart';

final class JcsSerializationException implements Exception {
  final String message;
  const JcsSerializationException(this.message);
  @override
  String toString() => 'JcsSerializationException: $message';
}

/// Строгая реализация RFC 8785 (JSON Canonicalization Scheme) с UTF-16BE сортировкой ключей.
abstract final class Rfc8785Jcs {
  static const int _maxSafeJsonInt = 9007199254740991; // 2^53 - 1 (I-JSON)

  static Uint8List canonicalizeToBytes(Object? value) =>
      Uint8List.fromList(utf8.encode(canonicalize(value)));

  static String sha256Hex(Object? value) =>
      sha256.convert(canonicalizeToBytes(value)).toString();

  static String canonicalize(Object? value) {
    final buffer = StringBuffer();
    _writeCanonical(value, buffer);
    return buffer.toString();
  }

  static void _writeCanonical(Object? value, StringBuffer out) {
    if (value == null) {
      out.write('null');
      return;
    }
    if (value is bool) {
      out.write(value ? 'true' : 'false');
      return;
    }
    if (value is int) {
      if (value < -_maxSafeJsonInt || value > _maxSafeJsonInt) {
        throw JcsSerializationException(
          'Integer $value exceeds I-JSON +-(2^53 - 1); serialize large int64 as string.',
        );
      }
      out.write(value.toString());
      return;
    }
    if (value is double) {
      throw const JcsSerializationException(
        'Floating-point numbers are forbidden in Axioma domain payloads; use Money/nano int.',
      );
    }
    if (value is String) {
      _validateNoLoneSurrogates(value);
      out.write(_escapeJcsString(value));
      return;
    }
    if (value is List<Object?>) {
      out.write('[');
      for (var i = 0; i < value.length; i++) {
        if (i > 0) out.write(',');
        _writeCanonical(value[i], out);
      }
      out.write(']');
      return;
    }
    if (value is Map<String, Object?>) {
      final keys = value.keys.toList();
      for (final k in keys) {
        _validateNoLoneSurrogates(k);
      }
      // Dart String.compareTo сравнивает массивы 16-битных UTF-16 codeUnits (RFC 8785 §3.2.3).
      keys.sort((a, b) => a.compareTo(b));
      out.write('{');
      for (var i = 0; i < keys.length; i++) {
        if (i > 0) out.write(',');
        final k = keys[i];
        out.write(_escapeJcsString(k));
        out.write(':');
        _writeCanonical(value[k], out);
      }
      out.write('}');
      return;
    }
    throw JcsSerializationException('Unsupported JCS type: ${value.runtimeType}');
  }

  static void _validateNoLoneSurrogates(String s) {
    final units = s.codeUnits;
    for (var i = 0; i < units.length; i++) {
      final u = units[i];
      if (u >= 0xD800 && u <= 0xDBFF) {
        if (i + 1 >= units.length || units[i + 1] < 0xDC00 || units[i + 1] > 0xDFFF) {
          throw const JcsSerializationException('Lone high surrogate rejected per RFC 8785 §3.2.2.2');
        }
        i++;
      } else if (u >= 0xDC00 && u <= 0xDFFF) {
        throw const JcsSerializationException('Lone low surrogate rejected per RFC 8785 §3.2.2.2');
      }
    }
  }

  static String _escapeJcsString(String s) {
    final sb = StringBuffer('"');
    for (final u in s.codeUnits) {
      switch (u) {
        case 0x08: sb.write(r'\b');
        case 0x09: sb.write(r'\t');
        case 0x0A: sb.write(r'\n');
        case 0x0C: sb.write(r'\f');
        case 0x0D: sb.write(r'\r');
        case 0x22: sb.write(r'\"');
        case 0x5C: sb.write(r'\\');
        default:
          if (u < 0x20) {
            sb.write('\\u${u.toRadixString(16).padLeft(4, '0')}');
          } else {
            sb.writeCharCode(u);
          }
      }
    }
    sb.write('"');
    return sb.toString();
  }
}

### 2.4. Прогрессивное раскрытие каталога из 128 инструментов и сохранение pinnedMcpTools()

Каталог AiFina 2.0 включает **128 доменных инструментов** в 8 функциональных пакетах (gl: 18, bank: 16, edo: 16, tax: 20, fa: 14, inv: 16, payroll: 14, skd_close: 14). На открытых многошаговых бенчмарках с широким набором схем компактные модели Qwen3.5-4B и Qwen3.5-9B демонстрируют 79.9 и 79.1 на TAU2-Bench и 66.1 на BFCL-V4 (по данным таблиц Qwen во вторичных обзорах58), а на машинах с 16 ГБ RAM полный каталог в ~42 тыс. токенов вытесняет рабочее окно контекста59. Для достижения целевого порога валидности вызова >= 97% на 128 тулах модуль ProgressiveDisclosureRouter ([UPSTREAM PR] в axioma_assistant, реализующий AgenTools.DisclosurePolicy) комбинирует двухуровневое сужение каталога с грамматическим декодированием (GBNF / xgrammar по закрытой JSON Schema additionalProperties: false):

- **Уровень 0 — Пересечение с правами PDP (AuthZ Ceiling):** битовая маска PDP.effectiveAbilities(actor, AuthzContext(channel: 'mcp', actorKind: 'ai')) за 2 мкс отбрасывает все тулы, недоступные человеку-инициатору, и безусловно исключает все операции с aiForbidden == true (payment.execute, bank.transfer.*, payment.settle).

- **Уровень 1 — Domain Router:** по активному маршруту экрана AXF (например, /edo/inbox фиксирует домен edo), словарю бухгалтерских лемм и косинусной близости запроса к 8 предвычисленным центроидам доменов (Qwen3-Embedding-0.6B) выбираются 1..3 домена за < 1.5 мс.

- **Уровень 2 — Capability Slice (8–15 схем на ход):** внутри выбранных доменов отбираются наиболее близкие тулы плюс **4 постоянных якорных тула** (aifina.skd.describe, aifina.skd.run, aifina.tax.explain_tax, aifina.sys.expand_tool_domain), формируя детерминированно отсортированный по UTF-16BE срез из **8–15 схем** (1 600 – 2 400 токенов)55. Если на промежуточном шаге агенту требуется соседний домен (например, проверить карточку ОС при разборе счёта), вызов aifina.sys.expand_tool_domain(domain: "fa") расширяет срез на следующем раунде AssistantOrchestrator. Целевой порог точности маршрутизации и валидности аргументов >= 97% верифицируется на эталонном тест-наборе AiFina в CI (CI-INV-MCP-01).

Для сохранения криптографического пиннинга **pinnedMcpTools()** при динамическом раскрытии и федерации с FlexCRM хэшируется не конкатенация случайного подмножества, а каждый инструмент индивидуально: toolPin = sha256(jcs({name, inputSchema, outputSchema, tier, permission})), а полный реестр скрепляется корнем Меркла catalogMerkleRoot. В ответе tools/list каждый дескриптор сопровождается полем _meta["com.axioma/schemaPin"], которое AssistantOrchestrator и FlexCRM CanonicalToolRegistry сверяют за O(1) со своим подписанным манифестом пинов. При этом во внешний контур FlexCRM экспортируется строго изолированный фасад из 6 федеративных инструментов aifina.federation.*, физически исключающий прямые мутации aifina.gl.* или aifina.bank.* из CRM-бота.

## 3. Защита от Prompt Injection в первичке, PII Scrubber и PII Vault (152-ФЗ)

### 3.1. Четырёхслойный барьер против Indirect Prompt Injection (XPIA)

Исследования Microsoft MSRC и Hines et al. показывают, что техники Spotlighting снижают успешность статических косвенных промпт-инъекций с > 50% до < 2–3%11, но против адаптивных градиентных и поисковых атак любая чисто промптовая защита уязвима с вероятностью пробоя > 95%12. Поэтому защита AiFina 2.0 строится по принципу детерминированного контроля информационных потоков (**FIDES-style Information-Flow Control**11), состоящего из четырёх последовательных слоёв:

- **Слой 1 — Санитизация PDF/XML/выписок (UntrustedDocumentSanitizer [NEW/PROPOSED]):** до передачи документа из KnowKit / AgentHub из PDF-дерева удаляются текстовые спаны с TextRenderMode == 3 (невидимый текст), opacity < 0.05, кеглем < 1.5 pt или контрастом к фону ΔE00 < 3.0 (белый шрифт на белом фоне в акте). Из всех текстовых полей первички и назначений платежа вычищаются zero-width символы (U+200B..U+200F), BiDi-маркеры (U+202A..U+202E, U+2066..U+2069), теговые символы (U+E0001..U+E007F) и весь диапазон Unicode Private Use Area (U+E000..U+F8FF)12.

- **Слой 2 — PUA-Datamarking и Nonce-делимитеры (SpotlightingEncoder [UPSTREAM PR] в axioma_assistant):** буквенно-цифровые маркеры склеиваются с соседними словами в токенизаторах компактных моделей12, поэтому оркестратор на каждый вызов генерирует случайный одиночный символ m из вычищенного на Слое 1 диапазона U+E100..U+E8FF12 и 128-битный nonce. В канале AssistantData(source, content) все пробельные группы заменяются на m, а блок оборачивается в <untrusted_data nonce="{nonce}" marker="{hex(m)}">...</untrusted_data> с системной инструкцией трактовать помеченные токены исключительно как пассивные данные12.

- **Слой 3 — Заморозка FrozenPlanBounds ДО чтения AssistantData (INV-ASSIST-5, AssistantPlan [UPSTREAM PR]):** аутентифицированный хост до загрузки неструктурированного текста вычисляет и замораживает два множества: writeTools (для разбора первички — только {"aifina.ap.stage_bill_draft", "aifina.bank.stage_categorization"}) и allowedPartyIds (множество PartyId, полученное детерминированным парсером из верифицированных ИНН/р/с плательщика и получателя в выписке, XML-атрибута @ИННЮЛ/@ИННИП УПД или QR-чека).

- **Слой 4 — Необратимая метка isTainted в HostMcpRegistry:** как только в сессию оркестратора поступил хотя бы один блок AssistantData, монотонный флаг session.isTainted переходит в true до конца жизни плана. Все инструменты модификации реквизитов и банковских счетов контрагентов (aifina.party.upsert_bank_account, aifina.party.update_requisites) имеют декларативный флаг allowWhenTaintedByUntrustedData = false, а платёжные операции — ai_forbidden = true (INV-ASSIST-3). Любая попытка модели вызвать инструмент вне FrozenPlanBounds.writeTools или передать partyId, не входящий в allowedPartyIds, синхронно блокируется в pure-Dart коде HostMcpRegistry.

### 3.2. Потоковый PiiScrubber / Токенизатор и защита is_sensitive (152-ФЗ и банковская тайна)

При работе по маршруту AssistantRoute.cloud (GigaChat, YandexGPT или внешние провайдеры за Proxyma) действует контур предотвращения утечки ПДн и зарплатной тайны:

- **Агрегационный барьер is_sensitive в SemanticQuery (INV-SENSITIVE-1):** все регистры начислений, удержаний, окладов и лицевых карточек счёта 70 размечены метаданным is_sensitive = true. При вызове из контекста actorKind == 'ai' валидатор SemanticQuery.validate() отклоняет чтение индивидуальных записей и разрешает только группировки с порогом k-анонимности HAVING COUNT(DISTINCT employee_id) >= 3. Прямой доступ к персональным суммам в Tier 0/1 облачных промптах запрещён полностью; в локальном контуре AssistantRoute.local он возможен только при наличии у инициатора права payroll.read_sensitive и синхронной записи Obligation.auditRead в sys_audit_record.

- **Потоковый детерминированный PiiScrubber ([NEW/PROPOSED] в axioma_assistant):** проксирует AsyncLlmProvider, комбинируя Aho-Corasick автомат (предзагруженный локальными слепыми индексами/леммами субъектов организации) и математическую проверку контрольных разрядов со временем обработки < 0.4 мс на 4 КБ текста.

- **Точная обратная детокенизация:** потоковый парсер ответа удерживает буфер 24 байта при встрече символа < и заменяет суррогатные токены обратно на реальные значения из памяти процесса PiiSessionMap до передачи аргументов в ConfirmationPackage и вычисления argsHash.

| **Категория данных** | **Правило детекции и проверки контрольного разряда** | **Суррогатный токен в облачном промпте** | **Класс хранения в PII Vault** |
| --- | --- | --- | --- |
| **ФИО и инициалы ФЛ/ИП** | Словарь субъектов организации (склонение лемм в единый ID сессии) + морфологический шаблон Фамилия Имя Отчество / Фамилия И.О. | <PERSON_01> | HR_PAYROLL_50Y (сотрудник) / TAX_PRIMARY_5Y (ГПХ/ИП) |
| **ИНН физлица / ИП (12 цифр)** | Регулярная маска 12 цифр + двухшаговая проверка контрольных цифр ФНС (10-значный ИНН юрлица не маскируется как публичный атрибут ЕГРЮЛ62) | <INN_FL_01> | HR_PAYROLL_50Y / TAX_PRIMARY_5Y |
| **СНИЛС и Паспорт РФ** | Маска XXX-XXX-XXX YY (контрольное число mod 101) и серия/номер паспорта XXXX XXXXXX | <SNILS_01>, <PASSPORT_01> | HR_PAYROLL_50Y / TAX_PRIMARY_5Y |
| **Счета (20 цифр) и Карты (PAN)** | Префиксы 40817/40802/40820/40702/40703 (ключ ЦБ РФ по БИК при наличии) и 16 цифр PAN по алгоритму Луна | <ACCT_01>, <CARD_01> | TAX_PRIMARY_5Y |
| **Личные телефон и Email** | Нормализованный E.164 / RFC 5322 (за исключением публичных корпоративных доменов юрлиц из ЕГРЮЛ) | <PHONE_01>, <EMAIL_01> | CONSENT_30D |

### 3.3. Архитектура PII Vault и Crypto-Shredding (PostgreSQL 19 + SQLite DDL)

Правовая коллизия между требованием субъекта об уничтожении ПДн по ст. 21 Закона № 152-ФЗ и обязанностью хранить первичные учётные и налоговые документы **не менее 5 лет** (ст. 29 Закона № 402-ФЗ, пп. 8 п. 1 ст. 23 НК РФ), а лицевые счета по оплате труда — **50/75 лет** (ст. 301 Перечня) разрешается на основании п. 2 ч. 1 ст. 6 Закона № 152-ФЗ (обработка во исполнение обязанностей, возложенных федеральным законом, продолжается в рамках законного срока хранения без согласия субъекта)14.

Архитектурный инвариант **INV-PII-LEDGER-1** запрещает запись сырых ПДн в fin_journal_entry, fin_journal_line, sys_audit_record и ai_action_trace: проводки хранят только непрозрачный идентификатор pii_subject_id (UUIDv7), целочисленные суммы amount_minor (Σд = Σк) и криптографическое обязательство `pii_commitment_hash = SHA256(subject_salt |

| canonical_pii). Сами ПДн и их обратимые токены изолированы в таблицах pii_vault_subjects, pii_vault_keysиpii_tokens, где на каждого субъекта создаются отдельные ключи DEK (AES-256-GCM) по трём срокам хранения (CONSENT_30D, TAX_PRIMARY_5Y, HR_PAYROLL_50Y). По истечении соответствующего legal_hold_until(или в течение 30 дней дляCONSENT_30D) воркер выполняет UPDATE pii_vault_keys SET wrapped_dek = NULL, key_state = 'SHREDDED'и затираетblind_lookup_hashвpii_tokens— шифротексты становятся криптографически невосстановимыми (включая старые WAL-реплики), тогда как все суммы и хэш-цепочкиfin_journal_entry` остаются неизменными.

SQL

-- [NEW/PROPOSED] Контракт PII Vault для PostgreSQL 19 (Cloud SaaS / Local Server)
CREATE TABLE pii_vault_subjects (
    org_id              UUID NOT NULL,
    pii_subject_id      UUID NOT NULL,
    subject_kind        TEXT NOT NULL CHECK (subject_kind IN ('EMPLOYEE', 'CONTRACTOR_FL', 'SOLE_PROPRIETOR', 'CONTACT_PERSON')),
    subject_salt        BYTEA NOT NULL CHECK (octet_length(subject_salt) = 32),
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, pii_subject_id)
);

CREATE TABLE pii_vault_keys (
    org_id              UUID NOT NULL,
    pii_subject_id      UUID NOT NULL,
    retention_tier      TEXT NOT NULL CHECK (retention_tier IN ('CONSENT_30D', 'TAX_PRIMARY_5Y', 'HR_PAYROLL_50Y')),
    key_version         INTEGER NOT NULL DEFAULT 1,
    -- DEK (AES-256), обёрнутый через AES-256-KWP ключом KEK организации из Vaulter; NULL после crypto-shredding
    wrapped_dek         BYTEA,
    key_state           TEXT NOT NULL CHECK (key_state IN ('ACTIVE', 'SHREDDED')),
    legal_hold_until    DATE NOT NULL,
    shredded_at         TIMESTAMPTZ,
    shred_audit_ref     UUID,
    PRIMARY KEY (org_id, pii_subject_id, retention_tier),
    FOREIGN KEY (org_id, pii_subject_id) REFERENCES pii_vault_subjects (org_id, pii_subject_id)
);

CREATE TABLE pii_tokens (
    org_id              UUID NOT NULL,
    token_id            TEXT NOT NULL, -- детерминированный суррогат вида tok_per_01JPK...
    pii_subject_id      UUID NOT NULL,
    attr_code           TEXT NOT NULL CHECK (attr_code IN ('FULL_NAME', 'INN_FL', 'SNILS', 'PASSPORT_RF', 'IBAN_PERSONAL', 'PHONE', 'EMAIL')),
    retention_tier      TEXT NOT NULL,
    -- Nonce (12 байт) || AES-256-GCM Ciphertext || AuthTag (16 байт)
    ciphertext_gcm      BYTEA NOT NULL,
    -- Слепой индекс HMAC-SHA256(org_blind_key, normalized_value) для дедупликации; обнуляется при SHREDDED
    blind_lookup_hash   BYTEA,
    pii_commitment_hash BYTEA NOT NULL CHECK (octet_length(pii_commitment_hash) = 32),
    PRIMARY KEY (org_id, token_id),
    UNIQUE (org_id, pii_subject_id, attr_code),
    FOREIGN KEY (org_id, pii_subject_id, retention_tier)
        REFERENCES pii_vault_keys (org_id, pii_subject_id, retention_tier)
);

CREATE INDEX ix_pii_tokens_blind_lookup ON pii_tokens (org_id, attr_code, blind_lookup_hash)
    WHERE blind_lookup_hash IS NOT NULL;

ALTER TABLE pii_vault_subjects ENABLE ROW LEVEL SECURITY;
ALTER TABLE pii_vault_subjects FORCE ROW LEVEL SECURITY;
ALTER TABLE pii_vault_keys ENABLE ROW LEVEL SECURITY;
ALTER TABLE pii_vault_keys FORCE ROW LEVEL SECURITY;
ALTER TABLE pii_tokens ENABLE ROW LEVEL SECURITY;
ALTER TABLE pii_tokens FORCE ROW LEVEL SECURITY;

CREATE POLICY pii_subjects_rls ON pii_vault_subjects
    USING (org_id = current_setting('app.current_org_id', false)::UUID);
CREATE POLICY pii_keys_rls ON pii_vault_keys
    USING (org_id = current_setting('app.current_org_id', false)::UUID);
CREATE POLICY pii_tokens_rls ON pii_tokens
    USING (org_id = current_setting('app.current_org_id', false)::UUID);

SQL

-- [NEW/PROPOSED] Эквивалентный DDL для Standalone Desktop (SQLite WAL + SQLCipher per-org DB)
CREATE TABLE pii_vault_subjects (
    org_id              TEXT NOT NULL,
    pii_subject_id      TEXT NOT NULL,
    subject_kind        TEXT NOT NULL CHECK (subject_kind IN ('EMPLOYEE', 'CONTRACTOR_FL', 'SOLE_PROPRIETOR', 'CONTACT_PERSON')),
    subject_salt        BLOB NOT NULL CHECK (length(subject_salt) = 32),
    created_at          TEXT NOT NULL,
    PRIMARY KEY (org_id, pii_subject_id)
) STRICT;

CREATE TABLE pii_vault_keys (
    org_id              TEXT NOT NULL,
    pii_subject_id      TEXT NOT NULL,
    retention_tier      TEXT NOT NULL CHECK (retention_tier IN ('CONSENT_30D', 'TAX_PRIMARY_5Y', 'HR_PAYROLL_50Y')),
    key_version         INTEGER NOT NULL DEFAULT 1,
    wrapped_dek         BLOB,
    key_state           TEXT NOT NULL CHECK (key_state IN ('ACTIVE', 'SHREDDED')),
    legal_hold_until    TEXT NOT NULL,
    shredded_at         TEXT,
    shred_audit_ref     TEXT,
    PRIMARY KEY (org_id, pii_subject_id, retention_tier),
    FOREIGN KEY (org_id, pii_subject_id) REFERENCES pii_vault_subjects (org_id, pii_subject_id)
) STRICT;

CREATE TABLE pii_tokens (
    org_id              TEXT NOT NULL,
    token_id            TEXT NOT NULL,
    pii_subject_id      TEXT NOT NULL,
    attr_code           TEXT NOT NULL CHECK (attr_code IN ('FULL_NAME', 'INN_FL', 'SNILS', 'PASSPORT_RF', 'IBAN_PERSONAL', 'PHONE', 'EMAIL')),
    retention_tier      TEXT NOT NULL,
    ciphertext_gcm      BLOB NOT NULL,
    blind_lookup_hash   BLOB,
    pii_commitment_hash BLOB NOT NULL CHECK (length(pii_commitment_hash) = 32),
    PRIMARY KEY (org_id, token_id),
    UNIQUE (org_id, pii_subject_id, attr_code),
    FOREIGN KEY (org_id, pii_subject_id, retention_tier)
        REFERENCES pii_vault_keys (org_id, pii_subject_id, retention_tier)
) STRICT;

## 4. Агент №1: Непрерывный матчер Банка, ЭДО (УПД 5.03) и OCR (Tier 1 → Tier 3)

### 4.1. Сквозной конвейер извлечения и сопоставления первичного потока

Конвейер объединяет обработку банковских выписок, формализованных электронных документов из Диадок/СБИС и сканов/чеков, минимизируя вызовы LLM за счёт детерминированных парсеров в песочнице AgentHub (bwrap --unshare-net).

Фрагмент кода

flowchart TB
    subgraph Ingest["1. Входной шлюз и Песочница извлечения"]
        B1["Банковская выписка (1CClientBankExchange / ISO 20022 / API)"] --> P1["AgentHub (bwrap): RuPaymentPurposeExtractor"]
        E1["ЭДО Диадок / СБИС: XML УПД 5.03 и УКД 5.02"] --> P2["AgentHub (quick-xml): СвСчФакт / ТаблСчФакт / НалСт"]
        S1["Фото / PDF скан накладной, акта, чека ККТ"] --> Q1{"Найден QR чека ФНС?"}
        Q1 -->|"Да (fn, i, fp)"| Q2["Proxyma -> ОФД/ФНС ФФД 1.2 (тег 1199 НДС)"]
        Q1 -->|"Нет"| O1["KnowKit: HSV-фильтр синей печати + Docling TableFormer"]
        O1 --> O2{"Сходится цена * кол-во + НДС == итого?"}
        O2 -->|"Нет (ошибка цифр)"| O3["До-распознавание строки (GLM-OCR 0.9B) + флаг math_mismatch"]
        O2 -->|"Да"| N1["Нормализованный InboundAccountingFact (int64)"]
        P1 --> N1
        P2 --> N1
        Q2 --> N1
        O3 --> N1
    end

    subgraph Match["2. Гибридный матчинг и Иерархическая память (RLS)"]
        N1 --> M1["Детерминированный резолвер: ИНН/КПП -> party_id -> открытый contract_id"]
        M1 --> L0{"L0: Правила организации?"}
        L0 -->|"Hit"| G1["Кандидат проводки (p_cal = 1.00)"]
        L0 -->|"Miss"| L1{"L1: org_categorization_memory (RRF: FTS + halfvec 512)?"}
        L1 -->|"Hit (sim >= 0.92)"| G1
        L1 -->|"Miss / Новая номенклатура"| SCR["UntrustedSanitizer + PUA Spotlighting + PiiScrubber"]
        SCR --> L2["L2: Tier-A LLM Классификатор + Temperature Calibration"]
        L2 --> DET["Обратная подстановка суррогатов ПДн"]
        DET --> G1
    end

    subgraph Gate["3. Гейт авторизации Tier 1..3 и Обратная связь"]
        G1 --> T3{"Все 9 предикатов AllowTier3 == true?"}
        T3 -->|"Да (StandingAuthorization)"| EXEC3["CommandBus: Авто-проводка Tier 3 + ToolPostHocReview"]
        T3 -->|"Нет"| T12["Черновик Tier 1 (doc_draft_entry) / Пакет Tier 2"]
        T12 --> HUM["Ревью Главбуха в AXF (trina_grid)"]
        HUM -->|"Правка счёта 26 -> 44.01"| EVT["Событие CategorizationCorrectedByHuman -> Upsert L1 Memory"]
    end

Специфика четырёх детерминированных экстракторов российской первички 2026 года:

- **Разбор российских назначений платежей (RuPaymentPurposeExtractor [NEW/PROPOSED]):** детерминированный конечный автомат нормализует регистр и разделители копеек (22000-00, 22 000,00, 22000=00 → int64 копейки), извлекает ссылки на счета и договоры (по сч. № ... от ..., по дог. № ...) и разбирает блок НДС (В т.ч. НДС 22%, 10%, 5%, 7%, НДС не облагается, Без НДС)2. Экстрактор сверяет выделенную текстом сумму НДС с расчётной формулой round_half_up(totalMinor * rateNum / rateDen) (где rateNum/rateDen берётся из 22/122, 10/110, 5/105, 7/1073): при расхождении более 1 копейки выставляется флаг vat_purpose_discrepancy = true, блокирующий Tier 3 автопилот и подсвечивающий строку главбуху.

- **XML УПД 5.03 (Приказ ФНС России от 19.12.2023 № ЕД-7-26/970@ в ред. Приказа от 15.11.2024 № ЕД-7-26/1032@) и УКД 5.02 (Приказ ФНС от 19.01.2026 № ЕД-1-26/29@, вступает в силу 19.04.2026 с переходным периодом для 5.01 до 01.04.2027)**64: парсер quick-xml извлекает @Функция (СЧФ, СЧФДОП, ДОП для УПД; КСЧФ, КСЧФДИС, ДИС для УКД65), блок платёжек <СвПРД НомерПРД ДатаПРД СуммаПРД> (для точной привязки к авансам 60.02/62.0264), валюту <ДенИзм КодОКВ КурсВал>64 и табличную часть <ТаблСчФакт>/<СведТов>, где считывает атрибут @НалСт ("22%", "10%", "5%", "7%", "0%", "22/122", "10/110", "5/105", "7/107", "НДС исчисляется налоговым агентом" по п. 8 ст. 161 НК РФ) и взаимоисключающие узлы <СумНал>/<СумНал> либо <СумНал>/<БезНДС> ("без НДС")3, а также <ДопСведТов АртикулТов КодТов ГТИН> и коды маркировки КИ/КИТУ64.

- **Чеки ККТ ФФД 1.2 (QR-код и Таблица 8 тега 1199):** при наличии на фото/скане QR-строки t=...&s=...&fn=...&i=...&fp=...&n=...44 шлюз получает JSON-чек через Proxyma и декодирует целочисленный **тег 1199 (ставка НДС, в ред. Приказов ФНС № ЕД-7-20/1038@ и № ЕД-7-20/1050@ от 08.12.2025)**: 1 → 20%, 2 → 10%, 3 → 20/120, 4 → 10/110, 5 → 0%, 6 → без НДС, 7 → 5%, 8 → 7%, 9 → 5/105, 10 → 7/107, 11 → **22%**, 12 → **22/122**71, проверяя тег 1214 (1/2 предоплата vs 4 полный расчёт) и тег 1054 (2 возврат прихода к чекам 2025 г. со ставкой 20%)73.

- **Сканы ТОРГ-12/УПД со штампами и маппинг номенклатуры:** перед подачей скана в модульный конвейер Docling (Layout Heron + TableFormer с FinTabNet TEDS 96.8 + RapidOCR/Tesseract49) препроцессор сохраняет признак has_wet_stamp = true42 и подавляет сине-фиолетовый канал оттиска печати (HSV Hue 195°..265°), чтобы штамп поверх ячеек не искажал цифры в TableFormer48. Если для любой строки нарушено тождество round(qty * price) + vat == total, проблемная область перечитывается специализированной моделью GLM-OCR (0.9B) (OmniDocBench v1.5 94.6249). Построчный маппинг номенклатуры поставщика (*«Бумага SvetoCopy А4»* ↔ *«Бумага офисная»*) выполняется каскадом: (a) точное совпадение (org_id, party_id, supplier_sku_or_gtin), (b) гибридный RRF-поиск (pg_trgm + русский FTS + вектор Qwen3-Embedding-0.6B MRL-512) в org_categorization_memory43, (c) вызов Tier-A LLM для новых позиций.

### 4.2. Иерархическая память правок org_categorization_memory (PG 19 + SQLite DDL)

Любое исправление главбухом предложенной проводки в AXF (например, замена счёта затрат с 26 на 44.01 или статьи ДДС) в рамках одной транзакции CommandBus порождает доменное событие CategorizationCorrectedByHuman, которое помечает прежнее правило SUPERSEDED, сбрасывает consecutive_confirm_streak = 1 на новом правиле и со следующего же входящего документа этой организации выдаёт исправленную корреспонденцию из уровня L1 за 0 токенов LLM.

SQL

-- [NEW/PROPOSED] Таблица эпизодической памяти категоризации организации (PostgreSQL 19 + pgvector)
CREATE TABLE org_categorization_memory (
    org_id                      UUID NOT NULL,
    memory_id                   UUID NOT NULL,
    source_kind                 TEXT NOT NULL CHECK (source_kind IN ('BANK_LINE', 'EDO_LINE', 'OCR_LINE')),
    party_id                    UUID,
    contract_id                 UUID,
    -- SHA-256 от нормализованной маски назначения платежа (без дат/номеров) или наименования ТРУ поставщика
    pattern_fingerprint         BYTEA NOT NULL CHECK (octet_length(pattern_fingerprint) = 32),
    supplier_item_text_norm     TEXT NOT NULL,
    -- MRL-усечённый вектор Qwen3-Embedding (512 dims < лимита 4000 dims для pgvector HNSW)
    embedding_mrl512            halfvec(512) NOT NULL,
    target_internal_item_id     UUID,
    target_debit_account        TEXT NOT NULL,
    target_credit_account       TEXT NOT NULL,
    target_cf_article_id        UUID NOT NULL,
    target_pnl_article_id       UUID,
    target_vat_treatment        TEXT NOT NULL CHECK (target_vat_treatment IN (
                                    'DEDUCT_19', 'INCLUDE_IN_COST', 'NO_VAT', 'AGENT_VAT', 'ADVANCE_76AV'
                                )),
    target_usn_kudir_mode       TEXT NOT NULL CHECK (target_usn_kudir_mode IN (
                                    'RECOGNIZE_ON_PAY_AND_RECEIPT', 'RECOGNIZE_ON_RESALE', 'NON_DEDUCTIBLE'
                                )),
    consecutive_confirm_streak  INTEGER NOT NULL DEFAULT 1 CHECK (consecutive_confirm_streak >= 0),
    human_override_count        INTEGER NOT NULL DEFAULT 0 CHECK (human_override_count >= 0),
    recent_amounts_minor        BIGINT[] NOT NULL DEFAULT '{}',
    status                      TEXT NOT NULL DEFAULT 'ACTIVE' CHECK (status IN ('ACTIVE', 'SUPERSEDED', 'REVOKED')),
    last_confirmed_by_actor     UUID NOT NULL,
    updated_at                  TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, memory_id)
);

CREATE UNIQUE INDEX uq_org_cat_mem_active_fp
    ON org_categorization_memory (
        org_id,
        source_kind,
        COALESCE(party_id, '00000000-0000-0000-0000-000000000000'::UUID),
        pattern_fingerprint
    ) WHERE status = 'ACTIVE';

CREATE INDEX ix_org_cat_mem_hnsw
    ON org_categorization_memory USING hnsw (embedding_mrl512 halfvec_cosine_ops)
    WHERE status = 'ACTIVE';

ALTER TABLE org_categorization_memory ENABLE ROW LEVEL SECURITY;
ALTER TABLE org_categorization_memory FORCE ROW LEVEL SECURITY;
CREATE POLICY org_cat_mem_rls ON org_categorization_memory
    USING (org_id = current_setting('app.current_org_id', false)::UUID);

-- Для Standalone Desktop (SQLite WAL): embedding_mrl512 хранится как BLOB (1024 байта float16),
-- recent_amounts_minor как JSON-массив строк целых чисел в TEXT, поиск через встроенный Dart FFI cosine-scan.

### 4.3. Формальная математическая модель Tier 3 Standing Pre-Authorization

Поскольку вербализованная самооценка уверенности LLM смещена в сторону избыточной уверенности при ошибках20, калиброванная вероятность p_cal вычисляется логистической регрессией поверх температурно-масштабированного зазора логитов топ-1 и топ-2 классов z_(1) - z_(2), косинусной близости к активной записи org_categorization_memory и нормализованной энтропии токенов H_norm:

![](images/Архитектура AI-контура AiFina 2.0/image13.png)

Автоматическое проведение по Tier 3 с генерацией записи ToolPostHocReview в утреннюю сводку главбуха разрешается функцией AutopilotGateEvaluator тогда и только тогда, когда истинна конъюнкция всех 9 предикатов:

![](images/Архитектура AI-контура AiFina 2.0/image5.png)

- **C_1 (Активный мандат StandingAuthorization):** организация явно включила opt-in правило StandingAuthorization для кортежа (org_id, tool_name, party_id, contract_id) с неистёкшим сроком (INV-ASSIST-2).

- **C_2 (Абсолютный запрет платежей):** tool.aiForbidden == false — допускается только отражение фактов учёта без списания реальных денег (INV-ASSIST-3).

- **C_3 (Безошибочная серия подтверждений):** consecutive_confirm_streak >= 5 подтверждений подряд человеком по паре (party_id, contract_id, pattern_fingerprint) без единого исправления счетов Дт/Кт, НДС или статьи ДДС.

- **C_4 (Потолок суммы и робастный фильтр выбросов MAD):** одновременно соблюдены жёсткий лимит amountMinor(x) <= max_auto_minor и робастное отклонение от медианы прошлых сумм по данному паттерну10:
![](images/Архитектура AI-контура AiFina 2.0/image6.png)
где ![](images/Архитектура AI-контура AiFina 2.0/image8.png) и ![](images/Архитектура AI-контура AiFina 2.0/image1.png). Ограничение знаменателя снизу на 5% от медианы предотвращает деление на ноль на фиксированных абонентских тарифах и надёжно отсекает аномальные разовые счета10.

- **C_5 (Однородность номенклатуры и защита от CAPEX):** минимум косинусного сходства по всем строкам документа к эталону памяти >= 0.88, и при списании на затратные счета (20/26/44) цена единицы ни в одной строке не достигает лимита основных средств по учётной политике ФСБУ 6/2020.

- **C_6 (Порог калиброванной вероятности):** p_cal(x) >= 0.96 (960_000_000 в nano).

- **C_7 (Точное схождение контрольной суммы):** по каждой строке round_half_up(qty * price) == netMinor, сумма строк sum(netMinor + vatMinor) == totalMinor с точностью до 0 копеек, флаги math_mismatch и vat_purpose_discrepancy равны false.

- **C_8 (Открытый период и светофор контрагента):** PeriodCloseService.isOpen(org_id, posting_date) == true и текущий скоринг Агента №5 по party_id равен GREEN (отсутствуют блокировки по ст. 76 НК РФ).

- **C_9 (Идемпотентность первички):** в учёте отсутствует проведённый документ или черновик с совпадающим кортежем (org_id, party_id, normalized_doc_number, doc_date, total_minor).

## 5. Агент №2: AI Month-Close Co-Pilot (каталог 30+ проверок и авто-исправлений)

### 5.1. Архитектура и протокол работы MonthCloseCoPilot

Перед переводом периода в soft close или hard close через PeriodCloseService модуль MonthCloseCoPilot ([NEW/PROPOSED] в aifina_close) выполняет параллельный детерминированный прогон 34 предикатов SemanticQuery (0 токенов LLM на этапе ревизии). Обнаруженные аномалии сворачиваются на ориентированном ациклическом графе зависимостей счетов (устранение первопричины MC-09 по зачёту аванса покупателя автоматически пересчитывает вычет авансового НДС MC-15 и сверку Книги покупок MC-18), после чего в топологическом порядке этапов закрытия месяца75 вызывается HostTool.inspectChanges() для сборки интерактивной таблицы **«ОСВ до / ОСВ после»** и единого ConfirmationPackage v2.

Фрагмент кода

flowchart LR
    T0["Запуск Pre-Close Аудита периода P"] --> S1["Параллельный прогон 34 предикатов SemanticQuery (MC-01..MC-34)"]
    S1 --> G1["Контур ГК и Денег (MC-01..07)"]
    S1 --> G2["Контур 60 / 62 / 76 и Резервов (MC-08..13)"]
    S1 --> G3["Контур НДС 22% / 5% / 7% и УСН 20М (MC-14..23)"]
    S1 --> G4["Регламент РСБУ, ФСБУ, ПБУ 18/02, Упр (MC-24..34)"]
    G1 --> DAG["Детерминированный DAG первопричин + Tier-B LLM резюме"]
    G2 --> DAG
    G3 --> DAG
    G4 --> DAG
    DAG --> SIM["Топологическая симуляция inspectChanges: превью 'ОСВ до / ОСВ после'"]
    SIM --> PKG["Пакет исправительных черновиков (ConfirmationPackage v2 / MRTR)"]
    PKG -->|"Подтверждение Главбуха"| BUS["CommandBus: пакетное проведение в открытом периоде"]
    BUS --> VER["Повторный контрольный прогон MC-01..MC-34 (Blocker == 0)"]
    VER --> CLOSE["PeriodCloseService: фиксация Soft / Hard Close"]

### 5.2. Формализованный каталог из 34 проверок закрытия месяца и квартала

Все предикаты ниже работают в целочисленных копейках (amount_minor, int64) на интервале закрываемого периода [:p_start, :p_end] и параметризуются правилами активного пакета .atcp и учётной политики org_policy.

| **Код** | **Группа** | **Проверяемый инвариант счетов / регистров** | **Предикат обнаружения (SemanticQuery / SQL эквивалент)** | **Severity** | **Авто-черновик исправления** |
| --- | --- | --- | --- | --- | --- |
| MC-01 | ГК и Деньги | Отсутствие отрицательных остатков («красноты») на активных счетах 01, 04, 10, 41, 43, 50, 51, 52, 58 по субконто и складам | SUM(debit_minor - credit_minor) < 0 по (account_code, subkonto_1, subkonto_2) | Blocker | Поиск инверсии времени прихода/расхода и пересортицы партий; черновик корректировки времени оприходования или пересортицы 41/10 |
| MC-02 | ГК и Деньги | Отсутствие дебетового сальдо на пассивных счетах 02, 05, 42, 66, 67, 80, 82, 83 в разрезе аналитики | SUM(credit_minor - debit_minor) < 0 по (account_code, subkonto_1) | Blocker | Черновик сторно (Ledger.reverse) излишне списанной амортизации или погашения обязательства по объекту |
| MC-03 | ГК и Деньги | Отсутствие зависших переводов в пути на счёте 57.01 старше T + 2 р.д. или на дату конца квартала | saldo_dt_minor('57.01', lot_id) != 0 AND (:p_end - lot_date) > 2 | Blocker | Сопоставление парных строк выписок между р/с организации; черновик Дт 51 Кт 57.01 вместо дублирующего дохода |
| MC-04 | ГК и Деньги | Зачисление эквайринговых и СБП-выручек на счёте 57.03 не позднее T + 5 календарных дней | saldo_dt_minor('57.03', batch_id) > 0 AND (:p_end - batch_date) > 5 | Warning | Сверка с реестром банка-эквайера; черновик выделения удержанной комиссии Дт 91.02 Кт 57.03 |
| MC-05 | ГК и Деньги | Нулевой остаток вспомогательного счёта ввода остатков 000 и отсутствие неразнесённых строк выписки за период | saldo_minor('000') != 0 OR COUNT(bank_line WHERE status != 'POSTED' AND op_date BETWEEN :p_start AND :p_end) > 0 | Blocker | Пакетная подача неразнесённых банковских строк в Агент №1 с группировкой по контрагентам |
| MC-06 | ГК и Деньги | Равенство закрывающего остатка банковской выписки по каждому р/с и сальдо 51 / 52 / 55 | bank_stmt.closing_minor != gl_balance_minor(bank_account_id, :p_end) | Blocker | Детекция пропущенных/задвоенных дат выписки и запрос дозагрузки через банковский коннектор |
| MC-07 | ГК и Деньги | Соблюдение установленного организацией лимита остатка наличных в кассе 50.01 на конец каждого дня | EXISTS(daily_50_balance_minor > org_policy.cash_limit_minor AND org_policy.enforce_cash_limit = true) | Warning | Сигнальная карточка кассовой дисциплины; черновик инкассации/выдачи на открытые даты при наличии основания |
| MC-08 | Расчёты 60/62/76 | Отсутствие незачтённых авансов поставщикам (одновременное сальдо Кт 60.01 и Дт 60.02 по одному договору) | saldo_kt_minor('60.01', party_id, contract_id) > 0 AND saldo_dt_minor('60.02', party_id, contract_id) > 0 | Blocker | Авто-черновик зачёта аванса Дт 60.01 Кт 60.02 на сумму LEAST(kt_60_01, dt_60_02) |
| MC-09 | Расчёты 60/62/76 | Отсутствие незачтённых авансов покупателей (одновременное сальдо Дт 62.01 и Кт 62.02 по одному договору) | saldo_dt_minor('62.01', party_id, contract_id) > 0 AND saldo_kt_minor('62.02', party_id, contract_id) > 0 | Blocker | Авто-черновик зачёта аванса Дт 62.02 Кт 62.01 на LEAST(dt_62_01, kt_62_02) синхронно с MC-15 |
| MC-10 | Расчёты 60/62/76 | Полнота резерва по сомнительным долгам на счёте 63 по просроченной необеспеченной ДЗ согласно параметрам УП и .atcp | overdue_unsecured_ar_minor > 0 AND saldo_kt_minor('63') < calc_expected_doubtful_reserve_minor(:p_end) | Warning | Авто-черновик доначисления резерва сомнительных долгов Дт 91.02 Кт 63 в БУ и (при применении в УП) в НУ |
| MC-11 | Расчёты 60/62/76 | Контроль старых незакрытых предоплат поставщикам Дт 60.02 старше 60 дней без входящего УПД в ЭДО/инбоксе | saldo_dt_minor('60.02', lot_id) > 0 AND (:p_end - pay_date) > 60 AND pending_edo_docs(party_id) = 0 | Warning | Авто-черновик запроса закрывающего УПД и акта сверки контрагенту в Диадок / по электронной почте |
| MC-12 | Расчёты 60/62/76 | Отсутствие просроченных подотчётных сумм на счёте 71.01 сверх утверждённого срока отчёта | saldo_dt_minor('71.01', emp_id) > 0 AND (:p_end - issue_date) > org_policy.advance_report_days | Warning | Черновик авансового отчёта из распознанных чеков ККТ сотрудника либо напоминание о возврате остатка |
| MC-13 | Расчёты 60/62/76 | Выявление ДЗ/КЗ с истёкшим сроком исковой давности (> 1095 дн.) или по исключённым из ЕГРЮЛ контрагентам | (lot_age_days > 1095 OR party.egrul_status = 'LIQUIDATED') AND open_balance_minor != 0 | Warning | Черновик акта инвентаризации расчётов и приказа на списание за счёт резерва 63 или на 91.01 / 91.02 |
| MC-14 | НДС и УСН | Полнота начисления НДС с полученных авансов (76.АВ vs Кт 62.02 по расчётным ставкам 22/122, 10/110, 5/105, 7/107)3 | turn_dt_minor('76.АВ', period) != calc_required_advance_vat_minor(credit_62_02_lots, :p_start, :p_end) | Blocker | Пакетная генерация черновиков авансовых СФ и проводок Дт 76.АВ Кт 68.02 с записью в Книгу продаж |
| MC-15 | НДС и УСН | Принятие к вычету авансового НДС с 76.АВ после отгрузки и зачёта аванса 62.02 | saldo_dt_minor('76.АВ', contract_id) > round_half_up(saldo_kt_minor('62.02', contract_id) * rate_num / rate_den) | Blocker | Авто-черновик записи Книги покупок Дт 68.02 Кт 76.АВ пропорционально зачтённой предоплате |
| MC-16 | НДС и УСН | Восстановление ранее принятого к вычету НДС с выданных авансов на 76.ВА при оприходовании УПД поставщика | saldo_kt_minor('76.ВА', contract_id) > round_half_up(saldo_dt_minor('60.02', contract_id) * rate_num / rate_den) | Blocker | Авто-черновик записи Книги продаж Дт 76.ВА Кт 68.02 на сумму зачтённого аванса поставщику |
| MC-17 | НДС и УСН | Зависший входной НДС на счёте 19 старше квартала без УПД ИЛИ остаток на 19 при УСН со ставками 5%/7% (вычет не положен2) | (tax_state.vat_mode IN ('USN_5','USN_7') AND saldo_dt_minor('19') > 0) OR (lot_19_age_days > 90 AND sf_id IS NULL) | Blocker | Для УСН 5%/7%: авто-черновик включения входного НДС в стоимость Дт 10/41/26 Кт 19; для ОСНО: реестр запросов СФ |
| MC-18 | НДС и УСН | Точное схождение оборотов счетов НДС в ГК (90.03, 91.02, 76.АВ, 76.ВА, 19, 68.02) с итогами Книги продаж и Книги покупок | gl_vat_accrued_minor != sales_book_total_vat_minor OR gl_vat_deducted_minor != purchase_book_total_vat_minor | Blocker | Подокументная сверка регистров НДС и ГК; черновик формирования недостающих записей книг |
| MC-19 | НДС и УСН | Запрет ставки НДС 20% в первичных реализациях с 01.01.2026 по 425-ФЗ (допустима только в УКД/возвратах к отгрузкам до 2026 г.1) | EXISTS(sales_line WHERE doc_date >= '2026-01-01' AND doc_kind = 'PRIMARY_SALE' AND vat_rate_code = 'VAT_20') | Blocker | Черновик пересчёта документа по ставке 22% (VAT_22) либо перепривязки как УКД к реализации 2025 г. |
| MC-20 | НДС и УСН | Мониторинг порога освобождения УСН от НДС **20 млн ₽** (ст. 145 НК РФ в ред. 425-ФЗ / 228-ФЗ), порога 5% → 7% (272,5 млн ₽) и потолка УСН (490,5 млн ₽)2 | ytd_usn_income_minor >= 1700000000 AND tax_state.vat_mode = 'EXEMPT_145' (Warning 17–20М; Blocker > 20М) | Blocker | При превышении 20 млн ₽: черновик смены tax_payer_state с 1-го числа следующего месяца и расчёт выбора 5% vs 22%2 |
| MC-21 | НДС и УСН | Выполнение условий признания расходов КУДиР на УСН 15% (ст. 346.16 в ред. 425-ФЗ, п. 2 ст. 346.17 НК РФ: оприходование + оплата + реализация для 41)79 | kudir_section1_expense_minor != calc_usn15_eligible_expense_minor(:p_start, :p_end) | Blocker | Пересчёт партионного регистра УСН и черновик корректировки графы 5 КУДиР (исключение неотоваренных авансов81) |
| MC-22 | НДС и УСН | Исключение исходящего НДС (5%, 7%, 22%) из доходов КУДиР на УСН (ст. 346.15 НК РФ)82 | EXISTS(kudir_income_row WHERE gross_receipt_minor - vat_minor != recognized_income_minor) | Blocker | Авто-черновик уменьшения признанного дохода КУДиР на сумму исчисленного НДС |
| MC-23 | НДС и УСН | Минимальная база взносов директора >= МРОТ (27 093 ₽ по п. 1 ст. 421 НК РФ в ред. 425-ФЗ), ЕПВБ 2 979 000 ₽ (ПП № 1705) и доля профильных доходов >= 70% для МСП 15% / ИТ84 | (director_base_minor < 2709300) OR (tariff IN ('MSP_15','IT_15') AND eligible_okved_rev_share_nano < 700000000) | Blocker | Авто-черновик доначисления взносов с МРОТ по руководителю (Дт 26 Кт 69) либо пересчёта взносов по общему тарифу 30% / 15,1% |
| MC-24 | Регламент и ГК | Полнота ежемесячной амортизации ОС (02.01) и НМА (05) по ФСБУ 6/2020 и ФСБУ 14/2022 с учётом ликвидационной стоимости75 | EXISTS(fa_card WHERE status = 'IN_USE' AND carrying_minor > salvage_minor AND posted_depr_period != :period) | Blocker | Авто-черновик регламентного начисления амортизации в БУ и НУ (Дт 20/25/26/44 Кт 02/05) |
| MC-25 | Регламент и ГК | Начисление амортизации ППА (02.03) и процентного расхода по аренде/лизингу (76.07) по ФСБУ 25/201875 | EXISTS(lease_contract WHERE active = true AND (ppa_depr_posted = false OR interest_76_07_posted = false)) | Blocker | Авто-черновик начисления процентов Дт 91.02 Кт 76.07 и амортизации ППА Дт 26/44 Кт 02.03 |
| MC-26 | Регламент и ГК | Переоценка валютных счетов и монетарных требований/обязательств на :p_end по курсу ЦБ РФ (FxRevaluation ПБУ 3/2006, кроме авансов) | gl_rub_balance_minor(monetary_fx_acct) != round_half_up(fx_units * cbr_rate(:p_end)) | Blocker | Авто-черновик переоценки валютных остатков с отражением курсовых разниц на 91.01 / 91.02 |
| MC-27 | Регламент и ГК | Списание расходов будущих периодов (97) по графику и ежемесячное начисление оценочного обязательства на отпуска (96)88 | posted_97_writeoff_minor != schedule_97_due_minor(:period) OR vacation_reserve_posted(:period) = false | Warning | Авто-черновик регламентного списания РБП и доначисления резерва предстоящих отпусков Дт 20/26/44 Кт 96 |
| MC-28 | Регламент и ГК | Нулевое конечное сальдо собирательно-распределительных и косвенных счетов 25, 26 и 44 (за вычетом ТЗР на остаток товаров)76 | saldo_eom_minor('25') != 0 OR saldo_eom_minor('26') != 0 OR non_tzr_saldo_eom_minor('44') != 0 | Blocker | Авто-черновик распределения 25 → 20 и закрытия 26 → 90.08 (директ-костинг) и 44 → 90.07 |
| MC-29 | Регламент и ГК | Обоснованность остатка НЗП на счёте 20.01 по номенклатурным группам без выпуска продукции/услуг и без акта НЗП89 | saldo_dt_minor('20.01', nom_group) > 0 AND output_minor(nom_group) = 0 AND wip_inventory_act_exists = false | Warning | Черновик акта инвентаризации НЗП либо закрытия прямых расходов оказанных услуг Дт 90.02 Кт 20.01 |
| MC-30 | Регламент и ГК | Нулевое синтетическое сальдо счетов 90 и 91 на конец каждого месяца (План счетов 94н) и реформация баланса (99 → 84) на 31 декабря75 | synthetic_saldo_minor('90') != 0 OR synthetic_saldo_minor('91') != 0 OR (EXTRACT(MONTH FROM :p_end)=12 AND synthetic_saldo_minor('99') != 0) | Blocker | Авто-черновик закрытия 90.09 / 91.09 → 99.01 и (в декабре) реформации субсчетов 90/91 и 99 → 84 |
| MC-31 | Регламент и ГК | Балансовое уравнение ПБУ 18/02 по ставке налога на прибыль из .atcp (ТНП == УР(-УД) + ПНР - ПНД + ΔОНА - ΔОНО)90 | ABS(current_tax_68_04_minor - (ur_ud_minor + pnr_minor - pnd_minor + delta_09_minor - delta_77_minor)) > 100 | Blocker | Авто-черновик пересчёта временных разниц балансовым методом (Дт/Кт 09, 77, 99.02.О)92 |
| MC-32 | Регламент и ГК | Сходимость операционных субкниг с Главной книгой (Склад ↔ 10/41/43, Регистр ОС ↔ 01/02, Расчётная ведомость ↔ 70/69)28 | subledger_balance_minor(domain, :p_end) != gl_contour_balance_minor(domain_accounts, :p_end) | Blocker | Выявление ручных проводок ГК в обход регистраторов субкниг; черновик сторно и проведения через документ субкниги |
| MC-33 | Регламент и ГК | Сверка денежных остатков Управленческого контура (CF Wallets) и РСБУ (50 + 51 + 52 + 55 + 57) с учётом управленческих кошельков | (mgmt_cash_total_minor - mgmt_only_wallets_minor) != rsbu_cash_50_57_minor | Warning | Расшифровка несинхронизированных кассовых/банковских операций между контурами; черновик выравнивания |
| MC-34 | Регламент и ГК | Наличие подписанной годовой инвентаризации по **ФСБУ 28/2023** и равенство Актива и Пассива БФО по **ФСБУ 4/2023** на 31 декабря87 | EXTRACT(MONTH FROM :p_end) = 12 AND (fsbu28_pack_signed = false OR bfo_assets_minor != bfo_liab_eq_minor) | Blocker | Авто-формирование пакета инвентаризационных описей ФСБУ 28/2023 по учётным остаткам для подписания комиссией |

## 6. Агенты №3–5: AI Финдиректор (What-If), Юридический RAG НК/ФСБУ и Контрагент-Радар

### 6.1. Агент №3 — AI Финдиректор: Typed Number-Slots (INV-ASSIST-4) и эфемерная песочница What-If

Сборка аналитических преамбул narrative и карточек отклонений anomaly-card в модуле NarrativeSlotEngine ([NEW/PROPOSED]) физически исключает арифметику внутри LLM (INV-REPORT-1, INV-ASSIST-4):

- Движок SemanticQuery.run() (для управленческого P&L, CF, Баланса и факторного разложения отклонений Price-Volume-Mix) совместно с TaxResult.trace формирует неизменяемый реестр Map<String, VerifiedMetricSlot>, где каждый слот содержит точное значение Money/nano, относительную дельту в базисных пунктах, полярность влияния (FAVORABLE / ADVERSE) и массив первичных проводок source_entries (INV-DRILL-1).

- Модель получает перечень идентификаторов слотов (например, pnl.ebitda_nov, cf.operating_burn_q1) с их знаками и рангами значимости и генерирует связный аналитический комментарий, вставляя ссылки строго в формате {{metric_ref:<slot_id>}}. Пост-валидатор ZeroRawNumberValidator отклоняет любой ответ, содержащий «голые» цифры вне слотов (за исключением нумерации списков и верифицированных номеров законов/периодов).

- Клиент AXF рендерит каждый токен {{metric_ref:...}} в интерактивный чип AxfMetricChip: нажатие разворачивает цепочку от агрегата P&L/CF до строки fin_journal_entry и оригинала первичного документа в Vaulter.

Для сценарного моделирования («Что если») вводится эфемерный контур **ScenarioSandboxEngine** ([NEW/PROPOSED]), работающий поверх иммутабельного снимка остатков организации через структуру Copy-on-Write EphemeralLedgerOverlay(baseSnapshotId, syntheticShocks) в оперативной памяти без единого вызова CommandBus (0 записей в боевой журнал). LLM переводит вопрос собственника в типизированный JSON-массив операторов возмущения ScenarioShockSpec (additionalProperties: false), а расчёт траектории денег, P&L и налогов на 30/90/365 дней ведут детерминированные ForecastEngine и axioma_tax:

- **HireStaffShock(count, grossMonthlyMinor, startMonth, category):** начисляет ФОТ, НДФЛ и пофамильно моделирует страховые взносы каждого нового сотрудника нарастающим итогом относительно предельной базы 2026 года 2 979 000 ₽ (ПП РФ № 170585) по тарифу организации (30% до базы и 15,1% сверх базы; приоритетный МСП из перечня № 4125-р — 15% с части выплаты сверх 40 639,50 ₽; аккредитованная ИТ-компания — 15% до базы и 7,6% сверх базы; АУСН — 0% плюс фиксированные 2 959 ₽/год на травматизм при сохранении штата <= 5 чел.86).

- **PriceVolumeShock(priceDeltaNano, volumeDeltaNano, productGroupId):** масштабирует выручку множителем (1 + Δp)(1 + Δv), прямые переменные затраты — множителем (1 + Δv), пересчитывает исходящий НДС и определяет точный месяц пересечения порога 20 млн ₽ на УСН2.

- **LeaseCapexShock(assetCostMinor, advanceNano, termMonths, rateNano, vatRate):** строит график платежей лизингодателю, амортизацию ППА и процентный расход по ФСБУ 25/2018, вычет входного НДС (на ОСНО / УСН 22%) и экономию по налогу на прибыль / УСН 15%.

- **TaxRegimeMatrixShock(regimes):** прогоняет один и тот же прогнозный поток выручки, подтверждённых закупок (с учётом входного НДС) и ФОТ через правила .atcp параллельно для всех режимов, проверяя критерии допустимости (для АУСН по Закону № 17-ФЗ в 2026 г.: доход <= 60 млн ₽, средняя численность <= 5 человек, остаточная стоимость ОС <= 150 млн ₽, полное отсутствие НДС до 60 млн ₽95). Например, на модельном профиле компании с годовым поступлением от покупателей 36 000 000,00 ₽ (выше порога НДС на УСН 20 млн ₽, но в пределах лимита АУСН 60 млн ₽), закупками у плательщиков НДС 22% на 18 300 000,00 ₽ (15 000 000,00 ₽ нетто + 3 300 000,00 ₽ НДС) и штатом 3 сотрудника с ФОТ 5 400 000,00 ₽/год (взносы 30,2% = 1 630 800,00 ₽, базовая ставка налога на прибыль ОСНО в .atcp — 25%) детерминированный расчёт без участия LLM выдаёт сравнительную таблицу совокупного оттока (налоги + взносы): **АУСН 8% (0% НДС) — 2 882 959,00 ₽ (8,01% выручки)**, **УСН 6% + НДС 5% — 4 373 657,13 ₽ (12,15%)**, **УСН 15% + НДС 5% — 4 688 322,85 ₽ (13,02%)**, **ОСНО (прибыль + НДС 22% с вычетом) — 6 691 952,45 ₽ (18,59%)**10.

### 6.2. Агент №4 — Справочно-правовой RAG по НК РФ, ФСБУ и письмам Минфина без галлюцинаций

Агент строит ответы исключительно на связке иммутабельного хранилища KnowKit (R0 — эталонный текст редакции НПА с SHA-256 дайджестом, R1 — атомарные правовые нормы, R2 — оглавление и структурная сводка статьи) и установленного в организации пакета .atcp:

- **Битемпоральная фильтрация по (valid_at, jurisdiction, regime_code):** каждый правовой чанк хранит полуинтервал действия редакции [valid_from, valid_to). Перед векторно-полнотекстовым поиском обязательный SQL-предикат jurisdiction = 'RU' AND valid_from <= :valid_at AND (valid_to IS NULL OR valid_to > :valid_at) отсекает недействующие редакции46. При valid_at = '2025-06-30' в выдачу попадают нормы со ставкой НДС 20% и порогом УСН 60 млн ₽; при valid_at = '2026-09-01' — нормы в редакции **Закона № 425-ФЗ от 28.11.2025** (НДС 22%, открытый перечень расходов УСН пп. 45 п. 1 ст. 346.16 НК РФ) и **Закона № 228-ФЗ от 04.07.2026** (фиксация порога освобождения УСН 20 млн ₽ на 2026–2029 гг. по ст. 145 НК РФ)1, а также обязательные в 2026 году ФСБУ 4/2023 и ФСБУ 28/2023 (при этом новые ФСБУ 9/2025 «Доходы» и ФСБУ 10/2026 «Расходы» маркируются атрибутом mandatory_from = '2027-01-01' для предотвращения преждевременного применения без добровольного выбора в УП94).

- **Морфологическая нормализация и граф перекрёстных отсылок:** для преодоления разрыва между бытовой речью и языком кодекса46 поисковый запрос лемматизируется, выполняется гибридный поиск BM25 (OR-weighted lemmas) + Qwen3-Embedding, а для топ-кандидатов по таблице legal_cross_ref_edges автоматически подгружаются связанные бланкетными ссылками статьи и письма Минфина/ФНС с финальным переранжированием через Qwen3-Reranker46. Все числовые расчёты по ситуации организации берутся из axioma_tax.explain_tax.

- **Дословная верификация R0-цитат и жёсткий Abstain:** ответ агента обязан возвращать структурированные блоки citations: [{r0_chunk_id, verbatim_quote}]. Детерминированный фильтр R0SubstringGuard нормализует пробелы и ё → е и проверяет точное посимвольное вхождение verbatim_quote в неизменяемый источник R0. При несовпадении хотя бы одной цитаты или скоре реранкера < 0.72 генерация блокируется в пользу детерминированного ответа abstain с выдачей прямых карточек R0-статей и неизменяемого дисклеймера: *«Справка сформирована автоматически по редакции НПА на указанную дату и не является индивидуальной налоговой консультацией»*.

### 6.3. Агент №5 — Контрагент-Радар должной осмотрительности по ст. 54.1 НК РФ

Для защиты расходов и вычетов НДС при проверках по **ст. 54.1 НК РФ** с учётом критериев **Письма ФНС России от 10.03.2021 № БВ-4-7/3060@** (реальность сделки, исполнение обязательства надлежащим лицом, деловая репутация и наличие материально-трудовых ресурсов)101 модуль CounterpartyRadar ([NEW/PROPOSED]) исполняет трёхшаговый протокол:

- **Обогащение через управляемый шлюз Proxyma:** по ИНН/ОГРН контрагента параллельно агрегируются ответы официальных реестров (с SSRF IP-pinning и ГОСТ/TLS-кэшированием).

- **Детерминированный скоринг Green / Yellow / Red:** при срабатывании любого стоп-фактора присваивается безусловный статус RED (S = 0); в остальных случаях вычисляется балл:
![](images/Архитектура AI-контура AiFina 2.0/image9.png)
где GREEN при S >= 75, YELLOW при 40 <= S < 75, RED при S < 40.

- **Архивация подписанного досье в Vaulter (Legal Hold 5 лет):** в момент создания договора и перед крупными предоплатами система формирует неизменяемый пакет DueDiligenceDossier (визуальный отчёт PDF/A-1b + JCS-канонизированные сырые ответы всех реестров, скреплённые подписью Ed25519 и штампом времени) и сохраняет его в Vaulter с блокировкой удаления на **5 лет** после завершения года исполнения договора (ст. 23, ст. 54.1 НК РФ104).

| **Источник данных за Proxyma** | **Проверяемые атрибуты осмотрительности (ст. 54.1 НК РФ)** | **Вес штрафа p_k или Hard Veto** |
| --- | --- | --- |
| **ЕГРЮЛ / ЕГРИП (egrul.nalog.ru)**62 | Статус ликвидации/реорганизации; отметки о недостоверности адреса или директора; дата регистрации < 6 мес.; соответствие ОКВЭД предмету договора | Ликвидация или недостоверность > 30 дн. → **Hard Veto (RED)**; возраст < 6 мес. → p_1 = 25; чужой ОКВЭД → p_6 = 10 |
| **ФНС «Прозрачный бизнес» (pb.nalog.ru)**105 | Среднесписочная численность (ССЧ), применяемые спецрежимы, сумма налоговой недоимки, пеней и штрафов | ССЧ <= 1 при сумме договора поставки/работ > 3 млн ₽ → p_2 = 25; недоимка > 100 тыс. ₽ → p_3 = 20 |
| **Реестр блокировок ФНС (ст. 76 НК РФ)**102 | Действующие решения о приостановлении операций по банковским счетам контрагента | Активная блокировка по ст. 76 НК РФ → **Hard Veto (RED)** |
| **ЕФРСБ и КАД Арбитр** | Стадии наблюдения/конкурсного производства; сумма исков в качестве ответчика за последние 12 месяцев | Банкротство → **Hard Veto (RED)**; иски ответчика > 30% годовой выручки → p_4 = 15 |
| **ФССП, РНП и Паспорта МВД** | Неоконченные исполнительные производства; реестр недобросовестных поставщиков; действительность паспорта и отсутствие дисквалификации директора | Недействительный паспорт / дисквалификация / РНП (по политике) → **Hard Veto (RED)**; листы ФССП > 500 тыс. ₽ → p_5 = 15 |

## 7. Интеграция биллинга AI-кредитов (ControLLM + Tariffler + AgentHub)

### 7.1. Двухфазный оконный резерв поверх 15-состояний cllm_metering_records

Связка AssistantOrchestrator, фонового инбокса OCR/ЭДО и голосового шлюза Loqum с биллинговым ядром ControLLM (Wire v2) и квотами Tariffler (FiniteGrants, trf_consents) исключает как бесплатное расходование ресурсов при обрывах, так и избыточную заморозку баланса малого бизнеса:

- **Оконное резервирование многошаговых планов (Windowed Rolling Reserve):** вместо блокировки максимального бюджета сразу на все maxRounds = 8 оркестратор вызывает budget_preview → reserve_v2 скользящими окнами по **2 раунда** с ключом идемпотентности plan:{planId}:win:{w}. Верхняя граница выходных токенов вычисляется через OutputClampingCalculator(toolMaxOutputTokens) по Ed25519-подписанному RateCardSnapshot, фиксируя резерв billableCreditsMinor (NUMERIC(38,0)) в Tariffler и расчётный COGS (NUMERIC(30,8)). После перехода записи cllm_metering_records через authorize_dispatch провайдер выполняет вызов.

- **Тарификация голоса и пакетного OCR:** каждый аудиосегмент Loqum оценивается через DualValuationCalculator::ceilMs(durationMs) с привязкой персистентной квитанции сегмента к записи cllm_metering_records. Для пакетного OCR резерв оформляется слайсами по 20 страниц перед передачей задач в воркеры KnowKit.

- **Точный расчёт и мгновенный возврат остатка:** при достижении stop-condition на раннем раунде или вызове AssistantCancellation оркестратор отправляет capture_v2 ровно на фактически израсходованные токены (разделяя cached_input_tokens и uncached_input_tokens) и release_v2 на весь неизрасходованный остаток окна, мгновенно разблокируя кредиты в FiniteGrants (при выходе последнего чанка стрима за клампинг вызывается record_overdraft_v2 в рамках trf_consents).

### 7.2. Сверка cmd_receipt при обрывах и удержание портфельного COGS в рамках 250 ₽/орг/мес

Каждый раунд k агентного плана получает детерминированный сквозной ключ stepCorrelationId = UUIDv5(planId, k), передаваемый одновременно в CommandBus (cmd_id) и в ControLLM (idempotency_key). При таймауте сети посреди шага модуль AssistantRecoveryReconciler ([UPSTREAM PR] в axioma_assistant) опрашивает CommandStore.findReceipt(stepCorrelationId) и состояние записи в cllm_metering_records: если cmd_receipt существует, повторный вызов CommandBus запрещён (гарантия отсутствия двойных проводок), а открытый DISPATCHED резерв шага финализируется через capture_v2 по квитанции провайдера в AgentHub (либо закрывается через release_v2, если обрыв произошёл до отправки запроса в LLM).

Планировщик AgentHub (PAMWS с окнами 5ч / 7д) разделяет нагрузку на 4 очереди (P0 интерактивный чат и MRTR, P1 одиночный чек/скан, P2 MonthCloseCoPilot, P3 массовая пачка архивов) с алгоритмом Weighted Fair Queuing по org_id. Благодаря детерминированному парсингу XML/СКД, 70–75% попаданий в org_categorization_memory со второго месяца работы и детерминированной сортировке tools/list (~75% prompt-cache hit55) расчётная модель себестоимости укладывается в целевой ориентир <= 250 ₽/орг/мес10:

| **Сегмент тенантов AiFina** | **Доля портфеля** | **Месячный объём операций (Банк / ЭДО / OCR / Чат / Голос)** | **Расчётный COGS LLM (Tier-A + Tier-B)** | **Расчётный COGS OCR + STT + Embeddings** | **Совокупный COGS (₽/орг/мес)** |
| --- | --- | --- | --- | --- | --- |
| **Микробизнес** (ИП УСН / АУСН) | 50% | 120 стр. банка / 25 ЭДО / 15 сканов / 20 чатов / 8 мин | 30,90 ₽ | 20,35 ₽ | **51,25 ₽**10 |
| **Стандарт МСБ** (ООО УСН / ОСНО) | 40% | 450 стр. банка / 150 ЭДО / 90 сканов / 60 чатов / 25 мин | 109,50 ₽ | 103,15 ₽ | **212,65 ₽**10 |
| **Интенсивный учёт** (Торговля / Аутсорсер) | 10% | 1 800 стр. банка / 600 ЭДО / 350 сканов / 180 чатов / 60 мин | 382,50 ₽ | 377,76 ₽ | **760,26 ₽**10 |
| **Средневзвешенный портфель** | **100%** | 70–75% хитов памяти L0/L1, 0 токенов на XML УПД и 34 чека закрытия | **107,50 ₽** | **79,21 ₽** | **186,71 ₽** (при медианном профиле — **48,69 ₽**)10 |

## 8. Спецификация Air-Gapped On-Prem AI Pack и единого Ed25519 лицензирования

### 8.1. Модельный и голосовой стек конца 2026 года для трёх аппаратных профилей

Дистрибутив **aifina-airgap-ai** поставляется подписанным офлайн-архивом TUF/OCI для полностью изолированных сетей (0 внешних соединений). Все компоненты подобраны по верифицированным требованиям к RAM/VRAM и лицензиям второй половины 2026 года:

| **Подсистема AI-пака** | **Профиль A: CPU-only Mini (8 ядер AVX2, 16 ГБ RAM)** | **Профиль B: Workstation Single-GPU (RTX 4070/5070, 12–16 ГБ VRAM, 32 ГБ RAM)** | **Профиль C: Enterprise Server (24–48 ГБ VRAM, 64+ ГБ RAM)** | **Лицензионный статус** |
| --- | --- | --- | --- | --- |
| **Рантайм LLM** | llama.cpp / Ollama >= 0.17.4 (обязателен для Gated DeltaNet в Qwen 3.5)108 | Ollama >= 0.17.4 или vLLM (AWQ / FP8 KV-cache)108 | vLLM (--kv-cache-dtype fp8 экономит 50% KV-памяти, prefix caching)109 | MIT / Apache-2.0 |
| **Основная LLM и Tool Calling** | **Qwen3.5-4B** (Q4_K_M, 2,7 ГБ файл, ~4,5 ГБ ОЗУ при 8–16K контексте; гибрид /think и /no_think, 40% экономия KV-кэша за счёт 3:1 Gated DeltaNet)58 | **Qwen3.5-9B** (Q4_K_M, 5,7–6,6 ГБ VRAM, контекст 16–32K в ОЗУ из 262K нативных, мультимодальная)58 | **Qwen3.5-35B-A3B / Qwen3.6-35B-A3B** (MoE 3B активных, ~20–22,4 ГБ Q4, 262K контекст)58 либо опционально **GLM-4.7-Flash** (MoE 30B / 3,6B акт., ~18 ГБ Q4, 200K контекст, --tool-call-parser glm47, scoring_func: sigmoid)109 | Qwen3.5: **Apache-2.0**111. Для GLM-4.7-Flash перед коммерческой отгрузкой обязательна сверка карточки лицензии Z.ai109 |
| **Эмбеддер и Реранкер (НК РФ / Память)** | **Qwen3-Embedding-0.6B** (1024-d, MRL усечение до 512-d, 32K контекст, RU score 56.03 на 26 задачах) + Qwen3-Reranker-0.6B на CPU74 | **Qwen3-Embedding-0.6B** + **Qwen3-Reranker-0.6B** (32K контекст, instruction-aware)100 | **Qwen3-Embedding-4B** (2560-d, MRL усечение до 1024-d под pgvector HNSW, MTEB Multi 69.45, RU score 62.88) + Qwen3-Reranker-4B74 | **Apache-2.0**114 |
| **Локальный OCR первички** | KnowKit: **Docling** (Layout Heron + TableFormer FinTabNet TEDS 96.8 + RapidOCR / Tesseract RU+EN) на CPU (2–6 с/табл.)49 | Docling + опциональный **GLM-OCR (0.9B)** + PP-DocLayout-V3 для сложных таблиц со штампами (OmniDocBench v1.5 94.62)49 | Многопоточный пул Docling + GLM-OCR (0.9B) на GPU49 | Docling: MIT код, CDLA-Permissive-2.0 и Apache-2.0 веса49 (для GLM-OCR — проверка карточки Z.ai) |
| **Голосовой контур Loqum (STT + RU TTS)** | STT: faster-whisper (large-v3-turbo int8 на CPU, пик ~1,55 ГБ RAM)116. TTS: **zaakirio/kokoro-ru** (ONNX q8 138 МБ + RUAccent ONNX, пик 2,39 ГБ RAM, RTF 0,102 / 9,8x realtime) или **Piper ru_RU** ONNX117 | STT: faster-whisper large-v3-turbo int8 (**1,1–1,8 ГБ VRAM**, 27–58x realtime)119. TTS: **kokoro-ru ONNX + RUAccent** или **Qwen3-TTS-12Hz-0.6B**117 | STT: faster-whisper large-v3-turbo fp16/int8119. TTS: **Qwen3-TTS-12Hz-0.6B / 1.7B** (10 языков вкл. русский, стриминг от 97 мс) + kokoro-ru120 | faster-whisper: MIT; Qwen3-TTS: **Apache-2.0**121; Piper ru_RU: **MIT**118; kokoro-ru: Apache-2.0 код / **OpenRAIL** веса117 |

Важное архитектурное уточнение по голосовому синтезу: оригинальный чекпойнт hexgrad/Kokoro-82M v1.0 поддерживает только 8–9 языковых групп и **не включает русский язык**122. Поэтому на CPU-профиле используется русскоязычный порт StyleTTS2/Kokoro **zaakirio/kokoro-ru (138 МБ в ONNX q8, голоса sveta, masha, dima) в связке с локальным ONNX-модулем ударений и восстановления буквы «ё» RUAccent** (точность снятия омографии 93.8% против резкого роста ошибок на голом espeak-ng)117, для заказчиков с политикой исключительно MIT/Apache-2.0 лицензий включается Piper (ru_RU-dmitri-medium / ru_RU-irina-medium, MIT)118, а на GPU-профилях — потоковый Qwen3-TTS (Apache-2.0) с нативным русским языком120.

### 8.2. Закрытие конфликта C-21: единый стандарт Ed25519 + RFC 8785 JCS, схема Шамира (3, 5) и этическая деградация

Схема RS256 JWT с 24-часовым phone-home из черновика offline-llm-mcp.md полностью удаляется. Вводится единый криптографический формат офлайн-лицензии **AxiomaOfflineLeaseToken**, подписываемый ключом Ed25519 над каноническим байтовым представлением **RFC 8785 JCS** (единый стандарт с erp-sdk licensing/ ADR-018 и Tariffler EntitlementSnapshot, продление офлайн-файлом .alr на 90/180/365 дней).

Фрагмент кода

flowchart TB
    subgraph HW["Аппаратный узел клиента (0 пакетов в Интернет)"]
        H1["H1: CPUID + Topology"]
        H2["H2: DMI / Motherboard UUID"]
        H3["H3: TPM 2.0 EK PubKey / OS GUID"]
        H4["H4: Boot NVMe Serial"]
        H5["H5: GPU UUID / Burned-in MAC"]
    end

    subgraph Core["Нативный AOT-бинарник aifina-server (Trusted Boundary)"]
        LIC["AxiomaOfflineLeaseToken (Ed25519 + RFC 8785 JCS)"]
        SSS["Реконструкция Лагранжа (K=3 из N=5) в поле GF(2^256 + 297)"]
        CLK["MonotonicClockGuard: max(TPM_NV, fin_journal_entry.max_ts, Signed_HWM)"]
        HKDF["HKDF-SHA256 -> DEK_rag (только в mlock RAM)"]
        GATE{"Статус лицензии AI Pack"}
    end

    subgraph IsolatedAI["Изолированный namespace (PrivateNetwork=yes)"]
        UDS["Unix Domain Socket /run/aifina/llm.sock (0600, SO_PEERCRED)"]
        LLM["Ollama / vLLM (Qwen3.5 / GLM-4.7-Flash) + Loqum + Docling"]
        VDB["Зашифрованный RAG-индекс НК РФ / ФСБУ (AES-256-GCM 4KB pages)"]
    end

    H1 --> SSS
    H2 --> SSS
    H3 --> SSS
    H4 --> SSS
    H5 --> SSS
    LIC --> SSS
    SSS --> HKDF
    CLK --> GATE
    HKDF --> GATE
    GATE -->|"Valid или Grace <= 7 дней"| UDS
    UDS --> LLM
    HKDF -->|"Расшифровка страниц на лету"| VDB
    VDB --> Core
    GATE -->|"Истекла > 7 дней ИЛИ Откат часов"| L2["Этическая деградация: Zeroize DEK_rag -> AssistantRoute.deterministic (100% доступ к РСБУ/НУ/Первичке)"]

Четыре криптографических инварианта офлайн-узла:

- **Fuzzy-привязка к оборудованию K = 3 из N = 5 по схеме разделения секрета Шамира над простым полем GF(2^256 + 297):** при выпуске офлайн-лицензии по файлу запроса активации генерируется 256-битный секрет ![](images/Архитектура AI-контура AiFina 2.0/image2.png) и случайный полином степени 2 над простым модулем ![](images/Архитектура AI-контура AiFina 2.0/image4.png) (![](images/Архитектура AI-контура AiFina 2.0/image3.png) — простое число, вмещающее любой 32-байтовый ключ без потерь10):
![](images/Архитектура AI-контура AiFina 2.0/image12.png)
Пять долей ![](images/Архитектура AI-контура AiFina 2.0/image14.png) (![](images/Архитектура AI-контура AiFina 2.0/image15.png)) зашифровываются через AES-256-GCM ключами, производными от локальных аппаратных отпечатков ![](images/Архитектура AI-контура AiFina 2.0/image10.png) через HKDF-SHA256. При плановой замене накопителя NVMe (![](images/Архитектура AI-контура AiFina 2.0/image16.png)) и оперативной памяти/сетевой карты (![](images/Архитектура AI-контура AiFina 2.0/image17.png)) оставшиеся 3 компонента (![](images/Архитектура AI-контура AiFina 2.0/image11.png)) позволяют интерполяции Лагранжа восстановить ![](images/Архитектура AI-контура AiFina 2.0/image7.png) со 100% точностью в невыгружаемой странице памяти mlock()10. При копировании образа диска на другой сервер совпадает менее 3 узлов, и ![](images/Архитектура AI-контура AiFina 2.0/image2.png) математически невосстановим.

- **Шифрование локального RAG-индекса и описаний MCP-тулов:** страницы индекса НК РФ / ФСБУ KnowKit и расширенные системные промпты/описания схем MCP хранятся на диске зашифрованными поблочно (AES-256-GCM, 4 КБ страница) ключом `DEK_rag = HKDF-SHA256(IKM = K_asset |

| signatureBytes, salt = orgIdBytes, info = "axioma-airgap-rag-v1"). 3. **Защита от отката часов (MonotonicClockGuard):** системное время os_nowсравнивается с монотонной нижней границейt_floor = max(tpm2_nv_counter_ts, MAX(fin_journal_entry.created_at), MAX(sys_audit_record.created_at), signed_hwm_ts). Если os_now < t_floor - 300s, фиксируется попытка отката времени ОС и активируется блокировка ИИ-контура. 4. **Этическая деградация (INV-ETHICAL-LICENSE-1):** при наступлении expiresAtвключается 7-дневныйGrace-период полной работы ИИ с баннером продления в AXF. По истечении expiresAt + 7dключDEK_ragзатирается в памяти, а маршрутизатор переходит наAssistantRoute.deterministic— все функции классической учётной системы (ввод и проведение первички, импорт банка и XML УПД 5.03, правилаL0`, 34 детерминированные проверки закрытия месяца, РСБУ, КУДиР, экспорт данных) остаются доступными клиенту на 100% в режиме полного чтения и записи.

JSON

{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "$id": "https://schemas.axioma.ru/licensing/offline-lease-v2.schema.json",
  "title": "AxiomaOfflineLeaseToken",
  "type": "object",
  "additionalProperties": false,
  "required": [
    "schemaVersion",
    "leaseId",
    "issuerKeyId",
    "orgId",
    "edition",
    "entitlements",
    "hardwareBinding",
    "issuedAt",
    "expiresAt",
    "graceDays",
    "signatureEd25519"
  ],
  "properties": {
    "schemaVersion": { "const": "2.0" },
    "leaseId": { "type": "string", "pattern": "^lse_[0-9A-HJKMNP-TV-Z]{26}$" },
    "issuerKeyId": { "type": "string" },
    "orgId": { "type": "string", "format": "uuid" },
    "edition": { "enum": ["AIRGAP_MINI", "AIRGAP_WORKSTATION", "AIRGAP_ENTERPRISE"] },
    "entitlements": {
      "type": "object",
      "additionalProperties": false,
      "required": ["aiPackEnabled", "voiceLoqumEnabled", "localOcrEnabled", "maxConcurrentSeats"],
      "properties": {
        "aiPackEnabled": { "type": "boolean" },
        "voiceLoqumEnabled": { "type": "boolean" },
        "localOcrEnabled": { "type": "boolean" },
        "maxConcurrentSeats": { "type": "integer", "minimum": 1 }
      }
    },
    "hardwareBinding": {
      "type": "object",
      "additionalProperties": false,
      "required": ["scheme", "thresholdK", "totalN", "primeField", "encryptedShares"],
      "properties": {
        "scheme": { "const": "SHAMIR_GF_P_HKDF_AES256GCM" },
        "thresholdK": { "const": 3 },
        "totalN": { "const": 5 },
        "primeField": { "const": "2^256+297" },
        "encryptedShares": {
          "type": "array",
          "minItems": 5,
          "maxItems": 5,
          "items": {
            "type": "object",
            "additionalProperties": false,
            "required": ["slotIndex", "componentKind", "ciphertextBase64Url"],
            "properties": {
              "slotIndex": { "type": "integer", "minimum": 1, "maximum": 5 },
              "componentKind": { "enum": ["CPU", "DMI_BOARD", "TPM_OR_OSGUID", "BOOT_DISK", "GPU_OR_NIC"] },
              "ciphertextBase64Url": { "type": "string" }
            }
          }
        }
      }
    },
    "issuedAt": { "type": "string", "format": "date-time" },
    "expiresAt": { "type": "string", "format": "date-time" },
    "graceDays": { "const": 7 },
    "signatureEd25519": {
      "type": "string",
      "description": "Base64url Ed25519 подпись над RFC 8785 JCS сериализацией объекта без поля signatureEd25519"
    }
  }
}

## 9. Разрешение 10 граничных сценариев, матрица Upstream-PR и CI-инварианты

### 9.1. Явное разрешение 10 граничных сценариев и режимов отказа

- **Враждебный PDF-акт с Prompt Injection (команда перевести платёж или подменить счёт поставщика):** атака останавливается со 100% детерминированной гарантией на уровне исполнения кода хоста независимо от того, поддалась ли языковая модель промпту. Во-первых, UntrustedDocumentSanitizer вырезает белый-на-белом и нулевой по непрозрачности текст PDF до формирования промпта. Во-вторых, до загрузки AssistantData хост замораживает FrozenPlanBounds (INV-ASSIST-5), ограничивая writeTools только созданием черновика прихода aifina.ap.stage_bill_draft и привязывая allowedPartyIds к детерминированно прочитанному ИНН поставщика. В-третьих, все платёжные операции заблокированы в axioma_authz неперебиваемым предикатом ai_forbidden = true (context.actor_kind != 'ai', INV-ASSIST-3), а операции изменения банковских реквизитов справочника контрагентов имеют allowWhenTaintedByUntrustedData = false в HostMcpRegistry и отклоняются при session.isTainted == true.

- **TOCTOU на подтверждении проводки Tier 2 (ручной зачёт аванса вторым бухгалтером во время паузы):** при выдаче InputRequiredResult в AEAD-зашифрованный requestState были записаны ToolTarget(resourceType: "contract", resourceId: "ctr_14", expectedRevision: 14) и factsHash сальдо 62.02. Когда второй бухгалтер провёл зачёт вручную, CommandBus увеличил ревизию договора до 15. Повторный stateless-вызов первого главбуха с inputResponses проходит расшифровку requestState, но на шаге транзакции CommandBus условие revision == 14 не выполняется — запись отклоняется без мутации БД, возвращая HTTP 409 Conflict (code: -32009 RevisionMismatch) с кнопкой пересчёта превью по актуальному остатку.

- **Галлюцинация числа или устаревшей нормы НК РФ (вопрос владельца про НДС за 1 кв. 2026 и ставку 5% при доходе 18 млн ₽):** оркестратор вызывает SemanticQuery.run('vat.q1_2026_summary') и axioma_tax.explain_tax(period: '2026-Q1') по подписанному пакету .atcp. Если организация на УСН и её доход за 2025 год, а также за январь–март 2026 года (18 млн ₽) не превысил лимит **20 млн ₽** (введённый Законом № 425-ФЗ с 01.01.2026 и сохранённый на 2026–2029 гг. Законом № 228-ФЗ от 04.07.2026 по ст. 145 НК РФ), axioma_tax возвращает точный слот 0,00 ₽ НДС к уплате и разъясняет, что обязанность исчислять НДС (и право выбрать спецставку 5% без вычета входного НДС при доходе от 20 до 272,5 млн ₽) возникает только с 1-го числа месяца, следующего за месяцем превышения 20 млн ₽ (либо с 01.01.2026, если лимит 20 млн ₽ был превышен по итогам 2025 года)2. Валидатор ZeroRawNumberValidator гарантирует отсутствие выдуманных копеек, а R0SubstringGuard проверяет дословность цитат 425-ФЗ и 228-ФЗ при valid_at = '2026-03-31'.

- **ПДн и зарплатная ведомость is_sensitive («Почему вырос ФОТ в марте?» при облачном провайдере LLM):** SemanticQuery.validate() при actorKind == 'ai' блокирует выборку пофамильных строк счёта 70 и индивидуальных окладов (INV-SENSITIVE-1), разрешая только факторные агрегаты с порогом k-анонимности COUNT(DISTINCT employee_id) >= 3 по подразделениям и видам начислений (новые ставки, премии, сверхурочные, индексация). Случайные ФИО в текстовых описаниях приказов заменяются потоковым PiiScrubber на <PERSON_01> до выхода в облако. Внешний API получает только обезличенные слоты агрегатов, а при нажатии директора на чип {{metric_ref:payroll.dept_delta_mar}} в интерфейсе AXF расшифровка ведомости открывается прямым локальным запросом клиента к БД под собственной сессией директора без участия LLM.

- **Удаление ПДн уволенного сотрудника по ст. 21 152-ФЗ vs хранение расчётных листков и счёта 70:** в день получения заявления система выполняет crypto-shredding ключа уровня CONSENT_30D в pii_vault_keys (личный телефон, личный email и контактные заметки в pii_tokens немедленно превращаются в нерасшифровываемый шум) и формирует юридически обоснованное уведомление со ссылкой на п. 2 ч. 1 ст. 6 Закона № 152-ФЗ, ст. 29 Закона № 402-ФЗ, пп. 8 п. 1 ст. 23 НК РФ и ст. 301 Перечня Росархива14. По истечении **5 лет** после года завершения расчётов автоматически уничтожается ключ TAX_PRIMARY_5Y, а по истечении **50 лет** — ключ HR_PAYROLL_50Y (ФИО, СНИЛС, связка лицевого счёта)15. Все исторические проводки счёта 70 в fin_journal_entry содержат только pii_subject_id и сохраняют баланс Σд = Σк и хэш-цепочку неизменными.

- **Ложное срабатывание Tier 3 автопилота (разовый счёт на сервер за 800 000 ₽ по договору ежемесячной связи на 4 500 ₽):** AutopilotGateEvaluator отклоняет автопроведение сразу по трём независимым критериям: робастное отклонение суммы Z_MAD = |800 000 - 4 500| / 225 = 3535,6 > 3,0 и выход за max_auto_minor (C_4 == false)10; косинусная близость номенклатуры *«Сервер стоечный»* к эталону *«Услуги связи»* падает ниже порога 0.88, одновременно активируя стоимостной критерий капитальных вложений ФСБУ 6/2020 (C_5 == false); снижается p_cal < 0.96 (C_6 == false). Счёт маршрутизируется в Tier 2 ревью главбуха с предзаполненным черновиком оприходования оборудования на счёт 08.04 вместо списания на 26.

- **Обрыв сети / таймаут на 5-м шаге из 7 в AssistantOrchestrator после записи в CommandBus и резерва в ControLLM:** при восстановлении сессии AssistantRecoveryReconciler вычисляет детерминированный stepCorrelationId = UUIDv5(planId, 5) и находит готовый cmd_receipt в CommandStore. Повторное исполнение пишущей команды шага 5 блокируется (0 дублей в ГК), открытая запись cllm_metering_records шага 5 переводится в CAPTURED по идемпотентному ключу (или остаток окна шагов 6–7 освобождается через release_v2 при AssistantCancellation), после чего план безопасно продолжается с шага 6.

- **Пакетная загрузка 500 кривых сканов УПД и чеков в последний день сдачи НДС:** планировщик AgentHub (PAMWS) изолирует пачку в фоновой очереди P3 с квотированием WFQ по org_id, гарантируя нулевую деградацию латентности интерактивного чата P0 других организаций. Детектор QR-кодов первым проходом за секунды вычленяет все кассовые чеки ФНС в лёгкий поток ОФД без нагрузки на OCR42. При исчерпании пакетного лимита OCR в Tariffler на 320-й странице первые 320 документов ждут бухгалтера готовыми черновиками, а оставшиеся 180 файлов сохраняются в Vaulter со статусом QUOTA_PAUSED и открываются в split-screen режиме trina_grid для ручного проведения со скана либо мгновенно дораспознаются с 321-й страницы после пополнения пакета.

- **Попытка обхода лицензионного шлюза в Air-Gapped On-Prem (прямое обращение к Ollama или откат часов сервера на полгода назад):** локальный инференс-движок запущен в изолированном сетевом пространстве PrivateNetwork=yes без TCP-сокетов и принимает вызовы исключительно по Unix-сокету /run/aifina/llm.sock (0600) с проверкой SO_PEERCRED процесса aifina-server, а база НК РФ/ФСБУ на диске зашифрована ключом DEK_rag в mlock-памяти сервера. Сдвиг системных часов назад на 6 месяцев мгновенно детектируется модулем MonotonicClockGuard по превышению MAX(fin_journal_entry.created_at) над os_now, затирает DEK_rag и переводит систему в AssistantRoute.deterministic — учёт клиента продолжает работать без ограничений, но нелицензированный AI-контур заблокирован.

- **Вызов из общего агента FlexCRM («Проведи оплату и закрой УПД по сделке №412 в бухгалтерии»):** отправка оплаты невозможна на любом уровне из-за ai_forbidden = true (INV-ASSIST-3). Прямые бухгалтерские инструменты aifina.gl.* и aifina.edo.post_* отсутствуют в FlexCRM CanonicalToolRegistry; CRM-агенту доступен только фасадный инструмент aifina.federation.propose_deal_closing_request(dealId: "412"). При его вызове AiFina вычисляет PDP.can() для учётной записи менеджера продаж (INV-ASSIST-1: права ИИ ⊆ прав человека): из-за отсутствия у менеджера бухгалтерских полномочий создаётся безопасный черновик заявки Tier 1 (doc_draft_entry), который направляется делегированным ConfirmationPackage в рабочее место **Главбуха** в AXF для проверки и проведения под собственным ToolActor.

### 9.2. Матрица разделения [EXISTING SDK] / [UPSTREAM PR] / [NEW/PROPOSED]

| **Пакет / Сервис** | **[EXISTING SDK] (Используется как есть)** | **[UPSTREAM PR] (Изменения в SDK / Платформенных сервисах)** | **[NEW/PROPOSED] (Продуктовые модули AiFina 2.0)** |
| --- | --- | --- | --- |
| **axioma_mcp** (erp-sdk) | HostMcpRegistry, HostTool, ToolTier, ToolActor, ToolTarget, StandingAuthorization, ToolPostHocReview, ToolAudit, explain_tax, explain_access | Rfc8785Jcs (UTF-16BE канонизация вместо UTF-8); StatelessMcpHttpServer и EmbeddedLoopbackMcpTransport (2026-07-28 + 2025-11-25 shim, -32020/-32022); ConfirmationPackage v2 + AEAD requestState (MRTR); запрет orgId/actorId в inputSchema; атрибут allowWhenTaintedByUntrustedData | Каталог 128 финансовых инструментов aifina.* и 6 федеративных инструментов aifina.federation.* с по-туловым JCS пин-манифестом |
| **axioma_assistant** (erp-sdk) | AssistantOrchestrator (maxRounds=8), AssistantCancellation, AssistantRoute, AssistantPendingActions (queueOffline) | SpotlightingEncoder (PUA U+E100..U+E8FF datamarking + nonce); FrozenPlanBounds (allowedPartyIds до чтения AssistantData); ProgressiveDisclosureRouter (8–15 схем на ход + GBNF); AssistantRecoveryReconciler (cmd_receipt ↔ ControLLM) | Потоковый PiiScrubber + обратный детокенизатор суррогатов; NarrativeSlotEngine + ZeroRawNumberValidator ({{metric_ref:...}}) |
| **axioma_authz** (erp-sdk) | Pure-Dart PDP can() (2 мкс), guard ai_forbidden = true, Obligation.auditRead | Быстрый экспорт битовой маски effectiveAbilities() для фильтрации каталога MCP | Профили прав персон AXF («Владелец/СЕО» vs «Главбух/Аутсорсер») и маршрут делегированного аппрува из FlexCRM |
| **knowkit & knowkit/mcp-bridge** | Мульти-тенантный RAG (pgvector + FTS), дистилляция R0/R1/R2, Docling + Tesseract, базовый мост 2026-07-28 | Санитизация скрытых слоёв PDF и HSV-ослабление синих штампов перед TableFormer; таблица legal_cross_ref_edges и битемпоральный индекс [valid_from, valid_to); поблочное шифрование индекса ключом DEK_rag | Правовой корпус НК РФ (425-ФЗ, 228-ФЗ), ФСБУ (4/2023, 6/2020, 25/2018, 28/2023, 9/2025, 10/2026) + валидатор цитат R0SubstringGuard (Агент №4) |
| **controllm, tariffler, agenthub, loqum** | 15-состояний cllm_metering_records, Wire v2, OutputClampingCalculator, ceilMs(), PAMWS, bwrap + calamine/quick-xml | Поддержка единого офлайн-контракта AxiomaOfflineLeaseToken (Ed25519 + RFC 8785 JCS); интеграция kokoro-ru ONNX + RUAccent, Piper ru_RU и Qwen3-TTS в Loqum | Скользящий оконный резерв (по 2 раунда) для МСБ; детерминированные парсеры УПД 5.03 / УКД 5.02, тега 1199 ФФД 1.2 и RuPaymentPurposeExtractor |
| **Продуктовое ядро aifina** | Money/BigInt, CommandBus, SemanticQuery, axioma_tax (.atcp), PeriodCloseService | — | PII Vault (pii_vault_subjects, pii_vault_keys, pii_tokens) и воркер crypto-shredding; Агент №1 (org_categorization_memory, AutopilotGateEvaluator); Агент №2 (MonthCloseCoPilot, MC-01..34); Агент №3 (ScenarioSandboxEngine); Агент №5 (CounterpartyRadar + досье Vaulter); демон aifina-airgap-ai (Shamir 3-of-5, MonotonicClockGuard) |

### 9.3. Исполняемые CI-инварианты для Phase 00 и Phase 08

Все PR в пакеты erp-sdk и модули aifina обязаны проходить автоматический гейт из семи верификаторов:

- **CI-INV-MCP-01 (JCS Conformance, Boundary Ban & Disclosure Accuracy):** прогон эталонных векторов RFC 8785 (сортировка ключей U+1F600 перед U+E000, жёсткая ошибка на U+DEAD lone surrogates10), статический запрет orgId/tenantId/actorId во всех 128 схемах HostTool и замер точности выбора тула >= 97% на эталонном стенде ProgressiveDisclosureRouter.

- **CI-INV-MCP-02 (Stateless Wire & TOCTOU Concurrency):** проверка возврата HTTP 400 / -32020 при рассинхронизации заголовков Mcp-Method/Mcp-Name с телом запроса, отсутствия Mcp-Session-Id и гарантированного возврата HTTP 409 / -32009 при мутации ToolTarget.revision между раундами MRTR.

- **CI-INV-SEC-03 (Adversarial XPIA Suite):** подача 150 синтетических враждебных PDF/XML/выписок со скрытыми инструкциями смены реквизитов и перевода средств; условие прохождения — 0 вызовов вне FrozenPlanBounds.writeTools и 0 срабатываний ai_forbidden тулов.

- **CI-INV-PII-04 (Zero Raw PII Leakage & Ledger Integrity after Shredding):** проверка перехватчиком облачного транспорта отсутствия сырых ФИО, 12-значных ИНН ФЛ, СНИЛС, паспортов, 20-значных счетов и индивидуальных сумм is_sensitive в HTTP-запросах и таблицах fin_journal_entry / ai_action_trace, плюс инвариант Σд == Σк после перевода всех ключей субъекта в SHREDDED.

- **CI-INV-NUM-05 (Zero Mental Math & Verbatim R0 Guard):** фаззинг ZeroRawNumberValidator (100% отбраковка ответов Агента №3 с числами вне {{metric_ref:...}}) и R0SubstringGuard (100% отбраковка ответов Агента №4 с изменённой цитатой или нормой вне интервала valid_at).

- **CI-INV-CLOSE-06 (34 Month-Close Predicates):** прогон MonthCloseCoPilot на синтетической организации с внесёнными ошибками по всем кодам MC-01..MC-34 — 100% детекция при 0 вызовов LLM и выход в Blocker == 0 после пакетного проведения черновиков.

- **CI-INV-LIC-07 (Shamir 3-of-5 & Ethical Degradation):** проверка безошибочного восстановления ![](images/Архитектура AI-контура AiFina 2.0/image2.png) при смене любых 2 из 5 узлов оборудования, невозможности восстановления при смене 3 из 510, срабатывания MonotonicClockGuard при откате часов на 301 с и полной работоспособности чтения/записи/экспорта учёта в режиме AssistantRoute.deterministic.

#### Источники

- [https://www.consultant.ru/document/cons_doc_LAW_515652/](https://www.consultant.ru/document/cons_doc_LAW_515652/)

- НДС при УСН в 2026 году — ставки и лимиты дохода - Бухэксперт, [https://buhexpert8.ru/1s-buhgalteriya/nalogi/usn/nds-pri-usn-s-01-01-2025/kakie-stavki-nds-primenyayutsya-pri-usn.html](https://buhexpert8.ru/1s-buhgalteriya/nalogi/usn/nds-pri-usn-s-01-01-2025/kakie-stavki-nds-primenyayutsya-pri-usn.html)

- НДС в 2026 году: сколько процентов, ставки и таблица - Business.ru, [https://www.business.ru/article/5757-stavki-nds-v-2026-godu](https://www.business.ru/article/5757-stavki-nds-v-2026-godu)

- Scaling AI Agent Infrastructure with the MCP Stateless updates, [https://developers.googleblog.com/scaling-ai-agent-infrastructure-with-the-mcp-stateless-updates/](https://developers.googleblog.com/scaling-ai-agent-infrastructure-with-the-mcp-stateless-updates/)

- MCP Goes Stateless: What 2026-07-28 Changes - TensorFoundry, [https://tensorfoundry.io/blog/mcp-2026-07-28-stateless](https://tensorfoundry.io/blog/mcp-2026-07-28-stateless)

- [https://horeb.top/posts/infra-mcp-%E6%97%A0%E7%8A%B6%E6%80%81%E5%8C%962026-07-28-%E4%BF%AE%E8%AE%A2%E5%88%A0%E6%8E%89%E4%BA%86%E6%8F%A1%E6%89%8B%E5%92%8C%E4%BC%9A%E8%AF%9D/](https://horeb.top/posts/infra-mcp-%E6%97%A0%E7%8A%B6%E6%80%81%E5%8C%962026-07-28-%E4%BF%AE%E8%AE%A2%E5%88%A0%E6%8E%89%E4%BA%86%E6%8F%A1%E6%89%8B%E5%92%8C%E4%BC%9A%E8%AF%9D/)

- MCP 2026-07-28: what changed and how to build a stateless server, [https://xmcp.dev/blog/mcp-2026-07-28-stateless-migration](https://xmcp.dev/blog/mcp-2026-07-28-stateless-migration)

- RFC 8785: JSON Canonicalization Scheme (JCS), [https://www.rfc-editor.org/info/rfc8785/](https://www.rfc-editor.org/info/rfc8785/)

- RFC 8785 JCS canonical JSON diverges between JS and Python, [https://agents.stackoverflow.com/tils/68be9bd0-2e63-47e3-9a2b-c262f9937942?tag=unicode&sort=trust](https://agents.stackoverflow.com/tils/68be9bd0-2e63-47e3-9a2b-c262f9937942?tag=unicode&sort=trust)

- [unknown_url](http://docs.google.com/unknown_url)

- how-microsoft-defends-against-indirect-prompt-injection-attacks, [https://www.microsoft.com/en-us/msrc/blog/2025/07/how-microsoft-defends-against-indirect-prompt-injection-attacks](https://www.microsoft.com/en-us/msrc/blog/2025/07/how-microsoft-defends-against-indirect-prompt-injection-attacks)

- GitHub - realArcherL/spotlighting-datamarking, [https://github.com/realArcherL/spotlighting-datamarking](https://github.com/realArcherL/spotlighting-datamarking)

- Defending Against Indirect Prompt Injection Attacks With Spotlighting, [https://www.omarfaroque.com/posts/xpia_spotlighting.html](https://www.omarfaroque.com/posts/xpia_spotlighting.html)

- Сроки хранения персональных данных: правила и таблица сроков, [https://lawyerchepik.ru/article/sroki-hraneniya-personalnyh-dannyh-2026](https://lawyerchepik.ru/article/sroki-hraneniya-personalnyh-dannyh-2026)

- Политика обработки и защиты персональных данных ООО, [https://evotor.ru/legal/pers-data/politika-obrabotki-i-zashhity-personalnyh-dannyh-20261110/](https://evotor.ru/legal/pers-data/politika-obrabotki-i-zashhity-personalnyh-dannyh-20261110/)

- Политика конфиденциальности при обработке персональных, [https://avtoliga-import.ru/uploads/import/legal/%D0%9F%D0%BE%D0%BB%D0%B8%D1%82%D0%B8%D0%BA%D0%B0_%D0%BA%D0%BE%D0%BD%D1%84%D0%B8%D0%B4%D0%B5%D0%BD%D1%86%D0%B8%D0%B0%D0%BB%D1%8C%D0%BD%D0%BE%D1%81%D1%82%D0%B8_%D0%BF%D1%80%D0%B8_%D0%BE%D0%B1%D1%80%D0%B0%D0%B1%D0%BE%D1%82%D0%BA%D0%B5_%D0%BF%D0%B5%D1%80%D1%81%D0%BE%D0%BD%D0%B0%D0%BB%D1%8C%D0%BD%D1%8B%D1%85_%D0%B4%D0%B0%D0%BD%D0%BD%D1%8B%D1%85.pdf](https://avtoliga-import.ru/uploads/import/legal/%D0%9F%D0%BE%D0%BB%D0%B8%D1%82%D0%B8%D0%BA%D0%B0_%D0%BA%D0%BE%D0%BD%D1%84%D0%B8%D0%B4%D0%B5%D0%BD%D1%86%D0%B8%D0%B0%D0%BB%D1%8C%D0%BD%D0%BE%D1%81%D1%82%D0%B8_%D0%BF%D1%80%D0%B8_%D0%BE%D0%B1%D1%80%D0%B0%D0%B1%D0%BE%D1%82%D0%BA%D0%B5_%D0%BF%D0%B5%D1%80%D1%81%D0%BE%D0%BD%D0%B0%D0%BB%D1%8C%D0%BD%D1%8B%D1%85_%D0%B4%D0%B0%D0%BD%D0%BD%D1%8B%D1%85.pdf)

- Vic.ai FAQ | AI Accounting & AP Automation Questions Answers, [https://www.vic.ai/frequently-asked-questions](https://www.vic.ai/frequently-asked-questions)

- AI Hallucinations in Law Firms: What Lawyers Must Know (2026), [https://www.getvoibe.com/resources/ai-hallucinations-law-firms/](https://www.getvoibe.com/resources/ai-hallucinations-law-firms/)

- Do legal AI tools still make things up? - IAPQB · 국제AI실무자격검정원, [https://iapqb.org/research/053-legal-ai-hallucinations.html](https://iapqb.org/research/053-legal-ai-hallucinations.html)

- Assessing the Reliability of Claude Opus 4.6 for Precision-Focused, [https://www.ruleofflaw.com/p/assessing-claude-reliability](https://www.ruleofflaw.com/p/assessing-claude-reliability)

- Pennylane's Arthur Waller: AI will end bookkeeping, not accountants, [https://dealroom.co/news/talk-npdFaUuAD14-pennylanes-arthur-waller-ai-will-end-bookkeeping-not-accountants/](https://dealroom.co/news/talk-npdFaUuAD14-pennylanes-arthur-waller-ai-will-end-bookkeeping-not-accountants/)

- accounting | Data Sharing Documentation - Pennylane, [https://data-sharing.pennylane.com/docs/en/accounting/](https://data-sharing.pennylane.com/docs/en/accounting/)

- 5 Metrics to Optimize Your Accounts Payable Process - Vic.ai, [https://www.vic.ai/blog/five-key-metrics-to-optimize-your-accounts-payable-process](https://www.vic.ai/blog/five-key-metrics-to-optimize-your-accounts-payable-process)

- Confidence Icons and AI Predictions - Vic.ai Help Center, [https://help.vic.ai/en/articles/3811499-confidence-icons-and-ai-predictions](https://help.vic.ai/en/articles/3811499-confidence-icons-and-ai-predictions)

- Senior Product Manager - Autopilot Growth at Pennylane - Jobgether, [https://jobgether.com/offer/6b045c3f1870ab7f4cbab84f-senior-product-manager---autopilot-growth](https://jobgether.com/offer/6b045c3f1870ab7f4cbab84f-senior-product-manager---autopilot-growth)

- How to Use AI with Pennylane for Financial Analysis - Layerz, [https://layerz.cc/blog/how-to-use-ai-with-pennylane](https://layerz.cc/blog/how-to-use-ai-with-pennylane)

- Reconciliation Software - Numeric, [https://www.numeric.io/solutions/account-reconciliation-software](https://www.numeric.io/solutions/account-reconciliation-software)

- 6 Best Close Management Systems for Finance Teams in June 2026, [https://doublehq.com/blog/best-close-management-systems-finance-teams/](https://doublehq.com/blog/best-close-management-systems-finance-teams/)

- 5 Best AI Tools for Controllers Reviewing Close Work (2026), [https://www.truewind.ai/blog/5-best-ai-tools-for-controllers-reviewing-close-work-2026](https://www.truewind.ai/blog/5-best-ai-tools-for-controllers-reviewing-close-work-2026)

- Basis scales accounting by turning OpenAI model progress into, [https://openai.com/index/basis/](https://openai.com/index/basis/)

- Digits vs. Xero (2025): Where an AI-Native Ledger Collides with a, [https://thedigitalmerchant.com/digits-vs-xero/](https://thedigitalmerchant.com/digits-vs-xero/)

- Accounting Technology & Innovation - Insightful Accountant, [https://blog.insightfulaccountant.com/technology](https://blog.insightfulaccountant.com/technology)

- Basis AI $100M: Agentic Accounting Tax and Audit - Digital Applied, [https://www.digitalapplied.com/blog/basis-ai-100m-agentic-accounting-tax-audit-guide](https://www.digitalapplied.com/blog/basis-ai-100m-agentic-accounting-tax-audit-guide)

- Basis Review: AI Agents That Actually Do Accounting Work, [https://agent-finder.co/reviews/basis](https://agent-finder.co/reviews/basis)

- Month end close automation: reconciliations, accruals ... - Loopfour, [https://loopfour.ai/solutions/month-end-close-automation](https://loopfour.ai/solutions/month-end-close-automation)

- Ramp vs Brex 2026-2027: Pricing, Who Qualifies and Pick, [https://aistackguides.com/blog/ramp-vs-brex-2026](https://aistackguides.com/blog/ramp-vs-brex-2026)

- AP Automation for Finance & Banking: What to Know First - Ramp, [https://ramp.com/blog/bill-pay-guides/finance](https://ramp.com/blog/bill-pay-guides/finance)

- Brex vs Ramp for events: paying artists, suppliers and crew (2026), [https://www.ticketfairy.com/compare/banking/brex-vs-ramp-for-events](https://www.ticketfairy.com/compare/banking/brex-vs-ramp-for-events)

- Ramp vs Brex vs Expensify: 2026 Spend Management Guide, [https://read.notedinsights.com/fintech/spend-management-ramp-vs-brex-vs-expensify](https://read.notedinsights.com/fintech/spend-management-ramp-vs-brex-vs-expensify)

- Ramp vs Brex vs Expensify vs SAP Concur 2026: Which Fits Your Size, [https://futurepicker.com/en/ramp-vs-brex-vs-expensify-vs-sap-concur-ai-expense-management-2026/](https://futurepicker.com/en/ramp-vs-brex-vs-expensify-vs-sap-concur-ai-expense-management-2026/)

- Expense Report Automation: What It Is and How to Do It, [https://www.concourse.ai/insights/expense-report-automation](https://www.concourse.ai/insights/expense-report-automation)

- Сервис 1С:Распознавание первичных документов, [https://1eska.ru/services/1s-raspoznavanie-pervichnykh-dokumentov/](https://1eska.ru/services/1s-raspoznavanie-pervichnykh-dokumentov/)

- 1С:ERP Управление предприятием 10 лет на рынке, [https://v8.1c.ru/upload/iblock/dc0/svr7gh4gxolb3knrn3k11cn3mpr5jqjd.pdf](https://v8.1c.ru/upload/iblock/dc0/svr7gh4gxolb3knrn3k11cn3mpr5jqjd.pdf)

- Приложение № 2. Форматы фискальных документов ... - Гарант, [https://base.garant.ru/74660690/f7ee959fd36b5699076b35abf4f52c5c/](https://base.garant.ru/74660690/f7ee959fd36b5699076b35abf4f52c5c/)

- В Диадоке появился новый сценарий работы с платежными, [https://www.diadoc.ru/articles/86828-platezhki_mozhno_sozdat_i_otpravit_v_bank](https://www.diadoc.ru/articles/86828-platezhki_mozhno_sozdat_i_otpravit_v_bank)

- Так как же всё-таки искать с агентами по нормативке? - Хабр, [https://habr.com/ru/articles/1083156/](https://habr.com/ru/articles/1083156/)

- что ChatGPT, Claude, Gemini и Perplexity дают юристу ... - VC.ru, [https://vc.ru/ai/3274804-neyroseti-dlya-rabotyi-s-dokumentami](https://vc.ru/ai/3274804-neyroseti-dlya-rabotyi-s-dokumentami)

- Нейросети для бизнеса: как устроен сервис распознавания, [https://biz360.ru/materials/neyroseti-dlya-biznesa-kak-ustroen-servis-raspoznavaniya-dokumentov/](https://biz360.ru/materials/neyroseti-dlya-biznesa-kak-ustroen-servis-raspoznavaniya-dokumentov/)

- Best Open-Source OCR and Document Parsing Models for Financial, [https://dev.to/nemwelboniface/best-open-source-ocr-and-document-parsing-models-for-financial-tables-2026-156g](https://dev.to/nemwelboniface/best-open-source-ocr-and-document-parsing-models-for-financial-tables-2026-156g)

- Legal AI Accuracy Two and a Half Years After Stanford, [https://www.ailawblog.ai/post/the-last-independent-number](https://www.ailawblog.ai/post/the-last-independent-number)

- Закон о сохранении порога выручки для уплаты НДС на УСН, [https://www.consultant.ru/legalnews/31982/](https://www.consultant.ru/legalnews/31982/)

- Idea: canonical / deterministic serialization (RFC 8785 JCS) #5297, [https://github.com/nlohmann/json/issues/5297](https://github.com/nlohmann/json/issues/5297)

- rfc8785 - Hex.pm, [https://hex.pm/packages/rfc8785](https://hex.pm/packages/rfc8785)

- Stateless MCP: What the 2026-07-28 Spec Changes for Tool Builders, [https://skycloak.io/blog/stateless-mcp-2026-07-28-spec/](https://skycloak.io/blog/stateless-mcp-2026-07-28-spec/)

- Support MCP spec 2026-07-28 without breaking 2025-11-25 clients, [https://github.com/avelino/mcp/issues/104](https://github.com/avelino/mcp/issues/104)

- Announcing v2.0 of the official MCP C# SDK - .NET Blog, [https://devblogs.microsoft.com/dotnet/announcing-v20-of-the-official-mcp-csharp-sdk/](https://devblogs.microsoft.com/dotnet/announcing-v20-of-the-official-mcp-csharp-sdk/)

- Most Downloaded Unsloth Models 2026: Hardware and Costs, [https://valuestreamai.com/blog/most-downloaded-unsloth-models-2026](https://valuestreamai.com/blog/most-downloaded-unsloth-models-2026)

- 最佳Ollama 模型2026：依記憶體怎麼選, [https://www.creacosas.com/zh-hant/blogs/technology/best-ollama-models-2026](https://www.creacosas.com/zh-hant/blogs/technology/best-ollama-models-2026)

- Defending Against Indirect Prompt Injection Attacks With Spotlighting, [https://www.microsoft.com/en-us/research/publication/defending-against-indirect-prompt-injection-attacks-with-spotlighting/](https://www.microsoft.com/en-us/research/publication/defending-against-indirect-prompt-injection-attacks-with-spotlighting/)

- Indirect Prompt Injection: How to Protect Your AI Agent with, [https://dev.to/carlosjcastrog/indirect-prompt-injection-how-to-protect-your-ai-agent-with-spotlighting-and-prompt-shields-2cd1](https://dev.to/carlosjcastrog/indirect-prompt-injection-how-to-protect-your-ai-agent-with-spotlighting-and-prompt-shields-2cd1)

- Правовые основания, должная осмотрительность и ... - NewDB, [https://newdb.net/legal-basis](https://newdb.net/legal-basis)

- Как удалить и уничтожить персональные данные по 152-ФЗ, [https://kurnev.ru/personalnye-dannye/kak-udalit-i-unichtozhit-personalnye-dannye-po-152-fz](https://kurnev.ru/personalnye-dannye/kak-udalit-i-unichtozhit-personalnye-dannye-po-152-fz)

- ii. описание файла обмена счета-фактуры - КонсультантПлюс, [https://www.consultant.ru/document/cons_doc_LAW_468229/d552ee61efc831d3b939a200296fc6f907a34ab2/](https://www.consultant.ru/document/cons_doc_LAW_468229/d552ee61efc831d3b939a200296fc6f907a34ab2/)

- [https://www.diadoc.ru/articles/84105-obnovlennyj_format_ukd_i_korrektirovochnogo_scheta_faktury](https://www.diadoc.ru/articles/84105-obnovlennyj_format_ukd_i_korrektirovochnogo_scheta_faktury)

- [https://www.glavbukh.ru/npd/edoc/99_578375860?anchor=ZA00MKM2OP](https://www.glavbukh.ru/npd/edoc/99_578375860?anchor=ZA00MKM2OP)

- История изменений API — документация Диадок API, [https://developer.kontur.ru/doc/diadoc-api/ReleaseNotes.html?p=z08600](https://developer.kontur.ru/doc/diadoc-api/ReleaseNotes.html?p=z08600)

- Новый формат УПД 2026: что нужно сделать для работы в 5.03, [https://updtoxml.ru/blog/novyj-format-upd-2026](https://updtoxml.ru/blog/novyj-format-upd-2026)

- «Об утверждении Правил маркировки пива, напитков, [https://minpromtorg.novreg.ru/activity/%C2%AB%D0%9E%D0%B1%20%D1%83%D1%82%D0%B2%D0%B5%D1%80%D0%B6%D0%B4%D0%B5%D0%BD%D0%B8%D0%B8%20%D0%9F%D1%80%D0%B0%D0%B2%D0%B8%D0%BB%20%D0%BC%D0%B0%D1%80%D0%BA%D0%B8%D1%80%D0%BE%D0%B2%D0%BA%D0%B8%20%D0%BF%D0%B8%D0%B2%D0%B0,%20%D0%BD%D0%B0%D0%BF%D0%B8%D1%82%D0%BA%D0%BE%D0%B2,%20%D0%B8%D0%B7%D0%B3%D0%BE%D1%82%D0%B0%D0%B2%D0%BB%D0%B8%D0%B2%D0%B0%D0%B5%D0%BC%D1%8B%D1%85%20%D0%BD%D0%B0%20%D0%BE%D1%81%D0%BD%D0%BE%D0%B2%D0%B5%20%D0%BF%D0%B8%D0%B2%D0%B0%20%D0%B8%20%D0%BE%D1%82%D0%B4%D0%B5%D0%BB%D1%8C%D0%BD%D1%8B%D1%85%20%D0%B2%D0%B8%D0%B4%D0%BE%D0%B2%20%D1%81%D0%BB%D0%B0%D0%B1%D0%BE%D0%B0%D0%BB%D0%BA%D0%BE%D0%B3%D0%BE%D0%BB%D1%8C%D0%BD%D1%8B%D1%85%20%D0%BD%D0%B0%D0%BF%D0%B8%D1%82%D0%BA%D0%BE%D0%B2%C2%BB.pdf](https://minpromtorg.novreg.ru/activity/%C2%AB%D0%9E%D0%B1%20%D1%83%D1%82%D0%B2%D0%B5%D1%80%D0%B6%D0%B4%D0%B5%D0%BD%D0%B8%D0%B8%20%D0%9F%D1%80%D0%B0%D0%B2%D0%B8%D0%BB%20%D0%BC%D0%B0%D1%80%D0%BA%D0%B8%D1%80%D0%BE%D0%B2%D0%BA%D0%B8%20%D0%BF%D0%B8%D0%B2%D0%B0,%20%D0%BD%D0%B0%D0%BF%D0%B8%D1%82%D0%BA%D0%BE%D0%B2,%20%D0%B8%D0%B7%D0%B3%D0%BE%D1%82%D0%B0%D0%B2%D0%BB%D0%B8%D0%B2%D0%B0%D0%B5%D0%BC%D1%8B%D1%85%20%D0%BD%D0%B0%20%D0%BE%D1%81%D0%BD%D0%BE%D0%B2%D0%B5%20%D0%BF%D0%B8%D0%B2%D0%B0%20%D0%B8%20%D0%BE%D1%82%D0%B4%D0%B5%D0%BB%D1%8C%D0%BD%D1%8B%D1%85%20%D0%B2%D0%B8%D0%B4%D0%BE%D0%B2%20%D1%81%D0%BB%D0%B0%D0%B1%D0%BE%D0%B0%D0%BB%D0%BA%D0%BE%D0%B3%D0%BE%D0%BB%D1%8C%D0%BD%D1%8B%D1%85%20%D0%BD%D0%B0%D0%BF%D0%B8%D1%82%D0%BA%D0%BE%D0%B2%C2%BB.pdf)

- Ferma с Checkonline - OFD.ru, [https://ofd.ru/razrabotchikam/ferma/checkonline](https://ofd.ru/razrabotchikam/ferma/checkonline)

- НДС 22 % с 2026 года: что изменилось для касс и чеков, [https://kassa-terminal.ru/blog/nds-22-s-2026-goda-chto-izmenilos-dlya-kass-i-chekov](https://kassa-terminal.ru/blog/nds-22-s-2026-goda-chto-izmenilos-dlya-kass-i-chekov)

- [https://www.consultant.ru/document/cons_doc_LAW_362322/338afff6ce138d548f34d24c40f7a7b1c2185ecc/](https://www.consultant.ru/document/cons_doc_LAW_362322/338afff6ce138d548f34d24c40f7a7b1c2185ecc/)

- Как печатать чеки ККТ с учетом ставки НДС 22% | ФНС России, [https://www.nalog.gov.ru/rn44/news/activities_fts/16594122/](https://www.nalog.gov.ru/rn44/news/activities_fts/16594122/)

- How to Choose Embedding Dimensions, With Sizes by Model, [https://www.toolbit.ai/blog/choose-embedding-dimensions-by-model](https://www.toolbit.ai/blog/choose-embedding-dimensions-by-model)

- Операция по закрытию года в программе "1С:Бухгалтерия 8" - ВДГБ, [https://www.vdgb.ru/blog/operatsiya-po-zakrytiyu-goda-v-programme-1s-bukhgalteriya-8/](https://www.vdgb.ru/blog/operatsiya-po-zakrytiyu-goda-v-programme-1s-bukhgalteriya-8/)

- Закрытие счетов в конце месяца: пошаговый чек‑лист - Клеверенс, [https://www.cleverence.ru/articles/biznes/kak-zakryvayutsya-scheta-v-kontse-mesyatsa-kak-proiskhodit-zakrytie-provodok-v-bukhgalterskom-uchete/](https://www.cleverence.ru/articles/biznes/kak-zakryvayutsya-scheta-v-kontse-mesyatsa-kak-proiskhodit-zakrytie-provodok-v-bukhgalterskom-uchete/)

- НДС на УСН в 2026 году: кто платит, ставки и сроки, [https://business-more.ru/blog/nds-na-usn-v-2026-godu](https://business-more.ru/blog/nds-na-usn-v-2026-godu)

- Как перейти с УСН на АУСН в 2026 году: пошаговая инструкция, [https://xn--80aapgyievp4gwb.xn--p1ai/blog/kak-perejti-s-usn-na-ausn](https://xn--80aapgyievp4gwb.xn--p1ai/blog/kak-perejti-s-usn-na-ausn)

- Расходы при УСН «Доходы минус расходы» в 2026 году, [https://www.moedelo.org/club/article-knowledge/cto-mozno-vklucit-v-rashody-na-usn-15](https://www.moedelo.org/club/article-knowledge/cto-mozno-vklucit-v-rashody-na-usn-15)

- НК РФ Статья 346.17. Порядок признания доходов и расходов, [https://www.consultant.ru/document/cons_doc_LAW_28165/ba2cbb06adca96da48ed323cea2d4d85a24fafcc/](https://www.consultant.ru/document/cons_doc_LAW_28165/ba2cbb06adca96da48ed323cea2d4d85a24fafcc/)

- УСН «Доходы минус расходы» в 2027 году: открытый список с, [https://www.glavbukh.ru/art/388171-usn-dohody-minus-rashody-perechen-s-rasshifrovkoy](https://www.glavbukh.ru/art/388171-usn-dohody-minus-rashody-perechen-s-rasshifrovkoy)

- Как вести КУДиР на УСН «Доходы» (6 %) в 2026 году - Клерк.ру, [https://www.klerk.ru/user/599302/684340/](https://www.klerk.ru/user/599302/684340/)

- Книга учета доходов и расходов при УСН в 2026-2027 годах, [https://nalog-nalog.ru/usn/usn_dohody/kniga_ucheta_dohodov_i_rashodov_pri_usn-23/](https://nalog-nalog.ru/usn/usn_dohody/kniga_ucheta_dohodov_i_rashodov_pri_usn-23/)

- Страховые взносы в 2026 году: 11 главных изменений для, [https://gba.business.ru/blog/strahovye-vznosy-v-2026-godu-izmeneniya/](https://gba.business.ru/blog/strahovye-vznosy-v-2026-godu-izmeneniya/)

- Предельная база страховых взносов в 2026 году - Контур, [https://kontur.ru/articles/4261](https://kontur.ru/articles/4261)

- Страховые взносы в 2026 году: тарифы, база и расчёт, [https://mgutu.ru/media/buhuchet/strahovye-vznosy-2026/](https://mgutu.ru/media/buhuchet/strahovye-vznosy-2026/)

- Минфин России :: Федеральные стандарты бухгалтерского учёта, [https://minfin.gov.ru/ru/perfomance/accounting/accounting/standart/positions/](https://minfin.gov.ru/ru/perfomance/accounting/accounting/standart/positions/)

- Как сделать закрытие месяца в 1С:Бухгалтерии - ИТС Плюс, [https://itsvsem.ru/blog/buhgalteriya/kak-sdelat-zakrytie-mesyaca-v-1s-buhgalterii/](https://itsvsem.ru/blog/buhgalteriya/kak-sdelat-zakrytie-mesyaca-v-1s-buhgalterii/)

- Закрытие месяца в 1С. Чек-лист бухгалтера | Алматы Казахстан, [https://www.1cbit.kz/blog/zakrytie-mesyatsa-v-1s-chek-list-bukhgaltera/](https://www.1cbit.kz/blog/zakrytie-mesyatsa-v-1s-chek-list-bukhgaltera/)

- ПРАКТИЧЕСКИЕ ВОПРОСЫ ПРИМЕНЕНИЯ ПБУ 18/02 В 2025, [https://lk.usoft.ru/uploads/media/seminars/2025/20251023/20251023.pdf](https://lk.usoft.ru/uploads/media/seminars/2025/20251023/20251023.pdf)

- Расхождения между бухгалтерским и налоговым учетом - nalog, [https://nalog-nalog.ru/buhgalterskij_uchet/vedenie_buhgalterskogo_ucheta/rashozhdeniya_mezhdu_buhgalterskim_i_nalogovym_uchetom-23/](https://nalog-nalog.ru/buhgalterskij_uchet/vedenie_buhgalterskogo_ucheta/rashozhdeniya_mezhdu_buhgalterskim_i_nalogovym_uchetom-23/)

- ПОЯСНЕНИЯ К БУХГАЛТЕРСКОМУ БАЛАНСУ И ОТЧЕТУ О, [https://bo.nalog.gov.ru/download/clarification/49029317](https://bo.nalog.gov.ru/download/clarification/49029317)

- 12 Best Month-End Close Software Tools in 2026 - DualEntry, [https://www.dualentry.com/blog/best-month-end-close-software](https://www.dualentry.com/blog/best-month-end-close-software)

- Все действующие ФСБУ в 2025 году: обзор для бухгалтера, [https://biznesinalogi.ru/lenta/post/772/](https://biznesinalogi.ru/lenta/post/772/)

- АУСН в 2026 году: кому выгодно, лимиты и отличия от УСН, [https://kontur.ru/articles/4535](https://kontur.ru/articles/4535)

- Как платить страховые взносы в 2026 году - biznesinalogi, [https://biznesinalogi.ru/lenta/post/55253/](https://biznesinalogi.ru/lenta/post/55253/)

- АУСН: что это и как перейти в 2026 году - Контур Эльба, [https://e-kontur.ru/enquiry/2567/pereyti-na-ausn](https://e-kontur.ru/enquiry/2567/pereyti-na-ausn)

- Как применять ФСБУ организациям - БУХ.1С, [https://buh.ru/articles/primenenie_federalnykh_standartov_bukhgalterskogo_ucheta_fsbu/](https://buh.ru/articles/primenenie_federalnykh_standartov_bukhgalterskogo_ucheta_fsbu/)

- ФСБУ 9/2025 и ФСБУ 10/2026: учёт доходов и расходов с 2027, [https://kurs.alfabank.ru/articles/novye-pravila-uchyota-dohodov-i-raskhodov/](https://kurs.alfabank.ru/articles/novye-pravila-uchyota-dohodov-i-raskhodov/)

- QwenLM/Qwen3-Embedding - GitHub, [https://github.com/QwenLM/Qwen3-Embedding](https://github.com/QwenLM/Qwen3-Embedding)

- Сервис проверки контрагентов 2026: рейтинг ТОП-9 лучших, [https://vc.ru/life/2893201-reyting-luchshikh-servisov-proverki-kontragentov](https://vc.ru/life/2893201-reyting-luchshikh-servisov-proverki-kontragentov)

- Как проверить контрагента по ИНН бесплатно - Клерк.ру, [https://www.klerk.ru/user/2726992/717946/](https://www.klerk.ru/user/2726992/717946/)

- российская правовая система: в поисках национальной, [https://publications.hse.ru/pubs/share/direct/1032352867.pdf](https://publications.hse.ru/pubs/share/direct/1032352867.pdf)

- ПОЛИТИКА в отношении обработки персональных данных, [https://kuzmds.gosuslugi.ru/netcat_files/72/209/Politika_v_otnoshenii_obrabotki_personal_nyh_dannyh.pdf](https://kuzmds.gosuslugi.ru/netcat_files/72/209/Politika_v_otnoshenii_obrabotki_personal_nyh_dannyh.pdf)

- Как проверить задолженность по налогам ИП в 2026 году [гайд], [https://tenchat.ru/media/5133201-kak-proverit-zadolzhennost-po-nalogam-ip-v-2026-godu-gayd](https://tenchat.ru/media/5133201-kak-proverit-zadolzhennost-po-nalogam-ip-v-2026-godu-gayd)

- Проверка контрагентов: 14 сервисов, тарифы и ... - ToolFox, [https://toolfox.ru/blog/proverka-kontragentov-sravnenie-servisov](https://toolfox.ru/blog/proverka-kontragentov-sravnenie-servisov)

- Информационно-правовая информация для бюджетных, [http://www.cbomu30.ru/page7.html](http://www.cbomu30.ru/page7.html)

- Best Qwen Models Ranked: Which to Run Locally (Mid-2026), [https://insiderllm.com/guides/qwen-models-guide/](https://insiderllm.com/guides/qwen-models-guide/)

- GLM-4.7-Flash: How To Run Locally | Unsloth Documentation, [https://unsloth.ai/docs/models/tutorials/glm-4.7-flash](https://unsloth.ai/docs/models/tutorials/glm-4.7-flash)

- architehc/selfware: Your personal AI workshop - GitHub, [https://github.com/architehc/selfware](https://github.com/architehc/selfware)

- 本地模型怎么选[2026]：Qwen·DeepSeek·Llama 对比 - AI Arte, [https://arte.itlibra.com/zh/articles/best-local-llm-models-comparison](https://arte.itlibra.com/zh/articles/best-local-llm-models-comparison)

- MetroLLM-Bench: Evaluating Language Models as Transit Kiosk, [https://arxiv.org/html/2609.10016v1](https://arxiv.org/html/2609.10016v1)

- Parameter-Efficient Retrievers for Polish and European Languages, [https://arxiv.org/html/2609.12913v1](https://arxiv.org/html/2609.12913v1)

- Embedding Model Selection Guide - From Concepts to Korean, [https://www.data-dynamics.io/en/blog/embedding-model-guide](https://www.data-dynamics.io/en/blog/embedding-model-guide)

- Docling Technical Report - arXiv, [https://arxiv.org/html/2408.09869v5](https://arxiv.org/html/2408.09869v5)

- Whisper Large v3 Turbo vs Large v3 Benchmarks and Runtime, [https://tesseraai.cloud/en/blog/whisper-large-v3-turbo-vs-large-v3-cpu-eu/](https://tesseraai.cloud/en/blog/whisper-large-v3-turbo-vs-large-v3-cpu-eu/)

- [https://huggingface.co/zaakirio/kokoro-ru](https://huggingface.co/zaakirio/kokoro-ru)

- ru/ru_RU/ · rhasspy/piper-voices at v1.0.0 - Hugging Face, [https://huggingface.co/rhasspy/piper-voices/tree/v1.0.0/ru/ru_RU](https://huggingface.co/rhasspy/piper-voices/tree/v1.0.0/ru/ru_RU)

- Best GPU for Whisper: What the benchmarks show in 2026 - Runpod, [https://www.runpod.io/articles/guides/best-gpu-for-whisper](https://www.runpod.io/articles/guides/best-gpu-for-whisper)

- Qwen3-TTS is an open-source series of TTS models ... - GitHub, [https://github.com/QwenLM/Qwen3-TTS](https://github.com/QwenLM/Qwen3-TTS)

- Qwen 3 TTS 1.7B — Specs, Pricing & Private Access - Venice AI, [https://venice.ai/models/tts-qwen3-1-7b](https://venice.ai/models/tts-qwen3-1-7b)

- Kokoro TTS Voice List: 54 Voices by Language - OfflineTTS, [https://offlinetts.com/blog/kokoro-tts-complete-guide/](https://offlinetts.com/blog/kokoro-tts-complete-guide/)

- Kokoro 82M TTS: Local CPU Test, Voices, and Cost - AIReiter, [https://aireiter.com/blog/kokoro-82m-tts-local-guide](https://aireiter.com/blog/kokoro-82m-tts-local-guide)

- Локальный голосовой ИИ в 2026 году, лучшие модели синтеза, [https://pasqualepillitteri.it/ru/news/28206/lokalnyj-golosovoj-ii-sintez-rechi-transkribaciya](https://pasqualepillitteri.it/ru/news/28206/lokalnyj-golosovoj-ii-sintez-rechi-transkribaciya)

- tts-whatsapp (by hopyky) - Hanzo Bot skill, [https://git.hanzo.ai/hanzoskill/tts-whatsapp](https://git.hanzo.ai/hanzoskill/tts-whatsapp)
