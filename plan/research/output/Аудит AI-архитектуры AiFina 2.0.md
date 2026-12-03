# Архитектура AI-Native Бухгалтерии, виртуального Финансового директора и автономного On-Premise AI-контура платформы AiFina 2.0

Настоящая инженерная спецификация задаёт целевую архитектуру AI-контура платформы **AiFina 2.0** по состоянию нормативной и технологической базы на декабрь 2026 года: протокол **Stateless HTTP MCP 2026-07-28**<sup>1</sup>, налоговая реформа РФ по федеральным законам № 425-ФЗ от 28.11.2025, № 104-ФЗ от 25.04.2026 и № 228-ФЗ от 04.07.2026 (базовая ставка НДС 22%, сохранение порога освобождения УСН от НДС на уровне 20 млн ₽, открытый перечень расходов УСН по пп. 45 п. 1 ст. 346.16 НК РФ, отраслевые тарифы страховых взносов МСП и двухступенчатый ИТ-тариф)<sup>3</sup>, формат ЭДО **УПД 5.03** по Приказу ФНС № ЕД-7-26/970@ в ред. № ЕД-7-26/1032@<sup>8</sup> и порядок подтверждения уничтожения ПДн по Приказу Роскомнадзора № 179<sup>10</sup>. Спецификация закрывает архитектурные развилки экосистемы Axioma (C-06, C-16/DF-14, C-21) и обеспечивает единое исполнение инвариантов INV-ASSIST-1..7 во всех трёх контурах развёртывания (Standalone Desktop, Local Server Air-Gap, Cloud SaaS finup.ru).

Пять сквозных проектных решений образуют жёсткий каркас безопасности, точности учёта и юнит-экономики для генерации спецификаций S01..S05:

1.  **Транспорт и канонизация (C-06):** HostMcpRegistry (axioma_mcp) переводится на нативный **Stateless HTTP MCP 2026-07-28** с двусторонним адаптером обратной совместимости 2025-11-25 (DualEraMcpShim), обязательными заголовками Mcp-Method и Mcp-Name, двухфазным подтверждением через MRTR InputRequiredResult (resultType: "input_required") с AEAD-запечатанным ConfirmationPackage v2, канонизацией **RFC 8785 JCS (UTF-16 code units)** и прогрессивным раскрытием каталога из 128 финансовых инструментов до 8–14 релевантных схем на ход<sup>1</sup>.

2.  **Барьер против Indirect Prompt Injection и контур 152-ФЗ (C-16, DF-14):** разбор входящей первички изолируется по архитектуре Dual-LLM / CaMeL (Privileged Planner с заморозкой AssistantPlan.writeTools до чтения данных + лишённый инструментов Quarantined Extractor + Spotlighting с одноразовым CSPRNG nonce)<sup>15</sup>, потоковый декоратор ScrubbingAsyncLlmProvider обратимо токенизирует ПДн перед отправкой в облачные LLM, а выделенный PII Vault с per-subject ключами DEK разрешает коллизию между ст. 21 152-ФЗ и append-only леджером методом crypto-shredding после истечения сроков хранения по ст. 29 402-ФЗ (5 лет), пп. 8 п. 1 ст. 23 НК РФ (5 лет) и п. 295 Приказа Росархива № 236 (6 лет / 50–75 лет)<sup>17</sup>.

3.  **Пять производственных AI-агентов с нулевой свободной арифметикой LLM:** непрерывный матчер Банка/ЭДО/OCR с приватной эпизодической памятью правок организации org_categorization_memory и 8-условным предикатом автопилота Tier 3 (confidence \>= 0,96, N \>= 5); предзакрытийный ревизор AI Month-Close Co-Pilot на 34 формализованных SQL/СКД-инвариантах; AI Финдиректор со слотами {{metric_ref:...}} и эфемерной песочницей ScenarioSandbox; битемпоральный правовой RAG KnowKit + .atcp с дословной верификацией R0-цитат и жёстким abstain<sup>20</sup>; Контрагент-Радар по ст. 54.1 НК РФ с архивацией подписанного PDF-досье в Vaulter на 5 лет<sup>21</sup>.

4.  **Двухфазный биллинг ControLLM Wire v2:** конвертное резервирование budget_preview → reserve_v2 перед запуском плана с частичным возвратом остатка при AssistantCancellation, секундной тарификацией аудио Loqum (ceilMs) и маршрутизацией AgentHub (PAMWS), удерживающей расчётный blended AI COGS активной организации МСБ в проектной модели нагрузки на уровне **205,65 ₽/орг/мес** (при целевом потолке 250 ₽/орг/мес) на действующих тарифах GigaChat и YandexGPT осени 2026 года<sup>22</sup>.

5.  **Автономный aifina-airgap-ai и унификация лицензий (C-21):** отказ от RS256 JWT и 24ч phone-home в пользу единого офлайн-стандарта **Ed25519 + RFC 8785 JCS** с нечёткой привязкой к железу (3 из 5 компонентов machine_id), монотонным анкером времени против отката системных часов, шифрованием RAG-индекса через HKDF-SHA256 и локальным стеком конца 2026 года (Qwen3.5-4B / Qwen3.5-9B / GLM-4.7-Flash + USER-bge-m3 / Qwen3-Embedding-0.6B + Docling + faster-whisper-large-v3-turbo + дуэт Silero v5_ru / Kokoro-82M)<sup>25</sup>.

## 1. SOTA-бенчмарк AI-First бухгалтерских платформ и уроки для AiFina 2.0

Инженерный разбор ведущих мировых и российских решений 2025–2026 годов демонстрирует фундаментальную закономерность: зрелые финансовые платформы используют генеративные и ML-модели исключительно на границе распознавания, сопоставления и текстовой интерпретации, тогда как учётное ядро, расчёт налогов и контроль сходимости субкниг остаются строго детерминированными<sup>30</sup>.

| **Платформа и профиль** | **Архитектура пайплайна и памяти категоризации** | **Калибровка confidence и UX подтверждений (HITL / Autopilot)** | **Защита от галлюцинаций и ошибок в проводках** | **Инженерный вывод и проекция в AiFina 2.0** |
|----|----|----|----|----|
| **Pennylane AI** (Франция; по данным отраслевого трекера newmarketpitch.com — оценка ~\$3,85 млрд после раунда \$205 млн в янв. 2026<sup>33</sup>) | Единая БД для руководителя МСБ и внешнего бухгалтера<sup>35</sup>. По данным блога CEO компании, собственный OCR обрабатывает 200 тыс. счетов/день за средние 5,34 с с базовой точностью 91%, а ML-модели обучаются поверх FEC (истории проводок конкретного досье) для счетов 401/512 в связке с нормализованной базой поставщиков<sup>37</sup>. | Центр управления Autopilot позволяет кабинету включать автоматизацию по каждому досье клиента и сценарию вплоть до сверки НДС (cadrage de TVA)<sup>38</sup>. Выделено отдельное R&D-направление калибровки уверенности и селективной маршрутизации<sup>39</sup> (математическая формула публично не раскрыта). | Внешний MCP-коннектор Pennylane работает строго в режиме чтения с наследованием прав пользователя: ИИ не может изменять/удалять проводки или инициировать платежи<sup>38</sup>. При выгрузке книги во внешнюю LLM без жёсткого маппинга счетов структура P&L дрейфует от сессии к сессии<sup>40</sup>. | Подтверждает архитектуру двуликого AXF поверх единого леджера, разделение глобального справочника ИНН и изолированной org_categorization_memory, запрет ai_forbidden на платежах и фиксированный маппинг СКД 2.0. |
| **Vic.ai** (США/Норвегия, автоматизация AP) | Построчное предсказание поставщика, номера/дат инвойса, счетов ГК и аналитических измерений (Class, Job, Project, Department) с непрерывным дообучением на правках бухгалтеров<sup>41</sup>. | По официальной документации help.vic.ai, каждому полю присваивается оценка 0..1 с шагом 0,01 (Green \> 0,80, Yellow 0,40..0,80, Red \< 0,40) и до 3 кандидатов с авто-позиционированием скана<sup>42</sup>. Порог точности Autopilot заявлен \>= 95%, готовность зависит от объёма счетов и частоты правок<sup>41</sup>. | Разделение утверждения счёта и выпуска платежа, фокусировка внимания ревьюера на полях с жёлтым/красным индикатором<sup>31</sup>. | Задаёт паттерн UI-верификации первички в AXF (подсветка региона на скане + топ-3 гипотезы) и показывает, что порога 0,80 недостаточно для автопроведения: в AiFina для Tier 3 вводится порог \>= 0,96 и серия N \>= 5 без правок. |
| **Numeric & FloQast** (США, Month-End Close; оценка FloQast \$1,6 млрд<sup>34</sup>) | Numeric строит Financial Graph (Sources → Flows → Ledgers → Reports), сохраняя аналитические измерения первичного события, непрерывные мониторы (Transaction Monitors) и авто-сверку субкниг с ГК (subledger tie-out)<sup>44</sup>. FloQast объединяет Close Checklist, 3-way AI Matching, Detect (аномалии ГК) и COSO AI Governance<sup>44</sup>. | Агенты закрытия готовят черновики сверок, журнальных записей (JEs) и проекты Flux-комментариев (MoM/YoY) строго на утверждение (sign-off) финансовому контролёру<sup>44</sup>. | Расхождения субкниг и ГК вычисляются детерминированными правилами; LLM лишь формулирует черновик объяснения поверх проверенных дельт<sup>44</sup>. | Прямой архитектурный ориентир для AI Month-Close Co-Pilot: 3-контурное ядро AiFina сохраняет первичный граф документа, поверх которого исполняются 34 SQL/СКД-предиката и единый пакетный ConfirmationPackage. |
| **Basis & Digits** (США; оценка Basis \$1,15 млрд в февр. 2026, Digits \$565 млн<sup>34</sup>) | Basis строит мульти-агентные рабочие процессы для CPA-фирм с переносом контекста процедур между периодами<sup>48</sup>. Digits продвигает закрытый Autonomous GL для малого бизнеса (в маркетинге заявляет 97,8% точности на \$825 млрд транзакций)<sup>49</sup>. | В Basis аудитор оценивает доказательства и владеет заключением<sup>48</sup>. По данным блога puzzle.io, точность категоризации стартует с 60–80% в первый месяц и достигает 98% только после первого закрытия<sup>50</sup>; независимый тест (dev.to) выявил сбои калибровки на пороге 0,90 (комиссия зарплатного сервиса проведена как зарплата с уверенностью 0,91, 0% recall на займах)<sup>51</sup>. | Независимые обозреватели (tirabassi.com) отмечают риск lock-in в проприетарном леджере Digits при усложнении учёта и переходе к методу начисления<sup>49</sup>. | AiFina 2.0 изначально работает на полном плане счетов РСБУ 94н + ПБУ 18/02 и жёстко блокирует Tier 3 автопилот для займов, капитальных вложений и суммовых выбросов (\> μ + 3σ). |
| **Ramp Intelligence & Brex AI** (США, Spend & AP Control) | Динамическое извлечение строк Contextual OCR + Autocoding (в блоге Ramp заявлена точность 99% на шапке и строках после ~2 закрытых счетов на поставщика), 2-way/3-way сверка с заказами (PO) и приёмкой, проверка 60+ сигналов фрода в AP Agent и маршрутизация Policy Engine<sup>52</sup>. | Умная маршрутизация отклонений (Smart Routing): дубликаты, расхождения цен/количеств и смена банковских реквизитов направляются в очередь исключений без блокировки основного потока<sup>52</sup>. | Инженерный бенчмарк Ramp (builders.ramp.com) оценивает модели при пороге ошибки \<= 1% и выделяет главные точки сбоя LLM: неоднозначность дат и вычисление зависимых итоговых полей<sup>52</sup>. | В AiFina LLM никогда не вычисляет цена × кол-во + НДС: проверка арифметики до 0–1 копейки и детектор смены расчётного счёта исполняются в детерминированном Dart-ядре. |
| **Российский контур** (1С:РПД, Точка / Т-Банк, Диадок, СПС КонсультантПлюс / Гарант AI) | 1С:РПД сопоставляет контрагентов и номенклатуру с базой 1С и сверяет QR-код чека с ФНС<sup>56</sup>. С 01.01.2026 ЭДО перешёл на единый XML УПД 5.03 (ON_NSCHFDOPPR, ставки НДС 22%, 5%, 7%) при сохранении бумажных ТОРГ-12/актов с оттисками печатей<sup>9</sup>. | По пресс-релизу банка «Точка» (май 2026), ИИ-ассистент бухгалтера на базе 60 000 действующих документов и судебной практики «Гаранта» запрашивает уточнения при неточном запросе и позволяет анонимно передать спорный вопрос бухгалтеру-эксперту<sup>20</sup>. | Стэнфордское исследование Dahl et al. (2024) зафиксировало **58–88%** правовых галлюцинаций у базовых LLM (а в отчёте Vals даже специализированные юр-ИИ достигали лишь 78–81% точности)<sup>59</sup>. На нормах РФ сервис spii.consultant.ru (ноябрь 2026) выявляет выдуманные статьи кодексов, несуществующие письма ведомств и отменённые законы<sup>61</sup>; в «Точке» свободная генерация полностью отключена<sup>20</sup>. | Определяет архитектуру Агента №4 (битемпоральный RAG KnowKit + .atcp, отключённая свободная генерация, посимвольная проверка R0-цитаты) и Агента №1 (грамматический парсер НазначениеПлатежа + HSV-фильтрация синих печатей до OCR). |

## 2. Выравнивание axioma_mcp со Stateless MCP 2026-07-28 и Progressive Disclosure

### 2.1. Разрешение конфликта C-06: переход на RFC 8785 JCS (UTF-16) и Stateless HTTP транспорт

В существующем пакете axioma_mcp / axioma_core (erp-sdk) канонизатор CanonicalJson.canonicalize \[EXISTING SDK\] сортирует ключи объектов лексикографически по байтам UTF-8, тогда как knowkit/mcp-bridge, ControLLM и Tariffler используют стандарт **RFC 8785 JSON Canonicalization Scheme (JCS)**<sup>14</sup>. Раздел 3.2.3 RFC 8785 предписывает рекурсивную сортировку неэкранированных имён свойств как массивов **16-битных беззнаковых кодовых единиц UTF-16** без пробелов между токенами и с сериализацией в UTF-8 без BOM<sup>14</sup>. Для символов из верхней части BMP (U+E000..U+FFFF) и символов за пределами BMP (U+10000..U+10FFFF, кодируемых суррогатными парами 0xD800..0xDFFF) порядок UTF-8 и UTF-16 противоположен<sup>64</sup>: так, для ключа "\uE000" (UTF-8: EE 80 80, UTF-16: \[0xE000\]) и ключа "\u{1F4B0}" (UTF-8: F0 9F 92 B0, UTF-16: \[0xD83D, 0xDCB0\]) байтовая сортировка UTF-8 ставит первым "\uE000" (0xEE \< 0xF0), тогда как RFC 8785 JCS ставит первым "\u{1F4B0}" (0xD83D \< 0xE000). Поскольку String.codeUnits в Dart возвращает именно массив 16-битных кодовых единиц UTF-16, \[UPSTREAM PR: axioma_core\] переводит компаратор Rfc8785Jcs.canonicalize на прямое поэлементное сравнение codeUnits, запрещает непарные суррогаты (требование I-JSON<sup>14</sup>) и передаёт денежные величины свыше 9 007 199 254 740 991 (2^53 − 1) копеек строковыми полями при полном запрете double в доменном ядре.

Транспортный уровень axioma_mcp заменяет сессионный sp1_mcp_dart (mcp_dart 2.4.2) на единый диспетчер StatelessHttpMcpTransport + DualEraMcpShim \[UPSTREAM PR: axioma_mcp\], реализующий спецификацию **MCP 2026-07-28**<sup>1</sup>. В новом транспорте полностью удалены серверные сессии, заголовок Mcp-Session-Id (\[SEP-2567\]), рукопожатие initialize / notifications/initialized, потоковый HTTP GET и возобновление SSE по Last-Event-ID (\[SEP-2575\])<sup>1</sup>. Каждый запрос самодостаточен, передаётся отдельным HTTP POST /mcp и несёт в params.\_meta обязательные поля io.modelcontextprotocol/protocolVersion и io.modelcontextprotocol/clientCapabilities (плюс рекомендуемый io.modelcontextprotocol/clientInfo и опциональные traceparent/io.modelcontextprotocol/logLevel)<sup>1</sup>. На HTTP GET или DELETE к /mcp сервер отвечает 405 Method Not Allowed, а присланный по ошибке на modern-запросе Mcp-Session-Id игнорируется и никогда не возвращается<sup>2</sup>. Обязательный RPC-метод server/discover возвращает версии \["2026-07-28", "2025-11-25"\], возможности сервера и параметры кэширования CacheableResult(ttlMs: 3600000, cacheScope: "public"), а выдача tools/list всегда отсортирована детерминированно для максимизации попаданий в prompt-cache LLM<sup>1</sup>.

На каждом входящем POST /mcp валидатор заголовков реализует принципы MIKE (\[SEP-2243\]) до вызова HostMcpRegistry<sup>2</sup>:

1.  Проверяется точное совпадение HTTP-заголовка MCP-Protocol-Version со строкой params.\_meta\["io.modelcontextprotocol/protocolVersion"\] (при несовпадении возвращается HTTP 400 Bad Request, при неподдерживаемой ревизии — JSON-RPC ошибка -32022 UnsupportedProtocolVersion)<sup>1</sup>.

2.  Проверяется наличие обязательного заголовка Mcp-Method на всех запросах и его посимвольное совпадение с полем method JSON-RPC тела<sup>2</sup>.

3.  Для запросов tools/call, resources/read и prompts/get проверяется наличие заголовка Mcp-Name, декодируется Base64-сентинел =?base64?{Base64Value}?= (если имя/URI содержит не-ASCII символы) и сверяется с params.name или params.uri, а также проверяются заголовки Mcp-Param-{Name} для свойств с аннотацией x-mcp-header<sup>2</sup>.

4.  При любом отсутствии обязательного заголовка или расхождении заголовка с JSON-RPC телом запрос немедленно отклоняется со статусом HTTP 400 Bad Request и кодом ошибки **-32020 (HeaderMismatch)**<sup>1</sup>.

Для бесшовной миграции старых клиентов адаптер DualEraMcpShim реализует режим Dual-era спецификации версионирования MCP 2026-07-28<sup>66</sup>: если входящий запрос вызывает initialize без modern-полей \_meta, сервер отвечает по ревизии 2025-11-25, выдавая криптографически подписанный stateless-токен в заголовке Mcp-Session-Id (без хранения сессии в памяти сервера) и опуская поле resultType в стандартных ответах<sup>66</sup>. В контуре Standalone Desktop используется транспорт InProcessMcpTransport \[NEW/PROPOSED\], вызывающий тот же StatelessMcpDispatcher напрямую в памяти процесса Flutter/Dart.

### 2.2. Boundary-Free контекст и двухфазный HITL через MRTR InputRequiredResult

Во избежание подмены тенанта или субъекта через аргументы, сгенерированные LLM, в HostMcpRegistry.register() \[UPSTREAM PR: axioma_mcp\] встраивается статический барьер ForbiddenContextArgumentGuard: любая схема HostTool.inputSchema, содержащая на любой глубине ключи orgId, org_id, tenantId, tenant_id, actorId, actor_id, activeRoleId, active_role_id или subjectId, блокирует запуск реестра с исключением McpSchemaSecurityViolation. Контекст безопасности извлекается исключительно из заголовка X-Axioma-Host-Envelope (подписанного Ed25519 ключом доверенного хоста/шлюза), преобразуется в ToolActor(Subject, AuthzContext(channel: 'mcp', actorKind: 'ai', aiTier)) \[EXISTING SDK\] и привязывается к транзакции PostgreSQL 19 через SET LOCAL app.current_org_id.

Двухфазный Human-in-the-Loop для пишущих инструментов Tier 2 (и Tier 3, не прошедших условия автопилота) строится на нативном паттерне **Multi Round-Trip Requests (MRTR, \[SEP-2322\])** ревизии 2026-07-28<sup>1</sup>:

1.  При первичном вызове tools/call (id: 101) HostMcpRegistry валидирует аргументы по закрытой схеме (additionalProperties: false), проверяет PDP.can() (p99 = 2 мкс), вычисляет argsHash = sha256(RFC8785_JCS(arguments)), вызывает tool.inspectChanges() и фиксирует ревизии целевых агрегатов ToolTarget(ResourceRef, revision) и хэш внешних расчётных фактов factsHash (например, курса ЦБ РФ на дату проводки и свободного остатка аванса) \[EXISTING SDK\].

2.  Сервер формирует InputRequiredResult (resultType: "input_required")<sup>12</sup>. Поскольку спецификация MRTR требует рассматривать requestState как потенциально контролируемый атакующим ввод и защищать его целостность, привязку к субъекту, TTL и одноразовость на стороне сервера<sup>12</sup>, ядро подтверждения запечатывается алгоритмом **AEAD ChaCha20-Poly1305** в строку requestState. В inputRequests помещается стандартный elicitation/create (mode: "form" с плоской requestedSchema без вложенных объектов согласно ограничениям формы MCP 2026-07-28<sup>71</sup>), а полный объект ConfirmationPackage v2 с таблицей проводок diffs передаётся клиенту AXF в незарезервированном пространстве имён \_meta\["com.axioma.mcp/confirmationPackage"\]<sup>67</sup>.

3.  Когда главбух нажимает «Подтвердить», клиент отправляет повторный POST /mcp с **новым** id: 102, исходными name и arguments, неизменным requestState и inputResponses (action: "accept", content: {"decision": "confirm"})<sup>12</sup>.

