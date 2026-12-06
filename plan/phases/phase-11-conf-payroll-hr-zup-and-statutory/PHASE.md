# Phase 11 — Конфигурация «Зарплата и Кадры» Stage 2 (`configs/payroll/` + `packs/ru/` — полный ЗУП)

> **Архитектурный оверрайд ([`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md)):** Вся бизнес-логика, расчётные регистры, кадровые инварианты, Dual-DB хранилища (`aifina-store-sqlite` / `aifina-store-pg`), схемы Управляемых форм 2.0 (`aifina-studio`) и серверные маршруты/MCP (`aifina-api`) реализованы на 100% в **Unified Rust Core** (`configs/payroll/` поверх `aifina-org`, `aifina-parties`, `aifina-ledger`, `aifina-tax`, `aifina-treasury`, `aifina-licensing`, `aifina-studio`). Все российские зарплатные налоговые/кадровые правила, ставки, пороги, контрольные соотношения (CEL / `KsRuleAst`), генераторы XML (`6-НДФЛ`, `РСВ`, `ПСВ`, `ЕФС-1`, ЭОИ `3.7`) и шлюзы СЭДО СФР/ТКС изолированы в **`packs/ru/`** (`ru.atcp`, `packs/ru.wasm`, `packs/ru/connector`) при `0%` страновых токенов в `crates/aifina-tax`; офлайн XSD-валидация выполняется `libxml2` (`<= 200 LOC`) строго внутри `aifina-parser-sandbox`. Тонкие UI-рендереры (`apps/aifina-client` Native Flutter Desktop/Mobile и `apps/aifina-web` React 19/TS Web) рендерят единые декларативные схемы `UiSchemaV2` без единой строчки бизнес-логики.

> **Эшелон поставки:** `Stage 2 (M3 Full Payroll, HR, Statutory 6-NDFL / RSV / EFS-1 & Payroll Secrecy)`
> **Входной рубеж:** [`P9.4`](../phase-09-ecosystem-seams-billium-flexcrm-airesto/P9.4-flexcrm-attendance-t13-dual-mode-payroll-bridge.md) (двухрежимный мост табеля `FlexCRM Attendance` и базовый M1 HR Lite в `configs/payroll/`).
> **Выходной рубеж фазы:** [`P11.6`](./P11.6-statutory-6ndfl-rsv-psv-efs1-xsd-and-ks-qualification.md) + вердикт `Phase GREEN Auditor`.
> **Нормативная база:** [`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md) · [`v2/01 Rust ERP SDK`](../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`v2/02 Universal Tax & Packs`](../../specs/v2/02-universal-tax-engine-and-packs.md) · [`v2/03 Studio 2.0`](../../specs/v2/03-studio-managed-forms-and-3level-sdk.md) · [`v2/04 Execution & JIT`](../../specs/v2/04-execution-sequence-and-jit-playbook.md) · [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](../../EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) · [`ADR-047..ADR-051`](../../decisions/07-payroll-hr-zup-and-ndfl.md) · [`Домен 08`](../../domains/08-payroll-hr-zup-ndfl-and-insurance.md) · [`DDL-04 §5`](../../specs/ddl/04-studio-ai-seams-and-configurations-tables.md) · [`Поток 04 E2E-20`](../../specs/flows/04-marketplace-sellers-payroll-zup-and-ecosystem-seams.md) · [`Golden Семейства 6, 7, 8`](../../specs/safety/02-statutory-golden-vectors-and-xsd-ks-harness.md).

---

## 1. Цель фазы и незыблемые архитектурные инварианты

**Цель `Phase 11`** — поставить first-party Rust-конфигурацию полного расчёта зарплаты и кадрового учёта **`configs/payroll/`** (`aifina-config-payroll`, слот `conf:payroll_zup`, аналог «1С:ЗУП 3.1 КОРП») вместе с российским зарплатным расширением **`packs/ru/`** (`ru.atcp` + `packs/ru.wasm` + `packs/ru/connector`), которая бесшовно активируется поверх накопленной с первого дня истории M1 Core (`configs/payroll/src/m1_lite/`) со **строгим нулём миграций `ALTER TABLE` базовых таблиц `hr_person`, `hr_employment` и `pay_calc_register`**.

### Сквозные инварианты фазы (`Phase 11 Invariants`)

1. **`INV-ZUP-ZERO-DDL-SWITCH` (`Stage 1 ⊂ Stage 2`, `ADR-047`):**
   - таблицы `hr_person`, `hr_employment` и двумерный регистр `pay_calc_register` (`in_period_month × for_period_month`) с префиксными ULID (`org_`, `pty_`, `doc_`, `pay_`, `tax_`) и суммами `i64` minor units не подвергаются ни одному `ALTER TABLE` при включении или отключении слота `conf:payroll_zup` через `EntitlementPort` (`crates/aifina-ports` / `crates/aifina-licensing`);
   - на `hr_staffing_slot` / `hr_position_occupancy` действует защита от превышения лимита ставок ШР (`EXCLUDE USING gist` на `daterange` в PG 19 FORCE RLS и эквивалентный триггер `ERR_STAFFING_FTE_EXCEEDED` в SQLite ≥ 3.54 STRICT, ловушка `T11`), а `hr_efs1_outbox` вычисляет SLA СФР по `ref_production_calendar` из `packs/ru/atcp/` (следующий рабочий день vs 25-е число, без отменённых с 2026 г. кодов `ДИСТ`/`НДОМ`).
2. **`INV-RETRO-TK137` (Матрица вытеснения `.atcp` и иммутабельный `RetroCalculationEngine`, `ADR-047`, `ADR-048`):**
   - закрытые периоды `in_period_month < p_curr` на 100% иммутабельны (`L04` WORM, `0 UPDATE/DELETE` на `pay_calc_register`);
   - опоздавшие больничные и отпуска вытесняют оклад по приоритетам `ru.atcp` (`ЭЛН 100 > Отпуск 80 > Командировка 50 > Оклад 10`), записывая ретро-дельту в открытый `p_curr`, а непокрытая переплата без КЭДО-согласия работника по ч. 4 ст. 137 ТК РФ выносится на активный субсчёт **`70.retro_advance`** без отрицательного нетто и без отрицательной базы НДФЛ.
3. **`INV-AVG-2006-AND-SEDO` (Средний заработок ПП РФ № 922 / № 540, код `2006` РК/СН и СЭДО СФР, `ADR-048`):**
   - `AverageEarningsPp540Calculator` (чистый Rust `i64`/`i128` + `RationalRate` + явный `RoundingMode`, `0 f32/f64`) считает отпуска/КНО по `293/10` (`29.3`), командировки и выходные пособия по рабочим дням/часам (`WorkDaysInYear / 12` по ПП № 540) и в северных регионах автоматически выделяет долю законодательных РК/СН в отдельную строку с кодом дохода **`2006`** (п. 6.2 ст. 210 НК РФ);
   - асинхронный Outbox-автомат СЭДО СФР в `packs/ru/connector/` (`10910 -> 10010 + 32210 -> 32010/32110 -> 10110 -> 10510`, SLA 3 р.д., ГОСТ mTLS через `EgressPort`, подпись `10110` через `CryptoProvider` / `GostSignerPort` строго с `HumanActorProof` и `ai_forbidden = true`) начисляет первые 3 дня за счёт работодателя (код `2300` + `2006`, без СВ по ст. 422 НК РФ), а резерв отпусков `96.01` ведётся в двух контурах (ПБУ 8/2010 vs ст. 324.1 НК РФ + разницы ПБУ 18/02 `25%` через `packs/ru.wasm` + `aifina-ledger`).
4. **`INV-NDFL-CASH-AND-SV-2026` (Кассовый НДФЛ 2026+ и `WindowedSliceSchedule` в `packs/ru/`, `ADR-049`, `ADR-050`):**
   - строго кассовый НДФЛ по `payout_date` в 3 раздельных базах `hr_person` (5 ступеней `13–22%` основной базы с детскими вычетами до **`450 000 ₽`** без РК/СН; 2 ступени `13–15%` северной базы РК/СН + `2006`; 2 ступени `13–15%` дивидендов), потолок `<= 50%` натурального НДФЛ и 2 окна ЕНС + декабрьский код **`34/13`**;
   - страховые взносы на `WindowedSliceSchedule` (`MONTH × YEAR`): тариф МСП № 4125-р (`32`/`ПВ`: **`30% <= 40 639,50 ₽`** и **`15% > 40 639,50 ₽`** с приоритетной отдачей остатка ЕПБ `2 979 000 ₽` нижнему срезу по КС `СВ 1.152`), тариф ИТ (`15% / 7.6%`), вменённый МРОТ ЕИО (`27 093 ₽` без счёта `70`, ст. 421 НК РФ) и травматизм `69.11` мимо ЕНС — при **`0%` страновых токенов и налоговых литералов в `crates/aifina-tax` и `configs/payroll/src/`** (все ставки/пороги/КБК/ОКВЭД живут в `packs/ru/atcp/` и чистом compute `packs/ru/wasm/`).
5. **`INV-PAY-SECRECY-AND-FSSP` (Двухключевой `hr_pii_vault`, `k >= 3` на счёте `70`, `AuditReadObligation` и 229-ФЗ, `ADR-051`):**
   - разделение `DEK_OP` (шреддинг 152-ФЗ, `XChaCha20-Poly1305`) и `DEK_ARCH` (запечатывание 50/75 лет 125-ФЗ + слепой `HMAC-SHA256` СНИЛС) в `aifina-org` + `configs/payroll/`;
   - сводный постинг счёта `70` через `aifina-ledger` (`SUMMARY`, `party_id = NULL`, когортное укрупнение при `k < 3` или доминировании `> 50%`, липкий `is_sensitive_entry`), fail-closed запись в `authz_read_audit` (`aifina-authz`) до возврата строк ведомости и многоочередной водопад ФССП (`<= 70%` Очередь 1 без ПМ с аванса; `<= 50%` Очереди 2–4 с защитой `max(PM_fed, PM_reg)`; коды поля `20` `1..5`, маркер `//ВЗС//руб-коп//`, черновики `BankConnectorPort::push_payment_order_draft` с `HumanActorProof` и `0` авто-списаний).
6. **`INV-STATUTORY-XSD-KS` (`6-НДФЛ`, `РСВ`, `ПСВ`, `ЕФС-1`: `packs/ru.wasm` + офлайн `libxml2` XSD в `aifina-parser-sandbox` + CEL/`KsRuleAst` в `packs/ru/`, `ADR-073`):**
   - 100% детерминированная сборка XML (`windows-1251` для ФНС, `UTF-8` для СФР) в `packs/ru/wasm/` (`contracts/wit/aifina-tax.wit`, batch prefetch), офлайн структурная XSD-проверка (`XML_PARSE_NONET`, 0 `DOCTYPE`/`NOENT`/`DTDLOAD`, shadow CI `uppsala >= 0.12.1`) через `crates/aifina-xml-xsd` (`<= 200 LOC` над `libxml2`) внутри `crates/aifina-parser-sandbox`, и исполнение всех блокирующих КС ФНС/СФР (`7.5`, `1.40–1.45`, `СВ 0.2–0.4` до `0` коп., `СВ 1.152`, `ПСВ 070 === РСВ Р3 140`) через `KsRuleAst` + Google CEL в `packs/ru/`.
   - Рабочее место зарплатной отчётности описано декларативной схемой **Управляемых форм 2.0** (`configs/payroll/studio/payroll_zup_statutory_workbench.aifina.yaml`) и рендерится без бизнес-логики обоими тонкими клиентами (`apps/aifina-client` Native Flutter Desktop/Mobile и `apps/aifina-web` React 19/TS Web).

---

## 2. Граф зависимостей карточек фазы (`parallel = 1`)

```mermaid
flowchart LR
    P9_4["P9.4: Двухрежимный мост табеля FlexCRM Attendance"] --> P11_1["P11.1: Кадровое ядро ЗУП (ШР GiST, ЕФС-1 outbox, 0-DDL switch)"]
    P11_1 --> P11_2["P11.2: Матрица вытеснения ru.atcp, RetroEngine и гейт ст. 137 ТК (70.retro_advance)"]
    P11_2 --> P11_3["P11.3: Средний заработок ПП 922/540 (код 2006), СЭДО СФР ЭЛН и резерв 96.01"]
    P11_3 --> P11_4["P11.4: Кассовый НДФЛ 2026+ (5 ступ., РК/СН, 450k, 34/13) и взносы МСП 1.5 МРОТ (packs/ru)"]
    P11_4 --> P11_5["P11.5: Двухключевой hr_pii_vault, сводный счёт 70 (k>=3) и водопад ФССП 229-ФЗ"]
    P11_5 --> P11_6["P11.6: Квалификация 6-НДФЛ, РСВ, ПСВ, ЕФС-1 (packs/ru.wasm + libxml2 sandbox XSD + КС + Studio 2.0)"]
    P11_6 --> P12_1["P12.1: Строительство ПБУ 2/2008 и Холдинг ВГО (Phase 12)"]
```

---

## 3. Сводная матрица карточек `Phase 11`

P11.1 задаёт кадровый период, GiST-паритет `T11`, zero-DDL переключение слота `conf:payroll_zup` и транзакционную запись `hr_efs1_outbox` в Rust (`configs/payroll/` + `packs/ru/atcp/`). Для P11.2–P11.4 передаются табель, ретроизменения и контрольные суммы из golden-векторов. P11.5 проверяет двухключевой `hr_pii_vault`, сводный постинг счёта `70` для групп по обе стороны порога `k = 3` (и доминирования `50%`), fail-closed `AuditReadObligation` и водопад ФССП 229-ФЗ. P11.6 валидирует получившиеся XML-файлы через `packs/ru.wasm`, офлайн `libxml2` XSD в `aifina-parser-sandbox`, контрольные соотношения CEL/`KsRuleAst` и проверяет рендеринг схемы Studio 2.0 в обоих тонких UI.

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P11.1` | [`P11.1-hr-core-staffing-gist-efs1-outbox-and-zero-ddl-zup-switch.md`](./P11.1-hr-core-staffing-gist-efs1-outbox-and-zero-ddl-zup-switch.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (medium)` | `P9.4` | `parallel = 1` | `Stage 2 (M3)` |
| `P11.2` | [`P11.2-displacement-matrix-retro-engine-and-tk137-advance-gate.md`](./P11.2-displacement-matrix-retro-engine-and-tk137-advance-gate.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P11.1` | `parallel = 1` | `Stage 2 (M3)` |
| `P11.3` | [`P11.3-pp922-540-avg-earnings-rk-sn-2006-sedo-sfr-and-9601.md`](./P11.3-pp922-540-avg-earnings-rk-sn-2006-sedo-sfr-and-9601.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `agy/gemini-4-carbon-medium` | `P11.2` | `parallel = 1` | `Stage 2 (M3)` |
| `P11.4` | [`P11.4-ndfl-2026-5step-rk-sn-450k-and-sme-15pct-mrot-contributions.md`](./P11.4-ndfl-2026-5step-rk-sn-450k-and-sme-15pct-mrot-contributions.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P11.3` | `parallel = 1` | `Stage 2 (M3)` |
| `P11.5` | [`P11.5-dual-key-hr-pii-vault-k3-70-summary-and-fssp-229fz.md`](./P11.5-dual-key-hr-pii-vault-k3-70-summary-and-fssp-229fz.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P11.4` | `parallel = 1` | `Stage 2 (M3)` |
| `P11.6` | [`P11.6-statutory-6ndfl-rsv-psv-efs1-xsd-and-ks-qualification.md`](./P11.6-statutory-6ndfl-rsv-psv-efs1-xsd-and-ks-qualification.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `codex/gpt-6.2-astra (medium)` | `P11.5` | `parallel = 1` | `Stage 2 (M3)` |

---

## 4. Критерий приёмки `Phase GREEN Auditor` (`Phase 11`)

Запускается Оркестратором строго после `git merge --ff-only` закрывающей карточки **`P11.6`** в свежем `:ro` контексте не-автора фазы (`codex/gpt-6.2-astra` внутри `bwrap --ro-bind` без `.git/`):

1. **Квитанции кросс-провайдерного ревью (`ADR-075`):** все 6 карточек `P11.1..P11.6` закрыты валидными `APPROVED` (либо `CONDITIONAL_PASS_MECHANICAL` с подтверждением `Adversarial Verifier`), `round3 == 0`.
2. **Аудит нулевого `ALTER TABLE` базового ядра (`INV-ZUP-ZERO-DDL-SWITCH`):** Супервизор фиксирует `PHASE_BASE_SHA` перед стартом `P11.1`. Дельта миграций между этим SHA и `P11.6` сохраняется для аудитора. В ней отсутствуют операции `ALTER TABLE` на `hr_person`, `hr_employment`, `pay_calc_register`, `hr_pii_vault`, `pay_ndfl_ledger` и `pay_garnishment_order`. Команда `git diff --exit-code "$PHASE_BASE_SHA" "$CANDIDATE_SHA" -- tools/statutory_harness/vectors tools/statutory_harness/vectors.lock.json` подтверждает неизменность корпуса (`D6-2`).
3. **Математическая, криптографическая, изоляционная и XSD/КС верификация:**
   - `0` страновых токенов РФ в `crates/aifina-rs/crates/aifina-tax/src/**` и `0` захардкоженных налоговых литералов (`2709300`, `4063950`, `297900000`, `45000000`, КБК) в `configs/payroll/src/**`;
   - все 84 вектора семейств `06_ndfl_5step_rksn_deductions` (32), `07_insurance_sme_4125r_it_eio` (28) и `08_avg_earnings_540_fssp_99` (24) и сквозной поток `E2E-20` проходят с `0` копеек расхождения на SQLite ≥ 3.54 STRICT (`aifina-store-sqlite`) и PG 19 FORCE RLS (`aifina-store-pg`);
   - `aifina-ci pii-ledger-leak-gate` и мутанты `M08`, `M09`, `M10` (`aifina-ci rls-mutation-suite --expect-killed=14`) подтверждают `0` ПДн в леджере, когорту `k >= 3` + доминирование `<= 50%` на счёте `70` и fail-closed `AuditReadObligation`;
   - 100% выгрузок `6-НДФЛ`, `РСВ`, `ПСВ`, `ЕФС-1` и реестров банка ЭОИ `3.7` собираются `packs/ru.wasm`, проходят офлайн `libxml2` XSD в `aifina-parser-sandbox` (`aifina-xml-xsd` `<= 200 LOC` + shadow CI `uppsala`) и контрольные соотношения `KsRuleAst` / CEL в `packs/ru/`;
   - декларативные схемы Studio 2.0 (`configs/payroll/studio/*.aifina.yaml`) проходят валидацию `aifina-studio` и чистый прогон обоих тонких UI-рендереров (`apps/aifina-client` Native Flutter и `apps/aifina-web` React 19/TS).
4. **Калибровка `retrospective-tune`:** фактическая доля `first_pass` записана, записи `${AIFINA_SUPERVISOR_STATE_DIR}/plan-retrospective-log.jsonl` консистентны.

Порог `first_pass >= 85%` служит ориентиром для настройки следующих назначений. Супервизор записывает фактическую долю по всем закрытым карточкам фазы в `${AIFINA_SUPERVISOR_STATE_DIR}/plan-retrospective-log.jsonl`. Статус GREEN определяется квитанциями и выполнением проверок качества.

### Повторная проверка на итоговом коммите фазы

Супервизор выполняет блок из корня отдельного чистого worktree итогового `CANDIDATE_SHA` с тестовыми SQLite ≥ 3.54 и PostgreSQL 19. В пакет для read-only аудитора входят SHA, вывод команд, коды возврата и доказательства по перечисленным выше условиям. Аудитор сверяет их с квитанциями карточек.

```bash
#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="${AIFINA_REPO_DIR:?candidate checkout required}"
MANIFEST="$REPO_DIR/crates/aifina-rs/Cargo.toml"

test "$(git -C "$REPO_DIR" rev-parse --verify HEAD)" = "${CANDIDATE_SHA:?Укажите итоговый SHA фазы}"
test -z "$(git -C "$REPO_DIR" status --porcelain)"

# 1. Единое форматирование, clippy (-D warnings) и целостность Rust-крейтов Phase 11
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" \
  -p aifina-config-payroll -p aifina-pack-ru -p aifina-xml-xsd -p aifina-parser-sandbox -p aifina-api \
  --all-targets -- -D warnings

# 2. Антидеградационная канарейка, замок векторов D6-2, свежесть AST-индекса и чистота ядра
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- canary \
  --expect-file "$REPO_DIR/tools/ci_canary_fixtures/expected_canary_hits.json"
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- verify-corpus-lock \
  --manifest "$REPO_DIR/tools/statutory_harness/vectors.lock.json"
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- lint
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- pooler-tx-lint
cargo run --manifest-path "$MANIFEST" -p aifina-ctx -- verify-freshness

# 3. Dual-DB (SQLite 3.54+ STRICT + PG 19 FORCE RLS), Property, 84 Golden-вектора и E2E-20 (Zero-Skip)
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- zero-skip \
  --package aifina-config-payroll --package aifina-pack-ru --package aifina-xml-xsd
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- statutory-gate \
  --families="06_ndfl_5step_rksn_deductions,07_insurance_sme_4125r_it_eio,08_avg_earnings_540_fssp_99" \
  --offline-xsd --expect-vectors=84

# 4. PII Zero-Ledger Gate, RLS-мутанты M01..M14 и проверка тонких UI-рендереров Studio 2.0
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- pii-ledger-leak-gate
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- rls-mutation-suite --expect-killed=14
(cd "$REPO_DIR/apps/aifina-client" && flutter analyze --fatal-infos --fatal-warnings && flutter test)
(cd "$REPO_DIR/apps/aifina-web" && npx tsc --noEmit)

# 5. Единый гейт монорепозитория
AIFINA_GATE_CARD="P11.6" AIFINA_PLAN_DIR="$REPO_DIR/plan" "$REPO_DIR/tools/bin/aifina-gate.sh" full
```
