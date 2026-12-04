# AiFina 2.0 — Мастер-ростер роя ИИ-агентов, Протокол верификации и Промпт запуска Оркестратора (`/goal`)

> **Программа:** Полноценный двуликий AI-native аналог 1С (`AiFina 2.0`: монорепозиторий `apps/{aifina-server,aifina-client,control-plane}` + `crates/aifina-rs` + `packages/*` + `configurations/*` + апстрим-пакеты экосистемы Axioma) — **`89` механических карточек задач (`P0.1 .. P12.6`)** в **13 фазах (`Phase 00 .. Phase 12`)**.
> **Связанные реестры:** [`README.md`](README.md) · [`05-MASTER-ROADMAP-SKELETON-AND-OPEN-DECISIONS.md`](05-MASTER-ROADMAP-SKELETON-AND-OPEN-DECISIONS.md) · [`DECISIONS.md`](DECISIONS.md) · [`decisions/10-ecosystem-reghub-verification-and-swarm.md`](decisions/10-ecosystem-reghub-verification-and-swarm.md) (`ADR-071..ADR-075`) · [`specs/S01`](specs/S01-database-schema-parity-and-rls-matrix.md) · [`specs/S02`](specs/S02-e2e-accounting-tax-and-ecosystem-flows.md) · [`specs/S03`](specs/S03-contracts-rest-wire-mcp-atcp-and-finbridge.md) · [`specs/S04`](specs/S04-access-personas-sod-and-3plane-licensing.md) · [`specs/S05`](specs/S05-formal-invariants-golden-tax-and-upstream-prs.md) · [`specs/safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md`](specs/safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md).

---

## 1. Кросс-провайдерный модельный ростер и железный закон `executor != reviewer` (`ADR-075`)

Каждая из **89 задач (`P0.1 .. P12.6`)** исполняется с **100% кросс-провайдерным разделением обязанностей**: ни одно семейство моделей, провайдер или сессия не имеет права проводить первичное ревью собственного коммита (**`0`** задач у `Astra` и `Neon` в роли исполнителей; **`0`** однопровайдерных пар `executor/primary-reviewer`), а Супервизор **никогда не правит продуктовый код вручную**. На двух рубежных релизных гейтах — **`P8.7` (M1 Core Release Gate)** и **`P12.6` (M4 GA Release Gate)** — действует обязательное **Двойное Ревью (`Mandatory Double Review`)**: кросс-провайдерный первичный подписант `agy/gemini-4-neon-xhigh (:ro)` **+** второй независимый подписант `codex/gpt-6.2-astra (effort=xhigh, -s read-only)` с динамическим исключением всех моделей из `author_history`.

> [!IMPORTANT]
> **Граница состояния Супервизора и уровней доказательств (`Supervisor Control-Plane State & Consensus Boundary`):** Всё состояние управления роем — `preflight-baseline.json`, `PROGRESS.md`, `handoff.md`, `candidate-manifest.json`, `changed_files.json`, квитанции ревью `reviews/review-attempts.jsonl`, `author_history`, отпечатки ключей Ed25519 и доказательства приёмки `P8.7`/`P12.6` — хранится СТРОГО в **`${AIFINA_SUPERVISOR_STATE_DIR:-/var/lib/aifina-supervisor}`**, **ЗА ПРЕДЕЛАМИ любых write-mount исполнителей** (`/home/vostrikov/projects/aifina`, `/home/vostrikov/projects/packages/*`). Рецензия самого плана (`AUDIT-CLOSURE-LEDGER.md` + `plan/аудит/`), квитанции двойного ревью конкретного релизного бинарника/коммита (`CANDIDATE_SHA` на `P8.7`/`P12.6`) и подпись бухгалтера-методолога по нормативным эталонам учитываются раздельно и не подменяют друг друга. Исполнители физически не имеют доступа ни к `$AIFINA_SUPERVISOR_STATE_DIR`, ни к записи в `tools/statutory_harness/vectors/`.

