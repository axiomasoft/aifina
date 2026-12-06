# Phase 08 — Stateless MCP `2026-07-28`, 5 AI-Агентов учёта, Air-Gap AI и **M1 Core Gate**

> **Профиль поставки:** завершающая фаза контура `M1 Core` (`--profile=m1-core`: задачи `P0.1 .. P8.7`, всего `65` карточек; входит также в `--profile=full`)
> **Репозиторий исполнения:** `/home/vostrikov/projects/aifina` (строгий режим `parallel = 1`, слияние кандидатов исключительно через `git merge --ff-only`)
> **Входной рубеж:** закрытая карточка `P7.8` (`Phase 07 GREEN`)
> **Выходной рубеж:** закрытая релизная карточка **`P8.7` (M1 Core Release Gate)** с **Mandatory Double Review** (`agy/gemini-4-neon-xhigh (:ro)` + `codex/gpt-6.2-astra (xhigh)`) + вердикт `Phase GREEN Auditor` (`effort=xhigh`)
> **Первичные источники истины:** [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](../../EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) · [`Домен 10`](../../domains/10-agentools-l3-mcp-ai-copilots-and-ecosystem-seams.md) · [`DDL-04 §2`](../../specs/ddl/04-studio-ai-seams-and-configurations-tables.md) · [`S03.04`](../../specs/contracts/04-stateless-mcp-2026-07-28-and-agentools-catalog.md) · [`S05.01..04`](../../specs/safety/01-formal-accounting-and-tax-invariants.md) · [`ADR-062..065`](../../decisions/09-studio-sdk-agentools-and-ai.md) · [`ADR-071..075`](../../decisions/10-ecosystem-reghub-verification-and-swarm.md)

---

## 1. Архитектурная цель и незыблемые инварианты фазы

Фаза `08` разворачивает безсессионный протокольный мотор ИИ `axioma_agentools` (`L3`), открывает защищённую точку `POST /mcp/v1` по стандарту **Stateless Streamable HTTP MCP `2026-07-28`**, вводит пять автономных ко-пилотов бухгалтерии и финансов при нуле вычислений копеек в весах языковой модели, комплектует автономную поставку **Air-Gapped On-Prem Local AI Pack** и венчает весь контур `M1 Core` сквозной квалификационной приёмкой **`P8.7`** на всех трёх контурах исполнения (`Standalone SQLite`, `Local Server On-Prem`, `Cloud Tiered PG 19`).

