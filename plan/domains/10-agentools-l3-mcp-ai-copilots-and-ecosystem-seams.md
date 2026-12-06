# Домен 10: Протокольное ядро ИИ (`L3`), Stateless MCP `2026-07-28` (`rmcp`), 5 AI-агентов учёта, Экосистемные швы (`aifina-bridges`) и Маркетплейс `RegHub`

> **Статус спецификации:** `AiFina 2.0 Domain Specification` (синхронизировано с [00-ARCHITECTURE-OVERRIDE.md](../00-ARCHITECTURE-OVERRIDE.md), [Spec v2/01](../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md), [Spec v2/03](../specs/v2/03-studio-managed-forms-and-3level-sdk.md))
> **Нормативная база ADR:** [DECISIONS.md](../DECISIONS.md), [ADR-062..ADR-065](../decisions/09-studio-sdk-agentools-and-ai.md), [ADR-066..ADR-070](../decisions/10-ecosystem-reghub-verification-and-swarm.md), [ADR-001..ADR-008](../decisions/01-platform-stack-rust-and-3-contours.md).
> **Сквозные спецификации:** [S01 Паритет схем и RLS](../specs/S01-database-schema-parity-and-rls-matrix.md) ([DDL-00](../specs/ddl/00-conventions-types-triggers-and-rls-templates.md), [DDL-04](../specs/ddl/04-studio-ai-seams-and-configurations-tables.md)), [S02 Сквозные потоки](../specs/S02-e2e-accounting-tax-and-ecosystem-flows.md) ([Потоки 04](../specs/flows/04-marketplace-sellers-payroll-zup-and-ecosystem-seams.md)), [S03 Контракты](../specs/S03-contracts-rest-wire-mcp-atcp-and-finbridge.md) ([Контракты 02](../specs/contracts/02-ecosystem-seams-finbridge-flexcrm-airesto-agelto.md), [Контракты 04](../specs/contracts/04-stateless-mcp-2026-07-28-and-agentools-catalog.md)), [S04 Доступ и лицензирование](../specs/S04-access-personas-sod-and-3plane-licensing.md) ([Матрица прав](../specs/access/01-abilities-roles-and-active-persona-matrix.md)), [S05 Верификация и Upstream PRs](../specs/S05-formal-invariants-golden-tax-and-upstream-prs.md) ([Инварианты](../specs/safety/01-formal-accounting-and-tax-invariants.md), [Golden и XSD/КС](../specs/safety/02-statutory-golden-vectors-and-xsd-ks-harness.md), [Upstream PRs](../specs/safety/03-upstream-packages-pr-blueprint.md)).

---

## §1. Владение модулей в едином толстом Rust-ядре (`ADR-062..070`)

Домен объединяет протокольный мотор ИИ `L3`, пять автономных ко-пилотов учёта, межсистемные мосты экосистемы Axioma (`crates/aifina-bridges`) и маркетплейс конфигураций `RegHub` при соблюдении железной границы AiFina 2.0: **100% бухгалтерской, налоговой, авторизационной и серверной логики выполняется детерминированно в едином толстом Rust-ядре (`crates/aifina-rs/crates/aifina-*`, Edition 2024, `rustc >= 1.99.1`, `#![forbid(unsafe_code)]` в доменных крейтах, `0%` Dart-сервера и `0` runtime-зависимости от `../packages/erp-sdk`), LLM никогда не считает копейки в уме, а парсинг недоверенных файлов (`libxml2`, `calamine`) и сторонние плагины изолированы в `aifina-parser-sandbox` и `aifina-wasm-host`** ([00-ARCHITECTURE-OVERRIDE.md](../00-ARCHITECTURE-OVERRIDE.md), [Spec v2/01](../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md)).

### 1.1. Матрица владения крейтами, сервисами и песочницами

