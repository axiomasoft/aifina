# Домен 10: Протокольное ядро ИИ `axioma_agentools` (L3), Stateless MCP `2026-07-28`, 5 AI-агентов учёта, Экосистемные швы и Маркетплейс `RegHub`

> **Статус спецификации:** `Frozen Wave 2 Domain Specification`
> **Нормативная база ADR:** [DECISIONS.md](../DECISIONS.md), [ADR-062..ADR-065](../decisions/09-studio-sdk-agentools-and-ai.md), [ADR-066..ADR-070](../decisions/10-ecosystem-reghub-verification-and-swarm.md), [ADR-001..ADR-008](../decisions/01-platform-stack-rust-and-3-contours.md).
> **Сквозные спецификации:** [S01 Паритет схем и RLS](../specs/S01-database-schema-parity-and-rls-matrix.md) ([DDL-00](../specs/ddl/00-conventions-types-triggers-and-rls-templates.md), [DDL-04](../specs/ddl/04-studio-ai-seams-and-configurations-tables.md)), [S02 Сквозные потоки](../specs/S02-e2e-accounting-tax-and-ecosystem-flows.md) ([Потоки 04](../specs/flows/04-marketplace-sellers-payroll-zup-and-ecosystem-seams.md)), [S03 Контракты](../specs/S03-contracts-rest-wire-mcp-atcp-and-finbridge.md) ([Контракты 02](../specs/contracts/02-ecosystem-seams-finbridge-flexcrm-airesto-agelto.md), [Контракты 04](../specs/contracts/04-stateless-mcp-2026-07-28-and-agentools-catalog.md)), [S04 Доступ и лицензирование](../specs/S04-access-personas-sod-and-3plane-licensing.md) ([Матрица прав](../specs/access/01-abilities-roles-and-active-persona-matrix.md)), [S05 Верификация и Upstream PRs](../specs/S05-formal-invariants-golden-tax-and-upstream-prs.md) ([Инварианты](../specs/safety/01-formal-accounting-and-tax-invariants.md), [Golden и XSD/КС](../specs/safety/02-statutory-golden-vectors-and-xsd-ks-harness.md), [Upstream PRs](../specs/safety/03-upstream-packages-pr-blueprint.md)).

---

## §1. Владение модулей и единый вычислительный полигон (`ADR-062..070`)

Домен объединяет протокольный мотор ИИ `L3`, пять автономных ко-пилотов учёта, межсистемные мосты экосистемы Axioma и маркетплейс конфигураций `RegHub` при соблюдении железной границы: **100% бухгалтерской, налоговой и авторизационной логики выполняется детерминированно в Dart (`erp-sdk` + доменные пакеты), LLM никогда не считает копейки в уме, а Rust изолирован как бездоменный вычислительный и песочный полигон** ([ADR-002](../decisions/01-platform-stack-rust-and-3-contours.md), [ADR-062](../decisions/09-studio-sdk-agentools-and-ai.md)).

### 1.1. Матрица владения пакетами, сервисами и полигоном Rust

