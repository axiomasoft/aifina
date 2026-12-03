# Системно-архитектурный аудит стека, рантайма и конвергенции экосистемы Axioma для платформы AiFina 2.0

Архитектурный вердикт аудита (по состоянию на 02.12.2026) закрывает развилки DF-01, DF-02, DF-03, DF-11, DF-12, DF-15, DF-16, DF-20 и протокольные коллизии C-02, C-03, C-04, C-06, C-07, C-17, C-18, C-22, OQ-3 в пользу **Опции B — Федеративного Гибрида**. Данная топология сохраняет 100% кодовой базы учётного ядра packages/erp-sdk (\[EXISTING SDK\], 49 191 LOC, покрытие 91–95.7%) неизменной во всех трёх контурах поставки (Cloud SaaS, Local Server On-Prem, Standalone Desktop) и подключает готовые облачные сервисы экосистемы Axioma (\[AXIOMA PACKAGE\]: Vaulter, KnowKit, AgentHub, Proxyma, Tariffler, Billium, ControLLM) строго через 6 доменных портов. Серверный рантайм aifina-server (\[NEW IN AIFINA\]) строится как тонкий модульный процесс на базе типизированного HTTP/WS-сервера **Relic ^2.0.1** (relic_core + relic_io по умолчанию и опциональный Zig-адаптер relic_native)<sup>1</sup> напрямую поверх существующих CommandBus, axioma_authz (PDP p99 = 2 мкс), WorkPersistence и Drift (enableMigrations: false на пулах воркеров)<sup>4</sup>. Монолитный фреймворк Serverpod 3.4+ / 4.0 отвергается (DF-01) из-за нарушения запрета на кодогенерацию D78, принудительно отключённого ORM и отсутствия DLQ<sup>5</sup>. Для AOT-компиляции серверных и CLI-артефактов в Dart ^3.13.0 с пакетами Native Assets (sqlite3 ^3.9.x, relic_native ^2.0.0) фиксируется переход с несовместимого dart compile exe на **dart build cli** (bundle/bin/ + bundle/lib/)<sup>8</sup>.

Низкоуровневая конвергенция erp-sdk с PHP 8.6 / PostgreSQL 19.0 решается в Phase 00 серией аддитивных расширений (\[UPSTREAM PR\]) без инвалидации исторических данных: (1) разделение внутренней канонизации CanonicalJsonUtf8V1 (для сохранения хешей ранее записанных DecisionTrace и facts_hash) и строгого **RFC 8785 JCS** (сортировка ключей по 16-битным UTF-16 code units с барьером точности I-JSON binary64 ±9 007 199 254 740 991) для внешних подписей flex-wire, billium_contracts, Tariffler и pinnedMcpTools (C-03)<sup>11</sup>; (2) сохранение 26-символьного ULID (TEXT COLLATE "C") как единственного внутреннего PK/FK ядра с разделением внешних ключей экосистемы (UUIDv7, BIGINT) в отдельные типизированные колонки без бинарного кастинга ULID ↔ UUIDv7 (C-04)<sup>12</sup>; (3) эксплуатация drift_postgres ^1.3.1 + postgres ^3.5.19 поверх **PostgreSQL 19.0** (новый том /var/lib/postgresql) и **PgBouncer 1.21+** (pool_mode = transaction, max_prepared_statements = 200) через транзакционный set_config(..., true) (C-02, DF-03)<sup>4</sup>; (4) перевод axioma_mcp на безсессионный **Stateless Streamable HTTP MCP 2026-07-28** (POST /mcp, зеркальные заголовки MCP-Protocol-Version, Mcp-Method, Mcp-Name, server/discover, MRTR) (C-06)<sup>17</sup>.

Для клиентского, десктопного и отчётного контуров утверждаются: двухрежимное федеративное встраивание в FlexCRM (C-07, DF-12) — полноэкранный skwasm Multi-View (multiViewEnabled: true с принудительной блокировкой тихого отката в dart2js) для слота aifina.nav.accounting и легковесный Web Component без WASM (целевой бюджет TTI до 50 мс) для микровкладки сделки aifina.deal.invoices<sup>20</sup>; антикоррупционный фасад AxDataGrid с очищенным вендорингом trina_grid 2.4.0 и оконной пагинацией ReportingPersistence (DF-16)<sup>23</sup>; выбор **sqlite3mc стабильной ветки 2.7.1** (ChaCha20-Poly1305, лицензия MIT, 0 зависимостей от OpenSSL) через Dart Build Hooks в корневом pubspec.yaml в связке с системным блокировщиком сетевых/облачных ФС VaultFsGuard и TUF Ed25519 автообновлением с откатом Slot A/B (OQ-3, C-17, DF-15)<sup>25</sup>; единый контур рендеринга строгих форм РФ через **Typst 0.15.1** (PDF/A-2u / PDF/A-3u, ГОСТ Р 56042-2014 ST00012 и СБП QR) и потоковый генератор **ZIP64 OOXML .xlsx** (C-18, DF-11)<sup>30</sup>; а также 4-рубежный Kill-Switch и out-of-process изоляция сторонних плагинов в WASI 0.2 и bwrap --unshare-net --die-with-parent --tmpfs /run (C-22, DF-20)<sup>34</sup>.

## 1. Архитектурный вердикт по стеку: Dart Core + Axioma Sidecars и выбор HTTP-хоста (Serverpod vs Relic/Shelf)

### 1.1. Сравнение архитектурных топологий (Опции A vs B vs C) и закрытие развилок DF-02, DF-03

Выбор макротопологии между чистым Dart-монолитом с дублированием инфраструктурных подсистем (Опция A), федеративным гибридом Dart-ядра с готовыми облачными сервисами Axioma через гексагональные порты (Опция B) и переписыванием серверного контура на PHP 8.6 / Laravel 13.44 (Опция C) определяется жёстким требованием одновременной поддержки облачного мультитенантного SaaS и полностью автономных поставок On-Prem / Standalone из единой кодовой базы расчётов.

| **№** | **Инженерно-экономический критерий** | **Опция A: Pure Dart Monolith (собственная реализация CAS/OCR/XLSX/Billing)** | **Опция B: Федеративный Гибрид (Dart Core/Server/Client + Axioma Cloud Sidecars через порты)** | **Опция C: Переписывание серверного ядра на PHP 8.6 / Laravel 13.44 (Dart только на клиенте)** |
|----|----|----|----|----|
| 1 | Сохранение 49 191 LOC erp-sdk (91–95.7% cov) | 100% ядра сохраняется | **100% ядра сохраняется без переписывания доменной логики** | Утрата или дублирование axioma_finance, axioma_tax, axioma_authz, axioma_data |
| 2 | Детерминизм налогового и финансового расчёта в 3 контурах | Един (Dart во всех режимах) | **Един (идентичный код Dart AOT и dart2wasm во всех контурах)** | Критический риск расхождения округления копеек и правил НДС между PHP и офлайн-Dart |
| 3 | Срок выхода в продакшен (Phase 00 → Phase 01) | Задержка на 9–14 мес. на разработку аналогов Vaulter, KnowKit, AgentHub, Proxyma | **Минимальный (2–4 недели на реализацию 6 портов и UP-01..UP-06)** | Задержка на 12–18 мес. на портирование и ре-сертификацию 49k LOC учёта и налогов |
| 4 | Утилизация сервисов Axioma (Vaulter, KnowKit, AgentHub, Proxyma, Billium) | 0% (дублирование уже готовых подсистем экосистемы) | **100% в Cloud SaaS через адаптеры Wire / Stateless MCP** | Высокая в Cloud, но нулевая переносимость в автономный десктоп |
| 5 | Автономность Standalone Desktop (100% офлайн, 1 инсталлятор) | Высокая, но раздутый дистрибутив при попытке тащить OCR | **Эталонная: локальный SQLite (sqlite3mc) + Typst + локальный CAS без внешних демонов** | Невозможна без параллельного сопровождения второго учётного ядра на Dart |
| 6 | Простота поставки Local Server On-Prem | Средняя | **Высокая: один dart build cli бандл (bin/ + lib/) + штатный PG 19 (или SQLite WAL)** | Тяжёлый стек в закрытом контуре заказчика (PHP-FPM/FrankenPHP + Redis + супервизоры очередей) |
| 7 | Безопасность разбора .xlsx/.xlsb/.pdf и внешнего Egress | Высокий риск OOM/Zip-bomb внутри Dart VM и отсутствие ГОСТ mTLS | **Изоляция в Rust AgentHub (bwrap + calamine) и Proxyma (SSRF IP-pinning + ГОСТ mTLS)** | Требует точно таких же внешних сайдкаров, как и Опция B |
| 8 | Интеграция с FlexCRM (FederatedModuleContract / first_party_sibling) | Требует ручной реализации контрактов с нуля | **Нативная: готовый пакет billium/packages/contracts-dart (^3.13.0) + тонкий слой flex-wire** | Нативная на сервере, но разрыв с декларативным UI axioma_ui (AXF) |
| 9 | Сохранность 64-битной арифметики (int64 минорных единиц) | Нативный int64 в AOT и dart2wasm | **Нативный знаковый int64 на сервере, десктопе и в Web WASM** | 64-битный int на x64 PHP, но сериализационные риски на границе с JS-клиентом |
| 10 | Совокупная стоимость владения (TCO) | Избыточная (поддержка собственных OCR, антивируса, ГОСТ-прокси) | **Оптимальная: чёткая граница гексагональных портов между доменом и инфраструктурой** | Двойная стоимость поддержки двух кодовых баз учёта (PHP Cloud + Dart Offline) |
| 11 | Задержка CommandBus и авторизации PDP | p99 = 2 мкс (AOT в памяти процесса) | **p99 = 2 мкс (AOT axioma_authz в процессе + PG 19 FORCE RLS)** | На порядки выше при сетевых или интерпретируемых проверках без AOT-графа |
| 12 | Регуляторная и лицензионная чистота (402-ФЗ, 0 AGPL) | Требует повторной реализации Legal Hold | **Готовый 402-ФЗ Legal Hold 423 в Vaulter + триггерный эквивалент в On-Prem/Standalone** | Готовый в Vaulter, но отсутствует в автономном десктопе |

По совокупности 12 критериев утверждается **Опция B (Федеративный Гибрид)**. Пакеты packages/erp-sdk (\[EXISTING SDK\]) остаются единственным владельцем доменной модели, SQL-схемы (axioma_data), налогового расчёта (axioma_tax), финансового ядра (axioma_finance) и PDP/RLS авторизации (axioma_authz), а все облачные сервисы экосистемы (\[AXIOMA PACKAGE\]) изолируются за сменными адаптерами портов.

### 1.2. Технологический бенчмарк Dart-бэкенда 2026 и вердикт по DF-01 (Serverpod против Relic, Shelf и Dart Frog)

К декабрю 2026 года команда Serverpod выделила свой низкоуровневый веб-сервер в самостоятельный open-source пакет **Relic** (v1.0 выпущен в феврале 2026, **v2.0.1 — в ноябре–декабре 2026**, лицензия BSD-3-Clause, минимальный Dart SDK 3.10), снабдив его двумя сменными адаптерами: стандартным relic_io поверх dart:io и новым высокопроизводительным нативным адаптером relic_native на базе сетевого ядра Zig (zio + std.http.Server)<sup>1</sup>. Сам фреймворк Serverpod параллельно обновился с ветки 3.4.13 до 4.0.1<sup>7</sup>. Независимых сторонних лабораторных бенчмарков, сравнивающих Relic 2 и Shelf под реальной нагрузкой СУБД, в открытых источниках нет; приведённые ниже показатели сырой пропускной способности HTTP и памяти получены из официальной спецификации релиза relic_native 2.0.0 / relic_io 2.0.0 (стенд GCP c4d-standard-32, 16 ядер AMD EPYC 9B45)<sup>2</sup> и дополнены пользовательским замером на микро-виртуалке GCP e2.micro (oha -c 64)<sup>39</sup>, при этом сами разработчики подчёркивают, что в прикладных системах основным узким местом выступает СУБД, а не парсер HTTP<sup>2</sup>.

