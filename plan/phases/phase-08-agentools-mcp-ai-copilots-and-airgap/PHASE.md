# Phase 08 — Stateless MCP `2026-07-28` (`rmcp`), `aifina-cli` + `aifina-dev-mcp`, 5 AI-Агентов учёта, Air-Gap AI и **M1 Core Gate**

> **Архитектурный оверрайд ([`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md)):** Вся фаза `Phase 08` реализована нативно в **Толстом `Unified Rust Core`** (`crates/aifina-api` с официальным `rmcp >= 3.12.1` без `chrono`, `crates/aifina-authz`, `crates/aifina-parties`, `crates/aifina-cli`, `crates/aifina-crypto-gost`, `crates/aifina-licensing`, `crates/aifina-ci`, `packs/ru`) + два ультра-тонких UI-рендерера (**Thin Flutter Native Desktop/Mobile** `apps/aifina-client` и **Thin React 19 / TS Web** `apps/aifina-web`, 0% бизнес-логики). `0%` серверного Dart, `0%` Flutter Web, `0` C11 FFI/HTTP-sidecar, `0` `DuckDB` на M1, `0` странового кода в Core-крейтах.

> **Профиль поставки:** завершающая фаза контура `M1 Core` (`--profile=m1-core`: задачи `P0.1 .. P8.7`, всего `65` карточек; входит также в `--profile=full`)
> **Репозиторий исполнения:** `/home/vostrikov/projects/aifina` (строгий режим `parallel = 1`, слияние кандидатов исключительно через `git merge --ff-only`)
> **Входной рубеж:** закрытая карточка `P7.8` (`Phase 07 GREEN`)
> **Выходной рубеж:** закрытая релизная карточка **`P8.7` (M1 Core Release Gate)** с **Mandatory Double Review** (`codex/gpt-6.2-astra (xhigh, -s read-only)` + `agy/gemini-4-neon-xhigh (:ro)` / `agy/gemini-4-carbon-medium (:ro)`) + вердикт `Phase GREEN Auditor` (`effort=xhigh`)
> **Первичные источники истины:** [`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md) · [`v2/01 Rust ERP SDK & Pins`](../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`v2/03 Studio 2.0 & AI-First AX`](../../specs/v2/03-studio-managed-forms-and-3level-sdk.md) · [`v2/04 Execution Sequence & JIT`](../../specs/v2/04-execution-sequence-and-jit-playbook.md) · [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](../../EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) · [`Домен 10`](../../domains/10-agentools-l3-mcp-ai-copilots-and-ecosystem-seams.md) · [`DDL-04 §2`](../../specs/ddl/04-studio-ai-seams-and-configurations-tables.md) · [`S03.04`](../../specs/contracts/04-stateless-mcp-2026-07-28-and-agentools-catalog.md) · [`S05.01..04`](../../specs/safety/01-formal-accounting-and-tax-invariants.md) · [`ADR-062..065`](../../decisions/09-studio-sdk-agentools-and-ai.md) · [`ADR-071..075`](../../decisions/10-ecosystem-reghub-verification-and-swarm.md)

---

## 1. Архитектурная цель и незыблемые инварианты фазы

Фаза `08` разворачивает безсессионный протокольный мотор ИИ нативно в **Rust** (`crates/aifina-api` + `crates/aifina-authz`), открывает защищённую точку `POST /mcp/v1` по стандарту **Stateless Streamable HTTP MCP `2026-07-28`** на официальном крейте **`rmcp >= 3.12.1`** (`default-features = false`, без `chrono` — обход **RUSTSEC-2026-0543**), поставляет единый Rust CLI **`crates/aifina-cli`** и локальный **`aifina-dev-mcp`** (ровно `12` компактных тулов `< 20` по [`v2/03 §5`](../../specs/v2/03-studio-managed-forms-and-3level-sdk.md)), вводит пять автономных ко-пилотов бухгалтерии и финансов при нуле вычислений копеек в весах языковой модели, комплектует автономную поставку **Air-Gapped On-Prem Local AI Pack** и венчает весь контур `M1 Core` сквозной квалификационной приёмкой **`P8.7`** (включая **`AiFina AgentBench`**, Rust + Thin Flutter Native + Thin React 19 E2E) на всех трёх контурах исполнения (`Standalone SQLite`, `Local Server On-Prem`, `Cloud Tiered PG 19`).

### Железные инварианты `Phase 08`
1. **Нулевая арифметика в LLM и запрет платежей/УКЭП для ИИ (`INV-ASSIST-1`, `INV-ASSIST-2`):** ни один ИИ-агент, внешний MCP-клиент или автопилот `Tier 3` физически не может подписать платёжное поручение в банк, контейнер ТКС или титул ЮЗЭДО (`ai_forbidden = true` отсекается в `aifina-authz` PDP за `2 мкс`, скрыт из `ProgressiveDisclosureRouter` и требует `HumanActorProof` в `aifina-ports`, `0` авто-списаний). Все денежные суммы строго `Money { minor: i64, currency: CurrencyCode }` (на JSON/JCS-швах `{"currency":"RUB","minor":"1250050"}`, `0` `f32`/`f64`/`double`/`number`); налоговые ставки — `RationalRate { num, den }` + явный `RoundingMode` (без `Default`); все числа в ответах LLM проходят через типизированный `NumberSlot` (`SemanticTrace` / `CalculationTrace`), а `ZeroRawNumberValidator` блокирует сырые числа из весов LLM.
2. **Безсессионный MCP `2026-07-28` (`rmcp`), 2-TX `Atomic Co-Commit` и `aifina-cli` + `aifina-dev-mcp` (`ADR-062`, `ADR-063`, `INV-ASSIST-5`, `v2/03 §5`):** сервер `aifina-api` (`Axum 0.8` + `rmcp >= 3.12.1`) не хранит `Mcp-Session-Id`, сверяет `MCP-Protocol-Version`, `Mcp-Method` и `Mcp-Name` до диспетчеризации (`-32020 HeaderMismatch`), отвергает контекстные аргументы в `ForbiddenContextArgumentGuard` (**Zero-Trust Context Injection** / `Boundary-Free Payload Law`), сжимает каталог `128 -> 8–15` тулов с 4 постоянными якорями и соблюдает бюджеты `256 KiB / 1 MiB / 2 MiB` + `Vaulter Claim-Check`. Ручная правка реквизита главбухом в `edit_and_commit()` завершается за `< 10 мс` без вызова LLM, а `TX1 Lease Claim + TX2 Atomic Co-Commit` (`sqlx 0.9 TenantTx` / `rusqlite`) атомарно связывает погашение хешированного токена `SHA-256(pepper || raw)`, проверку `PdpPeriodCommitAuthorizer`, проводку `CommandBus` (`cmd_receipt`) и запись WORM-события в `agt_events`. Крейт `crates/aifina-cli` реализует `aifina init/add/dev/check --json/test/replay/inspect/pack/publish/upgrade/mcp dev`, локальный `aifina-dev-mcp` (`12` тулов), `llms.txt`, `SKILL.md`, RFC 9727 `/.well-known/api-catalog` и RFC 9457 с полем `hint`.
3. **Обратимость саг, 9 гейтов `Tier 3`, 36 проверок закрытия и безгаллюцинационный правовой RAG (`INV-ASSIST-4`, `INV-ASSIST-6`, `INV-ASSIST-7`):** откат многошаговых саг `AccountingSagaOrchestrator` никогда не выполняет `DELETE`, компенсируя проводки исключительно красным сторно `aifina-ledger::reverse_journal_entry(StornoMode::RedNegative)`. Автопроведение банка `Tier 3` требует одновременной истинности всех `9` конъюнктивных гейтов в целочисленной арифметике `i64` / `rate_nano`. `AI Month-Close Co-Pilot` исполняет `36` предикатов `MC-01..MC-36` поверх `SemanticQuery` и `.atcp`-паков (`packs/ru`) за `0` токенов LLM, `AI CFO What-If` работает в ОЗУ на `EphemeralLedgerOverlay` (`0` записей в БД), `KnowKit R0/R1/R2` блокирует любую неточную цитату НК РФ/ФСБУ пост-фильтром `R0SubstringGuard` (`rerank_score_nano >= 720_000_000`, иначе честный `abstain`), а Светофор ст. 54.1 НК РФ работает в `crates/aifina-parties` + `packs/ru/connector` через `EgressPort` с 5-летним `Legal Hold` (`423 Locked`) в `FileCustodyPort`.
4. **Трёхслойная защита от XPIA, потоковый `PiiScrubber`, `ControLLM` и этичный Air-Gap (`INV-ASSIST-3`, `INV-PII-ZERO-LEDGER`, `INV-BILL-2`, `INV-BILL-4`, `INV-BILL-7`):** `FrozenPlanBounds` и `SpotlightingEncoder` в `crates/aifina-authz` изолируют недоверенные данные (`U+E100..U+E8FF`, монотонный `is_tainted`), `StreamingPiiScrubber` маскирует ПДн РФ за `< 0.4 мс` до облачного вызова, `ControLLM` резервирует `i64` кредиты скользящими окнами по `2` раунда (`RESERVE -> SETTLE | EXPIRE_RELEASE`) без зависших холдов. Офлайн-пакет `aifina-airgap-ai` (`Qwen3` + `Loqum` + `Docling`, `PrivateNetwork=yes`, Unix-сокет `/run/aifina/llm.sock` с `SO_PEERCRED`) выводит `DEK_rag` в `mlock()` (`crates/aifina-crypto-gost/src/mlock_rag_dek.rs`) по схеме Шамира `3-из-5` над `GF(2^256 + 297)` и при истечении лицензии переходит в `LEGACY_STATUTORY_COMPLETION` / `READ_ONLY_DETERMINISTIC` со 100% сохранением учётных и налоговых функций.
5. **Рубежный релизный гейт `P8.7` (`Mandatory Double Review`, `ADR-075`):** механическое закрытие (`CONDITIONAL_PASS_MECHANICAL`) на `P8.7` категорически запрещено. Слияние возможно исключительно при наличии двух независимых квитанций `APPROVED` (`blocker == 0 && major == 0`) на один и тот же `CANDIDATE_SHA` и `evidence_digest` при нулевом пересечении подписантов с `author_history` (`D6-4`), `skipped == 0`, зелёном **`AiFina AgentBench`**, `213/213` векторов `agentools` L3, целостности 324 эталонов и исполнении выборки P08, `14/14` убитых мутантов `rls-mutation-suite M01..M14` и зелёном `tools/bin/aifina-gate.sh fast --profile=m1-core`.

---

## 2. Граф зависимостей карточек фазы (`DAG Phase 08`)

```mermaid
flowchart TD
    P7_8["P7.8: Миграция 1С 3-Gate (PG 19 ROLLUP) и Parallel Run (Вход из Phase 07)"]
    P8_1["P8.1: Stateless MCP 2026-07-28 (rmcp >= 3.12.1), каталог 128->8..15 и Claim-Check"]
    P8_2["P8.2: 2-TX Co-Commit (<10мс), XPIA Airlock, crates/aifina-cli и aifina-dev-mcp (12 тулов)"]
    P8_3["P8.3: Rust-саги ScenarioRunner (red storno) и автопилот банка Tier 3 (9 гейтов)"]
    P8_4["P8.4: AI Month-Close Co-Pilot (MC-01..MC-36) и AI CFO What-If (EphemeralLedgerOverlay)"]
    P8_5["P8.5: Правовой RAG KnowKit (R0SubstringGuard) и Радар ст. 54.1 (aifina-parties + packs/ru)"]
    P8_6["P8.6: ControLLM (2 раунда), StreamingPiiScrubber и Air-Gap Local AI Pack (Шамир 3-из-5)"]
    P8_7["P8.7: M1 Core Qualification Harness + AiFina AgentBench + Double Review Gate"]
    STAGE2["Stage 2 (P9.1 FinBridge / P10.1 aifina-stock FIFO и Селлеры)"]

    P7_8 --> P8_1
    P8_1 --> P8_2
    P8_2 --> P8_3
    P8_3 --> P8_4
    P8_3 --> P8_5
    P8_4 --> P8_5
    P8_4 --> P8_6
    P8_5 --> P8_6
    P8_6 --> P8_7
    P8_7 --> STAGE2
```

---

## 3. Сводная матрица карточек `Phase 08` (`ADR-075`)

В `P8.1` проверьте дескриптор и маршрут обнаружения (`rmcp`, `server/discover`) до инструментов записи. Входом `P8.2`/`P8.3` служит подготовленная команда с `Idempotency-Key` и префиксным ULID (`cmd_`, `doc_`, `jrn_`). Повтор и смена полномочий должны дать ожидаемые эффекты в журнале `agt_cmd_receipt` и `agt_events`. На `P8.7` собираются доказательства полного профиля M1 (Rust Core + Thin Flutter Native + Thin React 19 Web + `AiFina AgentBench`). Оба независимых подписанта получают один `CANDIDATE_SHA` и один `evidence_digest`.

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P8.1` | [`P8.1-stateless-mcp-2026-07-28-progressive-128tools-and-claimcheck.md`](./P8.1-stateless-mcp-2026-07-28-progressive-128tools-and-claimcheck.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P7.8` | `parallel = 1` | `M1` |
| `P8.2` | [`P8.2-prepare-edit-approve-commit-2tx-cocommit-and-dev-mcp.md`](./P8.2-prepare-edit-approve-commit-2tx-cocommit-and-dev-mcp.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-xhigh` | `codex/gpt-6.2-astra (high)` | `P8.1` | `parallel = 1` | `M1` |
| `P8.3` | [`P8.3-scenario-runner-sagas-and-tier3-9gate-bank-autopilot.md`](./P8.3-scenario-runner-sagas-and-tier3-9gate-bank-autopilot.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P8.2` | `parallel = 1` | `M1` |
| `P8.4` | [`P8.4-ai-month-close-copilot-36checks-and-ai-cfo-whatif.md`](./P8.4-ai-month-close-copilot-36checks-and-ai-cfo-whatif.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `agy/gemini-4-carbon-medium` | `P8.3` | `parallel = 1` | `M1` |
| `P8.5` | [`P8.5-legal-rag-knowkit-r0-guard-and-art54-1-counterparty-radar.md`](./P8.5-legal-rag-knowkit-r0-guard-and-art54-1-counterparty-radar.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (medium)` | `P8.3, P8.4` | `parallel = 1` | `M1` |
| `P8.6` | [`P8.6-controllm-window-metering-and-airgap-local-ai-pack.md`](./P8.6-controllm-window-metering-and-airgap-local-ai-pack.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `codex/gpt-6.2-astra (medium)` | `P8.4, P8.5` | `parallel = 1` | `M1` |
| `P8.7` | [`P8.7-m1-core-qualification-harness-and-double-review-gate.md`](./P8.7-m1-core-qualification-harness-and-double-review-gate.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (xhigh)` + `agy/gemini-4-carbon-medium (:ro)` | `P8.6` | `parallel = 1` | `M1 Gate` |

---

## 4. Критерий приёмки `Phase GREEN Auditor` (`effort = xhigh`, после слияния `P8.7`)

На закрытии `Phase 08` (рубеж готовности **M1 Core Release**) `Phase GREEN Auditor` запускается со строгим уровнем рассуждений **`effort = xhigh`** в свежем `:ro` контексте не-автора и проверяет 7 блокирующих условий:

1. **Верификация Двойной Подписи `P8.7` (`ADR-075`, `D6-4`):** в `${AIFINA_SUPERVISOR_STATE_DIR}/reviews/review-attempts.jsonl` присутствуют все квитанции `P8.1..P8.6` и **две независимые квитанции `APPROVED` (`blocker == 0 && major == 0`)** на `P8.7` от двух разных не-авторских провайдеров (`codex/gpt-6.2-astra (xhigh, -s read-only)` + `agy/gemini-4-carbon-medium (:ro)` / `agy/gemini-4-neon-xhigh (:ro)`) с побайтово идентичными `candidate_sha` и `evidence_digest`, при `0` записей `CONDITIONAL_PASS_MECHANICAL` на `P8.7` и `0` пересечений подписантов с `author_history`.
2. **Конформность MCP `2026-07-28` (`rmcp >= 3.12.1` без `chrono`), L3 и AI-First AX (`P8.1`, `P8.2`):** пройдены `213/213` векторов `agentools` `spec/v1` L1–L3, убиты `51/51` мутантов `p6.2-admission`, проверены анти-спуфинг `-32020`, `ForbiddenContextArgumentGuard`, срез `8–15` тулов, атомарность `TX1 + TX2 Co-Commit`, `crates/aifina-cli`, локальный `aifina-dev-mcp` (ровно `12` тулов `< 20`), `llms.txt`, `SKILL.md`, `/.well-known/api-catalog` (RFC 9727) и RFC 9457 с полем `hint`.
3. **Пять AI-агентов учёта и защита XPIA (`P8.3..P8.5`):** подтверждены Append-Only компенсации саг через `aifina-ledger` красное сторно, конъюнкция всех `9` гейтов `Tier 3` (`HumanActorProof`, `0` авто-списаний), точность всех `36` проверок `MC-01..MC-36` за `0` токенов LLM, нулевая мутация БД в `EphemeralLedgerOverlay` (`AI CFO What-If`), отсечение сырых чисел в `ZeroRawNumberValidator`, дословная фильтрация `R0SubstringGuard` и 5-летнее хранение досье ст. 54.1 НК РФ (`aifina-parties` + `packs/ru/connector`) в `FileCustodyPort` (`423 Locked`).
4. **Биллинг `ControLLM`, `StreamingPiiScrubber` и Air-Gap AI Pack (`P8.6`):** отсутствие утечек ПДн в облачный промпт, нулевой баланс зависших резервов `ControLLM` после `AssistantRecoveryReconciler`, проверка схемы Шамира `3-из-5` в `GF(2^256 + 297)` с `mlock()` в `aifina-crypto-gost` и этическая деградация (`LEGACY_STATUTORY_COMPLETION`) без блокировки учёта.
5. **Трёхконтурная квалификация M1 + `AiFina AgentBench` (`P8.7`):** сквозной бизнес-цикл M1 сходится бит-в-бит на `Standalone SQLite (aifina-store-sqlite / sqlite3mc 2.7.1, SQLite >= 3.54)`, `Local Server On-Prem (aifina-server + PG 19 + /run/aifina/llm.sock)` и `Cloud Tiered PG 19 (sqlx 0.9 TenantTx + Odyssey transaction mode)`; пройдены `AiFina AgentBench` (L1/L2/L3), Thin Flutter Native (`apps/aifina-client`, `0` Flutter Web) и Thin React 19 Web (`apps/aifina-web`, `tsc --strict`, `0` `any`, `0` `number` для денег).
6. **Регуляторный, чистота ядра и RLS-щит:** структура, источники и lock всех 324 эталонов, исполнение всех применимых к P08 сценариев с офлайн-валидацией XSD (`aifina-xml-xsd` `libxml2` в `aifina-parser-sandbox`) и CEL КС (`aifina-tax` + `packs/ru`), `0` страновых токенов в `crates/aifina-tax`, `14/14` убитых мутантов `rls-mutation-suite M01..M14`.
7. **Полный квалификационный прогон `tools/bin/aifina-gate.sh`:**

```bash
#!/usr/bin/env bash
set -euo pipefail
REPO_DIR="${AIFINA_REPO_DIR:?candidate checkout required}"
MANIFEST="$REPO_DIR/crates/aifina-rs/Cargo.toml"
cd "$REPO_DIR"

cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" --workspace --all-targets -- -D warnings
cargo test --manifest-path "$MANIFEST" --workspace
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- m1-qualify --verify-evidence
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- agent-bench --verify-report

(cd apps/aifina-client && flutter analyze --fatal-infos --fatal-warnings && flutter test)
(cd apps/aifina-web && npx tsc --noEmit && npm run build && npm test)

test ! -d apps/aifina-client/web
bash tools/bin/aifina-gate.sh fast --profile=m1-core
echo "PHASE 08 & M1 CORE RELEASE GREEN AUDIT: PASSED"
```