| Пакет / Сервис | Физический путь и слой | Реальные и целевые классы / таблицы | Зона исключительной ответственности |
| :--- | :--- | :--- | :--- |
| **`packages/axioma_agentools`** (17-й ядровый пакет `erp-sdk`) | `erp-sdk/packages/axioma_agentools/` (`[UPSTREAM PR]`, `expectedCorePackages = 17` в `dep_graph_check.dart` и `dep_matrix.dart`; прототип `agentools_bridge` удаляется) | `AxiomaToolCoordinator` (`L3`), `AxiomaSqlEventStore`, `AxiomaSqlIdempotencyStore`, `AxiomaSqlConfirmationTokenStore`, `AxiomaPdpCommitAuthorizer`, `AxiomaDescriptorSynthesizer`, `AgtSchemaModule` (`agt_events`, `agt_idempotency_records`, `agt_confirmation_tokens`, `agt_scenario_runs`, `agt_autonomy_grants`) поверх `package:agentools` (`spec/v1`) и `axioma_data` | Двухфазные подтверждения `ConfirmationService`, идемпотентный `Lease Claim + Atomic Co-Commit` с `cmd_receipt`, саги `ScenarioRunner` (до 64 шагов), прохождение `213/213` векторов `L1–L3` и убийство `51/51` мутантов. |
| **`apps/aifina-server` MCP Endpoint + `axioma_mcp`** | `apps/aifina-server/` (`Relic ^2.0.1`, `POST /mcp/v1`) + `erp-sdk/packages/axioma_mcp` + `agentools_mcp_dart` (`mcp_dart ^2.4.4`) | `McpDartTransport`, `EmbeddedLoopbackMcpTransport` (Desktop), `AxiomaMcpServer`, `ForbiddenContextArgumentGuard`, `McpDiscoverSnapshot` | Безсессионный транспорт **Stateless Streamable HTTP MCP `2026-07-28`**, сверка зеркальных заголовков (`-32020`), OAuth 2.1 Resource Server, `server/discover` и MRTR `input_required`. |
| **`packages/aifina_copilots`** (`axioma_assistant` + AI-агенты учёта) | `packages/aifina_copilots/` (поверх `erp-sdk/packages/axioma_assistant` после удаления дублей `AssistantPendingActions` и `ConfirmationPackage`) | `ProgressiveDisclosureRouter`, `SafePageBuilder`, `AutopilotGateEvaluator` (`Tier 3`), `MonthCloseCoPilot` (`MC-01..MC-36`), `ScenarioSandboxEngine` (`EphemeralLedgerOverlay`), `CounterpartyRadar`, `UntrustedDocumentSanitizer`, `SpotlightingEncoder`, `FrozenPlanBounds`, `PiiScrubber`, `ExplanationAssembler` (`NumberSlot`) | 5 автономных AI-агентов учёта, срез `128 -> 8–15` тулов, 3-слойная защита от Prompt Injection (`isTainted`), потоковое маскирование ПДн и сборка `aifina-airgap-ai`. |
| **`packages/aifina_seams`** + отраслевые конфигурации | `packages/aifina_seams/` (`finbridge`, `crm-bridge`, `agelto-bridge`, `reghub-billing`), `apps/aifina-web-embed/`, `configurations/{conf-construction, conf-resto}` + `billium_contracts` (`'2026-10' \| '2026-12' \| '2027-01'`) | `FinBridgeIngressService`, `FinBridgePostingEngine`, `VatLotTracker` (`tax_vat_advance_lots`), `Account62ReconciliationService`, `FlexWireAuthGuard`, `<aifina-deal-invoices>`, `AttendanceSyncConsumer`, `CateringTaxMonitor`, `AcquiringReconciler`, `IgkTreasuryGuard`, `RegHubMoRBillingEngine` | Мосты с `Billium` (10 фактов, `economicContentSha256`, `76.АВ`, `98.01`, `Δ_62 === 0`), `FlexCRM` (У.Е. `ADVANCE_LOCK`, `Attendance`), стройкой (`46.02`, `62.ГУ`, `М-15`), `AiResto` (ст. 149 НК `<= 3 млрд ₽`), `Agelto` (`55.ИГК`) и MoR-биллинг `RegHub`. |
| **`crates/aifina-rs`** (единый полигон Rust) | `crates/aifina-rs/{aifina-render, aifina-xml-xsd, aifina-crypto-gost, aifina-wasm-host, aifina-olap, aifina-ffi, aifina-sidecar}` (`Edition 2024`, `rustc 1.99.1`, `panic = "unwind"`) | `AifinaTypstWorld` (`Typst 0.15.1`), `AifinaRsXlsxWriter` (`StreamingOoxmlWriter`), `calamine =0.26.1`, `quick-xml 0.37`, чистый XSD-валидатор (`0%` КС в Rust), ГОСТ 34.10/34.11 + `CAdES-X`, `wasmtime` (`WASI 0.2`), Arrow 54.2 (`ipc`) / DuckDB сверка ОСВ | Парсинг таблиц и структурная валидация XML/XSD (`KsRuleAst` только в Dart), криптография УКЭП/МЧД, вёрстка `PDF/A-3u` и песочница WASM-плагинов `RegHub` через `@Native` FFI (`catch_unwind`) и Axum-sidecar (`CatchPanicLayer`); `0` плана счетов в Rust. |
| **`AgentHub`, `KnowKit`, `ControLLM`, `Loqum`** | Сервисы экосистемы Axioma (Cloud) и локальные контейнеры `deploy/airgap-ai-pack` (On-Prem Air-Gap) | `AgentHub` Rust sidecar: `Orchestrator`, `pamws`, `SmetaValidator` (`rust_decimal 1.36`), `BwrapProfile`; `KnowKit`: `Docling` `TableFormer`, `R0/R1/R2` + `R0SubstringGuard`; `ControLLM`: `ControLlmBillingModelTransport`; `Loqum`: `AsrProvider` | Маршрутизация моделей и ядерная песочница `bwrap`, структурный OCR первички, безгаллюцинационный юридический RAG, оконный биллинг токенов и речевой ввод/вывод. |

