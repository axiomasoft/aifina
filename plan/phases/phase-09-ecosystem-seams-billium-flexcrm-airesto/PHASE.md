# Phase 09 — Экосистемные швы: `Billium` (`FinBridge`), `FlexCRM`, `AiResto` и `Agelto`

> **Эшелон поставки:** `Stage 2 (M2 Ecosystem Bridges)`
> **Входной рубеж:** [`P8.7`](../phase-08-agentools-mcp-ai-copilots-and-airgap/P8.7-m1-core-qualification-harness-and-double-review-gate.md) (**M1 Core Release Gate** пройден с двойной подписью `Neon-XHigh + Astra-XHigh`).
> **Выходной рубеж фазы:** [`P9.6`](./P9.6-agelto-44fz-223fz-igk-treasury-and-55igk-shield.md) + вердикт `Phase GREEN Auditor`.
> **Нормативная база:** [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](../../EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) · [`ADR-057`](../../decisions/08-skd2-ux-and-1c-migration.md) · [`ADR-064`](../../decisions/09-studio-sdk-agentools-and-ai.md) · [`ADR-066..ADR-069`](../../decisions/10-ecosystem-reghub-verification-and-swarm.md) · [`Домен 10`](../../domains/10-agentools-l3-mcp-ai-copilots-and-ecosystem-seams.md) · [`DDL-04`](../../specs/ddl/04-studio-ai-seams-and-configurations-tables.md) · [`S03.02`](../../specs/contracts/02-ecosystem-seams-finbridge-flexcrm-airesto-agelto.md) · [`Поток 04`](../../specs/flows/04-marketplace-sellers-payroll-zup-and-ecosystem-seams.md).

---

## 1. Цель фазы и незыблемые архитектурные инварианты

**Цель `Phase 09`** — подключить учётное ядро `AiFina 2.0` (`packages/aifina_seams`, `apps/aifina-web-embed`, `configurations/conf-resto`) к четырём промышленным продуктам экосистемы Axioma (`Billium`, `FlexCRM`, `AiResto`, `Agelto`) по шине `flex-wire` без единого кросс-базового SQL-запроса и без переноса бухгалтерско-налоговой логики во внешние системы.

### Сквозные инварианты фазы (`Phase 09 Invariants`)

