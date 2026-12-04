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

- **Ликвидация дублирования (`ADR-062`):** неотслеживаемый L1-прототип `agentools_bridge` (со второй БД `BridgeDatabase` и ресторанными хардкодами), а также дублирующие `ConfirmationPackage` и `AssistantPendingActions` удалены; в `dep_graph_check` и `dep_matrix.dart` зафиксировано `expectedCorePackages = 17`. Сцепка с `CommandBus` (`cmd_receipt`) работает по двухтранзакционной схеме **`TX1 Lease Claim` (`INSERT ... ON CONFLICT DO SELECT FOR UPDATE` в PG 19) + `TX2 Atomic Co-Commit`** (атомарное CAS-погашение `SHA-256(pepper || raw_token)`, повторная проверка `AxiomaPdpCommitAuthorizer`, проводки и запись в `agt_events` внутри одной транзакции).
- **Протокол Stateless HTTP MCP `2026-07-28` и Progressive Tool Disclosure (`ADR-063`):** транспорт `McpDartTransport` работает без серверных сессий и `initialize`, поддерживает `server/discover`, блокирует рассинхрон заголовков `Mcp-Method`/`Mcp-Name` с телом JSON-RPC (`-32020 HeaderMismatch`) и запрещает передачу `org_id`/`actor_id` в аргументах (`ForbiddenContextArgumentGuard`). Трёхступенчатый роутер сужает полный каталог из **128 инструментов до 8–15 релевантных схем на ход** (`>= 97%` точности выбора), соблюдает байтовые бюджеты `256 KiB / 1 MiB / 2 MiB` (пагинатор `SafePageBuilder` `768 KiB` + ссылки Claim-Check `vault://sha256/{digest}` в `Vaulter`) и реализует двухфазный цикл **`prepare → edit → approve/reject → commit`**, где правка счёта или ставки НДС главбухом в карточке `StructuredDiffPreview` исполняется методом `editAndCommit()` за `< 10 мс` без повторного вызова LLM.
- **Компенсируемые саги `ScenarioRunner` (`ADR-064`):** декларативные линейные сценарии до 64 шагов (закрытие месяца, приём УПД `5.03`, миграция 1С, голосовой брифинг `Loqum` и кросс-рантаймовая сага `FlexCRM PHP 8.6 ↔ AiFina Dart 3.13`) используют единые JCS-ключи шагов и строго append-only компенсации через **красное сторно (`Ledger.reverse`)** без `DELETE`.

### Пять автономных AI-агентов учёта и контуры безопасности:

| Контур ИИ | Уровень автономии | Функциональность в продукте | Детерминированная верификация и защита |
|---|---|---|---|
| **1. Continuous Bank, EDO & OCR Categorizer** | **Tier 1** (Draft) → **Tier 3** (Standing Pre-Auth) | Бесплатный парсинг XML УПД `5.03` (строка `5б`), УКД `5.02`, QR чеков ФФД 1.2 (тег `1199`: НДС `22%`/`5%`/`7%`) и сканов (`KnowKit Docling` с подавлением синих печатей); эпизодическая память организации `org_categorization_memory` (`halfvec(512)` RRF) | **9 конъюнктивных гейтов автопилота Tier 3** (`AutopilotGateEvaluator`: грант, `ai_forbidden == false`, серия `>= 5` подтверждений, `Z_MAD <= 3.0`, защита от CAPEX ФСБУ 6, `p_cal >= 0.96`, `0` расхождений копеек, открытый период + `GREEN` контрагент, `0` дублей) |
| **2. AI Month-Close Co-Pilot («Ревизор закрытия»)** | **Tier 0 → Tier 2** (Пакетный коммит) | Параллельный прогон **36 детерминированных проверок `MC-01..MC-36`** (`0` токенов LLM): краснота счетов, зависшие `57.01/57.03`, незачтённые авансы `60/62`, `76.АВ/76.ВА`, запрет вычета `19` на УСН `5%/7%`, лимиты УСН `20М/272.5М/490.5М`, КУДиР 15%, ПБУ 18/02 `25%`, ФСБУ 4/6/25/28 и P&L Flux `>= 30%` | Свёртка по DAG первопричин, интерактивное превью **«ОСВ до / ОСВ после»** и единый пакет черновиков перед `PeriodCloseService` |
| **3. AI CFO Narrator & What-If Engine** | **Tier 0** (Read-Only / In-Memory) | Ответы собственнику человеческим языком, преамбулы `narrative` и моделирование «Что если» (`ScenarioSandboxEngine`: найм с ЕПБ `2.979М` и МСП `15%`, эластичность цен, лизинг ФСБУ 25 и параллельное сравнение ОСНО vs УСН 5/7/22% vs АУСН 8/20%) | Все числа — строго типизированные слоты `NumberSlot` (`{{metric_ref:...}}` + `ZeroRawNumberValidator`) со сквозным drill-down; `What-If` работает на Copy-on-Write снимке в RAM (`0` записей в БД) |
| **4. Юридический RAG (`KnowKit R0/R1/R2`)** | **Tier 0** (Read-Only) | Консультации бухгалтера по НК РФ (425-ФЗ, 228-ФЗ), ФСБУ и письмам Минфина/ФНС на конкретную дату операции | Битемпоральный срез `[valid_from, valid_to)`, граф отсылок `legal_cross_ref_edges` и посимвольный страж цитат `R0SubstringGuard` (жёсткий `abstain` при скоре `< 0.72` или несовпадении с эталоном `R0`) |
| **5. Контрагент-Радар (ст. 54.1 НК РФ)** | **Tier 0** (Read-Only + Архив) | Автоматическая проверка по ЕГРЮЛ, «Прозрачному бизнесу», блокировкам ст. 76 НК РФ, ЕФРСБ, КАД Арбитр, ФССП, РНП и МВД через `Proxyma` | Детерминированный светофор `GREEN (>= 75) / YELLOW / RED (Hard Veto)` + архивация подписанного Ed25519 досье `DueDiligenceDossier` в `Vaulter` на 5 лет |

