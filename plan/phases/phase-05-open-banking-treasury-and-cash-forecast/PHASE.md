# Phase 05 — Банк-клиент OpenAPI, Сверка эквайринга `57.03`, Казначейство и Прогноз ДДС

> **Фаза программы AiFina 2.0:** `Phase 05` (`6` механических карточек `P5.1 .. P5.6`, профиль `--profile=m1-core` и `--profile=full`)
> **Целевой репозиторий:** `/home/vostrikov/projects/aifina` (`parallel = 1`, последовательные кандидат-ветки с `git merge --ff-only`)
> **Нормативные источники истины:** [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](../../EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) · [`domains/03-open-banking-treasury-and-cash-forecasting.md`](../../domains/03-open-banking-treasury-and-cash-forecasting.md) · [`decisions/05-edo-ukep-archive-and-bank-treasury.md`](../../decisions/05-edo-ukep-archive-and-bank-treasury.md) (`ADR-037..ADR-040`) · [`specs/ddl/03-tax-fsbu-ens-bank-and-edo-tables.md`](../../specs/ddl/03-tax-fsbu-ens-bank-and-edo-tables.md) · [`specs/flows/03-bank-sbp-acquiring-edo-upd503-and-1c-migration.md`](../../specs/flows/03-bank-sbp-acquiring-edo-upd503-and-1c-migration.md) · [`specs/contracts/01-rest-openapi-v1-and-relic-wire-envelope.md`](../../specs/contracts/01-rest-openapi-v1-and-relic-wire-envelope.md) · [`specs/contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md`](../../specs/contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md)

---

## 1. Цель фазы и архитектурные инварианты

`Phase 05` реализует промышленный домен открытого банкинга РФ, офлайн-обмена выписками, платёжного комплаенса Приказа Минфина № 58н, двухпроходного клиринга эквайринга/СБП/BNPL на счёте `57.03`, казначейского согласования и 6-слойного квантильного прогноза кассовых разрывов (`modules/bank-treasury` + расширение `crates/aifina-rs/crates/aifina-xml-xsd` и маршрутов `/api/v1/bank/*`, `/api/v1/treasury/*` в `apps/aifina-server`) со 100% расчётным паритетом между `Cloud SaaS`, `Local Server On-Prem` и `Standalone Desktop` (`0` ветвлений `if (isCloud)` в доменном коде).