| Роль в рое | Верифицированный CLI-селектор и песочница | Объём | Мандат и незыблемые ограничения |
|---|---|---:|---|
| **Supervisor-Orchestrator** | **Gemini 4 Hydrogen** *(управляющий цикл)* | **89** (оркестрация) | Ведёт DAG из 89 задач, запускает `Stage 0 context-scout`, лично прогоняет `Canary Gate` и баш-гейты карточки на неизменяемом `CANDIDATE_SHA`, собирает единый `:ro` архив (`git archive CANDIDATE_SHA`, **`0 .git`**), вызывает ревьюеров, `Adversarial Verifier` и `Phase GREEN Auditor`, ведёт `retrospective-tune` (`plan/runtime/plan-retrospective-log.jsonl`), выполняет `git merge --ff-only` и контролирует триггеры `D6-1..D6-5`. **Никогда не пишет продуктовый код сам.** |
| **Context Scout (`Stage 0`)** | Primary: `codex/gpt-6.1-terra` (`effort=medium`, `-s read-only`) · Fallback: `agy/gemini-4-hydrogen-low` (`hydrogen-medium` для `Phase 00`, `P8.7`, `P12.*`) | **89** (префлайт) | Запускается ДО исполнителя в `read-only` режиме (`max_output_tokens=8000`). Читает ТОЛЬКО `§1 Minimal Starting Reads` + реальные файлы на диске и индекс `tools/ctx/` (`L0–L2`), выдавая `context-map` и блок `Unknowns:`. Любой блокирующий `Unknowns:` останавливает старт исполнителя до уточнения спеки. |
| **Executor — Deep Arch / Accounting / Tax / Crypto (`Hydrogen-XHigh`)** | `agy/gemini-4-hydrogen-xhigh` (только заявленный репо и `§2 Write Set`) | **32 задачи** (`22` M1 / `10` Stage 2) | Мультикнижное ядро ГК, клиринг `60/62`, НДС 22%, решётка КУДиР УСН 15%, ПБУ 18/02, парный `FORCE RLS`, ГОСТ УКЭП/МЧД 003, XPIA-OCR, ФСБУ 25, СКД 2.0, `AxiomaIR`, `FinBridge`, FIFO/селлеры, ЗУП, Холдинг ВГО и VOPR Chaos (`P12.5`). Первичное ревью — 100% кросс-провайдерно на `codex/gpt-6.2-astra` (`-s read-only`). |
| **Executor — Domain / Integrations / UX (`Hydrogen-High`)** | `agy/gemini-4-hydrogen-high` (только заявленный репо и `§2 Write Set`) | **23 задачи** (`18` M1 / `5` Stage 2) | Монорепо-манифесты, `sqlite3mc`, кабинет бухфирмы, активные персоны, ОСНО/АУСН/ПСН, ЕНС, коннекторы банков, эквайринг `57.03`, прогноз ДДС, ЭДО Диадок/СБИС, двуликий `AXF`, AI-агенты учёта, швы `FlexCRM`/`AiResto` и ПБУ 2/2008. Первичное ревью — 100% на `codex/gpt-6.2-astra` (`-s read-only`). |
| **Executor — Precision Rust / SQL / Wire / Gates (`Sol-High` / `Sol-XHigh`)** | `codex/gpt-6.2-sol` (`effort=high`: **27**; `effort=xhigh`: **7**; `-s workspace-write`) | **34 задачи** (`25` M1 / `9` Stage 2) | Крейты `crates/aifina-rs` (`Typst`/`XLSX`, `WASI 0.2`, `OLAP`, `Axum` sidecar), `Rfc8785Jcs`, сервер `Relic ^2.0.1`, 17 AST-правил `axioma_lints` + `Canary Gate`, `PII Vault`, `.axlic`, `ru-baseline-2026.atcp` (324 вектора), `Vaulter` 402-ФЗ, БФО `5.11`, `AxDataGrid`, `AiFina_Extractor.epf`, 2-TX Co-Commit и релизные гейты `P8.7`, `P12.6`. Первичное ревью — 100% на `agy/gemini-4-neon-{high,xhigh}` (`:ro` `bwrap`). |
| **Primary Reviewer vs Hydrogen (`Astra-RO`)** | `codex -a never exec --skip-git-repo-check -s read-only -m gpt-6.2-astra` (`high`: **36**; `xhigh`: **19**) | **55 задач** (+ 2-й подписант `P8.7`, `P12.6`) | 100% кросс-провайдерное ревью всех кандидатов `Hydrogen-XHigh` и `Hydrogen-High` поверх `:ro` архива (`0 .git`). **Ноль авторства продуктового кода у `Astra`.** |
| **Primary Reviewer vs Sol (`Neon-RO`)** | `agy` внутри ядерной `bwrap --unshare-all --ro-bind` (`0 .git`) · `gemini-4-neon-high` (**29**) / `gemini-4-neon-xhigh` (**3**) | **32 задачи** (+ 1-й подписант `P8.7`, `P12.6`) | 100% кросс-провайдерное ревью всех кандидатов `Sol-High` / `Sol-XHigh` в аппаратной read-only песочнице (`EROFS`). **Ноль авторства продуктового кода у `Neon`.** |
| **Frontier Release Gates (`P8.7` M1 & `P12.6` GA)** | **Mandatory Double Review:** `agy/gemini-4-neon-xhigh (:ro)` **+** `codex/gpt-6.2-astra (xhigh, -s read-only)` | **2 задачи** (`P8.7`, `P12.6`) | Механическое закрытие (`CONDITIONAL_PASS_MECHANICAL`) **ЗАПРЕЩЕНО**. Требуются две независимые квитанции `APPROVED` (`blocker == 0 && major == 0`) на один и тот же `CANDIDATE_SHA` и `evidence_digest`. |
| **Adversarial / Mechanical Closure Verifier** | Неавторский `:ro` арбитр (`Neon-High` для пар `Hydrogen/Astra`; `Astra-High` для пар `Sol/Neon`) | По событию (Round 1) | (1) На нерелизных карточках закрывает `1–2` изолированных механических замечания через зелёные баш-гейты без запуска Round 2 (`MAX_REVIEW_ROUNDS = 1`). (2) Оспаривает спорные `Blocker`/`Major` (`<= 1` шаг арбитража на раунд, потолок ложных срабатываний `< 10%`), возвращая вердикт выдавшему ревьюеру (никогда не мержит напрямую!). |
| **Phase GREEN Auditor** | Свежий `:ro` контекст не-автора фазы (`Astra` или `Neon`; `effort=xhigh` на фазах `02, 03, 04, 06, 08, 12`) | **13 фаз** (`Phase 00..12`) | Запускается строго после закрытия всех стоков фазы (`all(P0.4, P0.6, P0.7)` для `Phase 00`, и далее `P1.7, P2.7, P3.7, P4.8, P5.6, P6.8, P7.8, P8.7, P9.6, P10.6, P11.6, P12.6`), проверяя целостность квитанций, сходимость KPI `retrospective-tune` и инварианты `PHASE.md`. |

### Сводный баланс профилей запуска (`--profile=m1-core` vs `--profile=full`)

| Профиль запуска | Включённые фазы | `Hydrogen-XHigh` (→ `Astra-RO`) | `Hydrogen-High` (→ `Astra-RO`) | `Sol` (`high` + `xhigh` → `Neon-RO`) | Всего задач | Финальный гейт профиля |
|---|---|---:|---:|---:|---:|---|
| **`--profile=m1-core`** | `Phase 00 .. Phase 08` (9 фаз) | **22** | **18** | **25** (`19 high` + `6 xhigh`; `24` `Neon-RO` + `P8.7` Double) | **65** | `P8.7` Double Review (`Neon-XHigh + Astra-XHigh`, `skipped == 0`) |
| **Stage 2 Delta (`M2..M4`)** | `Phase 09 .. Phase 12` (4 фазы) | **10** | **5** | **9** (`8 high` + `1 xhigh`; `8` `Neon-RO` + `P12.6` Double) | **24** | Сливается в `P12.6` для `--profile=full` |
| **`--profile=full`** | `Phase 00 .. Phase 12` (Все 13 фаз) | **32** | **23** | **34** (`27 high` + `7 xhigh`; `32` `Neon-RO` + `2` Double) | **89** | `P12.6` Double Review (`Neon-XHigh + Astra-XHigh`, `skipped == 0`) |

> **Промежуточный контрольный рубеж раннего сквозного пилота (`M0.5 Thin Statutory Pilot Checkpoint`):** без изменения ацикличного графа из `89` задач сразу после закрытия **`P6.5`** (базовый учёт + налоги + банк + ЮЗЭДО/архив + восстановление `.aifina-backup`) и повторно после **`P7.8`** (с импортом `.afmig` из 1С и ОСВ СКД 2.0) выполняется обязательная сквозная верификация на 1 профиле организации, 1 режиме налогообложения, 1 стартовом регионе и 1 форме с тестовым оператором ТКС ([`05-MASTER-ROADMAP §4.1`](05-MASTER-ROADMAP-SKELETON-AND-OPEN-DECISIONS.md)).

---

## 2. Полная 89-строчная матрица исполнения (`P0.1` .. `P12.6`, `ADR-075`)

> [!IMPORTANT]
> **Закон параллелизма и ацикличности DAG:**
> - Внутри монорепозитория `/home/vostrikov/projects/aifina` (`Phase 01..12`) и внутри `/home/vostrikov/projects/packages/erp-sdk` (`P0.1..P0.4`) действует строгий режим **`parallel = 1`** (последовательные кандидат-ветки + `git merge --ff-only`, исключающие коллизии `pubspec.lock`, `Cargo.lock`, схем Drift и `dep_matrix.dart`).
> - Параллельный запуск разрешён **ТОЛЬКО** в `Phase 00` между физически разными внешними репозиториями без рёбер зависимостей: **`P0.1` (`erp-sdk`), `P0.5` (`agentools`), `P0.6` (`billium`), `P0.7` (`tariffler/vaulter/knowkit/proxyma`)** (`parallel <= 4`), после чего `P0.2 -> P0.3 -> P0.4` идут последовательно в `erp-sdk`, а `P1.1` сводит `P0.4, P0.6, P0.7` в монорепозиторий `aifina`.