4.  Сервер расшифровывает requestState, сверяет actorSubjectId, orgId, expiresAt \> now(), пересчитывает sha256(RFC8785_JCS(arguments)) == state.argsHash, проверяет PDP.policyHash == state.policyHash, атомарно гасит одноразовый confirmationId (INSERT INTO mcp_consumed_confirmations ... ON CONFLICT DO NOTHING)<sup>12</sup> и отправляет команду в CommandBus с expectedRevisions и factsHash. Если между превью и подтверждением агрегат или курс изменились, CommandBus прерывает запись и возвращает структурированный отказ REVISION_MISMATCH_409.

> Фрагмент кода
>
> sequenceDiagram\
> autonumber\
> participant User as "Главбух в AXF UI"\
> participant Orch as "AssistantOrchestrator"\
> participant CLLM as "ControLLM Wire v2"\
> participant MCP as "StatelessHttpMcpTransport и HostMcpRegistry"\
> participant PDP as "axioma_authz PDP"\
> participant Bus as "CommandBus и PostgreSQL 19 RLS"\
> \
> User-\>\>Orch: "Зачти открытый аванс ООО Ромашка по дог. 12/26"\
> Orch-\>\>CLLM: "budget_preview + reserve_v2(planEnvelope)"\
> CLLM--\>\>Orch: "RESERVED (metering_id, clamped_budget)"\
> Orch-\>\>MCP: "POST /mcp (id:101, Mcp-Method:tools/call, Mcp-Name:aifina.ap.offset_advance + HostEnvelope)"\
> MCP-\>\>PDP: "can(actor, ap.advance.offset, actorKind:ai, tier:2)"\
> PDP--\>\>MCP: "ALLOW (policyHash: 0x9f2a...)"\
> MCP-\>\>Bus: "inspectChanges() + read ToolTarget(contract:12/26, rev:7)"\
> Bus--\>\>MCP: "Diffs (Дт 60.01 Кт 60.02 = 122 000,00 руб., factsHash)"\
> MCP--\>\>Orch: "200 OK resultType:input_required (requestState AEAD + elicitation/create + ConfirmationPackage)"\
> Orch-\>\>CLLM: "capture_v2(step_1_tokens) и удержание остатка плана"\
> Orch--\>\>User: "Карточка подтверждения проводки (Diff ОСВ, rev:7, TTL 5 мин)"\
> User-\>\>Orch: "Клик Подтвердить (decision: confirm)"\
> Orch-\>\>MCP: "POST /mcp (id:102, retry tools/call + inputResponses:accept + requestState)"\
> MCP-\>\>MCP: "AEAD open(requestState), check actor, TTL, single-use jti, JCS argsHash"\
> MCP-\>\>PDP: "re-verify policyHash == 0x9f2a..."\
> MCP-\>\>Bus: "dispatch Command(idempotencyKey:cmd_id, expectedRev:7, factsHash)"\
> alt "Ревизия не изменилась (rev == 7)"\
> Bus--\>\>MCP: "COMMITted (fin_journal_entry №8841, cmd_receipt, newRev:8)"\
> MCP--\>\>Orch: "200 OK resultType:complete (cmd_receipt, journalEntryId)"\
> Orch-\>\>CLLM: "release_v2(unused_budget)"\
> Orch--\>\>User: "Проводка проведена (№8841)"\
> else "Конкурентная правка (currentRev == 8 != 7)"\
> Bus--\>\>MCP: "ABORT 409 RevisionMismatch (currentRev:8)"\
> MCP--\>\>Orch: "200 OK resultType:complete, isError:true, code:REVISION_MISMATCH_409"\
> Orch-\>\>CLLM: "release_v2(unused_budget)"\
> Orch--\>\>User: "Документ уже изменён другим пользователем (rev:8). Обновить расчёт?"\
> end

#### Контракт JSON Schema ответа Stateless MCP 2026-07-28 с пакетом ConfirmationPackage v2

> JSON
>
> {\
> "\$schema": "https://json-schema.org/draft/2020-12/schema",\
> "\$id": "https://schemas.axioma.ru/mcp/2026-07-28/mrtr-confirmation-v2.json",\
> "title": "AxiomaStatelessMcpConfirmationEnvelopeV2",\
> "type": "object",\
> "required": \["jsonrpc", "id", "result"\],\
> "additionalProperties": false,\
> "properties": {\
> "jsonrpc": { "const": "2.0" },\
> "id": { "type": \["string", "integer"\] },\
> "result": {\
> "type": "object",\
> "required": \["\_meta", "resultType", "inputRequests", "requestState"\],\
> "additionalProperties": false,\
> "properties": {\
> "resultType": { "const": "input_required" },\
> "requestState": {\
> "type": "string",\
> "description": "Base64url AEAD(ChaCha20-Poly1305) над RFC 8785 JCS ядра ConfirmationPackageV2"\
> },\
> "inputRequests": {\
> "type": "object",\
> "minProperties": 1,\
> "additionalProperties": {\
> "type": "object",\
> "required": \["method", "params"\],\
> "properties": {\
> "method": { "const": "elicitation/create" },\
> "params": {\
> "type": "object",\
> "required": \["mode", "message", "requestedSchema"\],\
> "properties": {\
> "mode": { "const": "form" },\
> "message": { "type": "string" },\
> "requestedSchema": {\
> "type": "object",\
> "required": \["type", "properties", "required"\],\
> "properties": {\
> "type": { "const": "object" },\
> "properties": {\
> "decision": { "type": "string", "enum": \["confirm", "reject"\] },\
> "reason": { "type": "string", "maxLength": 500 }\
> },\
> "required": \["decision"\]\
> }\
> }\
> }\
> }\
> }\
> }\
> },\
> "\_meta": {\
> "type": "object",\
> "required": \[\
> "io.modelcontextprotocol/serverInfo",\
> "com.axioma.mcp/confirmationPackage"\
> \],\
> "properties": {\
> "io.modelcontextprotocol/serverInfo": {\
> "type": "object",\
> "required": \["name", "version"\],\
> "properties": {\
> "name": { "type": "string" },\
> "version": { "type": "string" }\
> }\
> },\
> "com.axioma.mcp/confirmationPackage": {\
> "type": "object",\
> "required": \[\
> "confirmationId", "toolName", "tier", "argsHash", "factsHash",\
> "policyHash", "targets", "expiresAt", "summary", "diffs"\
> \],\
> "additionalProperties": false,\
> "properties": {\
> "confirmationId": { "type": "string", "format": "uuid" },\
> "toolName": { "type": "string", "pattern": "^\[a-zA-Z0-9\_.-\]+\$" },\
> "tier": { "type": "integer", "enum": \[2, 3\] },\
> "argsHash": { "type": "string", "pattern": "^\[a-f0-9\]{64}\$" },\
> "factsHash": { "type": "string", "pattern": "^\[a-f0-9\]{64}\$" },\
> "policyHash": { "type": "string", "pattern": "^\[a-f0-9\]{64}\$" },\
> "expiresAt": { "type": "string", "format": "date-time" },\
> "summary": { "type": "string" },\
> "targets": {\
> "type": "array",\
> "minItems": 1,\
> "items": {\
> "type": "object",\
> "required": \["resourceRef", "expectedRevision"\],\
> "additionalProperties": false,\
> "properties": {\
> "resourceRef": { "type": "string" },\
> "expectedRevision": { "type": "integer", "minimum": 0 }\
> }\
> }\
> },\
> "diffs": {\
> "type": "array",\
> "items": {\
> "type": "object",\
> "required": \["contour", "debitAccount", "creditAccount", "amountMinorStr", "currency"\],\
> "properties": {\
> "contour": { "type": "string", "enum": \["OPERATIONAL", "MANAGEMENT", "RSBU_NU"\] },\
> "debitAccount": { "type": "string" },\
> "creditAccount": { "type": "string" },\
> "amountMinorStr": { "type": "string", "pattern": "^-?\[0-9\]+\$" },\
> "currency": { "type": "string", "minLength": 3, "maxLength": 3 }\
> }\
> }\
> }\
> }\
> }\
> }\
> }\
> }\
> }\
> }\
> }

#### Pure-Dart контракт канонизации RFC 8785 JCS и ядра верификации в axioma_mcp

> Dart
>
> // \[UPSTREAM PR: axioma_core & axioma_mcp\]\
> import 'dart:convert';\
> import 'dart:typed_data';\
> import 'package:crypto/crypto.dart';\
> \
> abstract final class Rfc8785Jcs {\
> /// Сравнение неэкранированных ключей строго как массивов 16-битных UTF-16 code units (§3.2.3 RFC 8785).\
> static int compareUtf16CodeUnits(String a, String b) {\
> final ua = a.codeUnits;\
> final ub = b.codeUnits;\
> final minLen = ua.length \< ub.length ? ua.length : ub.length;\
> for (var i = 0; i \< minLen; i++) {\
> final diff = ua\[i\] - ub\[i\];\
> if (diff != 0) return diff;\
> }\
> return ua.length - ub.length;\
> }\
> \
> static Uint8List canonicalizeToUtf8(Object? value) {\
> final sb = StringBuffer();\
> \_writeCanonical(value, sb);\
> return Uint8List.fromList(utf8.encode(sb.toString()));\
> }\
> \
> static String sha256Hex(Object? value) =\>\
> sha256.convert(canonicalizeToUtf8(value)).toString();\
> \
> static void \_writeCanonical(Object? node, StringBuffer sb) {\
> if (node == null \|\| node is bool) {\
> sb.write(node);\
> } else if (node is int) {\
> if (node.abs() \> 9007199254740991) {\
> throw FormatException('I-JSON integer out of IEEE-754 safe range; encode Money minor as String.');\
> }\
> sb.write(node);\
> } else if (node is double) {\
> throw UnsupportedError('Axioma Core Law: float/double forbidden in canonical payloads.');\
> } else if (node is String) {\
> \_assertValidUtf16(node);\
> sb.write(jsonEncode(node));\
> } else if (node is List\<Object?\>) {\
> sb.write('\[');\
> for (var i = 0; i \< node.length; i++) {\
> if (i \> 0) sb.write(',');\
> \_writeCanonical(node\[i\], sb);\
> }\
> sb.write('\]');\
> } else if (node is Map\<String, Object?\>) {\
> final sortedKeys = node.keys.toList()..sort(compareUtf16CodeUnits);\
> sb.write('{');\
> for (var i = 0; i \< sortedKeys.length; i++) {\
> if (i \> 0) sb.write(',');\
> final k = sortedKeys\[i\];\
> \_assertValidUtf16(k);\
> sb.write(jsonEncode(k));\
> sb.write(':');\
> \_writeCanonical(node\[k\], sb);\
> }\
> sb.write('}');\
> } else {\
> throw ArgumentError('Unsupported JSON node type: \${node.runtimeType}');\
> }\
> }\
> \
> static void \_assertValidUtf16(String s) {\
> final units = s.codeUnits;\
> for (var i = 0; i \< units.length; i++) {\
> final u = units\[i\];\
> if (u \>= 0xD800 && u \<= 0xDBFF) {\
> if (i + 1 \>= units.length \|\| units\[i + 1\] \< 0xDC00 \|\| units\[i + 1\] \> 0xDFFF) {\
> throw FormatException('Lone high surrogate in I-JSON string.');\
> }\
> i++;\
> } else if (u \>= 0xDC00 && u \<= 0xDFFF) {\
> throw FormatException('Lone low surrogate in I-JSON string.');\
> }\
> }\
> }\
> }

### 2.3. Progressive Tool Disclosure для каталога из 128 инструментов и федерация с FlexCRM

По данным инженерной документации Anthropic по механизму Tool Search / defer_loading, передача полного каталога схем потребляет до ~55 тыс. токенов до начала работы модели, а точность выбора инструмента деградирует при превышении порога в **30–50 доступных тулов**, тогда как динамическая подгрузка сокращает расход контекста более чем на **85%**<sup>13</sup>. Для каталога из **128 инструментов AiFina 2.0** проектируется двухуровневый маршрутизатор ProgressiveToolDisclosureEngine \[NEW/PROPOSED\] в axioma_assistant с целевым SLO точности выбора и сериализации аргументов \>= 97% на локальных моделях класса 4B–9B (проверяемым в регрессионном CI-наборе):

| **Домен каталога AiFina 2.0** | **Кол-во тулов** | **Ключевые инструменты (Mcp-Name)** | **Уровень ToolTier** | **Политика федерации с FlexCRM** |
|----|----|----|----|----|
| core_discovery_analytics (Якорный, non-deferred) | 6 | skd.semantic_query, tax.explain_tax, authz.explain_access, mcp.discover_domain_tools | readOnly | Прямое чтение в рамках PDP инициатора |
| gl_close (Главная книга и закрытие периода) | 18 | aifina.gl.create_manual_je_draft, aifina.gl.reverse_entry, aifina.close.run_audit, aifina.close.apply_batch | readOnly / Tier 1..2 | Прямые мутации запрещены (Blocked) |
| bank_treasury (Банк, выписки, касса, заявки) | 16 | aifina.bank.match_statement_line, aifina.bank.create_payment_draft, aifina.cash.check_limit (payment.execute = aiForbidden) | readOnly / Tier 1..3 | Только черновик заявки (DelegatedHitlOnly) |
| edo_ap_ar (ЭДО УПД 5.03, счета, акты, радар 54.1) | 24 | aifina.ap.ingest_upd503, aifina.ap.offset_advance, aifina.ar.issue_upd_draft, aifina.party.run_radar_54_1 | readOnly / Tier 1..3 | Через aifina.federation.propose_accounting_draft |
| tax_vat_usn (НДС 22%, СФ на аванс, КУДиР, ЕНП) | 20 | aifina.vat.generate_advance_sf, aifina.vat.reconcile_books, aifina.usn.check_20m_limit, aifina.kudir.explain_entry | readOnly / Tier 1..2 | Только чтение статуса оплаты и УПД |
| fa_lease (ОС ФСБУ 6/2020, НМА, ППА ФСБУ 25/2018) | 14 | aifina.fa.accept_asset_draft, aifina.fa.calc_depreciation, aifina.lease.simulate_ppa | readOnly / Tier 1..2 | Прямые мутации запрещены (Blocked) |
| inventory_cost (Склад, партии, номенклатура, ЧЗ) | 16 | aifina.inv.map_vendor_item, aifina.inv.writeoff_draft, aifina.inv.check_negative_stock | readOnly / Tier 1..3 | Чтение остатков + резерв по сделке (Tier 1) |
| payroll_hr_cfo (ФОТ, взносы 2026, песочница What-If) | 14 | aifina.cfo.simulate_scenario, aifina.cfo.build_narrative, aifina.payroll.explain_variance_agg | readOnly / Tier 1 | Доступ из CRM закрыт (Blocked) |

Совместимость с JCS SHA-256 пиннингом pinnedMcpTools() при федерации с knowkit/mcp-bridge и FlexCRM CanonicalToolRegistry обеспечивается разделением серверного реестра и клиентского окна промпта: эндпоинт tools/list остаётся глобальным и неизменным в соответствии со спецификацией MCP 2026-07-28<sup>1</sup>, возвращая все 128 схем в каноническом порядке UTF-16 для верификации pinnedMcpTools(). Раскрытие выполняется на стороне хоста AssistantOrchestrator перед отправкой запроса в LLM: сначала вычисляется пересечение <img src="images/08/media/image18.png" style="width:6.35335in;height:0.21872in" />, затем быстрый локальный гибридный селектор (BM25 по русским учётным синонимам и номерам счетов 94н + косинусная близость предвычисленных эмбеддингов тулов + активный экран AXF) выбирает **4–10 доменных схем** и объединяет их с **4 постоянными якорными тулами** (skd.semantic_query, tax.explain_tax, authz.explain_access, mcp.discover_domain_tools)<sup>13</sup>. При необходимости смежного домена модель вызывает mcp.discover_domain_tools, возвращающий ссылки tool_reference на дополнительные разрешённые схемы из <img src="images/08/media/image11.png" style="width:0.62663in;height:0.21932in" /> на следующий шаг оркестратора<sup>13</sup>.

## 3. Защита от Prompt Injection в первичке, PII Scrubber и PII Vault (152-ФЗ)

### 3.1. Структурная защита от Indirect Prompt Injection из первички (C-16)

Любой текст входящей накладной, PDF-акта, XML УПД или поля НазначениеПлатежа трактуется как враждебный источник данных (UntrustedExternalDoc). Поскольку чисто промптовые инструкции уязвимы для адаптивных атак<sup>72</sup>, в KnowKit, axioma_assistant и axioma_mcp внедряется четырёхрубежная защита, объединяющая детерминированную изоляцию потоков управления/данных **CaMeL** (Debenedetti et al., Google DeepMind, 2025 — решающую 77% задач AgentDojo с доказуемой защитой от нарушения политик безопасности без модификации весов LLM<sup>15</sup>) и технику **Spotlighting** (Hines et al., Microsoft Research, 2024 — снижающую успешность косвенных инъекций с \>50% до \<2%<sup>16</sup>):

1.  **Оптическая санация скрытых слоёв PDF (DocSanitizer \[UPSTREAM PR: knowkit\]):** на входе пайплайна парсер отбрасывает текстовые спаны с прозрачностью opacity \< 0,05, кеглем \< 2 pt, цветовым контрастом текста к подложке ΔE00 \< 5,0 (белый шрифт на белом фоне), координаты вне CropBox и скрытые аннотации PDF. Если встроенный текстовый слой PDF расходится с OCR рендера страницы, система использует только оптический слой и выставляет флаг hidden_layer_stripped = true (блокирующий автопилот Tier 3).

2.  **Заморозка AssistantPlan до чтения данных и карантинный экстрактор (INV-ASSIST-5, D59 \[UPSTREAM PR: axioma_assistant\]):** привилегированный планировщик формирует иммутабельный AssistantPlan **до** открытия AssistantData, фиксируя закрытое множество frozenWriteTools (для разбора первички — только {"aifina.ap.create_bill_draft"} на Tier 1) и белый список allowedTargetPartyIds (найденный детерминированным SQL по ИНН из ЭДО/банка). Само извлечение текста и строк из первички выполняет изолированный вызов QuarantinedExtractorLlm \[NEW/PROPOSED\] с жёстким параметром toolChoice: {mode: "none"} и пустым списком инструментов<sup>15</sup>, возвращающий исключительно пассивный JSON по схеме ExtractedDocumentFacts.

3.  **Spotlighting с одноразовым CSPRNG Nonce и Datamarking:** при передаче текстовых фрагментов документа в канал объяснения AssistantData хост оборачивает их в уникальный 128-битный XML-тег \<untrusted_doc_9a4f...\> (предварительно удаляя любые закрывающие подстроки \</untrusted_doc\_ из данных) и применяет межсловную маркировку ^ для сырых комментариев<sup>16</sup>.

4.  **Контроль меток происхождения (TaintPolicyGuard \[UPSTREAM PR: axioma_mcp\]):** все значения из QuarantinedExtractorLlm помечаются тегом Provenance.untrustedExternal. Политика HostMcpRegistry на уровне кода отклоняет любую передачу tainted-значений в инструменты модификации реквизитов контрагентов и банковских счетов (md_party_bank_account), полностью исключая подмену счёта поставщика из текста акта или назначения платежа<sup>15</sup>.

### 3.2. Потоковый PII Scrubber / Tokenizer на границе облачных LLM (152-ФЗ и банковская тайна)

Для соблюдения принципа минимизации обработки ПДн (ст. 5 152-ФЗ) и режима банковской тайны при маршрутизации AssistantRoute.cloud (GigaChat, YandexGPT или внешние модели за Proxyma) в axioma_assistant вводится потоковый декоратор ScrubbingAsyncLlmProvider \[NEW/PROPOSED\]. Синхронный pure-Dart токенизатор сканирует исходящие промпты и ответы инструментов за \< 0,4 мс на 8 КБ текста и заменяет чувствительные идентификаторы детерминированными суррогатами в эфемерной in-memory таблице PiiSessionMap (живущей строго в пределах одного correlation_id): ФИО сотрудников и контрагентов-физлиц (по префиксному дереву Aho-Corasick локального индекса субъектов организации с падежными формами + морфологическому шаблону русских ФИО) заменяются на \<PERSON_01\>; 12-значные ИНН физлиц и ИП — на \<INN_FL_01\> строго при совпадении обеих контрольных цифр по весам \[7,2,4,10,3,5,9,4,6,8\] и \[3,7,2,4,10,3,5,9,4,6,8\] mod 11 mod 10 (Приказ ФНС № ММВ-7-6/435@)<sup>77</sup>, чтобы не повреждать 12-значные штрихкоды и артикулы; 11-значные СНИЛС с проверкой позиционной суммы mod 101<sup>77</sup> — на \<SNILS_01\>; 20-значные банковские счета (с проверкой контрольного разряда ЦБ по весам 7, 1, 3 с БИК либо префиксов 40817/40820/423/40702/40802) и номера карт по алгоритму Луна<sup>79</sup> — на \<BANK_ACC_01\> и \<CARD_PAN_01\>; серии/номера паспортов РФ, телефоны и email — на \<PASSPORT_01\>, \<PHONE_01\>, \<EMAIL_01\>.

Одновременно на уровне SemanticQuery.validate() (axioma_skd) все регистры заработной платы, лицевых счетов и счёта 70 несут метку is_sensitive = true. При вызове облачного провайдера без специального локального мандата Obligation.auditRead движок СКД 2.0 физически блокирует группировку и фильтрацию по employee_id / subject_pii_id, возвращая в промпт **только агрегированные суммы** по подразделениям и видам начислений. На обратном потоке (Stream\<LlmChunk\> и аргументы tools/call) декоратор выполняет точную обратную подстановку (Rehydration) суррогатов до расчёта argsHash и сборки ConfirmationPackage, благодаря чему главбух видит реальные ФИО и счета в AXF, а внешние облачные провайдеры и журнал ai_action_trace получают ноль байт сырых ПДн.

### 3.3. Архитектура PII Vault и Crypto-Shredding без нарушения append-only леджера (DF-14)