### Незыблемые инварианты `Phase 05`
1. **`INV-NO-IO-IN-TX` и двухконтурный `OAuth2 Refresh-Fencing` (`P5.1`):** ни один внешний HTTP/mTLS вызов к банкам не открывается внутри транзакции СУБД. Одноразовые `refresh_token` СберБизнес ID, ВТБ ФАПИ и Т-Банка защищены монопольным лизингом `fencing_token_seq` в `sync_authority` (`TTL = 15s`), повторным чтением `token_generation` под замком и CAS-записью `SecretRef` в `Proxyma` (`0` паролей ДБО и `0` ключей подписи списания в БД `AiFina`).
2. **`INV-BNK-01 .. INV-BNK-04` — `Zero-Float`, изоляция холдов и сохранение платежей-близнецов (`P5.2`):** все суммы хранятся строго в `BIGINT` копеек (`AxiomaNoDoubleMoney`), ставки и вероятности — в `rateNano (10^9)`. Записи `PENDING_HOLD` уменьшают оперативный остаток `B_0^free`, но физически отсечены от `fin_journal_entry` и налоговых регистров (`journal_entry_id IS NULL`). Слот `dedup_slot_key = SHA256(econ_fp || '|' || occurrence_seq)` с `lstripZeros(doc_no)` сохраняет `K >= 2` реальных парных платежей дня и склеивает каналы `.txt -> OpenAPI` на месте (`L2 Upsert-Enrich`) без дублирования проводок. Недоверенное поле `untrusted_purpose_raw` изолировано меткой `taint_source = 'untrusted_external'`, тегами `[[UNTRUSTED_BANK_MEMO]]` и декодированием `tools = []`.
3. **`INV-BNK-05` — Приказ Минфина № 58н и 3-барьерный `Money Execution Ban` (`P5.3`, `INV-ASSIST-1`):** правила реквизитов полей `101..110`, `20` (`1..5`), `22` и маркера `//ВЗС//` читаются из подписанного `.atcp` (`AxiomaNoTaxLiterals`; на ЕНП за себя строго `101='01'`, `102='0'`, `105='0'`, `payee_kpp='770701001'`, `104='18201061201010000510'`). Ни один ИИ-агент, MCP-клиент или сага не способны подписать или выгрузить платёжное поручение в банк: способности `bank.payment.sign_send`, `bank.draft.push_signed` и `bank.draft.push_unsigned` имеют `ai_forbidden = true` в `axioma_authz` PDP (`2 мкс`), порт требует `HumanActorProof`, а `Proxyma DraftOnlyPayloadGuard` вырезает подписи и блокирует URI `/sign`.
4. **`INV-BNK-06` — Счёт `57.03`, НДС `22%` на эквайринг с `2026-01-01` (425-ФЗ) vs льгота СБП и брутто-доход УСН (`P5.4`):** двухпроходный `AcquiringReconciliationEngine` сводит чеки ККТ (`S1`), послиповые реестры (`S2`) и выплаты на `51` (`S3`) через `QRC/RRN` и решатель `bounded exact subset-sum` выходных смен. Комиссии карточного эквайринга и BNPL облагаются входным НДС **22%** (`19.04` по УПД банка), комиссии переводов СБП ЦБ РФ освобождены от НДС по пп. 3 п. 3 ст. 149 НК РФ (`bank_fee_vat22_minor = 0`), а `CashBasisSplitEvent` эмитирует в Графу 4 КУДиР УСН полную брутто-выручку `net_payout_minor + fee_total_minor`.
5. **Адаптивное казначейство, ст. 855 ГК РФ и защита целевых счетов `55.ИГК` / `55.03` (`P5.5`):** автомат `trs_payment_request` поддерживает `SOLO_FASTTRACK` (1 клик + след `advisory_bypass`) и `CONTROLLED_MATRIX` (резерв `trs_bdds_limit`, строгий `SoD` `SOD-01..SOD-03`, `SOD-08` ст. 86 НК РФ, кворум `dualControl` и эскалация 24 ч), а 3D Платёжный календарь ранжирует списания по очередям `1..5` ст. 855 ГК РФ и блокирует нецелевое расходование со спецсчетов `55.ИГК` и безотзывных депозитов `55.03`.
6. **`INV-TRS-01` — Монотонность 6-слойного прогноза ДДС `P10 <= P50 <= P90` (`P5.6`):** на каждом дне горизонта `t = 1..30` и `t = 1..90` выполняется `min_balance_p10_minor <= min_balance_p50_minor <= min_balance_p90_minor`, свободный остаток `B_0^free` очищен от `55.ИГК`, безотзывных вкладов `55.03` и арестов ст. 76 НК РФ, налоговая копилка синхронизирована с ЕНС `68.90` (`25/28`, `3/5`, `30.12`, СФР `15`), а дебиторка со сроком просрочки `age > 45` дней обнуляется (`S_aging = 0`) в `P10` и `P50`.
7. **Парный `FORCE RLS` и паритет СУБД (`T01..T14`):** все таблицы `bnk_*` и `trs_*` защищены парными `RESTRICTIVE + PERMISSIVE` политиками PostgreSQL 19 `FORCE ROW LEVEL SECURITY` (`AxiomaPairedRlsRequired`) и побайтово идентично работают на `SQLite 3 WAL STRICT` (`sqlite3mc 2.7.1`).

---

## 2. Граф зависимостей карточек `Phase 05` (DAG)