| Крейт / Сервис | Физический путь и слой | Целевые компоненты и таблицы | Зона исключительной ответственности |
| :--- | :--- | :--- | :--- |
| **Протокольное ядро L3 (`aifina-authz` + `aifina-store-{pg,sqlite}`)** | `crates/aifina-rs/crates/{aifina-authz, aifina-store-pg, aifina-store-sqlite}/` (Уровень 1 DAG; `0` `agentools_bridge` и `0` Dart `erp-sdk` в runtime) | `AxiomaToolCoordinator` (`L3`), `SqlEventStore`, `SqlIdempotencyStore`, `SqlConfirmationTokenStore`, `PdpCommitAuthorizer`, `DescriptorSynthesizer`, таблицы `agt_events`, `agt_idempotency_records`, `agt_confirmation_tokens`, `agt_scenario_runs`, `agt_autonomy_grants` | Двухфазные подтверждения `ConfirmationService`, идемпотентный `Lease Claim + Atomic Co-Commit` с `cmd_receipt`, саги `ScenarioRunner` (до 64 шагов), прохождение `213/213` векторов `L1–L3` и убийство `51/51` мутантов. |
| **`crates/aifina-api` MCP Endpoint (`rmcp >= 3.12.1`)** | `crates/aifina-rs/crates/{aifina-api, aifina-server}/` (`Axum 0.8` + **`rmcp >= 3.12.1`**, `default-features = false`, **строго без фичи `chrono`** — обход **RUSTSEC-2026-0543**, `POST /mcp/v1`) | `StreamableHttpMcpServer`, `EmbeddedLoopbackMcpTransport` (Desktop через `aifina-client-bridge`), `ForbiddenContextArgumentGuard`, `McpDiscoverSnapshot` | Безсессионный транспорт **Stateless Streamable HTTP MCP `2026-07-28`** (`405` на `GET/DELETE`), сверка зеркальных заголовков (`-32020`), OAuth 2.1 Resource Server, `server/discover` и MRTR `input_required`. |
| **AI-копилоты учёта (`aifina-api` + `aifina-authz` + `aifina-analytics`)** | `crates/aifina-rs/crates/{aifina-api, aifina-authz, aifina-analytics}/` | `ProgressiveDisclosureRouter`, `SafePageBuilder`, `AutopilotGateEvaluator` (`Tier 3`), `MonthCloseCoPilot` (`MC-01..MC-36`), `ScenarioSandboxEngine` (`EphemeralLedgerOverlay`), `CounterpartyRadar`, `UntrustedDocumentSanitizer`, `SpotlightingEncoder`, `FrozenPlanBounds`, `PiiScrubber`, `ExplanationAssembler` (`NumberSlot`) | 5 автономных AI-агентов учёта, срез `128 -> 8–15` тулов, 3-слойная защита от Prompt Injection (`isTainted`), потоковое маскирование ПДн и сборка `aifina-airgap-ai`. |
| **`crates/aifina-bridges` + `apps/aifina-web` + `configs/*`** | `crates/aifina-rs/crates/aifina-bridges/` (Уровень 7 DAG: `finbridge`, `crm-bridge`, `airesto-bridge`, `agelto-bridge`, `reghub-billing`), `apps/aifina-web/` (React 19 Web Component `<aifina-deal-invoices>`), `configs/{construction, resto}` + `billium_contracts` (`'2026-10' \| '2026-12' \| '2027-01'`) | `FinBridgeIngressService`, `FinBridgePostingEngine`, `VatLotTracker` (`tax_vat_advance_lots`), `Account62ReconciliationService`, `FlexWireAuthGuard`, `<aifina-deal-invoices>`, `AttendanceSyncConsumer`, `CateringTaxMonitor`, `AcquiringReconciler`, `IgkTreasuryGuard`, `RegHubMoRBillingEngine` | Мосты с `Billium` (10 фактов, `economicContentSha256`, `76.АВ`, `98.01`, `Δ_62 === 0`), `FlexCRM` (У.Е. `ADVANCE_LOCK`, `Attendance`, PHP↔Rust саги, React Web Component — `0` Flutter Web / `skwasm`), стройкой (`46.02`, `62.ГУ`, `М-15`), `AiResto` (ст. 149 НК `<= 3 млрд ₽`), `Agelto` (`55.ИГК`) и MoR-биллинг `RegHub`. |
| **Инфраструктурные адаптеры Rust (`Reuse First`)** | `crates/aifina-rs/crates/{aifina-render, aifina-xml-xsd, aifina-parser-sandbox, aifina-crypto-gost, aifina-wasm-host}` (`Edition 2024`, `rustc >= 1.99.1`, `0` `aifina-ffi`, `0` `aifina-sidecar` HTTP, `0` `DuckDB` на M1) | `Typst 0.15.1` + `lopdf` XMP + `veraPDF`, `rust_xlsxwriter >= 0.105`, `calamine >= 0.39.0` (закрывает **RUSTSEC-2026-0628**), `quick-xml >= 0.41.0` (закрывает **RUSTSEC-2026-0194**), `libxml2` (`<= 200 LOC` с `NONET`, `0` `DTD`/`NOENT` + shadow `uppsala >= 0.12.1`) в `aifina-parser-sandbox`, `CryptoProvider` (КриптоПро `libcades`/DSS + `cryptoki >= 0.12.1` + RustCrypto + OpenSSL 3.5 CI), `Wasmtime >= 49.0.3 / 51.x` (WASI 0.2 sync) | Безсетевой парсинг таблиц и XSD-валидация в `aifina-parser-sandbox` (`bwrap`/`sandbox-exec`/`JobObject`), сертифицированная криптография УКЭП/МЧД (`CryptoProvider`, `HumanActorProof`), вёрстка `PDF/A-2u/3u` и песочница WASM-плагинов `RegHub`; КС исполняются в `aifina-tax` через Google CEL (`packs/ru`). |
| **`AgentHub`, `KnowKit`, `ControLLM`, `Loqum`** | Сервисы экосистемы Axioma (Cloud) и локальные контейнеры `deploy/airgap-ai-pack` (On-Prem Air-Gap) | `AgentHub`: `Orchestrator`, `pamws`, `SmetaValidator`, `BwrapProfile`; `KnowKit`: `Docling` `TableFormer`, `R0/R1/R2` + `R0SubstringGuard`; `ControLLM`: `ControLlmBillingModelTransport`; `Loqum`: `AsrProvider` | Маршрутизация моделей и ядерная песочница `bwrap`, структурный OCR первички, безгаллюцинационный юридический RAG, оконный биллинг токенов и речевой ввод/вывод. |

```mermaid
flowchart TB
    UI["Управляемые формы 2.0 (Flutter Native / React 19) / Голос Loqum / MCP-клиенты (POST /mcp/v1)"] --> DISC["ProgressiveDisclosureRouter (128 -> 8-15 тулов, PDP <= 2 мкс)"]
    DISC --> XPIA["Барьер XPIA: Spotlighting + FrozenPlanBounds + isTainted + PiiScrubber"]
    XPIA --> AG5["5 AI-агентов: Первичка OCR | Банк Tier 3 | Month-Close 36 | CFO What-If | KnowKit R0 + 54.1"]
    SIB["Экосистема: Billium FinBridge | FlexCRM | Стройка 46.02 | AiResto ст.149 | Agelto 55.ИГК"] --> SEAM["crates/aifina-bridges + configs/{construction, resto}"]
    AG5 & SEAM --> COORD["AxiomaToolCoordinator L3 (TX1 Lease + TX2 Atomic Co-Commit + cmd_receipt + ScenarioRunner)"]
    COORD --> RUST["crates/aifina-{wasm-host, parser-sandbox, xml-xsd, render, crypto-gost} + RegHub Kill-Switch"]
```