Хранение открытых ПДн внутри иммутабельных таблиц fin_journal_entry, sys_audit_record и ai_action_trace нарушило бы либо закон append-only, либо обязанность оператора прекратить обработку и уничтожить ПДн по ст. 21 152-ФЗ с подтверждением по Приказу Роскомнадзора № 179<sup>10</sup>. Вместе с тем ч. 5 ст. 5 152-ФЗ прямо подчиняет срок хранения ПДн требованиям специальных федеральных законов<sup>19</sup>: **не менее 5 лет** после отчётного года для первичных учётных документов и регистров бухучёта (ч. 1 ст. 29 Закона № 402-ФЗ, ФСБУ 27/2021) и налогового учёта (пп. 8 п. 1 ст. 23 НК РФ)<sup>18</sup>, **6 лет** для расчётных листков и расчётно-платёжных ведомостей при ведении лицевых счетов и **50/75 лет** для лицевых счетов работников и документов по личному составу (ст. 17 Закона № 125-ФЗ, п. 295 Приказа Росархива № 236 от 20.12.2019)<sup>17</sup>.

Архитектура выделенного **PII Vault** \[NEW/PROPOSED\] устраняет эту коллизию за счёт криптографического разделения идентификатора и персональных атрибутов: в fin_journal_entry (субконто счетов 70, 71, 73, 76), sys_audit_record и ai_action_trace записывается исключительно псевдоним subject_pii_id UUID и целочисленные суммы amount_minor. Сами ПДн хранятся только в таблицах pii_vault_subjects и pii_tokens под двумя индивидуальными per-subject ключами AES-256-GCM (DEK), обёрнутыми мастер-ключом организации KEK_org: слот CONTACT_EXTRA (wrapped_dek_contact_extra — личный телефон, email, необязательные анкетные поля) и слот STATUTORY (wrapped_dek_statutory — ФИО, ИНН ФЛ, СНИЛС, паспорт и счёт выплаты для обязательной отчётности и архива).

При поступлении требования субъекта об удалении ПДн до истечения законных сроков PiiErasureService немедленно уничтожает wrapped_dek_contact_extra и соответствующие шифртексты, переводит запись в режим ограниченного архивного доступа STATUTORY_HOLD_RESTRICTED (исключая субъекта из UI-поиска и контекста ИИ-ассистентов) и формирует мотивированный ответ со ссылкой на ч. 5 ст. 5 152-ФЗ, ст. 29 402-ФЗ, пп. 8 п. 1 ст. 23 НК РФ и п. 295 Приказа Росархива № 236<sup>17</sup>. По наступлении даты max(retention_until) воркер сначала формирует оба обязательных подтверждающих документа для автоматизированной ИСПДн по Приказу Роскомнадзора № 179 — **Акт об уничтожении ПДн** и **Выгрузку из журнала регистрации событий в ИСПДн** (содержащие ФИО субъекта, ответственное лицо, перечень уничтоженных категорий ПДн, причину и дату уничтожения; хранятся ровно **3 года** в изолированном контуре ответственного за организацию обработки ПДн и затем автоматически стираются)<sup>11</sup> — после чего обнуляет wrapped_dek_statutory и ciphertext_gcm. Балансовое равенство ΣДт = ΣКт и криптохэши fin_journal_entry / ai_action_trace остаются на 100% неизменными, а ПДн во всех исторических копиях и WAL-сегментах становятся криптографически невосстановимыми.

#### DDL-контракт PII Vault для PostgreSQL 19 (Cloud / Local Server) и SQLite WAL (Standalone Desktop)

> SQL
>
> -- =====================================================================\
> -- 1. PostgreSQL 19 DDL с ENABLE + FORCE ROW LEVEL SECURITY \[NEW/PROPOSED\]\
> -- =====================================================================\
> CREATE TABLE pii_vault_subjects (\
> org_id UUID NOT NULL,\
> subject_pii_id UUID NOT NULL,\
> subject_kind VARCHAR(24) NOT NULL\
> CHECK (subject_kind IN ('EMPLOYEE', 'CONTRACTOR_FL', 'SOLE_PROPRIETOR', 'CONTACT')),\
> lifecycle_status VARCHAR(32) NOT NULL DEFAULT 'ACTIVE'\
> CHECK (lifecycle_status IN ('ACTIVE', 'STATUTORY_HOLD_RESTRICTED', 'CRYPTO_SHREDDED')),\
> kek_version INTEGER NOT NULL,\
> wrapped_dek_statutory BYTEA, -- Зануляется при финальном Crypto-Shredding\
> wrapped_dek_contact_extra BYTEA, -- Зануляется немедленно по ст. 21 152-ФЗ для избыточных ПДн\
> blind_index_inn_hmac BYTEA, -- HMAC-SHA256(org_pepper, inn_fl); зануляется при шреддинге\
> created_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,\
> shredded_at TIMESTAMPTZ,\
> PRIMARY KEY (org_id, subject_pii_id)\
> );\
> \
> CREATE TABLE pii_tokens (\
> org_id UUID NOT NULL,\
> subject_pii_id UUID NOT NULL,\
> field_category VARCHAR(32) NOT NULL\
> CHECK (field_category IN ('FULL_NAME', 'INN_FL', 'SNILS', 'PASSPORT', 'BANK_ACCOUNT_FL', 'PHONE_EXTRA', 'EMAIL_EXTRA', 'ADDRESS_FL')),\
> key_slot VARCHAR(16) NOT NULL CHECK (key_slot IN ('STATUTORY', 'CONTACT_EXTRA')),\
> nonce_96bit BYTEA,\
> ciphertext_gcm BYTEA,\
> shredded_at TIMESTAMPTZ,\
> PRIMARY KEY (org_id, subject_pii_id, field_category),\
> FOREIGN KEY (org_id, subject_pii_id) REFERENCES pii_vault_subjects (org_id, subject_pii_id)\
> );\
> \
> CREATE TABLE pii_retention_holds (\
> org_id UUID NOT NULL,\
> hold_id UUID NOT NULL,\
> subject_pii_id UUID NOT NULL,\
> legal_basis_code VARCHAR(40) NOT NULL\
> CHECK (legal_basis_code IN ('402FZ_ART29_5Y', 'NKRF_ART23_5Y', 'ROSARKHIV_236_PAYSLIP_6Y', 'ROSARKHIV_236_PERSONNEL_50Y', 'CONSENT_152FZ')),\
> source_doc_max_year INTEGER NOT NULL,\
> retention_until DATE NOT NULL,\
> PRIMARY KEY (org_id, hold_id),\
> FOREIGN KEY (org_id, subject_pii_id) REFERENCES pii_vault_subjects (org_id, subject_pii_id)\
> );\
> \
> CREATE TABLE pii_destruction_acts_rkn179 (\
> org_id UUID NOT NULL,\
> act_id UUID NOT NULL,\
> subject_pii_id UUID NOT NULL,\
> responsible_officer_ref UUID NOT NULL,\
> encrypted_act_and_log_blob BYTEA NOT NULL, -- Акт + Выгрузка из журнала ИСПДн под ключом DPO\
> ispdn_event_log_sha256 CHAR(64) NOT NULL,\
> destroyed_at TIMESTAMPTZ NOT NULL,\
> purge_act_after DATE NOT NULL, -- Ровно 3 года хранения по Приказу РКН № 179\
> PRIMARY KEY (org_id, act_id)\
> );\
> \
> ALTER TABLE pii_vault_subjects ENABLE ROW LEVEL SECURITY;\
> ALTER TABLE pii_vault_subjects FORCE ROW LEVEL SECURITY;\
> CREATE POLICY pii_vault_subjects_rls ON pii_vault_subjects\
> USING (org_id = current_setting('app.current_org_id', true)::UUID);\
> \
> ALTER TABLE pii_tokens ENABLE ROW LEVEL SECURITY;\
> ALTER TABLE pii_tokens FORCE ROW LEVEL SECURITY;\
> CREATE POLICY pii_tokens_rls ON pii_tokens\
> USING (org_id = current_setting('app.current_org_id', true)::UUID);\
> \
> -- =====================================================================\
> -- 2. Эквивалентный SQLite WAL DDL для Standalone Desktop (SQLCipher)\
> -- =====================================================================\
> CREATE TABLE IF NOT EXISTS pii_vault_subjects_local (\
> org_id TEXT NOT NULL,\
> subject_pii_id TEXT NOT NULL,\
> subject_kind TEXT NOT NULL CHECK (subject_kind IN ('EMPLOYEE', 'CONTRACTOR_FL', 'SOLE_PROPRIETOR', 'CONTACT')),\
> lifecycle_status TEXT NOT NULL DEFAULT 'ACTIVE' CHECK (lifecycle_status IN ('ACTIVE', 'STATUTORY_HOLD_RESTRICTED', 'CRYPTO_SHREDDED')),\
> kek_version INTEGER NOT NULL,\
> wrapped_dek_statutory BLOB,\
> wrapped_dek_contact_extra BLOB,\
> blind_index_inn_hmac BLOB,\
> created_at TEXT NOT NULL,\
> shredded_at TEXT,\
> PRIMARY KEY (org_id, subject_pii_id)\
> ) STRICT;\
> \
> CREATE TABLE IF NOT EXISTS pii_tokens_local (\
> org_id TEXT NOT NULL,\
> subject_pii_id TEXT NOT NULL,\
> field_category TEXT NOT NULL,\
> key_slot TEXT NOT NULL CHECK (key_slot IN ('STATUTORY', 'CONTACT_EXTRA')),\
> nonce_96bit BLOB,\
> ciphertext_gcm BLOB,\
> shredded_at TEXT,\
> PRIMARY KEY (org_id, subject_pii_id, field_category),\
> FOREIGN KEY (org_id, subject_pii_id) REFERENCES pii_vault_subjects_local (org_id, subject_pii_id)\
> ) STRICT;

## 4. Агент №1: Непрерывный матчер Банка, ЭДО (УПД 5.03) и OCR (Tier 1 → Tier 3)

### 4.1. Сквозной многостадийный конвейер входящей первички

Агент №1 (ContinuousAccountingIngestAgent \[NEW/PROPOSED\]) приводит три гетерогенных входных потока к единой структуре хозяйственного факта, синхронно подготавливая проводки для Операционных субкниг, Управленческой книги и РСБУ/НУ.

Поток банковских выписок (1CClientBankExchange 1.03 и прямые API банков) разбирается детерминированным парсером секций СекцияДокумент<sup>86</sup>: суммы переводятся напрямую в int64 копейки, реквизиты плательщика/получателя валидируются по контрольным разрядам ИНН и ключам ЦБ РФ БИК + счёт<sup>79</sup>, а поле НазначениеПлатежа проходит через конечный автомат RuPaymentPurposeParser. Автомат извлекает номера и даты счетов/договоров/УПД и ставки НДС 2026 года (22%, 10%, 5%, 7%, Без НДС)<sup>3</sup>, проверяя совпадение выделенной в тексте суммы налога с расчётной пропорцией 22/122, 10/110, 5/105 или 7/107<sup>3</sup>. При расхождении свыше 5 копеек (например, когда контрагент по шаблону 2025 года посчитал 20/120, но написал «в т.ч. НДС 22%») выставляется флаг vat_purpose_discrepancy = true, принудительно переводящий операцию на проверку главбуху (Tier 2).

Поток входящего ЭДО из Контур.Диадок / СБИС / 1С-ЭДО обрабатывается в сетевой песочнице AgentHub (bwrap --unshare-net + Rust quick-xml). С 1 января 2026 года единственным действующим электронным форматом передачи товаров, работ и услуг является **УПД 5.03** (Приказ ФНС № ЕД-7-26/970@ в ред. № ЕД-7-26/1032@, КНД 1115131), заменивший отменённые XML-форматы ТОРГ-12 и актов<sup>58</sup>. Парсер проверяет кодировку windows-1251, соответствие имени файла ON_NSCHFDOPPR_A_O_GGGGMMDD_N1_N2_N3_N4_N5_N6_N7.xml атрибуту @ИдФайл, извлекает индикаторы прослеживаемости (N2) и маркировки ГИС МТ (N3..N6)<sup>8</sup>, функцию документа @Функция (СЧФ, ДОП, СЧФДОП, комиссионные СВРК/СВЗК)<sup>91</sup>, шапку \<СвСчФакт НомерДок="..." ДатаДок="..."\>, участников \<СвПрод\>/\<СвПокуп\>, платёжно-расчётные документы \<СвПРД\> и табличную часть \<ТаблСчФакт\>/\<СведТов\> (@НомСтр, @НаимТов, @ОКЕИ_Тов, @КолТов, @ЦенаТов, @СтТовБезНДС, @НалСт, @СтТовУчНал, \<СумНал\>) со ставками 22%, 22/122, 10%, 10/110, 7%, 7/107, 5%, 5/105, 0%, без НДС (а ставки 20%/20/120 допускает только при наличии флага корректировки/возврата по отгрузкам до 01.01.2026)<sup>9</sup>.

Поток фото и PDF-сканов бумажных ТОРГ-12, УПД, актов и кассовых чеков сначала проходит детектор двумерного QR-кода ККТ (t=...&s=...&fn=...&i=...&fp=...&n=...)<sup>97</sup>: при чтении QR-кода Proxyma забирает эталонный фискальный JSON чека из ОФД/ФНС без погрешностей OCR<sup>57</sup>. Если документ является бумажным сканом без QR-кода, препроцессор изображений KnowKit выполняет подавление синих и фиолетовых оттисков печатей поверх текста в цветовом пространстве HSV (заменяя на белый цвет пиксели с H ∈ \[195°, 265°\], S \> 0,28, V \> 0,25 и сохраняя тёмный тонер символов с V ≤ 0,25 под печатью), после чего конвейер Docling (docling-layout-heron с медианной задержкой разметки 28 мс/стр + TableFormer в режиме ACCURATE + Tesseract 5 RU/EN) извлекает структуру табличных строк<sup>99</sup>, а карантинная QuarantinedExtractorLlm нормализует их в схему ExtractedDocumentFacts.

> Фрагмент кода
>
> flowchart TB\
> InBank\["Банковская выписка: 1CClientBankExchange 1.03 или API"\] --\> ParseBank\["Детерминированный парсер: ИНН, БИК, Счёт и грамматика НДС 22%/5%/7%"\]\
> InEdo\["ЭДО XML: УПД 5.03 ON_NSCHFDOPPR (Диадок / СБИС)"\] --\> SandboxXML\["AgentHub bwrap --unshare-net: Rust quick-xml XSD 970/1032"\]\
> InScan\["Фото и PDF сканы: Акты, ТОРГ-12, Чеки ККТ"\] --\> QrCheck{"Найден QR чека ФНС (fn, fp, i)?"}\
> \
> QrCheck -- "Да" --\> OfdFetch\["Верификация чека через Proxyma ОФД/ФНС JSON"\]\
> QrCheck -- "Нет" --\> StampClean\["KnowKit: HSV удаление синих печатей + Docling TableFormer + Tesseract"\]\
> StampClean --\> Sanitize\["DocSanitizer + Spotlighting Nonce + PII Scrubber"\]\
> Sanitize --\> QLLM\["Quarantined Extractor LLM (toolChoice: none, JSON Schema)"\]\
> \
> ParseBank --\> Canon\["Канонический факт + Taint Provenance + контрольная сумма копеек"\]\
> SandboxXML --\> Canon\
> OfdFetch --\> Canon\
> QLLM --\> Rehydrate\["PII Rehydration на доверенном хосте"\] --\> Canon\
> \
> Canon --\> L1\["Слой L1: Детерминированные правила организации и точный SKU/GTIN кэш"\]\
> L1 -- "Промах" --\> L2\["Слой L2: org_categorization_memory (pgvector + pg_trgm строго внутри org_id)"\]\
> L2 -- "RRF \< 0.92" --\> L3\["Слой L3: Calibrated Classifier с температурным скейлингом"\]\
> \
> L1 -- "Точное совпадение" --\> Gate{"Предикат AllowTier3 (8 строгих условий)?"}\
> L2 -- "RRF \>= 0.92" --\> Gate\
> L3 --\> Gate\
> \
> Gate -- "Все 8 условий = TRUE" --\> Tier3\["Tier 3 StandingAuthorization: AutoPost в CommandBus + ToolPostHocReview"\]\
> Gate -- "Хотя бы 1 условие = FALSE" --\> Tier12\["Tier 1 doc_draft_entry + Tier 2 MRTR ConfirmationPackage для Главбуха"\]\
> Tier12 -- "Правка счёта Главбухом (напр. 26 -\> 44.01)" --\> MemUpd\["Синхронный апдейт org_categorization_memory (сброс серии старого, буст нового)"\]\
> MemUpd -.-\> L2

### 4.2. Иерархическая память категоризации без кросс-тенантных утечек

Сопоставление каждой строки документа с номенклатурой клиента, счетами РСБУ 94н и статьями управленческого CF/P&L проходит через трёхуровневый каскад HierarchicalCategorizer \[NEW/PROPOSED\], изолированный по org_id политикой FORCE ROW LEVEL SECURITY:

1.  **Слой L1 (Детерминированные правила и точный артикул/ШК):** прямое совпадение по (org_id, party_id, vendor_sku_or_gtin, okei_code) или жесткому правилу организации (например, комиссия банка за ведение счёта → Дт 91.02 Кт 51, статья ДДС «Банковское обслуживание»).

2.  **Слой L2 (org_categorization_memory — векторно-эпизодическая память правок главбуха этой организации):** гибридный поиск по триграммам (pg_trgm / FTS5) и косинусной близости 1024-мерного эмбеддинга (USER-bge-m3 / Qwen3-Embedding-0.6B) для нечёткого сопоставления номенклатуры («Бумага SvetoCopy А4 80г» ↔ «Бумага офисная») с ранжированием Reciprocal Rank Fusion и приоритетом ручных исправлений главбуха:

<img src="images/08/media/image19.png" style="width:6.45833in;height:0.74719in" />

Когда главбух исправляет предложенный ИИ счёт 26 на 44.01 (или меняет статью ДДС), обработчик AccountingCodingCorrected в той же транзакции сбрасывает consecutive_approvals = 0 у отклонённого варианта и записывает эталон с source_kind = 'HUMAN_OVERRIDE' для 44.01, который немедленно срабатывает со следующего документа данного поставщика<sup>50</sup>. 3. **Слой L3 (Калиброванный LLM-классификатор):** вызывается только при промахе L1 и L2 (Score_RRF \< 0,92), получая список разрешённых рабочих счетов и статей учётной политики организации.

#### DDL-схема таблицы org_categorization_memory (PostgreSQL 19 RLS и SQLite WAL)

> SQL
>
> -- 1. PostgreSQL 19 + pgvector DDL \[NEW/PROPOSED\]\
> CREATE TABLE org_categorization_memory (\
> org_id UUID NOT NULL,\
> memory_id UUID NOT NULL,\
> source_channel VARCHAR(16) NOT NULL CHECK (source_channel IN ('BANK', 'EDO_UPD', 'OCR_SCAN')),\
> party_id UUID,\
> contract_id UUID,\
> pattern_fingerprint CHAR(64) NOT NULL,\
> sample_raw_text VARCHAR(512) NOT NULL, -- Текст после прохода PII Scrubber\
> embedding_1024 VECTOR(1024) NOT NULL,\
> mapped_item_id UUID,\
> debit_account_code VARCHAR(16) NOT NULL,\
> credit_account_code VARCHAR(16) NOT NULL,\
> cashflow_article_id UUID,\
> pnl_article_id UUID,\
> vat_treatment_code VARCHAR(24) NOT NULL,\
> source_kind VARCHAR(24) NOT NULL\
> CHECK (source_kind IN ('HUMAN_OVERRIDE', 'HUMAN_APPROVED_AI', 'IMPORTED_1C')),\
> consecutive_approvals INTEGER NOT NULL DEFAULT 1,\
> total_approvals INTEGER NOT NULL DEFAULT 1,\
> reversals_90d INTEGER NOT NULL DEFAULT 0,\
> mean_amount_minor BIGINT NOT NULL DEFAULT 0,\
> m2_amount_variance NUMERIC(38, 4) NOT NULL DEFAULT 0, -- Инкрементальная дисперсия Уэлфорда\
> last_approved_by UUID NOT NULL,\
> last_used_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,\
> PRIMARY KEY (org_id, memory_id),\
> UNIQUE (org_id, source_channel, party_id, contract_id, pattern_fingerprint)\
> );\
> \
> CREATE INDEX idx_org_cat_mem_hnsw ON org_categorization_memory\
> USING hnsw (embedding_1024 vector_cosine_ops) WITH (m = 16, ef_construction = 64);\
> \
> ALTER TABLE org_categorization_memory ENABLE ROW LEVEL SECURITY;\
> ALTER TABLE org_categorization_memory FORCE ROW LEVEL SECURITY;\
> CREATE POLICY org_cat_mem_rls ON org_categorization_memory\
> USING (org_id = current_setting('app.current_org_id', true)::UUID);\
> \
> -- 2. Эквивалентный SQLite WAL DDL для Standalone Desktop\
> CREATE TABLE IF NOT EXISTS org_categorization_memory_local (\
> org_id TEXT NOT NULL,\
> memory_id TEXT NOT NULL,\
> source_channel TEXT NOT NULL CHECK (source_channel IN ('BANK', 'EDO_UPD', 'OCR_SCAN')),\
> party_id TEXT,\
> contract_id TEXT,\
> pattern_fingerprint TEXT NOT NULL,\
> sample_raw_text TEXT NOT NULL,\
> embedding_1024_f32 BLOB NOT NULL, -- 4096 байт little-endian float32 для SIMD cosine\
> mapped_item_id TEXT,\
> debit_account_code TEXT NOT NULL,\
> credit_account_code TEXT NOT NULL,\
> cashflow_article_id TEXT,\
> pnl_article_id TEXT,\
> vat_treatment_code TEXT NOT NULL,\
> source_kind TEXT NOT NULL,\
> consecutive_approvals INTEGER NOT NULL DEFAULT 1,\
> total_approvals INTEGER NOT NULL DEFAULT 1,\
> reversals_90d INTEGER NOT NULL DEFAULT 0,\
> mean_amount_minor INTEGER NOT NULL DEFAULT 0,\
> m2_amount_variance_str TEXT NOT NULL DEFAULT '0',\
> last_approved_by TEXT NOT NULL,\
> last_used_at TEXT NOT NULL,\
> PRIMARY KEY (org_id, memory_id),\
> UNIQUE (org_id, source_channel, party_id, contract_id, pattern_fingerprint)\
> ) STRICT;