- **Трёхслойная защита от Prompt Injection, `ControLLM` и Air-Gapped On-Prem AI Pack (`ADR-065`):**
  1. *Защита от инъекций в первичке и 152-ФЗ:* `UntrustedDocumentSanitizer` + пословный PUA-datamarking `SpotlightingEncoder` (`U+E100..U+E8FF`) → заморозка `FrozenPlanBounds` (`writeTools` + `allowedPartyIds`) **до** чтения текста документа → необратимый флаг `session.isTainted` (блокирующий смену банковских реквизитов) + `ai_forbidden = true` на платежи + потоковый `PiiScrubber` (`< 0.4 мс`, k-анонимность `>= 3` на счёте `70` и crypto-shredding в `PII Vault`).
  2. *Биллинг токенов `ControLLM`:* двухфазный скользящий резерв окнами по 2 раунда (`reserve_v2 → capture_v2 + release_v2`) с идемпотентной сверкой `UUIDv5(planId, step)` и удержанием портфельного COGS `~186,71 ₽/орг/мес` (`<= 250 ₽`).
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

1. **Двунаправленное ядро `AxiomaIR v2.0` и изолированные WASM-хуки (`ADR-058`):** декларативное дерево сущностей, форм и отчётов на 100% обратимо синхронизируется между браузерным `AiFina Studio` и Git-репозиторием через реестр `IrKeyLedger` (`ir_keys.json` на `UUIDv7`, безопасный перевод удаляемых ссылочных полей в `deprecated_readonly` по `cst_ref_edges`) и хирургический `StudioAstPatcher` в `axioma_cli`. Сложная программная логика компилируется в `module_hooks.wasm` (`<= 10M` инструкций, `<= 16 MiB`) и исполняется в `crates/aifina-wasm-host` (`WASI 0.2`) внутри SQL `SAVEPOINT`.
2. **Code-First `axioma_dev_sdk 2.0` и `axioma_dev_mcp` (`ADR-059`):** типизированные билдеры `AxiomaModuleBuilder`, `CatalogDef<T>`, `AccumulationRegisterDef`, `DocumentDef` + `PostingContributor` (с обязательным батчевым `prefetch` против N+1), `PageDef`, `FormBuilder`, `TableBuilder` и `ActionBuilder` заменяют ручные YAML-манифесты и автоматически синтезируют `CommandSpec`, миграции и 4-строчные MCP `ToolDescriptor`. Локальный сервер `axioma_dev_mcp` даёт IDE ровно **4 ресурса и 10 инструментов**, а `axioma test` прогоняет контрактный сьют модуля в памяти за `< 500 мс`.
3. **Типизированный `axioma_query_dsl` взамен языка запросов 1С (`ADR-060`):** нативные учётные операторы `.balances()`, `.turnovers()`, `.asOf()` и коррелированный `.asOfEach()` компилируются `AxiomaQueryCompiler` в параметризованный SQL для PG 19 и SQLite 3 с автоматической защитой от удвоения сумм (`.withChildAggregates()` сворачивает ветки `1:N` в отдельные CTE до `JOIN`), вшитым `MandatorySecurityRewriter` на обе ноги проводок ГК и статическим гейтом индексов `QueryCostGuard`.
4. **Двухконтурное хранение `AiFina Studio` (`ADR-061`):** пользовательские сущности публикуются мгновенно без блокирующих `ALTER TABLE` в Zero-DDL таблицах `cst_*` (нативные индексированные колонки + `GIN jsonb_path_ops` + фоновый `CREATE INDEX CONCURRENTLY` с `lock_timeout = '2s'`), проверяются в песочнице `is_sandbox = 1` с откатом ревизий за `< 10 мс` и при росте бесшовно переводятся в физические таблицы `plg_*` трёхфазным онлайн-конвейером `Expand → Batch Backfill → Atomic Cutover`.