### Железные инварианты `Phase 08`
1. **Нулевая арифметика в LLM и запрет платежей/УКЭП для ИИ (`INV-ASSIST-1`, `INV-ASSIST-2`):** ни один ИИ-агент, внешний MCP-клиент или автопилот `Tier 3` физически не может подписать платёжное поручение в банк, контейнер ТКС или титул ЮЗЭДО (`ai_forbidden = true` отсекается в PDP за `2 мкс`, скрыт из `ProgressiveDisclosureRouter` и заблокирован в `Proxyma DraftOnlyPayloadGuard`). Любое число в ответе модели обязано проходить через типизированный `NumberSlot` (`SemanticTrace` / `CalculationTrace`), а `ZeroRawNumberValidator` блокирует сырые числа из весов LLM.
2. **Безсессионный MCP `2026-07-28` и двухфазный `Atomic Co-Commit` (`ADR-062`, `ADR-063`, `INV-ASSIST-5`):** сервер не хранит `Mcp-Session-Id`, сверяет заголовки `MCP-Protocol-Version`, `Mcp-Method` и `Mcp-Name` до диспетчеризации (`-32020 HeaderMismatch`), отвергает контекстные аргументы в `ForbiddenContextArgumentGuard`, сжимает каталог `128 -> 8–15` тулов с 4 постоянными якорями и соблюдает бюджеты `256 KiB / 1 MiB / 2 MiB` + `Vaulter Claim-Check`. Ручная правка реквизита главбухом в `editAndCommit()` завершается за `< 10 мс` без вызова LLM, а `TX1 Lease Claim + TX2 Atomic Co-Commit` атомарно связывает погашение хешированного токена `SHA-256(pepper || raw)`, проверку `AxiomaPdpCommitAuthorizer`, проводку `CommandBus` (`cmd_receipt`) и запись WORM-события в `agt_events`.
3. **Обратимость саг, 9 гейтов `Tier 3`, 36 проверок закрытия и безгаллюцинационный правовой RAG (`INV-ASSIST-4`, `INV-ASSIST-6`, `INV-ASSIST-7`):** откат многошаговых саг `ScenarioRunner` никогда не выполняет `DELETE`, компенсируя проводки исключительно красным сторно `Ledger.reverse(stornoMode: 'red_negative')`. Автопроведение банка `Tier 3` требует одновременной истинности всех `9` конъюнктивных гейтов. `AI Month-Close Co-Pilot` исполняет `36` предикатов `MC-01..MC-36` за `0` токенов LLM, `AI CFO What-If` работает в памяти на `EphemeralLedgerOverlay` (`0` записей в БД), а `KnowKit R0/R1/R2` блокирует любую неточную цитату НК РФ/ФСБУ пост-фильтром `R0SubstringGuard` (`rerank >= 0.72`, иначе честный `abstain`).
4. **Трёхслойная защита от XPIA, потоковый `PiiScrubber`, `ControLLM` и этичный Air-Gap (`INV-ASSIST-3`, `INV-PII-ZERO-LEDGER`, `INV-BILL-2`, `INV-BILL-4`, `INV-BILL-7`):** `FrozenPlanBounds` фиксируется до чтения первички, `SpotlightingEncoder` изолирует данные маркером `U+E100..U+E8FF`, флаг `agt_taint_envelope.is_tainted` монотонен, а `PiiScrubber` маскирует ПДн за `< 0.4 мс` до облачного вызова. `ControLLM` резервирует токены скользящими окнами по 2 раунда без зависших холдов. Офлайн-пакет `aifina-airgap-ai` (`Qwen3` + `Loqum` + `Docling`, `PrivateNetwork=yes`) выводит `DEK_rag` в `mlock()` по схеме Шамира `3-из-5` и при истечении лицензии переходит в `Deterministic` режим со 100% сохранением всех учётных и налоговых функций.
5. **Рубежный релизный гейт `P8.7` (`Mandatory Double Review`, `ADR-075`):** механическое закрытие (`CONDITIONAL_PASS_MECHANICAL`) на `P8.7` категорически запрещено. Слияние возможно исключительно при наличии двух независимых квитанций `APPROVED` (`blocker == 0 && major == 0`) от **`agy/gemini-4-neon-xhigh (:ro)`** и **`codex/gpt-6.2-astra (xhigh, -s read-only)`** на один и тот же `CANDIDATE_SHA` и `evidence_digest` при нулевом пересечении с `author_history` (`D6-4`), `skipped == 0`, `213/213` векторов `agentools` L3, целостность 324 эталонов и исполнение выборки P08 и `14/14` убитых мутантов `rls_ci_diff M01..M14`.

---

## 2. Граф зависимостей карточек фазы (`DAG Phase 08`)