1. **`INV-SEAM-ZERO-CROSS-DB` и изоляция идентификаторов (`ADR-003`, `ADR-004`):** нулевой доступ к чужим таблицам PostgreSQL (`billing.*`, `commerce.*`, `att_*`). Все межсистемные конверты канонизируются строго по `Rfc8785Jcs` (UTF-16 code units, отказ вне `±(2^53 - 1)`), подписываются `Ed25519` (`X-Axioma-Wire-Signature`), а внешние `UUIDv7` и строковые `BIGINT` отображаются во внутренние 26-символьные `Ulid` исключительно через `ext_identity_link`.
2. **`INV-BILL-5` и `INV-BILL-6` (`FinBridge` `Billium <-> AiFina`, `ADR-066`):** входящие пакеты `billium.accounting.fact.v1` (`specRevision` `'2026-10' | '2026-12' | '2027-01'`) никогда не несут номеров счетов РСБУ. Денежные факты корреспондируют строго со счётом `62.02` (`VatLotTracker` `76.АВ`), начисления — со счётом `62.01` (строка `5б` УПД `5.03`, РБП `98.01 -> 90.01.1`), смыкаясь только через `allocation.applied` / `allocation.reversed`. Неизменный реплей на новом курсоре отсекается за `O(1)` (`noopAlreadyApplied`), тогда как невалидные, `v2`-факты или конфликтующий payload с тем же `sourceFactRef` (`economicContentSha256` mismatch -> `PAYLOAD_CONFLICT_SAME_FACT_REF`) паркуются в `finbridge_quarantine` без остановки курсора, но блокируют `PeriodCloseService.hardClose()`. На едином `cursor_seq` выполняются тождества `Delta_62_01 === 0` и `Delta_62_02 === 0`.
3. **`INV-SIBLING-BOUNDARY` (`FlexCRM <-> AiFina`, `ADR-057`, `ADR-067`, `ADR-064`):** заголовок `X-Flex-Sibling-Token` (`Ed25519`, `TTL <= 45s`, фильтр реплея `jti`, сверка `policy_epoch`) открывает транзакционный `8-GUC` пролог `FORCE RLS`. Микровкладка сделки `aifina-deal-invoices` укладывается в двухуровневый бюджет `<= 25 КБ` (`25 600 B`) Brotli / `cold TTI <= 100 ms` (целевой ориентир `<= 20 KiB` / `warm <= 50 ms`, `0 B` WASM, `ShadowRoot`, `ES2020 BigInt`), полноэкранный слот работает строго на `dart2wasm + skwasm` (`0` `dart2js`). В `pinnedMcpTools()` общим CRM-агентам физически закрыты мутации ГК; снапшоты `ADVANCE_LOCK` фиксируют рублёвый курс аванса У.Е. по п. 4 ст. 153 НК РФ, а межсистемные саги `PHP 8.6 <-> Dart 3.13` компенсируются только через `Ledger.reverse` (`INV-ASSIST-7`).
4. **`INV-ATTENDANCE-DUAL-MODE` (`ADR-047`, `ADR-067`):** конверт `attendance.payroll_batch.v1` маршрутизируется по лицензионному слоту `EntitlementPort`: `SUMMARY_GL_POSTINGS` (`k >= 3` сотрудников на строку) в базовом `M1 HR Lite` против `RAW_TIMESHEET_T13` в `pay_timesheet_t13` при активном `conf:payroll_zup` (с постановкой ретро-задачи при `revision_no > prev`).
5. **`INV-RESTO-149-AND-5703` (`AiResto`, `ADR-069`):** смены `airesto.shift_close.v1` сверяются на счёте `57.03` по `RRN/QRC_ID` или `Subset-Sum` за `[T-5d..T]` с выделением входного НДС `22%` на комиссию карточного эквайринга (425-ФЗ), фудкост ТТК списывается по `FIFO/AVCO`, инвентаризация кухни идёт по ФСБУ 28/2023, а `CateringTaxMonitor` контролирует 3 условия пп. 38 п. 3 ст. 149 НК РФ (`<= 3 млрд ₽`, доля `>= 70%`, РСВ `>=` Росстата ОКВЭД 56).
6. **`INV-IGK-EARMARK-SHIELD` (`Agelto`, `ADR-069`):** целевые спецсчета `55.ИГК` (`is_earmarked_igk = true`) по госконтрактам `44-ФЗ / 223-ФЗ` на 100% исключены из свободных денег `Free Cash` (`B_0^free`), затраты `20.01[ИГК]` изолированы от коммерческих заказов, строка `8` УПД `5.03` при приёмке в ЕИС несёт `igkCode`, а нецелевые списания со счёта `55.ИГК` блокируются в `CommandBus`.

---

## 2. Граф зависимостей карточек фазы (`parallel = 1`)

```mermaid
flowchart LR
    P8_7["P8.7: M1 Core Release Gate (Double Review)"] --> P9_1["P9.1: FinBridge Billium (10 фактов, 98.01, карантин, сверка 62)"]
    P9_1 --> P9_2["P9.2: FlexCRM UI Federation (Sibling Token 45s, Custom Element, skwasm)"]
    P9_2 --> P9_3["P9.3: Federated MCP, У.Е. ADVANCE_LOCK и сага PHP-Dart"]
    P9_3 --> P9_4["P9.4: Двухрежимный мост табеля FlexCRM Attendance Т-13"]
    P9_1 --> P9_5["P9.5: Шов AiResto (смены, ТТК, ФСБУ 28, эквайринг 57.03, льгота 3 млрд)"]
    P9_4 & P9_5 --> P9_6["P9.6: Казначейский мост Agelto (44-ФЗ/223-ФЗ, ИГК, ЕИС, щит 55.ИГК)"]
    P9_4 --> P11_1["P11.1: Кадровое ядро ЗУП Stage 2 (Phase 11)"]
    P9_6 --> P12_1["P12.1: Конфигурация Строительство ПБУ 2/2008 (Phase 12)"]
```

> Внутри монорепозитория `/home/vostrikov/projects/aifina` действует строгий закон **`parallel = 1`**: даже независимые ветви DAG (`P9.5` относительно `P9.2..P9.4`) исполняются последовательными кандидат-ветками с `git merge --ff-only`.

