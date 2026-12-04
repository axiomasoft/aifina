# Кластер решений 01: Платформенный стек, единый Rust-каркас и три контура развёртывания (ADR-001 .. ADR-008)

> **Статус документа:** `Finalized Architecture Decisions (Session 2)`
> **Охват развилок и коллизий:** `DF-01`, `DF-02`, `DF-03`, `DF-11`, `DF-12`, `DF-15`, `DF-16`, `DF-20`, `DF-23`, `C-01`, `C-02`, `C-03`, `C-04`, `C-06`, `C-07`, `C-17`, `C-18`, `C-22`, `C-24`, `OQ-3`.
> **Связанные спецификации:** `plan/01-PLATFORM-ARCHITECTURE-AND-STACK-CONVERGENCE.md`, `plan/DECISIONS.md`, `plan/specs/S01..S05`.

---

## ADR-001: Федеративный Гибрид, модульный хост Relic ^2.0.1 и отказ от Serverpod 3/4

### Status
Accepted (2026-12-03) — закрывает `DF-01`, `DF-02`, `DF-12`, `C-01`, `C-02`, `C-06`, `C-07`.

### Context
На старте Сессии 2 проект столкнулся с четырьмя связанными развилками:
1. **Продуктовый мандат (`C-01`):** ранние документы (`BRD v2`) трактовали AiFina как управленческую надстройку поверх 1С без РСБУ и налоговых деклараций, тогда как экосистема (`FlexCRM ADR-065`, `Billium FinBridge`) и целевое видение владельца требуют полноценной AI-native замены «1С:Предприятие 8» (Управленческий учёт + РСБУ 94н + Налоговый учёт и отчётность ФНС + ЮЗЭДО + конструктор `AiFina Studio` + отраслевые конфигурации).
2. **Конвергенция двух полюсов стека (`DF-02`, `C-02`):** учётное ядро `packages/erp-sdk` (49 191 LOC, 72 таблицы `SchemaTable`, 809 PASS тестов, покрытие критических пакетов 91.07%–95.72%) реализовано на `Dart ^3.13.0` + `Flutter 3.47.3` + `Drift 2.34.4`, тогда как готовая облачная инфраструктура экосистемы Axioma (`Tariffler`, `Billium`, `ControLLM`, `Vaulter`, `KnowKit`, `AgentHub`, `Proxyma`, `FlexCRM`) работает на `PHP 8.6 / Laravel 13.44 / PostgreSQL 19.0 / Rust Edition 2024 / Python 3.12`. Одновременно требуется побайтовый расчётный паритет трёх контуров поставки: `Cloud SaaS`, `Local Server On-Prem` (включая Air-Gap) и `Standalone Desktop` («файловая 1С 2.0»).
3. **Выбор серверного фреймворка (`DF-01`):** в ранних черновиках упоминался `Serverpod 3.4+ / 4.0`, однако в `erp-sdk` уже реализованы собственные `AxiomaDatabase` (`Drift`), `CommandBusImpl`, `IdempotencyMiddleware` (`cmd_receipt`), `axioma_authz` и `DurableJobStorage` (`WorkPersistence`), а правило `D78` запрещает кодогенераторы (`build_runner`, `serverpod generate`).
4. **Сборка с Native Assets и федеративный UI (`C-07`, `DF-12`):** пакеты `sqlite3` (`^3.5.0` -> `^3.9.x`), `aifina_ffi` и `relic_native` используют `hook/build.dart` (Native Assets), на которых устаревшая команда `dart compile exe` аварийно останавливается. В веб-оболочке `FlexCRM` (`FederatedModuleContract`) требуется одновременно обслуживать полноэкранный раздел `aifina.nav.accounting` и микровкладку карточки сделки `aifina.deal.invoices` без деградации `int64` в `double`.

### Decision
1. **Мандат платформы (`C-01`):** AiFina 2.0 утверждается как полноценная учётная и налоговая платформа класса «1С:Предприятие нового поколения», объединяющая в едином ядре управленческий учёт, РСБУ (План счетов 94н), налоговый учёт РФ 2026+ (ПБУ 18/02, НДС 22%, УСН 5%/7%/20 млн руб., АУСН, ПСН, ЕНС), ЮЗЭДО, `AiFina Studio` и модульные конфигурации.
2. **Топология Федеративного Гибрида (Опция B, `DF-02`, `C-02`):** `packages/erp-sdk` сохраняется на 100% как единственный владелец доменной логики, проводок, налогов и SQL-схемы во всех трёх контурах развёртывания. Все внешние инфраструктурные вызовы изолируются за 6 чистыми интерфейсами пакета `packages/aifina_ports` (0 платформенных зависимостей, 0 `if (isCloud)` в домене):
   - `FileCustodyPort`: `VaulterHttpAdapter` (Cloud CAS + ClamAV + 402-ФЗ HTTP 423 Legal Hold) | `OnPremCasCustodyAdapter` (FS/MinIO + `XChaCha20-Poly1305` + PG триггер 423) | `LocalVaultCasAdapter` (каталог `cas/sha256/` рядом с SQLite + HKDF от DEK + SQLite триггер 423).
   - `OcrPort`: `KnowKitMcpAdapter` (Cloud Docling + `ControLLM`) | локальный контейнер `KnowKit` или `AirGapNoOcrAdapter` (XML 5.03 + QR) | `OptInCloudOcrAdapter` + `OfflineBarcodeExtractor`.
   - `TabularParserPort`: `AgentHubAdapter` / `aifina-sidecar` (Cloud) | FFI/sandbox `aifina-xml-xsd` (`calamine =0.26.1` с анти-Zip-bomb лимитом `128 MiB` и `500 000` строк) в On-Prem и Standalone.
   - `EntitlementPort`: `TarifflerCloudAdapter` (`slot = 'app:accounting'`) | офлайн-конверт `.axlic` (`AxiomaEntitlementEnvelope v1`) в On-Prem и Standalone.
   - `EgressPort`: `ProxymaEgressAdapter` (Cloud ГОСТ mTLS + GCRA + SSRF IP-pinning) | `PinnedDirectEgressAdapter` (блок RFC 1918 / link-local / loopback) | `OfflineEgressBlockedException` в автономном режиме.
   - `DocumentRenderPort`: нативный движок `aifina-render` (`Typst 0.15.1` + стриминговый ZIP64 `.xlsx`) через FFI в Standalone/On-Prem и через `aifina-sidecar` в Cloud.
3. **Модульный HTTP/WS-хост `Relic ^2.0.1` (`DF-01`):** `Serverpod` полностью исключается из стека. Сервер `apps/aifina-server` строится на `Relic ^2.0.1` (`relic_core` + `relic_io` по умолчанию, опциональный Zig-адаптер `relic_native` по флагу `AIFINA_HTTP_ADAPTER=native` при наличии AES-NI/AVX или ARMv8 Crypto). Конвейер middleware (`Otel -> Deadline -> AuthN -> Persona + Entitlement + PDP -> IdempotencyReplayProbe -> KillSwitch -> IdempotencyClaim`) вызывает напрямую `CommandBusImpl` и `AxiomaDatabase` (`enableMigrations: false` на пулах воркеров): read-only `IdempotencyReplayProbe` стоит строго после `AuthN/PDP` и перед `KillSwitch` (`OPUS-Z8-12`), отпечаток идемпотентности фиксирует `sha256(Rfc8785Jcs({m, r, p, q, b, o}))` включая параметры пути (`OPUS-Z8-13`), co-commit проверяет CAS `lease_token` (`OPUS-Z8-14`), а стриминговые выгрузки (`export/xlsx`) работают в классе `streaming_artifact` через `Vaulter CAS` на закреплённом `pinned_watermark` (`OPUS-Z8-15`). Маршрут `POST /mcp/v1` реализует безсессионный **Stateless Streamable HTTP MCP 2026-07-28** (`C-06`: зеркальные заголовки `MCP-Protocol-Version`, `Mcp-Method`, `Mcp-Name`, метод `server/discover`, паттерн `resultType: "input_required"` MRTR и проброс `Request.cancelled`). Graceful shutdown: `/readyz -> 503` -> `relicServer.close(grace: Duration(seconds: 20))` -> дренаж активных транзакций `WorkPersistence` (10 с) -> сброс OTLP и закрытие пула БД / `PRAGMA wal_checkpoint(TRUNCATE)`.
4. **Стандарт AOT-сборки Dart 3.13:** для всех серверных и CLI-целей с Native Assets запрещается `dart compile exe`; канонической командой сборки утверждается `dart build cli --target bin/aifina_server.dart -o build/server`, формирующая переносимый бандл `bundle/bin/` + `bundle/lib/` (в Cloud упаковывается в минимальный образ `FROM scratch`).
5. **Двухрежимное федеративное встраивание в `FlexCRM` (`C-07`, `DF-12`):**
   - Слот `aifina.nav.accounting` работает на `Flutter Web 3.47.3` (`dart2wasm` + `skwasm`, `multiViewEnabled: true`). Скрытый откат на `dart2js` физически заблокирован: расширен `wasmAllowList` (`blink: true, webkit: true, gecko: true`), из артефакта сборки удаляется `main.dart.js`, а в `main()` стоит барьер `if (!const bool.fromEnvironment('dart.tool.dart2wasm')) throw StateError('dart2js runtime prohibited')`.
   - Слот `aifina.deal.invoices` реализуется нативным Shadow DOM Web Component (`<aifina-deal-invoices>` внутри `remoteEntry.js` пакета `apps/aifina-web-embed`, `0 MB` WASM, `ES2022 BigInt`, каскадное наследование DTCG CSS-переменных `--ax-*`) с единым двухуровневым бюджетом производительности: **целевой ориентир `<= 20 KiB` Brotli и warm TTI `<= 50 мс`; жёсткий блокирующий потолок CI `<= 25 KiB` (`25 600 B`) Brotli и Playwright cold TTI `<= 100 мс`**.