```mermaid
flowchart TD
    P7_8["P7.8: Миграция 1С 3-Gate и Parallel Run (Вход из Phase 07)"]
    P8_1["P8.1: Stateless MCP 2026-07-28, каталог 128->8..15 тулов и Vaulter Claim-Check"]
    P8_2["P8.2: Цикл prepare->editAndCommit (<10мс), 2-TX Co-Commit, XPIA и axioma_dev_mcp (4+10)"]
    P8_3["P8.3: Саги ScenarioRunner (Ledger.reverse) и автопилот банка Tier 3 (9 гейтов)"]
    P8_4["P8.4: AI Month-Close Co-Pilot (MC-01..MC-36) и AI CFO What-If (EphemeralLedgerOverlay)"]
    P8_5["P8.5: Правовой RAG KnowKit (R0SubstringGuard) и Светофор контрагентов ст. 54.1 НК РФ"]
    P8_6["P8.6: Оконный биллинг ControLLM (2 раунда), PiiScrubber и Air-Gap Local AI Pack (Шамир 3-из-5)"]
    P8_7["P8.7: M1 Core Qualification Harness (3 контура, 213 L3, 324 НК/ФСБУ, M01..M14) + Double Review"]
    STAGE2["Stage 2 (P9.1 FinBridge / P10.1 Склад FIFO и Селлеры)"]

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

В P8.1 проверьте дескриптор и маршрут обнаружения до инструментов записи. Входом P8.2/P8.3 служит подготовленная команда с ключом идемпотентности. Повтор и смена полномочий должны дать ожидаемые эффекты в журнале. На P8.7 Carbon собирает доказательства полного профиля M1. Оба независимых подписанта получают один SHA и один digest.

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

1. **Верификация Двойной Подписи `P8.7` (`ADR-075`, `D6-4`):** в `${AIFINA_SUPERVISOR_STATE_DIR}/reviews/review-attempts.jsonl` присутствуют все квитанции `P8.1..P8.6` и **две независимые квитанции `APPROVED` (`blocker == 0 && major == 0`)** на `P8.7` от `agy/gemini-4-neon-xhigh (:ro)` и `codex/gpt-6.2-astra (xhigh)` с побайтово идентичными `candidate_sha` и `evidence_digest`, при `0` записей `CONDITIONAL_PASS_MECHANICAL` на `P8.7` и `0` пересечений подписантов с `author_history`.
2. **Конформность MCP `2026-07-28` и L3 (`P8.1`, `P8.2`):** пройдены `213/213` векторов `agentools` `spec/v1` L1–L3, убиты `51/51` мутантов `p6.2-admission`, проверены анти-спуфинг `-32020`, `ForbiddenContextArgumentGuard`, срез `8–15` тулов, атомарность `TX1 + TX2 Co-Commit` и сервер `axioma_dev_mcp` (`4` ресурса + `10` тулов).
3. **Пять AI-агентов учёта и защита XPIA (`P8.3..P8.5`):** подтверждены Append-Only компенсации саг `ScenarioRunner` через `Ledger.reverse`, конъюнкция всех `9` гейтов `Tier 3`, точность всех `36` проверок `MC-01..MC-36`, нулевая мутация БД в `EphemeralLedgerOverlay` (`AI CFO What-If`), отсечение сырых чисел в `ZeroRawNumberValidator`, дословная фильтрация `R0SubstringGuard` и 5-летнее хранение досье ст. 54.1 НК РФ в `Vaulter`.
4. **Биллинг `ControLLM`, `PiiScrubber` и Air-Gap AI Pack (`P8.6`):** отсутствие утечек ПДн в облачный промпт, нулевой баланс зависших резервов `ControLLM` после `AssistantRecoveryReconciler`, проверка схемы Шамира `3-из-5` в `GF(2^256 + 297)` и этическая деградация без блокировки учёта.
5. **Трёхконтурная квалификация M1 (`P8.7`):** сквозной бизнес-цикл M1 сходится бит-в-бит на `Standalone SQLite (sqlite3mc 2.7.1)`, `Local Server On-Prem` и `Cloud Tiered PG 19 (Odyssey transaction mode)`.
6. **Регуляторный и RLS-щит:** структура, источники и lock всех 324 эталонов, исполнение всех применимых к P08 сценариев с офлайн-валидацией XSD/КС и `14/14` убитых мутантов `rls_ci_diff M01..M14`.
7. **Полный квалификационный прогон `aifina-gate.sh --profile=m1-core`:**

```bash
#!/usr/bin/env bash
set -euo pipefail
cd "${AIFINA_REPO_DIR:?candidate checkout required}"

assert_no_matches() {
  local pattern="$1"
  shift
  local rc=0
  grep -rnE -- "$pattern" "$@" >/dev/null 2>&1 || rc=$?
  if [[ "$rc" -eq 0 ]]; then
    echo "FORBIDDEN PATTERN MATCHED: $pattern in $*" >&2
    grep -rnE -- "$pattern" "$@" >&2 || true
    exit 1
  elif [[ "$rc" -gt 1 ]]; then
    echo "SEARCH ERROR (exit $rc) for pattern: $pattern" >&2
    exit "$rc"
  fi
}

bash tools/bin/aifina-gate.sh --profile=m1-core
dart run tools/m1_qualification/bin/run_m1_3contour_qualification.dart --verify-evidence
assert_no_matches 'package:agentools/agentools_testkit\.dart' apps packages modules configurations
test ! -d "$AIFINA_PACKAGES_DIR/erp-sdk/packages/agentools_bridge"
test ! -f apps/aifina-client/build/web/main.dart.js
echo "PHASE 08 & M1 CORE RELEASE GREEN AUDIT: PASSED"
```