```mermaid
flowchart LR
    P37["P3.7 MonthCloseDAG и ПБУ 18/02 (Phase 03)"]
    P45["P4.5 ru-baseline-2026.atcp и 324 вектора (Phase 04)"]
    P48["P4.8 ЕНС 68.90, 1110355 и 4-проходная сверка (Phase 04)"]

    P51["P5.1 Коннекторы OpenAPI Топ-6 банков РФ, Proxyma ГОСТ mTLS и Refresh-Fencing"]
    P52["P5.2 4-уровневый StatementDedup, парсер 1C 1.03 и Tainted-категоризатор"]
    P53["P5.3 Генератор и валидатор 58н + 3-барьерный запрет платежей ИИ"]
    P54["P5.4 Сверка эквайринга и СБП на 57.03 (subset-sum и НДС 22% 425-ФЗ)"]
    P55["P5.5 Заявки Казначейства, матрица SoD и 3D Платёжный календарь"]
    P56["P5.6 6-слойный квантильный прогноз ДДС 30/90 дн. и Налоговая копилка ЕНС"]
    AUD["Phase 05 GREEN Auditor (Свежий :ro контекст Astra)"]

    P37 --> P51
    P51 --> P52
    P45 --> P53
    P52 --> P53
    P45 --> P54
    P52 --> P54
    P53 --> P55
    P54 --> P55
    P48 --> P56
    P55 --> P56
    P56 --> AUD
```

---

## 3. Сводная матрица карточек `Phase 05` (`ADR-075`)