| **Параметр сверки (Декабрь 2026)** | **Serverpod 3.4.13 / 4.0.1** | **Relic 2.0.1 (relic_io / relic_native)** | **Shelf 1.4.x (shelf_router + shelf_web_socket)** | **Dart Frog 1.2.8** |
|----|----|----|----|----|
| Архитектурная роль и связность | Монолитный full-stack фреймворк (RPC, ORM, Auth, CLI) поверх Relic<sup>5</sup> | **Чистый модульный HTTP/WS-сервер без ORM, без кодогенерации и без глобальных синглтонов**<sup>1</sup> | Низкоуровневый функциональный HTTP-конвейер поверх dart:io<sup>43</sup> | Файловый роутер-обёртка поверх shelf + shelf_hotreload<sup>44</sup> |
| Совместимость с правилом D78 (0 кодогенераторов) и Drift | **Прямой конфликт:** требует serverpod generate для эндпоинтов и моделей; встроенный ORM конфликтует с Drift (enableMigrations: false)<sup>5</sup> | **Полная совместимость (0 кодогенераторов):** чистый Dart API (RelicApp, trie-роутер Router, MiddlewareObject)<sup>1</sup> | **Полная совместимость (0 кодогенераторов)** | **Нарушает D78:** требует генерации build/bin/server.dart через dart_frog_cli перед AOT-сборкой<sup>46</sup> |
| Сырая пропускная способность HTTP (бенчмарк вендора, EPYC 9B45, 1 изолят) | Ограничена RPC-сериализацией и relic_io (Serverpod ещё не переведён на relic_native)<sup>39</sup> | **relic_io: 61k RPS (HTTP) / 25k RPS (TLS)**; **relic_native: 295k RPS (HTTP) / 243k RPS (TLS)**; 4 изолята: **580k RPS** vs 105k на relic_io (на e2.micro в тесте сообщества: 38.8k burst / ~7.45k sustained RPS)<sup>2</sup> | Более чем в 6 раз медленнее relic_native в сыром HTTP-бенчмарке вендора<sup>38</sup> | Идентична Shelf (исполняется поверх shelf)<sup>44</sup> |
| Память на 1 открытый idle TLS WebSocket (при 10 000 сокетов) | Выше relic_io из-за сессионных структур EndpointConnector<sup>45</sup> | **relic_io: 61.6 KiB / сокет**; **relic_native: 14.8 KiB / сокет** (снижение в 4.16 раза)<sup>2</sup> | Около 62 KiB / сокет (dart:io) | Около 62 KiB / сокет (dart:io) |
| Защищённость парсера заголовков и путей | Наследует Relic | Строгая типизация RFC 9110: отказ при CR/LF/NUL в заголовках, сегментация пути до %2F-декодирования (защита от обхода прокси), линейный парсер Authorization, 403 на cross-origin WS по умолчанию<sup>2</sup> | Сырые строковые карты, ручная проверка инъекций заголовков и WS Origin<sup>43</sup> | Наследует ограничения Shelf |
| Graceful Shutdown и отмена потоков | Внутренний жизненный цикл Serverpod | Встроенный close(grace: Duration, force: bool): рассылает код 1001 всем WebSocket, дренирует активные запросы, предоставляет connectionsInfo() и Request.cancelled Future<sup>2</sup> | Ручная обвязка поверх HttpServer.close(), нет встроенного учёта hijacked/WS | Ручная обвязка в кастомном entrypoint |
| Мультитенантность и фоновые задачи | FutureCall не поддерживает DLQ; нет встроенного транзакционного RLS-контекста | Не навязывает свой рантайм: напрямую использует WorkPersistence и axioma_authz из erp-sdk | Не навязывает свой рантайм | Не навязывает свой рантайм |
| Интеграция с OpenTelemetry (traceparent) | Длительное время оставалась незакрытой задачей (issue \#5003), собственная система DiagnosticEventHandler<sup>6</sup> | Свободное подключение dartastic_opentelemetry / otlp_dart первым слоем middleware<sup>48</sup> | Свободное подключение middleware | Свободное подключение middleware |

**Однозначный вердикт по развилке DF-01:** Фреймворк Serverpod полностью исключается из стека AiFina 2.0, а в качестве единого HTTP/WebSocket-хоста aifina-server (\[NEW IN AIFINA\]) утверждается чистый модульный **Relic ^2.0.1**. Тащить Serverpod ради одного транспортного слоя при уже готовых Drift, CommandBus, axioma_authz и WorkPersistence бессмысленно, поскольку сам Serverpod внутри себя использует Relic как веб-сервер<sup>41</sup>. В базовом профиле Cloud SaaS (за L7-балансировщиком по HTTP/1.1) и универсальном On-Prem по умолчанию используется адаптер relic_io (app.serve(noOfIsolates: ...)), не зависящий от микроархитектуры CPU; адаптер relic_native (app.serveNative()) активируется опциональным флагом конфигурации AIFINA_HTTP_ADAPTER=native на узлах с высокой плотностью WebSocket-соединений при выполнении его аппаратных требований (AES-NI, PCLMULQDQ и AVX на x64, либо ARMv8 крипто-расширения на arm64, а также TLS 1.3 при прямом терминировании шифрования)<sup>3</sup>.

### 1.3. Чистая архитектура aifina-server и правило AOT-компиляции Dart 3.13

При проектировании сборки aifina-server для On-Prem и Cloud необходимо учесть фундаментальное изменение компилятора Dart 3.10–3.13: поскольку package:sqlite3 ^3.9.x (и relic_native ^2.0.0) используют механизм **Native Assets (hook/build.dart)**, старая команда dart compile exe **не выполняет build hooks и аварийно останавливает компиляцию**<sup>8</sup>. Штатным способом AOT-сборки фиксируется команда **dart build cli --target bin/aifina_server.dart -o build/server**<sup>9</sup>. Она выполняет build и link хуки с tree-shaking неиспользуемых C-символов и формирует переносимую директорию bundle/ (bundle/bin/aifina_server на Linux или aifina_server.exe на Windows плюс bundle/lib/ со скомпилированными динамическими библиотеками, подгружаемыми из относительного пути ../lib)<sup>9</sup>. В Cloud SaaS это позволяет собирать минимальные защищённые Docker-образы FROM scratch (копируя /runtime/ из сборочного контейнера dart:3.13 и каталог bundle/)<sup>46</sup>. Если регламент конкретного закрытого контура On-Prem требует поставки буквально в виде одного файла без каталога lib/, библиотека sqlite3mc статически влинковывается во внешний исполняемый файл через CMake с настройкой hooks: user_defines: sqlite3: source: executable<sup>25</sup>.

Процесс aifina-server (\[NEW IN AIFINA\]) запускается с параметром --role=all \| api \| worker: в On-Prem один процесс совмещает пул HTTP/WS-изолятов RelicServer и выделенный изолят воркеров WorkPersistence, а в Cloud SaaS роли api и worker масштабируются независимыми Kubernetes Deployment. Все зависимости передаются явно через конструкторы и типизированный RequestContext Relic (0 глобальных синглтонов)<sup>42</sup>.

| **Слой / Маршрут aifina-server** | **Протокол и ответственность** | **Связь с примитивами erp-sdk и телеметрией** |
|----|----|----|
| /api/v1/\* | Внешний и клиентский REST API (OpenAPI 3.1), потоковая выдача PDF/XLSX | IdempotencyMiddleware (CommandStore + RFC 8785 JCS дайджест) → CommandBus / ReportingPersistence |
| /internal/wire/v1/\* | Федеративный межсервисный транспорт FlexCRM и Billium (first_party_sibling) | Верификация X-Axioma-Wire-Signature (RFC 8785 JCS), контроль X-Axioma-Deadline-Ms, приём billium.accounting.fact.v1 |
| /mcp | Единая точка входа **Stateless Streamable HTTP MCP 2026-07-28** (POST /mcp)<sup>17</sup> | axioma_mcp: маршрутизация по Mcp-Method/Mcp-Name, проброс Request.cancelled в токен отмены команды<sup>2</sup> |
| /ws/v1/events | Двунаправленный RelicWebSocket (строгая проверка Origin, 403 на чужие домены)<sup>47</sup> | Реактивные уведомления об изменении проводок и дельта-синхронизация axioma_sync |
| Конвейер Middleware | Otel → Deadline → KillSwitch → AuthN → Entitlement + PDP → Idempotency | dartastic_opentelemetry (^0.11.0+, OTLP/HTTP; для Windows On-Prem обязательно валидировать экспортер в CI согласно примечанию SDK<sup>48</sup>) + axioma_authz (2 мкс) |

Процедура корректного завершения работы (SIGTERM, SIGINT, SIGQUIT) выполняется строго последовательно:

1.  Эндпоинт готовности /readyz немедленно переключается в статус 503 Service Unavailable для вывода узла из балансировки до разрыва сокетов.

2.  Вызывается await relicServer.close(grace: const Duration(seconds: 20)), который отправляет фрейм 1001 всем активным RelicWebSocket, прекращает приём новых соединений и ожидает завершения текущих HTTP/MCP-обменов (по истечении 20 секунд принудительно вызывается close(force: true))<sup>2</sup>.

3.  Останавливается выборка новых задач из WorkPersistence, ожидается фиксация (COMMIT) активных транзакций воркеров (тайм-аут 10 с).

4.  Сбрасываются буферы спанов и метрик OTLP, после чего штатно закрывается PgPool (либо выполняется PRAGMA wal_checkpoint(TRUNCATE) для локального SQLite).

## 2. Матрица портов и адаптеров для 3 контуров (Standalone / On-Prem / Cloud)

### 2.1. Контракты гексагональных портов (пакет aifina_ports)

Все внешние инфраструктурные вызовы выносятся в чистый интерфейсный пакет packages/aifina_ports (\[NEW IN AIFINA\], Dart ^3.13.0, 0 платформенных зависимостей), который инжектируется в обработчики команд и воркеры поверх erp-sdk:

> Dart
>
> // Пакет: packages/aifina_ports \[NEW IN AIFINA\]\
> \
> abstract interface class FileCustodyPort {\
> Future\<CustodyReceipt\> putStream({\
> required String orgId, // Внутренний 26-символьный ULID организации\
> required Stream\<List\<int\>\> bytes,\
> required String fileName,\
> required String mimeType,\
> DateTime? legalHoldUntil, // 402-ФЗ (не менее 5 лет для первичных документов)\
> });\
> \
> Future\<Stream\<List\<int\>\>\> openReadStream({\
> required String orgId,\
> required String custodyRef,\
> required String expectedSha256Hex,\
> });\
> \
> /// При активном сроке legalHoldUntil ОБЯЗАН выбрасывать LegalHoldLockedException (HTTP 423).\
> Future\<void\> delete({required String orgId, required String custodyRef});\
> }\
> \
> abstract interface class OcrPort {\
> Future\<OcrExtractionResult\> extractPrimaryDocument({\
> required String orgId,\
> required String custodyRef,\
> required DocumentKindHint hint, // invoice, upd_5_03, act, fiscal_receipt\
> required CancellationToken cancelToken,\
> });\
> }\
> \
> abstract interface class TabularParserPort {\
> /// Потоковое чтение табличных книг без загрузки всего документа в кучу Dart.\
> Stream\<TabularRowBatch\> parseWorkbookStream({\
> required Stream\<List\<int\>\> fileBytes,\
> required TabularFormat format, // xlsx, xls, xlsb, xml_1c, csv\
> String? sheetName,\
> int maxUncompressedBytes = 134217728, // 128 MiB защита от Zip-bomb\
> int maxRows = 500000,\
> });\
> }\
> \
> abstract interface class EntitlementPort {\
> /// Валидация слота 'app:accounting', лимитов ИНН/мест и квоты AI-кредитов.\
> Future\<EntitlementDecision\> evaluateSlot({\
> required String orgId,\
> required String featureCapability,\
> int aiCreditsRequired = 0,\
> });\
> }\
> \
> abstract interface class EgressPort {\
> /// Управляемый внешний HTTP-вызов с SSRF IP-pinning, GCRA и поддержкой ГОСТ TLS.\
> Future\<EgressResponse\> send(EgressRequest request, {CancellationToken? cancelToken});\
> }\
> \
> abstract interface class DocumentRenderPort {\
> /// Детерминированный рендер PDF/A-2u (или PDF/A-3u с XML-вложением) из шаблонов .atcp.\
> Future\<Uint8List\> renderPdf({\
> required String templateId, // 'ru.upd.5_03', 'ru.invoice.gost_qr', 'ru.kudir.2026'\
> required Map\<String, Object?\> payload,\
> required PdfArchiveProfile profile, // pdfA2u, pdfA3uWithXml\
> EmbeddedAttachment? xmlAttachment,\
> });\
> \
> /// Потоковая генерация OOXML .xlsx в константной оперативной памяти O(1).\
> Stream\<List\<int\>\> renderXlsxStream({required XlsxWorkbookSpec spec});\
> }

### 2.2. Сводная матрица подстановки адаптеров по 3 контурам

| **Порт / Подсистема** | **Контур 1: Cloud SaaS (Мультитенантное облако Axioma)** | **Контур 2: Local Server On-Prem (Закрытый контур заказчика, AOT / Docker)** | **Контур 3: Standalone Desktop (Win / Linux / macOS, 100% офлайн)** |
|----|----|----|----|
| **СУБД и Persistence (axioma_data \[EXISTING SDK\])** | **PostgreSQL 19.0** (pgvector:pg19) + **PgBouncer 1.21+** (transaction mode) + FORCE RLS (set_config локально в транзакции)<sup>14</sup> | **PostgreSQL 19.0** (том /var/lib/postgresql или внешняя БД заказчика с FORCE RLS); для малых офисов до 5 мест допустим SQLite WAL (sqlite3mc 2.7.1)<sup>15</sup> | **Локальный SQLite 3 (sqlite3mc 2.7.1, ChaCha20-Poly1305)** в выделенном фоновом изоляте Drift + VaultFsGuard<sup>28</sup> |
| **FileCustodyPort** | VaulterHttpAdapter \[NEW IN AIFINA\] → **Vaulter** \[AXIOMA PACKAGE\] (CAS + XChaCha20-Poly1305 + ClamAV + 402-ФЗ Legal Hold 423) | OnPremCasCustodyAdapter \[NEW IN AIFINA\]: локальный FS / S3 MinIO + XChaCha20-Poly1305 + таблица сроков хранения в PG 19 с триггером запрета DELETE (423) + опциональный сокет clamd | LocalVaultCasAdapter \[NEW IN AIFINA\]: каталог cas/sha256/ рядом с БД, пофайловое шифрование XChaCha20-Poly1305 (ключ по HKDF от DEK базы) + BEFORE DELETE триггер SQLite (423) |
| **OcrPort** | KnowKitMcpAdapter \[NEW IN AIFINA\] → **KnowKit** \[AXIOMA PACKAGE\] (Docling + Tesseract RU/EN по Stateless MCP 2026-07-28) + списание в **ControLLM**<sup>17</sup> | Настраиваемый выбор: локальный Docker-сайкдар KnowKit \[AXIOMA PACKAGE\]; облачный KnowKit через EgressPort; либо AirGapNoOcrAdapter (импорт ФНС XML 5.03 / QR без нейросетей) | OptInCloudOcrAdapter (по API-ключу при наличии сети) + OfflineBarcodeExtractor (локальное декодирование QR чеков ФНС и ST00012 со сканов без интернета) |
| **TabularParserPort** | AgentHubAdapter \[NEW IN AIFINA\] → **AgentHub** \[AXIOMA PACKAGE\] (Rust 1.99 Axum + bwrap --unshare-net + calamine)<sup>34</sup> | LocalCalamineSandboxAdapter \[NEW IN AIFINA\]: компактный Rust CLI-воркер aifina-tabular (на базе calamine из AgentHub), вызываемый в bwrap --unshare-net --die-with-parent (Linux) или JobObject (Windows) поверх stdio<sup>35</sup> | Потоковый парсер Dart (стриминг .xlsx/.xml/1С .txt на базе ZIP-стримера axioma_regcontent в отдельном изоляте с лимитом 64 MiB) + бинарный aifina-tabular для старых .xls/.xlsb |
| **EntitlementPort** | TarifflerCloudAdapter \[NEW IN AIFINA\] → **Tariffler** \[AXIOMA PACKAGE\] (Ed25519 EntitlementSnapshot, slot = 'app:accounting') + **ControLLM** | OfflineAlicLicenseAdapter \[NEW IN AIFINA\]: локальная верификация подписанного тем же ключом Ed25519 файла лицензии .alic (схема EntitlementSnapshot с привязкой к ИНН и числу сессий, 0 сетевых запросов) | StandaloneLicenseAdapter \[NEW IN AIFINA\]: базовый локальный профиль или офлайн-файл .alic (подпись Ed25519 EntitlementSnapshot) |
| **EgressPort** | ProxymaEgressAdapter \[NEW IN AIFINA\] → **Proxyma** \[AXIOMA PACKAGE\] (GCRA, SSRF IP-pinning, ГОСТ mTLS) | PinnedDirectEgressAdapter \[NEW IN AIFINA\]: кастомный HttpClient с проверкой разрешённых IP до соединения (блок RFC 1918 / link-local / loopback), локальным GCRA и опциональным апстримом на ГОСТ-туннель | PinnedDirectEgressAdapter \[NEW IN AIFINA\] с мгновенным детерминированным исключением OfflineEgressBlockedException в офлайн-режиме |
| **DocumentRenderPort** | TypstFfiOrVaulterAdapter \[NEW IN AIFINA\]: встроенный Rust-рендерер Typst 0.15.1 (шаблоны .atcp) либо вызов Vaulter + AxXlsxStreamWriter<sup>56</sup> | TypstEmbeddedAdapter \[NEW IN AIFINA\] (libaifina_typst FFI / typst CLI с --ignore-system-fonts по шаблонам .atcp) + AxXlsxStreamWriter<sup>30</sup> | TypstEmbeddedAdapter \[NEW IN AIFINA\] (внутри бандла приложения, 100% офлайн) + AxXlsxStreamWriter<sup>57</sup> |
| **Идентификация и AR-мост** | **FlexCRM** Global Identity H1–H4 + **Billium** (billium.accounting.fact.v1 через billium/packages/contracts-dart) \[AXIOMA PACKAGE\] | Локальный OIDC/LDAP/Active Directory либо встроенный провайдер aifina-server (Argon2id + Ed25519 токены) | Локальное зашифрованное хранилище ключей (OS Keychain + мастер-пароль пользователя) |

### 2.3. Топология взаимодействия компонентов в 3 контурах развёртывания

> Фрагмент кода
>
> flowchart TB\
> subgraph Clients\["Клиентский уровень (Flutter 3.47.3 и Web)"\]\
> WebFull\["FlexCRM Слот aifina.nav.accounting (Flutter skwasm Multi-View)"\]\
> WebDeal\["FlexCRM Слот aifina.deal.invoices (Web Component без WASM, до 50 мс)"\]\
> DeskClient\["Десктопный клиент (Win / Linux / macOS Native AOT)"\]\
> end\
> \
> subgraph CoreSDK\["Единое учётное ядро packages/erp-sdk \[EXISTING SDK\]"\]\
> CmdBus\["CommandBus и идемпотентность (axioma_core)"\]\
> AuthZ\["PDP AuthZ p99=2мкс и генератор RLS (axioma_authz)"\]\
> Domain\["axioma_finance + axioma_tax + axioma_regcontent (.atcp TUF)"\]\
> DataLayer\["axioma_data (Drift 2.34+: CommandStore / Work / Reporting / Deployment)"\]\
> Ports\["Гексагональные порты aifina_ports \[NEW IN AIFINA\]"\]\
> CmdBus --\> AuthZ --\> Domain --\> DataLayer\
> Domain --\> Ports\
> end\
> \
> subgraph CloudContour\["Контур 1: Cloud SaaS (aifina-server на Relic 2.0.1)"\]\
> RelicCloud\["Relic 2.0 API + Wire + Stateless MCP 2026-07-28"\]\
> PG19Cloud\["PostgreSQL 19.0 + PgBouncer (transaction mode, FORCE RLS)"\]\
> AxiomaCloud\["Сервисы Axioma \[AXIOMA PACKAGE\]: Vaulter / KnowKit / AgentHub / Proxyma / Tariffler / Billium"\]\
> WebFull --\> RelicCloud\
> WebDeal --\> RelicCloud\
> RelicCloud --\> CmdBus\
> DataLayer --\> PG19Cloud\
> Ports --\> AxiomaCloud\
> end\
> \
> subgraph OnPremContour\["Контур 2: Local Server On-Prem (dart build cli AOT / Docker)"\]\
> RelicOnPrem\["Relic 2.0 AOT Server + воркеры WorkPersistence"\]\
> PG19OnPrem\["PostgreSQL 19.0 (/var/lib/postgresql) или SQLite WAL"\]\
> OnPremAdapters\["Локальные адаптеры: CAS XChaCha20 / bwrap+calamine / .alic Ed25519 / Typst 0.15.1"\]\
> DeskClient --\> RelicOnPrem\
> RelicOnPrem --\> CmdBus\
> DataLayer --\> PG19OnPrem\
> Ports --\> OnPremAdapters\
> end\
> \
> subgraph StandaloneContour\["Контур 3: Standalone Desktop (Одиночный инсталлятор, 100% Offline)"\]\
> InProcBus\["In-Process CommandBus (без сетевых сокетов)"\]\
> SqliteMC\["SQLite 3 + sqlite3mc 2.7.1 (ChaCha20-Poly1305) + VaultFsGuard"\]\
> LocalAdapters\["Офлайн-адаптеры: LocalVaultCAS / Typst 0.15.1 FFI / Streaming XLSX"\]\
> DeskClient --\> InProcBus\
> InProcBus --\> CmdBus\
> DataLayer --\> SqliteMC\
> Ports --\> LocalAdapters\
> end

## 3. Протокольное выравнивание (RFC 8785 JCS, ULID↔UUIDv7, PG 19 + PgBouncer, Stateless MCP 2026-07-28)

### 3.1. Единый стандарт канонизации JSON (C-03): миграция axioma_utils на RFC 8785 (JCS)

Причина протокольной несовместимости между axioma_utils (\[EXISTING SDK\]) и облачной шиной packages/wire / billium_contracts заключается в алгоритме сравнения имён свойств JSON-объектов. Реализованный в axioma_utils канонизатор сортирует ключи побайтово в кодировке **UTF-8**, тогда как стандарт **RFC 8785 Section 3.2.3 (JSON Canonicalization Scheme, JCS)** требует лексикографической сортировки раскодированных строк ключей как массивов беззнаковых 16-битных кодовых единиц **UTF-16 (code units)** с сохранением порядка элементов массивов<sup>11</sup>. На символах U+0000..U+D7FF оба алгоритма дают идентичный результат, но при одновременном присутствии символов **вне BMP (U+10000..U+10FFFF)** и символов **верхнего диапазона BMP (U+E000..U+FFFF)** порядок сортировки инвертируется<sup>12</sup>. Так, эмодзи 😀 (U+1F600) кодируется в UTF-8 байтами F0 9F 98 80 (старший байт 0xF0), а в UTF-16 — суррогатной парой \[0xD83D, 0xDE00\] (первый юнит 0xD83D); напротив, символ U+E000 (или U+FB33 из тестового вектора RFC 8785 п. 3.2.3) имеет UTF-8 запись EE 80 80 (0xEE \< 0xF0), но UTF-16 юнит \[0xE000\] (0xE000 \> 0xD83D)<sup>12</sup>. В результате UTF-8 сортировка помещает U+E000 перед U+1F600, а RFC 8785 JCS — U+1F600 перед U+E000, полностью разрушая проверку подписей Ed25519 и HMAC-SHA256<sup>12</sup>.

При реализации Rfc8785Jcs в axioma_utils (\[UPSTREAM PR\], 0 внешних зависимостей — без подключения неаудированных сторонних пакетов с pub.dev<sup>62</sup>) учитываются четыре инженерных инварианта кросс-языковой совместимости Dart 3.13 и PHP 8.6:

1.  В языке Dart класс String (dart:core во всех таргетах: VM, AOT и dart2wasm) внутренне хранит последовательность 16-битных UTF-16 code units, а стандартный метод a.compareTo(b) сравнивает кодовые единицы по значению uint16<sup>63</sup>. Следовательно, вызов keys.sort((a, b) =\> a.compareTo(b)) над раскодированными ключами в Dart нативно реализует порядок RFC 8785 п. 3.2.3 без промежуточной конвертации буферов<sup>11</sup>.

2.  В соответствии с RFC 8785 и профилем I-JSON (RFC 7493) любые неспаренные (одиночные) суррогаты UTF-16 (0xD800..0xDFFF) обязаны немедленно отвергаться исключением FormatException, а среди символов строки экранируются исключительно ", \\ управляющие коды U+0008..U+000D (\b, \t, \n, \f, \r) и прочие символы меньше U+0020 (в нижнем регистре \u00xx); прямой слэш / никогда не экранируется<sup>12</sup>.

3.  Числа форматируются строго по правилам ECMA-262 Number::toString: -0.0 превращается в "0", 1.0 — в "1", диапазон \[1e-6, 1e21) записывается без экспоненты, а значения вне него — в экспоненциальной нотации (1e-7, 1e+21), NaN и Infinity запрещены<sup>11</sup>. Критическая ловушка конвергенции состоит в том, что int в Dart AOT/dart2wasm имеет разрядность int64 (±9 223 372 036 854 775 807), тогда как I-JSON / RFC 8785 ограничивает числа точной мантиссой IEEE-754 binary64 **±9 007 199 254 740 991 (2^53 - 1, что соответствует 90 071 992 547 409,91 руб. в копейках)**<sup>12</sup>. Поэтому Rfc8785Jcs в Dart при попытке сериализовать int с модулем больше 9007199254740991 выбрасывает JcsUnsafeIntegerException, а все 64-битные идентификаторы документов (например, BIGINT из Billium) передаются в JSON-контрактах исключительно строками<sup>12</sup>.

4.  Для сохранения 100% обратной совместимости уже записанных в БД внутренних аудиторских следов erp-sdk старый сериализатор переименовывается в CanonicalJsonUtf8V1 (с депрекацией старого алиаса для новых вызовов) и остаётся закреплённым только за внутренними полями DecisionTrace и facts_hash версии axioma-utf8-v1. Все внешние контракты (flex-wire, billium_contracts, Tariffler, Idempotency-Key тела HTTP и pinnedMcpTools) переводятся строго на Rfc8785Jcs, а на стороне PHP 8.6 (packages/wire) фиксируется сортировка ключей через сравнение UTF-16BE, представление пустых словарей как stdClass ({}) и флаги JSON_UNESCAPED_SLASHES \| JSON_UNESCAPED_UNICODE<sup>69</sup>.

| **ID вектора** | **Проверяемое граничное условие** | **Ожидаемая каноническая строка RFC 8785 (UTF-8)** | **Эталонный SHA-256 (hex, lowercase)** |
|----|----|----|----|
| JCS-V1 | Инверсия суррогатной пары U+1F600 (😀, 0xD83D) против U+E000 (0xE000); в UTF-8 сортировке даёт иной хеш 87195453...<sup>12</sup> | {"😀":2,"":1} (байты UTF-8: 7b22f09f9880223a322c22ee8080223a317d) | 28c95d1bbb2209223307e62f489020e8f9e0cfa16adf2daf6d88127a1e8dd22a |
| JCS-V2 | Полный набор ключей из RFC 8785 Section 3.2.3 (\r, 1, 10, 2, a, U+0080, U+20AC, U+1F600, U+FB33)<sup>11</sup> | Результирующий массив ключей: \["\r","1","10","2","a","\u0080","€","😀","<span dir="rtl">ד</span>ּ"\] | Проверка точного совпадения индексов ключей |
| JCS-V3 | Комплексный финансовый пакет: слэши /, -0.0 -\> 0, 1.0 -\> 1, 1e-7, вложенный словарь с U+1F600 и U+E000<sup>12</sup> | {"amountMinor":150000,"currency":"RUB","docRef":"billium/2026/01","meta":{"😀":"ok","":"pua"},"rate":1,"tiny":1e-7,"zero":0} | 8f27cb48d3ee2bca8b2a5955cd5527c3fe5200d4a242a8fd52a65d9460c7f50a |

### 3.2. Канон идентификаторов (C-04): ULID внутри AiFina и типизированные мосты внешних систем

Идея бинарного перекодирования 128 бит между внутренним ULID и внешним UUIDv7 (даже при наличии нативного приведения bytea \<-\> uuid в PostgreSQL 19.0<sup>13</sup>) отвергается из-за структурной несовместимости форматов<sup>12</sup>. В стандарте RFC 9562 (UUIDv7) биты 48..51 обязаны содержать версию 0111 (7), а биты 64..65 — вариант 10, тогда как в ULID все 80 бит случайной части произвольны. Прямая упаковка легального ULID 01M8T0T300ZZZZZZZZZZZZZZZZ в 16 байт uuid порождает строку 01a2340d-0c00-ffff-ffff-ffffffffffff с невалидным нибблом версии f, которая отклоняется валидаторами FlexCRM и Tariffler, а обратная запись внешних UUIDv4 во внутренний PK ломает монотонность вставки в B-Tree индексы axioma_data<sup>12</sup>.

Фиксируется строгое разделение идентификаторов: все первичные и внешние ключи собственных таблиц erp-sdk и aifina-server остаются **26-символьными строками ULID (Crockford Base32 uppercase)** — тип TEXT NOT NULL в SQLite и **TEXT COLLATE "C" NOT NULL** в PostgreSQL 19.0 (коллация "C" обеспечивает побайтовое сравнение без накладных расходов ICU и позволяет планировщику PG 19 переписывать NOT IN по NOT NULL колонкам в быстрый Hash Anti Join<sup>71</sup>). Идентификаторы смежных сервисов экосистемы хранятся исключительно в отдельных типизированных колонках внешних ссылок.

| **Контур / Система** | **Имя поля в контракте** | **Тип в Dart (erp-sdk / aifina)** | **Тип в PG 19.0 / SQLite** | **Представление в JSON Wire (RFC 8785)** | **Ограничение целостности в axioma_data** |
|----|----|----|----|----|----|
| AiFina (внутренние PK/FK) | id, orgId, commandId | UlidString (String, 26 симв.) | TEXT COLLATE "C" / TEXT | "01M8T0T300FAY94D2PF2DBSQQG" | PRIMARY KEY (id) |
| FlexCRM (H1 User, H2 Org, H3 Workspace, H4 Deal) | externalOrgUuid, flexDealUuid, actorUuid | UuidV7String (String, 36 симв.) | UUID (PgTypes.uuid) / TEXT<sup>4</sup> | "01a2340d-0c00-7abc-9234-56789abcdef0" | UNIQUE (external_org_uuid) на organizations; INDEX (org_id, flex_deal_uuid) |
| Billium (billium.accounting.fact.v1) | billiumLegalDocId, sourceFactRef | int (int64) + String | BIGINT + TEXT COLLATE "C" | "billiumLegalDocId": "9007199254740999" (строка!), "sourceFactRef": "..."<sup>12</sup> | UNIQUE (org_id, source_fact_ref) (идемпотентный приём фактов AR) |
| Vaulter (CAS узлы) | vaulterNodeUuid, sha256Hex | UuidV7String + String (64 hex) | UUID / TEXT + TEXT | "01a2..." + "e3b0c442..." | UNIQUE (org_id, vaulter_node_uuid) |
| Tariffler | snapshotUuid | UuidV7String | UUID / TEXT | "01a2..." | Хранение в DeploymentPersistence |

### 3.3. Чеклист совместимости PostgreSQL 19.0 + PgBouncer (transaction mode) + drift_postgres (C-02, DF-03)

1.  **Точки монтирования и эксплуатационные примитивы PostgreSQL 19.0 (pgvector/pgvector:pg19):** В официальных Docker-образах PostgreSQL 18+ и 19.0 (релиз GA 19 ноября 2026<sup>71</sup>) дефолтный путь PGDATA изменён на версионированный /var/lib/postgresql/19/docker, а объявленный VOLUME перенесён в **/var/lib/postgresql**<sup>15</sup>. Монтирование тома по старому пути /var/lib/postgresql/data приводит к аварийной остановке контейнера postgres:19<sup>74</sup>. Во всех манифестах On-Prem и Cloud том монтируется строго в /var/lib/postgresql (что обеспечивает быстрый апгрейд через pg_upgrade --link)<sup>15</sup>, аутентификация переводится на scram-sha-256 (MD5 в PG 19 выдаёт предупреждение депрекации при входе)<sup>72</sup>, для фонового сжатия горячих таблиц очередей используется встроенная в ядро PG 19 неблокирующая команда **REPACK (CONCURRENTLY)**, а для атомарного чтения/регистрации ключей идемпотентности в CommandStore — новая конструкция **INSERT ... ON CONFLICT DO SELECT**<sup>51</sup>.

2.  **Фиксация версий драйверов Dart:** В axioma_data закрепляются версии drift: ^2.34.2 (с плановым переходом на ^2.35.4), drift_postgres: ^1.3.1 и **postgres: ^3.5.19 (или ^3.6.0)**<sup>4</sup>. Версия postgres \>= 3.5.19 строго обязательна, так как в ней исправлены три критические ошибки работы в пуле: ложная отмена следующего запроса на переиспользованном соединении после срабатывания тайм-аута предыдущего запроса, закрытие здорового коннекта пулом после обычной нефатальной SQL-ошибки и квадратичное падение скорости декодирования длинных чисел numeric<sup>16</sup>.

3.  **Настройка Extended Query Protocol поверх PgBouncer (pool_mode = transaction):** На стороне PgBouncer (1.21+) задаются параметры **pool_mode = transaction** и **max_prepared_statements = 200**, благодаря чему пулер прозрачно отслеживает и пересоздаёт протокольные подготовленные выражения драйвера между серверными соединениями PG 19<sup>14</sup>. Это позволяет драйверу postgres работать в штатном бинарно-параметризованном режиме **QueryMode.extended** (с безымянными порталами) без уязвимостей конкатенации строк<sup>81</sup>. Для аварийной совместимости с внешними пулерами заказчиков в On-Prem, где max_prepared_statements = 0, в конфиге aifina-server выводится флаг переключения ConnectionSettings(queryMode: QueryMode.simple) (декодеры numeric/jsonb/timestamptz для QueryMode.simple стабилизированы в postgres \>= 3.2.1)<sup>16</sup>. Рабочие поды открывают БД исключительно через **PgDatabase.opened(pool, enableMigrations: false)**<sup>4</sup>, тогда как DDL-миграции Drift выполняются отдельным шагом напрямую в порт PostgreSQL 5432 в обход транзакционного пулера.

4.  **Строгая транзакционная изоляция GUC для FORCE RLS:** Выполнение сессионных команд SET поверх pool_mode = transaction категорически запрещено из-за утечки состояния между запросами разных организаций<sup>14</sup>. Также полностью исключаются LISTEN/NOTIFY и курсоры WITH HOLD на транзакционном пуле<sup>14</sup>. Каждый запрос axioma_data исполняется внутри Pool.runTx, первым оператором устанавливая локальные переменные транзакции через set_config(..., is_local = true):

> Dart
>
> Future\<T\> runTenantTx\<T\>(\
> pg.Pool pool, {\
> required String orgUlid,\
> required String actorUlid,\
> int statementTimeoutMs = 5000,\
> required Future\<T\> Function(pg.TxSession tx) action,\
> }) async {\
> return pool.runTx((tx) async {\
> await tx.execute(\
> pg.Sql.indexed(\
> "SELECT set_config('axioma.org_id', \\1, true), "\
> " set_config('axioma.actor_id', \\2, true), "\
> " set_config('statement_timeout', \\3, true)",\
> ),\
> parameters: \[orgUlid, actorUlid, '\$statementTimeoutMs'\],\
> );\
> return await action(tx);\
> });\
> }

5.  **Устойчивость к обрывам и блокировкам:** При получении транзиентных кодов PostgreSQL 57P01 (admin_shutdown), 57P03 (cannot_connect_now), 08006 (connection_failure) и 40001 (serialization_failure) диспетчер повторяет транзакцию до 3 раз с экспоненциальным джиттером (50 мс → 150 мс → 400 мс), опираясь на запись идемпотентности в CommandStore. Для сквозной беспропускной нумерации первичных документов (счетов, УПД, кассовых ордеров) внутри тенанта применяются исключительно транзакционные рекомендательные блокировки **pg_advisory_xact_lock**, автоматически снимаемые при COMMIT/ROLLBACK до возврата коннекта в пул PgBouncer<sup>14</sup>.

### 3.4. Выравнивание axioma_mcp со Stateless Streamable HTTP MCP 2026-07-28 (C-06)

Спецификация **Model Context Protocol ревизии 2026-07-28** полностью ликвидировала транспортные сессии (Mcp-Session-Id), стартовый обмен initialize / notifications/initialized, серверные запросы к клиенту по открытым потокам и досылку потерянных SSE-событий по Last-Event-ID<sup>18</sup>. В axioma_mcp (\[UPSTREAM PR\]) внедряется чистый stateless-транспорт, полностью совместимый с knowkit/mcp-bridge и обычными round-robin балансировщиками<sup>18</sup>.

Все обращения поступают строго методом POST /mcp (GET /mcp отвечает 405 Method Not Allowed)<sup>19</sup>. Сервер проверяет совпадение заголовка MCP-Protocol-Version: 2026-07-28 с полем params.\_meta\["io.modelcontextprotocol/protocolVersion"\] (при несовпадении возвращается 400 Bad Request / UnsupportedProtocolVersionError), валидирует заголовок Origin, Accept: application/json, text/event-stream и обязательные зеркальные заголовки маршрутизации Mcp-Method и Mcp-Name<sup>17</sup>. Реализуется обязательный метод server/discover, а ответы tools/list и resources/list снабжаются метаданными кэширования ttlMs: 300000 и cacheScope: "private"<sup>18</sup>; схемы инструментов публикуются в диалекте JSON Schema 2020-12<sup>90</sup> и подписываются SHA-256 хешем от Rfc8785Jcs для реестра pinnedMcpTools в FlexCRM.

Каждый успешный ответ включает обязательное поле resultType: "complete" для завершённых вызовов либо "input_required" для паттерна **Multi Round-Trip Requests (MRTR)**<sup>19</sup>. Критические финансовые операции (закрытие периода, проведение налога) возвращают resultType: "input_required" со структурой inputRequests и идентификатором подготовленного черновика без удержания сетевого соединения открытым; после подтверждения пользователем клиент повторяет POST /mcp с полем inputResponses<sup>19</sup>. Закрытие HTTP-потока со стороны клиента связывается через Relic Request.cancelled с немедленной отменой выполнения тула<sup>2</sup>, а поскольку обрыв SSE-стрима в протоколе 2026-07-28 обязывает клиента перепослать запрос с **новым** JSON-RPC id<sup>19</sup>, каждый мутирующий MCP-инструмент AiFina требует в аргументах бизнес-ключ idempotencyKey.

| **Заголовок HTTP / Wire** | **Направление** | **Формат / Пример значения** | **Правило обработки на границе** |
|----|----|----|----|
| traceparent, tracestate | Сквозной (W3C) | 00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01 | Сквозная трассировка OTel (в MCP также передаётся внутри params.\_meta.traceparent)<sup>19</sup> |
| X-Axioma-Wire-Timestamp | FlexCRM / Billium ↔ AiFina | Строка Unix epoch в секундах | Защита от повторов: отказ 401, если модуль разницы со временем сервера превышает 300 с<sup>69</sup> |
| X-Axioma-Wire-Signature | FlexCRM / Billium ↔ AiFina | ed25519=... или hmac-sha256=... | Криптографическая подпись канонической строки METHOD + "\n" + PATH + "\n" + TS + "\n" + SHA256(Rfc8785Jcs(body)) |
| X-Axioma-Deadline-Ms | Сквозной | Целое число миллисекунд | Остаток бюджета времени запроса; пробрасывается в statement_timeout транзакции PG 19 |
| X-Axioma-Org-Uuid | FlexCRM → AiFina | UUIDv7 (H2 Global Identity) | Маппится во внутренний org_id (ULID) и связывается с axioma.org_id в транзакции |
| Idempotency-Key | Клиент / Wire → AiFina | Строка 16..128 символов | При повторе ключа с другим JCS SHA-256 тела запроса возвращать 409 IDEMPOTENCY_MISMATCH<sup>93</sup> |
| MCP-Protocol-Version | MCP Client → /mcp | 2026-07-28 | Обязателен для каждого POST /mcp; сверяется с \_meta<sup>17</sup> |
| Mcp-Method, Mcp-Name | MCP Client → /mcp | tools/call, aifina.post_invoice | Зеркалирование метода и имени тула для безпарсинговой проверки в Kill-Switch и L7-шлюзах<sup>17</sup> |

## 4. Архитектура клиента, встраивание в FlexCRM (first_party_sibling) и защита грида AxDataGrid

### 4.1. Двухрежимное федеративное встраивание в веб-оболочку FlexCRM (C-07, DF-12)

Два UI-слота FederatedModuleContract решают полярные задачи и не должны обслуживаться одинаковым рантаймом. Начиная с Flutter 3.29 HTML-рендерер полностью удалён из движка, поэтому любая сборка Flutter Web рендерится в аппаратный холст WebGL/WebGPU<sup>22</sup>, а отложенная загрузка Wasm-модулей (--enable-wasm-deferred-loading) появляется только во Flutter 3.50+ и недоступна на текущей ветке проекта Flutter 3.47.3<sup>94</sup>. Следовательно, попытка монтировать Flutter-виджет внутрь каждой карточки сделки CRM приводила бы к инициализации многомегабайтного WASM-движка ради отображения таблицы из 3–5 счетов<sup>20</sup>.

| **Архитектурный параметр** | **Слот 1: aifina.nav.accounting (Полноэкранный модуль «Бухгалтерия и Финансы»)** | **Слот 2: aifina.deal.invoices (Микровкладка «Счета, оплаты и УПД» в сделке CRM)** |
|----|----|----|
| **Технология исполнения** | **Flutter Web 3.47.3 (dart2wasm + skwasm) в режиме Multi-View (multiViewEnabled: true)**<sup>20</sup> | **Нативный Web Component \`\<aifina-deal-invoices\>\` (\[NEW IN AIFINA\], автономный ES-модуль без WASM)** |
| **Бюджет загрузки и отклика** | Инициализация движка один раз на вкладку браузера (engineInitializer.initializeEngine); повторный вход в раздел мгновенный через app.addView<sup>20</sup> | **Целевой бюджет пакета до 20 КБ сжатого JS+CSS, 0 МБ WASM, 0 контекстов WebGL; целевой TTI до 50 мс** |
| **Жизненный цикл в SPA FlexCRM** | Монтирование в контейнер через viewId = app.addView({ hostElement, initialData }); при переходе в другой раздел CRM вызывается app.removeView(viewId) без уничтожения прогретой WASM-кучи<sup>20</sup> | Декларативная вставка \`\<aifina-deal-invoices\>\` в карточку сделки Vue с изоляцией стилей через Shadow DOM и CSS-переменные Themeon |
| **Функциональный контур** | Полный стек axioma_ui: формы AXF (reactive_forms), AxDataGrid на 100k+ строк ОСВ, графики fl_chart, ассистент и проводки | Чтение проекции GET /api/v1/crm-bridge/deals/:dealUuid/financials, индикация оплат из Billium/AiFina, выписка счёта по шаблону сделки, скачивание PDF УПД/Счёта с QR и deep-link переход в aifina.nav.accounting |

**Блокировка скрытой деградации dart2wasm → dart2js (защита инварианта int64):** Аудит загрузчика Flutter Web вскрывает опасную двухуровневую тихую деградацию сборки flutter build web --wasm, происходящую без единого предупреждения в консоли<sup>21</sup>. На **Этапе 1** Flutter генерирует двойной бандл (main.dart.wasm + main.dart.js) и зашивает в flutter_bootstrap.js ограничивающий список wasmAllowList: { blink: true, gecko: false, webkit: false, unknown: false }<sup>21</sup>. В результате пользователи Safari (webkit) и Firefox (gecko) по умолчанию прозрачно переводятся на main.dart.js (dart2js + CanvasKit)<sup>21</sup>, где 64-битный int деградирует в IEEE-754 double, нарушая фундаментальный запрет erp-sdk! На **Этапе 2**, если страница не изолирована заголовками COOP/COEP (window.crossOriginIsolated == false), рендерер skwasm переключается из многопоточного режима (SharedArrayBuffer) в однопоточный (skwasmSingleThreaded) — однако этот режим по-прежнему исполняет чистый dart2wasm (kIsWasm == true) с честным 64-битным int64<sup>21</sup>.

Для гарантированного предотвращения запуска dart2js в aifina-web (\[NEW IN AIFINA\]) фиксируются три меры:

1.  Кастомный web/flutter_bootstrap.js явно задаёт wasmAllowList: { blink: true, webkit: true, gecko: true, unknown: false } и multiViewEnabled: true, открывая Wasm-рантайм для современных браузеров (Chromium 137+, Safari 26.2+, Firefox 147+)<sup>20</sup>. Сборка выполняется с флагом --web-content-hash для неизменяемого кэширования .wasm и ассетов по 8-символьному SHA-256 хешу<sup>97</sup>.

2.  Пост-обработка артефакта сборки физически удаляет main.dart.js и оставляет в \_flutter.buildConfig.builds только цель dart2wasm (skwasm), а при отсутствии поддержки WasmGC в устаревшем браузере рендерит понятный HTML-экран с минимальными версиями браузеров вместо тихого старта JS-сборки<sup>95</sup>.

3.  В точке входа main() добавляется жёсткий барьер времени выполнения: if (!const bool.fromEnvironment('dart.tool.dart2wasm')) throw StateError('dart2js runtime prohibited');<sup>21</sup>. Веб-оболочка FlexCRM на маршруте /accounting/\* отдаёт заголовки Cross-Origin-Opener-Policy: same-origin и Cross-Origin-Embedder-Policy: credentialless для активации многопоточного skwasm<sup>21</sup>.

**Клавиатурный фокус, буфер обмена и печать во встроенном Multi-View:** Когда фокус находится внутри контейнера hostElement слота aifina.nav.accounting, глобальные хоткеи оболочки FlexCRM пропускают события с event.target.closest('\[data-aifina-view\]'), позволяя axioma_ui обрабатывать бухгалтерские комбинации (Ins, F2, F9, Ctrl+Enter). Копирование и вставка диапазонов ячеек в AxDataGrid используют формат TSV (text/plain с разделителями \t и \n), обеспечивая двусторонний обмен с таблицами Excel и Univer Sheets<sup>24</sup>. Нажатие Ctrl+P перехватывается на уровне Shortcuts Flutter и запрашивает векторный PDF/A-2u через DocumentRenderPort вместо печати растрового канваса браузера.

> Фрагмент кода
>
> sequenceDiagram\
> participant Host as "FlexCRM Web Shell (Vue SPA)"\
> participant CRM_BE as "FlexCRM Control Plane"\
> participant AiFina_BE as "aifina-server (Relic 2.0.1)"\
> participant SlotDeal as "aifina-deal-invoices (Web Component)"\
> participant SlotAcc as "AiFina Flutter skwasm (Multi-View)"\
> \
> Host-\>\>CRM_BE: "Открытие карточки сделки или раздела Бухгалтерия"\
> CRM_BE-\>\>AiFina_BE: "POST /internal/wire/v1/sso/ticket (Signed RFC 8785 JCS, H1+H2)"\
> AiFina_BE--\>\>CRM_BE: "Короткоживущий ViewToken (TTL=300с, org_ulid)"\
> CRM_BE--\>\>Host: "ViewToken + токены темы Themeon (DTCG 2025.10)"\
> alt "Микровкладка сделки (aifina.deal.invoices)"\
> Host-\>\>SlotDeal: "Монтирование Custom Element (token, CSS vars --ax-\*)"\
> SlotDeal-\>\>AiFina_BE: "GET /api/v1/crm-bridge/deals/:uuid/financials"\
> AiFina_BE--\>\>SlotDeal: "JSON-проекция счетов, оплат и статусов УПД (до 35 мс)"\
> else "Полноэкранный раздел учёта (aifina.nav.accounting)"\
> Host-\>\>SlotAcc: "app.addView({ hostElement, initialData: { token, dtcgTheme } })"\
> SlotAcc-\>\>AiFina_BE: "REST /api/v1/\* + WS /ws/v1/events"\
> Host-\>\>SlotAcc: "JS Interop: syncTheme(dtcgMode) / rotateToken()"\
> end

### 4.2. Изоляция и вендоринг грида trina_grid за адаптером AxDataGrid (DF-16)

Пакет trina_grid (v2.4.0 на ноябрь 2026, лицензия MIT, форк pluto_grid, поддерживаемый @doonfrs / trinavo.com) обеспечивает полноценное клавиатурное управление на десктопе и в вебе<sup>23</sup>, однако несёт два прямых риска для AiFina: единичный bus-factor автора<sup>101</sup> и включение в ветку 2.4.0 тяжёлых лишних зависимостей (pdf, rxdart, shadcn_ui), добавленных ради встроенных окон экспорта<sup>23</sup>.

Для устранения обоих рисков в axioma_ui (\[UPSTREAM PR\]) реализуется четырёхступенчатая защита:

1.  **Антикоррупционный адаптер AxDataGrid\<TRow\>:** Все классы Trina\* полностью скрываются внутри приватной директории axioma_ui/lib/src/grid_adapter/. Наружу экспортируются только собственные иммутабельные контракты AxColumnSpec, AxCellFormat, AxEditPolicy, AxGridShortcut и AxStickyTotalsSpec. В анализатор tools/axioma_lints (analyzer 14.4.0) добавляется правило forbid_direct_trina_grid_import, запрещающее прямой импорт грида в доменных и экранных пакетах.

2.  **Облегчённый вендоринг (vendor/trina_grid_lean):** Исходный код trina_grid 2.4.0 (MIT) вендорится в репозиторий с вырезанием встроенного PDF-экспортёра и пакетов pdf и shadcn_ui из графа зависимостей<sup>23</sup>, что стабилизирует сборку и уменьшает размер WASM-бандла.

3.  **Оконная виртуализация 100 000+ строк ОСВ (AxWindowedGridSource):** Загрузка 100k объектов TrinaRow целиком в память запрещается. Поверх механизма ленивой подгрузки<sup>24</sup> реализуется курсорный источник AxWindowedGridSource, запрашивающий срезы из ReportingPersistence ключевой пагинацией (WHERE (sort_key, id) \> (?, ?) LIMIT 200) и удерживающий в памяти не более 3 активных страниц (600 строк). Итоговые строки оборотно-сальдовой ведомости (входящее/исходящее сальдо, обороты Дт/Кт по субсчетам) рассчитываются SQL-агрегатами на стороне СУБД и рендерятся в фиксированных (pinned) верхнем и нижнем блоках AxStickyTotalsSpec вне скроллируемого полотна.

4.  **Безболезненная заменяемость рендерера:** При необходимости полной смены табличного движка внутренняя реализация AxDataGrid переключается на официальный two_dimensional_scrollables (TableView) команды Flutter без модификации прикладных модулей.

## 5. Инженерия Standalone/On-Prem: вердикт OQ-3 (sqlite3mc vs SQLCipher), защита от NFS/SMB и TUF Auto-Update

### 5.1. Окончательный вердикт по OQ-3 / C-17: sqlite3mc против SQLCipher в Dart 3.13

| **Критерий выбора** | **SQLite3MultipleCiphers (sqlite3mc 2.7.1)** | **SQLCipher Community Edition (4.6+)** |
|----|----|----|
| Поддержка в package:sqlite3 ^3.9.x (Build Hooks) | Встроенная опция hooks: user_defines: sqlite3: source: sqlite3mc<sup>8</sup> | Опция source: sqlcipher<sup>25</sup> |
| Зависимость от системного / внешнего OpenSSL | **Отсутствует** (самодостаточная C-амальгамация без внешних крипто-DLL)<sup>25</sup> | **Линкует OpenSSL** на Windows и Linux (увеличение поверхности CVE и конфликты символов в процессе)<sup>25</sup> |
| Синхронность с актуальным ядром SQLite 3 | Сборка идёт на свежей версии SQLite 3<sup>25</sup> | Документация package:sqlite3 явно указывает, что сборка sqlcipher может содержать более старую версию SQLite<sup>25</sup> |
| Базовый шифр и работа на офисных ПК без AES-NI | **AEAD ChaCha20-Poly1305 по умолчанию** (стабильно высокая скорость даже без аппаратного AES) + обратная совместимость с SQLCipher legacy=4<sup>26</sup> | AES-256-CBC + HMAC (деградация на бюджетных CPU без аппаратных инструкций AES)<sup>54</sup> |
| Лицензия и проверка цепочки поставки | **MIT License** (Ulrich Telle, Windows-подпись SignPath Foundation) + **SLSA Level 3** аттестации и CycloneDX SBOM в sqlite3 \>= 3.5.2<sup>25</sup> | BSD-3-Clause + двойное лицензирование OpenSSL<sup>25</sup> |

**Инженерный вердикт по OQ-3:** Для Standalone Desktop и SQLite-режима On-Prem утверждается **sqlite3mc официального стабильного релиза 2.7.1** через Dart Build Hooks (package:sqlite3 ^3.9.x)<sup>8</sup>. (Важное ограничение на декабрь 2026: находящаяся в разработке ветка sqlite3mc 2.8.0 с экспериментальным aes256gcm и бетой SQLCipher 5 официально помечена мейнтейнером как непригодная для продакшена — используется строго релиз 2.7.1 с алгоритмом chacha20<sup>28</sup>). Для воспроизводимой сборки в изолированном контуре CI Axioma задаётся внутреннее зеркало проверенных по SHA-256 артефактов через url_pattern<sup>25</sup>.

**Критическое правило размещения хука в монорепозитории (Pub Workspace):** Блок hooks: user_defines: sqlite3: source: sqlite3mc **обязан находиться в корневом pubspec.yaml всего pub workspace** (либо в pubspec.yaml конечного приложения, если оно собирается вне workspace)<sup>26</sup>. Размещение этой директивы только во вложенном пакете axioma_data игнорируется раннером хуков, что приводит к тихой подстановке обычного незашифрованного SQLite, в котором PRAGMA key молча возвращает пустой результат без шифрования диска<sup>26</sup>.

**Трёхслотовая модель управления ключом (DEK) и пролог инициализации:** Страницы БД шифруются случайным 256-битным ключом данных **DEK (32 байта)**, обёрнутым (XChaCha20-Poly1305) в локальном манифесте \<vault\>.keystore.json в трёх независимых слотах (смена пароля перезаписывает только 120-байтовый слот без перешифрования гигабайтного файла БД через PRAGMA rekey<sup>102</sup>):

1.  **Слот OS Keychain:** Windows — Win32 DPAPI CryptProtectData (crypt32.dll); macOS — Security.framework (SecItemAdd / SecItemCopyMatching с атрибутами kSecUseDataProtectionKeychain: true и kSecAttrAccessibleWhenUnlockedThisDeviceOnly, при пересохранении выполняется SecItemUpdate во избежание errSecDuplicateItem)<sup>104</sup>; Linux — libsecret-1.so.0 (org.freedesktop.Secret.Service).

2.  **Слот мастер-пароля пользователя:** Деривация ключа обёртки через Argon2id (64 MiB, 3 итерации, 4 потока) — основной режим для безголовых/минимальных окружений Linux без keyring-демона и для баз с политикой обязательного ввода пароля при старте.

3.  **Слот аварийного восстановления (Recovery Key):** Печатный 32-символьный резервный ключ, генерируемый при создании сейфа для спасения базы при выходе из строя ОС/профиля DPAPI.

Передача DEK выполняется один раз при старте фонового изолята Drift с немедленным занулением буфера в UI-изоляте<sup>53</sup>. Поскольку PRAGMA hexkey всегда возвращает ok даже при неверном ключе до первого обращения к странице, а на пустом файле нулевой длины не записывает заголовок до первой мутации<sup>102</sup>, строго исполняется следующий пролог:

> SQL
>
> PRAGMA cipher = 'chacha20';\
> PRAGMA hexkey = '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef';\
> -- Барьер №1: убедиться, что реально слинкован sqlite3mc, а не стандартный sqlite3!\
> SELECT cipher FROM pragma_cipher; -- обязано вернуть 'chacha20', иначе немедленный фатальный отказ\
> -- Барьер №2: для новой пустой БД форсировать запись криптозаголовка, для существующей — проверить MAC страницы 1\
> SELECT count(\*) FROM sqlite_master;\
> PRAGMA memory_security = ON;\
> PRAGMA journal_mode = WAL;\
> PRAGMA synchronous = NORMAL;\
> PRAGMA foreign_keys = ON;\
> PRAGMA busy_timeout = 5000;

### 5.2. Блокировщик сетевых ФС, облачных синхронизаторов и эксклюзивный лок (VaultFsGuard)

Открытие SQLite в режиме WAL поверх сетевых файловых систем (SMB/CIFS, NFS, WebDAV) или внутри каталогов синхронизации облачных дисков (OneDrive, Яндекс.Диск, Dropbox, iCloud) разрушает когерентность индексного файла .db-shm и журнала .db-wal, вызывая необратимую порчу учётной базы<sup>106</sup>. Чтобы исключить расхождения бинарной разметки системных структур ОС между архитектурами (в частности, известную на darwin-x64 коллизию между 32-битным и 64-битным ABI struct statfs / statfs\$INODE64 против statfs64<sup>107</sup>), модуль VaultFsGuard (\[NEW IN AIFINA\]) реализуется в виде компактной 60-строчной C-библиотеки, компилируемой штатным package:native_toolchain_c (CBuilder.library) в hook/build.dart с системными заголовочными файлами целевой ОС<sup>9</sup>, и вызывается **до sqlite3.open**:

| **Платформа / Уровень защиты** | **Системный API (через C-шим hook/build.dart)** | **Критерии жёсткого отказа (VaultUnsafeStorageException)** |
|----|----|----|
| **Linux (x64, arm64)** | \<sys/vfs.h\> + \<linux/magic.h\>: realpath() → statfs(dir, &buf)<sup>109</sup> | Блокировка, если buf.f_type равен CIFS_MAGIC_NUMBER (0xFF534D42), SMB2_MAGIC_NUMBER (0xFE534D42), NFS_SUPER_MAGIC (0x6969), AFS_SUPER_MAGIC (0x5346414F), CODA_SUPER_MAGIC (0x73757245), а также FUSE_SUPER_MAGIC (0x65735546) для сетевых/облачных FUSE-маунтов (sshfs, rclone, davfs2, WSL/9p по /proc/self/mountinfo), кроме локальных блочных разделов /dev/\*<sup>109</sup>. |
| **Windows (x64, arm64)** | \<windows.h\> + \<cfapi.h\> (CldApi.lib / CldApi.dll): GetDriveTypeW, GetVolumeInformationByHandleW, GetFileInformationByHandleEx, CfGetSyncRootInfoByPath<sup>29</sup> | Блокировка, если: (1) GetDriveTypeW == DRIVE_REMOTE; (2) GetFileInformationByHandleEx подтверждает удалённый протокол файла/тома<sup>113</sup>; (3) **CfGetSyncRootInfoByPath(path, CF_SYNC_ROOT_INFO_BASIC, ...) возвращает S_OK** — штатный Win32 Cloud Files API (Windows 10 1709+ / Server 2016+), мгновенно распознающий любые облачные корни OneDrive, Dropbox, iCloud Drive и Nextcloud<sup>29</sup>. |
| **macOS (arm64, x64 Universal)** | \<sys/param.h\> + \<sys/mount.h\>: realpath() → statfs(dir, &buf) (компилятор C сам выбирает корректный 64-битный statfs ABI)<sup>107</sup> | Блокировка, если сброшен флаг локального тома (buf.f_flags & MNT_LOCAL) == 0 либо строковое имя ФС buf.f_fstypename принадлежит множеству smbfs, nfs, webdav, afpfs, cifs, macfuse, osxfuse<sup>12</sup>. |
| **Маркеры User-Space синхронизаторов** | Обход всех родительских директорий вверх до корня профиля пользователя | Блокировка путей внутри ~/Library/CloudStorage/\* и ~/Library/Mobile Documents/ (macOS FileProvider / iCloud), переменных %OneDrive%, а также любых каталогов, содержащих служебные маркеры .yandexdisk (Яндекс.Диск), .dropbox, .stfolder (Syncthing) или .\_sync\_\*.db. |
| **Межпроцессный эксклюзивный лок** | Отдельный файл-спутник \<vault\>.aifina.lock (отдельно от .db, чтобы не провоцировать EBUSY удержания .db после close() на Windows<sup>115</sup>) | На Linux/macOS: flock(fd, LOCK_EX \| LOCK_NB); на Windows: LockFileEx(hLock, LOCKFILE_EXCLUSIVE_LOCK \| LOCKFILE_FAIL_IMMEDIATELY, 0, 1, 0, &ov) (0x00000002 \| 0x00000001)<sup>116</sup>. При отказе блокировки пользователю выводится имя хоста и PID процесса, удерживающего сейф. |

Если бухгалтер пытается открыть или создать базу в папке облачного синхронизатора, UI предлагает автоматический перенос рабочей БД в локальное хранилище ОС с включением фонового экспорта консистентной зашифрованной резервной копии в указанную облачную папку командой VACUUM INTO '\<cloud_folder\>/backup_YYYYMMDD.aifina.bak' при закрытии приложения<sup>53</sup>.

### 5.3. Подписанный TUF Auto-Update (Ed25519) и атомарный откат миграций (DF-15)

Для исключения фрагментации из трёх сторонних C++/ObjC библиотек (Sparkle, WinSparkle, LinSparkle<sup>117</sup>) подсистема обновлений Standalone и On-Prem строится как единый кроссплатформенный сервис на Dart поверх существующего криптоядра **axioma_regcontent (\[EXISTING SDK\], 4-ролевой TUF Ed25519: root, targets, snapshot, timestamp)**<sup>119</sup>.

В конвейере выпуска релизов действует жёсткий порядок подписи: сначала бинарные артефакты подписываются платформенными сертификатами ОС (Windows Authenticode для MSIX / InnoSetup; macOS codesign --options runtime + нотаризация Apple для .app/.dmg; Linux AppImage / .deb), и **только поверх финального подписанного файла** вычисляются длина, SHA-256 и подпись роли targets TUF Ed25519 (приватные ключи root хранятся офлайн)<sup>119</sup>. Апдейтер отклоняет любые пакеты с версией меньше или равной текущей (защита от downgrade/freeze-атак) и блокирует запуск обновления при наличии активных незавершённых команд (409 Busy)<sup>119</sup>. Для закрытых контуров On-Prem и офлайновых рабочих мест выпускается автономный архив .aup, включающий полную цепочку JSON-метаданных TUF, бандл dart build cli (bin/ + lib/) и свежие пакеты .atcp.

> Фрагмент кода
>
> stateDiagram-v2\
> \[\*\] --\> ActiveSlotA: "Штатная работа версии N (Slot A)"\
> ActiveSlotA --\> VerifyTUF: "Загружен релиз N+1 (HTTPS TUF или офлайн-архив .aup)"\
> VerifyTUF --\> StageSlotB: "Верификация 4 ролей TUF Ed25519 + SHA-256 + подписи ОС успешна"\
> StageSlotB --\> SnapshotDB: "Распаковка бандла в изолированный каталог Slot B"\
> SnapshotDB --\> MigrateAndSelfTest: "Бэкап: SQLite VACUUM INTO .bak / PG19 pg_dump zstd"\
> MigrateAndSelfTest --\> PromoteSlotB: "Старт Slot B --migrate-and-selftest (/readyz == 200 до 30 с)"\
> MigrateAndSelfTest --\> RollbackSlotA: "Сбой DDL-миграции, краш процесса или таймаут /readyz"\
> RollbackSlotA --\> ActiveSlotA: "Сохранение симлинка на Slot A + откат БД из .bak"\
> PromoteSlotB --\> \[\*\]: "Атомарное переключение симлинка current на Slot B"

## 6. Единый контур генерации строгих бланков PDF (Typst + ГОСТ QR) и стримингового XLSX

### 6.1. Рендеринг государственных бланков РФ через Typst 0.15.1 и шаблоны .atcp (C-18, DF-11)

Компилятор вёрстки **Typst 0.15.1** (написан на Rust, лицензия Apache-2.0, 0 роялти, 0 AGPL)<sup>57</sup> заменяет отклонённый Syncfusion и тяжёлые браузерные генераторы во всех трёх контурах. По данным документации Typst и замеров в продакшене, одностраничный счёт или накладная компилируется в PDF за **5–38 мс** (в 30–100 раз быстрее запуска Headless Chromium)<sup>57</sup>, а объёмные многостраничные книги на сотни страниц собираются за единицы секунд (в тесте на энергоэффективном ARM Raspberry Pi 5 книга объёмом ~500 страниц компилируется за 4.6 с<sup>120</sup>, что на серверных и десктопных x64/Apple Silicon ядрах даёт кратный запас скорости; точное время рендера 500-страничной табличной КУДиР подлежит контрольному замеру в Phase 00). Движок гарантирует побайтово идентичную геометрию миллиметровых рамок на Linux, Windows и macOS без зависимости от системного DPI<sup>58</sup>.

Начиная с версий 0.14–0.15, Typst поддерживает прямую генерацию архивных стандартов ISO 19005 через флаг --pdf-standard<sup>30</sup>. Для всех первичных учётных документов (Счёт, ТОРГ-12, Акт, КУДиР, БФО, ОСВ) устанавливается стандарт **a-2u (PDF/A-2u — внедрение глифов шрифтов и полная таблица соответствия Unicode для гарантированного извлечения текста)**<sup>30</sup>. Для печатной представления **УПД формата 5.03** (Приказ ФНС России № ЕД-7-26/970@ в редакции ЕД-7-26/1032@, обязательный в ЭДО с 01.01.2026 с учётом обновлённых с 01.04.2026 реквизитов строки **5б** авансового счёта-фактуры и ставки **НДС 22%**<sup>122</sup>) применяется профиль **a-3u (PDF/A-3u)** с вызовом встроенной функции \#pdf.attach("ON_NSCHFDOPPR_5_03.xml", mime-type: "application/xml") (переименованной из pdf.embed в Typst 0.14–0.15<sup>121</sup>), что позволяет сшивать юридически значимый XML и визуальную печатную форму в единый архивный PDF-контейнер<sup>30</sup>.

Исходники шаблонов .typ и метрически выверенные кириллические шрифты поставляются внутри подписанных регуляторных пакетов .atcp (axioma_regcontent). Чтобы исключить потерю 5–100 мс на обнаружение системных шрифтов ОС при каждом вызове<sup>56</sup>, рендерер вызывается либо через тонкую Rust FFI-обёртку libaifina_typst (Native Asset с кэшированным в памяти FontBook), либо запуском CLI строго с ключами **--root \<atcp_unpacked_dir\> --ignore-system-fonts --font-path \<atcp_unpacked_dir\>/fonts --pdf-standard a-2u** (одновременно изолируя файловый доступ компилятора песочницей --root)<sup>30</sup>.

### 6.2. Спецификация платёжных QR-кодов (ГОСТ Р 56042-2014 ST00012 и СБП НСПК)

Векторные матричные коды генерируются в чистом Dart (package:barcode, MIT) в виде SVG-строки и передаются в шаблон Typst 0.15.1 через актуальный байтовый конструктор **\#image(bytes(qrSvgString), format: "svg", width: 32mm)**, так как метод image.decode удалён в релизе 0.15.0<sup>123</sup>; декоративные факсимиле печати и подписи маркируются тегом \#pdf.artifact\[...\] для соблюдения структуры Tagged PDF<sup>121</sup>.

| **Блок и поле стандарта** | **Правило кодирования (ГОСТ Р 56042-2014 и СБП НСПК)** | **Ограничения длины и валидации в AiFina** |
|----|----|----|
| Служебный блок ГОСТ | Строгий префикс \`ST00012 | \*\* (ST— формат ГОСТ,0001— версия,2— набор символов \*\*UTF-8\*\* в 8-битном байтовом режиме QR с коррекцией ошибокM = 15%, |
| Обязательные реквизиты (\<= 300 знаков суммарно)<sup>126</sup> | Name=\<наименование\>\|PersonalAcc=\<р/с\>\|BankName=\<банк\>\|BIC=\<БИК\>\|CorrespAcc=\<к/с\><sup>31</sup> | Name: 1..160 симв.; PersonalAcc: строго 20 цифр; BankName: 1..45 симв.; BIC: строго 9 цифр; CorrespAcc: 20 цифр (или "0" для счетов в подразделениях ЦБ РФ)<sup>126</sup> |
| Дополнительные реквизиты Приложения В (УФЭБС)<sup>127</sup> | PayeeINN, KPP, **Sum (строго целое число в копейках без разделителей)**, Purpose, а для бюджетных платежей — CBC, OKTMO, DrawerStatus, UIN<sup>31</sup> | Sum берётся напрямую из Money.amountMinor (int64, например Sum=15000000 для 150 000,00 руб.); Purpose до 210 знаков с обязательным указанием НДС (например, В т.ч. НДС 22%)<sup>12</sup> |
| Функциональная ссылка СБП (B2B / C2B) | Кодирует URL НСПК https://qr.nspk.ru/\<QR_ID\>?type=02&bank=\<MEMBER_ID\>&sum=\<KOPEKS\>&cur=RUB&crc=\<CRC16\> (type=01 для статики, 02 для динамики; sub.nspk.ru для type=03)<sup>33</sup> | Выводится вторым QR-блоком с логотипом СБП при наличии активной регистрации счёта в шлюзе СБП |

### 6.3. Стриминговый генератор OOXML .xlsx (AxXlsxStreamWriter) для выгрузок 200k+ строк

Построение книги .xlsx в памяти через объектное дерево XML упирается в потолок памяти уже на 50 000 строк<sup>130</sup>. Для достижения целевого SLO выгрузки 100 000 строк ОСВ быстрее 3 с при потреблении менее 32 МБ RAM в axioma_utils (\[UPSTREAM PR\]) создаётся однопроходный потоковый генератор AxXlsxStreamWriter, пишущий чанки XML напрямую через ZLibEncoder(raw: true) в выходной Stream\<List\<int\>\>.

Ключевая тонкость потоковой генерации .xlsx заключается в строгом валидаторе ZIP64 внутри настольного Microsoft Excel: стандартные потоковые ZIP-библиотеки при неизвестном заранее размере файла выставляют в локальном заголовке версию 2.0, а затем пишут 64-битный дескриптор, из-за чего Excel при открытии выбрасывает аварийное окно восстановления повреждённой книги<sup>32</sup>. Для гарантированного открытия файла без предупреждений в Excel, LibreOffice и Vaulter Univer Sheets бинарный фрейминг AxXlsxStreamWriter реализует точную спецификацию потокового ZIP64<sup>12</sup>:

| **Структура ZIP-архива .xlsx** | **Сигнатура и размер** | **Точные значения полей для совместимости с Microsoft Excel** |
|----|----|----|
| **Local File Header (LFH)** (перед сжатыми данными части) | 0x04034b50 (30 байт + имя файла)<sup>12</sup> | Version Needed to Extract = 45 (4.5 / 0x002D); General Purpose Bit Flag = 8 (0x0008 — бит 3 потокового дескриптора); Compression Method = 8 (DEFLATE); поля crc32 = 0, compressedSize = 0, uncompressedSize = 0<sup>32</sup> |
| **Data Descriptor (EXT)** (сразу после потока DEFLATE) | **0x08074b50** (строго 24 байта)<sup>12</sup> | 4-байтовая сигнатура PK\x07\x08 обязательна<sup>32</sup>; далее 4-байтовый uint32 crc32, **8-байтовый uint64 compressedSize** и **8-байтовый uint64 uncompressedSize**<sup>12</sup> |
| **Central Directory Entry (CEN)** (в конце потока архива) | 0x02014b50 (46 байт + имя + extra)<sup>12</sup> | Version Made By = 45, Version Needed = 45, Bit Flag = 8, Method = 8; если uncompressedSize \> 0xFFFFFFFF, в базовое 4-байтовое поле записывается 0xFFFFFFFF и добавляется 12-байтовое расширение ZIP64 (0x0001 + длина 8 + uint64 uncompressedSize)<sup>32</sup> |

Все строковые ячейки записываются без таблицы sharedStrings.xml в режиме t="inlineStr" (с обязательным указанием координат строки и ячейки r="B15", отсутствие которых нарушает схему Open XML<sup>132</sup>), что даёт константный расход памяти O(1) и структурно защищает бухгалтера от CSV/Formula Injection (=CMD\|... из банковских выписок никогда не интерпретируется как формула)<sup>130</sup>. Суммы в копейках (int64) форматируются целочисленным делением без участия double в ячейки с числовым форматом \#,##0.00;-#,##0.00;"-", а итоговые ячейки содержат пару из формулы SUBTOTAL(9, ...) / SUM(...) и предрассчитанного тега значения \<v\>...\</v\> для корректного чтения книги парсерами без пересчёта формул<sup>133</sup>. (Примечание: если внешней аналитической системе требуется именно таблица sharedStrings.xml<sup>134</sup>, опциональный флаг XlsxStringMode.boundedSharedStrings включает LRU-словарь с потолком 50 000 уникальных строк).

## 7. Изоляция конфигураций/плагинов, Kill-Switch и перечень обязательных Upstream PR в Phase 00

### 7.1. Двухуровневая модель расширений, 4-точечный Kill-Switch и закрытие ADR-025 / 030 / 034 / 036 (C-22, DF-20)

Разграничение между доверенными учётными модулями Axioma и сторонними расширениями строится на полном запрете динамической подгрузки чужого кода в адресное пространство процесса aifina-server / aifina-client (Dart Isolate не является границей безопасности, так как разделяет память процесса, переменные окружения и открытые дескрипторы FFI/сокетов).

First-party конфигурации (налоговые режимы axioma_tax, отраслевые проводки) компилируются AOT непосредственно в исполняемый бинарник, а их изменяемые параметры, КБК, ставки и печатные макеты Typst поставляются как декларативные данные в пакетах .atcp. Для мгновенного аварийного отключения скомпрометированной или сбойной first-party функциональности без перезапуска серверов реализуется **4-рубежный Kill-Switch** поверх таблицы состояний в DeploymentPersistence и атомарного кэша в памяти процесса KillSwitchSnapshot (время реакции локально до 5 мс, распространение по кластеру Cloud SaaS через контрольный канал FlexCRM до 1 с):

| **Рубеж перехвата** | **Проверяемый атрибут** | **Детерминированное поведение при активном Kill-Switch** |
|----|----|----|
| 1\. HTTP / Wire шлюз (Relic) | Префикс маршрута и module_id обработчика | Немедленный ответ 503 Service Unavailable с кодом MODULE_DISABLED_BY_KILL_SWITCH и заголовком Retry-After |
| 2\. Stateless MCP шлюз (/mcp) | Заголовок Mcp-Name до разбора JSON-аргументов<sup>17</sup> | Отказ JSON-RPC с ошибкой политики; исключение отключённых тулов из выдачи tools/list |
| 3\. Диспетчер CommandBus + PDP | CapabilityGate команды в axioma_authz (2 мкс) | Блокировка даже внутренних каскадных вызовов отключённого модуля из смежных доменных обработчиков |
| 4\. Воркеры WorkPersistence | Поле module_id фонового задания | Перевод задания в статус PARKED_BY_KILL_SWITCH **без расходования счётчика ретраев и без сброса в DLQ** до снятия блокировки |

Будущие сторонние серверные расширения (axioma_plugins) допускаются исключительно в двух out-of-process песочницах. Первая — кроссплатформенная **WASM-песочница (WASI 0.2)** для чистых функций трансформации форматов и кастомных проверок (лимит линейной памяти 32 MiB, счётчик инструкций fuel с тайм-аутом 100 мс, нулевой доступ к ФС и сокетам). Вторая — изолированный процесс на Linux (Cloud и On-Prem) для тяжёлых парсеров и коннекторов, запускаемый по протоколу JSON-RPC over stdio внутри ядерной песочницы **bubblewrap (bwrap)** по единому стандарту с AgentHub<sup>34</sup>:

> Bash
>
> bwrap \\\
> --die-with-parent \\\
> --new-session \\\
> --unshare-all \\\
> --unshare-net \\\
> --cap-drop ALL \\\
> --ro-bind /usr /usr \\\
> --ro-bind /lib /lib \\\
> --ro-bind /opt/aifina/plugins/ext_plugin /plugin \\\
> --tmpfs /tmp \\\
> --tmpfs /run \\\
> --proc /proc \\\
> --dev /dev \\\
> --chdir /plugin \\\
> -- /plugin/bin/entry

Критическим условием безопасности bwrap является обязательное перекрытие каталога **--tmpfs /run**: флаг --unshare-net изолирует только IP-стек, но не запрещает обращение к Unix-сокетам на файловой системе хоста (docker.sock, локальный сокет PostgreSQL, dbus), которые без маскирования /run остаются открытым вектором побега из песочницы<sup>34</sup>. Флаг --die-with-parent гарантирует автоматическое уничтожение субпроцесса ядром Linux при гибели родителя<sup>55</sup>, лимиты памяти и процессов ограничиваются cgroup v2 и seccomp-bpf<sup>35</sup>, а любые внешние HTTP-запросы плагина проксируются через хостовый EgressPort (Proxyma) согласно белому списку доменов в подписанном манифесте<sup>34</sup>. При развёртывании внутри непривилегированных Kubernetes-контейнеров, где создание пользовательских пространств имён CLONE_NEWUSER ограничено профилем безопасности узла<sup>35</sup>, запуск bwrap-плагинов делегируется выделенному изолированному сайдкару AgentHub. Наконец, для закрытия ADR-036 в закрытых air-gap контурах вместо облачного Keyless Sigstore (требующего онлайнового доступа к Fulcio/Rekor) каноническим механизмом проверки подлинности всех пакетов (.atcp, .axp, .aup) утверждается локально верифицируемая ключевая иерархия **TUF Ed25519 из axioma_regcontent** с офлайновым корнем доверия root.json и списком отзыва в targets.json.

### 7.2. Перечень обязательных Upstream PR в Phase 00 (спецификация для Сессии 2)

| **ID PR** | **Целевой пакет и маркер** | **Точный состав изменений (0 переписывания доменного кода)** | **Критерий приёмки (CI Test Gate в Phase 00)** | **Объём** |
|----|----|----|----|----|
| UP-01 | erp-sdk/packages/axioma_utils \[UPSTREAM PR\] | Сохранение CanonicalJsonUtf8V1 для исторических DecisionTrace; добавление Rfc8785Jcs (UTF-16 String.compareTo, запрет одиночных суррогатов, числа ECMA-262 с порогом ±9007199254740991); добавление потокового генератора AxXlsxStreamWriter (ZIP64 LFH v4.5 + flag 8, 24-байтовый дескриптор 0x08074b50, inlineStr)<sup>11</sup>. | Схождение байт-в-байт векторов JCS-V1..V3<sup>12</sup>; безошибочное открытие потокового .xlsx на 200k строк в MS Excel и LibreOffice<sup>32</sup>. | ~620 LOC |
| UP-02 | packages/wire (PHP 8.6) \[UPSTREAM PR\] | Кросс-языковой тест совместимости с axioma_utils на векторах JCS-V1..V3: верификация сортировки ключей в UTF-16BE, stdClass для {} и нормализации -0.0 -\> 0<sup>12</sup>. | Прохождение взаимной проверки подписей Ed25519 и HMAC-SHA256 между Dart 3.13 и PHP 8.6 в CI. | ~140 LOC |
| UP-03 | erp-sdk/packages/axioma_data \[UPSTREAM PR\] | Обновление postgres до ^3.5.19+<sup>16</sup>; транзакционный враппер runTenantTx (set_config(..., true)) и enableMigrations: false на пуле<sup>4</sup>; внешние колонки (external_org_uuid, flex_deal_uuid, billium_legal_doc_id BIGINT, source_fact_ref с COLLATE "C"); статус PARKED_BY_KILL_SWITCH и таблица work_dead_letter; верификационный пролог sqlite3mc (pragma_cipher + sqlite_master)<sup>26</sup>. | Интеграционный прогон поверх pgvector/pgvector:pg19 (/var/lib/postgresql) + PgBouncer 1.21+ (transaction mode, max_prepared_statements = 200) с проверкой непроницаемости FORCE RLS под конкурентной нагрузкой<sup>14</sup>. | ~540 LOC |
| UP-04 | erp-sdk/packages/axioma_mcp \[UPSTREAM PR\] | Переход на **Stateless Streamable HTTP MCP 2026-07-28**: удаление сессий и initialize, реализация server/discover, проверка заголовков MCP-Protocol-Version, Mcp-Method, Mcp-Name, поддержка resultType (complete / input_required MRTR), JCS SHA-256 пиннинг tools/list и связка с отменой потока<sup>17</sup>. | Контрактный тест с knowkit/mcp-bridge и тест немедленной остановки инструмента при закрытии HTTP-ответа клиентом. | ~480 LOC |
| UP-05 | erp-sdk/packages/axioma_ui + tools/axioma_lints \[UPSTREAM PR\] | Очищенный вендоринг trina_grid 2.4.0 (удаление pdf и shadcn_ui), фасад AxDataGrid, курсорный источник AxWindowedGridSource с фиксированными итогами ОСВ AxStickyTotalsSpec и правило линтера forbid_direct_trina_grid_import<sup>23</sup>. | Стабильный скроллинг виртуального окна на 100 000 строк без роста кучи и 0 предупреждений axioma_lints. | ~750 LOC |
| UP-06 | erp-sdk/packages/axioma_core + axioma_plugins \[UPSTREAM PR\] | Встраивание KillSwitchSnapshot в CommandBus и утверждение контракта out-of-process песочницы плагинов (WASI 0.2 и bwrap --unshare-net --die-with-parent --tmpfs /run поверх stdio) с верификацией пакетов .axp через TUF Ed25519 axioma_regcontent<sup>34</sup>. | Срабатывание Kill-Switch на всех 4 рубежах быстрее 5 мс и блокировка доступа тестового плагина к сети и /run Unix-сокетам. | ~410 LOC |

#### Источники

1.  Relic web server - Dart package - pub.dev, [<u>https://pub.dev/packages/relic</u>](https://pub.dev/packages/relic)

2.  relic_io 2.0.0 changelog \| Dart package - pub.dev, [<u>https://pub.dev/packages/relic_io/versions/2.0.0/changelog</u>](https://pub.dev/packages/relic_io/versions/2.0.0/changelog)

3.  relic_native changelog \| Dart package - pub.dev, [<u>https://pub.dev/packages/relic_native/changelog</u>](https://pub.dev/packages/relic_native/changelog)

4.  PostgreSQL support - Drift! - Simon Binder, [<u>https://drift.simonbinder.eu/platforms/postgres/</u>](https://drift.simonbinder.eu/platforms/postgres/)

5.  serverpod \| Dart package - Pub.dev, [<u>https://pub.dev/packages/serverpod</u>](https://pub.dev/packages/serverpod)

6.  Add OpenTelemetry metrics export for Serverpod · Issue \#5003, [<u>https://github.com/serverpod/serverpod/issues/5003</u>](https://github.com/serverpod/serverpod/issues/5003)

7.  serverpod package - All Versions - Pub.dev, [<u>https://pub.dev/packages/serverpod/versions</u>](https://pub.dev/packages/serverpod/versions)

8.  sqlite3 \| Dart package - Pub.dev, [<u>https://pub.dev/packages/sqlite3</u>](https://pub.dev/packages/sqlite3)

9.  Native Assets and FFI Integration \| dart-lang/sdk - DeepWiki, [<u>https://deepwiki.com/dart-lang/sdk/2.1-native-assets-and-ffi-integration</u>](https://deepwiki.com/dart-lang/sdk/2.1-native-assets-and-ffi-integration)

10. Deployment \| Dox, the Dart backend framework, [<u>https://dartondox.dev/latest/digging-deeper/deployment/</u>](https://dartondox.dev/latest/digging-deeper/deployment/)

11. RFC 8785: JSON Canonicalization Scheme (JCS), [<u>https://www.rfc-editor.org/info/rfc8785/</u>](https://www.rfc-editor.org/info/rfc8785/)

12. [<u>unknown_url</u>](http://docs.google.com/unknown_url)

13. PostgreSQL 19.0 Release Notes, [<u>https://www.postgresql.org/docs/release/19.0/</u>](https://www.postgresql.org/docs/release/19.0/)

14. PgBouncer transaction-pool mode for PostgreSQL - Stack Harbor, [<u>https://stackharbor.com/en/knowledge-base/pgbouncer-transaction-pool-advanced/</u>](https://stackharbor.com/en/knowledge-base/pgbouncer-transaction-pool-advanced/)

15. postgres - Official Image - Docker Hub, [<u>https://hub.docker.com/\_/postgres</u>](https://hub.docker.com/_/postgres)

16. postgres changelog \| Dart package - pub.dev, [<u>https://pub.dev/packages/postgres/changelog</u>](https://pub.dev/packages/postgres/changelog)

17. The 2026-07-28 Specification \| Model Context Protocol Blog, [<u>https://blog.modelcontextprotocol.io/posts/2026-07-28/</u>](https://blog.modelcontextprotocol.io/posts/2026-07-28/)

18. What the MCP 2026-07-28 Spec Changes for Gateways, [<u>https://meandr.com/resources/mcp-spec-2026-07-28/</u>](https://meandr.com/resources/mcp-spec-2026-07-28/)

19. [<u>https://agentengineering.org/articles/mcp-in-practice/</u>](https://agentengineering.org/articles/mcp-in-practice/)

20. Add Flutter to any web application, [<u>https://docs.flutter.dev/platform-integration/web/embedding-flutter-web</u>](https://docs.flutter.dev/platform-integration/web/embedding-flutter-web)

21. [<u>https://zenn.dev/amam96/articles/flutter-web-wasm-silent-fallback?locale=en</u>](https://zenn.dev/amam96/articles/flutter-web-wasm-silent-fallback?locale=en)

22. Flutter Web Renderer Selection After the --web-renderer Flag, [<u>https://blog.redlinesoft.net/posts/flutter-web-renderer-selection/</u>](https://blog.redlinesoft.net/posts/flutter-web-renderer-selection/)

23. trina_grid package - All Versions - pub.dev, [<u>https://pub.dev/packages/trina_grid/versions</u>](https://pub.dev/packages/trina_grid/versions)

24. trina_grid library - Dart API - pub.dev, [<u>https://pub.dev/documentation/trina_grid/latest/trina_grid</u>](https://pub.dev/documentation/trina_grid/latest/trina_grid)

25. Build hook options topic - Dart API - Pub.dev, [<u>https://pub.dev/documentation/sqlite3/latest/topics/hook-topic.html</u>](https://pub.dev/documentation/sqlite3/latest/topics/hook-topic.html)

26. Issues opening a database using SQLCipher - sqlite3.dart - GitHub, [<u>https://github.com/simolus3/sqlite3.dart/issues/302</u>](https://github.com/simolus3/sqlite3.dart/issues/302)

27. MIT License - utelle/SQLite3MultipleCiphers - GitHub, [<u>https://github.com/utelle/SQLite3MultipleCiphers/blob/main/LICENSE</u>](https://github.com/utelle/SQLite3MultipleCiphers/blob/main/LICENSE)

28. utelle/SQLite3MultipleCiphers: SQLite3 encryption extension with, [<u>https://github.com/utelle/SQLite3MultipleCiphers</u>](https://github.com/utelle/SQLite3MultipleCiphers)

29. CfGetSyncRootInfoByPath function (cfapi.h) - Win32 - Microsoft Learn, [<u>https://learn.microsoft.com/en-us/windows/win32/api/cfapi/nf-cfapi-cfgetsyncrootinfobypath</u>](https://learn.microsoft.com/en-us/windows/win32/api/cfapi/nf-cfapi-cfgetsyncrootinfobypath)

30. PDF - Typst Documentation, [<u>https://typst.app/docs/reference/pdf/</u>](https://typst.app/docs/reference/pdf/)

31. QR-код в платёжном документе - Татэнергосбыт, [<u>https://tatenergosbyt.ru/communal/calculations/receipts/how-to-read-QR/</u>](https://tatenergosbyt.ru/communal/calculations/receipts/how-to-read-QR/)

32. Excel and ZIP64 - rzymek's rumblings, [<u>https://rzymek.github.io/post/excel-zip64/</u>](https://rzymek.github.io/post/excel-zip64/)

33. СБП API для Агентов ТСП, [<u>https://sbp.nspk.ru/api/</u>](https://sbp.nspk.ru/api/)

34. bwrap package - github.com/GizClaw/flowcraft/core/sandbox-bwrap, [<u>https://pkg.go.dev/github.com/GizClaw/flowcraft/core/sandbox-bwrap</u>](https://pkg.go.dev/github.com/GizClaw/flowcraft/core/sandbox-bwrap)

35. Agent Sandboxes, how to create millions of them - Mrinal Wadhwa, [<u>https://mrinal.com/articles/agent-sandboxes/</u>](https://mrinal.com/articles/agent-sandboxes/)

36. Blog - Serverpod, [<u>https://website.serverpod.space/blog</u>](https://website.serverpod.space/blog)

37. relic package - All Versions - pub.dev, [<u>https://pub.dev/packages/relic/versions</u>](https://pub.dev/packages/relic/versions)

38. Relic 2 - A massive performance boost for server-side Dart - Serverpod, [<u>https://serverpod.dev/blog/relic-2</u>](https://serverpod.dev/blog/relic-2)

39. Relic 2 - A Dart web server that's not just 6x faster than Dart ... - Reddit, [<u>https://www.reddit.com/r/dartlang/comments/1xxl35r/relic_2_a_dart_web_server_thats_not_just_6x/</u>](https://www.reddit.com/r/dartlang/comments/1xxl35r/relic_2_a_dart_web_server_thats_not_just_6x/)

40. Introducing Relic: A highly polished web server for Dart : r/FlutterDev, [<u>https://www.reddit.com/r/FlutterDev/comments/1lp23vd/introducing_relic_a_highly_polished_web_server/</u>](https://www.reddit.com/r/FlutterDev/comments/1lp23vd/introducing_relic_a_highly_polished_web_server/)

41. serverpod_auth_bridge_server 3.4.13 changelog \| Dart package, [<u>https://pub.dev/packages/serverpod_auth_bridge_server/versions/3.4.13/changelog</u>](https://pub.dev/packages/serverpod_auth_bridge_server/versions/3.4.13/changelog)

42. relic_io 0.15.1 changelog \| Dart package - Pub.dev, [<u>https://pub.dev/packages/relic_io/versions/0.15.1/changelog</u>](https://pub.dev/packages/relic_io/versions/0.15.1/changelog)

43. Relic 1.0 - A modern web server for Dart - Serverpod, [<u>https://serverpod.dev/blog/relic-1-0</u>](https://serverpod.dev/blog/relic-1-0)

44. dart_frog package - All Versions - pub.dev, [<u>https://pub.dev/packages/dart_frog/versions</u>](https://pub.dev/packages/dart_frog/versions)

45. serverpod library - Dart API - Pub.dev, [<u>https://pub.dev/documentation/serverpod/latest/serverpod</u>](https://pub.dev/documentation/serverpod/latest/serverpod)

46. Containerize Your Dart Backend with Docker - Medium, [<u>https://medium.com/@developerjamiu/containerize-your-dart-backend-with-docker-391ecb65465a</u>](https://medium.com/@developerjamiu/containerize-your-dart-backend-with-docker-391ecb65465a)

47. Relic 2 - A Dart web server that's not just 6x faster than Dart ... - Reddit, [<u>https://www.reddit.com/r/FlutterDev/comments/1xxl2sv/relic_2_a_dart_web_server_thats_not_just_6x/</u>](https://www.reddit.com/r/FlutterDev/comments/1xxl2sv/relic_2_a_dart_web_server_thats_not_just_6x/)

48. dartastic_opentelemetry \| Dart package - Pub.dev, [<u>https://pub.dev/packages/dartastic_opentelemetry</u>](https://pub.dev/packages/dartastic_opentelemetry)

49. otlp_dart package - All Versions - Pub.dev, [<u>https://pub.dev/packages/otlp_dart/versions</u>](https://pub.dev/packages/otlp_dart/versions)

50. release_updater \| Dart package - Pub.dev, [<u>https://pub.dev/packages/release_updater</u>](https://pub.dev/packages/release_updater)

51. PostgreSQL 19 and pgvector: Do You Still Need a Vector DB?, [<u>https://www.apex36tech.com/blog/postgresql-19-pgvector-rag</u>](https://www.apex36tech.com/blog/postgresql-19-pgvector-rag)

52. pgvector/pgvector: Open-source vector similarity search for Postgres, [<u>https://github.com/pgvector/pgvector</u>](https://github.com/pgvector/pgvector)

53. sqlite3_driver_forge \| Dart package - Pub.dev, [<u>https://pub.dev/packages/sqlite3_driver_forge</u>](https://pub.dev/packages/sqlite3_driver_forge)

54. SQLite3 Multiple Ciphers - Ulrich Telle Software Engineering, [<u>https://www.telle-online.de/en/oss/components/sqlite3mc/</u>](https://www.telle-online.de/en/oss/components/sqlite3mc/)

55. Sandboxing Desktop Linux: Firejail, Bubblewrap, and Flatpak - Haven, [<u>https://havenmessenger.com/blog/posts/linux-sandboxing-tools/</u>](https://havenmessenger.com/blog/posts/linux-sandboxing-tools/)

56. Automated PDF Generation with Typst, [<u>https://typst.app/blog/2025/automated-generation/</u>](https://typst.app/blog/2025/automated-generation/)

57. Open Source - Typst, [<u>https://typst.app/open-source/</u>](https://typst.app/open-source/)

58. Why We Use Typst for PDF Generation - Uptrack, [<u>https://uptrack.app/blog/typst-for-pdf-generation</u>](https://uptrack.app/blog/typst-for-pdf-generation)

59. RFC 8785 - JSON Canonicalization Scheme (JCS) 日本語訳, [<u>https://tex2e.github.io/rfc-translater/html/rfc8785.html</u>](https://tex2e.github.io/rfc-translater/html/rfc8785.html)

60. JCS Canonicalisation Discipline for Agentic-Payment Receipts - IETF, [<u>https://www.ietf.org/archive/id/draft-hopley-x402-canonicalisation-jcs-v1-02.html</u>](https://www.ietf.org/archive/id/draft-hopley-x402-canonicalisation-jcs-v1-02.html)

61. The Confidence Trap: Why AI Systems Are Deliberately Trained to, [<u>https://discuss.huggingface.co/t/the-confidence-trap-why-ai-systems-are-deliberately-trained-to-sound-certain-when-theyre-wrong/180706/23</u>](https://discuss.huggingface.co/t/the-confidence-trap-why-ai-systems-are-deliberately-trained-to-sound-certain-when-theyre-wrong/180706/23)

62. json_canonicalizer changelog \| Dart package - Pub.dev, [<u>https://pub.dev/packages/json_canonicalizer/changelog</u>](https://pub.dev/packages/json_canonicalizer/changelog)

63. dart:core, [<u>https://dart.dev/libraries/dart-core</u>](https://dart.dev/libraries/dart-core)

64. String class - dart:core library - Flutter API, [<u>https://api.flutter.dev/flutter/dart-core/String-class.html</u>](https://api.flutter.dev/flutter/dart-core/String-class.html)

65. Dart compareTo() sometimes returns different result than javascript, [<u>https://stackoverflow.com/questions/72419758/dart-compareto-sometimes-returns-different-result-than-javascript-localecompar</u>](https://stackoverflow.com/questions/72419758/dart-compareto-sometimes-returns-different-result-than-javascript-localecompar)

66. json_canonicalizer \| Dart package - Pub.dev, [<u>https://pub.dev/packages/json_canonicalizer</u>](https://pub.dev/packages/json_canonicalizer)

67. APIR agent record specification: papers, mandate, log book, [<u>https://apir.ai/agent-record-specification</u>](https://apir.ai/agent-record-specification)

68. How to cryptographically hash a JSON object? - Stack Overflow, [<u>https://stackoverflow.com/questions/4670494/how-to-cryptographically-hash-a-json-object</u>](https://stackoverflow.com/questions/4670494/how-to-cryptographically-hash-a-json-object)

69. identify(): sign on your server - Actessia, [<u>https://actessia.ai/docs/identify</u>](https://actessia.ai/docs/identify)

70. PostgreSQL 18/19 New Features in Depth: From I/O Prefetch to, [<u>https://www.ivorysql.org/blog/pg-18-19-new-features</u>](https://www.ivorysql.org/blog/pg-18-19-new-features)

71. What's New in PostgreSQL 19: 10 Features With Visual Results, [<u>https://visualeaf.com/blog/postgresql-19-new-features/</u>](https://visualeaf.com/blog/postgresql-19-new-features/)

72. PostgreSQL 18 vs 17 vs 19: What Changed, When to Upgrade, [<u>https://www.dharmops.com/blog/postgresql-18-performance-improvements</u>](https://www.dharmops.com/blog/postgresql-18-performance-improvements)

73. Fixing the PostgreSQL 18 PGDATA Error in Docker Compose, [<u>https://aronschueler.de/blog/2025/10/30/fixing-postgres-18-docker-compose-startup/</u>](https://aronschueler.de/blog/2025/10/30/fixing-postgres-18-docker-compose-startup/)

74. How to Upgrade Postgres to 19 in Docker (and the 4 Errors I Hit on, [<u>https://hostim.dev/blog/upgrade-postgres-19-docker/</u>](https://hostim.dev/blog/upgrade-postgres-19-docker/)

75. Postgres 18: VOLUME/PGDATA path change breaks existing, [<u>https://github.com/docker-library/postgres/issues/1370</u>](https://github.com/docker-library/postgres/issues/1370)

76. Postgres 18 Docker Volume Error: Fix It and Keep Data, [<u>https://fabwaseem.com/blog/postgres-18-docker-volume</u>](https://fabwaseem.com/blog/postgres-18-docker-volume)

77. How to Set Up PostgreSQL with PgBouncer Connection Pooling, [<u>https://oneuptime.com/blog/post/2026-01-21-postgresql-pgbouncer-connection-pooling/view</u>](https://oneuptime.com/blog/post/2026-01-21-postgresql-pgbouncer-connection-pooling/view)

78. PostgreSQL 19 New Features: What's New and Why It Matters - Neon, [<u>https://neon.com/postgresql/postgresql-19-new-features</u>](https://neon.com/postgresql/postgresql-19-new-features)

79. postgres 3.6.0 example \| Dart package - Pub.dev, [<u>https://pub.dev/packages/postgres/versions/3.6.0/example</u>](https://pub.dev/packages/postgres/versions/3.6.0/example)

80. Releases · simolus3/drift - GitHub, [<u>https://github.com/simolus3/drift/releases</u>](https://github.com/simolus3/drift/releases)

81. postgres \| Dart package - Pub.dev, [<u>https://pub.dev/packages/postgres</u>](https://pub.dev/packages/postgres)

82. 1.1.2 Simple vs Extended - DEV Community, [<u>https://dev.to/joonghyukshin/112-simple-vs-extended-4l5l</u>](https://dev.to/joonghyukshin/112-simple-vs-extended-4l5l)

83. PostgreSQL Extended Query Protocol Support - ProxySQL, [<u>https://proxysql.com/documentation/postgresql-extended-query-protocol/</u>](https://proxysql.com/documentation/postgresql-extended-query-protocol/)

84. ConnectionSettings class - postgres library - Dart API - Pub.dev, [<u>https://pub.dev/documentation/postgres/latest/postgres/ConnectionSettings-class.html</u>](https://pub.dev/documentation/postgres/latest/postgres/ConnectionSettings-class.html)

85. pgbouncer transaction mode compatibility \#33416 - dagster - GitHub, [<u>https://github.com/dagster-io/dagster/issues/33416</u>](https://github.com/dagster-io/dagster/issues/33416)

86. Postgres Connection Pool Sizing: How PgBouncer Saved My Launch, [<u>https://www.rabinarayanpatra.com/blogs/postgres-connection-pool-pgbouncer-survival-guide</u>](https://www.rabinarayanpatra.com/blogs/postgres-connection-pool-pgbouncer-survival-guide)

87. postgres_pgmq changelog \| Dart package - pub.dev, [<u>https://pub.dev/packages/postgres_pgmq/changelog</u>](https://pub.dev/packages/postgres_pgmq/changelog)

88. MCP 2026-07-28 Specification: transport going stateless, [<u>https://news.ycombinator.com/item?id=49088058</u>](https://news.ycombinator.com/item?id=49088058)

89. Overview - What is the Model Context Protocol (MCP)?, [<u>https://modelcontextprotocol.io/specification/2026-07-28/basic/transports</u>](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports)

90. Overview - What is the Model Context Protocol (MCP)?, [<u>https://modelcontextprotocol.io/specification/2026-07-28/basic</u>](https://modelcontextprotocol.io/specification/2026-07-28/basic)

91. MCP goes stateless: What the 2026-07-28 specification changes, [<u>https://mc-creative.de/en/blog/mcp-goes-stateless</u>](https://mc-creative.de/en/blog/mcp-goes-stateless)

92. dartastic_opentelemetry 0.11.0 changelog \| Dart package - Pub.dev, [<u>https://pub.dev/packages/dartastic_opentelemetry/versions/0.11.0/changelog</u>](https://pub.dev/packages/dartastic_opentelemetry/versions/0.11.0/changelog)

93. API Reference — Cycles, [<u>https://runcycles.io/api/</u>](https://runcycles.io/api/)

94. Support for WebAssembly (Wasm) - Flutter documentation, [<u>https://docs.flutter.dev/platform-integration/web/wasm</u>](https://docs.flutter.dev/platform-integration/web/wasm)

95. \[web/wasm\] Update Flutter Wasm browser compatibility matrix, [<u>https://github.com/flutter/website/issues/13961</u>](https://github.com/flutter/website/issues/13961)

96. Flutter web app initialization, [<u>https://docs.flutter.dev/platform-integration/web/initialization</u>](https://docs.flutter.dev/platform-integration/web/initialization)

97. Build and release a web app - Flutter documentation, [<u>https://docs.flutter.dev/deployment/web</u>](https://docs.flutter.dev/deployment/web)

98. \[web\]\[wasm\] FlutterLoader cannot start when using renderer, [<u>https://github.com/flutter/flutter/issues/179692</u>](https://github.com/flutter/flutter/issues/179692)

99. trina_grid/tool/README.md at main - GitHub, [<u>https://github.com/doonfrs/trina_grid/blob/main/tool/README.md</u>](https://github.com/doonfrs/trina_grid/blob/main/tool/README.md)

100. trina_grid: 一个积极维护的pluto_grid 分叉，具有重大改进: r/FlutterDev, [<u>https://www.reddit.com/r/FlutterDev/comments/1jfekb0/trina_grid_an_actively_maintained_fork_of_pluto/?tl=zh-hans</u>](https://www.reddit.com/r/FlutterDev/comments/1jfekb0/trina_grid_an_actively_maintained_fork_of_pluto/?tl=zh-hans)

101. trina_grid 1.6.12 changelog \| Flutter package - pub.dev, [<u>https://pub.dev/packages/trina_grid/versions/1.6.12/changelog</u>](https://pub.dev/packages/trina_grid/versions/1.6.12/changelog)

102. SQL Pragmas \| SQLite3 Multiple Ciphers - Ulrich Telle, [<u>https://utelle.github.io/SQLite3MultipleCiphers/docs/configuration/config_sql_pragmas/</u>](https://utelle.github.io/SQLite3MultipleCiphers/docs/configuration/config_sql_pragmas/)

103. Frequently asked questions \| SQLite3 Multiple Ciphers - Ulrich Telle, [<u>https://utelle.github.io/SQLite3MultipleCiphers/docs/faq/faq_overview/</u>](https://utelle.github.io/SQLite3MultipleCiphers/docs/faq/faq_overview/)

104. TN3137: On Mac keychain APIs and implementations, [<u>https://developer.apple.com/documentation/technotes/tn3137-on-mac-keychains</u>](https://developer.apple.com/documentation/technotes/tn3137-on-mac-keychains)

105. Keychain Services in Swift: save, read, update and delete a secret, [<u>https://swiftapplications.com/guides/keychain-services-swift/</u>](https://swiftapplications.com/guides/keychain-services-swift/)

106. SQLite DB locking on Windows like a mutex and without polling, [<u>https://stackoverflow.com/questions/25199512/sqlite-db-locking-on-windows-like-a-mutex-and-without-polling</u>](https://stackoverflow.com/questions/25199512/sqlite-db-locking-on-windows-like-a-mutex-and-without-polling)

107. fs.promises.statfs returns misaligned struct on darwin-x64 (bsize=0, [<u>https://github.com/oven-sh/bun/issues/31133</u>](https://github.com/oven-sh/bun/issues/31133)

108. Dart Setup Ffi Assets — agent skill by dart-lang/skills \| RiverX, [<u>https://www.riverx.app/skills/dart-lang/skills/dart-setup-ffi-assets</u>](https://www.riverx.app/skills/dart-lang/skills/dart-setup-ffi-assets)

109. linux/include/uapi/linux/magic.h at master · torvalds/linux - GitHub, [<u>https://github.com/torvalds/linux/blob/master/include/uapi/linux/magic.h</u>](https://github.com/torvalds/linux/blob/master/include/uapi/linux/magic.h)

110. statfs(2) - Linux manual page - man7.org, [<u>https://man7.org/linux/man-pages/man2/statfs.2.html</u>](https://man7.org/linux/man-pages/man2/statfs.2.html)

111. xlat/fsmagic.h - platform/external/strace - Git at Google, [<u>https://android.googlesource.com/platform/external/strace/+/refs/tags/android-9.0.0_r42/xlat/fsmagic.h</u>](https://android.googlesource.com/platform/external/strace/+/refs/tags/android-9.0.0_r42/xlat/fsmagic.h)

112. GetVolumeInformationByHandleW function (fileapi.h) - Win32 apps, [<u>https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-getvolumeinformationbyhandlew</u>](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-getvolumeinformationbyhandlew)

113. GetFileInformationByHandleEx function (winbase.h) - Win32 apps, [<u>https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getfileinformationbyhandleex</u>](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getfileinformationbyhandleex)

114. darwin-xnu/bsd/sys/mount.h at main - GitHub, [<u>https://github.com/apple/darwin-xnu/blob/master/bsd/sys/mount.h</u>](https://github.com/apple/darwin-xnu/blob/master/bsd/sys/mount.h)

115. SQLite database file locked on Windows after close() with WAL mode, [<u>https://github.com/oven-sh/bun/issues/25964</u>](https://github.com/oven-sh/bun/issues/25964)

116. LockFileEx function (fileapi.h) - Win32 apps - Microsoft Learn, [<u>https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-lockfileex</u>](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-lockfileex)

117. GitHub - medcelerate/LinSparkle: Sparkle-style updates for Linux, [<u>https://github.com/medcelerate/LinSparkle</u>](https://github.com/medcelerate/LinSparkle)

118. Getting Started \| WinSparkle, [<u>https://winsparkle.org/guides/getting-started/</u>](https://winsparkle.org/guides/getting-started/)

119. In-app updates: Sparkle 2 on macOS, WinSparkle on Windows \#205, [<u>https://github.com/jbhoorasingh/gt7-datalogger/issues/205</u>](https://github.com/jbhoorasingh/gt7-datalogger/issues/205)

120. Why do people say that Typst is much faster than LaTeX? - Reddit, [<u>https://www.reddit.com/r/typst/comments/1usemtp/why_do_people_say_that_typst_is_much_faster_than/</u>](https://www.reddit.com/r/typst/comments/1usemtp/why_do_people_say_that_typst_is_much_faster_than/)

121. 0.14.0 - Typst Documentation, [<u>https://typst.app/docs/changelog/0.14.0/</u>](https://typst.app/docs/changelog/0.14.0/)

122. Новый формат УПД с 2026 года: изменения и правила работы, [<u>https://kassaofd.ru/blog/novaya-forma-upd</u>](https://kassaofd.ru/blog/novaya-forma-upd)

123. Typst 如何直接将SVG 字符串渲染为图像？ · Article - 支付宝AI付, [<u>https://aipay.alipay.com/article/33416</u>](https://aipay.alipay.com/article/33416)

124. A Deep Dive into Typst 0.15.0 - Zenn, [<u>https://zenn.dev/monaqa/articles/2026-06-18-typst-updates-v0-15?locale=en</u>](https://zenn.dev/monaqa/articles/2026-06-18-typst-updates-v0-15?locale=en)

125. ГОСТР 56042— 2014 СТАНДАРТЫ ФИНАНСОВЫХ ОПЕРАЦИЙ, [<u>https://meganorm.ru/Data/574/57470.pdf</u>](https://meganorm.ru/Data/574/57470.pdf)

126. ГОСТ Р 56042-2014 Стандарты финансовых операций, [<u>https://meganorm.ru/Data2/1/4293771/4293771168.htm</u>](https://meganorm.ru/Data2/1/4293771/4293771168.htm)

127. Скачать ГОСТ Р 56042-2014 Стандарты финансовых операций, [<u>https://files.stroyinf.ru/Data2/1/4293771/4293771168.pdf</u>](https://files.stroyinf.ru/Data2/1/4293771/4293771168.pdf)

128. Делаем QR коды для оплаты - SBQR, [<u>https://sbqr.ru/wp/</u>](https://sbqr.ru/wp/)

129. Generate Real .xlsx Files in ServiceNow Without Ex, [<u>https://www.servicenow.com/community/developer-forum/generate-real-xlsx-files-in-servicenow-without-external/m-p/3522652</u>](https://www.servicenow.com/community/developer-forum/generate-real-xlsx-files-in-servicenow-without-external/m-p/3522652)

130. Use SharpZipLib to parse a .xlsx file hit 'Data descriptor signature, [<u>https://github.com/icsharpcode/SharpZipLib/issues/900</u>](https://github.com/icsharpcode/SharpZipLib/issues/900)

131. Broken rows when reading inlineStr cells with EPPlus C# - Stack, [<u>https://stackoverflow.com/questions/47076735/broken-rows-when-reading-inlinestr-cells-with-epplus-c-sharp</u>](https://stackoverflow.com/questions/47076735/broken-rows-when-reading-inlinestr-cells-with-epplus-c-sharp)

132. feat(data): load a sheet of an Excel (.xlsx) workbook \#1307 - GitHub, [<u>https://github.com/oramasearch/zetta/issues/1307</u>](https://github.com/oramasearch/zetta/issues/1307)

133. Microsoft Excel connector returns blank data in CDI - Informatica, [<u>https://knowledge.informatica.com/s/article/000205245?language=en_US</u>](https://knowledge.informatica.com/s/article/000205245?language=en_US)

134. Easy Sandboxing on Linux with Bubblewrap, [<u>https://bxt.rs/blog/easy-sandboxing-on-linux-with-bubblewrap/</u>](https://bxt.rs/blog/easy-sandboxing-on-linux-with-bubblewrap/)

135. Claude Code 的沙箱系统原创 - CSDN博客, [<u>https://blog.csdn.net/m0_54204465/article/details/160265880</u>](https://blog.csdn.net/m0_54204465/article/details/160265880)