### Phase 00 — Выравнивание `erp-sdk`, `agentools` и пакетов экосистемы (`Zero-Workaround Upstream PRs`) · ([`PHASE.md`](phases/phase-00-ecosystem-and-sdk-upstream-prs/PHASE.md))

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P0.1` | [`P0.1-erp-sdk-utils-core-jcs-ulid-and-tuf-port.md`](phases/phase-00-ecosystem-and-sdk-upstream-prs/P0.1-erp-sdk-utils-core-jcs-ulid-and-tuf-port.md) | `packages/erp-sdk` | `gpt-6.1-terra (m) / H-med` | `codex/gpt-6.2-sol (xhigh)` | `agy/gemini-4-neon-high (:ro)` | `—` | Parallel (`P0.1, P0.5..P0.7`) | `M1` |
| `P0.2` | [`P0.2-erp-sdk-data-authz-paired-rls-cst-and-authority.md`](phases/phase-00-ecosystem-and-sdk-upstream-prs/P0.2-erp-sdk-data-authz-paired-rls-cst-and-authority.md) | `packages/erp-sdk` | `gpt-6.1-terra (m) / H-med` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (xhigh)` | `P0.1` | `parallel = 1` (`erp-sdk`) | `M1` |
| `P0.3` | [`P0.3-erp-sdk-finance-tax-multibook-storno-and-atcp-v2.md`](phases/phase-00-ecosystem-and-sdk-upstream-prs/P0.3-erp-sdk-finance-tax-multibook-storno-and-atcp-v2.md) | `packages/erp-sdk` | `gpt-6.1-terra (m) / H-med` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (xhigh)` | `P0.2` | `parallel = 1` (`erp-sdk`) | `M1` |
| `P0.4` | [`P0.4-erp-sdk-axioma-agentools-17pkg-sdk2-dsl-and-grid.md`](phases/phase-00-ecosystem-and-sdk-upstream-prs/P0.4-erp-sdk-axioma-agentools-17pkg-sdk2-dsl-and-grid.md) | `packages/erp-sdk` | `gpt-6.1-terra (m) / H-med` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (xhigh)` | `P0.3, P0.5` | `parallel = 1` (`erp-sdk`) | `M1` |
| `P0.5` | [`P0.5-agentools-l3-tx-executor-and-stateless-mcp-prs.md`](phases/phase-00-ecosystem-and-sdk-upstream-prs/P0.5-agentools-l3-tx-executor-and-stateless-mcp-prs.md) | `packages/agentools` | `gpt-6.1-terra (m) / H-med` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `—` | Parallel (`P0.1, P0.5..P0.7`) | `M1` |
| `P0.6` | [`P0.6-billium-contracts-dart-jcs-22pct-and-5b-prs.md`](phases/phase-00-ecosystem-and-sdk-upstream-prs/P0.6-billium-contracts-dart-jcs-22pct-and-5b-prs.md) | `packages/billium` | `gpt-6.1-terra (m) / H-med` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `—` | Parallel (`P0.1, P0.5..P0.7`) | `M1` |
| `P0.7` | [`P0.7-tariffler-vaulter-knowkit-proxyma-alignment-prs.md`](phases/phase-00-ecosystem-and-sdk-upstream-prs/P0.7-tariffler-vaulter-knowkit-proxyma-alignment-prs.md) | `packages/{tariffler,vaulter,knowkit,proxyma}` | `gpt-6.1-terra (m) / H-med` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `—` | Parallel (`P0.1, P0.5..P0.7`) | `M1` |