---

## §2. Протокольное ядро L3, Stateless MCP `2026-07-28` (`rmcp`) и саги (`ADR-062..064`)

### 2.1. Единый транзакционный слой (`213/213` векторов + `51/51` мутантов) и двухфазный `Atomic Co-Commit`

1. **Консолидация на единых хранилищах `aifina-store-pg` и `aifina-store-sqlite`:**
   - Вся протокольная логика L3 и таблицы `agt_*` работают непосредственно в Rust Core поверх единого пула БД (`aifina-store-sqlite` — `rusqlite` + `sqlite3mc 2.7.1` на SQLite `>= 3.54 STRICT`, `aifina-store-pg` — `sqlx >= 0.9.1` + `TenantTx` + PostgreSQL 19 `ENABLE + FORCE ROW LEVEL SECURITY`), без раздельных БД-мостов и без дублирующих очередей в памяти.
   - Схема `agt_*` (`agt_events` с `JournalHashChain` и запретом `UPDATE/DELETE`, `agt_idempotency_records`, `agt_confirmation_tokens` строго с хешем **`SHA-256(server_pepper || raw_token)`** без хранения сырого токена, `agt_scenario_runs`, `agt_autonomy_grants`) верифицируется в CI на **`213/213` векторах `conformance/sdks.json`**, **`51/51` мутантах `p6.2-admission`** и **`24` Dual-DB векторах**.
   - Генератор `DescriptorSynthesizer` строит для всех сущностей и команд дескрипторы `^[a-z][a-z0-9]*(_[a-z0-9]+)+$` длиной **`<= 64` символов**, 4-строчное описание (`Purpose / Call when / Required arguments / Example`) и `DescriptorDigest` по каноническому **RFC 8785 JCS** (440 тест-векторов; `serde_jcs 0.1` запрещён).
2. **Сцепка `TX1 Lease Claim + TX2 Atomic Co-Commit` с `cmd_receipt`:**

```mermaid
sequenceDiagram
    autonumber
    participant Client as "UI / Stateless MCP Client"
    participant Coord as "AxiomaToolCoordinator (L3)"
    participant Idem as "agt_idempotency_records"
    participant Tok as "agt_confirmation_tokens"
    participant Pdp as "AxiomaPdpCommitAuthorizer"
    participant Bus as "CommandBus + cmd_receipt + fin_journal_entry"

    Client->>Coord: "commit / editAndCommit (proposalId, rawToken, idempotencyKey)"
    Coord->>Idem: "TX1 Lease Claim: INSERT ... ON CONFLICT DO SELECT FOR UPDATE RETURNING"
    alt Запись уже в статусе completed и совпадают args_fingerprint и descriptor_digest
        Idem-->>Client: "Детерминированный Replay сохранённого result_jcs без побочных эффектов"
    else Свежий захват лизинга in_progress
        rect rgb(235, 245, 255)
            Note over Coord,Bus: "Единая ACID-транзакция TX2 со строгим порядком блокировок (1. period FOR SHARE -> 2. epoch/grant FOR SHARE -> 3. limit CAS -> 4. token/lease CAS)"
            Coord->>Pdp: "FOR SHARE замки периода, placement_epoch, engagement_epoch и гранта + проверка PDP.can()"
            Coord->>Tok: "CAS UPDATE status='committed' WHERE token_hash=SHA256(pepper||raw) AND status='pending' + lease_token CAS"
            Coord->>Bus: "dispatchWithinTx -> Бизнес-проводки + cmd_receipt + agt_events + idem='completed'"
        end
        Bus-->>Client: "ToolExecutionResult (cmd_receipt_id, 0 рассинхрона при SIGKILL)"
    end
```

### 2.2. Stateless HTTP MCP `2026-07-28`, срез `128 -> 8–15` тулов, бюджеты, `editAndCommit` и саги

1. **Проводной стандарт `POST /mcp/v1` ([Контракты 04](../specs/contracts/04-stateless-mcp-2026-07-28-and-agentools-catalog.md)):**
   - Полный отказ от `Mcp-Session-Id` и `initialize` (`GET/DELETE /mcp -> 405`; в Desktop — внутрипроцессный `EmbeddedLoopbackMcpTransport`); обязательный RPC **`server/discover`** (`ttlMs: 300000`, `cacheScope: "private"`).
   - Зеркальная проверка заголовков `MCP-Protocol-Version`, `Mcp-Method` и `Mcp-Name` до диспетчеризации (расхождение -> HTTP `400`, код **`-32020 HeaderMismatch`**; чужая версия -> **`-32022`**).
   - **`ForbiddenContextArgumentGuard` (`mcp-tool-descriptor.v1.schema.json`):** токен-граничное регулярное выражение `forbiddenContextArgName` блокирует любые контекстные/RLS ключи (`org_id`, `tenantId`, `actorId`, `activeRole`, `placementEpoch`, `policyEpoch`, `rls*`, `impersonat*` в snake_case и camelCase без ложных срабатываний на `organic_traffic`/`subject_line`), схема `allOf` перекрёстно валидирует `annotations` (`readOnlyHint`, `destructiveHint`, `idempotentHint`) против `_meta["dev.agentools/action"]`, а каждый аргумент декларирует **`x-provenance`** (`server_resolved | optimistic_assertion | enum_closed | llm_free`). Идентичность берётся только из подписанного `X-Axioma-Context` (Ed25519 + JCS) или OAuth 2.1.
