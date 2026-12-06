# Phase 09 — Экосистемные швы (`crates/aifina-bridges`): `Billium` (`FinBridge`), `FlexCRM` (`apps/aifina-web` Web Component + `rmcp`), `AiResto` и `Agelto`

> **Архитектурный оверрайд ([`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md)):** Вся серверная и доменная логика экосистемных швов реализуется на **Rust** (`Edition 2024`, `#![forbid(unsafe_code)]`) в платформенном крейте **`crates/aifina-rs/crates/aifina-bridges`** (Уровень 7 DAG по [`v2/01`](../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md)), HTTP/MCP маршруты монтируются в **`crates/aifina-rs/crates/aifina-api`** (`Axum 0.8` + `utoipa 6` + `rmcp >= 3.12.1` без `chrono`), а встраиваемый виджет `<aifina-deal-invoices>` и полноэкранный слот бухгалтерии в `FlexCRM` поставляются как **нативный Web Component и тонкий React 19 / TS рендерер из `apps/aifina-web`** (полный отказ от серверного Dart и Flutter Web). Все страновые ставки и пороги РФ изолированы в `packs/ru` (`.atcp` v2 + `packs/ru.wasm`, `0` страновых токенов в `aifina-tax`).
> **Эшелон поставки:** `Stage 2 (M2 Ecosystem Bridges)`
> **Входной рубеж:** [`P8.7`](../phase-08-agentools-mcp-ai-copilots-and-airgap/P8.7-m1-core-qualification-harness-and-double-review-gate.md) (**M1 Core Release Gate** пройден с двойной подписью `Neon-XHigh + Astra-XHigh`).
> **Выходной рубеж фазы:** [`P9.6`](./P9.6-agelto-44fz-223fz-igk-treasury-and-55igk-shield.md) + вердикт `Phase GREEN Auditor`.
> **Нормативная база:** [`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md) · [`v2/01`](../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`v2/02`](../../specs/v2/02-universal-tax-engine-and-packs.md) · [`v2/03`](../../specs/v2/03-studio-managed-forms-and-3level-sdk.md) · [`v2/04`](../../specs/v2/04-execution-sequence-and-jit-playbook.md) · [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](../../EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) · [`ADR-064`](../../decisions/09-studio-sdk-agentools-and-ai.md) · [`ADR-066..ADR-069`](../../decisions/10-ecosystem-reghub-verification-and-swarm.md) · [`Домен 10`](../../domains/10-agentools-l3-mcp-ai-copilots-and-ecosystem-seams.md) · [`DDL-04`](../../specs/ddl/04-studio-ai-seams-and-configurations-tables.md) · [`S03.02`](../../specs/contracts/02-ecosystem-seams-finbridge-flexcrm-airesto-agelto.md) · [`Поток 04`](../../specs/flows/04-marketplace-sellers-payroll-zup-and-ecosystem-seams.md).

---

## 1. Цель фазы и незыблемые архитектурные инварианты

**Цель `Phase 09`** — подключить единое Rust-ядро `AiFina 2.0` (`crates/aifina-rs/crates/aifina-bridges`, `crates/aifina-rs/crates/aifina-api`, `apps/aifina-web`, `packs/ru`, `configs/payroll`) к четырём промышленным продуктам экосистемы Axioma (`Billium`, `FlexCRM`, `AiResto`, `Agelto`) по шине `flex-wire` без единого кросс-базового SQL-запроса и без переноса бухгалтерско-налоговой логики во внешние системы или UI.

### Сквозные инварианты фазы (`Phase 09 Invariants`)

1. **`INV-SEAM-ZERO-CROSS-DB` и изоляция идентификаторов (`ADR-003`, `ADR-004`, `v2/01 §2.2`):** нулевой доступ к чужим таблицам PostgreSQL (`billing.*`, `commerce.*`, `att_*`). Все межсистемные конверты канонизируются строго по RFC 8785 JCS (`aifina-core`, 440 векторов, `serde_jcs 0.1` запрещён), подписываются `PureEdDSA Ed25519` (`X-Axioma-Wire-Signature`), деньги представлены строго в `i64` минорных единицах (`Money { minor, currency }`, строкой `{"currency":"RUB","minor":"..."}` на проводе), а внешние `UUIDv7` и строковые `BIGINT` отображаются во внутренние `PrefixedUlid` (`org_`, `pty_`, `usr_`, `doc_`, `jrn_`, `ext_`) исключительно через `ext_identity_link` и `ext_identity_alias`.
2. **`INV-BILL-5` и `INV-BILL-6` (`FinBridge` `Billium <-> AiFina`, `ADR-066`):** входящие пакеты `billium.accounting.fact.v1` (`specRevision` `'2026-10' | '2026-12' | '2027-01'`) никогда не несут номеров счетов РСБУ. Денежные факты корреспондируют строго со счётом `62.02` (`VatLotTracker` `76.АВ`), начисления — со счётом `62.01` (строка `5б` УПД `5.03`, РБП `98.01 -> 90.01.1`), смыкаясь только через `allocation.applied` / `allocation.reversed`. Неизменный реплей на новом курсоре отсекается за `O(1)` (`NoopAlreadyApplied`), тогда как невалидные, `v2`-факты или конфликтующий payload с тем же `sourceFactRef` (`economic_content_sha256` mismatch -> `PAYLOAD_CONFLICT_SAME_FACT_REF`) паркуются в `finbridge_quarantine` без остановки курсора, но блокируют `PeriodCloseService::hard_close`. На едином `cursor_seq` выполняются тождества `Delta_62_01 === 0` и `Delta_62_02 === 0`.
3. **`INV-SIBLING-BOUNDARY` (`FlexCRM <-> AiFina`, `ADR-067`, `ADR-064`):** заголовок `X-Flex-Sibling-Token` (`PureEdDSA Ed25519`, `TTL <= 45s`, кластерный фильтр реплея `auth_jti_seen` `60s`, раздельная сверка `aifina_policy_epoch` против `crm_policy_epoch`) открывает транзакционный 1-RTT 8-GUC пролог `TenantTx` `FORCE RLS`. Микровкладка сделки `<aifina-deal-invoices>` собирается как нативный Web Component из `apps/aifina-web` (React 19 / Vite / TS `strict`) в двухуровневый бюджет `<= 25 КБ` (`25 600 B`) Brotli / `cold TTI <= 100 ms` (ориентир `<= 20 KiB` / `warm <= 50 ms`, `0 B` WASM, `ShadowRoot`, `ES2020 BigInt`), а полноэкранный слот `aifina.nav.accounting` монтирует тот же тонкий React 19 рендерер `apps/aifina-web` (`0%` Flutter Web). В `rmcp >= 3.12.1` (`pinnedMcpTools()`) общим CRM-агентам физически закрыты мутации ГК; снапшоты `ADVANCE_LOCK` фиксируют рублёвый курс аванса У.Е. по п. 4 ст. 153 НК РФ, а межсистемные саги `PHP 8.6 <-> Rust` компенсируются только через `Ledger::reverse` (`INV-ASSIST-7`).
4. **`INV-ATTENDANCE-DUAL-MODE` (`ADR-047`, `ADR-067`):** конверт `attendance.payroll_batch.v1` маршрутизируется по лицензионному слоту `aifina_ports::EntitlementPort`: `SUMMARY_GL_POSTINGS` (`k >= 3` сотрудников на строку, `party_id = None`) в базовом `M1 HR Lite` против `RAW_TIMESHEET_T13` в `pay_timesheet_t13` (`configs/payroll`) при активном `conf:payroll_zup` (с постановкой ретро-задачи в `pay_retro_recalc_queue` при `revision_no > prev`).
5. **`INV-RESTO-149-AND-5703` (`AiResto`, `ADR-069`):** смены `airesto.shift_close.v1` в `aifina-bridges::airesto` сверяются на счёте `57.03` по `RRN/QRC_ID` или `Subset-Sum` за `[T-5d..T]` с выделением входного НДС `22%` на комиссию карточного эквайринга (425-ФЗ), фудкост ТТК списывается по `FIFO/AVCO` (`QtyMicro`), инвентаризация кухни идёт по ФСБУ 28/2023, а `CateringTaxMonitor` контролирует 3 условия пп. 38 п. 3 ст. 149 НК РФ (`<= 3 млрд ₽`, доля `>= 70%`, РСВ `>=` Росстата ОКВЭД 56 по итогам `tax_year - 1`, пороги строго из `.atcp` `packs/ru`).
6. **`INV-IGK-EARMARK-SHIELD` (`Agelto`, `ADR-069`):** целевые спецсчета `55.ИГК` (`is_earmarked_igk = true`) и `55.04` по госконтрактам `44-ФЗ / 223-ФЗ` на 100% исключены из свободных денег `Free Cash` (`B_0^free`), затраты `20.01[ИГК]` изолированы через Zero-DDL `aifina-studio` (`cst_module_link`), строка `8` УПД `5.03` при приёмке в ЕИС несёт `igk_code` (офлайн XSD-валидация в `aifina-xml-xsd` + `aifina-parser-sandbox`), а нецелевые списания со счёта `55.ИГК` блокируются `IgkTreasuryEarmarkGuard` и в `CommandBus` (с `HumanActorProof` и `ai_forbidden = true`), и при импорте банковской выписки.

---

## 2. Граф зависимостей карточек фазы (`parallel = 1`)

```mermaid
flowchart LR
    P8_7["P8.7: M1 Core Release Gate (Double Review)"] --> P9_1["P9.1: FinBridge Billium в aifina-bridges (10 фактов, 98.01, карантин, сверка 62)"]
    P9_1 --> P9_2["P9.2: FlexCRM UI Federation (Sibling Token 45s + Web Component в apps/aifina-web)"]
    P9_2 --> P9_3["P9.3: Federated MCP rmcp, У.Е. ADVANCE_LOCK и сага PHP 8.6 <-> Rust"]
    P9_3 --> P9_4["P9.4: Двухрежимный мост табеля FlexCRM Attendance Т-13 (configs/payroll)"]
    P9_1 --> P9_5["P9.5: Шов AiResto (смены, ТТК, ФСБУ 28, эквайринг 57.03, льгота 3 млрд)"]
    P9_4 & P9_5 --> P9_6["P9.6: Казначейский мост Agelto (44-ФЗ/223-ФЗ, ИГК, ЕИС, щит 55.ИГК)"]
    P9_4 --> P11_1["P11.1: Кадровое ядро ЗУП Stage 2 (Phase 11)"]
    P9_6 --> P12_1["P12.1: Конфигурация Строительство ПБУ 2/2008 (Phase 12)"]
```

> Внутри монорепозитория `/home/vostrikov/projects/aifina` действует строгий закон **`parallel = 1`**: даже независимые ветви DAG (`P9.5` относительно `P9.2..P9.4`) исполняются последовательными кандидат-ветками с `git merge --ff-only`.

---

## 3. Сводная матрица карточек `Phase 09`

Перед `P9.1` нужен принятый M1 (`P8.7`). Передайте входящий `billium.accounting.fact.v1`, повтор и снимок счёта `62` с точной суммой (`Money { minor, currency }`). В `P9.2` `apps/aifina-web` собирает нативный Web Component `<aifina-deal-invoices>` (`<= 25 600 B` Brotli) и полноэкранный слот React 19 без Flutter Web. Для `P9.3` зафиксируйте идентификаторы попыток саги между `PHP 8.6` и `Rust` (`aifina-bridges`). Каждый следующий шов проверяется на предусмотренном карточкой событии и сверке в учёте на обеих БД (`SQLite 3 STRICT === PG 19 FORCE RLS`).

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P9.1` | [`P9.1-finbridge-billium-10facts-9801-quarantine-and-acc62-recon.md`](./P9.1-finbridge-billium-10facts-9801-quarantine-and-acc62-recon.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P8.7` | `parallel = 1` | `Stage 2 (M2)` |
| `P9.2` | [`P9.2-flexcrm-sibling-token-deal-custom-element-and-skwasm.md`](./P9.2-flexcrm-sibling-token-deal-custom-element-and-skwasm.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `agy/gemini-4-carbon-medium` | `P9.1` | `parallel = 1` | `Stage 2 (M2)` |
| `P9.3` | [`P9.3-flexcrm-federated-mcp-ue-advance-lock-and-php-dart-saga.md`](./P9.3-flexcrm-federated-mcp-ue-advance-lock-and-php-dart-saga.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (medium)` | `P9.2` | `parallel = 1` | `Stage 2 (M2)` |
| `P9.4` | [`P9.4-flexcrm-attendance-t13-dual-mode-payroll-bridge.md`](./P9.4-flexcrm-attendance-t13-dual-mode-payroll-bridge.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `agy/gemini-4-carbon-medium` | `P9.3` | `parallel = 1` | `Stage 2 (M2)` |
| `P9.5` | [`P9.5-airesto-shift-close-ttk-fsbu28-and-3b-catering-guard.md`](./P9.5-airesto-shift-close-ttk-fsbu28-and-3b-catering-guard.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P9.1` | `parallel = 1` | `Stage 2 (M2)` |
| `P9.6` | [`P9.6-agelto-44fz-223fz-igk-treasury-and-55igk-shield.md`](./P9.6-agelto-44fz-223fz-igk-treasury-and-55igk-shield.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (medium)` | `P9.4, P9.5` | `parallel = 1` | `Stage 2 (M2)` |

---

## 4. Критерий приёмки `Phase GREEN Auditor` (`Phase 09`)

Запускается Оркестратором строго после `git merge --ff-only` закрывающей карточки **`P9.6`** в свежем `:ro` контексте не-автора фазы (`codex/gpt-6.2-astra` поверх `bwrap --ro-bind` архива без `.git/`):

1. **Полнота квитанций и кросс-провайдерная чистота (`ADR-075`):** все 6 карточек `P9.1..P9.6` имеют валидные квитанции `APPROVED` (либо `CONDITIONAL_PASS_MECHANICAL`, подтверждённый `Adversarial Verifier`) в `${AIFINA_SUPERVISOR_STATE_DIR}/reviews/review-attempts.jsonl` с `0` совпадений провайдера `executor == reviewer` и `round3 == 0`.
2. **Неприкосновенность границ и эталонов (`D6-2`):** Супервизор сохраняет входной SHA перед первым писателем фазы в `PHASE_BASE_SHA`. Команда `git diff --exit-code "$PHASE_BASE_SHA" "$CANDIDATE_SHA" -- tools/statutory_harness/vectors tools/statutory_harness/vectors.lock.json` подтверждает неизменность корпуса.
3. **Сквозная проверка швов и бандлов:**
   - прогон `tools/bin/aifina-gate.sh fast` зелёный (`aifina-ci canary`, `aifina-ci lint`, `pooler-tx-lint`, `rls_mutation_suite 14/14`, `zero-skip`);
   - сквозные потоки `E2E-21` (`FinBridge` 10 фактов + `Delta_62 === 0`), `E2E-22` (`FlexCRM` `ADVANCE_LOCK` + `Attendance` dual-mode + сага `PHP 8.6 <-> Rust`) и `E2E-24` (`AiResto` ст. 149 + `Agelto` `55.ИГК`) проходят на обеих СУБД (`SQLite 3 STRICT === PostgreSQL 19 FORCE RLS`);
   - размер сжатого Brotli бандла `apps/aifina-web/dist-embed/aifina-deal-invoices.js.br` подтверждён `<= 25 600` байт (`cold TTI <= 100 ms`), `apps/aifina-web` проходит `npx tsc --noEmit` (`strict`, `0` `any`), а в артефактах `dist-embed/` отсутствуют `.wasm` и `*.dart.js`.
4. **Калибровка `retrospective-tune`:** фактическая доля `first_pass`, все срабатывания `Stage 0 context-scout` или `Round 2` зафиксированы в `${AIFINA_SUPERVISOR_STATE_DIR}/plan-retrospective-log.jsonl`. При вердикте `RED` допускается ровно 1 корректирующий цикл до срабатывания триггера `D6-3`.

Порог `first_pass >= 85%` служит ориентиром для настройки следующих назначений. Супервизор записывает фактическую долю по всем закрытым карточкам фазы в `${AIFINA_SUPERVISOR_STATE_DIR}/plan-retrospective-log.jsonl`. Статус GREEN определяется квитанциями и выполнением проверок качества.

### Повторная проверка на итоговом коммите фазы

Супервизор выполняет блок из корня отдельного чистого worktree итогового `CANDIDATE_SHA` с тестовыми SQLite и PostgreSQL. В пакет для read-only аудитора входят SHA, вывод команд, коды возврата и доказательства по перечисленным выше условиям. Аудитор сверяет их с квитанциями карточек.

```bash
#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="${AIFINA_REPO_DIR:-$(pwd)}"
MANIFEST="$REPO_DIR/crates/aifina-rs/Cargo.toml"
cd "$REPO_DIR"

test "$(git rev-parse --verify HEAD)" = "${CANDIDATE_SHA:?Укажите итоговый SHA фазы}"
test -z "$(git status --porcelain)"

# 1. Единый Rust Workspace: fmt, clippy, Anti-Decay CI и свежесть AST-индекса
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" -p aifina-bridges -p aifina-api -p aifina-treasury -p aifina-docs --all-targets -- -D warnings
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- canary --expect-file "$REPO_DIR/tools/ci_canary_fixtures/expected_canary_hits.json"
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- verify-corpus-lock --manifest "$REPO_DIR/tools/statutory_harness/vectors.lock.json"
cargo run --manifest-path "$MANIFEST" -p aifina-ctx -- verify-freshness

# 2. Тонкий React 19 Web Client + нативный Web Component <aifina-deal-invoices> (<= 25 600 B Brotli, 0 WASM)
(cd "$REPO_DIR/apps/aifina-web" && npx tsc --noEmit && npm run build:embed && npm test)
BROTLI_BYTES="$(wc -c < "$REPO_DIR/apps/aifina-web/dist-embed/aifina-deal-invoices.js.br")"
test "$BROTLI_BYTES" -le 25600
! find "$REPO_DIR/apps/aifina-web/dist-embed" -type f \( -name '*.wasm' -o -name '*.dart.js' \) | grep -q .

# 3. Dual-DB паритет E2E-21/22/24, Proptest, Golden семейства 09/12, RLS M01..M14 и единый гейт
cargo test --manifest-path "$MANIFEST" -p aifina-bridges -p aifina-treasury
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- zero-skip --package aifina-bridges
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- statutory-gate --family 12_cross_lang_jcs_billium_seams --offline-xsd
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- statutory-gate --family 09_acquiring_57_03_vat22_sbp --offline-xsd
cargo test --manifest-path "$MANIFEST" -p aifina-store-pg --test rls_mutation_suite
bash "$REPO_DIR/tools/bin/aifina-gate.sh" fast
```
