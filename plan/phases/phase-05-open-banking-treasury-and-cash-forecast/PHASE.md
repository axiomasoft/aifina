# Phase 05 — Банк-клиент OpenAPI, Сверка эквайринга `57.03`, Казначейство и Прогноз ДДС

> **Архитектурный оверрайд ([`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md)):** Весь домен банковских счетов, дедупликации выписок, платёжных заявок, казначейства, платёжного календаря и квантильного прогноза ДДС реализуется в универсальном Rust Core крейте `crates/aifina-rs/crates/aifina-treasury` (Уровень 4 DAG, `#![forbid(unsafe_code)]`, `0%` странового хардкода), а страновые адаптеры РФ (Топ-6 банков OpenAPI/ФАПИ ЦБ, `Proxyma` ГОСТ mTLS, СБП, Приказ № 58н, специфика `57.03`/425-ФЗ и календарь ЕНС) изолированы в `packs/ru/connector/bank/` за контрактом `BankConnectorPort` (`crates/aifina-rs/crates/aifina-ports`) и каталогами `packs/ru/atcp/`. Парсеры выписок (`1CClientBankExchange 1.02/1.03`, `ISO 20022`, `CSV/XLSX` на `calamine >= 0.39.0`) исполняются в песочнице `crates/aifina-rs/crates/aifina-parser-sandbox`, HTTP-маршруты `/api/v1/bank/*`, `/api/v1/treasury/*`, `/api/v1/webhooks/bank/*` живут в `crates/aifina-rs/crates/aifina-api` (`Axum 0.8 + utoipa 6`), а Dual-DB хранение — в `aifina-store-pg` (PG 19 `FORCE RLS`) и `aifina-store-sqlite` (`sqlite3mc 2.7.1`, SQLite ≥ 3.54 `STRICT`). `0%` серверного Dart, `0%` ручного C11 FFI и `0%` HTTP бизнес-сайдкара.

> **Фаза программы AiFina 2.0:** `Phase 05` (`6` механических карточек `P5.1 .. P5.6`, профиль `--profile=m1-core` и `--profile=full`)
> **Целевой репозиторий:** `/home/vostrikov/projects/aifina` (`parallel = 1`, последовательные кандидат-ветки с `git merge --ff-only`)
> **Нормативные источники истины:** [`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md) · [`specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md`](../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`specs/v2/02-universal-tax-engine-and-packs.md`](../../specs/v2/02-universal-tax-engine-and-packs.md) · [`specs/v2/04-execution-sequence-and-jit-playbook.md`](../../specs/v2/04-execution-sequence-and-jit-playbook.md) · [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](../../EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) · [`domains/03-open-banking-treasury-and-cash-forecasting.md`](../../domains/03-open-banking-treasury-and-cash-forecasting.md) · [`decisions/05-edo-ukep-archive-and-bank-treasury.md`](../../decisions/05-edo-ukep-archive-and-bank-treasury.md) (`ADR-037..ADR-040`) · [`specs/ddl/03-tax-fsbu-ens-bank-and-edo-tables.md`](../../specs/ddl/03-tax-fsbu-ens-bank-and-edo-tables.md) · [`specs/flows/03-bank-sbp-acquiring-edo-upd503-and-1c-migration.md`](../../specs/flows/03-bank-sbp-acquiring-edo-upd503-and-1c-migration.md) · [`specs/contracts/01-rest-openapi-v1-and-relic-wire-envelope.md`](../../specs/contracts/01-rest-openapi-v1-and-relic-wire-envelope.md) · [`specs/contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md`](../../specs/contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md)

---

## 1. Цель фазы и архитектурные инварианты

`Phase 05` реализует промышленный универсальный домен казначейства, банковских выписок, платёжных заявок и прогнозирования ДДС (`crates/aifina-rs/crates/aifina-treasury`, Уровень 4 DAG) в связке с изолированным страновым банковским коннектором РФ (`packs/ru/connector/bank/` + `packs/ru/atcp/`), песочницей парсеров выписок/реестров (`crates/aifina-rs/crates/aifina-parser-sandbox` + `crates/aifina-rs/crates/aifina-xml-xsd`), Dual-DB репозиториями (`aifina-store-pg` + `aifina-store-sqlite`) и маршрутами `/api/v1/bank/*`, `/api/v1/treasury/*`, `/api/v1/webhooks/bank/*` в едином Rust-хосте `crates/aifina-rs/crates/aifina-api` (`Axum 0.8 + utoipa 6`) со 100% расчётным паритетом между `Cloud SaaS`, `Local Server On-Prem` и `Standalone Desktop` (`0` ветвлений `if is_cloud` в доменном коде).

### Незыблемые инварианты `Phase 05`
1. **`INV-NO-IO-IN-TX` и двухконтурный `OAuth2 Refresh-Fencing` (`P5.1`):** ни один внешний HTTP/mTLS вызов к банкам не открывается внутри транзакции СУБД (`TenantTx` / SQLite tx). Одноразовые `refresh_token` СберБизнес ID, ВТБ ФАПИ и Т-Банка защищены монопольным лизингом `fencing_token_seq` в `sync_authority` (`TTL = 15s`), повторным чтением `token_generation` под замком и CAS-записью `SecretRef` в `Proxyma` (`0` паролей ДБО и `0` ключей подписи списания в БД `AiFina`). Все адаптеры банков РФ изолированы в `packs/ru/connector/bank/` за чистым трейтом `BankConnectorPort` (`crates/aifina-ports`) с `0` методов авто-списания.
2. **`INV-BNK-01 .. INV-BNK-04` — `Zero-Float`, `PrefixedUlid`, изоляция холдов и сохранение платежей-близнецов (`P5.2`):** все суммы хранятся строго в `i64` minor units (`Money { minor: i64, currency }`, на проводе RFC 8785 JCS строго `{"currency":"RUB","minor":"1250050"}`), ставки и вероятности — в `RationalRate (rate_num, rate_den)` с явным `RoundingMode` (без `Default`) либо `rate_nano (10^9)` для общих долей, первичные ключи — `PrefixedUlid` (`pay_01J...`, `org_01J...`, `pty_01J...`, `acc_01J...`, `jrn_01J...`, `doc_01J...`, `tax_01J...`). Записи `PENDING_HOLD` уменьшают оперативный остаток `B_0^free`, но физически отсечены от `fin_journal_entry` и налоговых регистров (`journal_entry_id IS NULL`). Слот `dedup_slot_key = SHA256(econ_fp || '|' || occurrence_seq)` с `lstrip_zeros(doc_no)` сохраняет `K >= 2` реальных парных платежей дня и склеивает каналы `.txt -> OpenAPI` на месте (`L2 Upsert-Enrich`) без дублирования проводок. Парсеры `1CClientBankExchange 1.02/1.03` и `ISO 20022` работают внутри `aifina-parser-sandbox` (`quick-xml >= 0.41.0`, `encoding_rs`). Недоверенное поле `untrusted_purpose_raw` изолировано меткой `taint_source = 'untrusted_external'`, тегами `[[UNTRUSTED_BANK_MEMO]]` и `FrozenPlanBounds` (`tools = []`).
3. **`INV-BNK-05` — Приказ Минфина № 58н и 3-барьерный `Money Execution Ban` (`P5.3`, `INV-ASSIST-1`):** правила реквизитов полей `101..110`, `20` (`1..5`), `22` и маркера `//ВЗС//` читаются из подписанного пакета `packs/ru/atcp/catalogs/payment_58n_rules.json` (`0` налоговых/казначейских литералов в Core; на ЕНП за себя строго `101='01'`, `102='0'`, `105='0'`, `payee_kpp='770701001'`, `104='18201061201010000510'`). Ни один ИИ-агент, MCP-клиент (`rmcp`) или сага не способны подписать или выгрузить платёжное поручение в банк: способности `bank.payment.sign_send`, `bank.draft.push_signed` и `bank.draft.push_unsigned` имеют `ai_forbidden = true` в `aifina-authz` PDP (`2 мкс`), `BankConnectorPort::push_payment_order_draft` на уровне типа компилятора Rust требует `&HumanActorProof` (**0 auto-debit методов!**), а `DraftOnlyEgressEnforcer` + `Proxyma DraftOnlyPayloadGuard` вырезают подписи и блокируют URI `/sign`.
4. **`INV-BNK-06` — Счёт `57.03`, НДС `22%` на эквайринг с `2026-01-01` (425-ФЗ) vs льгота СБП и брутто-доход УСН (`P5.4`):** двухпроходный `AcquiringReconciliationEngine` в `aifina-treasury` сводит чеки ККТ (`S1`), послиповые реестры (`S2`, парсинг CSV/XLSX строго через `aifina-parser-sandbox` на `calamine >= 0.39.0` с барьером `128 MiB`) и выплаты на `51` (`S3`) через `QRC/RRN` и решатель `SubsetSumShiftSolver` выходных смен в `i64`. Страновой адаптер `packs/ru/connector/bank` + `aifina-tax` применяет к комиссиям карточного эквайринга и BNPL входной НДС **22%** (`RationalRate(22, 122)` из `.atcp`, `19.04` по сводному УПД банка), освобождает комиссии переводов СБП ЦБ РФ по пп. 3 п. 3 ст. 149 НК РФ (`bank_fee_vat22_minor = 0`), а `CashBasisSplitEvent` эмитирует в Графу 4 КУДиР УСН полную брутто-выручку `net_payout_minor + fee_total_minor`.
5. **Адаптивное казначейство, ст. 855 ГК РФ и защита целевых счетов `55.ИГК` / `55.03` (`P5.5`):** автомат `trs_payment_request` в `aifina-treasury` поддерживает `SOLO_FASTTRACK` (1 клик + синхронный след `authz.sod.advisory_bypass` в `sys_audit_record`) и `CONTROLLED_MATRIX` (резерв `trs_bdds_limit`, строгий `SoD` в `aifina-authz` по физическому `principal_id` `SOD-01..SOD-03`, `SOD-06`, неотключаемый `SOD-08` ст. 86 НК РФ, кворум `DualControlObligation` и эскалация 24 ч), а 3D Платёжный календарь ранжирует списания по очередям `1..5` ст. 855 ГК РФ и блокирует нецелевое расходование со спецсчетов `55.ИГК` и безотзывных депозитов `55.03`.
6. **`INV-TRS-01` — Монотонность 6-слойного прогноза ДДС `P10 <= P50 <= P90` (`P5.6`):** на каждом дне горизонта `t = 1..30` и `t = 1..90` выполняется `min_balance_p10_minor <= min_balance_p50_minor <= min_balance_p90_minor`, свободный остаток `B_0^free` очищен от `55.ИГК`, транзитной валюты `52.тр` (`fx_control_pending`), корпкарт `55.04`, безотзывных вкладов `55.03` и арестов ст. 76 НК РФ, налоговая копилка синхронизирована с ЕНС `68.90` через адаптер `packs/ru/connector/bank` (`25/28`, `3/5`, `30.12`, СФР `15`), а дебиторка со сроком просрочки `age > 45` дней обнуляется (`s_aging_bps = 0`) в `P10` и `P50`.
7. **Парный `FORCE RLS` и паритет СУБД (`T01..T14`):** все таблицы `bnk_*` и `trs_*` защищены парными `RESTRICTIVE + PERMISSIVE` политиками PostgreSQL 19 `FORCE ROW LEVEL SECURITY` (`aifina-store-pg`, `M01..M14`) и побайтово идентично работают на `SQLite >= 3.54 WAL STRICT` (`aifina-store-sqlite`, `sqlite3mc 2.7.1`).

---

## 2. Граф зависимостей карточек `Phase 05` (DAG)

```mermaid
flowchart LR
    P37["P3.7 MonthCloseDAG и ПБУ 18/02 (Phase 03)"]
    P45["P4.5 ru.atcp + packs/ae Parity и 324 вектора (Phase 04)"]
    P48["P4.8 ЕНС 68.90, 1110355 и 4-проходная сверка (Phase 04)"]

    P51["P5.1 BankConnectorPort, aifina-treasury OAuth Fencing и packs/ru/connector/bank Топ-6 + Proxyma ГОСТ mTLS"]
    P52["P5.2 5-уровневый StatementDedup, sandbox-парсер 1C 1.03/ISO 20022 и Tainted-категоризатор"]
    P53["P5.3 Генератор/валидатор 58н (packs/ru) + 3-барьерный запрет платежей ИИ"]
    P54["P5.4 Сверка эквайринга и СБП на 57.03 (subset-sum, calamine sandbox и НДС 22% 425-ФЗ)"]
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

`P5.1` фиксирует порт `BankConnectorPort` (`crates/aifina-ports`), координатор `OAuthRefreshFencingCoordinator` (`crates/aifina-treasury`) и страновую транспортную границу банков РФ (`packs/ru/connector/bank/`). Для `P5.2` исполнитель проверяет входную выписку с дубликатом и близнецами через песочницу `aifina-parser-sandbox` и ожидаемую инвариантную запись в `bnk_statement_tx`. Для `P5.3` отдельно подтверждается отказ AI до передачи поручения в `BankConnectorPort::push_payment_order_draft`. `P5.6` использует принятые денежные ряды и результат календаря `P5.5`, сохраняя исходные суммы в `i64` minor units.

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
2. **Неприкосновенность эталонов и границ (`D6-2`):** хеш-манифест `tools/statutory_harness/vectors.lock.json` и весь корпус `tools/statutory_harness/vectors/**` (включая семейство `09_acquiring_57_03_vat22_sbp`) побайтово совпадают с принятым корпусом `P4.5` на входном SHA фазы. В `crates/aifina-rs/crates/aifina-treasury/src/**` и `crates/aifina-rs/crates/aifina-ports/src/**` `0` страновых токенов, `0` `f32`/`f64`, `0` `unsafe`, `0` auto-debit методов.
3. **Негативная канарейка `aifina-ci` и 8-уровневый DAG (`D6-3`):** `aifina-ci canary` завершается за `< 10 с` со строгой биекцией всех правил (`L01..L17` + Country-Token Ban + Reuse First Guard + `pooler_tx_lint`), `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings` и `aifina-ctx verify-freshness` возвращают `EXIT 0`.
4. **Двухдиалектный паритет и RLS-мутанты (`D6-5`):** все unit, integration и `proptest` тесты `aifina-treasury`, `aifina-pack-ru-bank` (`packs/ru/connector/bank`), `aifina-xml-xsd`, `aifina-parser-sandbox`, `aifina-api` проходят на `SQLite >= 3.54 WAL STRICT` (`sqlite3mc 2.7.1`) и `PostgreSQL 19.0 FORCE RLS` при `skipped == 0` (`aifina-ci zero-skip`), а RLS mutation suite убивает `14/14` мутантов `M01..M14` на всех таблицах `bnk_*` и `trs_*`.
5. **Сквозные потоки `E2E-13`, `E2E-14` и Golden-векторы `09_acquiring_57_03_vat22_sbp`:** полностью зелёный прогон гибридного банковского дня (`E2E-13`), пятнично-понедельничной сверки эквайринга/СБП (`E2E-14`), всех 18 эталонных векторов семейства `09_acquiring_57_03_vat22_sbp` с точностью `0` копеек и хаос-сценариев `F06` (PITR-анкер без двойного списания) и `F09` (обрыв связи со шлюзом банка без дублей).
6. **Готовность входа для `Phase 06` (`P6.1`):** в автогенерируемом `contracts/openapi/aifina-v1.openapi.json` (`utoipa 6`) активны все 15 маршрутов групп `/api/v1/bank/*` и `/api/v1/treasury/*`, генератор динамических QR СБП и ГОСТ `ST00012` доступен для первичных счетов `5.01`, а снимок прогноза ДДС `trs_cash_forecast_snap` готов принимать графики аренды ФСБУ 25/2018.

Порог `first_pass >= 85%` служит ориентиром для настройки следующих назначений. Супервизор записывает фактическую долю по всем закрытым карточкам фазы в `${AIFINA_SUPERVISOR_STATE_DIR}/plan-retrospective-log.jsonl`. Статус GREEN определяется квитанциями и выполнением проверок качества.

### Повторная проверка на итоговом коммите фазы

Супервизор выполняет блок из корня отдельного чистого worktree итогового `CANDIDATE_SHA` с тестовыми SQLite и PostgreSQL 19. В пакет для read-only аудитора входят SHA, вывод команд, коды возврата и доказательства по перечисленным выше условиям. Аудитор сверяет их с квитанциями карточек.

```bash
#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="${AIFINA_REPO_DIR:?candidate checkout required}"
MANIFEST="$REPO_DIR/crates/aifina-rs/Cargo.toml"
cd "$REPO_DIR"

test "$(git rev-parse --verify HEAD)" = "${CANDIDATE_SHA:?Укажите итоговый SHA фазы}"
test -z "$(git status --porcelain)"

cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" --workspace --all-targets -- -D warnings

cargo run --manifest-path "$MANIFEST" -p aifina-ci -- canary --expect-file "$REPO_DIR/tools/ci_canary_fixtures/expected_canary_hits.json"
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- lint
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- pooler-tx-lint
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- verify-corpus-lock --manifest "$REPO_DIR/tools/statutory_harness/vectors.lock.json"
cargo run --manifest-path "$MANIFEST" -p aifina-ctx -- verify-freshness

cargo test --manifest-path "$MANIFEST" -p aifina-xml-xsd -p aifina-parser-sandbox -- bank_1c iso20022 acquiring
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- zero-skip -- \
  cargo test --manifest-path "$MANIFEST" -p aifina-ports -p aifina-treasury -p aifina-pack-ru-bank -p aifina-api
cargo test --manifest-path "$MANIFEST" -p aifina-pack-ru-bank --test statutory_family_09_acquiring_tests
cargo test --manifest-path "$MANIFEST" -p aifina-store-pg --test rls_mutation_bnk_trs_tests

"$REPO_DIR/tools/bin/aifina-gate.sh" fast
```