2. **Трёхступенчатое `Progressive Tool Disclosure` (`128 -> 8–15` тулов) и бюджеты `256 KiB / 1 MiB / 2 MiB`:**
   - *Ступень 0 (`~2 мкс`):* битовая маска `PDP.effectiveAbilities` + безусловное отсечение `ai_forbidden = true` (`INV-ASSIST-1`). *Ступень 1 (`< 1.5 мс`):* маршрут `AXF` + русские леммы + центроиды 8 доменов (`Qwen3-Embedding-0.6B`) -> `1..3` домена. *Ступень 2:* UTF-16BE срез из **8–15 тулов** (всегда включая 4 якоря: `analytics_semantic_query_describe`, `analytics_semantic_query_execute`, `tax_explain_calculation`, `sys_expand_tool_domain`) с JCS-хешами `_meta["com.axioma/schemaPin"]` и `catalogMerkleRoot`.
   - Верхние лимиты JCS UTF-8: **`256 KiB`** аргументы, **`1 MiB`** результат/ошибка, **`2 MiB`** событие `agt_events`. Табличные ответы режутся `SafePageBuilder` на **`768 KiB`** с HMAC keyset-курсором; тяжёлые файлы передаются по **Vaulter Claim-Check** ссылке `vault://sha256/{digest}` и выдаются как `mcp://axioma/exports/{id}`.
3. **Цикл `prepare -> edit -> approve -> commit` и компенсируемые саги `ScenarioRunner`:**
   - Раунд 1 пишущего тула вызывает `prepare()`, строит `StructuredDiffPreview` (поля, проводки Дт/Кт, НДС `22%/5%/7%`, строка `5б`, `expected_revision`, `facts_hash`) и возвращает `resultType: "input_required"` с AEAD `requestState`. На Раунде 2 при ручной правке реквизита главбухом метод **`editAndCommit()` за `< 10 мс` без вызова LLM** переводит `Proposal v1 -> superseded`, выпускает `Proposal v2` с записью диффа человека в `agt_events` и атомарно коммитит `TX2` под контролем **`AxiomaPdpCommitAuthorizer`** (при гонке TOCTOU -> `-32009 RevisionMismatch`).
   - Межсистемные (**`PHP 8.6 <-> Rust` в `crates/aifina-bridges`**) и учётные саги `ScenarioRunner` (до `64` шагов, общий ключ `'agt_step_' + sha256Hex(JCS(...))`) при откате никогда не делают `DELETE`, компенсируя проведённые операции **исключительно красным сторно `aifina-ledger` (`reverse_journal_entry`)** и статусом `voided_by_saga` с tombstone-квитанцией.

---

## §3. Пять автономных AI-агентов учёта, защита XPIA, `ControLLM` и Air-Gap AI Pack (`ADR-064..065`)

### 3.1. Пять автономных AI-агентов учёта (`0` арифметики в весах LLM)

1. **Потоковый OCR и разноска первички:** разбор XML УПД `5.03` / УКД `5.02` в `crates/aifina-xml-xsd` внутри `aifina-parser-sandbox` (строки `5`, `5а`, `5б`, РНПТ графы `11–14`), декодирование QR чеков ФФД 1.2 (**тег `1199`**: `11 -> 22%`, `12 -> 22/122`, `7..10 -> 5%/7%`) и структурный OCR сканов через `KnowKit Docling` (`TableFormer` с HSV-подавлением синих оттисков печатей `195°..265°` и проверкой `div_rounded(qty * price, RoundingMode::HalfUp) + vat == total` в `i64`/`i128`) -> черновик `doc_draft_entry` со ссылкой на `Vaulter`.
2. **Автокатегоризация банка с `9` конъюнктивными гейтами автопилота `Tier 3`:** детерминированный `RuPaymentPurposeExtractor` (расчётный НДС `22/122`, `10/110`, `7/107`, `5/105`, КБК/УИН ЕНС) + изолированная `FORCE RLS` память тенанта `org_categorization_memory` (`FTS + pgvector halfvec(512)` RRF, `0` межтенантного графа). Автопроведение `Tier 3` (`AutopilotGateEvaluator` с включением в утренний `ToolPostHocReview`) требует одновременной истинности всех **9 гейтов**: (1) активный `StandingAuthorization` и действующие права автора в PDP; (2) `ai_forbidden == false`; (3) серия `consecutive_confirm_streak >= 5` без правок; (4) `amount_minor <= max_auto_minor` и `Z_MAD <= 3.0`; (5) косинусное сходство строк `>= 0.88` и цена единицы ниже лимита ОС ФСБУ 6/2020; (6) калиброванная вероятность `p_cal >= 0.96`; (7) копеечное схождение `i64` строк и НДС; (8) открытый период в `PeriodCloseService` и контрагент `GREEN`; (9) отсутствие дубликата первички.
3. **`AI Month-Close Co-Pilot` (`36` детерминированных проверок + пояснительная записка):** параллельный прогон **`MC-01..MC-36` на `SemanticQuery` за `0` токенов LLM** по 4 блокам: *(а) ГК и Деньги* (`ΣДт==ΣКт`, краснота активных/пассивных счетов, зависшие `57.01 > 2 р.д.` / `57.03 > 5 дн.`, `000 == 0`, выписки == `51/52/55`, лимит кассы `50`); *(б) Расчёты* (незачтённые авансы `60/62`, сверка AP/AR/ЗУП с ГК, резерв `63`, авансы `>60 дн.`, подотчёт `71`, давность `>1095 дн.`); *(в) Налоги 2026+* (`76.АВ`/`76.ВА`, блок вычета счёта `19` на УСН `5%/7%`, Книги НДС == `68.02`, запрет ставки `20%` на отгрузках 2026+, лимиты УСН `20М / 272.5М / 490.5М ₽`, 3 условия КУДиР, база директора `>= МРОТ 27 093 ₽`, доля ОКВЭД `>= 70%` № 4125-р); *(г) Регламент РСБУ/ФСБУ* (ФСБУ 6/14/25/28/4, ПБУ 3/2006 без переоценки авансов, закрытие `20/25/26/44` и `90/91->99->84`, баланс ПБУ 18/02 `25%`, P&L Flux `>= 30%` MoM). Выдаёт топологическую таблицу «ОСВ до / ОСВ после», пакет `Proposal` исправлений и драфт пояснительной записки со слотами `NumberSlot`.
4. **`AI CFO What-If` симулятор налоговых режимов и кассовых разрывов:** работает в ОЗУ на Copy-on-Write слое **`EphemeralLedgerOverlay` (`0` записей в БД!)** шоками `HireStaffShock`, `PriceVolumeShock`, `LeaseCapexShock` и параллельной матрицей `TaxRegimeMatrixShock` (ОСНО `25%+22%` vs УСН `6%/15% + НДС 5%/7%/22%` vs АУСН `8%/20%` по `.atcp`). Все цифры подставляются через `ExplanationAssembler` (`NumberSlot`), а `ZeroRawNumberValidator` блокирует любые сырые числа от LLM (`INV-ASSIST-2`).
5. **Юридический RAG `KnowKit R0/R1/R2` + Светофор ст. 54.1 НК РФ (`CounterpartyRadar`):** хранение эталонного текста НПА с SHA-256 (`R0`), норм (`R1`) и структуры (`R2`), битемпоральный фильтр редакции + `legal_cross_ref_edges` + посимвольный **`R0SubstringGuard`** (`Qwen3-Reranker >= 0.72`, иначе `abstain`). Светофор ст. 54.1 НК опрашивает через `Proxyma` ЕГРЮЛ, ФНС, блокировки ст. 76 НК, ЕФРСБ, КАД, ФССП, РНП и МВД (`GREEN >= 75` / `YELLOW 40..74` / `RED < 40` или Hard Veto), сохраняя подписанное Ed25519 досье `DueDiligenceDossier` (`PDF/A` + JCS) в `Vaulter` на 5 лет.