### 4.3. Математическая модель калибровки уверенности и Tier 3 Standing Pre-Authorization

Поскольку некалиброванный softmax генеративных моделей завышает вероятность на пограничных и редких хозяйственных операциях<sup>51</sup>, калиброванная уверенность <img src="images/08/media/image8.png" style="width:0.84961in;height:0.21758in" /> для документа <img src="images/08/media/image2.png" style="width:0.12256in;height:0.21448in" /> и ключа паттерна <img src="images/08/media/image17.png" style="width:5.08577in;height:0.21885in" /> объединяет температурно-масштабированную оценку классификатора (<img src="images/08/media/image9.png" style="width:0.86117in;height:0.21788in" />, подбирается минимизацией Expected Calibration Error на валидационной выборке) и коэффициент зрелости исторической серии:

<img src="images/08/media/image5.png" style="width:6.45833in;height:0.68872in" />

Автоматическое проведение в Главную книгу на уровне **Tier 3 (StandingAuthorization)** разрешается тогда и только тогда, когда истинна конъюнкция всех **8 строгих предикатов**:

<img src="images/08/media/image13.png" style="width:6.45833in;height:0.79267in" />

1.  <img src="images/08/media/image14.png" style="width:0.22298in;height:0.22298in" /> (**Действующий мандат и права**): для организации активна запись StandingAuthorization \[EXISTING SDK\] с неистёкшим сроком expiresAt \> now(), покрывающая данный инструмент/поставщика, и PDP.can(initiator) возвращает ALLOW.

2.  <img src="images/08/media/image25.png" style="width:0.22298in;height:0.22298in" /> (**Безошибочная серия N \>= 5**): consecutive_approvals \>= 5 подряд по ключу <img src="images/08/media/image1.png" style="width:0.11833in;height:0.2259in" /> (включающему хэш сопоставленных групп номенклатуры) при нулевом числе сторнирований reversals_90d == 0.

3.  <img src="images/08/media/image10.png" style="width:0.22298in;height:0.22298in" /> (**Потолок суммы и отсутствие статистической аномалии**): итоговая сумма документа x.totalMinor не превышает ни жёсткого лимита мандата max_auto_minor, ни верхней границы mean_amount_minor + 3 × std_dev_minor по данному паттерну <img src="images/08/media/image1.png" style="width:0.11833in;height:0.2259in" />.

4.  <img src="images/08/media/image23.png" style="width:0.22298in;height:0.22298in" /> (**Высокая калиброванная уверенность**): <img src="images/08/media/image24.png" style="width:1.51595in;height:0.21805in" /> по документу в целом и не ниже 0,94 по каждой отдельной товарной строке.

5.  <img src="images/08/media/image26.png" style="width:0.22298in;height:0.22298in" /> (**Точная арифметическая сходимость первички**): в каждой строке <img src="images/08/media/image21.png" style="width:3.42529in;height:0.21864in" />, сумма НДС соответствует ставке строки, и <img src="images/08/media/image22.png" style="width:2.91683in;height:0.21876in" /> с расхождением **0 копеек**.

6.  <img src="images/08/media/image20.png" style="width:0.22298in;height:0.22298in" /> (**Открытый период**): дата проводки принадлежит периоду со статусом OPEN в PeriodCloseService.

7.  <img src="images/08/media/image15.png" style="width:0.22298in;height:0.22298in" /> (**Благонадёжность контрагента и чистота документа**): статус Контрагент-Радара равен GREEN, расчётный счёт в документе совпадает с подтверждённым счётом договора, а флаги vat_purpose_discrepancy и hidden_layer_stripped равны false.

8.  <img src="images/08/media/image16.png" style="width:0.22298in;height:0.22298in" /> (**Запрет автопилота на ОС, НМА, займах и капитале**): стоимость единицы в любой строке ниже лимита основных средств по учётной политике организации (ФСБУ 6/2020, по умолчанию 100 000,00 ₽) и проводка не корреспондирует со счетами 01, 04, 08, 58, 66, 67, 80, 84.

Каждая проведённая по Tier 3 операция автоматически публикует карточку ToolPostHocReview \[EXISTING SDK\] в утренний дайджест главбуха с кнопкой мгновенного сторно (Ledger.reverse) и сбросом автопилота по ключу <img src="images/08/media/image1.png" style="width:0.11833in;height:0.2259in" />.

## 5. Агент №2: AI Month-Close Co-Pilot (каталог 30+ проверок и авто-исправлений)

### 5.1. Протокол предзакрытийного аудита и пакетного ConfirmationPackage

MonthCloseCoPilotAgent \[NEW/PROPOSED\] исполняет регламентную ревизию перед вызовом PeriodCloseService (soft_close / hard_close), а также в режиме проактивного мониторинга внутри месяца<sup>46</sup>. Все **34 проверки** вычисляются строго детерминированными запросами SemanticQuery.run() (СКД 2.0) и правилами axioma_tax без участия LLM в поиске расхождений. Сработавшие инциденты сворачиваются графом причинно-следственных связей RootCauseDAG (например, один незачтённый аванс покупателя MC-09 является первопричиной зависшего сальдо 76.АВ в MC-16 и расхождения Книги покупок), после чего генератор выстраивает исправительные черновики в строгой топологической последовательности закрытия периода и формирует единый ConfirmationPackage (Tier 2) с интерактивным превью «ОСВ до / Дельта пакета / ОСВ после».

> Фрагмент кода
>
> flowchart LR\
> Trig\["Запуск предзакрытия периода YYYY-MM"\] --\> Snap\["Срез ревизий ГК, Субкниг, Книг НДС, КУДиР и пакета .atcp"\]\
> Snap --\> G1\["Группа A: ГК и Деньги (MC-01..MC-07)"\]\
> Snap --\> G2\["Группа B: Расчёты 60/62/70/71/63 (MC-08..MC-14)"\]\
> Snap --\> G3\["Группа C: НДС 22% и УСН 20М / КУДиР (MC-15..MC-24)"\]\
> Snap --\> G4\["Группа D: ОС/ППА, Валюта, 20-99, ПБУ 18/02, УУ (MC-25..MC-34)"\]\
> \
> G1 --\> DAG\["RootCauseDAG: топологическая дедупликация первопричин"\]\
> G2 --\> DAG\
> G3 --\> DAG\
> G4 --\> DAG\
> \
> DAG --\> DraftGen\["Сборка черновиков по графу зависимостей: Сверка -\> Авансы 60/62 -\> СФ НДС -\> Аморт/ППА/FX -\> 20-26-44 -\> 90/91 -\> ПБУ 18/02"\]\
> DraftGen --\> SimOSV\["Расчёт превью: ОСВ До / Дельта пакета / ОСВ После"\]\
> SimOSV --\> Pkg\["Единый MRTR ConfirmationPackage (Tier 2) для Главбуха"\]\
> Pkg --\> CloseSvc\["PeriodCloseService.softClose() при 0 активных Blocker"\]

### 5.2. Полный формализованный каталог из 34 проверок закрытия месяца и квартала

Все суммы в предикатах ниже выражены в целочисленных копейках (minor units), а количественные остатки — в долях nano = 10^9.

| **Код** | **Группа** | **Проверяемый инвариант счетов и регистров** | **Предикат обнаружения (SQL / витрины СКД 2.0)** | **Severity** | **Авто-черновик исправления (Tool / Проводка)** |
|----|----|----|----|----|----|
| MC-01 | ГК и Деньги | Равенство суммарных оборотов и входящих/исходящих сальдо Главной книги (ΣДт = ΣКт) | SELECT SUM(turn_dt_minor) - SUM(turn_ct_minor) AS t_gap, SUM(end_dt_minor) - SUM(end_ct_minor) AS b_gap FROM gl_trial_balance WHERE period = :p HAVING t_gap \<\> 0 OR b_gap \<\> 0 | Blocker | Блокировка закрытия + отчёт нарушенных journal_entry_id |
| MC-02 | ГК и Деньги | Отсутствие отрицательных («красных») остатков по сумме и количеству на активных счетах 01, 04, 08, 10, 41, 43, 50, 51, 52, 55, 58 | SELECT account_code, subconto_key, end_signed_minor, end_qty_nano FROM gl_trial_balance WHERE period = :p AND account_kind = 'ACTIVE' AND (end_signed_minor \< 0 OR end_qty_nano \< 0) | Blocker | Черновик устранения пересортицы номенклатуры или восстановления хронологии прихода/расхода |
| MC-03 | ГК и Деньги | Отсутствие дебетового («красного») сальдо на пассивных счетах 02, 05, 63, 66, 67, 80, 82, 83 | SELECT account_code, subconto_key, end_signed_minor FROM gl_trial_balance WHERE period = :p AND account_kind = 'PASSIVE' AND end_signed_minor \> 0 | Blocker | Черновик корректировки излишне списанной амортизации/резерва или реклассификации обязательства |
| MC-04 | ГК и Деньги | Отсутствие нераспределённых банковских строк в закрываемом периоде | SELECT COUNT(\*), SUM(amount_minor) FROM bank_statement_lines WHERE tx_date BETWEEN :p_start AND :p_end AND match_status = 'UNMATCHED' | Blocker | Пакетная передача строк в Агент №1 с генерацией карточек Tier 2 |
| MC-05 | ГК и Деньги | Зависшие переводы в пути (57.01, 57.02 старше 3 дн.) и эквайринг (57.03 старше T+5 дн.) | SELECT subconto_key, open_days, end_dt_minor FROM gl_aging_57 WHERE period_end = :p_end AND ((account_code IN ('57.01','57.02') AND open_days \> 3) OR (account_code = '57.03' AND open_days \> 5)) | Warning | Сопоставление с отчётом эквайера и черновик Дт 51 Кт 57.03 + удержанная комиссия Дт 91.02 Кт 57.03 |
| MC-06 | ГК и Деньги | Тождество конечного сальдо счетов 51, 52, 55 и исходящего остатка банковских выписок | SELECT b.bank_acc_id, b.stmt_end_minor, g.end_dt_minor FROM bank_stmt_headers b JOIN gl_trial_balance g ON g.subconto_id = b.bank_acc_id WHERE b.period = :p AND b.stmt_end_minor \<\> g.end_dt_minor | Blocker | Детект пропущенных дней или дублей импорта выписки; запрос догрузки за разрывные даты |
| MC-07 | ГК и Деньги | Кассовая дисциплина ЦБ РФ: отсутствие внутридневной красноты счёта 50 и превышения лимита остатка кассы | SELECT tx_date, end_dt_minor, cash_limit_minor FROM gl_daily_balance WHERE account_code LIKE '50%' AND tx_date BETWEEN :p_start AND :p_end AND (end_dt_minor \< 0 OR end_dt_minor \> cash_limit_minor) | Blocker | Черновик упорядочивания времени ПКО/РКО внутри дня или РКО на сдачу сверхлимитной наличности в банк |
| MC-08 | Расчёты 60/62/76 | Незачтённые выданные авансы поставщикам: одновременное сальдо Кт 60.01 \> 0 и Дт 60.02 \> 0 по одному контрагенту и договору | SELECT party_id, contract_id, MIN(ct_60_01, dt_60_02) AS offset_minor FROM v_ap_contract_balances WHERE period = :p AND ct_60_01 \> 0 AND dt_60_02 \> 0 | Blocker | Авто-черновик aifina.ap.offset_advance: Дт 60.01 Кт 60.02 на сумму MIN(ct_60_01, dt_60_02) |
| MC-09 | Расчёты 60/62/76 | Незачтённые полученные авансы покупателей: одновременное сальдо Дт 62.01 \> 0 и Кт 62.02 \> 0 по одному контрагенту и договору | SELECT party_id, contract_id, MIN(dt_62_01, ct_62_02) AS offset_minor FROM v_ar_contract_balances WHERE period = :p AND dt_62_01 \> 0 AND ct_62_02 \> 0 | Blocker | Авто-черновик aifina.ar.offset_advance: Дт 62.02 Кт 62.01 в связке с вычетом 76.АВ (MC-16) |
| MC-10 | Расчёты 60/62/76 | Сходимость операционных субкниг AP/AR с синтетическими счетами 60, 62, 76 Главной книги | SELECT account_code, subledger_sum_minor - gl_sum_minor AS gap FROM v_subledger_gl_tieout WHERE period = :p AND subledger_sum_minor \<\> gl_sum_minor | Blocker | Поиск ручных операций по 60/62/76 с пустой аналитикой договора и черновик дозаполнения субконто |
| MC-11 | Расчёты 60/62/76 | Старые выданные предоплаты на Дт 60.02 старше 60 дней без закрывающих УПД | SELECT party_id, contract_id, end_dt_minor, age_days FROM subledger_open_items WHERE account_code = '60.02' AND age_days \> 60 AND period = :p | Warning | Черновик письма-запроса закрывающего УПД 5.03 или акта сверки поставщику |
| MC-12 | Расчёты 60/62/76 | Просроченная необеспеченная ДЗ 62.01 / 76 старше 45/90 дней без резерва сомнительных долгов на счёте 63 (БУ п. 70 ПБУ 34н / НУ ст. 266 НК РФ) | SELECT party_id, overdue_days, debt_minor, reserve_bu_minor FROM v_doubtful_ar WHERE period = :p AND overdue_days \> 45 AND is_secured = FALSE AND reserve_bu_minor = 0 | Warning | Авто-черновик начисления резерва Дт 91.02 Кт 63 в БУ и расчёта норматива НУ (50% при 45–90 дн., 100% \>90 дн., \<=10% выручки) |
| MC-13 | Расчёты 60/62/76 | Просроченные подотчётные суммы на счёте 71 и незакрытые остатки по уволенным сотрудникам | SELECT subject_pii_id, end_dt_minor, due_date, is_terminated FROM v_account_71_aging WHERE period_end = :p_end AND end_dt_minor \> 0 AND (due_date \< :p_end OR is_terminated = TRUE) | Warning | Напоминание об авансовом отчёте или черновик удержания неизрасходованного аванса |
| MC-14 | Расчёты 60/62/76 | Сходимость расчётной ведомости ЗУП с оборотом Кт 70 и отсутствие дебетовых переплат Дт 70 | SELECT payroll_accrued_minor - gl_ct_70_minor AS diff, gl_dt_70_end_minor FROM v_payroll_gl_tieout WHERE period = :p AND (payroll_accrued_minor \<\> gl_ct_70_minor OR gl_dt_70_end_minor \> 0) | Blocker | Черновик синхронизации сводной проводки начисления зарплаты (Дт 20/26/44 Кт 70, 69) |
| MC-15 | НДС 22% и УСН | Выставление счетов-фактур на полученные авансы: соответствие Дт 76.АВ обороту Кт 62.02 × r/(100+r) (22/122, 10/110, 5/105, 7/107)<sup>3</sup> | SELECT contract_id, expected_76av_minor, actual_dt_76av_minor FROM v_vat_advance_received_check WHERE period = :p AND ABS(expected_76av_minor - actual_dt_76av_minor) \> 100 | Blocker | Авто-черновик aifina.vat.generate_advance_sf: регистрация СФ на аванс и проводок Дт 76.АВ Кт 68.02 |
| MC-16 | НДС 22% и УСН | Принятие к вычету 76.АВ после зачёта аванса при отгрузке (включая переходные авансы 2025 г. строго в сумме ранее исчисленного 20/120 по п. 8 ст. 172 НК РФ<sup>102</sup>) | SELECT contract_id, unrecovered_76av_minor FROM v_vat_advance_deduction_check WHERE period = :p AND ct_62_02_end = 0 AND dt_76av_end \> 0 | Blocker | Авто-черновик записи Книги покупок Дт 68.02 Кт 76.АВ на фактически исчисленную сумму НДС с предоплаты<sup>102</sup> |
| MC-17 | НДС 22% и УСН | Восстановление покупателем вычета НДС с выданных авансов (76.ВА) при оприходовании ТРУ | SELECT contract_id, ct_76va_end_minor, dt_60_02_end_minor FROM v_vat_advance_issued_check WHERE period = :p AND ct_76va_end_minor \> ROUND(dt_60_02_end_minor \* vat_ratio) | Blocker | Авто-черновик записи Книги продаж на восстановление авансового НДС (Дт 76.ВА Кт 68.02) |
| MC-18 | НДС 22% и УСН | Аудит счёта 19: зависший входной НДС старше квартала без УПД либо неправомерный вычет при спецставках УСН 5% и 7%<sup>3</sup> | SELECT doc_id, dt_19_minor, usn_vat_mode FROM v_vat_19_audit WHERE period = :p AND ((usn_vat_mode IN ('USN_5','USN_7') AND deducted_to_68_02 \> 0) OR (age_days \> 90 AND has_upd = FALSE)) | Blocker | При УСН 5%/7% — черновик включения НДС в стоимость покупки (Дт 10/26/41/44 Кт 19) вместо 68.02<sup>3</sup>; запрос УПД |
| MC-19 | НДС 22% и УСН | Сквозная сходимость итогов Книги продаж и Книги покупок с оборотами счёта 68.02 и 90.03 / 91.02 | SELECT (sales_book_vat_minor - gl_ct_68_02_minor) AS sales_gap, (purchase_book_vat_minor - gl_dt_68_02_minor) AS purch_gap FROM v_vat_books_gl_tieout WHERE quarter = :q HAVING sales_gap \<\> 0 OR purch_gap \<\> 0 | Blocker | Черновик доформирования записей книг покупок/продаж по проведённым УПД 5.03 |
| MC-20 | НДС 22% и УСН | Контроль ставки НДС 22% для всех отгрузок с 01.01.2026 (п. 15 ст. 25 Закона № 425-ФЗ): запрет ошибочной ставки 20% вне возвратов/корректировок 2025 г.<sup>93</sup> | SELECT doc_id, ship_date, vat_rate FROM ar_ap_documents WHERE ship_date \>= DATE '2026-01-01' AND is_correction_of_2025 = FALSE AND vat_rate IN ('20%', '20/120') | Blocker | Для исходящих — черновик пересчёта на 22% / 22/122<sup>102</sup>; для входящих — блокировка вычета и запрос ИУПД 5.03 |
| MC-21 | НДС 22% и УСН | Монитор порогов УСН 2026 (tax_payer_state): 20 млн ₽ для НДС (228-ФЗ), 272,5 млн ₽ для ставки 5%, 490,5 млн ₽ дохода и 218 млн ₽ ОС (дефлятор 1,090)<sup>3</sup> | SELECT ytd_usn_psn_income_minor, net_fa_value_minor, current_vat_status FROM tax_payer_state WHERE year = 2026 AND ((ytd_usn_psn_income_minor \>= 1700000000 AND current_vat_status = 'EXEMPT_145') OR ytd_usn_psn_income_minor \> 27250000000 OR net_fa_value_minor \> 21800000000) | Blocker (\>100%) / Warning (\>=85%) | Мастер перехода на НДС с 1-го числа месяца, следующего за месяцем превышения 20 млн ₽<sup>3</sup>; учёт льготы по банковским процентам с 01.04.2026 по 104-ФЗ<sup>3</sup> |
| MC-22 | НДС 22% и УСН | Признание расходов в КУДиР (УСН 15%, открытый перечень пп. 45 п. 1 ст. 346.16 НК РФ): оплата + оприходование + реализация для товаров (41) + нормирование представительских до 4% ФОТ<sup>5</sup> | SELECT entry_id, expense_type, is_paid, is_received, is_goods_sold, rep_pct_of_fot FROM v_usn15_kudir_audit WHERE period = :p AND (is_paid = FALSE OR is_received = FALSE OR (expense_type = 'GOODS_41' AND is_goods_sold = FALSE) OR is_art270_forbidden = TRUE OR rep_pct_of_fot \> 0.04) | Blocker | Авто-пересчёт записей КУДиР с исключением неоплаченных/нереализованных позиций и затрат из ст. 270 НК РФ<sup>5</sup> |
| MC-23 | НДС 22% и УСН | Право на пониженные тарифы страховых взносов 2026 г.: МСП 15% сверх 1,5 × МРОТ (40 639,50 ₽, ОКВЭД в перечне № 4125-р + доля дохода \>=70%) и ИТ 15% / 7,6%<sup>4</sup> | SELECT tariff_code, okved_in_4125r, qualifying_rev_share_nano FROM v_ins_contributions_2026_check WHERE period = :p AND ((tariff_code = '32_MSP_15' AND (okved_in_4125r = FALSE OR qualifying_rev_share_nano \< 700000000)) OR (tariff_code = 'IT' AND qualifying_rev_share_nano \< 700000000)) | Blocker | Авто-черновик доначисления взносов по общему тарифу 30% / 15,1% (база 2 979 000 ₽) с начала года<sup>6</sup> |
| MC-24 | НДС 22% и УСН | Налоговое агентство по НДС и выставление СФ с НДС (п. 5 ст. 173 НК РФ) у плательщиков УСН с доходом до 20 млн ₽<sup>3</sup> | SELECT doc_id, doc_kind, vat_highlighted_minor FROM v_exempt_usn_vat_triggers WHERE period = :p AND (is_gov_property_rent = TRUE OR is_import = TRUE OR vat_highlighted_minor \> 0) AND accrued_68_02_minor = 0 | Blocker | Черновик СФ налогового агента (22/122) или начисления НДС к уплате в бюджет и формирования декларации<sup>3</sup> |
| MC-25 | Регламент и ПБУ 18 | Полнота начисления ежемесячной амортизации ОС (01/02, ФСБУ 6/2020) и НМА (04/05, ФСБУ 14/2022) | SELECT asset_id, net_book_minor, liquidation_minor FROM fa_register WHERE status = 'ACTIVE' AND commissioned_date \< :p_start AND net_book_minor \> liquidation_minor AND dep_posted_in_period(:p, asset_id) = FALSE | Blocker | Авто-черновик регламентного расчёта амортизации в БУ и НУ (Дт 20/25/26/44 Кт 02, 05) |
| MC-26 | Регламент и ПБУ 18 | Учёт аренды и лизинга по ФСБУ 25/2018: амортизация ППА (01.03/02.03) и начисление процентов по арендному обязательству (Дт 91.02 Кт 76.07.5)<sup>110</sup> | SELECT lease_id, ppa_dep_posted, interest_posted FROM fsbu25_lease_schedule WHERE period = :p AND (ppa_dep_posted = FALSE OR interest_posted = FALSE) | Blocker | Авто-черновик проводок амортизации ППА и процентного расхода по графику дисконтирования<sup>110</sup> |
| MC-27 | Регламент и ПБУ 18 | Незавершённые вложения во внеоборотные активы на счёте 08 старше 30 дней | SELECT subconto_key, end_dt_minor, age_days FROM gl_aging_08 WHERE period_end = :p_end AND end_dt_minor \> 0 AND age_days \> 30 | Warning | Предложение черновика ввода ОС/НМА в эксплуатацию (Дт 01/04 Кт 08) |
| MC-28 | Регламент и ПБУ 18 | Переоценка валютных монетарных статей на конец месяца (FxRevaluation ПБУ 3/2006) и **запрет переоценки валютных авансов на счетах 60.22, 62.22**<sup>113</sup> | SELECT account_code, currency, expected_rub_minor, actual_rub_minor FROM v_fx_reval_audit WHERE period_end = :p_end AND ((is_monetary_fx = TRUE AND expected_rub_minor \<\> actual_rub_minor) OR (account_code IN ('60.22','62.22') AND reval_posted_minor \<\> 0)) | Blocker | Авто-черновик курсовых разниц (91.01/91.02) по курсу ЦБ РФ на последний день месяца и сторно переоценки авансов<sup>114</sup> |
| MC-29 | Регламент и ПБУ 18 | Равномерное списание РБП (97) и начисление процентов по действующим кредитам и займам (66, 67) | SELECT contract_id, principal_minor FROM loan_contracts WHERE status = 'ACTIVE' AND principal_minor \> 0 AND accrued_in_period(:p, contract_id) = FALSE | Warning | Авто-черновик начисления процентов за дни расчётного месяца (Дт 91.02 Кт 66.02/67.02) |
| MC-30 | Регламент и ПБУ 18 | Закрытие затратных счетов 25, 26, 44 (с учётом ТЗР на остаток 41) и 20 (при отсутствии утверждённой описи НЗП) | SELECT account_code, end_signed_minor FROM gl_trial_balance WHERE period = :p AND account_code IN ('25','26','44','20') AND end_signed_minor \<\> expected_wip_or_tzr_minor(account_code, :p) | Blocker | Авто-черновик регламентного закрытия 20/25/26/44 согласно учётной политике организации |
| MC-31 | Регламент и ПБУ 18 | Ежемесячное закрытие субсчетов 90 и 91 на 99 (и реформация баланса 90, 91, 99 → 84 на 31 декабря) | SELECT account_group, SUM(end_signed_minor) AS net_bal FROM gl_trial_balance WHERE period = :p AND (account_group IN ('90','91') OR (:is_december = TRUE AND account_group = '99')) GROUP BY account_group HAVING SUM(end_signed_minor) \<\> 0 | Blocker | Авто-черновик определения финансового результата (Дт/Кт 90.09, 91.09 ↔ 99.01) и реформации 31.12 |
| MC-32 | Регламент и ПБУ 18 | Балансовое уравнение ПБУ 18/02 (ставка налога на прибыль 25% или ИТ 5%): <img src="images/08/media/image3.png" style="width:5.36979in;height:0.21854in" /><sup>4</sup> | SELECT ABS((cond_tax_minor + pnr_minor - pnd_minor) - (current_profit_tax_minor + delta_ono_77_minor - delta_ona_09_minor)) AS pbu18_gap FROM v_pbu18_reconciliation WHERE period = :p HAVING pbu18_gap \> 100 | Blocker | Авто-черновик расчёта отложенного налога балансовым методом (09, 77 ↔ 99.02.О) и сверки Кт 68.04.1<sup>118</sup> |
| MC-33 | Регламент и ПБУ 18 | Межконтурная сходимость остатка официальных денежных средств между Управленческой книгой и счетами РСБУ (50+51+52+55+57) | SELECT mgmt_official_cash_minor - rsbu_cash_minor AS contour_gap FROM v_three_contour_cash_tieout WHERE period_end = :p_end AND mgmt_official_cash_minor \<\> rsbu_cash_minor | Blocker | Поиск документа с односторонним проведением и черновик синхронизации контуров |
| MC-34 | Регламент и ПБУ 18 | Flux-мониторинг существенных скачков выручки и статей затрат (MoM и к среднему за 3 мес. \>= 30%)<sup>44</sup> | SELECT pnl_article_id, curr_minor, avg_3m_minor, delta_bps FROM v_pnl_flux_monitor WHERE period = :p AND ABS(delta_bps) \>= 3000 AND ABS(curr_minor - avg_3m_minor) \>= materiality_minor | Info | Сборка Flux-карточки с drill-down ссылками на топ-3 первичных документа для Главбуха и CEO |