```mermaid
flowchart TB
    subgraph Clients["Клиентская поверхность и слоты FlexCRM"]
        WebFull["Слот aifina.nav.accounting (Flutter 3.47.3 dart2wasm skwasm Multi-View)"]
        WebDeal["Слот aifina.deal.invoices (Shadow DOM: цель <= 20 KiB / 50 мс, CI <= 25 KiB / 100 мс)"]
        DeskMob["Desktop (Win / Linux / macOS) и Mobile (iOS / Android)"]
    end

    subgraph Kernel["Единое ядро packages/erp-sdk + aifina_ports (100% Dart ^3.13.0)"]
        Bus["CommandBusImpl + IdempotencyMiddleware (cmd_receipt)"]
        Pdp["axioma_authz PDP (p99 = 2 мкс AOT) + RLS Compiler"]
        Dom["axioma_finance + axioma_tax + axioma_regcontent (.atcp)"]
        Data["axioma_data (Drift 2.34.4: 72 SchemaTable)"]
        Ports["6 портов packages/aifina_ports"]
        Bus --> Pdp --> Dom --> Data
        Dom --> Ports
    end

    subgraph Contours["Три контура развёртывания (единый расчётный код)"]
        C1["Cloud SaaS: Relic ^2.0.1 + Tiered PG 19 + Vaulter / KnowKit / AgentHub / Proxyma / Tariffler / Billium + aifina-sidecar"]
        C2["Local Server On-Prem: dart build cli AOT + PG 19 (или SQLite WAL) + libaifina_rs FFI + локальный CAS"]
        C3["Standalone Desktop: In-Process Kernel + sqlite3mc 2.7.1 + StorageSafetyGate + libaifina_rs FFI"]
    end

    WebFull & WebDeal & DeskMob --> Bus
    Data --> C1 & C2 & C3
    Ports --> C1 & C2 & C3
```

### Real-Code Verification / Constraints
- Проверено по `plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md` (§2, §5): в `axioma_core` уже экспортируются `CommandBusImpl`, `IdempotencyMiddleware`, `AxiomaKernel`, `KernelBootstrap`, `KernelReadiness`, `KernelShutdown`, `DeployProfile` (`DeployKind`, `DbDialect`); в `axioma_data` — `AxiomaDatabase`, `CommandStore` (`cmd_receipt`), `DurableJobStorage` (`fiscal_job`, `receipt_print_job`, `ai_pending_action`); в `billium/packages/contracts-dart` — готовый пакет `billium_contracts` под `Dart ^3.13.0`; в `flexcrm` — `FederatedModuleContract.php`, `AiFinaExportPort`, `Account62ReconciliationPort`.
- Запрет `dart2js` защищает фундаментальный инвариант `Money(int amountMinor, String currencyCode)` в `axioma_contracts` (знаковый `int64`).

### Rejected Alternatives
- **Опция A (Pure Dart Monolith с переписыванием CAS/OCR/Billing на Dart):** отвергнута из-за дублирования готовых сервисов `Vaulter`, `KnowKit`, `AgentHub`, `Proxyma`, `Billium` и задержки релиза на 9–14 месяцев.
- **Опция C (Cloud Backend на PHP 8.6 / Laravel 13.44, Dart только для POS/Desktop):** отвергнута — уничтожает 49k LOC верифицированного `erp-sdk`, порождает фатальный риск расхождения округления копеек и НДС между PHP и офлайн-Dart и лишает On-Prem поставки компилируемого AOT-бинарника (защита IP вендора).
- **Serverpod 3.4.13 / 4.0.1 и Dart Frog 1.2.8:** отвергнуты из-за принудительной кодогенерации (нарушение `D78`), лишнего ORM в Serverpod и отсутствия нативного DLQ/RLS-контекста.
- **Монтирование Flutter WASM внутрь микровкладки `aifina.deal.invoices`:** отвергнуто из-за холодной инициализации WASM/WebGL ради таблицы из 3–5 счетов сделки.

### Affected Modules & Phases
- `packages/aifina_ports`, `apps/aifina-server`, `apps/aifina-client`, `apps/aifina-web-embed`, `erp-sdk/packages/axioma_mcp` (`UP-04`).
- Фазы: `Phase 00` (MCP `2026-07-28`), `Phase 01` (шасси `Relic ^2.0.1`, `dart build cli`, 6 портов), `Phase 09` (встраивание в `FlexCRM`).

---

## ADR-002: Единый вычислительно-криптографический каркас Rust crates/aifina-rs (FFI + Axum Sidecar)

### Status
Accepted (2026-12-03) — закрывает роль Rust в архитектуре `AiFina 2.0`, унифицируя `DF-10`, `DF-11`, `DF-17`, `DF-20`, `C-14`, `C-18`, `C-22`.

### Context
В ходе исследований выявлен класс системных и вычислительных задач, которые неэффективно или небезопасно исполнять внутри Dart VM / Flutter Isolate либо через тяжёлые внешние зависимости (LibreOffice, Headless Chromium, OpenSSL, JVM XSD-валидаторы):
- вёрстка государственных форм РФ в `PDF/A-2u` и `PDF/A-3u` (`Typst 0.15.1`) и потоковая генерация `ZIP64 OOXML .xlsx` на 200k+ строк (`DF-11`, `C-18`);
- потоковый парсинг недоверенных прайсов/выписок `.xlsx/.xls/.xlsb` (`calamine`), кодировки `windows-1251` и строгая валидация больших XML-деклараций ФНС/ЭДО по схемам XSD;
- российская криптография ГОСТ Р 34.10-2012 / 34.11-2012 («Стрибог»), серверное дообогащение подписей до `CAdES-X Long Type 1` и локальный мост к токенам `PKCS#11` (`DF-10`, `C-14`);
- детерминированная песочница `WASI 0.2` с подсчётом топлива (`fuel`) для сторонних бессетевых плагинов `RegHub` (`DF-20`, `C-22`);
- высокоскоростная колоночная агрегация больших аналитических кубов и сверки ОСВ при миграции из 1С (`DF-17`, `DF-19`).

В экосистеме Axioma уже эксплуатируется эталонный Rust-репозиторий `packages/agenthub` (`Rust Edition 2024`, `rustc 1.99.1`, `Axum 0.8`, `bwrap`). При этом критически важно не допустить размывания доменной логики между Dart и Rust.

