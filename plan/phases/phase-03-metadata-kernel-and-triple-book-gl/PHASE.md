# Phase 03 — Метаданные и Мультикнижная Главная Книга (`Zero-Reposting Universal Journal`)

> **Фаза дорожной карты:** `Phase 03` (`M1 Core`, карточки `P3.1 .. P3.7`)
> **Репозиторий исполнения:** `/home/vostrikov/projects/aifina` (`parallel = 1`, `Immutable CANDIDATE_SHA · git merge --ff-only`)
> **Входной рубеж:** `P2.7` (`Phase 02 GREEN`: `Tiered PG 19`, парный `FORCE RLS`, активные персоны, `PII Vault` 152-ФЗ, `.axlic`, конвейер бухфирмы)
> **Выходной рубеж:** `P3.7` + вердикт `Phase GREEN Auditor` (`effort=xhigh` в изолированной `:ro` песочнице `bwrap`) — открывает `P4.1` (Налоги РФ 2026+ и `.atcp` v2) и `P5.1` (Банк OpenAPI)
> **Нормативные источники:** [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](../../EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) · [`01-metadata-kernel-and-triple-book-gl.md`](../../domains/01-metadata-kernel-and-triple-book-gl.md) · [`03-metadata-ledger-and-zero-reposting.md`](../../decisions/03-metadata-ledger-and-zero-reposting.md) (`ADR-017..ADR-024`) · [`07-payroll-hr-zup-and-ndfl.md`](../../decisions/07-payroll-hr-zup-and-ndfl.md) (`ADR-047`) · [`02-core-org-parties-pii-and-ledger-tables.md`](../../specs/ddl/02-core-org-parties-pii-and-ledger-tables.md) · [`01-posting-red-storno-advance-clearing-and-late-docs.md`](../../specs/flows/01-posting-red-storno-advance-clearing-and-late-docs.md) · [`01-formal-accounting-and-tax-invariants.md`](../../specs/safety/01-formal-accounting-and-tax-invariants.md)

---

## 1. Цель фазы и незыблемые архитектурные инварианты

Цель **Phase 03** — реализовать в монорепозитории `aifina` (`modules/core-org-parties`, `modules/ledger-accounting`, `configurations/conf-payroll-hr` Stage 1 M1 Lite) ядро прикладных метаданных 2.0 и неизменяемую Мультикнижную Главную книгу (`Zero-Reposting Universal Journal`) поверх верифицированных пакетов `../packages/erp-sdk` (`axioma_core`, `axioma_data`, `axioma_finance`, `axioma_tax`, `axioma_authz`, `axioma_utils`) с побайтовым паритетом исполнения в `PostgreSQL 19.0 (ENABLE + FORCE ROW LEVEL SECURITY)` и `SQLite 3.45+ (sqlite3mc STRICT + WAL)`.

### Железные инварианты фазы (`D6-5 Hard Stop` при любом нарушении)