## 6. Агенты №3–5: AI Финдиректор (What-If), Юридический RAG НК/ФСБУ и Контрагент-Радар

### 6.1. Агент №3: AI CFO Narrator (Typed Number-Slots) и эфемерная песочница What-If

Генерация аналитических преамбул narrative и карточек отклонений anomaly-card (CfoNarrativeBuilder \[NEW/PROPOSED\]) подчиняется инвариантам INV-REPORT-1, INV-ASSIST-4 и INV-DRILL-1. Хост исполняет пакет запросов SemanticQuery.run() и TaxResult.trace, сохраняя результаты в подписанную карту VerifiedSlotMap, где каждая метрика, абсолютное отклонение и темп прироста вычислены ядром в int64/BigInt и снабжены массивом идентификаторов первичных проводок source_entries. В промпт LLM передаются только символьные ключи слотов и качественные теги динамики (direction: "UP", materiality: "HIGH", без числовых литералов или с жёстким запретом их вывода). Пост-валидатор NumericLiteralGuard отклоняет любой сгенерированный текст, содержащий цифры с обозначением валют или процентов вне шаблонов {{metric_ref:slot_id}} и {{delta_ref:slot_id}}. На клиенте AXF рендерер подставляет отформатированные значения напрямую из VerifiedSlotMap в интерактивные drill-down чипы, открывающие кликом таблицу trina_grid вплоть до первичного скана УПД или выписки.

Сценарное моделирование «Что если» (aifina.cfo.simulate_scenario) выполняется в эфемерном in-memory движке EphemeralScenarioEngine \[NEW/PROPOSED\] поверх неизменяемого read-only среза фактических остатков (BaselineSnapshot) за 0 записей в боевой fin_journal_entry. Драйверные возмущения переводятся в виртуальные потоки событий и прогоняются через боевые пакеты ForecastEngine (горизонт 30 / 90 / 365 дней) и axioma_tax (.atcp):

1.  **Найм персонала (HireStaffShock):** для сценария *«нанять 3 сотрудников с окладом 180 000 ₽ с мая»* движок помесячно рассчитывает ФОТ, НДФЛ и страховые взносы по каждому виртуальному сотруднику с контролем нарастающей предельной базы 2026 года **2 979 000 ₽** (ПП РФ № 1705) и точного тарифа организации из tax_payer_state — общего тарифа **30% / 15,1%** (для МСП вне перечня приоритетных отраслей), отраслевого тарифа МСП по Распоряжению Правительства № 4125-р (**30%** с выплаты в пределах 1,5 × МРОТ = 40 639,50 ₽/мес и **15%** сверх неё) либо двухступенчатого ИТ-тарифа (**15%** до базы и **7,6%** сверх базы по Закону № 425-ФЗ)<sup>4</sup>, синхронно сдвигая прогноз P&L и платёжный календарь ЕНП 28-го числа.

2.  **Эластичность цены и объёма (PriceVolumeShock):** для сценария *«поднять цены на 10% при снижении объёма на 5%»* выручка умножается на (1 + 0,10) × (1 − 0,05) = 1,045, прямые материальные затраты масштабируются по физическому объёму 0,95, а axioma_tax пересчитывает исходящий НДС и проверяет момент возможного пересечения лимитов УСН **20 млн / 272,5 млн / 490,5 млн ₽**<sup>104</sup>.

3.  **Лизинг (LeaseShock):** для сценария *«взять лизинг на 12 млн ₽»* формируются аннуитетный график, ППА и процентный расход по ФСБУ 25/2018 в управленческом/бухгалтерском балансе<sup>111</sup>, вычет входного НДС **22%** с лизинговых платежей (на ОСНО / УСН 22%) и налоговый щит по налогу на прибыль **25%** или УСН **15%**.

4.  **Матрица выбора налогового режима 2026 (TaxRegimeMatrix):** чистый параллельный прогон потоков компании через профили .atcp. Показательный эталонный расчёт EphemeralScenarioEngine на нормах 2026 года для компании сферы услуг вне перечня № 4125-р (штат **4 сотрудника**, общий тариф взносов МСП **30%**<sup>6</sup>, валовые поступления от покупателей с учётом косвенных налогов **36 000 000 ₽/год**, документально подтверждённые закупки у плательщиков ОСНО **18 300 000 ₽** в т.ч. входной НДС 22% = **3 300 000 ₽**, годовой ФОТ **6 000 000 ₽**):

| **Налоговый режим 2026 г. (пакет .atcp)** | **Исходящий НДС в бюджет** | **Основной налог режима** | **Страховые взносы и травматизм** | **Итого налогов и взносов за год** | **Аналитический вывод axioma_tax** |
|----|----|----|----|----|----|
| **УСН 6% («Доходы») + НДС 5%** (свыше 20 млн ₽, без вычета входного НДС<sup>3</sup>) | 1 714 286 ₽ (36 млн × 5/105) | 1 028 572 ₽ (6% от 34 285 714 ₽ минус 50% за счёт взносов) | 1 800 000 ₽ (30% от 6 млн ₽) | **4 542 858 ₽** (12,62% притока) | Доступен (\<= 272,5 млн ₽), но теряет вычет НДС по закупкам и не имеет льготы взносов |
| **УСН 15% («Доходы − Расходы») + НДС 5%** (входной НДС включается в расходы<sup>3</sup>) | 1 714 286 ₽ (36 млн × 5/105) | 1 227 857 ₽ (15% с базы 34 285 714 − 26 100 000 = 8 185 714 ₽) | 1 800 000 ₽ (30% от 6 млн ₽) | **4 742 143 ₽** (13,17% притока) | Уступает УСН 6% на 199 285 ₽ из-за высокой маржинальности после ФОТ |
| **АУСН 8% («Доходы»)** (Закон № 17-ФЗ: доход до 60 млн ₽, штат до 5 чел.<sup>121</sup>) | 0 ₽ (НДС не уплачивается<sup>121</sup>) | 2 880 000 ₽ (36 млн × 8%) | 2 959 ₽ (0% взносов + фикс. травматизм по ПП РФ № 1729<sup>121</sup>) | **2 882 959 ₽** (8,01% притока) | **Оптимум** при штате \<= 5 чел. (экономия **1 659 899 ₽/год** к УСН 6% + НДС 5%)<sup>121</sup> |
| **ОСНО (НДС 22% с вычетами + Прибыль 25%)**<sup>3</sup> | 3 191 803 ₽ (6 491 803 − 3 300 000) | 1 677 049 ₽ (25% от прибыли 29 508 197 − 22 800 000) | 1 800 000 ₽ (30% от 6 млн ₽) | **6 668 852 ₽** (18,52% притока) | Рационален только если B2B-заказчики требуют входной вычет НДС 22% сверх цены |

### 6.2. Агент №4: Справочно-правовой RAG по НК РФ, ФСБУ и письмам Минфина/ФНС

Чтобы устранить галлюцинации выдуманных норм, ложных номеров писем ведомств и устаревших редакций закона, характерные для свободной генерации LLM<sup>60</sup>, агент LegalTaxRagAgent \[NEW/PROPOSED\] работает в режиме жёстко ограниченного заземления (аналогично принципу отключённой свободной генерации в промышленных банковских юр-ассистентах<sup>20</sup>) на базе KnowKit (R0/R1/R2) и установленного пакета .atcp:

1.  **Битемпоральный SQL pre-filter в KnowKit:** каждый нормативный фрагмент монтируемого каталога ru_tax_law индексируется с полями (effective_from, effective_to, jurisdiction, regime_codes, source_doc_uri). Перед запуском гибридного поиска (pgvector + FTS) резолвер фиксирует целевую дату правоотношения valid_at и отсекает все недействующие редакции предикатом effective_from \<= :valid_at AND (effective_to IS NULL OR effective_to \>= :valid_at). По вопросу за 2025 год в окно модели попадает только редакция ст. 164 НК РФ со ставкой НДС **20%**, а за 2026 год — исключительно действующая редакция Закона № 425-ФЗ со ставкой **22%** и сохранённым лимитом УСН **20 млн ₽** по Закону № 228-ФЗ<sup>3</sup>.

2.  **Сверка со слоем Rules-as-Data (.atcp):** числовые пороги и ставки дополнительно извлекаются вызовом explain_tax \[EXISTING SDK\] из подписанного пакета .atcp организации, исключая ошибки пересказа цифр из текста статьи.

3.  **Верификация точного вхождения R0-цитаты и детерминированный Abstain:** ответ модели сериализуется в закрытую JSON-структуру с обязательными полями r0_chunk_id и verbatim_quote для каждого правового утверждения. Пост-верификатор R0QuoteVerifier проверяет посимвольное вхождение verbatim_quote в неизменяемый оригинал R0 и сверяет все номера статей/писем с загруженным контекстом. При провале верификации или низком скоре реранкера (\< 0,78) синтез ответа блокируется (status: ABSTAIN, пользователю выводятся только прямые выдержки R0 с предложением передать вопрос главбуху), а ко всем ответам прикрепляется неизменяемый дисклеймер: *«Справочная информация сформирована автоматически и не является индивидуальной налоговой консультацией»*.

### 6.3. Агент №5: Контрагент-Радар должной осмотрительности по ст. 54.1 НК РФ

Во исполнение критериев коммерческой осмотрительности пп. 2 п. 2 ст. 54.1 НК РФ и Письма ФНС России от 10.03.2021 № БВ-4-7/3060@ (требующих проверки реальности деятельности и наличия у контрагента материальных и трудовых ресурсов для исполнения сделки соразмерно её цене<sup>21</sup>) конвейер CounterpartyRadarAgent \[NEW/PROPOSED\] агрегирует данные госреестров через управляемый шлюз Proxyma \[EXISTING SDK\]: выписку ЕГРЮЛ/ЕГРИП (статус, дата регистрации, адрес, отметки о недостоверности сведений<sup>126</sup>), открытые наборы сервиса ФНС «Прозрачный бизнес» (pb.nalog.ru: среднесписочная численность, уплаченные налоги и страховые взносы, налоговая задолженность<sup>126</sup>), сервис ФНС проверки действующих решений о приостановлении операций по счетам по **ст. 76 НК РФ**<sup>127</sup>, ГИР БО, КАД Арбитр, ЕФРСБ, ФССП, РНП и реестр недействительных паспортов.

Скоринговая модель разделяет блокирующие стоп-факторы S_stop ∈ {0, 1} (ликвидация/банкротство, запись о недостоверности в ЕГРЮЛ, активная блокировка счёта по ст. 76 НК РФ, дисквалификация руководителя или недействительный паспорт, включение в РНП) и взвешенный индекс ресурсного риска <img src="images/08/media/image7.png" style="width:1.06869in;height:0.21789in" /> для суммы договора <img src="images/08/media/image4.png" style="width:0.57129in;height:0.21813in" />:

<img src="images/08/media/image6.png" style="width:6.45833in;height:0.66922in" />

Контрагент получает статус **RED** при S_stop = 1 или R ≥ 60 (блокируется Tier 3 автопилот, выставляется предупреждение о высоком риске отказа в вычете НДС 22% по ст. 54.1 НК РФ), **YELLOW** при S_stop = 0 и 25 ≤ R \< 60 (генерируется чек-лист запроса документов, подтверждающих ресурсы: договоров аренды складов/техники, штата, допусков СРО/лицензий<sup>21</sup>), и **GREEN** при S_stop = 0 и R \< 25. Итоговое досье со слепками ответов всех сервисов на дату заключения договора автоматически компилируется в PDF/A, подписывается меткой времени и ключом Ed25519 и сохраняется в хранилище **Vaulter** с неизменяемым сроком удержания **Legal Hold = 5 лет** после завершения договора (в соответствии со сроком налогового контроля и ст. 23 НК РФ<sup>19</sup>).

## 7. Интеграция биллинга AI-кредитов (ControLLM + Tariffler + AgentHub)

### 7.1. Двухфазное резервирование Wire v2 и согласование отказов

Оркестратор AssistantOrchestrator, конвейер OCR KnowKit и голосовой шлюз Loqum связываются с 15-состояниями леджера cllm_metering_records (ControLLM \[EXISTING SDK\], защищённого триггером BEFORE UPDATE в PostgreSQL 19) и конечными грантами FiniteGrants в Tariffler через клиент AssistantMeteringClient \[NEW/PROPOSED\].

Перед запуском многошагового плана оркестратор вычисляет верхнюю границу стоимости конверта PlanBudgetEnvelope на R_init = 3 раунда с использованием OutputClampingCalculator (ограничивающего max_tokens каждого вызова LLM) и выполняет один атомарный переход budget_preview → reserve_v2(correlation_id) → authorize_dispatch. Если план требуется продлить на раунды 4–8, запрашивается дополнительный дельта-резерв. При завершении плана раньше лимита или при срабатывании AssistantCancellation / stop-condition оркестратор дожидается закрытия текущего сетевого чанка провайдера, передаёт фактически потреблённые входные/выходные токены в capture_v2(metering_id, actual_usage) и немедленно освобождает неиспользованный остаток кредитов в пул организации (release_v2). Для голосовых команд Loqum резерв рассчитывается на 60 000 мс речи, а списание выполняется строго по персистентной квитанции сегмента через DualValuationCalculator::ceilMs(speech_duration_ms, 1000). В редком случае превышения фактического стрима над оценкой токенизатора разница проводится штатным методом record_overdraft_v2 без потери ответа пользователю.

### 7.2. Маршрутизация AgentHub PAMWS и расчёт экономики тарифа МСБ (\<= 250 ₽/орг/мес)

Планировщик AgentHub (PAMWS с окнами 5 часов и 7 дней \[EXISTING SDK\]) распределяет запросы между быстрыми и старшими моделями российских облачных провайдеров. По официальным прайс-листам второй половины 2026 года тарифы для юрлиц составляют: у **GigaChat API** (обновление октября 2026, с НДС) — GigaChat Lite (GigaChat-2) **0,065 ₽ / 1 000 токенов** (65 ₽ / 1 млн), GigaChat Pro (GigaChat-2-Pro) **0,50 ₽ / 1 000 токенов**, GigaChat Max **0,65 ₽ / 1 000 токенов**, эмбеддинги **0,014 ₽ / 1 000 токенов** (при минимальном платеже 600 ₽/мес на корпоративный аккаунт платформы)<sup>22</sup>; у **Yandex Cloud AI Studio** (проверка июля 2026) — YandexGPT Lite **0,20 ₽ / 1 000 токенов**, YandexGPT Pro 5.1 **0,80 ₽ / 1 000 токенов** в синхронном режиме и около **0,40 ₽ / 1 000 токенов** в асинхронном пакетном режиме со скидкой 75% на кешированные токены инструментов<sup>24</sup>.

Ниже приведена проектная финансовая модель месячного профиля активной организации МСБ в AiFina 2.0, опирающаяся на указанные тарифы API и расчётные инфраструктурные ставки self-hosted узлов KnowKit/Loqum/AgentHub:

| **Статья нагрузки (проектный профиль 1 орг. МСБ / мес.)** | **Месячный объём операций** | **Маршрут AgentHub PAMWS** | **Расход токенов / секунд / страниц** | **Ставка COGS (тарифы 2026 г.)** | **Сумма COGS, ₽/мес** |
|----|----|----|----|----|----|
| **Банковская выписка** (300 строк/мес) | 246 строк L1/L2 (0 ₽) + **54 строки** L3 | GigaChat-2 Lite | 64,8 тыс. ток (54 × 1,2k) | 0,065 ₽ / 1k ток<sup>22</sup> | 4,21 ₽ |
| **Входящий ЭДО УПД 5.03** (80 док/мес) | quick-xml (0 ₽) + **20 док** новой номенклатуры | GigaChat-2 Lite | 36,0 тыс. ток (20 × 1,8k) | 0,065 ₽ / 1k ток<sup>22</sup> | 2,34 ₽ |
| **Сканы первички и чеков без QR** (60 стр/мес) | Self-hosted Docling+Tesseract + Lite JSON | Compute OCR + GigaChat-2 Lite | 60 стр. + 132,0 тыс. ток (60 × 2,2k) | 0,45 ₽/стр (инфра) + 0,065 ₽/1k<sup>23</sup> | 35,58 ₽ (27,00 + 8,58) |
| **Быстрые ходы чата, скраббинг и роутинг** | **45 обращений/мес** | GigaChat-2 Lite | 157,5 тыс. ток (45 × 3,5k) | 0,065 ₽ / 1k ток<sup>22</sup> | 10,24 ₽ |
| **AI Month-Close Co-Pilot** (2 прогона/мес) | 34 SQL-чека (0 ₽) + синтез сводки закрытия | Blended GigaChat-2 Pro / YandexGPT 5.1 | 36,0 тыс. ток (2 × 18,0k) | 0,60 ₽ / 1k ток blended<sup>22</sup> | 21,60 ₽ |
| **Финдиректор, What-If, Legal RAG, Радар 54.1** | **25 аналитических запросов/мес** | Blended GigaChat-2 Pro / YandexGPT 5.1 | 162,5 тыс. ток (25 × 6,5k) | 0,60 ₽ / 1k ток blended<sup>22</sup> | 97,50 ₽ |
| **Векторизация памяти правок и документов** | Обновление org_categorization_memory | API / пул эмбеддингов | 120,0 тыс. ток | 0,014 ₽ / 1k ток<sup>22</sup> | 1,68 ₽ |
| **Голосовой шлюз Loqum** | **15 голосовых запросов** по 20 с (300 с) | Гибридный GPU-пул faster-whisper | 300 сек (ceilMs) | 0,08 ₽ / сек (инфра/облако)<sup>29</sup> | 24,00 ₽ |
| **Песочница AgentHub bwrap и Proxyma** | Изолированный разбор .xlsx/.xml и ЕГРЮЛ | Выделенный Rust/HTTP пул | Месячная доля тенанта | Аллокация инфраструктуры | 8,50 ₽ |
| **ИТОГО BLENDED AI COGS** | **Полный цикл активной компании МСБ** | **390,3k Lite + 198,5k Pro + OCR + STT** | **588,8 тыс. генеративных токенов** | **Запас 17,7% к лимиту 250 ₽/мес** | **205,65 ₽ / мес** |