```mermaid
flowchart TB
    UI["Кокпит AXF / Голос Loqum / Внешние MCP-клиенты (POST /mcp/v1)"] --> DISC["ProgressiveDisclosureRouter (128 -> 8-15 тулов, PDP 2 мкс)"]
    DISC --> XPIA["Барьер XPIA: Spotlighting + FrozenPlanBounds + isTainted + PiiScrubber"]
    XPIA --> AG5["5 AI-агентов: Первичка OCR | Банк Tier 3 | Month-Close 36 | CFO What-If | KnowKit R0 + 54.1"]
    SIB["Экосистема: Billium FinBridge | FlexCRM | Стройка 46.02 | AiResto ст.149 | Agelto 55.ИГК"] --> SEAM["packages/aifina_seams"]
    AG5 & SEAM --> COORD["AxiomaToolCoordinator L3 (TX1 Lease + TX2 Atomic Co-Commit + cmd_receipt + ScenarioRunner)"]
    COORD --> RUST["crates/aifina-rs (WASI 0.2, calamine, XSD, Typst, ГОСТ) + AgentHub bwrap + RegHub Kill-Switch"]
```

---

## §2. Протокольный мотор `axioma_agentools` (`L3`), Stateless MCP `2026-07-28` и саги (`ADR-062..064`)

### 2.1. Ядро `axioma_agentools` (`213/213` векторов + `51/51` мутантов) и двухфазный `Atomic Co-Commit`

1. **Консолидация на единой БД `axioma_data` ([Upstream PRs](../specs/safety/03-upstream-packages-pr-blueprint.md)):**
   - Неотслеживаемый `erp-sdk/packages/agentools_bridge` (со второй базой `BridgeDatabase`, `sqlite3 ^2.9.0` и `_pendingToken` в памяти) и дублирующие очереди в `axioma_assistant` / `axioma_mcp` удаляются. Граф `tools/dep_graph_check` и `tools/axioma_lints` синхронно переводится на `expectedCorePackages = 17` с ребром `'axioma_agentools'`.
   - Схема `AgtSchemaModule` (`agt_events` с `JournalHashChain` и запретом `UPDATE/DELETE`, `agt_idempotency_records`, `agt_confirmation_tokens` строго с хешем **`SHA-256(server_pepper || raw_token)`** без хранения сырого токена, `agt_scenario_runs`, `agt_autonomy_grants`) работает поверх `SQLite 3 WAL STRICT` и `PostgreSQL 19 ENABLE + FORCE ROW LEVEL SECURITY`. В CI блокирующе исполняются **`213/213` векторов `conformance/sdks.json`**, **`51/51` мутантов `p6.2-admission`** и **`24` Dual-DB вектора**.
   - Генератор `AxiomaDescriptorSynthesizer` строит для всех сущностей и команд дескрипторы `^[a-z][a-z0-9]*(_[a-z0-9]+)+$` длиной **`<= 64` символов**, 4-строчное описание (`Purpose / Call when / Required arguments / Example`) и `DescriptorDigest` по `Rfc8785Jcs`.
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
            Note over Coord,Bus: "Единая ACID-транзакция TX2 в axioma_data (SQLite WAL / PG 19 FORCE RLS)"
            Coord->>Tok: "CAS UPDATE status='committed' WHERE token_hash=SHA256(pepper||raw) AND status='pending'"
            Coord->>Pdp: "Проверка PDP.can() + PeriodCloseService.isOpen + expected_revision + facts_hash"
            Coord->>Bus: "dispatchWithinTx -> Бизнес-проводки + cmd_receipt + agt_events + idem='completed'"
        end
        Bus-->>Client: "ToolExecutionResult (cmd_receipt_id, 0 рассинхрона при SIGKILL)"
    end