---

## 3. Сводная матрица карточек `Phase 09`

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P9.1` | [`P9.1-finbridge-billium-10facts-9801-quarantine-and-acc62-recon.md`](./P9.1-finbridge-billium-10facts-9801-quarantine-and-acc62-recon.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (xhigh)` | `P8.7` | `parallel = 1` | `Stage 2 (M2)` |
| `P9.2` | [`P9.2-flexcrm-sibling-token-deal-custom-element-and-skwasm.md`](./P9.2-flexcrm-sibling-token-deal-custom-element-and-skwasm.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P9.1` | `parallel = 1` | `Stage 2 (M2)` |
| `P9.3` | [`P9.3-flexcrm-federated-mcp-ue-advance-lock-and-php-dart-saga.md`](./P9.3-flexcrm-federated-mcp-ue-advance-lock-and-php-dart-saga.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P9.2` | `parallel = 1` | `Stage 2 (M2)` |
| `P9.4` | [`P9.4-flexcrm-attendance-t13-dual-mode-payroll-bridge.md`](./P9.4-flexcrm-attendance-t13-dual-mode-payroll-bridge.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P9.3` | `parallel = 1` | `Stage 2 (M2)` |
| `P9.5` | [`P9.5-airesto-shift-close-ttk-fsbu28-and-3b-catering-guard.md`](./P9.5-airesto-shift-close-ttk-fsbu28-and-3b-catering-guard.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P9.1` | `parallel = 1` | `Stage 2 (M2)` |
| `P9.6` | [`P9.6-agelto-44fz-223fz-igk-treasury-and-55igk-shield.md`](./P9.6-agelto-44fz-223fz-igk-treasury-and-55igk-shield.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P9.4, P9.5` | `parallel = 1` | `Stage 2 (M2)` |

---

## 4. Критерий приёмки `Phase GREEN Auditor` (`Phase 09`)

Запускается Оркестратором строго после `git merge --ff-only` закрывающей карточки **`P9.6`** в свежем `:ro` контексте не-автора фазы (`codex/gpt-6.2-astra` или `agy/gemini-4-neon-high` поверх `bwrap --ro-bind` архива без `.git/`):

1. **Полнота квитанций и кросс-провайдерная чистота (`ADR-075`):** все 6 карточек `P9.1..P9.6` имеют валидные квитанции `APPROVED` (либо `CONDITIONAL_PASS_MECHANICAL`, подтверждённый `Adversarial Verifier`) в `${AIFINA_SUPERVISOR_STATE_DIR}/reviews/review-attempts.jsonl` с `0` совпадений провайдера `executor == reviewer` и `round3 == 0`.
2. **Неприкосновенность границ и эталонов (`D6-2`):** `git diff P8.7_SHA..P9.6_SHA` подтверждает `0` изменённых байтов в `tools/statutory_harness/vectors/**`, `vectors.lock.json` и внешних репозиториях `../packages/*`.
3. **Сквозная проверка швов и бандлов:**
   - прогон `tools/bin/aifina-gate.sh fast` зелёный (`Canary 17/17`, `rls_ci_diff 12/12`, `0 skipped`);
   - сквозные потоки `E2E-21` (`FinBridge` 10 фактов + `Delta_62 === 0`), `E2E-22` (`FlexCRM` `ADVANCE_LOCK` + `Attendance` dual-mode) и `E2E-24` (`AiResto` ст. 149 + `Agelto` `55.ИГК`) проходят на обеих СУБД (`SQLite 3 STRICT === PostgreSQL 19 FORCE RLS`);
   - размер сжатого Brotli бандла `apps/aifina-web-embed/dist/remoteEntry.js.br` подтверждён `<= 25600` байт (`cold TTI <= 100 ms`), а в артефактах `Flutter Web` отсутствует `main.dart.js`.
4. **Калибровка `retrospective-tune`:** доля `first_pass` по фазе `>= 85%`, все срабатывания `Stage 0 context-scout` или `Round 2` зафиксированы в `plan/runtime/plan-retrospective-log.jsonl`. При вердикте `RED` допускается ровно 1 корректирующий цикл до срабатывания триггера `D6-3`.