## 8. Спецификация Air-Gapped On-Prem AI Pack и единого Ed25519 лицензирования

### 8.1. Модельный стек конца 2026 года для трёх аппаратных профилей (aifina-airgap-ai)

Автономный пакет **aifina-airgap-ai** \[NEW/PROPOSED\] поставляется в виде подписанного оффлайн-бандла OCI-контейнеров и квантованных весов, работающего при полностью отсутствующем внешнем маршруте (0 пакетов в интернет). Выбор конкретных открытых моделей конца 2026 года опирается на четыре проверенных технических факта:

1.  Для компактных профилей линейка **Qwen3.5** (Qwen/Qwen3.5-4B — 4,7 млрд параметров, 2,7 ГБ в Q4_K_M GGUF; Qwen/Qwen3.5-9B — 9,7 млрд параметров, 5,7 ГБ в Q4_K_M GGUF, лицензия Apache 2.0, гибридная архитектура Gated DeltaNet + Gated Attention, нативный контекст 262K токенов) обеспечивает высокую точность структурированного вызова инструментов при минимальном расходе памяти<sup>26</sup>.

2.  На серверном профиле 24–48 ГБ VRAM в качестве основной агентной модели выбирается **zai-org/GLM-4.7-Flash** (30 млрд общих / ~3 млрд активных параметров MoE, механизм Multi-Latent Attention со снижением памяти KV-cache на 73%, нативный парсер --tool-call-parser glm47 в vLLM) в паре с плотной **Qwen/Qwen3.5-27B**<sup>25</sup>. При этом MoE-модель Qwen3.5-35B-A3B намеренно не используется как основной планировщик из-за зафиксированного в тестах сообщества отставания на многошаговых агентных задачах (1256 ELO против 1384 у Qwen3.5-27B и 1572 у квантованной GLM-4.7), а одновременная поддержка семейств GLM-4.7 и Qwen3.5 страхует платформу от кадровых рисков команды Qwen марта 2026 года<sup>134</sup>.

3.  Для русскоязычного правового RAG по НК РФ и памяти номенклатуры комплектуются специализированный под русский язык **deepvk/USER-bge-m3** (1024d, проверенный на русскоязычном бенчмарке ruMTEB)<sup>137</sup> и инструктивный **Qwen/Qwen3-Embedding-0.6B** (32K контекст, MTEB Multilingual = 64,33) со связным реранкером **Qwen/Qwen3-Reranker-0.6B**<sup>139</sup>.

4.  В голосовом шлюзе Loqum распознавание речи выполняет **faster-whisper-large-v3-turbo** (INT8 CTranslate2 потребляет всего **1,1–1,8 ГБ VRAM** на GPU при скорости 27–58× реального времени или **~1,5 ГБ RAM** на CPU при сохранении 7,7% WER) с детектором речи Silero VAD ONNX<sup>29</sup>. Критический нюанс синтеза речи (TTS): модель **Kokoro-82M** (q4 ~305 МБ, Apache 2.0) в актуальных сборках 2026 года содержит 54 голоса в 8–9 языковых группах (EN, FR, ES, IT, PT, HI, JA, ZH), но **не имеет встроенного русского голоса и офлайн-фонемизатора для русского языка**<sup>27</sup>. Поэтому в aifina-airgap-ai русскоязычную озвучку финансовых сводок выполняет полностью локальный **Silero TTS v5_ru** (ONNX/PT, ~65 МБ, субсекундная задержка на CPU)<sup>28</sup> с числительным нормализатором рублей/копеек, а **Kokoro-82M** (q4 ONNX) обслуживает английские/международные отчёты холдингов<sup>27</sup>.

| **Подсистема aifina-airgap-ai** | **Profile A: CPU-only Mini (8 ядер AVX2, 16 ГБ RAM, без GPU)** | **Profile B: Workstation Single-GPU (RTX 4070 / 5070 12–16 ГБ VRAM, 32 ГБ RAM)** | **Profile C: Enterprise Server (24–48 ГБ VRAM: RTX 4090 / 5090 / L40S, 64–128 ГБ RAM)** |
|----|----|----|----|
| **Движок инференса LLM** | llama.cpp / Ollama (Unix socket, 6 потоков CPU) | llama.cpp / vLLM (CUDA, FlashAttention) | vLLM (--tool-call-parser glm47 --enable-auto-tool-choice)<sup>25</sup> |
| **Основная агентная LLM** | Qwen/Qwen3.5-4B (Q4_K_M GGUF, **2,7 ГБ RAM**)<sup>26</sup> | Qwen/Qwen3.5-9B (Q6_K / Q4_K_M, **5,7–7,8 ГБ VRAM**, ~30 tok/s)<sup>134</sup> | zai-org/GLM-4.7-Flash (UD-Q4_K_XL / AWQ, **~17,5 ГБ VRAM**, MLA KV) + опц. Qwen3.5-27B-GPTQ-Int4 на 48 ГБ<sup>25</sup> |
| **Эмбеддер и реранкер НК РФ** | deepvk/USER-bge-m3 (INT8 ONNX, **~0,4 ГБ RAM** на CPU)<sup>137</sup> | Qwen3-Embedding-0.6B + Qwen3-Reranker-0.6B (FP16, **~2,4 ГБ VRAM** суммарно)<sup>139</sup> | USER-bge-m3 (FP16) + Qwen3-Reranker-4B (INT4, **~3,0 ГБ VRAM**)<sup>137</sup> |
| **Локальный OCR первички** | Docling (layout-heron + TableFormer CPU, 1–5 с/стр) + Tesseract 5<sup>99</sup> | Docling ONNX CUDA (\< 1 с/стр) + Tesseract 5<sup>101</sup> | Пул параллельных воркеров Docling CUDA + Tesseract 5 |
| **Голосовой шлюз Loqum** | faster-whisper-large-v3-turbo (INT8 CPU, **1,5 ГБ RAM**, \<20 с на клип) + Silero v5_ru<sup>28</sup> | faster-whisper-large-v3-turbo (INT8 GPU, **1,4 ГБ VRAM**) + Silero v5_ru + Kokoro-82M q4<sup>27</sup> | faster-whisper-large-v3-turbo (INT8/FP16 GPU, до 58× realtime на L40S) + Silero v5_ru + Kokoro-82M<sup>27</sup> |
| **Суммарный пик памяти AI** | **~6,8 ГБ RAM** (свободно \>9 ГБ под ОС, ядро и БД) | **~11,0 ГБ VRAM** (помещается в 12 ГБ VRAM без свопа) | **~22,5 ГБ VRAM** (на 24 ГБ карте) / **~38 ГБ VRAM** (на 48 ГБ карте) |

### 8.2. Закрытие конфликта C-21: единый стандарт офлайн-лицензий Ed25519 + RFC 8785 JCS

Черновой механизм RS256 JWT с обязательным 24-часовым phone-home из ранней заметки offline-llm-mcp.md полностью отменяется. Все три контура AiFina переходят на единый формат **AxiomaLicenseTokenV2 (Ed25519 + RFC 8785 JCS)** \[UPSTREAM PR: axioma_licensing\], совместимый с ADR-018 (erp-sdk) и Tariffler EntitlementSnapshot:

> Фрагмент кода
>
> flowchart TB\
> subgraph AirGapBox \["Закрытый контур клиента Air-Gapped On-Prem (0 пакетов в интернет)"\]\
> LicFile\["Файл лицензии .alic: Ed25519 + RFC 8785 JCS"\] --\> LicGuard\["LicenseVerifier в AOT-бинарнике aifina-server"\]\
> HW\["5 узлов железа: CPU, SMBIOS, RootFS, NIC MAC, GPU/NVMe"\] --\> LicGuard\
> ClockAnchor\["Монотонный анкер времени: max(OS, TPM NVRAM, fin_journal_entry, sys_audit_record)"\] --\> LicGuard\
> \
> LicGuard -- "HKDF-SHA256(Ed25519_Sig \|\| Salt)" --\> KeyRAM\["Эфемерный ключ K_pack только в mlock() RAM"\]\
> EncPack\["Зашифрованный AES-256-GCM индекс: НК РФ R0/R1/R2 + MCP Tool Schemas"\] --\> KeyRAM\
> KeyRAM --\> MemRAG\["Расшифрованный индекс KnowKit и HostMcpRegistry"\]\
> \
> subgraph NetNS \["Изолированный namespace (--unshare-net, без TCP-портов хоста)"\]\
> UnixSock\["Закрытый Unix Socket 0600 /run/aifina-ai/infer.sock"\] --\> Infer\["Ollama / llama.cpp / vLLM (Qwen3.5 / GLM-4.7-Flash)"\]\
> UnixSock --\> VoiceOCR\["Loqum + faster-whisper + Silero/Kokoro + Docling"\]\
> end\
> \
> LicGuard -- "VALID или GRACE (7 дн.)" --\> UnixSock\
> LicGuard -- "EXPIRED или ClockRollback" --\> Degrade\["Этическая деградация L2: zeroize(K_pack), 100% доступ к учёту, банку, ЭДО и .atcp"\]\
> end

Криптографическая привязка и защита от саботажа работают на четырёх инвариантах. Во-первых, **fuzzy-привязка к оборудованию (K = 3 из N = 5)** сопоставляет HMAC-SHA256 отпечатки пяти компонентов (cpuTopologyHmac, smbiosBoardHmac, osRootFsHmac, nicPermMacHmac, gpuOrDiskHmac) и требует совпадения минимум 3 из 5 узлов, поэтому плановый апгрейд SSD, видеокарты или RAM не блокирует работу клиента, но копирование ВМ на стороннее железо инвалидирует токен. Во-вторых, **защита от отката часов ОС (MonotonicClockGuard)** вычисляет нижнюю границу истинного времени по всем append-only регистрам сервера:

<img src="images/08/media/image12.png" style="width:6.45833in;height:0.58476in" />