### 3.2. Трёхслойная защита от Prompt Injection в первичке, `ControLLM` и `Air-Gapped Local AI Pack`

```mermaid
flowchart LR
    DOC["Входящий PDF / УПД / Счёт (UntrustedData)"]
    B2["Слой 2 (ДО чтения): FrozenPlanBounds (writeTools + allowedPartyIds из ИНН/р/с)"]
    B1["Слой 1: Санитизация скрытого PDF (dE00 < 3.0) + Spotlighting U+E100..U+E8FF + nonce"]
    SCR["Потоковый PiiScrubber (< 0.4 мс, суррогаты ПДн) + k-анонимность >= 3 на счёте 70"]
    MOD["Cloud AgentHub (ControLLM 2-round reserve) ИЛИ Air-Gap Qwen3 + Loqum + Docling"]
    B3["Слой 3: Монотонный isTainted = true (блок смены р/с и справочников) + ai_forbidden"]

    B2 --> B1
    DOC --> B1 --> SCR --> MOD --> B3
```

1. **Три рубежа против XPIA (`Two-Session Taint Airlock`, `INV-ASSIST-3`):** (1) `UntrustedDocumentSanitizer` вырезает скрытый текст PDF (`TextRenderMode == 3`, `opacity < 0.05`, `ΔE00 < 3.0`), BiDi и входной PUA, а `SpotlightingEncoder` изолирует данные маркером `U+E100..U+E8FF` + CSPRNG `nonce`; (2) `FrozenPlanBounds` замораживает `writeTools` и `allowedPartyIds` **до** чтения текста; (3) **двухсессионный шлюз `Two-Session Taint Airlock` (`agt_taint_envelope`)** изолирует разбор недоверенного входа в безтуловой сессии `S_extract` (`isTainted = true`, `tools = []`), а чистая сессия `S_verify` разрешает ID контрагентов и р/с строго на сервере (`x-provenance: "server_resolved"`), проверяет `optimistic_assertion` и блокирует платежи (`ai_forbidden = true`); потоковый `PiiScrubber` (`< 0.4 мс`) маскирует ПДн, строки счёта `70` защищены правилом **`k >= 3` и долей одного лица `<= 50%`**, а ПДн лежат в 6-табличном `PII Vault` (`ADR-013`).
2. **Аварийно-безопасный учёт токенов `ControLLM` (`RESERVE -> SETTLE | EXPIRE_RELEASE`):** декоратор `ControLlmBillingModelTransport` резервирует квоты скользящими окнами по **2 раунда** с `lease_ttl` (`RESERVE -> SETTLE | EXPIRE_RELEASE`), при обрывах освобождает зависший резерв по `UUIDv5(planId, step)` и удерживает портфельный COGS через `AgentHub PAMWS` на уровне **`~186,71 ₽/орг/мес`** (`<= 250 ₽`).
3. **`Air-Gapped On-Prem Local AI Pack` (`aifina-airgap-ai`):** TUF/OCI-бандл с `PrivateNetwork=yes` и связью по `/run/aifina/llm.sock` (`SO_PEERCRED`): **`Ollama >= 0.17.4` / `vLLM`** (`Qwen3.5-4B` CPU, `9B` 16ГБ VRAM, `35B-A3B` 24–48ГБ VRAM + `Qwen3-Embedding` + `Qwen3-Reranker`) + голосовой контур **`Loqum`** (`faster-whisper large-v3-turbo` STT + `kokoro-ru` ONNX `RUAccent` TTS) + локальный **`Docling`**. Офлайн-лицензия `AxiomaOfflineLeaseToken` (`Ed25519 + JCS`) использует схему Шамира **`3-из-5`** аппаратных якорей в `GF(2^256 + 297)` для вывода `DEK_rag` в `mlock()` под `MonotonicClockGuard` с этической деградацией (`0` блокировок учёта при истечении подписки).

