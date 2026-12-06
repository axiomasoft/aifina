# Phase 03 — Метаданные (`org`, `parties`, `studio` baseline) и Мультикнижная Главная Книга (`crates/aifina-ledger`, Zero-Reposting Universal Journal)

> **Архитектурный оверрайд ([`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md)):** Фаза полностью переведена на **Толстый `Unified Rust Core` (Edition 2024, `#![forbid(unsafe_code)]`)** без серверного Dart. Реализуются Core SDK крейты `crates/aifina-rs/crates/{aifina-org,aifina-parties,aifina-ledger}`, базовый метаданный контур `crates/aifina-rs/crates/aifina-studio` (`cst_record`, `cst_module_link`), декларативный профиль Плана счетов 94н в `packs/ru/data/coa/` и Stage 1 `M1 HR Lite` в `configs/payroll/` (`aifina-config-payroll`) с побайтовым паритетом `PostgreSQL 19.0` (`aifina-store-pg`) и `SQLite 3.54+ STRICT WAL` (`aifina-store-sqlite`, `sqlite3mc 2.7.1`).

> **Фаза дорожной карты:** `Phase 03` (`M1 Core`, карточки `P3.1 .. P3.7`)
> **Репозиторий исполнения:** `/home/vostrikov/projects/aifina` (`parallel = 1`, `Immutable CANDIDATE_SHA · git merge --ff-only`)
> **Входной рубеж:** `P2.7` (`Phase 02 GREEN`: `aifina-store-pg`, `Tiered PG 19`, парный `FORCE RLS`, `aifina-authz`, `PII Vault` 152-ФЗ, `.axlic`, конвейер бухфирмы)
> **Выходной рубеж:** `P3.7` + вердикт `Phase GREEN Auditor` (`effort=xhigh` в изолированной `:ro` песочнице `bwrap`) — открывает `P4.1` (Универсальный `aifina-tax` + `packs/ru` `.atcp`/`.wasm`) и `P5.1` (`aifina-treasury`)
> **Нормативные источники:** [`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md) · [`specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md`](../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`specs/v2/03-studio-managed-forms-and-3level-sdk.md`](../../specs/v2/03-studio-managed-forms-and-3level-sdk.md) · [`specs/v2/04-execution-sequence-and-jit-playbook.md`](../../specs/v2/04-execution-sequence-and-jit-playbook.md) · [`MODULE-NAMING-AND-BOUNDARIES.md`](../../MODULE-NAMING-AND-BOUNDARIES.md) · [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](../../EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) · [`01-metadata-kernel-and-triple-book-gl.md`](../../domains/01-metadata-kernel-and-triple-book-gl.md) · [`03-metadata-ledger-and-zero-reposting.md`](../../decisions/03-metadata-ledger-and-zero-reposting.md) (`ADR-017..ADR-024`) · [`07-payroll-hr-zup-and-ndfl.md`](../../decisions/07-payroll-hr-zup-and-ndfl.md) (`ADR-047`) · [`00-conventions-types-triggers-and-rls-templates.md`](../../specs/ddl/00-conventions-types-triggers-and-rls-templates.md) · [`02-core-org-parties-pii-and-ledger-tables.md`](../../specs/ddl/02-core-org-parties-pii-and-ledger-tables.md) · [`01-posting-red-storno-advance-clearing-and-late-docs.md`](../../specs/flows/01-posting-red-storno-advance-clearing-and-late-docs.md) · [`01-formal-accounting-and-tax-invariants.md`](../../specs/safety/01-formal-accounting-and-tax-invariants.md)

---

## 1. Цель фазы и незыблемые архитектурные инварианты

Цель **Phase 03** — реализовать в Cargo workspace `crates/aifina-rs` ядро прикладных метаданных 2.0 и неизменяемую Мультикнижную Главную книгу (`Zero-Reposting Universal Journal`):
- **Слой 2 Core SDK (`aifina-org`, выделенный `aifina-parties` по модели SAP Business Partner с `PartyId` `pty_01J...`):** навсегда разрывает цикл `ledger ↔ docs` и изолирует справочники, договоры, ISO 6523 и `ext_identity_link` от первички и налогов.
- **Базовый контур `aifina-studio` (`cst_record`, `cst_module_link`):** Zero-DDL расширение системных и пользовательских сущностей (`0 ALTER TABLE` на таблицах ядра), 6 примитивов метаданных, бездырочный нумератор и 16-полосный `StripedBalanceGuard`.
- **Слой 3 Core SDK (`aifina-ledger`):** декларативный профиль Плана счетов 94н (хранимый как данные в `packs/ru/data/coa/`, **не зашитый в `aifina-tax`**), забаланс `000.OB`, дедуплицированные субконто `BLAKE3`, мультикнижный Универсальный Журнал (`RSBU`/`MGMT`/`MGMT_ELIM`), `fin_entry_seal` + `fin_storno_ceiling`, Красное сторно, `SettlementAllocationEngine` (`60/62/76.АВ/76.ВА` через `MoneyAllocation` с явным `RoundingMode`), 5-мерный вектор дат и замки периодов, мультирежимная переоценка валют, идемпотентный `MonthCloseDAG` и 3-канальный балансовый ПБУ 18/02 № 121н (`pnl_99`/`oci_83`/`equity_84`).
- **Слой 8 Конфигурация `configs/payroll` (`aifina-config-payroll` Stage 1 `M1 HR Lite`):** каноническое разделение `hr_person != hr_employment`, `hr_pii_vault` и двумерный `pay_calc_register` без миграции DDL при включении полного ЗУП в Фазе 11.

Все записи проходят строго через `CommandBus`, все аналитические чтения — через `SemanticQuery`, все первичные ключи — типизированные `PrefixedUlid` (`ten_`, `org_`, `pty_`, `usr_`, `acc_`, `jrn_`, `doc_`, `tax_`, `stk_`, `ast_`, `pay_`, `cmd_`, `cst_`, `ext_`), денежные суммы — `Money { minor: i64, currency }` (`{"currency":"RUB","minor":"1250050"}` на всех JCS/JSON швах) с побайтовым паритетом исполнения в `PostgreSQL 19.0` (`aifina-store-pg`, `sqlx 0.9`, `ENABLE + FORCE ROW LEVEL SECURITY`) и `SQLite 3.54+` (`aifina-store-sqlite`, `rusqlite` + `sqlite3mc 2.7.1`, `STRICT + WAL`).

### Железные инварианты фазы (`D6-5 Hard Stop` при любом нарушении)

1. **`I1a + I1b` (Двойной партиционированный баланс и мост `000.OB`):** каждая проводка содержит `COUNT(lines) >= 2` и одновременно соблюдает равенство дебета и кредита внутри балансовых счетов `01..99` (`I1a`) и внутри забалансовых счетов `001..012` в паре с техническим мостом `000.OB` (`I1b`). Скрещивание баланса с забалансом и прямой постинг в синтетические счета-группы (`60`, `62`, `76`, `90`, `91`, `99`, `is_postable = false`) физически заблокированы в Rust (`aifina-ledger`) и триггерах `fin_entry_seal` обеих СУБД (`SYNTHETIC_ACCOUNT_POSTING`, `DDL 00 T12`).
2. **`I2` (`100% Append-Only WORM` и печать `BFO_APPROVED_SEALED`):** физические `UPDATE` и `DELETE` на `fin_journal_entry`, `fin_journal_line`, `fin_entry_seal`, `fin_settlement_batch`, `fin_settlement_leg` и закрытых периодах `pay_calc_register` запрещены триггерами `ERR_LEDGER_IMMUTABLE` / `ERR_WORM_IMMUTABLE`; темпоральные таблицы обновляются исключительно через `TemporalRepository::supersede()` (`ERR_TEMPORAL_UPDATE_FORBIDDEN`); статус периода `BFO_APPROVED_SEALED` (п. 9–10 ПБУ 22/2010) необратим навсегда (`ERR_SEALED_BFO_IMMUTABLE`).
3. **`I3` (Нативное Красное сторно `is_red_storno = true` и O(1) потолок `fin_storno_ceiling`):** сторно-ноги сохраняют исходный `side` (`debit` / `credit`) и `account_version_id` со строго неположительными копейками (`base_amount_minor <= 0`), вычитая ошибку из оборота исходной стороны без раздувания ОСВ; повторное полное сторно заблокировано частичным уникальным индексом, а сумма серии частичных сторно ограничена оригиналом через O(1) аккумулятор `fin_storno_ceiling` под ролью `axioma_ledger_guard` (`I3_STORNO_OVERFLOW`).
4. **`INV-FIN-03` (Копеечный мост сверки `MGMT P&L <-> RSBU P&L`):** три замкнутые книги (`RSBU`, `MGMT`, `MGMT_ELIM`) с налоговой оценкой `nu_amount_minor` на строках `RSBU` (`0` колонок ПР/ВР) связаны `posting_group_id` и 10 кодами `ReconBridgeCode`; на кодах `IDENTICAL`, `VAT_EXTRACTION_BRIDGE` и `TAX_NON_DEDUCTIBLE_PERM` расхождение доналогового P&L обязано быть тождественно равно `0` копеек (`ERR_RECON_BRIDGE_VIOLATION`).
5. **`INV-SETTLE-ZERO` (Клиринг `60/62` и телескопическая пропорция `76.АВ`/`76.ВА`):** под детерминированным C-order транзакционным замком договора `pg_advisory_xact_lock` движок `SettlementAllocationEngine` исполняет режимы `direct_on_pay`, `clearing_entry` и 4-ногий `retro_reclass` (плюс `DRMD` `REWIND_FULL` / `OPEN_REMAINDER_ONLY`) без перепроведения прошлых выписок, с делением через `MoneyAllocation` / `div_rounded` (`i128`) и явным `RoundingMode::HalfUp`, гарантируя `min(Dr 62.01, Cr 62.02) == 0`, `min(Cr 60.01, Dr 60.02) == 0` и 4-компонентный замок `open_amount_minor == 0 => open_vat_minor == 0 && open_bu_base_minor == 0 && open_nu_base_minor == 0` (`0` зависших копеек).
6. **`INV-CLOSE-IDEMP` и `INV-PBU18-BAL` (`MonthCloseDAG` + Приказ Минфина № 121н):** закрытие месяца `Stage 0..10` и реформация года `Stage 11` идемпотентны по `input_fingerprint` (перезапуск через пакетное `is_red_storno = true`), распределяют косвенные расходы через `MoneyAllocation` (Хамильтон / Largest-Remainder) и `CumulativeTargetPoster` без копеечных хвостов, закрывают счёт `26` по ФСБУ 10/2026 и разводят отложенные налоги `09`/`77` по 3 каналам `pnl_99 | oci_83 | equity_84` с выполнением нетавтологического тождества п. 20 ПБУ 18/02 (`ABS(residual) <= ceil(k / 2)`).
7. **Чистота типов, ацикличность DAG и изоляция эталонов:** `#![forbid(unsafe_code)]` во всех доменных крейтах, `0` `f32`/`f64` (`L01`), `0` дефолтного `RoundingMode` (`L02`), `0` зашитых налоговых ставок/датных порогов/странового хардкода в ядре (`L03`), `0` `ANYREF` (4 горячих слота + `open_item_id` + `BLAKE3` `fin_dimension_set`), `0` сырых ПДн в ГК (`L16`), строгий 8-уровневый DAG по Кану (`L09`) и абсолютный запрет модификации `tools/statutory_harness/vectors/**` (`D6-2`).

---

## 2. Ациклический граф зависимостей карточек Phase 03

```mermaid
flowchart LR
    P2_7["P2.7 (Phase 02 Exit: aifina-store-pg, aifina-authz, PII Vault & Partner Radar)"]
    P3_1["P3.1: aifina-org + aifina-parties (SAP BP) + aifina-studio (cst_*) + 6 примитивов, Gapless Num и 16-Slot Guard"]
    P3_2["P3.2: aifina-ledger CoA 94n (data profile), забаланс 000.OB (I1a+I1b) и BLAKE3 субконто"]
    P3_3["P3.3: Мультикнижный Журнал (RSBU/MGMT/ELIM), fin_entry_seal, INV-FIN-03 и Красное сторно (I3)"]
    P3_4["P3.4: SettlementAllocationEngine (60/62, retro_reclass и 76.АВ/76.ВА через MoneyAllocation)"]
    P3_5["P3.5: 5 дат (BusinessDate), 4 замка периода, ПБУ 22/2010, ст. 54 НК (20->25%) и УКД/ИСФ"]
    P3_6["P3.6: Мультирежимная FxRevaluation (i128 + rate_nano, ПБУ 3 vs 363-ФЗ НУ и спред УСН)"]
    P3_7["P3.7: MonthCloseDAG (Stage 0..11), 3-канальный ПБУ 18/02 (121н) и configs/payroll M1 HR Lite"]
    AUD["Phase 03 GREEN Auditor (xhigh :ro)"]

    P2_7 --> P3_1 --> P3_2 --> P3_3 --> P3_4
    P3_4 --> P3_5
    P3_4 --> P3_6
    P3_5 --> P3_7
    P3_6 --> P3_7
    P3_7 --> AUD
```

> [!IMPORTANT]
> Внутри монорепозитория `/home/vostrikov/projects/aifina` действует строгий закон **`parallel = 1`**: несмотря на то что `P3.5` и `P3.6` опираются на общий фундамент `P3.4` без прямого ребра между собой, Супервизор исполняет и сливает их строго последовательно (`git merge --ff-only`), полностью исключая коллизии миграций БД, `crates/aifina-rs/Cargo.lock` и индекса `architecture/generated/ast-facts.json`.

---

## 3. Сводная матрица карточек Phase 03 (`ADR-075`)

P3.1 фиксирует доменные крейты `aifina-org`, выделенный `aifina-parties` (`PartyId`), базовый `aifina-studio` (`cst_record`, `cst_module_link`) и 6 примитивов метаданных в `aifina-ledger`. На P3.2 загружается декларативный профиль Плана счетов 94н из `packs/ru/data/coa/` и строится дедупликация субконто `BLAKE3`. Для P3.3 сохраните сквозной `posting_group_id`, `fin_entry_seal` и одинаковый набор сумм для трёх книг; повтор факта и красное сторно с O(1) `fin_storno_ceiling` проверьте на том же наборе до передачи результата закрытию месяца.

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
2. **Негативная канарейка, Anti-Decay CI (`L01..L17`) и DAG по Кану:** `aifina-ci canary` за `< 10 с` подтверждает срабатывание всех антидеградационных правил (`EXIT 0`), `aifina-ci lint` и `aifina-ci pooler-tx-lint` возвращают `0` нарушений (вкл. строгую ацикличность 8-уровневого DAG крейтов `aifina-org`/`aifina-parties`/`aifina-ledger`/`aifina-studio`/`aifina-config-payroll`), а `cargo fmt --check` и `cargo clippy --workspace --all-targets -- -D warnings` возвращают `0` предупреждений.
3. **Неприкосновенность эталонов (`D6-2`):** `tools/statutory_harness/vectors/**` и `tools/statutory_harness/vectors.lock.json` проходят `aifina-ci verify-corpus-lock` без единого несанкционированного диффа.
4. **Двусторонний паритет СУБД (`T01..T14`) и мутации RLS (`M01..M14`):** все интеграционные и сквозные потоки `E2E-01 .. E2E-06` (`PostingPipeline`, `Red Storno`, `SettlementAllocationEngine`, `LateDocumentRouter`, `FxRevaluation`, `MonthCloseDAG`, `Pbu18BalanceService`, `M1 HR Lite`) проходят через `aifina-ci zero-skip` (`skipped == 0`) идентично на `SQLite 3.54+ STRICT WAL` (`aifina-store-sqlite`) и `PostgreSQL 19.0` (`aifina-store-pg`) под ролью `axioma_app (NOBYPASSRLS)`; `rls_mutation_suite` убивает все `14/14` мутантов на всех новых таблицах (`party_*`, `cst_*`, `doc_*`, `inv_availability_slot`, `fin_*`, `tax_deferred_*`, `tax_vat_170_proportion_snap`, `hr_*`, `pay_*`).
5. **Алгебраическая сходимость `proptest`:** не менее `1 000` случайных последовательностей по `200` команд подтверждают закон `online_projection === rebuild_from_genesis`, обратимость Красного сторно, отсутствие дедлоков на 16-полосном `inv_availability_slot` и замках договоров (`F01..F03`), а также нулевое зависание копеек на `76.АВ`/`76.ВА` и при распределении `MoneyAllocation` (Хамильтон).
6. **Актуальность AST-индекса контекста:** `aifina-ctx verify-freshness` подтверждает побайтовое совпадение `architecture/generated/ast-facts.json` (RFC 8785 JCS) с текущим деревом крейтов за `< 1 с`.
7. **Покрытие ядра (`H10 >= 90%`):** линейное покрытие `aifina-org`, `aifina-parties`, `aifina-ledger`, `aifina-studio` и Stage 1 `configs/payroll` (`aifina-config-payroll`) составляет `>= 90.0%` при неизменном SHA-256 дерева исходников до и после прогона.

Порог `first_pass >= 85%` служит ориентиром для настройки следующих назначений. Супервизор записывает фактическую долю по всем закрытым карточкам фазы в `${AIFINA_SUPERVISOR_STATE_DIR}/plan-retrospective-log.jsonl`. Статус GREEN определяется квитанциями и выполнением проверок качества.

### Повторная проверка на итоговом коммите фазы

Супервизор выполняет блок из корня отдельного чистого worktree итогового `CANDIDATE_SHA` с тестовыми `SQLite 3.54+` и `PostgreSQL 19.0`. В пакет для read-only аудитора входят SHA, вывод команд, коды возврата и доказательства по перечисленным выше условиям. Аудитор сверяет их с квитанциями карточек.

```bash
#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="${AIFINA_REPO_DIR:?candidate checkout required}"
MANIFEST="$REPO_DIR/crates/aifina-rs/Cargo.toml"
cd "$REPO_DIR"

test "$(git rev-parse --verify HEAD)" = "${CANDIDATE_SHA:?Укажите итоговый SHA фазы}"
test -z "$(git status --porcelain)"

cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" \
  -p aifina-org -p aifina-parties -p aifina-studio -p aifina-ledger -p aifina-config-payroll \
  --all-targets -- -D warnings

cargo run --manifest-path "$MANIFEST" -p aifina-ci -- canary --expect-file "$REPO_DIR/tools/ci_canary_fixtures/expected_canary_hits.json"
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- lint
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- pooler-tx-lint
cargo run --manifest-path "$MANIFEST" -p aifina-ctx -- verify-freshness

cargo run --manifest-path "$MANIFEST" -p aifina-ci -- zero-skip \
  --packages aifina-org,aifina-parties,aifina-studio,aifina-ledger,aifina-config-payroll
cargo test --manifest-path "$MANIFEST" -p aifina-store-pg --test rls_mutation_suite -- --nocapture

AIFINA_GATE_CARD="${AIFINA_GATE_CARD:-P3.7}" \
AIFINA_PLAN_DIR="${AIFINA_PLAN_DIR:-$REPO_DIR/plan}" \
  "$REPO_DIR/tools/bin/aifina-gate.sh" full
```