### Decision
1. **Железная граница ответственности (Zero Accounting Logic in Rust):** 100% бизнес-, бухгалтерской, финансовой и налоговой логики (План счетов РСБУ 94н, двойная запись `axioma_finance`, каноническое распределение наибольших остатков **`MoneyAllocation` (`allocate_lr`)** в `axioma_utils` и телескопический примитив кумулятивных целей **`CumulativeTargetPoster`** в `axioma_finance`, битемпоральный расчёт налогов `axioma_tax`, права `axioma_authz`, оркестрация `CommandBus` и саг `axioma_agentools`) остаются **исключительно в чистом Dart (`erp-sdk` и `modules/*`)** (Системная идея #3: единый детерминированный код для Server AOT, Desktop и Web `dart2wasm` без FFI-дублирования). В Rust категорически запрещено дублировать план счетов, правила проводок, распределение копеек `MoneyAllocation` / `CumulativeTargetPoster`, налоговые ставки или проверку прав PDP.
2. **Единый Rust Workspace `crates/aifina-rs/`:** все низкоуровневые вычислительные, парсинговые, типографические, криптографические и песочные функции консолидируются в едином Cargo Workspace внутри монорепозитория `aifina`, строго выровненном со стандартом `agenthub`:
   - `edition = "2024"`, `rust-version = "1.99.1"`, `license = "Apache-2.0"`;
   - глобальные линты `[workspace.lints.clippy]`: `unwrap_used = "deny"`, `expect_used = "deny"`, `panic = "deny"`, `dbg_macro = "deny"`, `float_arithmetic = "deny"`, `lossy_float_literal = "deny"`, `undocumented_unsafe_blocks = "deny"`, `todo = "warn"`; `[workspace.lints.rust] unsafe_code = "forbid"` во всех 5 библиотечных крейтах и `aifina-sidecar` (переопределяется в `unsafe_code = "deny"` исключительно в тонком слое маршалинга `crates/aifina-ffi` с обязательным `// SAFETY:` инвариантом);
   - **релизный профиль `[profile.release] panic = "unwind"` (строго обязателен вместо `"abort"`):** гарантирует, что обёртка `std::panic::catch_unwind` на каждой точке входа `extern "C"` в `crates/aifina-ffi` и слой `CatchPanicLayer` (`tower-http` с фичей `"catch-panic"`) в `crates/aifina-sidecar` перехватывают любую непредвиденную панику транзитивных зависимостей и детерминированно возвращают `AIFINA_RS_ERR_PANIC_CAUGHT (255)` без аварийного завершения процесса Flutter Desktop (сохраняя несохранённый черновик бухгалтера) или `aifina-server`.
3. **Пять функциональных крейтов ядра `crates/aifina-rs/`:**
   - `crates/aifina-render`: библиотечный компилятор `Typst 0.15.1` с изолированным `AifinaTypstWorld` (`PackagePolicy::deny_all()`, предзагруженный в RAM `FontBook` из `.atcp`, `PDF/A-2u` и `PDF/A-3u` с `#pdf.attach`) + чанковый потоковый упаковщик `StreamingOoxmlWriter` / сессия `AifinaRsXlsxWriter` (`begin / push_batch / finish / abort`, внутреннее состояние `1.58 MiB` RAM, сквозной пик `Dart + Rust RSS <= 32 MiB`).
   - `crates/aifina-xml-xsd`: потоковый парсер таблиц на базе `calamine = "=0.26.1"` (с защитой от Zip-bomb по порогу распаковки и числу ячеек), потоковый XML-конвейер на `quick-xml = "0.37"` + `encoding_rs = "0.8"` (`windows-1251` <-> `UTF-8`) и детерминированный структурный валидатор XSD-схем и лексических типов ГНИВЦ ФНС/СФР/УПД 5.03 (`aifina_rs_validate_xml_xsd` / `AIFINA_OP_VALIDATE_XML_XSD = 0x0201`, `validateXmlXsd`). **В `aifina-xml-xsd` строго `0%` логики Контрольных соотношений (КС):** вычисление `KsRuleAst` с `BigInt`, округлением и доступом к прошлым периодам/ТКС выполняется на 100% в Dart (`StatutoryKsValidationService` / `KsAstEvaluator`), исключая двойной источник вердикта перед подписанием декларации.
   - `crates/aifina-crypto-gost`: чистая реализация и обвязка ГОСТ Р 34.10-2012 (256/512 бит), ГОСТ Р 34.11-2012 («Стрибог»), разбор CMS / `CAdES-BES`, серверное дообогащение `Split CAdES Enhancement` штампами TSP/OCSP до `CAdES-X Long Type 1` (`CAdES-A`) и криптопроверка МЧД 003 (`EMCHD_1`); динамическая загрузка `PKCS#11` (`cryptoki`, `librtpkcs11ecp` / КриптоПро CSP) и системные вызовы `StorageSafetyGate` изолированы в `crates/aifina-ffi`.
   - `crates/aifina-wasm-host`: встраиваемый хост `wasmtime` (`WASI 0.2`) для чистых трансформационных плагинов `RegHub` и хуков `Studio` (жёсткий потолок линейной памяти `16 MiB` для синхронных хуков / до `32 MiB` для фоновых трансформаций, квота инструкций `fuel <= 10 000 000` + `epoch` прерывание `<= 15 мс`, 0 доступа к хостовой ФС и сокетам).
   - `crates/aifina-olap`: векторизованный in-memory движок сверки многомиллионных оборотно-сальдовых ведомостей (включая 3-гейтовую сверку миграции 1С на `rust_decimal = "1.36"` / `i64`) и адаптер чтения/записи колоночных архивных срезов на `arrow = { version = "54.2", default-features = false, features = ["ipc", "ipc_compression"] }` + `parquet = "54.2"` и feature-gated `duckdb = "1.1"` (`duckdb-engine`; в `arrow-rs` 54.x вычислительные ядра `arrow-arith`/`arrow-ord`/`arrow-select` реэкспортируются безусловно без отдельной Cargo-фичи `"compute"`).
4. **Две унифицированные оболочки доставки поверх 5 крейтов:**
   - **`crates/aifina-ffi` (`libaifina_rs.{so,dll,dylib}` / статическая архивная сборка):** компилируется и подключается к Dart `^3.13.0` через механизм **Native Assets (`hook/build.dart`, `@Native` FFI)** и вызывается из выделенного рабочего пула `Isolate.run` в контурах `Standalone Desktop` и `Local Server On-Prem` (0 внешних сетевых демонов, 0 открытых локальных портов, единый автономный инсталлятор).
   - **`crates/aifina-sidecar`:** stateless HTTP/Unix-socket сервис на `axum = "0.8"` + `tokio = "1.43"` для контура `Cloud SaaS` (и Linux `On-Prem`), развёртываемый рядом с `agenthub`. Любая обработка недоверенных входных файлов (`.xlsx`, `.xls`, `.pdf`, сторонних процессорных коннекторов) исполняется внутри ядерной песочницы Linux `bwrap --die-with-parent --new-session --unshare-all --unshare-net --cap-drop ALL --tmpfs /tmp --tmpfs /run` (маскирование `/run` обязательно для защиты хостовых Unix-сокетов `docker.sock` и PostgreSQL от побега при `--unshare-net`).
5. **Явная 3-ОС матрица исполнения песочниц расширений (`ADR-002` / `ADR-070`):**
   - **`third_party_wasm` (`crates/aifina-wasm-host` на `wasmtime` `WASI 0.2`):** работает **на 100% идентично на Linux, Windows и macOS** (Cloud SaaS, Local Server On-Prem и Standalone Desktop) с жёсткими квотами `fuel <= 10 000 000`, `RAM <= 16..32 MiB`, `0` сети и `0` хостовой ФС (истечение настенного `epochTimeoutMs <= 15 мс` классифицируется строго как `INFRA_RETRYABLE` `503`, а не бизнес-отказ, сохраняя детерминизм между узлами — `OPUS-Z5-07`).
   - **`third_party_isolated_proc` (`bwrap` namespace/seccomp jail):** поддерживается **строго только на Linux** (`Cloud SaaS` и `Linux Local Server On-Prem`); на нативных хостах **Windows и macOS** манифесты класса `third_party_isolated_proc` детерминированно блокируются в **fail-closed** (`ERR_SANDBOX_OS_UNSUPPORTED`, без тихого запуска вне песочницы).

```mermaid
flowchart LR
    subgraph DartLayer["Контур Dart ^3.13.0 (erp-sdk + aifina_ports)"]
        DomPorts["DocumentRenderPort / TabularParserPort / GostSignerPort / PluginSandbox"]
    end

    subgraph Shells["Две оболочки доставки Rust"]
        FFI["crates/aifina-ffi (libaifina_rs via Native Assets в рабочем Isolate)"]
        Sidecar["crates/aifina-sidecar (Axum 0.8 + bwrap --unshare-net --tmpfs /run)"]
    end

    subgraph Crates["5 функциональных крейтов crates/aifina-rs (Edition 2024, rustc 1.99.1)"]
        C_RND["aifina-render (Typst 0.15.1 + AifinaRsXlsxWriter)"]
        C_XML["aifina-xml-xsd (calamine 0.26.1 + quick-xml 0.37 + XSD, 0% КС)"]
        C_GOST["aifina-crypto-gost (ГОСТ 34.10/34.11 + CAdES-X + МЧД 003)"]
        C_WASM["aifina-wasm-host (WASI 0.2, 16-32 MiB, fuel <= 10M / 15 ms)"]
        C_OLAP["aifina-olap (Arrow 54.2 ipc + DuckDB сверка ОСВ)"]
    end

    DomPorts -->|"Standalone Desktop и On-Prem AOT"| FFI
    DomPorts -->|"Cloud SaaS (рядом с agenthub)"| Sidecar
    FFI --> C_RND & C_XML & C_GOST & C_WASM & C_OLAP
    Sidecar --> C_RND & C_XML & C_GOST & C_WASM & C_OLAP
```

### Real-Code Verification / Constraints
- Проверено по `plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md` (§3 `agenthub` и §2 `axioma_fiscal`): в `agenthub/Cargo.toml` уже зафиксированы и проверены в бою пины `edition = "2024"`, `rust-version = "1.99.1"`, `unwrap_used = "deny"`, `expect_used = "deny"`, `axum = "0.8"`, `tokio = "1.43"`, `calamine = "=0.26.1"`, `quick-xml = "0.37"`, `rust_decimal = "1.36"`, а крейт `agenthub-sandbox` реализует `bwrap_cmd.rs` и `StartupPreflight`. В `erp-sdk/packages/axioma_fiscal` уже используется `ffi: ^2.2.0` для нативных драйверов ККТ.
- Передача сумм через границу Dart <-> Rust (FFI C-ABI или JSON в sidecar) осуществляется исключительно знаковыми `i64` минорными единицами (копейками) либо точными строками `Decimal` (`0` `f32`/`f64` на финансовых полях).

### Rejected Alternatives
- **Перенос расчёта проводок РСБУ или налогов на Rust:** отвергнут — создаёт двойной источник истины с `axioma_finance`/`axioma_tax` и ломает веб-клиент `dart2wasm`.
- **Зоопарк разрозненных CLI-утилит на Python/Java/Node/C++ для PDF, XSD и ГОСТ в On-Prem/Desktop:** отвергнут — раздувает десктопный инсталлятор на сотни мегабайт и ломает автономную поставку на Windows/macOS/Linux.
- **Прямой запуск `bwrap` без `--tmpfs /run`:** отвергнут из-за риска доступа к Unix domain sockets хоста.

### Affected Modules & Phases
- `crates/aifina-rs/*` (`aifina-render`, `aifina-xml-xsd`, `aifina-crypto-gost`, `aifina-wasm-host`, `aifina-olap`, `aifina-ffi`, `aifina-sidecar`), `packages/aifina_ports`.
- Фазы: `Phase 01` (каркас Workspace, `aifina-ffi` + `aifina-sidecar`, `aifina-render`), `Phase 04` (`aifina-xml-xsd`), `Phase 06` (`aifina-crypto-gost`), `Phase 07` (`aifina-olap` сверка 1С), `Phase 12` (`aifina-wasm-host` для `RegHub`).

---

## ADR-003: Двухкодековая канонизация JSON — строгий RFC 8785 JCS на внешних швах и CanonicalJsonUtf8V1 внутри

### Status
Accepted (2026-12-03) — закрывает `DF-03`, `C-03`.

### Context
Существующий класс `CanonicalJson` в `erp-sdk/packages/axioma_utils/lib/src/json/canonical_json.dart` сортирует ключи JSON-объектов лексикографически по байтам **UTF-8**. Облачная шина `packages/wire` (`FlexCRM`), `billium/packages/contracts-dart` (`billium_contracts`), `Tariffler` и протокол `agentools` (`spec/v1`) используют стандарт **RFC 8785 (JSON Canonicalization Scheme, JCS)**, который требует сортировки неэкранированных имён свойств как массивов беззнаковых 16-битных кодовых единиц **UTF-16 (code units)** (§3.2.3). На символах `U+0000..U+D7FF` порядки совпадают, но при сочетании символов вне BMP (`U+10000..U+10FFFF`, например `U+1F600` `[0xD83D, 0xDE00]`, UTF-8 `F0 9F 98 80`) и верхнего BMP (`U+E000..U+FFFF`, например `U+E000` `[0xE000]`, UTF-8 `EE 80 80`) порядок инвертируется, ломая проверку подписей Ed25519 и HMAC-SHA256. В то же время тотальная замена внутри `erp-sdk` инвалидировала бы ранее сохранённые хеши `tax_calculation.facts_hash` и `CanonicalDecisionTrace`.

### Decision
В пакете `erp-sdk/packages/axioma_utils` (`UP-01`, 0 сторонних зависимостей с `pub.dev`) вводится строгая двухкодековая дисциплина:
1. **`Rfc8785Jcs` — единственный канонизатор всех внешних, межсервисных и криптографических швов:**
   - применяется для подписей `flex-wire` (`X-Axioma-Wire-Signature`), `billium.accounting.fact.v1`, конвертов лицензий `AxiomaEntitlementEnvelope v1` (`.axlic`), `RuntimeAuthorityToken v1`, `Idempotency-Key` дайджестов HTTP API, `pinnedMcpTools()` и `DescriptorDigest` / `ArgumentsFingerprint` в `axioma_agentools`;
   - сортирует ключи вызовом `a.compareTo(b)` над нативным `String` в Dart (который во всех таргетах VM, AOT и `dart2wasm` сравнивает 16-битные UTF-16 code units в точном соответствии с RFC 8785 §3.2.3);
   - немедленно отвергает любые одиночные (неспаренные) UTF-16 суррогаты `0xD800..0xDFFF` в ключах и значениях (`JcsLoneSurrogateException`, без тихой подмены на `U+FFFD`);
   - форматирует числа по правилам ECMA-262 (`-0.0 -> "0"`, запрет `NaN`/`Infinity`) и устанавливает жёсткий барьер I-JSON (RFC 7493): при попытке сериализовать `int` за пределами точной мантиссы IEEE-754 `±9 007 199 254 740 991` (`±(2^53 - 1)`) выбрасывается `JcsUnsafeIntegerException`. Все полные 64-битные идентификаторы и суммы вне предела `2^53 - 1` передаются на внешних JSON-швах исключительно строками (`"9223372036854775807"`).
2. **`CanonicalJsonUtf8V1` — сохранённый внутренний кодек исторической неизменности:**
   - существующий `CanonicalJson` переименовывается в `CanonicalJsonUtf8V1` (с `@Deprecated` на старом неквалифицированном имени для новых вызовов) и закрепляется исключительно за внутренними локальными хешами `tax_calculation.facts_hash`, `CanonicalDecisionTrace` (`axioma_authz`) и историческими квитанциями `axioma_fiscal` с маркером алгоритма `canon_alg = 'axioma-utf8-v1'`.
3. **Кросс-языковая верификация (`UP-02`):** CI-гейт прогоняет общие эталонные векторы `JCS-V1..JCS-V5` (включая пару `U+1F600` vs `U+E000`, полный набор RFC 8785 §3.2.3, переполнение `2^53` и одиночный суррогат `U+DEAD`) одновременно в Dart `3.13`, PHP `8.6` (`packages/wire`) и Rust `1.99.1` (`crates/aifina-rs`).

### Real-Code Verification / Constraints
- Проверено по `plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md` (§2): `packages/axioma_utils/lib/axioma_utils.dart` экспортирует `CanonicalJson` и `CanonicalJsonError` из `src/json/canonical_json.dart`; `packages/axioma_authz` экспортирует `CanonicalDecisionTrace`; таблица `tax_calculation` (`tax_schema.dart`) хранит `facts_hash:text`; таблица `mode_migration_run` (`mode_migration.dart`) проверяет `sha256Hex` в `MigrationSnapshot.fromJson`.
- В `axioma_utils` по архитектурному закону графа пакетов нет зависимости от `Result`/`Failure` — ошибки `Rfc8785Jcs` наследуются от `CanonicalJsonError` / `FormatException`.

### Rejected Alternatives
- **Перевод внутренних `facts_hash` и `DecisionTrace` на RFC 8785 без сохранения v1:** отвергнут — ломает проверку целостности уже записанных исторических расчётов и аудиторских трасс в `erp-sdk`.
- **Сохранение UTF-8 сортировки на внешних швах:** отвергнуто — вызывает отказ проверки Ed25519/HMAC подписей с `Billium`, `FlexCRM` и `agentools` при появлении любых эмодзи или спецсимволов вне BMP.
- **Подключение стороннего пакета `json_canonicalizer` с `pub.dev`:** отвергнуто в пользу собственной аудированной реализации ~180 LOC без внешних транзитивных зависимостей и со строгим барьером `int53`.

### Affected Modules & Phases
- `erp-sdk/packages/axioma_utils` (`P0.1`), `packages/billium/packages/contracts-dart` (`P0.6`), `erp-sdk/packages/axioma_agentools` (`P0.4`), `crates/aifina-rs`.
- Фазы: `Phase 00` (`UP-01`, `UP-02`), `Phase 02` (`.axlic` и `RuntimeAuthorityToken`), `Phase 09` (`FinBridge` и `flex-wire`).

---

## ADR-004: Дисциплина идентификаторов — 26-символьный Crockford Base32 ULID внутри и реестр ext_identity_link на швах

### Status
Accepted (2026-12-03) — закрывает `DF-03`, `C-04`.

### Context
В `erp-sdk` все первичные и внешние ключи 72 таблиц (`core_organization.id`, `party_party.id`, `doc_document.id`, `fin_journal_entry.id`, `cmd_receipt.id`) являются 26-символьными строками **ULID** (Crockford Base32 uppercase, 48 бит `unix_ts_ms` + 80 бит криптостойкой случайности), что гарантирует лексикографическую монотонность вставки в B-Tree индексы и 100% паритет типов между SQLite и PostgreSQL (`StorageType.text`). В смежных облачных системах экосистемы Axioma (`FlexCRM` Global Identity `H1..H4`, `Vaulter`, `Tariffler`) используются 36-символьные строковые или 16-байтные нативные **UUIDv7** (RFC 9562), а в `Billium` (`billium_document_legal.id`) — знаковые 64-битные целые **`BIGINT`**. Рассматривалась гипотеза прямого бинарного 128-битного перекодирования произвольного `ULID <-> UUIDv7`.

### Decision
1. **Запрет наивного бинарного кастинга `ULID <-> UUIDv7`:** по стандарту RFC 9562 в `UUIDv7` биты `48..51` обязаны быть равны `0111` (версия 7), а биты `64..65` — `10` (вариант RFC 9562), тогда как в стандартном ULID все 80 бит случайной части произвольны. Прямая бинарная упаковка произвольного ULID (например, `01M8T0T300ZZZZZZZZZZZZZZZZ`) в 16 байт `uuid` порождает невалидный ниббл версии `f` и отвергается валидаторами `FlexCRM`/`Tariffler`, а принудительное перезаписывание 6 бит разрушает биекцию и приводит к коллизиям хешей. Обратная запись внешних `UUIDv4` во внутренние PK ломает монотонность страниц B-Tree.
2. **Единый внутренний стандарт PK/FK:** во всех таблицах `erp-sdk` и доменных модулей `aifina` первичные и внешние ключи остаются строго **26-символьными строками Crockford Base32 ULID** (`Ulid` из `axioma_contracts`, генератор `UlidGenerator` из `axioma_utils`):
   - в SQLite хранятся как `TEXT NOT NULL`;
   - в PostgreSQL 19.0 хранятся как `TEXT COLLATE "C" NOT NULL` (побайтовое сравнение без накладных расходов локалей ICU и активация быстрых `Hash Anti Join` в планировщике PG 19).
3. **Реестр `ext_identity_link`, темпоральные алиасы `ext_identity_alias` и типизированные внешние колонки на швах:** внешние идентификаторы смежных систем никогда не подменяют внутренний `id` и связываются через тенантную таблицу `ext_identity_link` (`org_id`, `external_system`, `entity_kind`, `external_id`, `internal_ulid`, `external_bigint_id`, `valid_to`, `superseded_by`, `created_at` с уникальным индексом `UNIQUE (org_id, external_system, entity_kind, external_id)`) и явные внешние колонки на пограничных агрегатах (`external_org_uuid`, `flex_deal_uuid`, `vaulter_node_uuid`, `billium_legal_doc_id BIGINT`, `source_fact_ref TEXT COLLATE "C"`). При слиянии/разделении карточек контрагентов в CRM или Billium (`party.merged.v1` / `party.unmerged.v1`, `OPUS-Z5-15`) поглощённые внешние ключи перенаправляются через `ext_identity_alias` без автоматического схлопывания исторических внутренних `party_ulid` в WORM-журнале (при совпадении ИНН+КПП формируется `party_merge_proposal` на зачёт `62.02 <-> 62.01`, при расхождении — карантин `IDENTITY_MERGE_INN_MISMATCH`). В JSON-контрактах `BIGINT`-ключи передаются строго строками по правилу `ADR-003`.

### Real-Code Verification / Constraints
- Проверено по `plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md` (§2, §6): `axioma_contracts` экспортирует `Ulid` и `OrgId`; `axioma_utils` экспортирует `UlidGenerator` и `UuidV7UlidGenerator` (`src/ids/ulid_generator.dart`); `DdlPolicy.validateTable` в `packages/axioma_data/lib/src/schema/ddl_policy.dart` требует `org_id` типа `StorageType.text` со ссылкой на `core_organization(id)`.

### Rejected Alternatives
- **Перевод всех 72 таблиц `erp-sdk` с `TEXT` ULID на нативный `UUID` PG 19:** отвергнут — ломает совместимость со схемой SQLite в Standalone/POS и требует переписывания всего `axioma_data` и `axioma_authz` (`rls_compiler.dart` намеренно работает с текстовым `org_id` без `::uuid`).
- **Битовое затирание 6 бит при конвертации `ULID -> UUID`:** отвергнуто из-за потери обратимости (не-биективность).

### Affected Modules & Phases
- `erp-sdk/packages/axioma_data` (`UP-03`), `modules/core-org-parties`, `modules/ecosystem-bridges`.
- Фазы: `Phase 00` (`UP-03`), `Phase 02` (связка Global Identity `H1..H4` с `core_organization` и `core_user`), `Phase 09` (`Billium`, `FlexCRM`, `AiResto`).

---

## ADR-005: Шифрование Standalone SQLite через sqlite3mc 2.7.1, запрет Litestream поверх шифра и барьер StorageSafetyGate

### Status
Accepted (2026-12-03) — закрывает `DF-15`, `C-17`, `OQ-3`.

### Context
Контур `Standalone Desktop` («файловая 1С 2.0» на ноутбуке собственника или бухгалтера) хранит полную Главную книгу, налоговые регистры и локальный `PII Vault` в файле SQLite 3 (режим WAL). Требовалось закрыть отложенный вопрос `OQ-3` из `erp-sdk`: выбрать между `SQLite3MultipleCiphers (sqlite3mc)` и `SQLCipher`, определить совместимость с репликатором `Litestream v0.5` и гарантированно защитить пользователей от фатальной порчи базы при размещении файла `.aifina` на сетевых шарах (`SMB/CIFS`, `NFS`, `WebDAV`) или в папках облачной синхронизации (`OneDrive`, `Dropbox`, `Яндекс.Диск`, `iCloud Drive`), где нарушается когерентность `-shm` и `-wal`.

### Decision
1. **Стандарт шифрования — `sqlite3mc 2.7.1` (`ChaCha20-Poly1305`):** для Standalone Desktop и SQLite-режима малого On-Prem утверждается стабильный релиз **SQLite3 Multiple Ciphers `2.7.1`** (лицензия MIT, SLSA Level 3 аттестация и CycloneDX SBOM в `package:sqlite3 ^3.9.x`, 0 зависимостей от внешнего OpenSSL; экспериментальная ветка `2.8.0` запрещена до стабилизации).
   - **Правило корневого workspace:** директива `hooks: user_defines: sqlite3: source: sqlite3mc` обязана располагаться в **корневом `pubspec.yaml` всего Pub Workspace** (размещение только во вложенном пакете `axioma_data` игнорируется раннером Dart Build Hooks и приводит к тихой линковке незашифрованного SQLite).
   - **Обязательный крипто-пролог открытия соединения:**
     `PRAGMA cipher = 'chacha20';` -> `PRAGMA hexkey = '<64_hex_dek>';` -> **Барьер 1:** `SELECT cipher FROM pragma_cipher;` обязан вернуть `'chacha20'` (иначе фатальный отказ запуска!) -> **Барьер 2:** `SELECT count(*) FROM sqlite_master;` (форсирует проверку MAC страницы 1 или запись заголовка новой БД) -> `PRAGMA trusted_schema = OFF; PRAGMA cell_size_check = ON; PRAGMA memory_security = ON; PRAGMA temp_store = MEMORY; PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;` -> **Барьер 3:** `SELECT foreign_keys FROM pragma_foreign_keys;` обязан вернуть `1` (`OPUS-Z1-17`, активируя отложенную печать `fin_entry_seal`) -> `PRAGMA defer_foreign_keys = OFF; PRAGMA busy_timeout = 5000;` (все пишущие транзакции стартуют через `BEGIN IMMEDIATE`).
   - **3-слотовое хранение ключей `DEK` и `DMK` (`<db>.aifina.keystore`):** случайный 256-битный `DEK` БД и локальный мастер-ключ персональных данных `PII Vault` (`DMK`, оборачивающий `KEK_org`) никогда не выводятся напрямую из пароля (что позволяет менять пароль за 1 мс без перешифровки гигабайтного файла), а оборачиваются `XChaCha20-Poly1305` в 3 независимых слота вместе с резервной копией 16-байтной `cipher_salt`: (1) нативный сейф ОС (`Windows DPAPI CryptProtectData`, `macOS Data Protection Keychain`, `Linux libsecret-1`); (2) мастер-пароль пользователя через `Argon2id` (`m = 65536 KiB / 64 MiB`, `t = 3`, `p = 4`); (3) печатный 24-словный аварийный `Recovery Key` владельца (`INV-BILL-2`). Буферы ключей зануляются сразу после инициализации рабочего изолята Drift.
2. **Запрет `Litestream v0.5` поверх зашифрованного SQLite и самодостаточный комплект восстановления `.aifina-backup`:** поскольку `Litestream v0.5` перешёл на pure-Go `modernc.org/sqlite` без криптокодеков, не поддерживает Windows и падает с `file is not a database` на зашифрованных кадрах WAL (`issue #177 wontfix`), натравливать Litestream на зашифрованный `sqlite3mc` файл категорически запрещено.
   - В **Standalone Desktop** вместо голого файла БД формируется самодостаточный крипто-верифицируемый архив восстановления **`backup_<ulid>.aifina-backup`** без остановки работы:
     1. `db.aifina` — консистентный зашифрованный снимок `VACUUM INTO 'file:<staging>/db.aifina?cipher=chacha20&hexkey=...'`;
     2. `db.aifina.keystore` — 3-слотовый конверт восстановления базового `DEK` файла SQLite (при этом ключи корзин сроков хранения ПДн `retention-keyring` / `KEK_org_ret_*` изолированы от архивных копий БД и сопровождаются собственным журналом уничтожения по `ADR-013` / `OPUS-Z7-10`, чтобы восстановление старого бэкапа никогда не расшифровало уже уничтоженных субъектов 152-ФЗ);
     3. `cas/sha256/*` и `cas-manifest.jcs.json` — зашифрованные вложения первички, XML ЭДО и откреплённых УКЭП с перечнем `SHA-256` (при неполной копии на носителе система офлайн называет точный отсутствующий `sha256` и затронутый документ);
     4. `regcontent/*.atcp` — все установленные пакеты законодательства и шаблоны форм для 100% офлайн-воспроизводимости ранее сданных отчётов на новом ПК;
     5. `external-receipts-ledger.jcs.json` — подписанный реестр подтверждённых внешних квитанций Банка/ЭДО/ОФД/ТКС, водяной знак сквозных нумераторов **`high_water_doc_number`** по `(org_id, doc_type, fiscal_year)` (`OPUS-Z7-06`) и метка отсечки `origin_lineage_id` для безопасного двухэтапного восстановления права записи (`ADR-015`).
     Готовый пакет `.aifina-backup` в фоне реплицируется в `Vaulter` / S3, на внешний носитель или в облачную папку пользователя.
   - В **Local Server On-Prem** основным хранилищем является `PostgreSQL 19.0`; если малый Linux-сервер (до 3–5 мест) явно включает `Litestream v0.5`, он обязан работать на зашифрованном томе ОС (`LUKS2 / dm-crypt`) с активным внутрибазовым `PII Vault` и ночным снапшотом `VACUUM INTO` под `sqlite3mc`.
3. **4-шаговый системный барьер `StorageSafetyGate` (до вызова `sqlite3_open_v2`):** компактный нативный модуль (через `hook/build.dart` / `aifina-ffi`) проверяет путь к БД строго до открытия SQLite:
   - **Шаг 1 (Канонизация пути):** `realpath(3)` на Linux/macOS и `GetFinalPathNameByHandleW` на Windows для пресечения обхода через симлинки и NTFS-junction.
   - **Шаг 2 (Ядерная проверка локальности тома и Cloud Files API):** на Linux `statfs(2)` блокирует `NFS_SUPER_MAGIC (0x6969)`, `SMB2_MAGIC_NUMBER (0xFE534D42)`, `CIFS_MAGIC_NUMBER (0xFF534D42)`, `AFS`, `CODA` и сетевые/облачные `FUSE_SUPER_MAGIC` (`davfs2`, `rclone`, `sshfs`, `9p`); на Windows блокирует `DRIVE_REMOTE`, `FileRemoteProtocolInfo` и облачные корни `CfGetSyncRootInfoByPath` / reparse-теги `IO_REPARSE_TAG_CLOUD (0x9000001A..0x9000601A)` (`OneDrive`, `iCloud`, `Dropbox`, `Nextcloud`); на macOS64 `statfs` блокирует `(f_flags & MNT_LOCAL) == 0`, `smbfs/nfs/webdav/afpfs/macfuse`, `NSURLIsUbiquitousItemKey` и `~/Library/CloudStorage/*`.
   - **Шаг 3 (Детектор user-space синхронизаторов):** обход родительских директорий вверх до корня раздела на маркеры классических клиентов без CFAPI (`.yandexdisk`, `.dropbox`, `.stfolder`, `._sync_*.db`, канонические пути `Yandex.Disk*`, `OneDrive*`, `Dropbox*`). При срабатывании UI предлагает перенести рабочую БД в локальный каталог профиля и настроить автоэкспорт комплектов `.aifina-backup` в облачную папку.
   - **Шаг 4 (Межпроцессный эксклюзивный замок):** неблокирующий захват отдельного файла-сторожа `<db>.aifina.lock` (`flock(LOCK_EX | LOCK_NB)` на POSIX; `LockFileEx(LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY)` на Windows, чтобы не вызывать `EBUSY` на самом `.db` после `close()`) + `PRAGMA locking_mode = EXCLUSIVE`.

### Real-Code Verification / Constraints
- Проверено по `plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md` (§2): `erp-sdk/packages/axioma_data/pubspec.yaml` использует `drift: 2.34.4` и `sqlite3: ^3.5.0` (поднимается до `^3.9.x` с Build Hooks в `UP-03`).
- Нативный вызов `statfs` на `darwin-x64` выполняется через C/Rust системные заголовки (`aifina-ffi`), исключая известную ошибку выравнивания 32/64-битной структуры `statfs` при ручном описании полей в Dart FFI.

### Rejected Alternatives
- **SQLCipher Community Edition (4.6+):** отвергнут из-за обязательной линковки внешнего OpenSSL на Windows и Linux, устаревших базовых версий SQLite и деградации `AES-256-CBC` на офисных ПК без аппаратного `AES-NI`.
- **Прямое копирование файлов `.db` + `.db-wal` средствами ОС или облачных дисков:** отвергнуто из-за гарантированного повреждения БД при гонке чекпоинта.

### Affected Modules & Phases
- Корневой `pubspec.yaml` монорепозитория, `erp-sdk/packages/axioma_data` (`UP-03`), `crates/aifina-ffi`, `apps/aifina-client`, `apps/aifina-server`.
- Фазы: `Phase 00` (`UP-03`), `Phase 01` (`StorageSafetyGate`, `sqlite3mc 2.7.1`, `VACUUM INTO` планировщик).

---

## ADR-006: Кроссплатформенное TUF-автообновление Desktop и On-Prem (Slot A / Slot B + Self-Test)

### Status
Accepted (2026-12-03) — закрывает `DF-15` (контур доставки бинарных обновлений).

### Context
Поставка `Standalone Desktop` (Windows, macOS, Linux) и `Local Server On-Prem` (включая полностью изолированные от интернета заводские и оборонные контуры Air-Gap) требует криптографически защищённого механизма обновления приложения и локального сервера с защитой от компрометации зеркал, downgrade/freeze-атак и гарантированным автоматическим откатом при сбое DDL-миграции пользовательской БД. Поддержка трёх разнородных C++/ObjC библиотек (`Sparkle`, `WinSparkle`, `LinSparkle`) создаёт фрагментацию и не закрывает серверный On-Prem и офлайн-обновление с флешки.

### Decision
1. **Единое TUF-ядро поверх `axioma_regcontent`:** подсистема автообновления бинарных сборок унифицируется с механизмом доставки налоговых пакетов `.atcp` на базе 4-ролевой спецификации **The Update Framework (TUF, PureEdDSA Ed25519)** из `axioma_regcontent`:
   - `root.json` (офлайн-ключи с порогом подписи `2 из 3` и безопасной ротацией цепочки `N -> N+1`);
   - `targets.json` (делегированные платформенные роли `desktop/win-x64`, `desktop/macos-universal`, `desktop/linux-x64`, `server/linux-x64`, **`server/win-x64`** со связкой со SLSA Level 3 provenance);
   - `snapshot.json` (защита от mix-and-match атак);
   - `timestamp.json` (TTL 24 часа для онлайн-канала против freeze-атак).
2. **Строгий порядок подписей, автономный архив `.aup` и Turnkey Windows Local-Server (`InnoSetup` + portable `PG 19.0`):**
   - В релизном конвейере бинарники сначала подписываются сертификатами целевой ОС (Windows Authenticode; macOS `codesign --options runtime` + Apple Notarization; Linux пакет), и **строго поверх финального подписанного файла** фиксируются размер, `SHA-256` и Ed25519-подпись роли `targets`. Для Air-Gap контуров выпускается единый офлайн-архив обновления `.aup` (цепочка метаданных TUF + бандл `dart build cli` + свежие пакеты `.atcp`), проверяемый теми же ключами без обращения к сети (взамен неприменимого в Air-Gap облачного Keyless Sigstore).
   - **Коробочная Windows-поставка «Локальный сервер в 1 установщик» (`server/win-x64`, `0` Docker / `0` WSL):** единый подписанный инсталлятор **`InnoSetup`** разворачивает `Flutter Desktop`, AOT-сервер `aifina_server.exe` + `aifina_rs.dll` в `%ProgramFiles%\AiFina` и проверенный портативный бинарный дистрибутив **`PostgreSQL 19.0` (`win-x64`)**. При первой установке инициализируется собственный изолированный кластер через `initdb` в `%ProgramData%\AiFina\pgdata` с ACL только для сервисной учётной записи, регистрируется выделенная служба `pg_ctl register -N AiFinaPG19` на свободном выделенном порту **`55432`** (без конфликта с уже установленным у заказчика PostgreSQL на `5432`) и служба Windows SCM для **`aifina_server.exe`** с корректной обработкой `SERVICE_CONTROL_STOP` (дренаж активных транзакций до остановки БД), группировкой дочерних процессов в Win32 **`JobObject`** (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) и привязкой по умолчанию к Named Pipe / loopback `127.0.0.1` (с опциональным включением LAN TLS для дополнительных рабочих мест офиса). При обновлении версии самой `AiFina` и мажорной версии `PostgreSQL` (`pg_upgrade`) версионируются раздельно с сохранением пользовательских данных при деинсталляции.
3. **Атомарная схема `Slot A / Slot B` с предмиграционным бэкапом и 30-секундным Self-Test:**
   - обновление никогда не перезаписывает исполняемый каталог на месте и отклоняется с кодом `409 Busy`, если в ядре есть активные незавершённые команды;
   - новый релиз `N+1` распаковывается и верифицируется в изолированный каталог `Slot B`;
   - перед запуском миграций автоматически создаётся консистентная резервная копия БД (локальный снимок `.aifina-backup` / `VACUUM INTO` для SQLite `sqlite3mc` или `pg_dump --format=custom --compress=zstd` для On-Prem PG 19 на Linux/Windows);
   - загрузчик `aifina-launcher` запускает `Slot B` с флагом `--migrate-and-selftest`, ожидая прохождения forward-only миграций и ответа `/readyz == 200` (или локального сигнала готовности ядра `KernelReadiness` в Desktop) строго в пределах **30 секунд** (`15 с` на десктопе);
   - при успехе атомарно переключается симлинк/указатель `current -> Slot B`; при сбое миграции, падении процесса или таймауте загрузчик мгновенно возвращает `Slot A` и восстанавливает БД из предмиграционного снимка.

```mermaid
stateDiagram-v2
    [*] --> ActiveSlotA: "Штатная работа версии N (Slot A)"
    ActiveSlotA --> VerifyTUF: "Получен релиз N+1 (HTTPS TUF или Air-Gap файл .aup)"
    VerifyTUF --> StageSlotB: "4 роли Ed25519 TUF + SHA-256 + подпись ОС валидны (ver > N)"
    StageSlotB --> PreMigrationBackup: "Распаковка в Slot B при отсутствии активных команд"
    PreMigrationBackup --> MigrateAndSelfTest: "Снимок БД (SQLite VACUUM INTO / PG 19 dump zstd)"
    MigrateAndSelfTest --> PromoteSlotB: "Slot B --migrate-and-selftest дал ready <= 30 с"
    MigrateAndSelfTest --> RollbackSlotA: "Ошибка миграции, краш или таймаут > 30 с"
    RollbackSlotA --> ActiveSlotA: "Возврат указателя на Slot A + восстановление БД из снимка"
    PromoteSlotB --> [*]: "Атомарное переключение current -> Slot B"
```

### Real-Code Verification / Constraints
- Проверено по `plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md` (§2, §6.1): `erp-sdk/packages/axioma_regcontent` уже экспортирует `src/verify/tuf.dart`, `src/format/bounded_zip.dart` и таблицу `regc_tuf_state`; `axioma_core` экспортирует `KernelReadiness` и `KernelShutdown`.

### Rejected Alternatives
- **Платформозависимые апдейтеры (`Sparkle` + `WinSparkle` + `LinSparkle`):** отвергнуты — не умеют атомарно откатывать миграции локальной финансовой БД при сбое старта новой версии и не работают для headless On-Prem сервера.
- **Онлайновый Keyless Sigstore (Fulcio/Rekor) как единственный верификатор (`ADR-036`):** отвергнут для рантайм-проверки на узлах из-за неработоспособности в закрытых Air-Gap контурах без интернета (Sigstore остаётся только в облачном CI сборки, а на узлах проверяется офлайн-цепочка Ed25519 TUF).

### Affected Modules & Phases
- `erp-sdk/packages/axioma_regcontent`, `apps/aifina-client`, `apps/aifina-server`, утилита `aifina-launcher`.
- Фазы: `Phase 01` (каркас `Slot A / Slot B` и `.aup`), `Phase 08` / `Phase 12` (дистрибуция обновлений модулей и Air-Gap пакетов).

---

## ADR-007: Нативный рендеринг государственных бланков РФ на Typst 0.15.1 (PDF/A-2u, PDF/A-3u) и O(1) стриминговый OOXML XLSX

### Status
Accepted (2026-12-03) — закрывает `DF-11`, `C-18`.

### Context
После отказа от проприетарного пакета Syncfusion (`D43`, экономия `$10k/dev/год` и устранение лицензионного риска `К6`) платформе необходим единый детерминированный генератор:
1. строгих государственных и коммерческих форм РФ (УПД 5.03 по Приказу ФНС № ЕД-7-26/970@ в ред. № ЕД-7-26/1032@ со строкой `5б`, ставкой НДС `22%` и графами прослеживаемости `11..14`, УКД, Счёт на оплату с платёжными QR, КУДиР, машиночитаемая БФО по ФСБУ 4/2023 с двумерным кодом `PDF417`, Акт сверки) с точностью миллиметровых рамок и штампами визуализации УКЭП + МЧД 003;
2. потоковых табличных выгрузок ОСВ, КУДиР и карточек счетов объёмом `200 000+` строк с живыми иерархическими формулами в формате `.xlsx` без OOM-падений и с бесшовным открытием в MS Excel, LibreOffice и `Vaulter Univer Sheets 1.5.2`.

### Decision
1. **Встроенный компилятор `Typst 0.15.1` (`crates/aifina-render`, лицензия Apache-2.0):**
   - вызывается через FFI (`libaifina_rs`) в Standalone/On-Prem и через `aifina-sidecar` в Cloud (целевой SLA `< 30 мс` p99 на 2-страничный альбомный УПД 5.03 из 25 строк со штампами ЭП);
   - исполняется в полностью герметичном окружении `AifinaTypstWorld` (`ignore_system_fonts = true`, `PackagePolicy::deny_all()`, 0 доступа к ФС хоста и сети): шаблоны `.typ` и метрически выверенные кириллические шрифты (`PT Sans`, `PT Serif`, `Liberation Sans`, `Inter`, `JetBrains Mono`) монтируются в RAM напрямую из подписанных пакетов `.atcp`, а данные передаются строго через `sys.inputs` (0 конкатенации разметки);
   - метаданные документа (`CreationDate`, внутренний ID) формируются детерминированно от `(doc_id, revision, template_sha256, stamp_mode)`, обеспечивая побайтовую воспроизводимость (`BLAKE3`);
   - для стандартных первичных документов и отчётов выпускается профиль **ISO 19005 `PDF/A-2u`**; для печатного представления **УПД 5.03 / УКД ЮЗЭДО** — профиль **`PDF/A-3u`** со вшиванием подписанного XML-файла ФНС вызовом `#pdf.attach("ON_NSCHFDOPPR_5_03.xml", mime-type: "application/xml")`;
   - программный барьер `RenderSignaturePolicyGuard` разрешает режим `FacsimileAllowed` **только** для счетов на оплату (`INVOICE`), жёстко блокируя факсимиле на УПД, счетах-фактурах, кассовых и первичных документах (ст. 169 НК РФ, ст. 9 402-ФЗ), где рендерится синий штамп визуализации `BlueEsigStamp` с реквизитами сертификата УКЭП, штампа TSP и 36-символьного GUID **МЧД 003**.
2. **Платёжные штрихкоды ГОСТ Р 56042-2014 и СБП НСПК + PDF417:**
   - генерируются векторным SVG и передаются в Typst 0.15.1 через `#image(bytes(qrSvg), format: "svg", width: 32mm)`;
   - блок ГОСТ строго следует префиксу `ST00012|` (UTF-8, коррекция `M = 15%`), обязательным полям `Name|PersonalAcc|BankName|BIC|CorrespAcc` и целочисленному полю `Sum` в копейках напрямую из `Money.amountMinor` (без `double`); рядом выводится функциональный QR СБП (`https://qr.nspk.ru/...` с `CRC16`), а на бланках БФО — векторный `PDF417` в цвете `cmyk(0%, 0%, 0%, 100%)`.
3. **Чанковый потоковый генератор `OOXML .xlsx` (`AifinaRsXlsxWriter`: сквозной `Dart + Rust RSS <= 32 MiB`, `1.58 MiB` внутренний буфер Rust):**
   - вместо материализации всего NDJSON-среза в памяти Dart экспорт управляется непрозрачным потоковым дескриптором **`AifinaRsXlsxWriter`** (`aifina_rs_xlsx_begin`, `aifina_rs_xlsx_push_batch`, `aifina_rs_xlsx_finish`, `aifina_rs_xlsx_abort` с привязкой к Dart `NativeFinalizer` и гарантированным закрытием дескрипторов / удалением временного файла при отмене; в `aifina-sidecar` — потоковое чтение с обратным давлением по мере отдачи чанков клиенту): курсор БД подаёт ограниченные пачки `<= 1 000` строк (`<= 256 KiB` NDJSON за вызов), удерживая **сквозной пик памяти `Dart + Rust RSS <= 32 MiB`** даже на `350 000+` строках ОСВ;
   - пишет чанки листа напрямую в потоковый упаковщик **ZIP64** (`Deflate` окно `64 KiB`, буфер строки `16 KiB`, `xl/styles.xml` `256 KiB`, ограниченный словарь повторяющихся кодов счетов/ставок `LRU(8192)` `~768 KiB` + `inlineStr` для уникальных назначений платежа, что также структурно блокирует CSV/Formula Injection `=CMD|...`);
   - для безошибочного открытия потокового архива в настольном Microsoft Excel соблюдается строгий фрейминг ZIP64: в `Local File Header (0x04034b50)` выставляется `Version Needed = 45 (4.5)` и `General Purpose Bit Flag = 8 (0x0008)`, а сразу за потоком DEFLATE пишется 24-байтовый `Data Descriptor` с обязательной 4-байтовой сигнатурой `0x08074b50`, `uint32 crc32` и двумя 8-байтовыми полями `uint64 compressedSize` / `uncompressedSize`;
   - **точное беззнаковое разложение отрицательных копеек и барьер точности IEEE-754 Excel (`10^15 - 1`):** денежные суммы форматируются отделением знака (`"-"`, если `amount_minor < 0`) и целочисленным разложением беззнакового модуля `let abs: u64 = amount_minor.unsigned_abs();` на `abs / 100` и `{:02}` от `abs % 100` (корректно обрабатывая в том числе `i64::MIN` и полностью исключая баг `div_euclid(100)` / `rem_euclid(100)`, превращавший `-1` копейку красного сторно в `"-1.99"` вместо `"-0.01"`!). Для защиты от тихой потери младших копеек в 53-битной мантиссе Excel числовой узел `<v>` выпускается строго при `amount_minor.unsigned_abs() <= 999_999_999_999_999` (`10^15 - 1`, 15 значащих десятичных цифр); при превышении порога срабатывает явный барьер `AIFINA_RS_ERR_XLSX_LIMIT_EXCEEDED` либо переключение в текстовый экспорт точных копеек `inlineStr` с предупреждением о границах формул Excel;
   - иерархические итоги ОСВ используют связку `<outlinePr summaryBelow="0" summaryRight="0"/>` и парные ячейки `<f>SUBTOTAL(9, ...)</f><v>...</v>` (код `9` игнорирует вложенные подитоги субсчетов и не обнуляет родительский счёт при сворачивании строк кнопкой `[-]`, в отличие от `109`). Для отчётов до `50 000` ячеек поддерживается прямая выгрузка снапшота `IWorkbookData` в `Vaulter Univer Sheets 1.5.2` (Apache-2.0 ядро).

### Real-Code Verification / Constraints
- Проверено по `plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md` (§2): `axioma_ui` сейчас содержит только базовый `CsvPrintAdapter` (`catalog/adapters/export_csv.dart`); `Money` в `axioma_contracts` хранит `amountMinor` (`int64`); `axioma_regcontent` доставляет подписанные архивы `.atcp`, в которые добавляется каталог `templates/typst/` и `fonts/`.

### Rejected Alternatives
- **Headless Chromium / Puppeteer / Playwright или LibreOffice `--headless`:** отвергнуты — требуют сотен мегабайт дистрибутива, неприменимы в десктопном инсталляторе, медленны (300–1500 мс на документ) и дают плавающую вёрстку между ОС.
- **DOM-генераторы Excel в памяти (`excel` пакет на Dart):** отвергнуты — вызывают OOM уже на `50 000` строк ОСВ.
- **Возврат к коммерческому Syncfusion:** отвергнут по `D43` (`$10k/dev/год` и vendor lock-in).

### Affected Modules & Phases
- `crates/aifina-render`, `erp-sdk/packages/axioma_utils` (`UP-01`), `packages/aifina_ports`, `content-packs/ru-baseline-2026`.
- Фазы: `Phase 00` / `Phase 01` (базовый движок `aifina-render` и ZIP64 `.xlsx`), `Phase 04` (КУДиР, БФО PDF417), `Phase 06` (УПД 5.03 `PDF/A-3u`, Счёт с ГОСТ/СБП QR), `Phase 07` (экспорт СКД 2.0 и мост в `Univer Sheets`).

---

## ADR-008: Закон Zero-Workaround Upstream PRs и целостность графа пакетов erp-sdk

### Status
Accepted (2026-12-03) — закрывает `DF-16`, `DF-23`, `C-24` и архитектурную гигиену графа `erp-sdk` / `packages/*`.

### Context
При интеграции продукта `aifina` с общим ядром `packages/erp-sdk` и общими пакетами экосистемы (`packages/wire`, `packages/agentools`, `packages/billium`, `packages/tariffler`) возникает классический риск: хардкод продуктовых костылей `'aifina'` внутрь универсального SDK либо рассинхронизация статических проверок графа зависимостей. Прямая инспекция исходников `erp-sdk` (`plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md` §2) выявила три жёстких кодовых инварианта живого репозитория:
1. В `tools/dep_graph_check/lib/dep_graph_check.dart` зашита константа `const expectedCorePackages = 16;` и матрица прямых рёбер `kAllowedDirect`, а в `tools/axioma_lints/lib/src/dep_matrix.dart` (отдельный lockfile на `analyzer: 14.4.0`) продублирована зеркальная константа `const _direct = <String, Set<String>>{...};`, паритет которых строго проверяется функцией `checkLintMatrix()` в `tools/dep_graph_check/lib/ci_contracts.dart`.
2. В `erp-sdk/packages/agentools_bridge` лежит неотслеживаемый в Git прототип уровня `L1` со старым `sqlite3: ^2.9.0` и отдельной `BridgeDatabase`, конфликтующий с `sqlite3: ^3.5.0+` основного workspace и дублирующий `axioma_assistant` / `axioma_mcp` (`C-24`, `DF-23`).
3. В `packages/axioma_ui/lib/catalog/adapters/grid_trina.dart` класс `TrinaGridAdapter` зависит от `trina_grid: 2.2.2`, тогда как свежая ветка `2.4.0` тянет нежелательные транзитивные зависимости `pdf` и `shadcn_ui` и имеет `bus factor = 1` (`DF-16`).

### Decision
1. **Продуктовая нейтральность апстрим-PR.** Расширения P0.1–P0.7 добавляют в общие пакеты только универсальные интерфейсы, правила и тесты. Для `erp-sdk` число новых продуктовых упоминаний относительно зафиксированного снимка должно равняться нулю. Допустимые ранее существовавшие строки перечисляются по пути и содержимому исходного коммита. Это сохраняет совместимость манифестов и CLI прежних клиентов. Новая строка, дубликат или перенос продукта в другой файл нарушает гейт. Область и способ проверки заданы в [спецификации апстрим-PR](../specs/safety/03-upstream-packages-pr-blueprint.md).
2. **Включение 17-го core-пакета `axioma_agentools` и синхронное обновление обеих матриц графа (`DF-23`, `C-24`):**
   - неотслеживаемый прототип `erp-sdk/packages/agentools_bridge` удаляется; взамен в `erp-sdk/packages/axioma_agentools` вводится канонический промышленный мост уровня **L3 (`213/213` векторов `spec/v1`)** поверх `package:agentools` + `package:agentools_mcp_dart` (`mcp_dart: ^2.4.4`, `MCP 2026-07-28`) и единого хранилища `axioma_data` (без второй БД, объединяя `ConfirmationService` `prepare -> edit -> approve -> commit`, саги `ScenarioRunner` и `IdempotencyCoordinator` с `cmd_receipt` в одной транзакции);
   - в одном атомарном PR обновляются: `const expectedCorePackages = 17;` в `tools/dep_graph_check/lib/dep_graph_check.dart`, рёбра `'axioma_agentools': {'axioma_core', 'axioma_data', 'axioma_authz', 'axioma_utils'}` (и `'axioma_mcp': {'axioma_core', 'axioma_agentools'}`) одновременно в `kAllowedDirect` (`dep_graph_check.dart`) и в `_direct` (`tools/axioma_lints/lib/src/dep_matrix.dart`), а также scope-маски `melos` в корневом `pubspec.yaml` (проверяемые `checkTaggedLanes()`).
3. **Защита табличного движка в `axioma_ui` (`DF-16`):** существующий `TrinaGridAdapter` (`axioma_ui/lib/catalog/adapters/grid_trina.dart`) сохраняет обратную совместимость публичного барреля `axioma_ui.dart`, но переводится внутрь двурежимного антикоррупционного фасада `AxDataGrid`:
   - режим `analyticalPivot` (ОСВ, Шахматка, Карточка счёта на `100 000+` строк) работает на собственном движке поверх официального `two_dimensional_scrollables` (`TableView`) с плоскими буферами `Int64List` / `Int32List` и ключевой пагинацией `ReportingPersistence`;
   - режим `editableSheet` (ввод табличных частей УПД и выписок `<= 5 000` строк) использует облегчённый вендоринг `trina_grid 2.4.0` (MIT) с физически вырезанными пакетами `pdf` и `shadcn_ui`;
   - в `tools/axioma_lints` добавляется 11-е SDK-правило `AxiomaNoDirectTrinaGrid`, запрещающее прямой импорт классов `Trina*` за пределами `axioma_ui/lib/catalog/adapters/`.
4. **Контроль семантического ABI (`dart_apitool` Gate):** в `contracts/axioma_cli` и CI-пайплайне активируется блокирующая проверка `dart_apitool` по всем **8 публичным контрактным пакетам** (`axioma_contracts`, `axioma_module_api`, `axioma_dev_runtime`, `axioma_cli`, `axioma_dev_sdk`, `axioma_ir`, `axioma_query_dsl`, `axioma_dev_mcp`): запрещено ломать обратную совместимость `N-1`, а сторонние модули обязаны использовать `extends` вместо `implements` на расширяемых базовых классах SDK.

### Real-Code Verification / Constraints
- Проверено по `plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md` (§2, строки 1072–1590):
  - `packages/axioma_ui/lib/axioma_ui.dart` экспортирует `catalog/adapters/grid_trina.dart show TrinaGridAdapter`;
  - `tools/axioma_lints/lib/main.dart` регистрирует 10 правил (`AxiomaNoDoubleMoney` .. `AxiomaDepMatrix`) через нативный `analysis_server_plugin: 0.3.23` (`analyzer: 14.4.0`), который защищается негативной фикстурой-канарейкой в `tools/axioma_lints_fixtures` (кластер `Premortem К1`);
  - `tools/dep_graph_check/lib/dep_graph_check.dart` (строка 1477) явно документирует: `/// Canonical core count; P1.10 owns any 16/17 change. const expectedCorePackages = 16;`.

### Rejected Alternatives
- **Оставление `agentools_bridge` вне проверки `dep_graph_check` или хранение двух параллельных систем подтверждений (`ConfirmationPackage` vs `agentools Proposal`):** отвергнуто — приводит к рассинхронизации протокола ИИ между `AiFina` и `FlexCRM`/`Edufy` и конфликту нативных библиотек `sqlite3`.
- **Обходные хаки в репозитории `aifina` поверх форкнутого `erp-sdk`:** отвергнуты — разрушают единое ядро для `AiFina` и `AiResto`.

### Affected Modules & Phases
- `erp-sdk/packages/axioma_agentools`, `erp-sdk/packages/axioma_mcp`, `erp-sdk/packages/axioma_assistant`, `erp-sdk/packages/axioma_ui`, `erp-sdk/tools/dep_graph_check`, `erp-sdk/tools/axioma_lints`, `erp-sdk/contracts/axioma_cli`.
- Фазы: `Phase 00` (полный пакет Upstream PR `UP-01 .. UP-07` до написания первой строчки доменного кода `aifina`), `Phase 08` (AI/MCP саги), `Phase 12` (`RegHub` SARIF + `dart_apitool` гейт).