---

## §4. Межсистемные швы экосистемы Axioma (`ADR-066..069`)

Детальные проводные схемы и потоки зафиксированы в [Контракты 02](../specs/contracts/02-ecosystem-seams-finbridge-flexcrm-airesto-agelto.md) и [Потоки 04](../specs/flows/04-marketplace-sellers-payroll-zup-and-ecosystem-seams.md); внешние `UUIDv7` и `BIGINT` маппятся в **Префиксный ULID** (`org_...`, `pty_...`, `doc_...`, `jrn_...`, `pay_...`) через `ext_identity_link` ([ADR-004](../decisions/01-platform-stack-rust-and-3-contours.md)).

### 4.1. `(a)` `Billium <-> AiFina` (`FinBridge`: 10 фактов, `VatLotTracker` `76.АВ`, строка `5б`, РБП `98.01`, карантин и `Δ_62 === 0`)

Однонаправленный поток JCS-пакетов `billium.accounting.fact.v1` (`finbridge-accounting-fact.v1.schema.json`, `specRevision IN ('2026-10', '2026-12', '2027-01')`, строгий UTC-суффикс **`Z`** в `occurredAt`, `0` номеров счетов из `Billium`) принимается `FinBridgeIngressService` в `finbridge_inbox_fact` (`UNIQUE (org_id, source_fact_ref)` + нормализованный хеш экономического содержания `economicContentSha256 = sha256(Rfc8785Jcs(projection))`, проекция по белому списку и Money в минорных единицах определены в S03.02 §2.2, а массив `settledAdvanceRefs` заполняет строку `5б` УПД 5.03 / графу `11а` Книги продаж):

| № | Факт `billium.accounting.fact.v1` | Проводки РСБУ и налоговые регистры РФ 2026+ |
| :--- | :--- | :--- |
| **1** | `payment.captured` (`cash_in`) | `Дт 51 (57.03) Кт 62.02`, авансовый НДС `Дт 76.АВ Кт 68.02` (`22/122`, `10/110`, `7/107`, `5/105`, Книга продаж **КВО `02`**), партия в `VatLotTracker`; КУДиР `+(minor - vat_adv)`. |
| **2** | `refund.succeeded` (`cash_out`) | `Дт 62.02 Кт 51 (57.03)`, вычет НДС с возвращённого аванса `Дт 68.02 Кт 76.АВ` (Книга покупок **КВО `22`**); сторно дохода КУДиР датой возврата. |
| **3** | `invoice.issued` (`receivable`) | Разовая реализация: `Дт 62.01 Кт 90.01.1`, `Дт 90.03 Кт 68.02` (`22%`, **КВО `01`/`26`**), заполнение в УПД `5.03` строк `5`, `5а` и обязательной **строки `5б` (номер и дата авансового СФ -> графа `11а` Книги продаж)**. Подписка РБП: `Дт 62.01 Кт 98.01`, **100% НДС сразу `Дт 98.01 Кт 68.02`**, ежемесячное признание `Дт 98.01 Кт 90.01.1` по дням в БУ и НУ (`gl_deferred_revenue_schedules`, `0` разниц ПБУ 18/02). |
| **4** | `credit_note.issued` (`receivable`) | УКД `5.02` на уменьшение строго по ставке исходной отгрузки `originalFactRef` (`20%` для 2025 г., `22%` для 2026+); в открытом периоде — сторно `90.01.1/90.03`, в `Hard Close` по ПБУ 22/2010 — `Дт 91.02 Кт 62.01` и `Дт 68.02 Кт 91.01`, Книга покупок текущего квартала **КВО `18`**. |
| **5** | `write_off.recorded` (`receivable`) | Списание безнадёжной ДЗ: `Дт 63 (91.02) Кт 62.01` + забалансовый учёт **`Дт 007`** на 5 лет (`0` вычета НДС). |
| **6** | `allocation.applied` (`noncash`) | Зачёт аванса **`Дт 62.02 Кт 62.01`** + вычет НДС `Дт 68.02 Кт 76.АВ` (**КВО `22`**, гр. `7а`). **`VatLotTracker` (`tax_vat_advance_lots`):** считает НДС от остатка партии `div_rounded(rem_vat * alloc, rem_gross, RoundingMode::HalfUp)` со 100% списанием остатка на последнем зачёте (`76.АВ === 0` копеек). |
| **7** | `allocation.reversed` (`noncash`) | Отмена зачёта `Дт 62.02 Кт 62.01 = -minor` и восстановление авансового НДС `Дт 76.АВ Кт 68.02` (Книга продаж **КВО `21`**). |
| **8–10** | `exposure.{over_refund, over_capture, discrepancy}` | Изоляция расхождений шлюза: переплата возврата в претензии `Дт 76.02 Кт 62.02`; переплата списания к возврату `Дт 62.02 Кт 76.09` (со сторно излишнего `76.АВ`); техническая дельта на карантинном `76.19`. |