```

### 2.2. Stateless HTTP MCP `2026-07-28`, срез `128 -> 8–15` тулов, бюджеты, `editAndCommit` и саги

1. **Проводной стандарт `POST /mcp/v1` ([Контракты 04](../specs/contracts/04-stateless-mcp-2026-07-28-and-agentools-catalog.md)):**
   - Полный отказ от `Mcp-Session-Id` и `initialize` (`GET/DELETE /mcp -> 405`; в Desktop — внутрипроцессный `EmbeddedLoopbackMcpTransport`); обязательный RPC **`server/discover`** (`ttlMs: 300000`, `cacheScope: "private"`).
   - Зеркальная проверка заголовков `MCP-Protocol-Version`, `Mcp-Method` и `Mcp-Name` до диспетчеризации (расхождение -> HTTP `400`, код **`-32020 HeaderMismatch`**; чужая версия -> **`-32022`**).
   - **`ForbiddenContextArgumentGuard` (`AxiomaMcpBoundaryFreeArgs`):** запрет ключей `orgId`, `org_id`, `tenantId`, `actorId`, `activeRoleId`, `rlsContext`, `trusted` в `inputSchema`; идентичность берётся только из подписанного `X-Axioma-Context` (Ed25519 + JCS) или OAuth 2.1.
2. **Трёхступенчатое `Progressive Tool Disclosure` (`128 -> 8–15` тулов) и бюджеты `256 KiB / 1 MiB / 2 MiB`:**
   - *Ступень 0 (`~2 мкс`):* битовая маска `PDP.effectiveAbilities` + безусловное отсечение `ai_forbidden = true` (`INV-ASSIST-1`). *Ступень 1 (`< 1.5 мс`):* маршрут `AXF` + русские леммы + центроиды 8 доменов (`Qwen3-Embedding-0.6B`) -> `1..3` домена. *Ступень 2:* UTF-16BE срез из **8–15 тулов** (всегда включая 4 якоря: `analytics_semantic_query_describe`, `analytics_semantic_query_execute`, `tax_explain_calculation`, `sys_expand_tool_domain`) с JCS-хешами `_meta["com.axioma/schemaPin"]` и `catalogMerkleRoot`.
   - Верхние лимиты JCS UTF-8: **`256 KiB`** аргументы, **`1 MiB`** результат/ошибка, **`2 MiB`** событие `agt_events`. Табличные ответы режутся `SafePageBuilder` на **`768 KiB`** с HMAC keyset-курсором; тяжёлые файлы передаются по **Vaulter Claim-Check** ссылке `vault://sha256/{digest}` и выдаются как `mcp://axioma/exports/{id}`.
3. **Цикл `prepare -> edit -> approve -> commit` и компенсируемые саги `ScenarioRunner`:**
   - Раунд 1 пишущего тула вызывает `prepare()`, строит `StructuredDiffPreview` (поля, проводки Дт/Кт, НДС `22%/5%/7%`, строка `5б`, `expected_revision`, `facts_hash`) и возвращает `resultType: "input_required"` с AEAD `requestState`. На Раунде 2 при ручной правке реквизита главбухом метод **`editAndCommit()` за `< 10 мс` без вызова LLM** переводит `Proposal v1 -> superseded`, выпускает `Proposal v2` с записью диффа человека в `agt_events` и атомарно коммитит `TX2` под контролем **`AxiomaPdpCommitAuthorizer`** (при гонке TOCTOU -> `-32009 RevisionMismatch`).
   - Межсистемные (`PHP 8.6 <-> Dart 3.13`) и учётные саги `ScenarioRunner` (до `64` шагов, общий ключ `'agt_step_' + sha256Hex(Rfc8785Jcs(...))`) при откате никогда не делают `DELETE`, компенсируя проведённые операции **исключительно красным сторно `Ledger.reverse`** и статусом `voided_by_saga` с tombstone-квитанцией.

---

## §3. Пять автономных AI-агентов учёта, защита XPIA, `ControLLM` и Air-Gap AI Pack (`ADR-064..065`)

### 3.1. Пять автономных AI-агентов учёта (`0` арифметики в весах LLM)

1. **Потоковый OCR и разноска первички:** разбор XML УПД `5.03` / УКД `5.02` в `crates/aifina-xml-xsd` (строки `5`, `5а`, `5б`, РНПТ графы `11–14`), декодирование QR чеков ФФД 1.2 (**тег `1199`**: `11 -> 22%`, `12 -> 22/122`, `7..10 -> 5%/7%`) и структурный OCR сканов через `KnowKit Docling` (`TableFormer` с HSV-подавлением синих оттисков печатей `195°..265°` и проверкой `divRounded(qty * price) + vat == total` в `int64`) -> черновик `doc_draft_entry` со ссылкой на `Vaulter`.
2. **Автокатегоризация банка с `9` конъюнктивными гейтами автопилота `Tier 3`:** детерминированный `RuPaymentPurposeExtractor` (расчётный НДС `22/122`, `10/110`, `7/107`, `5/105`, КБК/УИН ЕНС) + изолированная `FORCE RLS` память тенанта `org_categorization_memory` (`FTS + pgvector halfvec(512)` RRF, `0` межтенантного графа). Автопроведение `Tier 3` (`AutopilotGateEvaluator` с включением в утренний `ToolPostHocReview`) требует одновременной истинности всех **9 гейтов**: (1) активный `StandingAuthorization` и действующие права автора в PDP; (2) `ai_forbidden == false`; (3) серия `consecutive_confirm_streak >= 5` без правок; (4) `amount_minor <= max_auto_minor` и `Z_MAD <= 3.0`; (5) косинусное сходство строк `>= 0.88` и цена единицы ниже лимита ОС ФСБУ 6/2020; (6) калиброванная вероятность `p_cal >= 0.96`; (7) копеечное схождение `int64` строк и НДС; (8) открытый период в `PeriodCloseService` и контрагент `GREEN`; (9) отсутствие дубликата первички.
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