1. **`I1a + I1b` (Двойной партиционированный баланс и мост `000.OB`):** каждая проводка содержит `COUNT(lines) >= 2` и одновременно соблюдает равенство дебета и кредита внутри балансовых счетов `01..99` (`I1a`) и внутри забалансовых счетов `001..011` в паре с техническим мостом `000.OB` (`I1b`). Скрещивание баланса с забалансом и прямой постинг в синтетические счета-группы (`60`, `62`, `76`, `90`, `91`, `99`, `is_postable = false`) физически заблокированы в Dart и триггерах СУБД (`SYNTHETIC_ACCOUNT_POSTING`).
2. **`I2` (`100% Append-Only WORM` и печать `BFO_APPROVED_SEALED`):** физические `UPDATE` и `DELETE` на `fin_journal_entry`, `fin_posting_line`, `fin_settlement_allocation` и закрытых периодах `pay_calc_register` запрещены триггерами `ERR_LEDGER_IMMUTABLE`; темпоральные таблицы обновляются исключительно через `TemporalRepository.supersede()` (`ERR_TEMPORAL_UPDATE_FORBIDDEN`); статус периода `BFO_APPROVED_SEALED` (п. 9–10 ПБУ 22/2010) необратим навсегда (`ERR_SEALED_BFO_IMMUTABLE`).
3. **`I3` (Нативное Красное сторно `is_red_storno = true` без раздувания ОСВ):** сторно-ноги сохраняют исходный `side` (`debit` / `credit`) и `account_version_id` со строго неположительными копейками (`base_amount_minor <= 0`), вычитая ошибку из оборота исходной стороны; повторное полное сторно заблокировано уникальным индексом, а сумма серии частичных сторно ограничена оригиналом (`I3_STORNO_OVERFLOW`).
4. **`INV-FIN-03` (Копеечный мост сверки `MGMT P&L <-> RSBU P&L`):** три замкнутые книги (`RSBU`, `MGMT`, `MGMT_ELIM`) с налоговой оценкой `nu_amount_minor` на строках `RSBU` (`0` колонок ПР/ВР) связаны `posting_group_id` и 9 кодами `recon_bridge_code`; на кодах `IDENTICAL`, `VAT_EXTRACTION_BRIDGE` и `TAX_NON_DEDUCTIBLE_PERM` расхождение доналогового P&L обязано быть тождественно равно `0` копеек (`ERR_RECON_BRIDGE_VIOLATION`).
5. **`INV-SETTLE-ZERO` (Клиринг `60/62` и телескопическая пропорция `76.АВ`/`76.ВА`):** под узким замком договора `pg_advisory_xact_lock` движок `SettlementAllocationEngine` исполняет режимы `direct_on_pay`, `clearing_entry` и 4-ногий `retro_reclass` без перепроведения прошлых выписок, гарантируя `min(Dr 62.01, Cr 62.02) == 0`, `min(Cr 60.01, Dr 60.02) == 0` и `open_amount_minor == 0 => open_vat_minor == 0` (`0` зависших копеек).
6. **`INV-CLOSE-IDEMP` и `INV-PBU18-BAL` (`MonthCloseDAG` + Приказ Минфина № 121н):** закрытие месяца `Stage 0..10` и реформация года `Stage 11` идемпотентны по `input_fingerprint` (перезапуск через пакетное `is_red_storno = true`), распределяют косвенные расходы методом Хамильтона без копеечных хвостов, закрывают счёт `26` по ФСБУ 10/2026 и разводят отложенные налоги `09`/`77` по 3 каналам `pnl_99 | oci_83 | equity_84` с выполнением тождества п. 20 ПБУ 18/02 (`<= 1` коп. на группу).
7. **Чистота типов и изоляция эталонов:** `0` `double`/`float` (`AxiomaNoDoubleMoney`), `0` зашитых ставок и дат (`AxiomaNoTaxLiterals`), `0` `ANYREF` (4 горячих слота + `BLAKE3` `fin_dimension_set`), `0` сырых ПДн в ГК (`AxiomaPiiZeroLedger`) и абсолютный запрет модификации `tools/statutory_harness/vectors/**` (`D6-2`).

---

## 2. Ациклический граф зависимостей карточек Phase 03

```mermaid
flowchart LR
    P2_7["P2.7 (Phase 02 Exit: Partner Radar & Tenancy)"]
    P3_1["P3.1: 6 примитивов, SCD2, Diff Draft, Gapless Num и 16-Slot Guard"]
    P3_2["P3.2: План счетов 94н, забаланс 000.OB (I1a+I1b) и BLAKE3 субконто"]
    P3_3["P3.3: Мультикнижный Журнал (RSBU/MGMT/ELIM), INV-FIN-03 и Красное сторно (I3)"]
    P3_4["P3.4: SettlementAllocationEngine (60/62, retro_reclass и 76.АВ/76.ВА)"]
    P3_5["P3.5: 5 дат, 4 замка периода, ПБУ 22/2010, ст. 54 НК (20->25%) и УКД/ИСФ"]
    P3_6["P3.6: Мультирежимная FxRevaluation (ПБУ 3 vs 363-ФЗ НУ и спред УСН)"]
    P3_7["P3.7: MonthCloseDAG (Stage 0..11), 3-канальный ПБУ 18/02 (121н) и M1 HR Lite"]
    AUD["Phase 03 GREEN Auditor (xhigh :ro)"]

    P2_7 --> P3_1 --> P3_2 --> P3_3 --> P3_4
    P3_4 --> P3_5
    P3_4 --> P3_6
    P3_5 --> P3_7
    P3_6 --> P3_7
    P3_7 --> AUD
```