Повторная доставка того же `sourceFactRef` с новым `cursorSeq` при совпадении `economicContentSha256` возвращает идемпотентный `noopAlreadyApplied`; расхождение `economicContentSha256` при том же `sourceFactRef`, неизвестная схема (`v2`) или отсутствие `originalFactRef` паркуют запись в `finbridge_quarantine` (`quarantinedConflict` с кодом **`PAYLOAD_CONFLICT_SAME_FACT_REF`**) **без остановки курсора потока**, но блокируют `PeriodCloseService.hardClose()` до разбора и `ReplayQuarantinedFactsJob`. Ежедневная сверка `Account62ReconciliationPort` на едином `cursor_seq` требует строгих тождеств: `Billium_Open_AR - (GL_Dt_62_01 - GL_FX_Reval_62_01) === 0` и `Billium_Unapplied_Cash - GL_Kt_62_02 === 0`.

### 4.2. `(b)` `FlexCRM <-> AiFina` (`aifina-bridges`), `(c)` `configs/construction`, `(d)` `AiResto` и `(e)` `Agelto`

- **`(b)` Федеративный шов `FlexCRM <-> AiFina` (`crates/aifina-bridges`, `ADR-067`):**
  - Контекст `X-Flex-Sibling-Token` (`Ed25519 + JCS`, `TTL = 45 с`, раздельные **`crm_policy_epoch`** и **`aifina_epoch_min`**, кластерная таблица анти-реплея **`auth_jti_seen`** взамен локального RAM-кэша, подписанный outbox, межсистемные саги **`PHP 8.6 <-> Rust`** и перенаправление дублей контрагентов `party.merged.v1` через **`ext_identity_alias`** без ломки FK Главной книги). Вкладка сделки рендерится как легковесный **React 19 Web Component `<aifina-deal-invoices>` из `apps/aifina-web`** (`tsc --strict`, `0 any`, `0 number` для денег, `<= 20 KiB` цель / `<= 25 KiB` потолок CI Brotli, cold TTI `<= 100 мс`), а полноэкранный браузерный учёт работает в **тонком `React 19 / TS` клиенте `apps/aifina-web`** (рендерер Управляемых форм 2.0 поверх `aifina-api` OpenAPI 3.1; **`0` Flutter Web / `0` `dart2wasm` / `0` `skwasm` / `0` `dart2js`**; Flutter `apps/aifina-client` используется исключительно для нативного Desktop/Mobile). В `pinnedMcpTools()` CRM-ассистенту закрыты все пишущие бухгалтерские тулы.
  - Договоры в У.Е. (`TenantCommerce`): счёт с QR **ГОСТ Р 56042-2014 (`ST00012`)**; снапшот **`snapshot_kind = 'ADVANCE_LOCK'`** фиксирует курс предоплаты, а при постоплате курсовая разница не меняет базу НДС продавца (п. 4 ст. 153 НК РФ). Пакеты `Attendance` принимаются в режимах `SUMMARY_GL_POSTINGS` и `RAW_TIMESHEET_T13`.
- **`(c)` Строительство `configs/construction` (`ADR-068`):**
  - Темпоральный реестр договоров и смет **`con_contract`** ведёт ожидаемую полную себестоимость `B`. По переходящим договорам **ПБУ 2/2008** методом `COST_TO_COST` (по прямым расходам `20.01`) начисляется непредъявленная выручка **`Дт 46.02 Кт 90.01.1`** (развёрнуто по каждому `(contract_id, stage_id)` **без взаимозачёта с авансами `62.02` других договоров!**), аналитический резерв `76.Н` (без СФ и Книги продаж до приёмки), резерв ожидаемого остаточного убытка п. 19/22 ПБУ 2/2008 через **`CumulativeTargetPoster`** (`max(0, B - R) * (1 - C / B)`, обнуляющийся при `100%` готовности) и ОНО/ОНА ПБУ 18/02 (`25%`).
  - Юридическая приёмка **КС-2 / КС-3** закрывает `46.02`, начисляет бюджетный НДС `68.02` (`22%` со `100%` суммы КС-2, КВО `01`) и пропорционально списывает налоговый НЗП `20.01` этапа. Гарантийные удержания `62.ГУ` / `60.ГУ` отслеживают статусы `HELD -> RELEASED | PRICE_REDUCED_UKD | OFFSET_DAMAGES` (разделяя уменьшение цены по УКД с корректировкой НДС и без-НДСный зачёт неустойки ст. 330 ГК РФ), а давальческое сырьё на **`003`** по `М-15` (поверх `crates/aifina-stock`, без зависимости от `configs/trade`) контролирует баланс прихода, списания в монтаж, выкупа в `10.01`, возврата заказчику и перерасхода.
- **`(d)` Общепит `AiResto <-> AiFina` (`configs/resto`, `ADR-069`):**
  - Приём кассовых смен с попозиционным массивом возвратов **`refunds[]`** и тегами ФФД 1.2 **`1215` / `1216`**, двухступенчатый `AcquiringReconciler` на счёте **`57.03`** (знаковое уравнение выплат, `CARRY_FORWARD` и учёт НДС `22%` на комиссию эквайринга по 425-ФЗ).
  - Монитор льготы **пп. 38 п. 3 ст. 149 НК РФ** (`CateringTaxMonitor`) оценивает 3 условия строго **по итогам предшествующего календарного года (`year - 1`)**: доход `<= 3 млрд ₽`, доля общепита `>= 70%` и среднемесячная выплата по РСВ `>=` региональной зарплаты Росстата ОКВЭД 56 за `year - 1`; списание фудкоста по ТТК и инвентаризация ФСБУ 28/2023.