1. **Три рубежа против XPIA (`INV-ASSIST-3`):** (1) `UntrustedDocumentSanitizer` вырезает скрытый текст PDF (`TextRenderMode == 3`, `opacity < 0.05`, `ΔE00 < 3.0`), BiDi и входной PUA, а `SpotlightingEncoder` изолирует данные одноразовым маркером `U+E100..U+E8FF` + CSPRNG `nonce`; (2) `FrozenPlanBounds` замораживает `writeTools` (только черновики) и `allowedPartyIds` **до** загрузки текста документа; (3) монотонная метка `session.isTainted = true` в `AxiomaToolCoordinator` блокирует модификацию реквизитов контрагентов и р/с, а потоковый `PiiScrubber` (`< 0.4 мс`, Ахо–Корасик + ИНН/СНИЛС/Лун) маскирует ПДн локально до отправки в облако (в базе ПДн защищены `PII Vault` с crypto-shredding ключей `30D / 5Y / 50Y`).
2. **Учёт токенов `ControLLM`:** декоратор `ControLlmBillingModelTransport` резервирует квоты (`Tariffler FiniteGrants`) скользящими окнами по **2 раунда** (`reserve_v2` -> `capture_v2` с разделением cached/uncached -> `release_v2`), при обрывах сверяется через `AssistantRecoveryReconciler` по `UUIDv5(planId, step)` и удерживает портфельный COGS через планировщик `AgentHub PAMWS` на уровне **`~186,71 ₽/орг/мес`** (`<= 250 ₽`).
3. **`Air-Gapped On-Prem Local AI Pack` (`aifina-airgap-ai`):** TUF/OCI-бандл с `PrivateNetwork=yes` и связью по `/run/aifina/llm.sock` (`SO_PEERCRED`): **`Ollama >= 0.17.4` / `vLLM`** (`Qwen3.5-4B` CPU, `9B` 16ГБ VRAM, `35B-A3B` 24–48ГБ VRAM + `Qwen3-Embedding` + `Qwen3-Reranker`) + голосовой контур **`Loqum`** (`faster-whisper large-v3-turbo` STT + `kokoro-ru` ONNX `RUAccent` TTS) + локальный **`Docling`**. Офлайн-лицензия `AxiomaOfflineLeaseToken` (`Ed25519 + JCS`) использует схему Шамира **`3-из-5`** аппаратных якорей в `GF(2^256 + 297)` для вывода `DEK_rag` в `mlock()` под `MonotonicClockGuard` с этической деградацией (`0` блокировок учёта при истечении подписки).

---

## §4. Межсистемные швы экосистемы Axioma (`ADR-066..069`)

Детальные проводные схемы и потоки зафиксированы в [Контракты 02](../specs/contracts/02-ecosystem-seams-finbridge-flexcrm-airesto-agelto.md) и [Потоки 04](../specs/flows/04-marketplace-sellers-payroll-zup-and-ecosystem-seams.md); внешние `UUIDv7` и `BIGINT` маппятся в 26-символьный `Ulid` через `ext_identity_link` ([ADR-004](../decisions/01-platform-stack-rust-and-3-contours.md)).

### 4.1. `(a)` `Billium <-> AiFina` (`FinBridge`: 10 фактов, `VatLotTracker` `76.АВ`, строка `5б`, РБП `98.01`, карантин и `Δ_62 === 0`)

Однонаправленный поток JCS-пакетов `billium.accounting.fact.v1` (`billium_contracts` `specRevision IN ('2026-10', '2026-12', '2027-01')`, `0` номеров счетов из `Billium`) принимается `FinBridgeIngressService` в `finbridge_inbox_fact` (`UNIQUE (org_id, source_fact_ref)` + хеш экономического содержания `economicContentSha256 = sha256(Rfc8785Jcs(envelope \ {cursorSeq, digest}))`):