---

## 4. Экосистемные мосты (`Billium`, `FlexCRM`, `AiResto`, `Agelto`) и Маркетплейс `RegHub` (`ADR-066..ADR-070`)

1. **`Billium ↔ AiFina` (`FinBridge`, `ADR-066`):** однонаправленный приём всех **10 видов фактов `billium.accounting.fact.v1`** (`Rfc8785Jcs`), разделение авансов `62.02` и начислений `62.01`, партионный учёт НДС с авансов `VatLotTracker` (`76.АВ`, строка `5б` УПД `5.03` и графа `11а`), равномерное признание годовых подписок через счёт **`98.01`**, закрытие УКД прошлых кварталов по ПБУ 22/2010 (КВО `18`), неблокирующий карантин `QuarantinedFactRecord` и ежедневная сверка сальдо счёта `62` (`Δ === 0`).
2. **`FlexCRM ↔ AiFina` и конфигурация `conf-construction` (`ADR-067`, `ADR-068`):** двухрежимное монтирование UI (Shadow DOM Web Component в сделке `aifina.deal.invoices` + полноэкранный `Flutter Web skwasm` в `aifina.nav.accounting`) под защитой короткоживущего Ed25519 токена **`X-Flex-Sibling-Token`** (`policy_epoch`), реестровая блокировка прямых мутаций учёта общим CRM-ботом (`pinnedMcpTools()`), иммутабельные снапшоты курса авансов У.Е. `ADVANCE_LOCK` в `TenantCommerce`, двухрежимный приём ЗП из `Attendance` и полный строительный учёт по **ПБУ 2/2008** (счёт `46.02` + ОНО/ОНА ПБУ 18/02 `25%`, КС-2/КС-3 с НДС `22%`, гарантийные удержания `62.ГУ`/`60.ГУ` и давальческое сырьё `М-15` на `003` и `10.07`).
3. **`AiResto ↔ AiFina` и казначейский мост госконтрактов `Agelto` (`ADR-069`):** приём смен `shift.closed` и чеков `payment.closed`, двухступенчатая сверка эквайринга `57.03` (с учётом НДС `22%` на комиссию эквайринга по 425-ФЗ), монитор льготы общепита ст. 149 НК РФ (`<= 3 млрд ₽`, доля `>= 70%`, РСВ `>=` Росстат ОКВЭД 56), списание фудкоста по ТТК и инвентаризация ФСБУ 28/2023; плюс интеграция с системой госзакупок **`Agelto` (`44-ФЗ / 223-ФЗ`)** со сквозным контролем кода **`ИГК`**, раздельным учётом затрат на `20.01`, приёмкой из ЕИС и жёстким исключением целевых спецсчетов `55.ИГК` из свободных денег `B_0`.
4. **Маркетплейс конфигураций `RegHub` и 4-барьерный Kill-Switch (`ADR-070`):** статическая AOT-компиляция 1st-party конфигураций под слотами `Tariffler` и полная out-of-process изоляция сторонних модулей в песочницах **`WASI 0.2` (`aifina-wasm-host`)** и **`bwrap --unshare-net --tmpfs /run`**, офлайн-проверка пакетов `.axpkg` по 4-ролевому **Ed25519 TUF**, мгновенный **4-барьерный Kill-Switch (`< 5 мс`)** с парковкой фоновых задач в `PARKED_BY_KILL_SWITCH` (без потерь в DLQ) и агентский биллинг **Merchant of Record (`0%` комиссии до `1 000 000 ₽` оборота по ИНН вендора и `15%` свыше с LIFO-размоткой возвратов и чеками ФФД 1.2 теги `1222/1226`)**.