- **`(e)` Госконтракты `Agelto <-> AiFina` (`44-ФЗ / 223-ФЗ`, `ADR-069`):**
  - Сквозной разрез `ИГК` на договорах, `55.ИГК`, партиях `10/41` и `20.01`, приёмка из ЕИС, исключение `55.ИГК` из `Free Cash B_0`, блокировка нецелевых заявок в `CommandBus` и **пост-фактум детектор банковских выписок `IgkStatementComplianceDetector`**, поднимающий инцидент **`IGK_EXTERNAL_VIOLATION`** при импорте любого списания с `55.ИГК` без совпадающего `ИГК` или разрешённой категории (`TAXES_ON_CONTRACT`, `PAYROLL_IGK`, `BANK_FEES`, `APPROVED_COOPERATION`).

---

## §5. Маркетплейс конфигураций `RegHub`: 3-OS матрица песочниц, `plg_module_epoch` Kill-Switch и MoR (`ADR-070`)

### 5.1. Публикация TUF Ed25519, матрица песочниц 3 ОС и Kill-Switch с `plg_module_epoch`

1. **Модерация и офлайн-верификация TUF:** пакет `.afpkg` проходит `Stage A` и `Stage B`, подписывается 4-ролевой цепочкой **TUF `Ed25519 + JCS`** (`2-из-3` офлайн HSM) и проверяется локально `TufVerifier` в Cloud, On-Prem и Air-Gap.
2. **Явная 3-OS матрица песочниц (`0` общей памяти с хостом `aifina-server` / `aifina-client`):**
   - `third_party_wasm` — расчётные плагины (Трек 2A) в **`crates/aifina-wasm-host`** (`Wasmtime >= 49.0.3 / 51.x`, WASI 0.2 sync, AOT `.cwasm`, `PoolingAllocationConfig`, память `<= 16 MiB` синхронный / до `64 MiB` пакетный, `consume_fuel <= 10M` + `epoch_interruption <= 15 мс`, `0` ФС и сокетов) — **идентично работает на Linux, Windows и macOS**;
   - `third_party_isolated_proc` — внешние драйверы внутри **`bwrap --die-with-parent --new-session --unshare-all --unshare-net --cap-drop ALL --tmpfs /tmp --tmpfs /run`** (`cgroup v2` + `seccomp-bpf`) — поддерживается **только на Linux (`Cloud SaaS` / `Linux On-Prem`)** и детерминированно отказывает `fail-closed` (`ERR_SANDBOX_OS_UNSUPPORTED`) на нативных десктопах Windows и macOS (для кроссплатформенных интеграций используется Трек 2B Out-of-Process Apps: OpenAPI 3.1 + Standard Webhooks + Circuit Breaker).
3. **Kill-Switch с барьером БД `plg_module_epoch` и `IdempotencyReplayProbe`:** middleware `IdempotencyReplayProbe` стоит **до** `KillSwitch` (возвращая сохранённый ответ уже закоммиченной операции при ретрае), а в БД таблица **`plg_module_epoch`** блокируется `FOR SHARE` внутри `CommandBus` (мгновенно отсекая отставшие ноды кластера) и переводит шаги `work_step_log` / `Outbox` в `PARKED_BY_KILL_SWITCH` / `PARKED_IN_DOUBT` без потери ретраев в DLQ.

```mermaid
flowchart LR
    REV["TUF security-revoked / Admin Toggle"] --> SNAP["KillSwitchSnapshot (< 5 мс RAM) + plg_module_epoch++ в БД"]
    SNAP --> B1["Барьер 1 (Axum HTTP aifina-api после IdempotencyReplayProbe): 503 MODULE_DISABLED"]
    SNAP --> B2["Барьер 2 (POST /mcp/v1 rmcp): блок по заголовку Mcp-Name до парсинга JSON"]
    SNAP --> B3["Барьер 3 (CommandBus FOR SHARE plg_module_epoch): Wasm Trap / SIGKILL bwrap + READ_ONLY"]
    SNAP --> B4["Барьер 4 (Outbox + work_step_log): PARKED_BY_KILL_SWITCH / PARKED_IN_DOUBT (0 DLQ)"]
```

### 5.2. Биллинг `RegHub = Merchant of Record` (`0%` до `1 млн ₽`, `15%` свыше, УКД агента и резерв clawback)

`RegHub` выступает Агентом от своего имени и за счёт партнёра (гл. 52 ГК РФ), пробивая покупателю чек **ФФД 1.2** (теги `1222`, `1224`, `1226` ИНН вендора):
- Накопительный оборот `lifetime_net_gmv_minor` считается по **ИНН вендора (`vendor_inn`)** под `SELECT ... FOR UPDATE`: до **`1 000 000,00 ₽`** комиссия **`0%`**, свыше — **`15%`** (валовая комиссия с НДС `22%` публикуется через `CumulativeTargetPoster` на `feeCumTarget`).
- При возвратах покупателей по слоям **`reghub_fee_layer`** действует **LIFO-размотка шкалы**: если возврат затрагивает прошлый закрытый квартал, `RegHub` автоматически выпускает **корректировочный счёт-фактуру / УКД `5.02` агента** на уменьшение вознаграждения (КВО `18`). При отрицательном балансе вендора после возврата формируется резерв удержания (`clawback_reserve_minor`) из будущих выплат, а перед раскрытием 14-дневного `10%` holdback самозанятым НПД по каждому заказу повторно проверяется неаннулированность чека «Мой налог» в API ФНС.
