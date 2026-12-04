# 04. AI-Native Бухгалтерия, СКД 2.0, Двуликий UX и Платформа Конфигураций

> **Статус:** `Finalized Architecture (Session 2 — Locked in ADR-052..ADR-070)` — фиксирует замороженную архитектуру единого транзакционного ИИ-ядра `axioma_agentools` (`L3`, `213/213` векторов поверх `axioma_data`), протокола Stateless HTTP MCP `2026-07-28`, 5 автономных AI-агентов учёта, аналитического движка СКД 2.0 (`SemanticQuery` + `aifina-olap`), двуликого интерфейса `AXF v1` с защищённым гридом `AxDataGrid`, платформы расширяемости `AiFina Studio` + `axioma_dev_sdk 2.0` + `axioma_query_dsl` поверх `AxiomaIR v2.0`, а также экосистемных мостов (`Billium`, `FlexCRM`, `AiResto`, `Agelto`) и маркетплейса `RegHub`.
>
> **Детальные архитектурные решения (ADR):**
> - [`decisions/08-skd2-ux-and-1c-migration.md`](decisions/08-skd2-ux-and-1c-migration.md) (`ADR-052..ADR-057`) — СКД 2.0, двуликий `AXF v1`, фасад `AxDataGrid`, миграция из 1С (`AiFina_Extractor.epf` + `INV-MIG-3`) и UI-встраивание в `FlexCRM`.
> - [`decisions/09-studio-sdk-agentools-and-ai.md`](decisions/09-studio-sdk-agentools-and-ai.md) (`ADR-058..ADR-065`) — `AxiomaIR v2.0`, `axioma_dev_sdk 2.0`, `axioma_dev_mcp`, `axioma_query_dsl`, `AiFina Studio`, `axioma_agentools` L3, Stateless MCP `2026-07-28`, саги `ScenarioRunner`, 5 AI-агентов, XPIA-защита, `ControLLM` и Air-Gap Local AI Pack.
> - [`decisions/10-ecosystem-reghub-verification-and-swarm.md`](decisions/10-ecosystem-reghub-verification-and-swarm.md) (`ADR-066..ADR-070`) — швы `Billium`, `FlexCRM`, `conf-construction`, `AiResto`, `Agelto` (`44-ФЗ/223-ФЗ ИГК`) и маркетплейс `RegHub` с 4-барьерным Kill-Switch.

---

## 1. Единое транзакционное ядро `axioma_agentools` (L3), Stateless MCP `2026-07-28` и 5 автономных AI-агентов учёта (`ADR-062..ADR-065`)

Главная ошибка существующих «AI-обёрток над ERP» — попытка заставить LLM генерировать сырой SQL или складывать налоги в тексте ответа. В AiFina 2.0 вероятностные модели отделены от детерминированного математического ядра (`Money` в `int64`/`BigInt`, `axioma_tax` + `.atcp`, `CommandBus`) единым протокольным слоем **`erp-sdk/packages/axioma_agentools` (17-й ядровый пакет `erp-sdk`, уровень `L3`, `213/213` кросс-языковых векторов и `51/51` отвергнутых мутантов поверх `axioma_data` SQLite WAL STRICT + PostgreSQL 19 `ENABLE + FORCE ROW LEVEL SECURITY`)**:

- **Ликвидация дублирования (`ADR-062`):** неотслеживаемый L1-прототип `agentools_bridge` (со второй БД `BridgeDatabase` и ресторанными хардкодами), а также дублирующие `ConfirmationPackage` и `AssistantPendingActions` удалены; в `dep_graph_check` и `dep_matrix.dart` зафиксировано `expectedCorePackages = 17`. Сцепка с `CommandBus` (`cmd_receipt`) работает по двухтранзакционной схеме **`TX1 Lease Claim` (`INSERT ... ON CONFLICT DO SELECT FOR UPDATE` в PG 19) + `TX2 Atomic Co-Commit`** со строгим бездедлоковым порядком блокировок (`1. period FOR SHARE -> 2. placement/engagement epoch & grant FOR SHARE -> 3. limit CAS -> 4. token & lease_token CAS`).
- **Протокол Stateless HTTP MCP `2026-07-28` и Progressive Tool Disclosure (`ADR-063`):** транспорт `McpDartTransport` работает без серверных сессий и `initialize`, поддерживает `server/discover`, блокирует рассинхрон заголовков (`-32020 HeaderMismatch`), проверяет аргументы токен-граничным регулярным выражением **`forbiddenContextArgName`**, перекрёстно сверяет `annotations <-> _meta["dev.agentools/action"]` через `allOf` и требует маркировку происхождения каждого аргумента **`x-provenance`** (`mcp-tool-descriptor.v1.schema.json`). Трёхступенчатый роутер сужает каталог из **128 инструментов до 8–15 схем на ход**, соблюдает бюджеты `256 KiB / 1 MiB / 2 MiB` и реализует цикл **`prepare → edit → approve/reject → commit`** (`editAndCommit()` за `< 10 мс` без вызова LLM).
- **Компенсируемые саги `ScenarioRunner` (`ADR-064`):** декларативные сценарии до 64 шагов классифицируют шаги по **`stepSemantics: "compensable" | "pivot" | "retriable"`** (`compensationPeriodPolicy`) и используют строго append-only компенсации через **красное сторно (`Ledger.reverse`)** без `DELETE`.

### Пять автономных AI-агентов учёта и контуры безопасности:

| Контур ИИ | Уровень автономии | Функциональность в продукте | Детерминированная верификация и защита |
|---|---|---|---|
| **1. Continuous Bank, EDO & OCR Categorizer** | **Tier 1** (Draft) → **Tier 3** (Standing Pre-Auth) | Бесплатный парсинг XML УПД `5.03` (строка `5б`), УКД `5.02`, QR чеков ФФД 1.2 (тег `1199`: НДС `22%`/`5%`/`7%`) и сканов (`KnowKit Docling` с подавлением синих печатей); эпизодическая память организации `org_categorization_memory` (`halfvec(512)` RRF) | **9 конъюнктивных гейтов автопилота Tier 3** (`AutopilotGateEvaluator`: грант, `ai_forbidden == false`, серия `>= 5` подтверждений, `Z_MAD <= 3.0`, защита от CAPEX ФСБУ 6, `p_cal >= 0.96`, `0` расхождений копеек, открытый период + `GREEN` контрагент, `0` дублей) |
| **2. AI Month-Close Co-Pilot («Ревизор закрытия»)** | **Tier 0 → Tier 2** (Пакетный коммит) | Параллельный прогон **36 детерминированных проверок `MC-01..MC-36`** (`0` токенов LLM): краснота счетов, зависшие `57.01/57.03`, незачтённые авансы `60/62`, `76.АВ/76.ВА`, запрет вычета `19` на УСН `5%/7%`, лимиты УСН `20М/272.5М/490.5М`, КУДиР 15%, ПБУ 18/02 `25%`, ФСБУ 4/6/25/28 и P&L Flux `>= 30%` | Свёртка по DAG первопричин, интерактивное превью **«ОСВ до / ОСВ после»** и единый пакет черновиков перед `PeriodCloseService` |
| **3. AI CFO Narrator & What-If Engine** | **Tier 0** (Read-Only / In-Memory) | Ответы собственнику человеческим языком, преамбулы `narrative` и моделирование «Что если» (`ScenarioSandboxEngine`: найм с ЕПБ `2.979М` и МСП `15%`, эластичность цен, лизинг ФСБУ 25 и параллельное сравнение ОСНО vs УСН 5/7/22% vs АУСН 8/20%) | Все числа — строго типизированные слоты `NumberSlot` (`{{metric_ref:...}}` + `ZeroRawNumberValidator`) со сквозным drill-down; `What-If` работает на Copy-on-Write снимке в RAM (`0` записей в БД) |
| **4. Юридический RAG (`KnowKit R0/R1/R2`)** | **Tier 0** (Read-Only) | Консультации бухгалтера по НК РФ (425-ФЗ, 228-ФЗ), ФСБУ и письмам Минфина/ФНС на конкретную дату операции | Битемпоральный срез `[valid_from, valid_to)`, граф отсылок `legal_cross_ref_edges` и посимвольный страж цитат `R0SubstringGuard` (жёсткий `abstain` при скоре `< 0.72` или несовпадении с эталоном `R0`) |
| **5. Контрагент-Радар (ст. 54.1 НК РФ)** | **Tier 0** (Read-Only + Архив) | Автоматическая проверка по ЕГРЮЛ, «Прозрачному бизнесу», блокировкам ст. 76 НК РФ, ЕФРСБ, КАД Арбитр, ФССП, РНП и МВД через `Proxyma` | Детерминированный светофор `GREEN (>= 75) / YELLOW / RED (Hard Veto)` + архивация подписанного Ed25519 досье `DueDiligenceDossier` в `Vaulter` на 5 лет |