> [!IMPORTANT]
> Внутри монорепозитория `/home/vostrikov/projects/aifina` действует строгий закон **`parallel = 1`**: несмотря на то что `P3.5` и `P3.6` опираются на общий фундамент `P3.4` без прямого ребра между собой, Супервизор исполняет и сливает их строго последовательно (`git merge --ff-only`), полностью исключая коллизии миграций БД, `pubspec.lock` и индекса `architecture/generated/ast-facts.json`.

---

## 3. Сводная матрица карточек Phase 03 (`ADR-075`)

P3.1 фиксирует типы метаданных и правила ключей. На P3.2 Hydrogen кодирует план счетов по утверждённому перечню. Для P3.3 сохраните идентификатор факта и одинаковый набор сумм для трёх книг. Повтор факта и красное сторно проверьте на том же наборе до передачи результата закрытию месяца.

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P3.1` | [`P3.1-metadata-6primitives-gapless-num-and-16slot-guard.md`](./P3.1-metadata-6primitives-gapless-num-and-16slot-guard.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P2.7` | `parallel = 1` | `M1` |
| `P3.2` | [`P3.2-coa-94n-offbalance-000ob-and-blake3-dimensions.md`](./P3.2-coa-94n-offbalance-000ob-and-blake3-dimensions.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `agy/gemini-4-carbon-medium` | `P3.1` | `parallel = 1` | `M1` |
| `P3.3` | [`P3.3-multibook-universal-journal-recon-bridge-and-storno.md`](./P3.3-multibook-universal-journal-recon-bridge-and-storno.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-xhigh` | `codex/gpt-6.2-astra (high)` | `P3.2` | `parallel = 1` | `M1` |
| `P3.4` | [`P3.4-settlement-allocation-engine-60-62-and-76av-clearing.md`](./P3.4-settlement-allocation-engine-60-62-and-76av-clearing.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P3.3` | `parallel = 1` | `M1` |
| `P3.5` | [`P3.5-5date-period-locks-pbu22-art54-and-ukd-isf-routing.md`](./P3.5-5date-period-locks-pbu22-art54-and-ukd-isf-routing.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P3.4` | `parallel = 1` | `M1` |
| `P3.6` | [`P3.6-multimode-fx-revaluation-pbu3-363fz-and-usn-spread.md`](./P3.6-multimode-fx-revaluation-pbu3-363fz-and-usn-spread.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `codex/gpt-6.2-astra (medium)` | `P3.4` | `parallel = 1` | `M1` |
| `P3.7` | [`P3.7-month-close-dag-pbu18-3channel-and-m1-hr-lite.md`](./P3.7-month-close-dag-pbu18-3channel-and-m1-hr-lite.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P3.5, P3.6` | `parallel = 1` | `M1` |

---

## 4. Критерий приёмки `Phase GREEN Auditor` (после слияния `P3.7`)

Сразу после `git merge --ff-only` карточки `P3.7` Супервизор запускает свежего не-авторского **`Phase GREEN Auditor` (`effort=xhigh`)** поверх `:ro` архива `bwrap --unshare-all --ro-bind` (`0 .git`). Фаза `Phase 03` получает статус **`GREEN`** тогда и только тогда, когда выполнены все 7 условий:

1. **Кросс-провайдерная чистота квитанций (`ADR-075`):** в `${AIFINA_SUPERVISOR_STATE_DIR}/reviews/review-attempts.jsonl` присутствуют валидные квитанции `APPROVED` (или верифицированные `CONDITIONAL_PASS_MECHANICAL` с `0` открытых замечаний) для всех 7 задач `P3.1..P3.7`; для каждой пары соблюдено `executor_provider != reviewer_provider`, `round3 == 0`.
2. **Негативная канарейка и линтеры (`17/17`):** `dart run tools/gates/canary_lint_gate.dart --expect=17` подтверждает срабатывание всех 17 правил `axioma_lints` (`AxiomaNoDoubleMoney`, `AxiomaNoTaxLiterals`, `AxiomaNoTemporalUpdate`, `AxiomaPairedRlsRequired`, `AxiomaPiiZeroLedger` и др.), а `dart analyze --fatal-infos --fatal-warnings` на всём workspace возвращает `0` предупреждений.
3. **Неприкосновенность эталонов и SDK:** `tools/statutory_harness/vectors/**` и `../packages/erp-sdk/**` не имеют несанкционированных диффов относительно базового коммита фазы; в `erp-sdk` `0` вхождений идентификатора `aifina`.
4. **Двусторонний паритет СУБД (`T01..T14`) и мутации RLS (`M01..M14`):** все интеграционные и сквозные потоки `E2E-01 .. E2E-06` (`PostingPipeline`, `Red Storno`, `SettlementAllocationEngine`, `LateDocumentRouter`, `FxRevaluation`, `MonthCloseDAG`, `Pbu18BalanceService`, `M1 HR Lite`) проходят с `skipped == 0` идентично на `SQLite 3 STRICT WAL` и `PostgreSQL 19.0` под ролью `axioma_app (NOBYPASSRLS)`; `rls_mutation_suite.dart` убивает все `14/14` мутантов на новых таблицах `party_*`, `doc_*`, `inv_availability_slot`, `fin_*`, `tax_deferred_balance_snap`, `hr_*`, `pay_*`.
5. **Алгебраическая сходимость `StatefulPropertyTest` (`kiri_check`):** не менее `1 000` случайных последовательностей по `200` команд подтверждают закон `online_projection === rebuild_from_genesis`, обратимость Красного сторно, отсутствие дедлоков на 16-полосном `inv_availability_slot` и замках договоров (`F01..F03`), а также нулевое зависание копеек на `76.АВ`/`76.ВА` и при распределении Хамильтона.
6. **Актуальность AST-индекса контекста:** `dart run tools/ctx/bin/ctx.dart verify-freshness` подтверждает побайтовое совпадение `architecture/generated/ast-facts.json` с текущим деревом модулей.
7. **Покрытие ядра (`H10 >= 90%`):** линейное покрытие `modules/core-org-parties`, `modules/ledger-accounting` и Stage 1 контура `configurations/conf-payroll-hr` составляет `>= 90.0%` при неизменном SHA-256 дерева исходников до и после прогона.

Порог `first_pass >= 85%` служит ориентиром для настройки следующих назначений. Супервизор записывает фактическую долю по всем закрытым карточкам фазы в `${AIFINA_SUPERVISOR_STATE_DIR}/plan-retrospective-log.jsonl`. Статус GREEN определяется квитанциями и выполнением проверок качества.

### Повторная проверка на итоговом коммите фазы

Супервизор выполняет блок из корня отдельного чистого worktree итогового `CANDIDATE_SHA` с тестовыми SQLite и PostgreSQL. В пакет для read-only аудитора входят SHA, вывод команд, коды возврата и доказательства по перечисленным выше условиям. Аудитор сверяет их с квитанциями карточек.

```bash
set -euo pipefail
test "$(git rev-parse --verify HEAD)" = "${CANDIDATE_SHA:?Укажите итоговый SHA фазы}"
test -z "$(git status --porcelain)"
dart run tools/gates/canary_lint_gate.dart --expect=17
dart run tools/ctx/bin/ctx.dart verify-freshness
dart run tools/gates/run_tests_zero_skip.dart --packages=modules/core-org-parties,modules/ledger-accounting,configurations/conf-payroll-hr --tags=sqlite,pg,property
dart run tools/gates/rls_mutation_suite.dart --expect-killed=14
```