| № | Факт `billium.accounting.fact.v1` | Проводки РСБУ и налоговые регистры РФ 2026+ |
| :--- | :--- | :--- |
| **1** | `payment.captured` (`cash_in`) | `Дт 51 (57.03) Кт 62.02`, авансовый НДС `Дт 76.АВ Кт 68.02` (`22/122`, `10/110`, `7/107`, `5/105`, Книга продаж **КВО `02`**), партия в `VatLotTracker`; КУДиР `+(minor - vat_adv)`. |
| **2** | `refund.succeeded` (`cash_out`) | `Дт 62.02 Кт 51 (57.03)`, вычет НДС с возвращённого аванса `Дт 68.02 Кт 76.АВ` (Книга покупок **КВО `22`**); сторно дохода КУДиР датой возврата. |
| **3** | `invoice.issued` (`receivable`) | Разовая реализация: `Дт 62.01 Кт 90.01.1`, `Дт 90.03 Кт 68.02` (`22%`, **КВО `01`/`26`**), заполнение в УПД `5.03` строк `5`, `5а` и обязательной **строки `5б` (номер и дата авансового СФ -> графа `11а` Книги продаж)**. Подписка РБП: `Дт 62.01 Кт 98.01`, **100% НДС сразу `Дт 98.01 Кт 68.02`**, ежемесячное признание `Дт 98.01 Кт 90.01.1` по дням в БУ и НУ (`gl_deferred_revenue_schedules`, `0` разниц ПБУ 18/02). |
| **4** | `credit_note.issued` (`receivable`) | УКД `5.02` на уменьшение строго по ставке исходной отгрузки `originalFactRef` (`20%` для 2025 г., `22%` для 2026+); в открытом периоде — сторно `90.01.1/90.03`, в `Hard Close` по ПБУ 22/2010 — `Дт 91.02 Кт 62.01` и `Дт 68.02 Кт 91.01`, Книга покупок текущего квартала **КВО `18`**. |
| **5** | `write_off.recorded` (`receivable`) | Списание безнадёжной ДЗ: `Дт 63 (91.02) Кт 62.01` + забалансовый учёт **`Дт 007`** на 5 лет (`0` вычета НДС). |
| **6** | `allocation.applied` (`noncash`) | Зачёт аванса **`Дт 62.02 Кт 62.01`** + вычет НДС `Дт 68.02 Кт 76.АВ` (**КВО `22`**, гр. `7а`). **`VatLotTracker` (`tax_vat_advance_lots`):** считает НДС от остатка партии `divRounded(rem_vat * alloc, rem_gross, halfUp)` со 100% списанием остатка на последнем зачёте (`76.АВ === 0` копеек). |
| **7** | `allocation.reversed` (`noncash`) | Отмена зачёта `Дт 62.02 Кт 62.01 = -minor` и восстановление авансового НДС `Дт 76.АВ Кт 68.02` (Книга продаж **КВО `21`**). |
| **8–10** | `exposure.{over_refund, over_capture, discrepancy}` | Изоляция расхождений шлюза: переплата возврата в претензии `Дт 76.02 Кт 62.02`; переплата списания к возврату `Дт 62.02 Кт 76.09` (со сторно излишнего `76.АВ`); техническая дельта на карантинном `76.19`. |

Повторная доставка того же `sourceFactRef` с новым `cursorSeq` при совпадении `economicContentSha256` возвращает идемпотентный `noopAlreadyApplied`; расхождение `economicContentSha256` при том же `sourceFactRef`, неизвестная схема (`v2`) или отсутствие `originalFactRef` паркуют запись в `finbridge_quarantine` (`quarantinedConflict` с кодом **`PAYLOAD_CONFLICT_SAME_FACT_REF`**) **без остановки курсора потока**, но блокируют `PeriodCloseService.hardClose()` до разбора и `ReplayQuarantinedFactsJob`. Ежедневная сверка `Account62ReconciliationPort` на едином `cursor_seq` требует строгих тождеств: `Billium_Open_AR - (GL_Dt_62_01 - GL_FX_Reval_62_01) === 0` и `Billium_Unapplied_Cash - GL_Kt_62_02 === 0`.

### 4.2. `(b)` `FlexCRM <-> AiFina`, `(c)` `conf-construction`, `(d)` `AiResto` и `(e)` `Agelto`