- **Трёхслойная защита от Prompt Injection, `ControLLM` и Air-Gapped On-Prem AI Pack (`ADR-065`):**
  1. *Защита от инъекций (`Two-Session Taint Airlock`) и 152-ФЗ:* `UntrustedDocumentSanitizer` + `SpotlightingEncoder` (`U+E100..U+E8FF`) → заморозка `FrozenPlanBounds` **до** чтения документа → двухсессионный шлюз `agt_taint_envelope` (безтуловая сессия извлечения `S_extract` изолирована от чистой сессии `S_verify` с `x-provenance: server_resolved`) + `ai_forbidden = true` на платежи + `PiiScrubber` (`< 0.4 мс`, **`k >= 3` и доля `<= 50%`** на счёте `70`, 6-табличный `PII Vault`).
  2. *Аварийно-безопасный биллинг `ControLLM`:* двухфазный скользящий резерв окнами по 2 раунда с `lease_ttl` (**`RESERVE -> SETTLE | EXPIRE_RELEASE`**) и сверкой `UUIDv5(planId, step)` (`~186,71 ₽/орг/мес` COGS).
  3. *Автономный `Air-Gapped On-Prem Local AI Pack` (`aifina-airgap-ai`):* полностью изолированный стек (`PrivateNetwork=yes`, Unix-сокет `/run/aifina/llm.sock`) на базе `Ollama`/`vLLM` **`Qwen3.5` (`4B / 9B / 35B-A3B`)** + `Qwen3-Embedding` + голосовой **`Loqum`** (`faster-whisper` STT + `kokoro-ru` ONNX с `RUAccent` / `Piper` / `Qwen3-TTS`) + локальный **`KnowKit Docling`**, защищённый единым конвертом **`AxiomaOfflineLeaseToken` (`Ed25519 + JCS`)** со схемой Шамира `(K=3, N=5)` и этической деградацией `Valid → Grace (7d) → Deterministic` (100% доступности учёта навсегда).

---

## 2. СКД 2.0 (`SemanticQuery` + `aifina-olap`) и Двуликий UX (`AXF v1` + `AxDataGrid`) (`ADR-052..ADR-054`)

1. **Аналитическое сердце СКД 2.0 (`ADR-052`):**
   - Единый контракт `SemanticQuery {describe, validate, run}` обслуживает как управленческие отчёты (ДДС прямой и косвенный, P&L с факторным разложением, Управленческий баланс, Бюджеты, Aging ДЗ/КЗ), так и полный комплект регламентированных ведомостей (ОСВ общая и по счёту с произвольной глубиной субконто, Карточка счёта, Шахматка, Книги продаж и покупок, КУДиР, БФО по ФСБУ 4/2023).
   - Высокая скорость на миллионах проводок обеспечивается инкрементальными таблицами `rpt_rollup` на PostgreSQL 19 / SQLite 3 и нативным колоночным швом `crates/aifina-olap` (Arrow / Parquet / DuckDB / ClickHouse для крупных холдингов), при строгом соблюдении `INV-DRILL-1` (`Цифра → Проводка → Документ → Скан/XML в Vaulter`) и `INV-SEM-2` (запрет тихого усечения итогов компании при ограниченных правах на ЦФО).
2. **Двуликий интерфейс без модального ада и фасад `AxDataGrid` (`ADR-053`, `ADR-054`):**
   - Декларативная оболочка `AXF v1` (4 зоны экрана, жёсткий 2D-бюджет навигации `<= 7±2` разделов, глубина `<= 2`, `0` модального стекинга, шторки `.slideOver()`) переключается в 1 клик между двумя активными персонами:

| Измерение UX | Персона «Собственник / СЕО» (`comfortable / touch`) | Персона «Главбух / Аутсорсер» (`dense / keyboard-first`) |
|---|---|---|
| **Домашний экран (`<= 10 сек`)** | Свободные деньги `B_0` (за вычетом резервов и спецсчетов `ИГК`), прогноз разрывов 30/90 дн., чистая прибыль, налоговый резерв ЕНС к 25/28 числу, согласование заявок | Очереди неразнесённого банка, входящих УПД `5.03`/OCR, календарь ФНС/СФР, светофор 36 проверок закрытия месяца и мультиклиентский радар бухфирмы (до 500 баз) |
| **Терминология** | Человеческий язык бизнеса (`0` слов «дебет», «кредит», «субконто 62.02») | План счетов `01..99` + `001..011`, Дт/Кт, Субконто, НУ/ПР/ВР, КВО НДС, Сторно, УКД |
| **Журналы и табличный движок** | Карточки метрик с чипами `{{metric_ref:...}}` и графиками `fl_chart` | Антикоррупционный фасад **`AxDataGrid`** (очищенный вендоринг `trina_grid` + колоночный буфер `Int64List`, `100 000+` строк 60 fps, `AxStickyTotalsSpec`, TSV копипаст в Excel/Univer, `Ins/F2/F9/Ctrl+K`, split-view со сканом) |

---

## 3. Убийца Конфигуратора и псевдо-SQL 1С: `AiFina Studio` + `axioma_dev_sdk 2.0` + `axioma_query_dsl` (`ADR-058..ADR-061`)

```mermaid
flowchart LR
    STUDIO["AiFina Studio (Visual + StudioVibeAgent + OverlaySandbox is_sandbox=1)"]
    IR["AxiomaIR v2.0 + IrKeyLedger (UUIDv7) + StudioAstPatcher"]
    SDK["axioma_dev_sdk 2.0 (Dart ^3.13.0) + axioma_dev_mcp (4 ресурса, 10 тулов)"]
    QDSL["axioma_query_dsl -> AxiomaQueryCompiler (.balances / .asOfEach / .withChildAggregates)"]
    STORE["Zero-DDL cst_* (GIN + CONCURRENTLY) -> 3-фазный Promote to Module plg_*"]

    STUDIO <--> IR <--> SDK
    STUDIO & SDK --> QDSL
    IR --> STORE
```

1. **Двунаправленное ядро `AxiomaIR v2.0` и изолированные WASM-хуки (`ADR-058`):** декларативное дерево сущностей, форм и отчётов синхронизируется между `AiFina Studio` и Git через `IrKeyLedger` (`ir_keys.json` с неизменяемым `kind`, `irKeyLedgerClosure`, состояниями `active | dual_write_promoting | deprecated_readonly | retired_tombstone` и серверной аттестацией `publishGates.attestation`) и `StudioAstPatcher`. Горячо устанавливаемые хуки компилируются из **Rust (`wasm32-wasip2` + `wit-bindgen`)** в `module_hooks.wasm` (`axioma:hooks@2.0.0`, `<= 10M` инструкций, `<= 16 MiB`, `timeoutOutcome: INFRA_RETRYABLE`) и при любом сбое прерывают **всю транзакцию проведения целиком** (`0` частичного коммита без движений хука).
2. **Code-First `axioma_dev_sdk 2.0` и `axioma_dev_mcp` (`ADR-059`):** типизированные билдеры `AxiomaModuleBuilder`, `CatalogDef<T>`, `AccumulationRegisterDef`, `DocumentDef` + `PostingContributor` (с обязательным батчевым `prefetch` против N+1), `PageDef`, `FormBuilder`, `TableBuilder` и `ActionBuilder` заменяют ручные YAML-манифесты и автоматически синтезируют `CommandSpec`, миграции и 4-строчные MCP `ToolDescriptor`. Локальный сервер `axioma_dev_mcp` даёт IDE ровно **4 ресурса и 10 инструментов**, а `run_contract_tests` прогоняет быстрый цикл в памяти на `SQLite :memory:` (`< 500 мс`) и обязательный предрелизный гейт на `PostgreSQL 19 FORCE RLS`.
3. **Типизированный `axioma_query_dsl` взамен языка запросов 1С (`ADR-060`):** нативные учётные операторы `.balances()`, `.turnovers()`, `.asOf()` и коррелированный `.asOfEach()` компилируются `AxiomaQueryCompiler` в параметризованный SQL для PG 19 и SQLite 3 с автоматической защитой от удвоения сумм (`.withChildAggregates()` сворачивает ветки `1:N` в отдельные CTE до `JOIN`), вшитым `MandatorySecurityRewriter` на обе ноги проводок ГК и статическим гейтом индексов `QueryCostGuard`.
4. **Двухконтурное хранение `AiFina Studio` (`ADR-061`):** пользовательские сущности публикуются мгновенно без блокирующих `ALTER TABLE` в Zero-DDL таблицах `cst_*` (`GIN jsonb_path_ops` + фоновый `CREATE INDEX CONCURRENTLY` с `lock_timeout = '2s'`), проверяются в песочнице `is_sandbox = 1` и при росте переводятся в физические таблицы **`plg_<short>_<uid8>` (`<= 63` байт)** через персистентное состояние **`dual_write_promoting`** (`Expand → Batch Backfill → Atomic Cutover`).