P5.1 фиксирует API и тестовую транспортную границу банков. Для P5.2 Hydrogen получает входную выписку с дубликатом и ожидаемую единственную операцию. Для P5.3 отдельно покажите отказ AI до передачи поручения банковскому адаптеру. P5.6 использует принятые денежные ряды и результат календаря, сохраняя исходные суммы.

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P5.1` | [`P5.1-openapi-top6-ru-banks-proxyma-gost-and-fencing.md`](./P5.1-openapi-top6-ru-banks-proxyma-gost-and-fencing.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P3.7` | `parallel = 1` | `M1` |
| `P5.2` | [`P5.2-statement-dedup-4level-1c-txt-and-tainted-categorizer.md`](./P5.2-statement-dedup-4level-1c-txt-and-tainted-categorizer.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `agy/gemini-4-carbon-medium` | `P5.1` | `parallel = 1` | `M1` |
| `P5.3` | [`P5.3-order-58n-payment-builder-and-3barrier-ai-money-ban.md`](./P5.3-order-58n-payment-builder-and-3barrier-ai-money-ban.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P4.5, P5.2` | `parallel = 1` | `M1` |
| `P5.4` | [`P5.4-acquiring-sbp-5703-subset-sum-and-22pct-fee-vat.md`](./P5.4-acquiring-sbp-5703-subset-sum-and-22pct-fee-vat.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (medium)` | `P4.5, P5.2` | `parallel = 1` | `M1` |
| `P5.5` | [`P5.5-treasury-payment-requests-sod-and-payment-calendar.md`](./P5.5-treasury-payment-requests-sod-and-payment-calendar.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P5.3, P5.4` | `parallel = 1` | `M1` |
| `P5.6` | [`P5.6-quantile-cash-forecast-30-90d-and-ens-tax-reserve.md`](./P5.6-quantile-cash-forecast-30-90d-and-ens-tax-reserve.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `codex/gpt-6.2-astra (medium)` | `P4.8, P5.5` | `parallel = 1` | `M1` |

---

## 4. Критерий приёмки фазы (`Phase 05 GREEN Auditor`)

Строго после `git merge --ff-only` закрывающей карточки `P5.6` Супервизор запускает независимого **`Phase GREEN Auditor`** в свежем `:ro` контексте `bwrap --unshare-all --ro-bind` не-автора (`Astra`, `effort=high`) поверх чистого экспорта `git archive HEAD` (`0 .git`). Фаза `Phase 05` получает вердикт **`GREEN`** тогда и только тогда, когда одновременно подтверждены все 6 условий:

1. **Полнота и кросс-провайдерная чистота квитанций (`ADR-075`):** в `${AIFINA_SUPERVISOR_STATE_DIR}/reviews/review-attempts.jsonl` присутствуют подписанные квитанции `APPROVED` (либо валидированный `CONDITIONAL_PASS_MECHANICAL`) для всех 6 задач `P5.1 .. P5.6`, во всех парах соблюдено `executor_provider != reviewer_provider`, `round3 == 0`.
2. **Неприкосновенность эталонов и границ (`D6-2`):** хеш-манифест `tools/statutory_harness/vectors.lock.json` и весь корпус `tools/statutory_harness/vectors/**` (включая семейство `09_acquiring_57_03_vat22_sbp`) побайтово совпадают с принятым корпусом `P4.5` на входном SHA фазы. Супервизор сравнивает HEAD и изменение рабочего дерева каждого закреплённого upstream с его собственным входным снимком.
3. **Негативная канарейка и 17 AST-правил (`D6-3`):** `dart run tools/gates/canary_lint_gate.dart --expect=17` завершается за `< 10 с` со строгой биекцией всех 17 правил (включая `AxiomaNoDoubleMoney`, `AxiomaNoTaxLiterals`, `AxiomaAiForbiddenGuard`, `AxiomaTaintedInputIsolation`, `AxiomaPairedRlsRequired`), а `dart analyze --fatal-infos --fatal-warnings` и `cargo clippy --manifest-path crates/aifina-rs/Cargo.toml --all-targets -- -D warnings` возвращают `0` предупреждений.
4. **Двухдиалектный паритет и RLS-мутанты (`D6-5`):** все unit, integration и property тесты `modules/bank-treasury` и `crates/aifina-rs/crates/aifina-xml-xsd` проходят на `SQLite 3 WAL STRICT` и `PostgreSQL 19.0 FORCE RLS` при `skipped == 0`, а `rls_mutation_suite.dart` убивает `14/14` мутантов `M01..M14` на всех таблицах `bnk_*` и `trs_*`.
5. **Сквозные потоки `E2E-13`, `E2E-14` и Golden-векторы `09_acquiring_57_03_vat22_sbp`:** полностью зелёный прогон гибридного банковского дня (`E2E-13`), пятнично-понедельничной сверки эквайринга/СБП (`E2E-14`), всех 18 эталонных векторов семейства `09_acquiring_57_03_vat22_sbp` с точностью `0` копеек и хаос-сценариев `F06` (PITR-анкер без двойного списания) и `F09` (обрыв связи со шлюзом банка без дублей).
6. **Готовность входа для `Phase 06` (`P6.1`):** в реестре `OpenAPI 3.1.0` активны все 15 маршрутов групп `/api/v1/bank/*` и `/api/v1/treasury/*`, генератор динамических QR СБП и ГОСТ `ST00012` доступен для первичных счетов `5.01`, а снимок прогноза ДДС `trs_cash_forecast_snap` готов принимать графики аренды ФСБУ 25/2018.

Порог `first_pass >= 85%` служит ориентиром для настройки следующих назначений. Супервизор записывает фактическую долю по всем закрытым карточкам фазы в `${AIFINA_SUPERVISOR_STATE_DIR}/plan-retrospective-log.jsonl`. Статус GREEN определяется квитанциями и выполнением проверок качества.

### Повторная проверка на итоговом коммите фазы

Супервизор выполняет блок из корня отдельного чистого worktree итогового `CANDIDATE_SHA` с тестовыми SQLite и PostgreSQL. В пакет для read-only аудитора входят SHA, вывод команд, коды возврата и доказательства по перечисленным выше условиям. Аудитор сверяет их с квитанциями карточек.

```bash
set -euo pipefail
test "$(git rev-parse --verify HEAD)" = "${CANDIDATE_SHA:?Укажите итоговый SHA фазы}"
test -z "$(git status --porcelain)"
dart run tools/gates/canary_lint_gate.dart --expect=17
dart run tools/ctx/bin/ctx.dart verify-freshness
dart run tools/gates/verify_corpus_lock.dart --manifest=tools/statutory_harness/vectors.lock.json
cargo test --manifest-path crates/aifina-rs/Cargo.toml -p aifina-xml-xsd --test bank_1c_and_iso20022_tests
dart run tools/gates/run_tests_zero_skip.dart --package=modules/bank-treasury --tags=unit,sqlite,pg,property
dart run tools/statutory_harness/bin/run_statutory_gate.dart --family=09_acquiring_57_03_vat22_sbp --offline-xsd
dart run tools/gates/rls_mutation_suite.dart --module=bnk_trs --expect-killed=14
```