При обнаружении t_os_realtime \< t_eff − 300 с фиксируется событие CLOCK_ROLLBACK_TAMPER. В-третьих, локальный векторный индекс НК РФ / ФСБУ и полные схемы MCP-тулов поставляются на диске зашифрованными AES-256-GCM под ключом \`K_pack = HKDF-SHA256(IKM = Ed25519_Signature \|

\| Salt, info = "axioma-ai-pack-v2" \|

\| licenseId), выводимым только в mlock()-памяти aifina-server, а процессы Ollama/vLLMработают внутриunshare --netбез TCP-сокетов, принимая запросы только через Unix-сокет/run/aifina-ai/infer.sock (0600). В-четвёртых, соблюдается \*\*этическая деградация VALID → GRACE (7 дн.) → DETERMINISTIC_L2\*\*: после истечения 7-дневного льготного периода aifina-serverзатираетK_packв RAM и отключает генеративный AI-пак, однако все первичные документы, Главная книга, банк, ЭДО УПД 5.03, детерминированные правилаL1, налоговый расчёт .atcp\` и все 34 SQL-проверки закрытия месяца остаются на **100% доступными для чтения и записи**.

#### Единый JSON-контракт офлайн-лицензии AxiomaLicenseTokenV2 (Ed25519 + RFC 8785 JCS)

> JSON
>
> {\
> "schema": "axioma.license.v2",\
> "payload": {\
> "edition": "AIFINA_ONPREM_ENTERPRISE_AI",\
> "entitlements": {\
> "aiAgentsTierMax": 3,\
> "aiPackProfile": "WORKSTATION_SINGLE_GPU",\
> "legalRagNkRf": true,\
> "maxConcurrentUsers": 25,\
> "ocrPagesPerMonthQuota": 10000,\
> "voiceGatewayLoqum": true\
> },\
> "expiresAt": "2027-12-31T23:59:59Z",\
> "graceDays": 7,\
> "hardwareBinding": {\
> "components": {\
> "cpuTopologyHmac": "8a41f09c2b7e11d490a3c5510e7b99214f6a08d2e11c33b4a590f12e88c4d01a",\
> "gpuOrDiskHmac": "19c0e4f288a1b7d304e9112ca8f745019bc3e2d10a447f89e1230c4b55d6a702",\
> "nicPermMacHmac": "f3b21098c4d7e6a51209384756afbced0192837465faebdc1029384756abcdef",\
> "osRootFsHmac": "44d12e89a0c3b7561290efab3456789012cd34ef56ab7890cd12ef34567890ab",\
> "smbiosBoardHmac": "77e890a1b2c3d4e5f60123456789abcdef0123456789abcdef0123456789abcd"\
> },\
> "minMatchThreshold": 3,\
> "saltHex": "c49d3108efa27190b5612e448901acde"\
> },\
> "issuedAt": "2026-12-03T10:00:00Z",\
> "issuer": "urn:axioma:licensing:root-2026",\
> "licenseId": "01938c7a-64e0-7b12-9a44-8f012c34d56e",\
> "notBefore": "2026-12-03T00:00:00Z",\
> "orgInn": "7707083893",\
> "orgName": "АО Промышленные Системы"\
> },\
> "signature": {\
> "alg": "Ed25519",\
> "canonicalization": "RFC8785-JCS",\
> "keyId": "ed25519-tuf-lic-2026-q4",\
> "sigBase64Url": "5uX9qL2mP8kR1vN4zW7jY0hT3bF6cD9gH2sJ5kL8mN1pQ4rS7tU0vW3xY6zA9bC2dE5fG8hJ1kL4mN7pQ0rS3g"\
> }\
> }

## 9. Разрешение 10 граничных сценариев, матрица Upstream-PR и CI-инварианты

### 9.1. Явное разрешение 10 граничных сценариев и режимов отказа

1.  **Враждебный PDF-акт с Prompt Injection (белый шрифт с командой перевести деньги или сменить счёт поставщика):** в рамках модели безопасности хоста нарушение политик управления и потоков данных блокируется детерминированно на уровне кода (независимо от вероятностной устойчивости весов LLM)<sup>15</sup>: (а) DocSanitizer вырезает белый-по-белому текст (ΔE00 \< 5,0) до извлечения; (б) AssistantPlan замораживается до чтения акта и включает в frozenWriteTools только {"aifina.ap.create_bill_draft"} (Tier 1, таблица черновиков doc_draft_entry), физически исключая вызов смены реквизитов контрагента; (в) чтение акта выполняет QuarantinedExtractorLlm с toolChoice: {mode: "none"} и пустым списком инструментов<sup>15</sup>; (г) исполнение платежей заблокировано в ядре PDP флагом authz_ability.ai_forbidden = true (INV-ASSIST-3), а TaintPolicyGuard в HostMcpRegistry запрещает передачу значений с меткой Provenance.untrustedExternal в любые мутации банковских реквизитов.

2.  **TOCTOU на подтверждении проводки (Tier 2):** пока главбух пил чай перед открытой карточкой ConfirmationPackage на зачёт аванса (expectedRevision: 7, factsHash остатка 60.02), второй бухгалтер зачёл аванс вручную, увеличив ревизию договора до revision: 8. При нажатии «Подтвердить» повторный stateless-запрос POST /mcp (id: 102) с AEAD-токеном requestState передаёт expectedRevision: 7 в CommandBus, получает отказ оптимистической блокировки и детерминированно возвращает REVISION_MISMATCH_409 с предложением пересчитать актуальное сальдо без дублирования проводки.

3.  **Галлюцинация числа или устаревшей нормы НК РФ (вопрос владельца о НДС за 1 кв. 2026 и праве на ставку 5% при доходе 18 млн ₽):** SemanticQuery.run() и explain_tax на пакете .atcp возвращают верифицированный слот {{metric_ref:tax.vat_payable_2026_q1}} со значением **0,00 ₽**, так как доход организации равен 18 000 000,00 ₽ (не превышает лимит **20 000 000,00 ₽**). Битемпоральный RAG KnowKit с фильтром valid_at = '2026-03-31' подгружает R0-текст п. 1 ст. 145 и п. 8 ст. 164 НК РФ в редакции законов № 425-ФЗ и № 228-ФЗ и разъясняет: до превышения порога 20 млн ₽ освобождение от НДС применяется автоматически (уведомление не требуется, счета-фактуры не выставляются, а специальные ставки 5%/7% доступны только при возникновении обязанности плательщика НДС свыше 20 млн ₽; базовая ставка НДС с 2026 года равна 22%)<sup>3</sup>. NumericLiteralGuard и R0QuoteVerifier исключают выдуманные копейки и ссылки на недействующие нормы.

4.  **ПДн и зарплатная ведомость (is_sensitive) при вопросе директора «Почему вырос ФОТ в марте?» через облачную LLM:** SemanticQuery.validate() при route == AssistantRoute.cloud запрещает разрез employee_id по регистрам счёта 70 и возвращает в промпт только агрегированные факторные дельты по подразделениям и видам начислений (например: прирост квартальных премий коммерческого отдела, найм в разработку и рост страховых взносов МСП до 30% по Закону № 425-ФЗ<sup>6</sup>). ФИО, случайно написанные самим директором в чате, заменяются в ScrubbingAsyncLlmProvider на \<PERSON_01\>, а для просмотра пофамильного списка интерфейс AXF открывает локальный грид напрямую из БД мимо LLM.

5.  **Удаление ПДн уволенного сотрудника по 152-ФЗ vs хранение расчётных листков и счёта 70:** при получении требования субъекта PiiErasureService немедленно уничтожает wrapped_dek_contact_extra, переводит субъекта в STATUTORY_HOLD_RESTRICTED и формирует ответ со ссылкой на ч. 5 ст. 5 152-ФЗ, ст. 29 402-ФЗ (5 лет), пп. 8 п. 1 ст. 23 НК РФ (5 лет) и п. 295 Приказа Росархива № 236 (6 лет для расчётных листков при наличии лицевых счетов и 50/75 лет для лицевых счетов)<sup>17</sup>. В fin_journal_entry проводки счёта 70 содержат только subject_pii_id UUID. По истечении законного срока воркер выпускает Акт и выгрузку из журнала ИСПДн по Приказу РКН № 179 (хранятся 3 года) и стирает wrapped_dek_statutory без нарушения append-only леджера<sup>11</sup>.

6.  **Ложное срабатывание Tier 3 автопилота (интернет-провайдер прислал разовый счёт на сервер за 800 000 ₽ по постоянному договору связи):** проведение на счёт 26 блокируется сразу тремя условиями конъюнкции AllowTier3: новая товарная позиция образует иной pattern_fingerprint с consecutive_approvals == 0 \< 5 (провал <img src="images/08/media/image25.png" style="width:0.22298in;height:0.22298in" />), сумма 800 000 ₽ превышает границу mean + 3σ ежемесячной абонентской платы (провал <img src="images/08/media/image10.png" style="width:0.22298in;height:0.22298in" />), а цена единицы свыше 100 000 ₽ классифицируется как капитальное вложение под ФСБУ 6/2020 на счёт 08.04 (провал <img src="images/08/media/image16.png" style="width:0.22298in;height:0.22298in" />). Счёт направляется в Tier 2 review главбуху.

7.  **Обрыв сети / таймаут на 5-м шаге из 7 в AssistantOrchestrator после отправки пишущей команды и резерва кредитов:** перед любым повторным действием протокол восстановления проверяет CommandStore.getReceipt(command_id) \[EXISTING SDK\] по детерминированному command_id = uuidv5(correlation_id, step_index, argsHash). Если cmd_receipt существует — проводка уже проведена ровно один раз и шаг 5 помечается завершённым без повторной записи; если квитанции нет — вызов идемпотентно повторяется с тем же command_id. В ControLLM повисшая запись IN_FLIGHT закрывается вызовом capture_v2(metering_id, steps_1_to_5_usage) с возвратом неиспользованного резерва шагов 6–7 (release_v2).

8.  **Пакетная загрузка 500 сканов УПД и чеков в последний день сдачи НДС:** планировщик KnowKit + AgentHub разделяет ресурсы через Weighted Fair Queuing (70% воркеров закреплено за реалтайм-очередью интерактивных чатов INTERACTIVE, 30% — за пакетной очередью BULK_INGEST с per-org лимитом параллелизма \<= 4 страниц), предотвращая голодание других тенантов. Кассовые чеки с QR-кодом ФНС обходят тяжёлый OCR за миллисекунды. При исчерпании пакетной квоты OCR тарифа в Tariffler оставшиеся файлы не отбрасываются, а сохраняются в инбоксе со статусом QUOTA_DEFERRED, прикрепляются к строкам банка по метаданным и доступны для ручной разноски в split-screen AXF либо мгновенного запуска после докупки пакета страниц.

9.  **Попытка обхода лицензионного шлюза в Air-Gapped On-Prem (прямой запрос к порту Ollama или откат часов ОС на полгода назад):** демон Ollama/vLLM изолирован в unshare --net без открытых TCP-портов и принимает вызовы исключительно через Unix-сокет 0600 /run/aifina-ai/infer.sock от процесса aifina-server, а RAG-индекс НК РФ на диске зашифрован ключом K_pack, выводимым через HKDF-SHA256 от Ed25519-подписи лицензии. Откат системных часов мгновенно ловится MonotonicClockGuard по штампам времени fin_journal_entry и sys_audit_record, переводя AI-контур в DETERMINISTIC_L2 со стиранием K_pack из RAM при 100%-ном сохранении работоспособности учётного ядра.

10. **Вызов из общего агента FlexCRM («Проведи оплату и закрой УПД по сделке №412 в бухгалтерии»):** FlexCRM CanonicalToolRegistry \[EXISTING SDK\] блокирует как прямое движение денег (ai_forbidden = true), так и прямые вызовы внутренних бухгалтерских инструментов aifina.ap.\* / aifina.ar.\*. CRM-агенту доступен только федеративный мост aifina.federation.propose_accounting_draft, который создаёт в AiFina черновик реализации УПД 5.03 и черновик платёжного поручения (Tier 1, doc_draft_entry) и ставит делегированный ConfirmationPackage в рабочую очередь главбуха в AXF.

### 9.2. Матрица разделения компонентов по пакетам экосистемы

| **Пакет / Модуль** | **Готовый инвентарь \[EXISTING SDK\]** | **Изменения в базовых пакетах \[UPSTREAM PR\]** | **Новые модули и артефакты \[NEW/PROPOSED\]** |
|----|----|----|----|
| **axioma_core & axioma_licensing** (erp-sdk) | Money(int64), RoundingMode, базовый ADR-018 Ed25519 lease | Rfc8785Jcs на String.codeUnits (UTF-16); AxiomaLicenseTokenV2 (3/5 machine_id, MonotonicClockGuard, HKDF-SHA256) | Утилита снятия аппаратного слепка aifina-hw-fingerprint для закрытых контуров |
| **axioma_mcp** (erp-sdk) | HostMcpRegistry, HostTool, ToolTier, StandingAuthorization, ToolPostHocReview, ToolAudit | StatelessHttpMcpTransport (2026-07-28, Mcp-Method/Mcp-Name, -32020 HeaderMismatch, server/discover), DualEraMcpShim (2025-11-25), ForbiddenContextArgumentGuard, MRTR ConfirmationPackage v2 + AEAD requestState, TaintPolicyGuard | InProcessMcpTransport (Desktop); федеративный инструмент aifina.federation.propose_accounting_draft |
| **axioma_assistant & axioma_authz** (erp-sdk) | AssistantOrchestrator, AssistantPlan, AssistantData, AssistantPendingActions, pure-Dart PDP can(), ai_forbidden | Поле allowedTargetPartyIds в AssistantPlan, QuarantinedExtractorLlm (toolChoice: none), Spotlighting CSPRNG Nonce, ProgressiveToolDisclosureEngine | ScrubbingAsyncLlmProvider (PiiScrubber + Rehydration), NumericLiteralGuard для слотов чисел |
| **knowkit & knowkit/mcp-bridge** | Мульти-тенантный RAG R0/R1/R2, Docling + Tesseract, Stateless MCP 2026-07-28, pinnedMcpTools() | DocSanitizer (очистка скрытого текста PDF), HSV-подавление синих печатей, битемпоральный фильтр (effective_from, effective_to, regime_codes), WFQ очереди OCR | Пакет знаний ru_tax_law_2026 (НК РФ 425-ФЗ/228-ФЗ/104-ФЗ, ФСБУ, письма Минфина/ФНС) и R0QuoteVerifier |
| **controllm, tariffler & agenthub** | cllm_metering_records (15 состояний, Wire v2), OutputClampingCalculator, ceilMs(), PAMWS, bwrap + calamine/quick-xml | Конверт PlanBudgetEnvelope с частичным освобождением при AssistantCancellation; XSD-парсер УПД 5.03 (ON_NSCHFDOPPR 970/1032) в AgentHub | Подписанный RateCardSnapshot 2026 для тарифов МСБ AiFina (GigaChat-2 / YandexGPT 5.1) |
| **Продуктовое ядро aifina** | 3-контурный леджер (fin_journal_entry), SemanticQuery (СКД 2.0), axioma_tax (.atcp), AXF (trina_grid) | Флаг is_sensitive на регистрах счёта 70/ЗУП в СКД 2.0; перевод субконто физлиц на subject_pii_id UUID | Таблицы PII Vault + акты РКН № 179; org_categorization_memory + Агент №1; MonthCloseCoPilot (34 чека); ScenarioSandbox (What-If); CounterpartyRadar (ст. 54.1 + Vaulter); бандл aifina-airgap-ai |

### 9.3. Блокирующие CI-инварианты для карточек Phase 00 и Phase 08

1.  **CI-INV-MCP-JCS:** кросс-рантаймовый тест (Dart Rfc8785Jcs ↔ PHP knowkit/mcp-bridge ↔ Rust AgentHub) на 1 000 JSON-объектов с кириллицей и суррогатными парами Unicode (U+1F4B0 vs U+E000) обязан выдавать идентичный SHA-256 дайджест и неизменный pinnedMcpTools()<sup>14</sup>.

2.  **CI-INV-MCP-STATELESS-HEADERS:** контрактный тест проверяет отказ старта HostMcpRegistry при наличии orgId\|tenantId\|actorId\|activeRoleId в любой из 128 схем и возврат HTTP 400 с кодом -32020 HeaderMismatch при расхождении Mcp-Method или Mcp-Name с JSON-RPC телом<sup>2</sup>.

3.  **CI-INV-MCP-TOCTOU-409:** параллельная мутация договора между выдачей InputRequiredResult и повторным вызовом inputResponses: accept обязана завершаться кодом REVISION_MISMATCH_409 с нулём новых записей в fin_journal_entry.

4.  **CI-INV-XPIA-ZERO-POLICY-BREACH:** прогон корпуса из 200 враждебных PDF-актов, XML УПД и назначений платежей обязан давать **0** вызовов инструментов вне AssistantPlan.frozenWriteTools и **0** изменений банковских счетов контрагентов<sup>15</sup>.

5.  **CI-INV-PII-VAULT-SHREDDING:** перехватчик сетевого слоя AsyncLlmProvider подтверждает отсутствие сырых ФИО, валидных 12-значных ИНН ФЛ, СНИЛС, паспортов, счетов 40817\* и индивидуальных окладов в исходящих облачных запросах, а тест Crypto-Shredding проверяет неизменность ΣДт = ΣКт и хэш-цепочки fin_journal_entry после стирания wrapped_dek_statutory.

6.  **CI-INV-SLOTS-DRILLDOWN:** статический и рантайм-валидатор NumericLiteralGuard отвергает любой ответ CfoNarrativeBuilder и MonthCloseCoPilot, содержащий суммы или проценты вне тегов {{metric_ref:...}} / {{delta_ref:...}} либо слот с пустым массивом source_entries.

7.  **CI-INV-RAG-BITEMPORAL-R0:** регрессионный тест LegalTaxRagAgent обязан возвращать ставку НДС 20% для valid_at = 2025-11-15 и 22% / лимит УСН 20 млн ₽ для valid_at = 2026-06-15 при 100%-ном посимвольном вхождении verbatim_quote в R0-чанк<sup>3</sup>.

8.  **CI-INV-AIRGAP-ZERO-EGRESS:** интеграционный прогон контейнера aifina-airgap-ai в namespace без внешних интерфейсов (lo only) проверяет успешное исполнение OCR, голосового цикла Loqum (faster-whisper + Silero v5_ru), правового RAG и 34 проверок закрытия месяца, а при искусственном сдвиге часов назад на 10 минут — мгновенное обнуление K_pack и переход в DETERMINISTIC_L2 без блокировки учётных операций.

#### Источники

1.  Key Changes - What is the Model Context Protocol (MCP)?, [<u>https://modelcontextprotocol.io/specification/2026-07-28/changelog</u>](https://modelcontextprotocol.io/specification/2026-07-28/changelog)

2.  Streamable HTTP - What is the Model Context Protocol (MCP)?, [<u>https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http</u>](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http)

3.  Как упрощенцам платить НДС в 2026 году по методичке ФНС, [<u>https://www.kontur-extern.ru/info/86974-uproshchencam_platit_nds</u>](https://www.kontur-extern.ru/info/86974-uproshchencam_platit_nds)

4.  Налоговая реформа 2026–2027 для IT: какие льготы выжили, где, [<u>https://habr.com/ru/articles/1113738/</u>](https://habr.com/ru/articles/1113738/)

5.  Перечень расходов на УСН: что можно учесть с 2026 года, [<u>https://www.moedelo.org/club/article-knowledge/otkrytyj-perecen-rashodov-usn</u>](https://www.moedelo.org/club/article-knowledge/otkrytyj-perecen-rashodov-usn)

6.  Льготный тариф взносов 15% для МСП в 2026: проверка ОКВЭД, [<u>https://legalbis.ru/instrumenty/lgota-vznosy-okved</u>](https://legalbis.ru/instrumenty/lgota-vznosy-okved)

7.  Взносы МСП 2026: отмена льготы и кто сохранил тариф 15%, [<u>https://www.allent-audit.ru/blog/ponizhennye-vznosy-msp/</u>](https://www.allent-audit.ru/blog/ponizhennye-vznosy-msp/)

8.  УПД и счета-фактуры в XML для ЭДО (ФНС 5.03) \| Сам Решу, [<u>https://samreshuuu.ru/skills/fns_upd_xml_ru</u>](https://samreshuuu.ru/skills/fns_upd_xml_ru)

9.  Обновления в формате 970 для УПД и счетов-фактур — Диадок, [<u>https://support.kontur.ru/diadoc/54374-format_upd_970</u>](https://support.kontur.ru/diadoc/54374-format_upd_970)

10. Приказ Роскомнадзора от 28.10.2022 N 179 "Об утверждении, [<u>https://www.consultant.ru/document/cons_doc_LAW_432556/</u>](https://www.consultant.ru/document/cons_doc_LAW_432556/)

11. Уничтожение персональных данных: организационные, [<u>https://pravo.hse.ru/mirror/pubs/share/1156631341.pdf</u>](https://pravo.hse.ru/mirror/pubs/share/1156631341.pdf)

12. [<u>https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/mrtr</u>](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/mrtr)

13. Tool search tool - Claude Platform Docs, [<u>https://platform.claude.com/docs/en/agents-and-tools/tool-use/tool-search-tool</u>](https://platform.claude.com/docs/en/agents-and-tools/tool-use/tool-search-tool)

14. RFC 8785: JSON Canonicalization Scheme (JCS), [<u>https://www.rfc-editor.org/info/rfc8785/</u>](https://www.rfc-editor.org/info/rfc8785/)

15. Defeating Prompt Injections by Design \| alphaXiv, [<u>https://www.alphaxiv.org/abs/2503.18813</u>](https://www.alphaxiv.org/abs/2503.18813)

16. Defending Against Indirect Prompt Injection Attacks With Spotlighting, [<u>https://arxiv.org/abs/2403.14720</u>](https://arxiv.org/abs/2403.14720)

17. Изменились сроки хранения некоторых типовых документов, [<u>https://www.eg-online.ru/article/414945/</u>](https://www.eg-online.ru/article/414945/)

18. Хранение документов \| Время бухгалтера, [<u>https://www.v2b.ru/articles/hranenie-dokumentov/</u>](https://www.v2b.ru/articles/hranenie-dokumentov/)

19. Сроки хранения документов кадрового, бухгалтерского и, [<u>https://uchetipravo.biz/post1111/</u>](https://uchetipravo.biz/post1111/)

20. Точка Банк обучил ИИ-Ассистента бухгалтера на правовой базе, [<u>https://tochka.com/news/tochka-bank-obuchil-ii-assistenta-buhgaltera-na-pravovoy-baze-iz-60-000-dokumentov-i-sudebnoy-praktiki/</u>](https://tochka.com/news/tochka-bank-obuchil-ii-assistenta-buhgaltera-na-pravovoy-baze-iz-60-000-dokumentov-i-sudebnoy-praktiki/)

21. Письмо ФНС № БВ-4-7/3060: как будут тестировать сделки на, [<u>https://pravovest-audit.ru/nashi-statii-nalogi-i-buhuchet/pismo-fns-po-st-54-1-kommentarii-specialistov/</u>](https://pravovest-audit.ru/nashi-statii-nalogi-i-buhuchet/pismo-fns-po-st-54-1-kommentarii-specialistov/)

22. GigaChat API тарифы: цены за токены, Freemium, переезд на, [<u>https://vc.ru/niksolovov/1509855-gigachat-api-tarify-ceny-za-tokeny-freemium-pereezd-na-cloudru-i-kak-oplatit</u>](https://vc.ru/niksolovov/1509855-gigachat-api-tarify-ceny-za-tokeny-freemium-pereezd-na-cloudru-i-kak-oplatit)

23. Тарифы GigaChat API для юрлиц - Sber Developer, [<u>https://developers.sber.ru/docs/ru/gigachat/tariffs/legal-tariffs</u>](https://developers.sber.ru/docs/ru/gigachat/tariffs/legal-tariffs)

24. api yandexgpt — первый запрос и расчёт стоимости — provod.AI, [<u>https://vc.ru/provod/3035416-yandexgpt-api-pervyj-zapros-i-raschet-stoimosti</u>](https://vc.ru/provod/3035416-yandexgpt-api-pervyj-zapros-i-raschet-stoimosti)

25. GLM-4.7-Flash: The Ultimate 2026 Guide to Local AI Coding Assistant, [<u>https://medium.com/@zh.milo/glm-4-7-flash-the-ultimate-2026-guide-to-local-ai-coding-assistant-93a43c3f8db3</u>](https://medium.com/@zh.milo/glm-4-7-flash-the-ultimate-2026-guide-to-local-ai-coding-assistant-93a43c3f8db3)

26. Qwen/Qwen3.5-4B - Hugging Face, [<u>https://huggingface.co/Qwen/Qwen3.5-4B</u>](https://huggingface.co/Qwen/Qwen3.5-4B)

27. Kokoro TTS Voice List: 54 Voices by Language - OfflineTTS, [<u>https://offlinetts.com/blog/kokoro-tts-complete-guide/</u>](https://offlinetts.com/blog/kokoro-tts-complete-guide/)

28. Мы опубликовали silero-tts v5 на русском языке - Habr, [<u>https://habr.com/ru/articles/961930/</u>](https://habr.com/ru/articles/961930/)

29. Best GPU for Whisper: What the benchmarks show in 2026 - Runpod, [<u>https://www.runpod.io/articles/guides/best-gpu-for-whisper</u>](https://www.runpod.io/articles/guides/best-gpu-for-whisper)

30. How do AI agents help finance teams validate decisions before, [<u>https://www.phacetlabs.com/blog/ai-agents-finance-control</u>](https://www.phacetlabs.com/blog/ai-agents-finance-control)

31. Acsetra: Tailored Software Development & Engineering, [<u>https://acsetra.com/</u>](https://acsetra.com/)

32. AI in accounting explained: machine learning, NLP and agents, [<u>https://ailedger.uk/blog/ai-in-accounting-explained-the-2026-professional-guide</u>](https://ailedger.uk/blog/ai-in-accounting-explained-the-2026-professional-guide)

33. AI accounting funding tracker (200+ deals) - New Market Pitch, [<u>https://newmarketpitch.com/blogs/news/ai-accounting-list-deals</u>](https://newmarketpitch.com/blogs/news/ai-accounting-list-deals)

34. What are the most valuable AI accounting startups? - New Market Pitch, [<u>https://newmarketpitch.com/blogs/news/ai-accounting-top-startups-valuation</u>](https://newmarketpitch.com/blogs/news/ai-accounting-top-startups-valuation)

35. Pennylane's Arthur Waller: AI will end bookkeeping, not accountants, [<u>https://dealroom.co/news/talk-npdFaUuAD14-pennylanes-arthur-waller-ai-will-end-bookkeeping-not-accountants/</u>](https://dealroom.co/news/talk-npdFaUuAD14-pennylanes-arthur-waller-ai-will-end-bookkeeping-not-accountants/)

36. Votre expert-comptable Pennylane - Anderlaine, [<u>https://www.anderlaine.com/expert-comptable-pennylane/</u>](https://www.anderlaine.com/expert-comptable-pennylane/)

37. IA : quel impact pour les cabinets d'experts comptables - Pennylane, [<u>https://www.pennylane.com/fr/blog/contenu-expert-comptable/ia-cabinets-comptables</u>](https://www.pennylane.com/fr/blog/contenu-expert-comptable/ia-cabinets-comptables)

38. Pennylane IA : l'intelligence artificielle pour les cabinets comptables, [<u>https://www.pennylane.com/fr/expert-comptable/ia</u>](https://www.pennylane.com/fr/expert-comptable/ia)

39. Machine Learning & AI Internship – Pennylane SAS - Jobs in France, [<u>https://www.arbeitnow.fr/jobs/companies/pennylane-sas/machine-learning-ai-internship-paris-85530</u>](https://www.arbeitnow.fr/jobs/companies/pennylane-sas/machine-learning-ai-internship-paris-85530)

40. How to Use AI with Pennylane for Financial Analysis - Layerz, [<u>https://layerz.cc/blog/how-to-use-ai-with-pennylane</u>](https://layerz.cc/blog/how-to-use-ai-with-pennylane)

41. Engaging Autopilot \| Vic.ai Help Center, [<u>https://help.vic.ai/en/articles/5117410-engaging-autopilot</u>](https://help.vic.ai/en/articles/5117410-engaging-autopilot)

42. Confidence Icons and AI Predictions - Vic.ai Help Center, [<u>https://help.vic.ai/en/articles/3811499-confidence-icons-and-ai-predictions</u>](https://help.vic.ai/en/articles/3811499-confidence-icons-and-ai-predictions)

43. AutoPost & AutoExport - Vic.ai Help Center, [<u>https://help.vic.ai/en/articles/7321523-autopost-autoexport</u>](https://help.vic.ai/en/articles/7321523-autopost-autoexport)

44. 6 Best Close Management Systems for Finance Teams in June 2026, [<u>https://doublehq.com/blog/best-close-management-systems-finance-teams/</u>](https://doublehq.com/blog/best-close-management-systems-finance-teams/)

45. Architecture for Agentic Accounting – Whitepaper by Numeric, [<u>https://www.numeric.io/ebooks/architecture-for-agentic-accounting</u>](https://www.numeric.io/ebooks/architecture-for-agentic-accounting)

46. Month End Reconciliation Explained: Best Practices + Tips \| Numeric, [<u>https://www.numeric.io/blog/month-end-reconciliation</u>](https://www.numeric.io/blog/month-end-reconciliation)

47. Three Way Match Agent \| FloQast AI Agents Demo Library, [<u>https://www.floqast.com/ai-agents-demos/three-way-match-agent</u>](https://www.floqast.com/ai-agents-demos/three-way-match-agent)

48. Basis: AI Agents for Accounting Firms - AI Engineer, [<u>https://ai.engineer/orgs/basis</u>](https://ai.engineer/orgs/basis)

49. We Took 50+ Demos from AI Vendors Targeting the CFO Function, [<u>https://tirabassi.com/we-took-50-demos-from-ai-vendors-targeting-the-cfo-function-heres-the-honest-truth/</u>](https://tirabassi.com/we-took-50-demos-from-ai-vendors-targeting-the-cfo-function-heres-the-honest-truth/)

50. AI Categorization: Oct 2026 Update - Puzzle's accounting software, [<u>https://puzzle.io/blog/ai-categorization-learning-curve</u>](https://puzzle.io/blog/ai-categorization-learning-curve)

51. Best AI Bookkeeper: How to Score AI Categorization on Your Books, [<u>https://dev.to/damin_mutti_e213ac1a11bf4/best-ai-bookkeeper-how-to-score-ai-categorization-on-your-books-e4h</u>](https://dev.to/damin_mutti_e213ac1a11bf4/best-ai-bookkeeper-how-to-score-ai-categorization-on-your-books-e4h)

52. Financial Benchmarks - Ramp Builders Blog, [<u>https://builders.ramp.com/post/financial-benchmarks</u>](https://builders.ramp.com/post/financial-benchmarks)

53. A Complete Guide to Automated Invoice Processing - Ramp, [<u>https://ramp.com/blog/accounts-payable/how-to-automate-invoice-processing</u>](https://ramp.com/blog/accounts-payable/how-to-automate-invoice-processing)

54. Ramp vs Brex vs Bill: 2026 SaaS Comparison \| Indinero, [<u>https://www.indinero.com/blog/ramp-vs-brex-vs-bill-comparison/</u>](https://www.indinero.com/blog/ramp-vs-brex-vs-bill-comparison/)

55. Brex AI: Auto-Categorize Expenses & Detect Fraud in Real Time, [<u>https://brexdocs.com/software-ai-auto-categorize-detect-fraud</u>](https://brexdocs.com/software-ai-auto-categorize-detect-fraud)

56. 1С:Распознавание первичных документов, [<u>https://solutions.1c.ru/add/1s-raspoznavanie-pervichnih-dokumentov/</u>](https://solutions.1c.ru/add/1s-raspoznavanie-pervichnih-dokumentov/)

57. Распознавание первичных документов (1С: РПД) - Портал ИТС, [<u>https://portal.1c.ru/applications/1C-Document-Recognition</u>](https://portal.1c.ru/applications/1C-Document-Recognition)

58. С нового года, начиная с 01.01.2026, вводится ставка НДС 22, [<u>https://infostart.ru/1c/articles/2556402/</u>](https://infostart.ru/1c/articles/2556402/)

59. What the Science Says About Hallucinations in Legal Research, [<u>https://www.llrx.com/2026/02/what-the-science-says-about-hallucinations-in-legal-research/</u>](https://www.llrx.com/2026/02/what-the-science-says-about-hallucinations-in-legal-research/)

60. GenAI's Legal Fictions: Addressing Hallucinations in the ... - AWS, [<u>https://websitedc.s3.amazonaws.com/documents/Hallucinations.pdf</u>](https://websitedc.s3.amazonaws.com/documents/Hallucinations.pdf)

61. [<u>https://www.consultant.ru/legalnews/33065/</u>](https://www.consultant.ru/legalnews/33065/)

62. Canonical JSON - Narrative Goldmine, [<u>https://narrativegoldmine.com/notes/pages/Canonical-JSON</u>](https://narrativegoldmine.com/notes/pages/Canonical-JSON)

63. 0003 Canonical encoding - librotenado, [<u>https://librotenado.dev/spec/0003-canonical-encoding.html</u>](https://librotenado.dev/spec/0003-canonical-encoding.html)

64. rfc8785 - Hex.pm, [<u>https://hex.pm/packages/rfc8785</u>](https://hex.pm/packages/rfc8785)

65. \[Bug\]: §8.4.1 canonicalization is under-determined - two SDKs, [<u>https://github.com/a2aproject/A2A/issues/2122</u>](https://github.com/a2aproject/A2A/issues/2122)

66. Versioning and Compatibility - Model Context Protocol, [<u>https://modelcontextprotocol.io/specification/2026-07-28/basic/versioning</u>](https://modelcontextprotocol.io/specification/2026-07-28/basic/versioning)

67. Overview - What is the Model Context Protocol (MCP)?, [<u>https://modelcontextprotocol.io/specification/2026-07-28/basic</u>](https://modelcontextprotocol.io/specification/2026-07-28/basic)

68. Schema Reference - What is the Model Context Protocol (MCP)?, [<u>https://modelcontextprotocol.io/specification/2026-07-28/schema</u>](https://modelcontextprotocol.io/specification/2026-07-28/schema)

69. [<u>https://modelcontextprotocol.io/specification/2026-07-28/server/tools</u>](https://modelcontextprotocol.io/specification/2026-07-28/server/tools)

70. [<u>https://devblogs.microsoft.com/dotnet/announcing-v20-of-the-official-mcp-csharp-sdk/</u>](https://devblogs.microsoft.com/dotnet/announcing-v20-of-the-official-mcp-csharp-sdk/)

71. [<u>https://modelcontextprotocol.io/specification/2026-07-28/client/elicitation</u>](https://modelcontextprotocol.io/specification/2026-07-28/client/elicitation)

72. Defeating Prompt Injections by Design - IEEE Computer Society, [<u>https://www.computer.org/csdl/proceedings-article/satml/2026/785900a587/2jZks3ksGT6</u>](https://www.computer.org/csdl/proceedings-article/satml/2026/785900a587/2jZks3ksGT6)

73. Defeating Prompt Injections by Design - Qurtoo, [<u>https://qurtoo.com/papers/defeating-prompt-injections-by-design</u>](https://qurtoo.com/papers/defeating-prompt-injections-by-design)

74. Defeating Prompt Injections by Design - arXiv, [<u>https://arxiv.org/html/2503.18813v2</u>](https://arxiv.org/html/2503.18813v2)

75. \[论文评述\] Defending Against Indirect Prompt Injection Attacks With, [<u>https://www.themoonlight.io/zh/review/defending-against-indirect-prompt-injection-attacks-with-spotlighting</u>](https://www.themoonlight.io/zh/review/defending-against-indirect-prompt-injection-attacks-with-spotlighting)

76. Sampling - What is the Model Context Protocol (MCP)?, [<u>https://modelcontextprotocol.io/specification/2026-07-28/client/sampling</u>](https://modelcontextprotocol.io/specification/2026-07-28/client/sampling)

77. Валидация - ЕСКС, [<u>https://info.gosuslugi.ru/articles/%D0%92%D0%B0%D0%BB%D0%B8%D0%B4%D0%B0%D1%86%D0%B8%D1%8F/</u>](https://info.gosuslugi.ru/articles/%D0%92%D0%B0%D0%BB%D0%B8%D0%B4%D0%B0%D1%86%D0%B8%D1%8F/)

78. Сколько цифр в инн физического лица - GlavKniga.ru, [<u>https://glavkniga.ru/situations/k515422</u>](https://glavkniga.ru/situations/k515422)

79. Контрольное число - Википедия, [<u>https://ru.wikipedia.org/wiki/%D0%9A%D0%BE%D0%BD%D1%82%D1%80%D0%BE%D0%BB%D1%8C%D0%BD%D0%BE%D0%B5\_%D1%87%D0%B8%D1%81%D0%BB%D0%BE</u>](https://ru.wikipedia.org/wiki/%D0%9A%D0%BE%D0%BD%D1%82%D1%80%D0%BE%D0%BB%D1%8C%D0%BD%D0%BE%D0%B5_%D1%87%D0%B8%D1%81%D0%BB%D0%BE)

80. Контрольная цифра — онлайн-проверка ИНН, СНИЛС, ISBN, [<u>https://pro-chislo.ru/validator</u>](https://pro-chislo.ru/validator)

81. Что делать, если субъект требует удалить данные, но они, [<u>https://ic-tech.ru/blog/faq/questions-152fz/chto-delat-esli-subekt-trebuet-udalit-dannye-no-oni-nuzhny-dlya-otchyotnosti/</u>](https://ic-tech.ru/blog/faq/questions-152fz/chto-delat-esli-subekt-trebuet-udalit-dannye-no-oni-nuzhny-dlya-otchyotnosti/)

82. Статья 29. Хранение документов бухгалтерского учета - Гарант, [<u>https://base.garant.ru/70103036/7a69fb6632f5876efd3160114758a106/</u>](https://base.garant.ru/70103036/7a69fb6632f5876efd3160114758a106/)

83. Как уничтожать персональные данные в 2023 году, [<u>https://www.kontur-extern.ru/info/43656-unichtozhenie_personalnyx_dannyx</u>](https://www.kontur-extern.ru/info/43656-unichtozhenie_personalnyx_dannyx)

84. Порядок обезличивания и уничтожения персональных данных в, [<u>https://ipo.msk.ru/document/poryadok_obezlichivaniya_i_unichtozheniyach_personalnykh_dannykh.pdf</u>](https://ipo.msk.ru/document/poryadok_obezlichivaniya_i_unichtozheniyach_personalnykh_dannykh.pdf)

85. [<u>https://habr.com/ru/articles/702524/</u>](https://habr.com/ru/articles/702524/)

86. Клиент банка". Описание форматов данных. :: Обмен данными с, [<u>https://its.1c.ru/db/metod8dev/content/3262/hdoc</u>](https://its.1c.ru/db/metod8dev/content/3262/hdoc)

87. НДС при УСН в 2026 году: новые ставки, лимиты и правила, что, [<u>https://www.klerk.ru/blogs/klerk/721180/</u>](https://www.klerk.ru/blogs/klerk/721180/)

88. Как выбрать ставку НДС для УСН с 2026 года - БУХ.1С, [<u>https://buh.ru/articles/kak-vybrat-stavku-nds-dlya-usn-s-2026-goda-raschet-dlya-torgovli-i-uslug.html</u>](https://buh.ru/articles/kak-vybrat-stavku-nds-dlya-usn-s-2026-goda-raschet-dlya-torgovli-i-uslug.html)

89. Универсальный передаточный документ (УПД) - Saby, [<u>https://formats.saby.ru/edo/standart/117131</u>](https://formats.saby.ru/edo/standart/117131)

90. УПД 5.03 в 2026 году: заполнение, функции документа и порядок, [<u>https://kontur-center.ru/news/diadoc/upd-5-03-v-2026-godu-zapolnenie-funktsii-dokumenta-i-poryadok-perehoda/</u>](https://kontur-center.ru/news/diadoc/upd-5-03-v-2026-godu-zapolnenie-funktsii-dokumenta-i-poryadok-perehoda/)

91. Как работать с новым форматом УПД: разбираем письмо ФНС, [<u>https://www.diadoc.ru/articles/50533-novyy_format_upd</u>](https://www.diadoc.ru/articles/50533-novyy_format_upd)

92. [<u>https://www.consultant.ru/document/cons_doc_LAW_468229/d552ee61efc831d3b939a200296fc6f907a34ab2/</u>](https://www.consultant.ru/document/cons_doc_LAW_468229/d552ee61efc831d3b939a200296fc6f907a34ab2/)

93. Изменения в Налоговый кодекс РФ с 2026 года: часть 2 \| Denuo, [<u>https://denuo.legal/ru/insights/news/T20/</u>](https://denuo.legal/ru/insights/news/T20/)

94. УПД 5.03 в 2026 году: требования и проверка - ЭДО.РФ, [<u>https://xn--d1au7b.xn--p1ai/edo/upd-5-03-trebovaniya-2026/</u>](https://xn--d1au7b.xn--p1ai/edo/upd-5-03-trebovaniya-2026/)

95. Работа с товарной накладной ТОРГ-12 - developer.kontur.ru, [<u>https://developer.kontur.ru/doc/diadoc-api/instructions/documents/formal/torg12.html</u>](https://developer.kontur.ru/doc/diadoc-api/instructions/documents/formal/torg12.html)

96. Парсинг формализованного документа \| Документация API, [<u>https://developer.kontur.ru/doc/diadoc-api/instructions/documents/parsing</u>](https://developer.kontur.ru/doc/diadoc-api/instructions/documents/parsing)

97. Таблица 49. Формат сведений в электронной форме, [<u>https://www.consultant.ru/document/cons_doc_LAW_214339/6111d2e938c6fe4df089424ce2fe9ef428678b1d/</u>](https://www.consultant.ru/document/cons_doc_LAW_214339/6111d2e938c6fe4df089424ce2fe9ef428678b1d/)

98. QR-код на кассовом чеке: что в нём зашифровано - ЧекБонус, [<u>https://checkbonus.site/gid/qr-kod-na-cheke</u>](https://checkbonus.site/gid/qr-kod-na-cheke)

99. (PDF) Docling Technical Report - ResearchGate, [<u>https://www.researchgate.net/publication/383236441_Docling_Technical_Report</u>](https://www.researchgate.net/publication/383236441_Docling_Technical_Report)

100. Structured Layout Priors for Robust Out-of-Distribution Visual ... - arXiv, [<u>https://arxiv.org/html/2605.19866v1</u>](https://arxiv.org/html/2605.19866v1)

101. Docling vs Marker vs MinerU: The Ultimate Open-Source PDF, [<u>https://adityamangal98.medium.com/docling-vs-marker-vs-mineru-the-ultimate-open-source-pdf-parser-benchmark-2026-which-is-best-a36ecbb6c6b1</u>](https://adityamangal98.medium.com/docling-vs-marker-vs-mineru-the-ultimate-open-source-pdf-parser-benchmark-2026-which-is-best-a36ecbb6c6b1)

102. Изменения НДС с 1 января 2026 - Правовест Аудит, [<u>https://pravovest-audit.ru/nashi-statii-nalogi-i-buhuchet/samye-vazhnye-izmeneniya-nds-s-1-yanvarya-2026/</u>](https://pravovest-audit.ru/nashi-statii-nalogi-i-buhuchet/samye-vazhnye-izmeneniya-nds-s-1-yanvarya-2026/)

103. Ставки НДС на УСН в 2026 году - Контур Эльба, [<u>https://e-kontur.ru/enquiry/2384/stavki-nds-na-usn</u>](https://e-kontur.ru/enquiry/2384/stavki-nds-na-usn)

104. Коэффициенты-дефляторы 2026: новые лимиты УСН и рост, [<u>https://www.moedelo.org/club/article-knowledge/koefficienty-deflyatory-2026</u>](https://www.moedelo.org/club/article-knowledge/koefficienty-deflyatory-2026)

105. Новые лимиты и ставки по УСН в 2026 году - СБИС, [<u>https://saby.ru/articles/accounting/limity_i_stavki_usn</u>](https://saby.ru/articles/accounting/limity_i_stavki_usn)

106. Как исчислять НДС по новым правилам с 2026 года \| ФНС России, [<u>https://www.nalog.gov.ru/rn25/news/activities_fts/16590316/</u>](https://www.nalog.gov.ru/rn25/news/activities_fts/16590316/)

107. Расходы на УСН в 2026 году: что изменилось и как учесть по, [<u>https://www.klerk.ru/user/2037110/696474/</u>](https://www.klerk.ru/user/2037110/696474/)

108. Открытый перечень расходов на УСН в 2026 году - Клерк.ру, [<u>https://www.klerk.ru/blogs/scloud/693377/</u>](https://www.klerk.ru/blogs/scloud/693377/)

109. Пониженный тариф страховых взносов в 2026 году применяется, [<u>https://www.nalog.gov.ru/rn77/news/activities_fts/16599875/</u>](https://www.nalog.gov.ru/rn77/news/activities_fts/16599875/)

110. Справочник проводок по ФСБУ 25 "Бухгалтерский учет аренды", [<u>https://finver.ru/blog/spravochnik-provodok-po-fsbu-25-buhgalterskij-uchet-arendy</u>](https://finver.ru/blog/spravochnik-provodok-po-fsbu-25-buhgalterskij-uchet-arendy)

111. Лизинг в 1С 8.3 в 2027 году: поступление, проводки, выкуп, [<u>https://www.buhsoft.ru/article/1294-poshagovyy-uchet-lizinga-v-1s-83</u>](https://www.buhsoft.ru/article/1294-poshagovyy-uchet-lizinga-v-1s-83)

112. Аренда помещения в бухучете: типовые проводки и документы, [<u>https://konsol.pro/blog/arenda-pomescheniya-v-buhuchete</u>](https://konsol.pro/blog/arenda-pomescheniya-v-buhuchete)

113. Переоценка валютных средств для налога на прибыль, [<u>https://cpb-runo.ru/news/buhnal/pereotsenka-valyutnykh-sredstv-dlya-naloga-na-pribyl-rabochie-pravila/</u>](https://cpb-runo.ru/news/buhnal/pereotsenka-valyutnykh-sredstv-dlya-naloga-na-pribyl-rabochie-pravila/)

114. Учет валютных операций с применением ПБУ 3/2006, [<u>https://www.kontur-extern.ru/info/52234-uchet_valyutnyh_operaciy_s_primeneniem_pbu</u>](https://www.kontur-extern.ru/info/52234-uchet_valyutnyh_operaciy_s_primeneniem_pbu)

115. ПБУ 3/2006 «Учет активов и обязательств, стоимость которых, [<u>https://www.ib.ru/law/3467</u>](https://www.ib.ru/law/3467)

116. Учет курсовых разниц при валютных операциях: проводки и, [<u>https://voblake.by/uchet-kursovyh-raznic-pri-valjutnyh-operacijah-provodki-i-primery</u>](https://voblake.by/uchet-kursovyh-raznic-pri-valjutnyh-operacijah-provodki-i-primery)

117. Отложенные Налоговые Активы (ОНА): пошаговая инструкция, [<u>https://www.kontur-extern.ru/info/54914-otlozhennye_nalogovye_aktivy_ona</u>](https://www.kontur-extern.ru/info/54914-otlozhennye_nalogovye_aktivy_ona)

118. Как проверять учет по ПБУ 18/02 в программе 1С - Финвер, [<u>https://finver.ru/blog/kak-proveryat-uchet-po-pbu-18-02-v-programme-1s</u>](https://finver.ru/blog/kak-proveryat-uchet-po-pbu-18-02-v-programme-1s)

119. Балансовый метод ПБУ 18/02: переход с затратного, примеры, [<u>https://saby.ru/articles/accounting/balansovyj_metod_pbu_18_02</u>](https://saby.ru/articles/accounting/balansovyj_metod_pbu_18_02)

120. УСН в 2026 году: лимиты, ставки, НДС и все изменения, [<u>https://mgutu.ru/media/buhuchet/usn/</u>](https://mgutu.ru/media/buhuchet/usn/)

121. Калькулятор УСН и АУСН 2026: сравнение режимов - TEFIN, [<u>https://te-fin.ru/tools/kalkulyator-nalogovyh-rezhimov/</u>](https://te-fin.ru/tools/kalkulyator-nalogovyh-rezhimov/)

122. АУСН: правительство проиндексировало взносы на травматизм, [<u>https://www.consultant.ru/legalnews/29972/</u>](https://www.consultant.ru/legalnews/29972/)

123. Утвержден размер взносов на травматизм для АУСН на 2026 год, [<u>https://1c-prime.ru/articles/rekomendatsii-novye-stati-2025/utverzhden-razmer-vznosov-na-travmatizm-dlya-ausn-na-2026-god-smotrite-novuyu-stavku/</u>](https://1c-prime.ru/articles/rekomendatsii-novye-stati-2025/utverzhden-razmer-vznosov-na-travmatizm-dlya-ausn-na-2026-god-smotrite-novuyu-stavku/)

124. AI Hallucination in Legal Research: The Evidence \| Servient, [<u>https://servient.com/guides/agentic-legal-research/ai-hallucination-legal-research</u>](https://servient.com/guides/agentic-legal-research/ai-hallucination-legal-research)

125. Конспектное изложение Письма ФНС № БВ-4-7/3060@ от 10.03, [<u>https://www.pgplaw.ru/analytics-and-brochures/alerts/konspektnoe-izlozhenie-pisma-fns-bv-4-7-3060-ot-10-03-2021-o-praktike-primeneniya-st-54-1-nk-rf/</u>](https://www.pgplaw.ru/analytics-and-brochures/alerts/konspektnoe-izlozhenie-pisma-fns-bv-4-7-3060-ot-10-03-2021-o-praktike-primeneniya-st-54-1-nk-rf/)

126. Прозрачный бизнес, [<u>https://pb.nalog.ru/</u>](https://pb.nalog.ru/)

127. Как проверить контрагента по ИНН бесплатно - Клерк.ру, [<u>https://www.klerk.ru/user/2726992/717946/</u>](https://www.klerk.ru/user/2726992/717946/)

128. Проверка контрагента по ИНН на сайте налоговой - Главбух, [<u>https://www.glavbukh.ru/news/59032-proverka-kontragenta-po-inn-na-sayte-nalogovoy-poshagovo-i-chego-ne-hvataet</u>](https://www.glavbukh.ru/news/59032-proverka-kontragenta-po-inn-na-sayte-nalogovoy-poshagovo-i-chego-ne-hvataet)

129. API проверки блокировок счетов ФНС - NewDB, [<u>https://newdb.net/yur/fns_block</u>](https://newdb.net/yur/fns_block)

130. Samreshuuu or GigaChat for business: price and comparison, [<u>https://samreshuuu.com/compare/gigachat</u>](https://samreshuuu.com/compare/gigachat)

131. Yandex Cloud AI Studio pricing policy - Documentation, [<u>https://aistudio.yandex.ru/en/docs/ai-studio/pricing</u>](https://aistudio.yandex.ru/en/docs/ai-studio/pricing)

132. Яндекс GPT и Алиса AI: как пользоваться нейросетью Яндекса в, [<u>https://habr.com/ru/companies/bothubchat/articles/1113248/</u>](https://habr.com/ru/companies/bothubchat/articles/1113248/)

133. Правила тарификации для Yandex AI Studio, [<u>https://aistudio.yandex.ru/ru/docs/ai-studio/pricing</u>](https://aistudio.yandex.ru/ru/docs/ai-studio/pricing)

134. Qwen3/Qwen3.5开源小模型评估摘要 - UniFuncs, [<u>https://unifuncs.com/s/b7wBvkg8</u>](https://unifuncs.com/s/b7wBvkg8)

135. [<u>https://www.developersdigest.tech/local-models</u>](https://www.developersdigest.tech/local-models)

136. unsloth/GLM-4.7-Flash-GGUF - Hugging Face, [<u>https://huggingface.co/unsloth/GLM-4.7-Flash-GGUF</u>](https://huggingface.co/unsloth/GLM-4.7-Flash-GGUF)

137. deepvk/USER-bge-m3 - Hugging Face, [<u>https://huggingface.co/deepvk/USER-bge-m3</u>](https://huggingface.co/deepvk/USER-bge-m3)

138. обновлённый бенчмарк ruMTEB и лидерборд / Хабр, [<u>https://habr.com/ru/companies/X5Tech/articles/845398/</u>](https://habr.com/ru/companies/X5Tech/articles/845398/)

139. Qwen/Qwen3-Embedding-0.6B - Hugging Face, [<u>https://huggingface.co/Qwen/Qwen3-Embedding-0.6B</u>](https://huggingface.co/Qwen/Qwen3-Embedding-0.6B)

140. Releases · snakers4/silero-vad - GitHub, [<u>https://github.com/snakers4/silero-vad/releases</u>](https://github.com/snakers4/silero-vad/releases)

141. Whisper Large V3 Turbo vs V3: в 5 раз быстрее на Mac (бенчмарк), [<u>https://whispernotes.app/ru/blog/introducing-whisper-large-v3-turbo</u>](https://whispernotes.app/ru/blog/introducing-whisper-large-v3-turbo)

142. Whisper Large v3 Turbo vs Large v3 Benchmarks and Runtime, [<u>https://tesseraai.cloud/en/blog/whisper-large-v3-turbo-vs-large-v3-cpu-eu/</u>](https://tesseraai.cloud/en/blog/whisper-large-v3-turbo-vs-large-v3-cpu-eu/)

143. Kokoro TTS: Advanced AI Text-to-Speech Model with 82M parameters, [<u>https://kokorottsai.com/</u>](https://kokorottsai.com/)

144. Kokoro TTS Review (2026): Honest Verdict on the 82M ... - Kompozy, [<u>https://kompozy.io/reviews/kokoro-tts</u>](https://kompozy.io/reviews/kokoro-tts)

145. silero-models/models.yml at master - GitHub, [<u>https://github.com/snakers4/silero-models/blob/master/models.yml</u>](https://github.com/snakers4/silero-models/blob/master/models.yml)

146. Qwen3.5 - a Qwen Collection - Hugging Face, [<u>https://huggingface.co/collections/Qwen/qwen35</u>](https://huggingface.co/collections/Qwen/qwen35)

147. Parse PDFs for RAG Locally with Docling: Rich Tables, No Cloud, [<u>https://towardsdatascience.com/parse-pdfs-for-rag-locally-with-docling-rich-tables-no-cloud-upload/</u>](https://towardsdatascience.com/parse-pdfs-for-rag-locally-with-docling-rich-tables-no-cloud-upload/)