---

## 4. Экосистемные мосты (`Billium`, `FlexCRM`, `AiResto`, `Agelto`) и Маркетплейс `RegHub` (`ADR-066..ADR-070`)

1. **`Billium ↔ AiFina` (`FinBridge`, `ADR-066`):** приём всех **10 видов фактов `billium.accounting.fact.v1`** (строгий UTC-суффикс **`Z`** в `occurredAt`, нормализованный `economicContentSha256`, массив `settledAdvanceRefs` -> строка `5б` УПД `5.03` / гр. `11а`), разделение `62.02` и `62.01`, `VatLotTracker` (`76.АВ`), подписки через **`98.01`**, карантин `QuarantinedFactRecord` и сверка счёта `62` (`Δ === 0`).
2. **`FlexCRM ↔ AiFina` и конфигурация `conf-construction` (`ADR-067`, `ADR-068`):** двухрежимное монтирование UI (`<aifina-deal-invoices>` `<= 25 KiB / 100 ms` + полноэкранный `Flutter Web skwasm`) под защитой **`X-Flex-Sibling-Token`** (раздельные `crm_policy_epoch` и `aifina_epoch_min`, кластерная таблица **`auth_jti_seen`**, `ext_identity_alias` на `party.merged.v1`), снапшоты У.Е. `ADVANCE_LOCK`, приём ЗП из `Attendance` и строительный учёт **ПБУ 2/2008** (темпоральный `con_contract`, резерв остаточного убытка п. 22 через `CumulativeTargetPoster`, развёрнутые `46.02` vs `62.02` без междоговорного зачёта, момент НДС по приёмке КС-2/КС-3 + списание НЗП НУ `20.01`, статусы `62.ГУ` и давальческое сырьё `003`).
3. **`AiResto ↔ AiFina` и казначейский мост госконтрактов `Agelto` (`ADR-069`):** приём смен с массивом возвратов `refunds[]` и тегами ФФД 1.2 `1215/1216`, сверка эквайринга `57.03` (НДС `22%` на комиссию по 425-ФЗ), монитор льготы общепита ст. 149 НК РФ **по итогам `year - 1`** (`<= 3 млрд ₽`, `>= 70%`, РСВ `>=` Росстат ОКВЭД 56), фудкост ТТК и ФСБУ 28/2023; плюс мост **`Agelto` (`44-ФЗ / 223-ФЗ`)** со сквозным `ИГК`, исключением `55.ИГК` из `B_0` и детектором выписок **`IgkStatementComplianceDetector`** (`IGK_EXTERNAL_VIOLATION`).
4. **Маркетплейс `RegHub` и Kill-Switch с `plg_module_epoch` (`ADR-070`):** 3-OS матрица песочниц (`third_party_wasm` на Linux/Win/macOS vs **Linux-only** `bwrap` `fail-closed` на Win/macOS), TUF Ed25519 `.axpkg`, 4-барьерный Kill-Switch с ограждением **`plg_module_epoch`** в БД (`IdempotencyReplayProbe` до `KillSwitch`, `PARKED_BY_KILL_SWITCH` / `PARKED_IN_DOUBT`) и биллинг **Merchant of Record (`0%` до `1 млн ₽`, `15%` свыше, валовый НДС комиссии через `CumulativeTargetPoster`, УКД агента по LIFO `reghub_fee_layer`, резерв clawback и проверка чеков НПД)**.
