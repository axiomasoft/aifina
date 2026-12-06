# Phase 04 — Универсальное налоговое ядро (`crates/aifina-tax`), Страновые пакеты (`packs/ru` + `packs/ae`), `Regulatory Cloud` (`.atcp` v2), ТКС и ЕНС `68.90`

> **Архитектурный оверрайд ([`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md)):** В AiFina 2.0 100% налогового движка, WASM-алгоритмов и асинхронных коннекторов реализованы в **Unified Rust Core** (`crates/aifina-rs/crates/aifina-tax`, `packs/ru/{atcp,wasm,connector}`, `packs/ae/{atcp,wasm}`, `crates/aifina-rs/crates/aifina-api`, `crates/aifina-rs/crates/aifina-ci`, `crates/aifina-rs/crates/aifina-ctx`) строго по трёхслойной архитектуре из [`specs/v2/02-universal-tax-engine-and-packs.md`](../../specs/v2/02-universal-tax-engine-and-packs.md): `0%` страновой логики в `crates/aifina-tax`, подписанные `.atcp` v2 + Google CEL + `packs/<iso>.wasm` (WASI 0.2 sync с batch prefetch) + Outbox-коннекторы, при сохранении 100% бухгалтерской, налоговой, юридической и криптографической строгости РФ 2026–2029.

> **Фаза дорожной карты:** `Phase 04` (`M1 Core`, карточки `P4.1 .. P4.8`)
> **Репозиторий исполнения:** `/home/vostrikov/projects/aifina` (`parallel = 1`, `Immutable CANDIDATE_SHA · git merge --ff-only`)
> **Входной рубеж:** `P3.7` (`Phase 03 GREEN`: `aifina-org`, `aifina-parties`, базовый `aifina-studio` `cst_*`, мультикнижный `aifina-ledger` `RSBU + MGMT + MGMT_ELIM`, `SettlementAllocationEngine`, `MonthCloseDAG`, 3-канальный ПБУ 18/02 № 121н, `M1 HR Lite`)
> **Выходной рубеж:** `P4.8` + вердикт `Phase GREEN Auditor` (`effort=xhigh` в изолированной `:ro` песочнице `bwrap`) — открывает `P5.4` (эквайринг НДС 22%), `P5.6` (прогноз ДДС с резервом ЕНС) и `P6.1` (УПД `5.03` со строкой `5б` и УКД `5.02`)
> **Нормативные источники:** [`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md) · [`v2/01 Rust ERP SDK`](../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`v2/02 Universal Tax Engine & Packs`](../../specs/v2/02-universal-tax-engine-and-packs.md) · [`v2/04 Execution Sequence`](../../specs/v2/04-execution-sequence-and-jit-playbook.md) · [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](../../EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) · [`02-ru-taxes-2026-fsbu-and-regcloud-atcp.md`](../../domains/02-ru-taxes-2026-fsbu-and-regcloud-atcp.md) · [`04-tax-fsbu-regcloud-and-ens.md`](../../decisions/04-tax-fsbu-regcloud-and-ens.md) (`ADR-025..ADR-032`) · [`03-tax-fsbu-ens-bank-and-edo-tables.md`](../../specs/ddl/03-tax-fsbu-ens-bank-and-edo-tables.md) · [`02-vat-22pct-usn-kudir-declarations-and-ens-flows.md`](../../specs/flows/02-vat-22pct-usn-kudir-declarations-and-ens-flows.md) · [`03-atcp-v2-axioma-ir-and-tks-edo-ports.md`](../../specs/contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md) · [`02-statutory-golden-vectors-and-xsd-ks-harness.md`](../../specs/safety/02-statutory-golden-vectors-and-xsd-ks-harness.md)

---

## 1. Цель фазы и незыблемые архитектурные инварианты

Цель **Phase 04** — построить на 100% юрисдикционно-нейтральное ядро **`crates/aifina-rs/crates/aifina-tax`** (10 канонических таблиц, 7 публичных методов `TaxEngine`, `.atcp` v2, Google CEL, `FILED_LOCKED` WORM-замки, `0` страновых токенов), реализовать полный страновой пакет РФ `2026–2029` в **`packs/ru/{atcp,wasm,connector}`** (подписанный `ru-federal-2026.atcp` + 15 региональных оверлеев, `packs/ru.wasm` поверх `contracts/wit/aifina-tax.wit` с batch prefetch без N+1, Clean-Room конвейер `Law Watch`, мультиоператорная ТКС-сдача через Outbox `TaxSubmissionPort` и `libxml2` в `aifina-parser-sandbox`, трёхсубсчётный контур ЕНС `68.90` / `68.90.R` / `68.90.P` с 4-проходной сверкой), запечатать неизменяемый провенансный корпус из **`324` эталонных векторов** (`tools/statutory_harness/vectors/`) и доказать универсальность ядра обязательным **Golden Parity Gate второго государства `packs/ae` (ОАЭ: VAT 5% 7 эмиратов + RCM + Corporate Tax 0%/9% + SBR 3M AED)** на одном инстансе `aifina-tax` при `0` изменённых байтах ядра.

### Железные инварианты фазы (`D6-2`, `L03` и `D6-5 Hard Stop` при любом нарушении)

1. **Универсальность `crates/aifina-tax` (`aifina-ci` `L03` Country-Token Ban & `D58`):**
   - В `crates/aifina-rs/crates/aifina-tax/src/**` физически запрещены любые страновые токены (`(?i)\b(fns|knd|oktmo|kbk|usn|osno|ausn|psn|kudir|ens|ndfl|fsbu|pbu|76\.av|68\.90)\b`, кириллица `ФНС|КНД|УСН|ОСНО|КУДиР|ЕНС|76\.АВ`, 20-значные КБК `^\d{20}$`, захардкоженные ставки `22/122|5/105|7/107`).
   - В `packs/ru/wasm/src/**` и `packs/ru/connector/src/**` также действует `AxiomaNoTaxLiterals`: ставки, лимиты (`20М`, `272.5М`, `490.5М`, `15М`, `10М`, `60М`), КБК, КВО `01..61` и переходные даты читаются строго из подписанного `.atcp` v2 и криптографически привязываются полями `pack_sha256` и `rule_snapshot_hash` в `tax_event` и `tax_period_lock`.
   - Деньги — строго `i64` minor units (`{"currency":"RUB","minor":"1250050"}` на всех JSON/JCS швах, `0` `f32`/`f64`); ставки — рациональные `RationalRate { num: i64, den: i64 }` (`den > 0`) + **явный `RoundingMode` (без `Default`!)**; первичные ключи — `PrefixedUlid` (`ten_`, `org_`, `pty_`, `usr_`, `acc_`, `jrn_`, `doc_`, `tax_`, `cmd_`).
2. **Инвариант `P9` (`Zero Executable Code in .atcp`), WASI 0.2 Batch Prefetch и `INV-REGC-9`:**
   - Внутри архивов `.atcp` v2 запрещены любой исполняемый код, внутренние `tuf/*.json`, симлинки, `..`, `<!DOCTYPE`/`<!ENTITY` и сетевые `xs:import`; страновые алгоритмы `packs/<iso>.wasm` верифицируются по `wasm_module_sha256` и запускаются строго в `aifina-wasm-host` (`Wasmtime =51.0.1` + `wasmtime-wasi =51.0.1` `p2` ONLY, `BatchEngine` `64 MiB`, `Fuel + Mem + Epoch`, **batch prefetch без N+1 коллбэков**).
   - Вычислитель правил и контрольных соотношений на **Google CEL** (`cel = "=0.16.1"`, глубина `<= 24`, без сайд-эффектов) гарантированно завершается за `O(N)`. При установке пакета встроенные `golden_tests` прогоняются внутри `SAVEPOINT sp_atcp_golden` (`F05`). Истечение подписки Плоскости B никогда не отключает установленные пакеты (`exported_stale_pack = true`).
3. **Исключительное право записи в корпус `324` векторов (`D6-2 Lock`) и паритет `packs/ae`:**
   - **ТОЛЬКО карточка `P4.5`** имеет право создавать и запечатывать `tools/statutory_harness/vectors/**` и `tools/statutory_harness/vectors.lock.json`, а также собирать эталонный пакет второго государства **`packs/ae`**. Во всех остальных карточках (`P4.1..P4.4`, `P4.6..P4.8`) запись в `tools/statutory_harness/vectors/**` категорически запрещена (`EXIT 42 ERR_STATUTORY_CORPUS_TAMPERED`).
4. **НДС 22% (425-ФЗ), строка `5б` ПП РФ № 26 и раздельный учёт 5% (`packs/ru`):**
   - Строка `5б` УПД `5.03` (`СопрДокФХЖ` `АСЧФ`), графы `7а`, `11а`, `14а`, `17а` Книг № 1137, все 4 переходных сценария `2025 (20%) <-> 2026 (22%)`, запрет частичного дробления вычета ОС/НМА (`19.01`/`19.02`), правило 5% ст. 170 НК РФ в `ppm` (`50_000 ppm`) в `packs/ru.wasm` и обязанности налогового агента ст. 161 / 174.2 НК РФ.
5. **Инвариант `USN-MON-04`, предохранитель онбординга 20М (228-ФЗ) и категорийный КУДиР (`packs/ru`):**
   - `provision_filing_unit` принудительно проверяет eligibility: при обороте `< 20 млн ₽` освобождение от НДС на УСН автоматически активно (запрещено без подтверждённого превышения включать «УСН 15% + НДС 5%/7%»). Порог НДС УСН заморожен 228-ФЗ на `20 млн ₽` (`2026–2029`), тогда как кросс-лимит ПСН по п. 6 ст. 346.45 НК РФ снижается `20М -> 15М -> 10М`.
   - Решётка КУДиР УСН 15% применяется **категорийно** (товары для перепродажи — коммутативная 3-условная решётка в `i128` с двумя строками Графы 5 `GOODS_COST_PP23` + `INPUT_VAT_PP8`; услуги/материалы — 2-условный предикат из `.atcp`; ОС — график 50%/30%/20% для СПИ 3–15 лет).
6. **Лицензионный периметр ПП РФ № 313, `HumanActorProof`, `aifina-parser-sandbox` и `INV-NO-IO-IN-TX`:**
   - В `Cloud SaaS` сервер формирует открытый XML (`windows-1251`, офлайн-валидация через тонкую обёртку `<= 200 LOC` `libxml2` в `crates/aifina-rs/crates/aifina-parser-sandbox` + shadow CI `uppsala`) и дайджест ГОСТ Р 34.11-2012, никогда не касаясь закрытых ключей клиентов; `TaxSubmissionPort::submit_signed_container` требует `&HumanActorProof` и защищён `tax.return.submit` (`ai_forbidden = true`); весь ТКС/ЭДО/ЦПРР транспорт работает асинхронно через `OutboxPort` вне DB-транзакций; требования `КНД 1165050` ставятся на таймеры `6 + 5 / 10` р.д.
7. **Трёхсубсчётная сходимость ЕНС (`68.90` + `68.90.R` + `68.90.P`):**
   - Алгоритмы 7 очередей FIFO (п. 8 ст. 45), пропорционального сплита (п. 10) и 3-ступенчатых пеней (`1/300 -> 1/150 -> 1/300`) исполняются в чистом `packs/ru.wasm`, а `packs/ru/connector` выполняет асинхронные ИОН-запросы `КНД 1166101` и 4-проходную сверку `КНД 1160082` + `КНД 1120502` с `0` автомутаций Главной книги (`aifina-ledger`).

---

## 2. Ациклический граф зависимостей карточек Phase 04

```mermaid
flowchart LR
    P3_7["P3.7 (Phase 03 Exit: aifina-ledger, MonthCloseDAG & PBU 18/02)"]
    P4_1["P4.1: Universal crates/aifina-tax (10 tables, 7 methods, CEL, .atcp v2, WIT, CI ban)"]
    P4_2["P4.2: packs/ru VAT 22% (425-FZ), PP 26 line 5b, 2025<->2026 & Art.170 5% ppm (WASM)"]
    P4_3["P4.3: packs/ru USN 20M (228-FZ) + Eligibility Guard, 5%/7% & Category KUDiR Lattice"]
    P4_4["P4.4: packs/ru OSNO 25% + PBU 18/02 121n, AUSN, PSN (20M->15M->10M) & Tourist Tax"]
    P4_5["P4.5: packs/ru baseline .atcp + 324 Golden Vectors (D6-2) + packs/ae Golden Parity Gate"]
    P4_6["P4.6: Clean-Room LawWatch (6 Gov Sources), AmendmentProposal, 500-Polygon & Air-Gap"]
    P4_7["P4.7: Outbox TaxSubmissionPort (Astral/Kontur/PDF417), libxml2 Sandbox XSD & 6+5/10 wd"]
    P4_8["P4.8: ENS 68.90/R/P (packs/ru.wasm 7-queue FIFO + 3-tier penalties) & 4-Pass Reconciler"]
    AUD["Phase 04 GREEN Auditor (xhigh :ro)"]

    P3_7 --> P4_1
    P4_1 --> P4_2
    P4_1 --> P4_3
    P4_2 --> P4_4
    P4_3 --> P4_4
    P4_4 --> P4_5
    P4_5 --> P4_6
    P4_5 --> P4_7
    P4_6 --> P4_8
    P4_7 --> P4_8
    P4_8 --> AUD
```

> [!IMPORTANT]
> Исполнение всех 8 карточек `P4.1 .. P4.8` в `/home/vostrikov/projects/aifina` идёт строго в режиме **`parallel = 1`**. После `git merge --ff-only` карточки `P4.5` файл `tools/statutory_harness/vectors.lock.json` становится неизменяемым криптографическим замком для `P4.6`, `P4.7`, `P4.8` и всех последующих фаз `Phase 05..12`.

---

## 3. Сводная матрица карточек Phase 04 (`ADR-075`)

В `P4.1` строится полностью страново-нейтральный `crates/aifina-tax` с 10 таблицами, 7 методами `TaxEngine`, Google CEL, `.atcp` v2 и WIT-контрактом. В `P4.2..P4.4` правила РФ 2026–2029 выносятся строго в `packs/ru/{atcp,wasm,connector}`. В `P4.5` формируются `ru-federal-2026.atcp`, корпус `324` провенансных векторов и обязательный **второй страновой пакет `packs/ae`** (ОАЭ) для Golden Parity Gate. В `P4.6..P4.8` строятся Clean-Room LawWatch с битемпоральным `AmendmentProposal`, асинхронный Outbox `TaxSubmissionPort` (ТКС + `libxml2` в `aifina-parser-sandbox`) и ЕНС `68.90` (`packs/ru.wasm` + 4-проходный реконсилятор).

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P4.1` | [`P4.1-atcp-v2-loader-ks-rule-ast-and-savepoint-dryrun.md`](./P4.1-atcp-v2-loader-ks-rule-ast-and-savepoint-dryrun.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P3.7` | `parallel = 1` | `M1` |
| `P4.2` | [`P4.2-vat-22pct-engine-transition-5b-books-and-5pct-ppm.md`](./P4.2-vat-22pct-engine-transition-5b-books-and-5pct-ppm.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P4.1` | `parallel = 1` | `M1` |
| `P4.3` | [`P4.3-usn-20m-5-7pct-and-commutative-kudir-3cond-lattice.md`](./P4.3-usn-20m-5-7pct-and-commutative-kudir-3cond-lattice.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P4.1` | `parallel = 1` | `M1` |
| `P4.4` | [`P4.4-osno-25pct-ausn-psn-and-tourist-tax-engines.md`](./P4.4-osno-25pct-ausn-psn-and-tourist-tax-engines.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `agy/gemini-4-carbon-medium` | `P4.2, P4.3` | `parallel = 1` | `M1` |
| `P4.5` | [`P4.5-ru-baseline-2026-atcp-pack-and-324-golden-vectors.md`](./P4.5-ru-baseline-2026-atcp-pack-and-324-golden-vectors.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P4.4` | `parallel = 1` | `M1` |
| `P4.6` | [`P4.6-law-watch-cleanroom-pipeline-and-500profile-polygon.md`](./P4.6-law-watch-cleanroom-pipeline-and-500profile-polygon.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P4.5` | `parallel = 1` | `M1` |
| `P4.7` | [`P4.7-tax-submission-port-astral-kontur-and-xsd-declarations.md`](./P4.7-tax-submission-port-astral-kontur-and-xsd-declarations.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P4.5` | `parallel = 1` | `M1` |
| `P4.8` | [`P4.8-ens-6890-notifications-1110355-and-4pass-reconciler.md`](./P4.8-ens-6890-notifications-1110355-and-4pass-reconciler.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P4.6, P4.7` | `parallel = 1` | `M1` |

---

## 4. Критерий приёмки `Phase GREEN Auditor` (после слияния `P4.8`)

После `git merge --ff-only` карточки `P4.8` Супервизор запускает свежего не-авторского **`Phase GREEN Auditor` (`effort=xhigh`)** в ядерной `:ro` песочнице `bwrap`. Фаза `Phase 04` признаётся **`GREEN`** при одновременном выполнении всех 9 критериев:

1. **Квитанции кросс-провайдерного ревью (`ADR-075`):** все 8 задач `P4.1..P4.8` имеют подтверждённые квитанции от кросс-провайдерных ревьюеров (`executor != reviewer`), `round3 == 0`.
2. **Негативный `Canary Gate` (`EXIT 11`), чистота `crates/aifina-tax` (`L03`) и `AxiomaNoTaxLiterals`:** `aifina-ci canary` ловит `100%` фикстур за `< 10 с`; в `crates/aifina-rs/crates/aifina-tax/src/**` `0` страновых токенов; в `packs/ru/{wasm,connector}/src/**` `0` захардкоженных налоговых ставок, лимитов, КБК и переходных дат; `cargo fmt --check` и `cargo clippy --all-targets -- -D warnings` зелёные.
3. **Замок провенансного корпуса `324` векторов (`D6-2`):** `aifina-ci verify-corpus-lock` подтверждает Merkle-корень и пофайловые SHA-256 всех `324` векторов в `12` семействах `tools/statutory_harness/vectors/`, непустой `legal_provenance` и `act.date <= pack.published_at`; коммиты `P4.6..P4.8` имеют `0` диффов в `tools/statutory_harness/vectors/**`.
4. **Golden Parity Gate второго государства (`packs/ae` + `packs/ru`):** сквозной тест холдинга `RU + AE` (ОАЭ VAT 5% 7 эмиратов + RCM + Corporate Tax 0%/9% + SBR 3M AED) проходит на одном инстансе `aifina-tax` на SQLite `STRICT` и PG 19 `FORCE RLS` при `0` изменённых байтах `crates/aifina-tax` и `0` копеек дрейфа RU-векторов.
5. **Офлайн-валидация XSD (`libxml2` в `aifina-parser-sandbox` + shadow `uppsala`) и Google CEL КС:** генератор деклараций в `packs/ru.wasm` проходит `100%` офлайн-проверок XSD (`windows-1251`, `XML_PARSE_NONET`, `0` DTD/NOENT) и CEL КС по форматам НДС `1151001` v5.12 (`NO_NDS.81`/`91`), УСН `1152017` v5.08/5.09, Прибыль `1151006` v5.13/5.14, Турналог `1153008`, `ON_OTTRNDS` v5.04 и Уведомление ЕНП `1110355` v5.03.
6. **Сквозные потоки `E2E-07 .. E2E-12` на двух СУБД (`T01..T14`, `skipped == 0`):** все потоки НДС 22% со строкой `5б`, категорийной решётки КУДиР УСН 15% (`3! = 6` и `24` перестановки) с предохранителем онбординга `20М`, ОСНО/АУСН/ПСН/Турналога, сдачи ТКС и 4-проходной сверки ЕНС проходят идентично на `SQLite 3.54+ STRICT` (`sqlite3mc 2.7.1`) и `PostgreSQL 19.0 FORCE RLS`.
7. **Парный `FORCE RLS` (`14/14`), `FILED_LOCKED` и хаос-откат `F05`:** RLS-мутационный сьют убивает `14/14` мутантов на всех таблицах `tax_*`, `ru_*`, `regcloud_*`; триггер `trg_tax_ledger_block_locked` блокирует запись в `FILED_LOCKED`; инжекция сбоя в `install_pack` откатывает `SAVEPOINT sp_atcp_golden` без повреждения действующих правил.
8. **Мутационная стойкость налоговой математики (`>= 90.0%`):** `cargo mutants` на `aifina-tax` и `packs/ru/wasm` подтверждает `Mutation Kill Score >= 90.0%`.
9. **Свежесть AST-индекса `aifina-ctx` и `aifina-gate.sh`:** `aifina-ctx verify-freshness` и `tools/bin/aifina-gate.sh full` завершаются с `EXIT 0`.

Порог `first_pass >= 85%` служит ориентиром для настройки следующих назначений. Супервизор записывает фактическую долю по всем закрытым карточкам фазы в `${AIFINA_SUPERVISOR_STATE_DIR}/plan-retrospective-log.jsonl`. Статус GREEN определяется квитанциями и выполнением проверок качества.

### Повторная проверка на итоговом коммите фазы

Супервизор выполняет блок из корня отдельного чистого worktree итогового `CANDIDATE_SHA` с тестовыми SQLite и PostgreSQL 19. В пакет для read-only аудитора входят SHA, вывод команд, коды возврата и доказательства по перечисленным выше условиям. Аудитор сверяет их с квитанциями карточек.

```bash
#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="${AIFINA_REPO_DIR:?Укажите путь к worktree кандидата}"
MANIFEST="$REPO_DIR/crates/aifina-rs/Cargo.toml"
cd "$REPO_DIR"

test "$(git rev-parse --verify HEAD)" = "${CANDIDATE_SHA:?Укажите итоговый SHA фазы}"
test -z "$(git status --porcelain)"

# 1. Форматирование, Clippy (-D warnings), Canary Gate и чистота crates/aifina-tax (L03)
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" --workspace --all-targets -- -D warnings
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- canary --expect-file tools/ci_canary_fixtures/expected_canary_hits.json
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- lint --check-country-ban crates/aifina-rs/crates/aifina-tax/src
cargo run --manifest-path "$MANIFEST" -p aifina-ctx -- verify-freshness

# 2. Замок корпуса 324 векторов (D6-2) + Statutory Golden Gate (RU P04 + AE Parity Gate)
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- verify-corpus-lock \
  --manifest tools/statutory_harness/vectors.lock.json --expect-total 324
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- statutory-gate \
  --up-to-phase P04 --dbs sqlite,pg --offline-xsd
cargo test --manifest-path "$MANIFEST" -p aifina-ci --test holding_ru_ae_golden_parity

# 3. Zero-Skip тесты (SQLite STRICT + PG 19 + proptest), RLS 14/14 и Mutation >= 90.0%
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- zero-skip \
  --packages aifina-tax,aifina-pack-ru-connector,aifina-api
cargo test --manifest-path "$MANIFEST" -p aifina-store-pg --test rls_mutation_suite -- --nocapture
cargo mutants --manifest-path "$MANIFEST" -p aifina-tax --minimum-pass-rate 90.0
cargo mutants --manifest-path "$REPO_DIR/packs/ru/wasm/Cargo.toml" --minimum-pass-rate 90.0

# 4. Единый гейт монорепозитория
AIFINA_GATE_CARD="P4.8" AIFINA_PLAN_DIR="${AIFINA_PLAN_DIR:-$REPO_DIR/plan}" \
  "$REPO_DIR/tools/bin/aifina-gate.sh" full
```