- **`(b)` Федеративный шов `FlexCRM <-> AiFina` (`ADR-067`):**
  - Контекст `X-Flex-Sibling-Token` (`Ed25519 + JCS`, `TTL = 60 с`, сверка `policy_epoch` с PDP -> `SET LOCAL` PG 19 `FORCE RLS`). Вкладка сделки рендерится из `apps/aifina-web-embed` Web Component **`<aifina-deal-invoices>`** (`GET /api/v1/seams/flexcrm/deals/{dealUuid}/invoices`, `0 МБ` WASM, `BigInt`; двухуровневый бюджет: **целевой `<= 20 KiB` Brotli / warm TTI `<= 50 мс`, жёсткий потолок CI `<= 25 KiB` (`25 600 B`) Brotli / Playwright cold TTI `<= 100 мс`**), полноэкранный учёт — `Flutter Web 3.47.3` (`dart2wasm + skwasm`, запрет `dart2js`). В `pinnedMcpTools()` CRM-ассистенту закрыты все пишущие бухгалтерские тулы (доступны только чтение оплат и 6 фасадов `aifina_federation_*` в черновики `Tier 1`).
  - Договоры в У.Е. (`TenantCommerce`): счёт с QR **ГОСТ Р 56042-2014 (`ST00012`)**; при приходе рублёвого аванса фиксируется неизменяемый снапшот **`snapshot_kind = 'ADVANCE_LOCK'`** в `tcom_order_fx_snapshots` (предоплаченная доля У.Е. никогда не переоценивается по ФСБУ 27/2021, ПБУ 3/2006 и п. 4 ст. 153 НК РФ; `%`-надбавка при постоплате идёт в суммовые разницы `91` без увеличения базы НДС `22%`). Пакеты `Attendance` (`attendance.payroll.batch.v1`) принимаются в режимах `SUMMARY_GL_POSTINGS` (M1) и `RAW_TIMESHEET_T13` (`conf-payroll-hr`, с защитой `is_sensitive = true`).
- **`(c)` Строительство `conf-construction` (`ADR-068`):**
  - Принимает события из `FlexCRM vert_construction` и `agenthub-ingest SmetaValidator` (**421/пр**). По переходящим договорам **ПБУ 2/2008** методом `COST_TO_COST` (строго по прямым расходам `20.01` без `10.08`/`60.02`/`003`) начисляет непредъявленную выручку **`Дт 46.02 Кт 90.01.1`**, отложенный НДС `Дт 90.03 Кт 76.Н` и разницы ПБУ 18/02 (`25%` ОНО `77` / ОНА `09`).
  - Подписание **КС-2 / КС-3** закрывает `46.02` и `76.Н -> 68.02`, выставляя УПД `5.03` **КВО `01` со 100% суммы КС-2 по ставке НДС `22%`** (у застройщика — `08.03`, промежуточные этапы — `46.01`). Гарантийные удержания 5–10% не уменьшают базу НДС и обособляются на **`62.ГУ` / `60.ГУ`** до `retainage_release_date`; генподрядный `%` проводится встречным УПД и взаимозачётом. Давальческое сырьё по накладной **`М-15`** учитывается у подрядчика за балансом **`003.01 -> 003.02`** (`0` НДС), у генподрядчика — на счёте **`10.07`**; механизмы `25` распределяются по машино-часам `ЭСМ-7`.
- **`(d)` Общепит `AiResto <-> AiFina` (`conf-resto`, `ADR-069`):**
  - Приём кассовых смен и двухступенчатый `AcquiringReconciler` на счёте **`57.03`** (`RRN/QRC_ID` или точный `Subset-Sum` смен за `[T-5d..T]`, учёт входного **НДС `22%` на комиссию карточного эквайринга** с 2026 г. по 425-ФЗ; в КУДиР УСН доход до вычета комиссии).
  - Монитор льготы **пп. 38 п. 3 ст. 149 НК РФ** (`CateringTaxMonitor`): (1) доход **`<= 3 млрд ₽`** (227-ФЗ), (2) доля услуг общепита **`>= 70%`**, (3) среднемесячная выплата по РСВ **`>=` региональной зарплаты Росстата ОКВЭД 56**; при пробое порога УСН `20 млн ₽` без льготы ст. 149 пушит дельту `.atcp` с закрытием смены в `23:59:55`. Списание фудкоста по взрыву рецептур ТТК (`resto.kitchen_consumption.v1`) и инвентаризационные описи кухни по **ФСБУ 28/2023** (счёт `94`).