### Phase 01 — Монорепозиторий, Rust-каркас `crates/aifina-rs`, Хост `Relic ^2.0.1` и Anti-Decay CI · ([`PHASE.md`](phases/phase-01-monorepo-rust-engine-and-ci-chassis/PHASE.md))

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P1.1` | [`P1.1-monorepo-workspace-manifests-and-aifina-ports.md`](phases/phase-01-monorepo-rust-engine-and-ci-chassis/P1.1-monorepo-workspace-manifests-and-aifina-ports.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P0.4, P0.6, P0.7` | `parallel = 1` | `M1` |
| `P1.2` | [`P1.2-rust-workspace-render-typst-pdfa-and-xlsx-zip64.md`](phases/phase-01-monorepo-rust-engine-and-ci-chassis/P1.2-rust-workspace-render-typst-pdfa-and-xlsx-zip64.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (xhigh)` | `agy/gemini-4-neon-high (:ro)` | `P1.1` | `parallel = 1` | `M1` |
| `P1.3` | [`P1.3-rust-xml-xsd-gost-cades-mchd-and-storage-gate.md`](phases/phase-01-monorepo-rust-engine-and-ci-chassis/P1.3-rust-xml-xsd-gost-cades-mchd-and-storage-gate.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (xhigh)` | `P1.2` | `parallel = 1` | `M1` |
| `P1.4` | [`P1.4-rust-wasm-host-olap-ffi-hooks-and-axum-sidecar.md`](phases/phase-01-monorepo-rust-engine-and-ci-chassis/P1.4-rust-wasm-host-olap-ffi-hooks-and-axum-sidecar.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (xhigh)` | `agy/gemini-4-neon-xhigh (:ro)` | `P1.3` | `parallel = 1` | `M1` |
| `P1.5` | [`P1.5-relic-server-host-wire-jcs-idempotency-and-ws.md`](phases/phase-01-monorepo-rust-engine-and-ci-chassis/P1.5-relic-server-host-wire-jcs-idempotency-and-ws.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P1.4` | `parallel = 1` | `M1` |
| `P1.6` | [`P1.6-sqlite3mc-standalone-client-and-tuf-autoupdate.md`](phases/phase-01-monorepo-rust-engine-and-ci-chassis/P1.6-sqlite3mc-standalone-client-and-tuf-autoupdate.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P1.4` | `parallel = 1` | `M1` |
| `P1.7` | [`P1.7-anti-decay-ci-17-lints-canary-parity-and-ctx.md`](phases/phase-01-monorepo-rust-engine-and-ci-chassis/P1.7-anti-decay-ci-17-lints-canary-parity-and-ctx.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (xhigh)` | `agy/gemini-4-neon-xhigh (:ro)` | `P1.5, P1.6` | `parallel = 1` | `M1` |

### Phase 02 — Мультиарендность `Tiered PG 19`, Персоны, `PII Vault`, `.axlic` и Бухфирма · ([`PHASE.md`](phases/phase-02-tenancy-authz-personas-pii-and-whitelabel/PHASE.md))

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P2.1` | [`P2.1-control-plane-ddl-tiered-pg19-odyssey-and-roles.md`](phases/phase-02-tenancy-authz-personas-pii-and-whitelabel/P2.1-control-plane-ddl-tiered-pg19-odyssey-and-roles.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (xhigh)` | `P1.7` | `parallel = 1` | `M1` |
| `P2.2` | [`P2.2-paired-force-rls-5guc-prologue-and-rls-ci-diff.md`](phases/phase-02-tenancy-authz-personas-pii-and-whitelabel/P2.2-paired-force-rls-5guc-prologue-and-rls-ci-diff.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (xhigh)` | `P2.1` | `parallel = 1` | `M1` |
| `P2.3` | [`P2.3-online-mode-migration-4s-cutover-and-authority-fence.md`](phases/phase-02-tenancy-authz-personas-pii-and-whitelabel/P2.3-online-mode-migration-4s-cutover-and-authority-fence.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (high)` | `P2.2` | `parallel = 1` | `M1` |
| `P2.4` | [`P2.4-active-persona-8roles-adaptive-sod-and-sensitive-fls.md`](phases/phase-02-tenancy-authz-personas-pii-and-whitelabel/P2.4-active-persona-8roles-adaptive-sod-and-sensitive-fls.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P2.2` | `parallel = 1` | `M1` |
| `P2.5` | [`P2.5-pii-vault-152fz-crypto-shredding-and-rkn179-act.md`](phases/phase-02-tenancy-authz-personas-pii-and-whitelabel/P2.5-pii-vault-152fz-crypto-shredding-and-rkn179-act.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P2.4` | `parallel = 1` | `M1` |
| `P2.6` | [`P2.6-axlic-3plane-licensing-tariffler-and-grace-readonly.md`](phases/phase-02-tenancy-authz-personas-pii-and-whitelabel/P2.6-axlic-3plane-licensing-tariffler-and-grace-readonly.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P2.4, P2.5` | `parallel = 1` | `M1` |
| `P2.7` | [`P2.7-b2b2c-partner-conveyor-radar-500db-and-oklch-brand.md`](phases/phase-02-tenancy-authz-personas-pii-and-whitelabel/P2.7-b2b2c-partner-conveyor-radar-500db-and-oklch-brand.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P2.3, P2.5, P2.6` | `parallel = 1` | `M1` |

### Phase 03 — Метаданные и Мультикнижная Главная Книга (`Zero-Reposting Universal Journal`) · ([`PHASE.md`](phases/phase-03-metadata-kernel-and-triple-book-gl/PHASE.md))

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P3.1` | [`P3.1-metadata-6primitives-gapless-num-and-16slot-guard.md`](phases/phase-03-metadata-kernel-and-triple-book-gl/P3.1-metadata-6primitives-gapless-num-and-16slot-guard.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (high)` | `P2.7` | `parallel = 1` | `M1` |
| `P3.2` | [`P3.2-coa-94n-offbalance-000ob-and-blake3-dimensions.md`](phases/phase-03-metadata-kernel-and-triple-book-gl/P3.2-coa-94n-offbalance-000ob-and-blake3-dimensions.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P3.1` | `parallel = 1` | `M1` |
| `P3.3` | [`P3.3-multibook-universal-journal-recon-bridge-and-storno.md`](phases/phase-03-metadata-kernel-and-triple-book-gl/P3.3-multibook-universal-journal-recon-bridge-and-storno.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (xhigh)` | `P3.2` | `parallel = 1` | `M1` |
| `P3.4` | [`P3.4-settlement-allocation-engine-60-62-and-76av-clearing.md`](phases/phase-03-metadata-kernel-and-triple-book-gl/P3.4-settlement-allocation-engine-60-62-and-76av-clearing.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (xhigh)` | `P3.3` | `parallel = 1` | `M1` |
| `P3.5` | [`P3.5-5date-period-locks-pbu22-art54-and-ukd-isf-routing.md`](phases/phase-03-metadata-kernel-and-triple-book-gl/P3.5-5date-period-locks-pbu22-art54-and-ukd-isf-routing.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P3.4` | `parallel = 1` | `M1` |
| `P3.6` | [`P3.6-multimode-fx-revaluation-pbu3-363fz-and-usn-spread.md`](phases/phase-03-metadata-kernel-and-triple-book-gl/P3.6-multimode-fx-revaluation-pbu3-363fz-and-usn-spread.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P3.4` | `parallel = 1` | `M1` |
| `P3.7` | [`P3.7-month-close-dag-pbu18-3channel-and-m1-hr-lite.md`](phases/phase-03-metadata-kernel-and-triple-book-gl/P3.7-month-close-dag-pbu18-3channel-and-m1-hr-lite.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (xhigh)` | `P3.5, P3.6` | `parallel = 1` | `M1` |

### Phase 04 — Налоги РФ 2026+, `Regulatory Cloud` (`.atcp` v2), ТКС и ЕНС `68.90` · ([`PHASE.md`](phases/phase-04-ru-tax-2026-regcloud-atcp-and-ens/PHASE.md))

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P4.1` | [`P4.1-atcp-v2-loader-ks-rule-ast-and-savepoint-dryrun.md`](phases/phase-04-ru-tax-2026-regcloud-atcp-and-ens/P4.1-atcp-v2-loader-ks-rule-ast-and-savepoint-dryrun.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (high)` | `P3.7` | `parallel = 1` | `M1` |
| `P4.2` | [`P4.2-vat-22pct-engine-transition-5b-books-and-5pct-ppm.md`](phases/phase-04-ru-tax-2026-regcloud-atcp-and-ens/P4.2-vat-22pct-engine-transition-5b-books-and-5pct-ppm.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (xhigh)` | `P4.1` | `parallel = 1` | `M1` |
| `P4.3` | [`P4.3-usn-20m-5-7pct-and-commutative-kudir-3cond-lattice.md`](phases/phase-04-ru-tax-2026-regcloud-atcp-and-ens/P4.3-usn-20m-5-7pct-and-commutative-kudir-3cond-lattice.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (xhigh)` | `P4.1` | `parallel = 1` | `M1` |
| `P4.4` | [`P4.4-osno-25pct-ausn-psn-and-tourist-tax-engines.md`](phases/phase-04-ru-tax-2026-regcloud-atcp-and-ens/P4.4-osno-25pct-ausn-psn-and-tourist-tax-engines.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P4.2, P4.3` | `parallel = 1` | `M1` |
| `P4.5` | [`P4.5-ru-baseline-2026-atcp-pack-and-324-golden-vectors.md`](phases/phase-04-ru-tax-2026-regcloud-atcp-and-ens/P4.5-ru-baseline-2026-atcp-pack-and-324-golden-vectors.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (xhigh)` | `agy/gemini-4-neon-xhigh (:ro)` | `P4.4` | `parallel = 1` | `M1` |
| `P4.6` | [`P4.6-law-watch-cleanroom-pipeline-and-500profile-polygon.md`](phases/phase-04-ru-tax-2026-regcloud-atcp-and-ens/P4.6-law-watch-cleanroom-pipeline-and-500profile-polygon.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P4.5` | `parallel = 1` | `M1` |
| `P4.7` | [`P4.7-tax-submission-port-astral-kontur-and-xsd-declarations.md`](phases/phase-04-ru-tax-2026-regcloud-atcp-and-ens/P4.7-tax-submission-port-astral-kontur-and-xsd-declarations.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P4.5` | `parallel = 1` | `M1` |
| `P4.8` | [`P4.8-ens-6890-notifications-1110355-and-4pass-reconciler.md`](phases/phase-04-ru-tax-2026-regcloud-atcp-and-ens/P4.8-ens-6890-notifications-1110355-and-4pass-reconciler.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P4.6, P4.7` | `parallel = 1` | `M1` |

### Phase 05 — Банк-клиент OpenAPI, Сверка эквайринга `57.03`, Казначейство и Прогноз ДДС · ([`PHASE.md`](phases/phase-05-open-banking-treasury-and-cash-forecast/PHASE.md))

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P5.1` | [`P5.1-openapi-top6-ru-banks-proxyma-gost-and-fencing.md`](phases/phase-05-open-banking-treasury-and-cash-forecast/P5.1-openapi-top6-ru-banks-proxyma-gost-and-fencing.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P3.7` | `parallel = 1` | `M1` |
| `P5.2` | [`P5.2-statement-dedup-4level-1c-txt-and-tainted-categorizer.md`](phases/phase-05-open-banking-treasury-and-cash-forecast/P5.2-statement-dedup-4level-1c-txt-and-tainted-categorizer.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P5.1` | `parallel = 1` | `M1` |
| `P5.3` | [`P5.3-order-58n-payment-builder-and-3barrier-ai-money-ban.md`](phases/phase-05-open-banking-treasury-and-cash-forecast/P5.3-order-58n-payment-builder-and-3barrier-ai-money-ban.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (xhigh)` | `P4.5, P5.2` | `parallel = 1` | `M1` |
| `P5.4` | [`P5.4-acquiring-sbp-5703-subset-sum-and-22pct-fee-vat.md`](phases/phase-05-open-banking-treasury-and-cash-forecast/P5.4-acquiring-sbp-5703-subset-sum-and-22pct-fee-vat.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P4.5, P5.2` | `parallel = 1` | `M1` |
| `P5.5` | [`P5.5-treasury-payment-requests-sod-and-payment-calendar.md`](phases/phase-05-open-banking-treasury-and-cash-forecast/P5.5-treasury-payment-requests-sod-and-payment-calendar.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P5.3, P5.4` | `parallel = 1` | `M1` |
| `P5.6` | [`P5.6-quantile-cash-forecast-30-90d-and-ens-tax-reserve.md`](phases/phase-05-open-banking-treasury-and-cash-forecast/P5.6-quantile-cash-forecast-30-90d-and-ens-tax-reserve.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P4.8, P5.5` | `parallel = 1` | `M1` |

### Phase 06 — Первичка, ЮЗЭДО (УПД `5.03`), ГОСТ УКЭП, OCR, Архив 402-ФЗ и ФСБУ Активы · ([`PHASE.md`](phases/phase-06-primary-docs-edo-ukep-ocr-and-fsbu-assets/PHASE.md))

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P6.1` | [`P6.1-primary-docs-upd503-5b-ukd502-etrn-and-typst-forms.md`](phases/phase-06-primary-docs-edo-ukep-ocr-and-fsbu-assets/P6.1-primary-docs-upd503-5b-ukd502-etrn-and-typst-forms.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P4.8, P5.6` | `parallel = 1` | `M1` |
| `P6.2` | [`P6.2-edo-provider-port-diadoc-sbis-roaming-and-us-cutoff.md`](phases/phase-06-primary-docs-edo-ukep-ocr-and-fsbu-assets/P6.2-edo-provider-port-diadoc-sbis-roaming-and-us-cutoff.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P6.1` | `parallel = 1` | `M1` |
| `P6.3` | [`P6.3-split-gost-ukep-cades-x-long-and-7step-mchd003.md`](phases/phase-06-primary-docs-edo-ukep-ocr-and-fsbu-assets/P6.3-split-gost-ukep-cades-x-long-and-7step-mchd003.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (xhigh)` | `P6.2` | `parallel = 1` | `M1` |
| `P6.4` | [`P6.4-xpia-safe-ocr-pipeline-docling-hsv-and-bec-antifraud.md`](phases/phase-06-primary-docs-edo-ukep-ocr-and-fsbu-assets/P6.4-xpia-safe-ocr-pipeline-docling-hsv-and-bec-antifraud.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (high)` | `P6.1` | `parallel = 1` | `M1` |
| `P6.5` | [`P6.5-vaulter-402fz-legal-hold-cades-a-and-art93-on-docnpno.md`](phases/phase-06-primary-docs-edo-ukep-ocr-and-fsbu-assets/P6.5-vaulter-402fz-legal-hold-cades-a-and-art93-on-docnpno.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P6.3, P6.4` | `parallel = 1` | `M1` |
| `P6.6` | [`P6.6-fsbu-6-14-26-temporal-asset-revisions-and-depreciation.md`](phases/phase-06-primary-docs-edo-ukep-ocr-and-fsbu-assets/P6.6-fsbu-6-14-26-temporal-asset-revisions-and-depreciation.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P6.1` | `parallel = 1` | `M1` |
| `P6.7` | [`P6.7-fsbu-25-lease-discounting-rou-liability-zero-float.md`](phases/phase-06-primary-docs-edo-ukep-ocr-and-fsbu-assets/P6.7-fsbu-25-lease-discounting-rou-liability-zero-float.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (high)` | `P6.6` | `parallel = 1` | `M1` |
| `P6.8` | [`P6.8-fsbu-4-2023-bfo-xsd511-and-thousand-rub-balancer.md`](phases/phase-06-primary-docs-edo-ukep-ocr-and-fsbu-assets/P6.8-fsbu-4-2023-bfo-xsd511-and-thousand-rub-balancer.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P6.5, P6.7` | `parallel = 1` | `M1` |

### Phase 07 — СКД 2.0, Двуликий UX (`AxDataGrid`), Конструктор `AiFina Studio` и Миграция из 1С · ([`PHASE.md`](phases/phase-07-skd2-dual-ux-studio-and-1c-migration/PHASE.md))

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P7.1` | [`P7.1-skd2-semantic-query-rpt-rollups-and-aifina-olap.md`](phases/phase-07-skd2-dual-ux-studio-and-1c-migration/P7.1-skd2-semantic-query-rpt-rollups-and-aifina-olap.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (high)` | `P6.8` | `parallel = 1` | `M1` |
| `P7.2` | [`P7.2-statutory-and-mgmt-reports-osv-chess-cf-and-drilldown.md`](phases/phase-07-skd2-dual-ux-studio-and-1c-migration/P7.2-statutory-and-mgmt-reports-osv-chess-cf-and-drilldown.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P7.1` | `parallel = 1` | `M1` |
| `P7.3` | [`P7.3-trina-grid-lean-vendor-and-axdatagrid-100k-virtualized.md`](phases/phase-07-skd2-dual-ux-studio-and-1c-migration/P7.3-trina-grid-lean-vendor-and-axdatagrid-100k-virtualized.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P7.1` | `parallel = 1` | `M1` |
| `P7.4` | [`P7.4-dual-persona-axf-owner-10s-cockpit-and-chief-workbench.md`](phases/phase-07-skd2-dual-ux-studio-and-1c-migration/P7.4-dual-persona-axf-owner-10s-cockpit-and-chief-workbench.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P7.2, P7.3` | `parallel = 1` | `M1` |
| `P7.5` | [`P7.5-aifina-studio-ir-v2-zero-ddl-cst-and-overlay-sandbox.md`](phases/phase-07-skd2-dual-ux-studio-and-1c-migration/P7.5-aifina-studio-ir-v2-zero-ddl-cst-and-overlay-sandbox.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (high)` | `P7.4` | `parallel = 1` | `M1` |
| `P7.6` | [`P7.6-studio-wasm-hooks-savepoint-and-ast-patcher.md`](phases/phase-07-skd2-dual-ux-studio-and-1c-migration/P7.6-studio-wasm-hooks-savepoint-and-ast-patcher.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P7.5` | `parallel = 1` | `M1` |
| `P7.7` | [`P7.7-onec-extractor-epf-afmig-unpacker-and-enterprisedata.md`](phases/phase-07-skd2-dual-ux-studio-and-1c-migration/P7.7-onec-extractor-epf-afmig-unpacker-and-enterprisedata.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P7.2, P7.6` | `parallel = 1` | `M1` |
| `P7.8` | [`P7.8-migration-dual-000-ai-coa-mapper-3gate-and-parallel-run.md`](phases/phase-07-skd2-dual-ux-studio-and-1c-migration/P7.8-migration-dual-000-ai-coa-mapper-3gate-and-parallel-run.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (high)` | `P7.6, P7.7` | `parallel = 1` | `M1` |

### Phase 08 — Stateless MCP `2026-07-28`, 5 AI-Агентов учёта, Air-Gap AI и **M1 Core Gate** · ([`PHASE.md`](phases/phase-08-agentools-mcp-ai-copilots-and-airgap/PHASE.md))

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P8.1` | [`P8.1-stateless-mcp-2026-07-28-progressive-128tools-and-claimcheck.md`](phases/phase-08-agentools-mcp-ai-copilots-and-airgap/P8.1-stateless-mcp-2026-07-28-progressive-128tools-and-claimcheck.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (high)` | `P7.8` | `parallel = 1` | `M1` |
| `P8.2` | [`P8.2-prepare-edit-approve-commit-2tx-cocommit-and-dev-mcp.md`](phases/phase-08-agentools-mcp-ai-copilots-and-airgap/P8.2-prepare-edit-approve-commit-2tx-cocommit-and-dev-mcp.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P8.1` | `parallel = 1` | `M1` |
| `P8.3` | [`P8.3-scenario-runner-sagas-and-tier3-9gate-bank-autopilot.md`](phases/phase-08-agentools-mcp-ai-copilots-and-airgap/P8.3-scenario-runner-sagas-and-tier3-9gate-bank-autopilot.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P8.2` | `parallel = 1` | `M1` |
| `P8.4` | [`P8.4-ai-month-close-copilot-36checks-and-ai-cfo-whatif.md`](phases/phase-08-agentools-mcp-ai-copilots-and-airgap/P8.4-ai-month-close-copilot-36checks-and-ai-cfo-whatif.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P8.3` | `parallel = 1` | `M1` |
| `P8.5` | [`P8.5-legal-rag-knowkit-r0-guard-and-art54-1-counterparty-radar.md`](phases/phase-08-agentools-mcp-ai-copilots-and-airgap/P8.5-legal-rag-knowkit-r0-guard-and-art54-1-counterparty-radar.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P8.3, P8.4` | `parallel = 1` | `M1` |
| `P8.6` | [`P8.6-controllm-window-metering-and-airgap-local-ai-pack.md`](phases/phase-08-agentools-mcp-ai-copilots-and-airgap/P8.6-controllm-window-metering-and-airgap-local-ai-pack.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P8.4, P8.5` | `parallel = 1` | `M1` |
| `P8.7` | [`P8.7-m1-core-qualification-harness-and-double-review-gate.md`](phases/phase-08-agentools-mcp-ai-copilots-and-airgap/P8.7-m1-core-qualification-harness-and-double-review-gate.md) | `aifina` | `gpt-6.1-terra (m) / H-med` | `codex/gpt-6.2-sol (xhigh)` | **Double Review:** `agy/gemini-4-neon-xhigh (:ro)` + `codex/gpt-6.2-astra (xhigh)` | `P8.6` | `parallel = 1` | `M1 Gate` |

### Phase 09 — Экосистемные швы: `Billium` (`FinBridge`), `FlexCRM`, `AiResto` и `Agelto` · ([`PHASE.md`](phases/phase-09-ecosystem-seams-billium-flexcrm-airesto/PHASE.md))

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P9.1` | [`P9.1-finbridge-billium-10facts-9801-quarantine-and-acc62-recon.md`](phases/phase-09-ecosystem-seams-billium-flexcrm-airesto/P9.1-finbridge-billium-10facts-9801-quarantine-and-acc62-recon.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (xhigh)` | `P8.7` | `parallel = 1` | `Stage 2 (M2)` |
| `P9.2` | [`P9.2-flexcrm-sibling-token-deal-custom-element-and-skwasm.md`](phases/phase-09-ecosystem-seams-billium-flexcrm-airesto/P9.2-flexcrm-sibling-token-deal-custom-element-and-skwasm.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P9.1` | `parallel = 1` | `Stage 2 (M2)` |
| `P9.3` | [`P9.3-flexcrm-federated-mcp-ue-advance-lock-and-php-dart-saga.md`](phases/phase-09-ecosystem-seams-billium-flexcrm-airesto/P9.3-flexcrm-federated-mcp-ue-advance-lock-and-php-dart-saga.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P9.2` | `parallel = 1` | `Stage 2 (M2)` |
| `P9.4` | [`P9.4-flexcrm-attendance-t13-dual-mode-payroll-bridge.md`](phases/phase-09-ecosystem-seams-billium-flexcrm-airesto/P9.4-flexcrm-attendance-t13-dual-mode-payroll-bridge.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P9.3` | `parallel = 1` | `Stage 2 (M2)` |
| `P9.5` | [`P9.5-airesto-shift-close-ttk-fsbu28-and-3b-catering-guard.md`](phases/phase-09-ecosystem-seams-billium-flexcrm-airesto/P9.5-airesto-shift-close-ttk-fsbu28-and-3b-catering-guard.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P9.1` | `parallel = 1` | `Stage 2 (M2)` |
| `P9.6` | [`P9.6-agelto-44fz-223fz-igk-treasury-and-55igk-shield.md`](phases/phase-09-ecosystem-seams-billium-flexcrm-airesto/P9.6-agelto-44fz-223fz-igk-treasury-and-55igk-shield.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P9.4, P9.5` | `parallel = 1` | `Stage 2 (M2)` |

### Phase 10 — Конфигурация «Торговля, Склад `FIFO/AVCO` и Селлеры WB / Ozon / Я.Маркет» · ([`PHASE.md`](phases/phase-10-conf-trade-fifo-and-marketplace-sellers/PHASE.md))

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P10.1` | [`P10.1-split-stock-cost-ledger-fifo-avco-zqc01-and-lot-lineage.md`](phases/phase-10-conf-trade-fifo-and-marketplace-sellers/P10.1-split-stock-cost-ledger-fifo-avco-zqc01-and-lot-lineage.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (xhigh)` | `P8.7` | `parallel = 1` | `Stage 2 (M3)` |
| `P10.2` | [`P10.2-short-positions-unbilled-60-late-tzr-dag-and-fsbu28.md`](phases/phase-10-conf-trade-fifo-and-marketplace-sellers/P10.2-short-positions-unbilled-60-late-tzr-dag-and-fsbu28.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (high)` | `P10.1` | `parallel = 1` | `Stage 2 (M3)` |
| `P10.3` | [`P10.3-chestny-znak-fbo-fbs-kiz-and-rnpt-hybrid-routing.md`](phases/phase-10-conf-trade-fifo-and-marketplace-sellers/P10.3-chestny-znak-fbo-fbs-kiz-and-rnpt-hybrid-routing.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P10.2` | `parallel = 1` | `Stage 2 (M3)` |
| `P10.4` | [`P10.4-wb-ozon-ym-streaming-reports-blake3-and-zero-delta51.md`](phases/phase-10-conf-trade-fifo-and-marketplace-sellers/P10.4-wb-ozon-ym-streaming-reports-blake3-and-zero-delta51.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P10.3` | `parallel = 1` | `Stage 2 (M3)` |
| `P10.5` | [`P10.5-seller-tax-2026-spp-ozon-points-and-kvo26-kvo01-split.md`](phases/phase-10-conf-trade-fifo-and-marketplace-sellers/P10.5-seller-tax-2026-spp-ozon-points-and-kvo26-kvo01-split.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (xhigh)` | `P10.4` | `parallel = 1` | `Stage 2 (M3)` |
| `P10.6` | [`P10.6-eaeu-dual-track-mp-buyout-upd-and-fts-statform.md`](phases/phase-10-conf-trade-fifo-and-marketplace-sellers/P10.6-eaeu-dual-track-mp-buyout-upd-and-fts-statform.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P10.5` | `parallel = 1` | `Stage 2 (M3)` |

### Phase 11 — Конфигурация «Зарплата и Кадры» Stage 2 (`conf:payroll_zup` — полный ЗУП) · ([`PHASE.md`](phases/phase-11-conf-payroll-hr-zup-and-statutory/PHASE.md))

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P11.1` | [`P11.1-hr-core-staffing-gist-efs1-outbox-and-zero-ddl-zup-switch.md`](phases/phase-11-conf-payroll-hr-zup-and-statutory/P11.1-hr-core-staffing-gist-efs1-outbox-and-zero-ddl-zup-switch.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P9.4` | `parallel = 1` | `Stage 2 (M3)` |
| `P11.2` | [`P11.2-displacement-matrix-retro-engine-and-tk137-advance-gate.md`](phases/phase-11-conf-payroll-hr-zup-and-statutory/P11.2-displacement-matrix-retro-engine-and-tk137-advance-gate.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (high)` | `P11.1` | `parallel = 1` | `Stage 2 (M3)` |
| `P11.3` | [`P11.3-pp922-540-avg-earnings-rk-sn-2006-sedo-sfr-and-9601.md`](phases/phase-11-conf-payroll-hr-zup-and-statutory/P11.3-pp922-540-avg-earnings-rk-sn-2006-sedo-sfr-and-9601.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (high)` | `P11.2` | `parallel = 1` | `Stage 2 (M3)` |
| `P11.4` | [`P11.4-ndfl-2026-5step-rk-sn-450k-and-sme-15pct-mrot-contributions.md`](phases/phase-11-conf-payroll-hr-zup-and-statutory/P11.4-ndfl-2026-5step-rk-sn-450k-and-sme-15pct-mrot-contributions.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (xhigh)` | `P11.3` | `parallel = 1` | `Stage 2 (M3)` |
| `P11.5` | [`P11.5-dual-key-hr-pii-vault-k3-70-summary-and-fssp-229fz.md`](phases/phase-11-conf-payroll-hr-zup-and-statutory/P11.5-dual-key-hr-pii-vault-k3-70-summary-and-fssp-229fz.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P11.4` | `parallel = 1` | `Stage 2 (M3)` |
| `P11.6` | [`P11.6-statutory-6ndfl-rsv-psv-efs1-xsd-and-ks-qualification.md`](phases/phase-11-conf-payroll-hr-zup-and-statutory/P11.6-statutory-6ndfl-rsv-psv-efs1-xsd-and-ks-qualification.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P11.5` | `parallel = 1` | `Stage 2 (M3)` |

### Phase 12 — Строительство ПБУ 2/2008, Консолидация Холдинга ВГО, `RegHub` и **M4 GA Release Gate** · ([`PHASE.md`](phases/phase-12-construction-holding-vgo-reghub-and-release-gate/PHASE.md))

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P12.1` | [`P12.1-conf-construction-pbu2-4602-ks2-ks3-22pct-and-m15-003.md`](phases/phase-12-construction-holding-vgo-reghub-and-release-gate/P12.1-conf-construction-pbu2-4602-ks2-ks3-22pct-and-m15-003.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P9.6, P10.6, P11.6` | `parallel = 1` | `Stage 2 (M4)` |
| `P12.2` | [`P12.2-conf-holding-vgo-icmr-5class-elimination-and-fifo-urp.md`](phases/phase-12-construction-holding-vgo-reghub-and-release-gate/P12.2-conf-holding-vgo-icmr-5class-elimination-and-fifo-urp.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (xhigh)` | `P12.1` | `parallel = 1` | `Stage 2 (M4)` |
| `P12.3` | [`P12.3-studio-3phase-promote-to-code-module-plg-online.md`](phases/phase-12-construction-holding-vgo-reghub-and-release-gate/P12.3-studio-3phase-promote-to-code-module-plg-online.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `P12.1` | `parallel = 1` | `Stage 2 (M4)` |
| `P12.4` | [`P12.4-reghub-marketplace-wasi-bwrap-4barrier-killswitch-and-mor.md`](phases/phase-12-construction-holding-vgo-reghub-and-release-gate/P12.4-reghub-marketplace-wasi-bwrap-4barrier-killswitch-and-mor.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (high)` | `P12.2, P12.3` | `parallel = 1` | `Stage 2 (M4)` |
| `P12.5` | [`P12.5-vopr-10k-stateful-chaos-f01-f15-and-90pct-mutation-suite.md`](phases/phase-12-construction-holding-vgo-reghub-and-release-gate/P12.5-vopr-10k-stateful-chaos-f01-f15-and-90pct-mutation-suite.md) | `aifina` | `gpt-6.1-terra (m) / H-low` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (xhigh)` | `P12.4` | `parallel = 1` | `Stage 2 (M4)` |
| `P12.6` | [`P12.6-ga-full-acceptance-oci-sbom-and-double-review-release-gate.md`](phases/phase-12-construction-holding-vgo-reghub-and-release-gate/P12.6-ga-full-acceptance-oci-sbom-and-double-review-release-gate.md) | `aifina` | `gpt-6.1-terra (m) / H-med` | `codex/gpt-6.2-sol (xhigh)` | **Double Review:** `agy/gemini-4-neon-xhigh (:ro)` + `codex/gpt-6.2-astra (xhigh)` | `P12.5` | `parallel = 1` | `GA Gate` |

---

## 3. 4-стадийный цикл задачи, Аппаратная `:ro` песочница ревью и 5 триггеров `Hard Stop`

### 3.1 Четыре стадии обработки каждой карточки `PX.Y`
1. **Stage 0 — `context-scout` (`<= 8000` токенов, `read-only`):** читает только `§1 Minimal Starting Reads` карточки + AST-индекс `tools/ctx/` (`L0–L2`) и возвращает сжатую карту сигнатур и `Unknowns:`. Если `Unknowns:` содержит блокер — Супервизор останавливает запуск исполнителя до фиксации уточнения в спеке (`retrospective-tune`).
2. **Stage 1 — `Execute + Canary & Local Bash Gates`:** исполнитель работает в кандидат-ветке `cand/PX.Y-r1` строго внутри `§2 Locked Write Set`. Перед вызовом ревьюера Супервизор лично проверяет:
   - побайтовый дифф против `START_SHA` (`0` файлов вне `§2 Locked Write Set` и `0` мутаций `tools/statutory_harness/vectors/`);
   - зелёный прогон негативного `Canary Gate` (`< 10 с`, срабатывание всех 17 фикстур `axioma_lints`, `Premortem К1`);
   - зелёный прогон всего скрипта `§5 Executable Acceptance Gate Commands` на неизменяемом `CANDIDATE_SHA` (`skipped == 0`, `failures == 0`).
3. **Stage 2 — `Bounded Cross-Provider Review (MAX_REVIEW_ROUNDS = 1)`:** Супервизор экспортирует чистый архив дерева без истории Git и монтирует его в ядерную read-only песочницу:

```bash
#!/usr/bin/env bash
set -euo pipefail

STATE_DIR="${AIFINA_SUPERVISOR_STATE_DIR:-/var/lib/aifina-supervisor}"
BUNDLE_DIR="${STATE_DIR}/ro-bundles/${TASK_ID}-${CANDIDATE_SHA}"
mkdir -p "$BUNDLE_DIR"
git -C "$REPO_PATH" archive --format=tar "$CANDIDATE_SHA" | tar -x -C "$BUNDLE_DIR"
test ! -e "$BUNDLE_DIR/.git"

PRE_TREE_SHA="$(find "$BUNDLE_DIR" -type f -print0 | sort -z | xargs -0 sha256sum | sha256sum | awk '{print $1}')"

bwrap \
  --unshare-all \
  --die-with-parent \
  --ro-bind /usr /usr \
  --ro-bind /bin /bin \
  --ro-bind /lib /lib \
  --ro-bind-try /lib64 /lib64 \
  --ro-bind "$BUNDLE_DIR" /workspace \
  --tmpfs /tmp \
  --tmpfs /run \
  --chdir /workspace \
  -- "$REVIEWER_CMD"

POST_TREE_SHA="$(find "$BUNDLE_DIR" -type f -print0 | sort -z | xargs -0 sha256sum | sha256sum | awk '{print $1}')"
if [ "$PRE_TREE_SHA" != "$POST_TREE_SHA" ]; then
  echo "HARD STOP D6-2: Read-only review bundle mutated!" >&2
  exit 99
fi
```

   - **Исход A (`APPROVED`, `blocker == 0 && major == 0`):** переход к `git merge --ff-only`.
   - **Исход B (`CONDITIONAL_PASS_MECHANICAL` — ТОЛЬКО вне `P8.7` и `P12.6`):** `1–2` локальных механических замечания устраняются одним коммитом и подтверждаются `Adversarial Verifier` + баш-гейтами без запуска второго LLM-раунда.
   - **Исход C (`NEEDS_FIXES`):** разрешён максимум **один** дополнительный раунд (`Round 2`) ТОЛЬКО при наличии подтверждённого `Blocker`/`Major` безопасности/RLS/потери копеек или `>= 3` дефектов. Третий раунд (`round3`) категорически запрещён (`D6-1`).
4. **Stage 3 — `retrospective-tune` и `git merge --ff-only`:** при любом выходе в `Round 2` или срабатывании `context-scout` Супервизор дописывает запись в `plan/runtime/plan-retrospective-log.jsonl` (`first_pass >= 85%`, `round2 <= 15%`) и уточняет будущие карточки, чтобы ошибка не повторялась на следующих фазах.

### 3.2 Пять безусловных триггеров аварийной остановки роя (`Hard Stops D6-1..D6-5`)
- **`D6-1 (Review Loop Stop)`:** карточка не получила `APPROVED` после `Round 2` (`round3 == 0%`).
- **`D6-2 (Boundary / Vector Tamper)`:** обнаружена попытка записи вне `§2 Locked Write Set`, мутация `:ro` бандла ревьюера или изменение эталонных векторов `tools/statutory_harness/vectors/`.
- **`D6-3 (Canary or Phase GREEN Failure)`:** негативный `Canary Gate` перестал ловить хотя бы одно из 17 правил `axioma_lints`, либо `Phase GREEN Auditor` вернул `RED` после 1 попытки исправления.
- **`D6-4 (Author History Collision on Double Review)`:** на `P8.7` или `P12.6` невозможно собрать двух независимых не-авторских подписантов из-за пересечения с `author_history`.
- **`D6-5 (Accounting / Tax / RLS Mathematical Breach)`:** нарушение `I1a/I1b` (`ΣDr != ΣCr`), потеря хотя бы 1 копейки в Golden-векторах НК РФ/ФСБУ или провал мутанта `rls_ci_diff M01..M12`.

---

## 4. Preflight-проверка окружения перед стартом роя

```bash
#!/usr/bin/env bash
set -euo pipefail

STATE_DIR="${AIFINA_SUPERVISOR_STATE_DIR:-/var/lib/aifina-supervisor}"
mkdir -p "${STATE_DIR}/reviews" "${STATE_DIR}/ro-bundles" "${STATE_DIR}/integration"

for bin in git bwrap dart flutter cargo rustc psql sqlite3 jq python3; do
  if ! command -v "$bin" >/dev/null 2>&1; then
    echo "MISSING REQUIRED BINARY: $bin" >&2
    exit 1
  fi
done

for repo in \
  /home/vostrikov/projects/aifina \
  /home/vostrikov/projects/packages/erp-sdk \
  /home/vostrikov/projects/packages/agentools \
  /home/vostrikov/projects/packages/billium \
  /home/vostrikov/projects/packages/tariffler \
  /home/vostrikov/projects/packages/vaulter \
  /home/vostrikov/projects/packages/knowkit \
  /home/vostrikov/projects/packages/proxyma; do
  test -d "$repo/.git"
done

echo "PREFLIGHT OK: Ready to launch AiFina 2.0 Swarm Supervisor"
```

---

## 5. Готовый промпт запуска Оркестратора (`/goal`)

Скопируйте и запустите в корне `/home/vostrikov/projects/aifina`:

```text
/goal Ты — Supervisor-Orchestrator автономной разработки платформы AiFina 2.0 по замороженному плану в `/home/vostrikov/projects/aifina/plan/`.

1. Прочитай `plan/README.md`, `plan/AUDIT-CLOSURE-LEDGER.md` и `plan/EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`. Убедись, что аудит плана закрыт (`0` открытых Blocker/Major), и выполни Preflight-проверку из §4 с инициализацией `${AIFINA_SUPERVISOR_STATE_DIR:-/var/lib/aifina-supervisor}`.
2. Выбери профиль исполнения (`--profile=m1-core` для 65 задач `P0.1..P8.7` до M1 Core Release Gate или `--profile=full` для всех 89 задач `P0.1..P12.6` до M4 GA Release Gate; по умолчанию `--profile=full`).
3. Строго соблюдай закон `ADR-075`:
   - Ты НИКОГДА не пишешь продуктовый код вручную — только оркестрируешь Stage 0 (`context-scout`) -> Stage 1 (`Executor` внутри `§2 Locked Write Set` + личный прогон `Canary Gate` и `§5 Bash Gates` на неизменяемом `CANDIDATE_SHA`) -> Stage 2 (`100% cross-provider Reviewer` внутри ядерной `:ro` песочницы `bwrap` поверх `git archive CANDIDATE_SHA` с `0 .git`, `MAX_REVIEW_ROUNDS = 1`, потолок `Round 2`, `round3 == 0%`) -> Stage 3 (`retrospective-tune` + `git merge --ff-only`).
   - В `Phase 00` допустим параллельный запуск только независимых внешних репозиториев (`P0.1`, `P0.5`, `P0.6`, `P0.7`), затем последовательная цепочка `P0.2 -> P0.3 -> P0.4` в `packages/erp-sdk`. Начиная с `P1.1` внутри `/home/vostrikov/projects/aifina` строго держи `parallel = 1`.
   - После закрывающей задачи каждой фазы запускай свежего не-авторского `Phase GREEN Auditor`. На `P8.7` и `P12.6` обязательно получи две независимые квитанции `APPROVED` (`Neon-XHigh :ro` + `Astra-XHigh -s read-only`) без механического закрытия.
   - При срабатывании любого из триггеров `D6-1..D6-5` немедленно останови конвейер и выведи точный отчёт с путями артефактов.
4. Не останавливайся до полного зелёного прохождения всех задач выбранного профиля и выпуска подписанного релизного отчёта.
```