- **`(e)` Госконтракты `Agelto <-> AiFina` (`44-ФЗ / 223-ФЗ`, `ADR-069`):**
  - Приём событий обеспечения заявок (`55.04` / `008`/`009`), заключения контракта и подписанного в **ЕИС** `Документа о приёмке` (УПД `5.03` с кодом **`ИГК`** в строке `8`). Сквозной разрез `ИГК` (`ext_field_def`) ведёт раздельный учёт партий `10/41` и прямых затрат `20.01` и автозаполняет поле `22` платёжек, а `IgkTreasuryGuard` **исключает целевые спецсчета `55.ИГК` из свободных денег `Free Cash` (`B_0`)** и блокирует в `CommandBus` нецелевые коммерческие выплаты.

---

## §5. Маркетплейс конфигураций `RegHub`: TUF, песочницы, Kill-Switch и MoR (`ADR-070`)

### 5.1. Публикация TUF Ed25519, песочницы `WASI 0.2` / `bwrap` и 4-барьерный Kill-Switch (`< 5 мс`)

1. **Модерация и офлайн-верификация TUF:** пакет `.axpkg` проходит `Stage A` (17 правил `axioma_lints`, `dart_apitool 0.23.2`, 8 осей `CompatGate` `D34`, `ZeroDowntimeSqlLint`, 2D-бюджет `AXF`) и `Stage B` (Security-аудит и сборка в `bwrap`), подписывается 4-ролевой цепочкой **TUF `Ed25519 + JCS`** (`2-из-3` офлайн HSM для `root.json` + `revocations.json`) и проверяется локально `TufVerifier` в Cloud, On-Prem и Air-Gap.
2. **Два изолированных контура исполнения (`0` общей памяти с Dart VM):**
   - `third_party_wasm` — расчётные плагины в **`crates/aifina-wasm-host`** (`wasmtime WASI 0.2`, память `<= 32–64 MiB`, `consume_fuel` + `epoch_interruption 10 мс`, `0` ФС и сокетов);
   - `third_party_isolated_proc` — драйверы по JSON-RPC stdio внутри **`bwrap --die-with-parent --new-session --unshare-all --unshare-net --cap-drop ALL --tmpfs /tmp --tmpfs /run`** (`--tmpfs /run` маскирует хостовые сокеты `docker.sock` и PostgreSQL; лимиты `cgroup v2` + `seccomp-bpf`; внешний HTTP строго через `Proxyma`).

```mermaid
flowchart LR
    REV["TUF security-revoked / Admin Toggle"] --> SNAP["KillSwitchSnapshot (< 5 мс в RAM, <= 1 с по кластеру)"]
    SNAP --> B1["Барьер 1 (Relic HTTP): 503 MODULE_DISABLED_BY_KILL_SWITCH"]
    SNAP --> B2["Барьер 2 (POST /mcp/v1): блок по заголовку Mcp-Name до парсинга JSON"]
    SNAP --> B3["Барьер 3 (CommandBus + PDP): policy_epoch++ (2 мкс) + Wasm Trap / SIGKILL bwrap + plg_* READ_ONLY"]
    SNAP --> B4["Барьер 4 (DurableJobStorage): статус PARKED_BY_KILL_SWITCH (attempt_count сохранён, 0 потерь в DLQ!)"]
```

### 5.2. Биллинг `RegHub = Merchant of Record` (`0%` до `1 млн ₽` по ИНН вендора / `15%` свыше)

`RegHub` выступает Агентом от своего имени и за счёт партнёра (гл. 52 ГК РФ), пробивая покупателю чек **ФФД 1.2** с агентскими тегами **`1222` (`АГЕНТ`)**, **`1224`** и **`1226` (ИНН вендора)** и выставляя вендору ежемесячный Отчёт агента + УПД `5.03` (НДС `22%` только с вознаграждения агента):
- Накопительный оборот `lifetime_net_gmv_minor` в `reghub_vendor_tax_profiles` считается строго по **ИНН вендора (`vendor_inn`)** под `SELECT ... FOR UPDATE` (защита от дробления аккаунтов): до **`1 000 000,00 ₽`** комиссия равна **`0%`**, свыше `1 000 000,00 ₽` — **`15%`** (пограничный платёж расщепляется по порогу в целых копейках).
- При возвратах покупателей действует **LIFO-размотка шкалы**: возврат в первую очередь уменьшает облагаемый `15%`-й транш оборота (сторнируя комиссию агента) и лишь после его исчерпания восстанавливает льготный лимит `0%`. Выплаты идут с 14-дневным `10%` holdback через ЮKassa Сплитование (ООО/ИП) и Т-Банк Мультирасчёты (самозанятые НПД — с обязательной повторной проверкой статуса и неаннулированности чека «Мой налог» в API ФНС перед раскрытием holdback).
