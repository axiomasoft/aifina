# Phase 12 — Строительство ПБУ 2/2008 (`configs/construction`), Консолидация Холдинга ВГО (`configs/holding`), `Studio` Promote & Headless OEM SDK, `RegHub` и **M4 GA Release Gate**

> **Архитектурный оверрайд ([`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md)):** Вся фаза 12 строится строго на целевом стеке **AiFina 2.0**: **Толстый `Unified Rust Core`** (`crates/aifina-rs/crates/aifina-*`, Edition 2024, `rustc >= 1.99.1`, `#![forbid(unsafe_code)]` в домене), универсальный 10-табличный `crates/aifina-tax` + страновые пакеты `packs/ru` / `packs/ae`, отраслевые Rust-конфигурации `configs/construction` (поверх `crates/aifina-stock`, `0` зависимости от `configs/trade`) и `configs/holding`, `aifina-wasm-host` (`Wasmtime =51.0.1`, WASI 0.2), `aifina-parser-sandbox`, **два ультра-тонких UI-рендерера** — Thin Flutter Native (`apps/aifina-client`, Desktop & Mobile ONLY) и Thin React 19 / TypeScript (`apps/aifina-web`, Cloud & On-Prem Browser), а также Headless OEM SDK (`UniFFI`, `Kiota` / `openapi-generator >= 7.25.0`). `0%` серверного Dart и `0%` Flutter Web.

> **Эшелон поставки:** `Stage 2 (M4 Construction, Holding VGO, Studio Promote & OEM SDK, RegHub & GA Release Gate)` (`--profile=full`: финальная фаза всех `89` карточек `P0.1 .. P12.6`)
> **Репозиторий исполнения:** `/home/vostrikov/projects/aifina` (строгий режим `parallel = 1`, слияние кандидатов исключительно через `git merge --ff-only`)
> **Входной рубеж:** закрытые карточки [`P9.6`](../phase-09-ecosystem-seams-billium-flexcrm-airesto/P9.6-agelto-44fz-223fz-igk-treasury-and-55igk-shield.md), [`P10.6`](../phase-10-conf-trade-fifo-and-marketplace-sellers/P10.6-eaeu-dual-track-mp-buyout-upd-and-fts-statform.md) и [`P11.6`](../phase-11-conf-payroll-hr-zup-and-statutory/P11.6-statutory-6ndfl-rsv-psv-efs1-xsd-and-ks-qualification.md)
> **Выходной рубеж фазы и всей программы:** [`P12.6`](./P12.6-ga-full-acceptance-oci-sbom-and-double-review-release-gate.md) (**M4 GA Release Gate**) с **Mandatory Double Review** (`codex/gpt-6.2-astra (xhigh)` + `agy/gemini-4-carbon-medium (:ro)`) + финальный вердикт `Phase GREEN Auditor` (`effort = xhigh`)
> **Нормативная база:** [`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md) · [`v2/01 Rust ERP SDK`](../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`v2/02 Universal Tax Engine`](../../specs/v2/02-universal-tax-engine-and-packs.md) · [`v2/03 Studio & 3-Level SDK`](../../specs/v2/03-studio-managed-forms-and-3level-sdk.md) · [`v2/04 Execution Sequence`](../../specs/v2/04-execution-sequence-and-jit-playbook.md) · [`MODULE-NAMING-AND-BOUNDARIES.md`](../../MODULE-NAMING-AND-BOUNDARIES.md) · [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](../../EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) · [`ADR-016`](../../decisions/02-tenancy-access-licensing-and-whitelabel.md) · [`ADR-061`](../../decisions/09-studio-sdk-agentools-and-ai.md) · [`ADR-068`](../../decisions/10-ecosystem-reghub-verification-and-swarm.md) · [`ADR-070..ADR-075`](../../decisions/10-ecosystem-reghub-verification-and-swarm.md) · [`Домен 06 §5`](../../domains/06-multitenancy-whitelabel-firms-and-holding-vgo.md) · [`Домен 09 §3`](../../domains/09-aifina-studio-dev-sdk-2-and-fluent-query-dsl.md) · [`Домен 10 §4–§5`](../../domains/10-agentools-l3-mcp-ai-copilots-and-ecosystem-seams.md) · [`DDL-04 §1, §6`](../../specs/ddl/04-studio-ai-seams-and-configurations-tables.md) · [`Поток 04 E2E-23`](../../specs/flows/04-marketplace-sellers-payroll-zup-and-ecosystem-seams.md) · [`S05.01..04`](../../specs/safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md).

---

## 1. Цель фазы и незыблемые архитектурные инварианты

**Цель `Phase 12`** — завершить платформу `AiFina 2.0` до уровня полной промышленной готовности **General Availability (`M4 GA`)**: развернуть отраслевую строительную Rust-конфигурацию `configs/construction` (ПБУ 2/2008, КС-2/КС-3 с НДС 22% через `aifina-tax` + `packs/ru`, `62.ГУ`/`60.ГУ`, `М-15` поверх `crates/aifina-stock` без зависимости от `configs/trade`), холдинговую консолидацию и элиминацию 5 классов ВГО `configs/holding` с мультиюрисдикционными деревьями `tax_filing_unit` без мутации книг `RSBU`, бесшовный онлайн-переход пользовательских сущностей `Promote to Code Module` (`cst_* -> plg_*`) + упаковку **Level 3 Headless OEM SDK** (Native Rust crates + Mozilla `UniFFI` + Microsoft `Kiota` / `openapi-generator >= 7.25.0`), партнёрский маркетплейс `RegHub` с песочницами `Wasmtime =51.0.1` (`WASI 0.2`) / `aifina-parser-sandbox` (`bwrap --tmpfs /run`), строгой UI-изоляцией `<iframe sandbox>` / разделяемым WebView SEP-1865 и 4-барьерным Kill-Switch (`< 5 мс`), доказательный Rust-симулятор `VOPR` (`10 000` трасс + `F01..F15` + Mutation Score `>= 90%` через `cargo-mutants` / `aifina-ci`) и воспроизводимый релизный гейт `P12.6` со `CycloneDX` + `SPDX 2.3` + `cargo-auditable` SBOM, `SLSA v1.0` provenance и двойным ревью по всему периметру (`Unified Rust Core + Thin Flutter Native + Thin React 19 Web`).

### Сквозные инварианты фазы (`Phase 12 Invariants`)

1. **`INV-CNS-PBU2`, `INV-CNS-KS2-VAT22` и `INV-CNS-NO-TRADE-DEP` (Строительный подряд ПБУ 2/2008, КС-2/КС-3 и давальческое сырьё `М-15`, `ADR-068`):**
   - крейт `configs/construction` (`aifina-config-construction`, Level 8 DAG) зависит напрямую от **`crates/aifina-stock`** для партионного учёта материалов заказчика `10.07` и имеет **строго `0` зависимости от `configs/trade`**; все налоговые ставки (`22/100`, `22/122`, ПБУ 18/02 `25/100`) и явный `RoundingMode` поступают исключительно через `crates/aifina-tax` (`TaxEngine`) + `packs/ru` (`ru.atcp` / `packs/ru.wasm`);
   - степень готовности переходящего договора подряда в `cns_contract_pbu2` считается способом `COST_TO_COST_2001` строго по списанным прямым затратам счёта `20.01` при полном исключении неуложенных материалов `10.01`/`10.08`, авансов субподрядчикам `60.02` и давальческого сырья заказчика `003` (ожидаемый убыток признаётся немедленно по п. 19–22 ПБУ 2/2008 через `aifina_core::CumulativeTargetPoster`);
   - до подписания КС-2 непредъявленная выручка отражается на активе `46.02` (а превышение предъявленного — на `62.02.БФР` без красных остатков) с резервированием отложенного НДС на `76.Н` (`0` записей в Книге продаж) и балансовым начислением ОНО `77` / ОНА `09` по ставке ПБУ 18/02 из `packs/ru`;
   - подписание пакета КС-2/КС-3 из `FlexCRM vert_construction` через `aifina-bridges` начисляет **НДС `22%` (КВО `01`) со `100%` принятого объёма КС-2**, закрывает `46.02`, `76.Н`, `09` и `77`, обособляет гарантийное удержание на `62.ГУ`/`60.ГУ` без уменьшения налоговой базы НДС, запрещает сальдирование генподрядного `%` (строго встречный УПД `5.03` + взаимозачёт) и изолирует давальческое сырьё `М-15` за балансом `003.01 -> 003.02` у подрядчика (`I1b` через `000.OB`) и на `10.07` у заказчика.
2. **`INV-CONSOL-RSBU-IMMUTABLE`, `INV-CONSOL-KOPECK` и `INV-CONSOL-MULTI-JUR` (Консолидация Холдинга, 5 классов ВГО и деревья `tax_filing_unit`, `ADR-016`):**
   - крейт `configs/holding` (`aifina-config-holding`, Level 8 DAG) физически лишён прав записи в `book_code = 'RSBU'` и регистры `tax_*` дочерних ЮЛ: 100% элиминационных поправок пишутся сбалансированными проводками (`fin_entry_seal`) в `book_code = 'MGMT_ELIM'` виртуальной организации `VIRTUAL_ELIMINATION` внутри единой БД холдинга (`Holding Affinity`);
   - матрица `ICMR` (`grp_intercompany_pair`) сводит пары в 6 детерминированных статусов (блокируя `CONSOLIDATED_HARD_CLOSE` при `UNRESOLVED_DIFF`), поддерживает мультиюрисдикционную консолидацию поверх иерархии **`tax_filing_unit` (`parent_filing_unit_id`)** из `crates/aifina-tax` (`packs/ru` + `packs/ae` + `packs/<iso>`), а `HoldingEliminationEngine` (`grp_vgo_elimination`) до копейки элиминирует все 5 классов ВГО, выделяя невозмещаемый НДС (`OSNO -> USN` и частичный вычет п. 4 ст. 170 НК РФ) на `91.02.VGO_VAT` и очищая нереализованную прибыль `URP` в слоях FIFO (`crates/aifina-stock`: `41`, `43`, `10`, `45.01` FBO) и ОС (`crates/aifina-assets`: `01`/`02`) до `min(C_ext, NRV)`.
3. **`INV-STUDIO-ZERO-LOCK`, `INV-PROMOTE-ULID` и `INV-OEM-L3-POLYGLOT` (3-фазный онлайн `Promote to Code Module` + Level 3 Headless OEM SDK, `ADR-061`, `v2/03 §4`):**
   - перевод сущностей `crates/aifina-studio` из `Zero-DDL cst_*` (`cst_record`, `cst_module_link`) в физические таблицы `plg_<short>_<uid8>` (`<= 63B`) с парным PG 19 `FORCE RLS` выполняется онлайн в 3 фазы (`dual_write_promoting` -> батчевый бэкфилл по `<= 500` строк -> атомарный cutover `plugin_physical` под O(1) сверкой `count(*)`, `SUM(*_minor)` и `XOR-SHA256`) с `0` `ACCESS EXCLUSIVE` блокировок чужих таблиц и **100% сохранением префиксных `PrefixedUlid` (`cst_01J...`, `doc_01J...`)** и всех рёбер `fin_journal_entry` / `cst_ref_edges`;
   - упаковка **Level 3 Headless OEM SDK** поставляет прямые Rust Local API крейты (`aifina-core`, `aifina-org`, `aifina-parties`, `aifina-ledger`, `aifina-tax`, `aifina-stock` с общим `UnitOfWork`), полиглотные нативные биндинги **Mozilla `UniFFI`** (`crates/aifina-oem-uniffi`) и типизированные HTTP SDK через **Microsoft `Kiota`** и **`openapi-generator >= 7.25.0`** поверх `contracts/openapi/aifina-v1.openapi.json` (`0` `Stainless`/`Fern`, `0` `number`/`f64` для денег).
4. **`INV-REGHUB-SANDBOX`, `INV-KILLSWITCH-5MS`, `INV-UI-SEP1865-ISOLATION` и `INV-MOR-LIFO` (Маркетплейс `RegHub`, `ADR-070`, `v2/03 §3.3`):**
   - сторонние модули `.afpkg` подписываются 4-ролевой цепочкой TUF `Ed25519 + RFC 8785 JCS` (`2-из-3` офлайн HSM для `root.json` и `revocations.json`) и исполняются исключительно в `crates/aifina-wasm-host` (`Wasmtime =51.0.1`, WASI 0.2 sync, AOT `.cwasm`, `fuel <= 10M`, `RAM <= 16–64 MiB`, `epoch <= 15 мс`, `0` ФС/сети) или внутри `crates/aifina-parser-sandbox` (`bwrap --die-with-parent --new-session --unshare-all --unshare-net --cap-drop ALL --tmpfs /tmp --tmpfs /run`, строго Linux-only с `fail-closed` `ERR_SANDBOX_OS_UNSUPPORTED` на Windows/macOS);
   - все 3rd-party UI-расширения `RegHub` строго изолированы: в `apps/aifina-web` — исключительно **`<iframe sandbox="allow-scripts">`** (без `allow-same-origin`, протокол MCP Apps **SEP-1865 `ui://`**; `Module Federation 2.0` программно и в CI разрешён **только** для 1st-party `configs/*`!), в `apps/aifina-client` (Native Desktop/Mobile) — разделяемый пул WebView (`CoreWebView2` / `WKWebView` / WPE Texture) со схемой `aifina-ext://` и мостом `af-app-bridge` (на iOS App Store сторонний маркетплейс отключён);
   - 4-барьерный `KillSwitchSnapshot` + БД-фенсинг `plg_module_epoch` гасит отозванный модуль за **`< 5 мс`** на `aifina-api` Axum HTTP (`503`), Stateless `rmcp` `POST /mcp/v1`, `CommandBus`/`TenantTx`/`Wasmtime`/`aifina-parser-sandbox` и в `Outbox`/`DurableJobStorage` (`PARKED_BY_KILL_SWITCH` / `PARKED_IN_DOUBT` через `effect_intent`);
   - биллинг `RegHub = Merchant of Record` (ФФД 1.2 теги `1222`, `1224`, `1226`, НДС 22% через `aifina-tax` + `packs/ru`) ведёт накопительный порог по `vendor_inn` под `SELECT ... FOR UPDATE`: **`0%` до `1 000 000,00 ₽`** и **`15%` свыше** через `CumulativeTargetPoster` со строгой **LIFO-размоткой возвратов** (`reghub_fee_layer` + агентский УКД `5.02` КВО `18`) и по-заказной сверкой чека НПД ФНС.
5. **`VOPR-01`, `CHAOS-F01-F15` и `MUT-90` (Формальная и хаос-верификация банковского класса в Rust, `ADR-071`, `ADR-074`):**
   - детерминированный Rust-симулятор `crates/aifina-vopr` (`proptest` + `blake3`) доказывает тождество `BLAKE3(online_projection) === BLAKE3(rebuild_from_genesis)` и паритет `rpt_rollup === raw_lines` на **`10 000` трассах по `500` конкурирующих операций**;
   - все **15 сценариев отказов и гонок `F01..F15`** (`crates/aifina-chaos`) на реальных процессах ОС (`sqlite3mc 2.7.1`, PG 19 + `Odyssey`, `Wasmtime`, `aifina-parser-sandbox`) завершаются с `0` нарушений баланса (`I1a`/`I1b`), `0` дедлоков и `0` повторных внешних списаний при PITR-откате (`F06`), а мутационный раннер `cargo-mutants` + `aifina-ci mutation-gate` на критических крейтах пробивает порог **Mutation Kill Score `>= 90.0%`** и покрытие `H10 >= 90.0%` (`cargo-llvm-cov`).
6. **`GA-DOUBLE-REVIEW-GATE` (Финальная приёмка `P12.6`, `ADR-075`):**
   - единый 6-блочный приёмочный харнесс `tools/bin/aifina-acceptance.sh` верифицирует все 3 контура деплоя и все 3 слоя (`Unified Rust Core` + `apps/aifina-client` Thin Flutter Native + `apps/aifina-web` Thin React 19 Web), `324/324` векторов НК РФ/ФСБУ (включая Семейство 11), Golden Parity `packs/ru + packs/ae` (`0` страновых токенов в `aifina-tax`), `213/213` векторов L3 MCP, `440/440` векторов RFC 8785 JCS, `14/14` мутантов RLS `M01..M14`, родословную всех **13 квитанций `Phase GREEN Auditor` (`Phase 00..12`)** в истории `HEAD` через `git merge-base --is-ancestor`, воспроизводимую сборку OCI-образов (`aifina-server`, `aifina-parser-sandbox`, `aifina-web`) и бинарников (`cargo-auditable`) со **`CycloneDX 1.6` + `SPDX 2.3` SBOM** и **`SLSA v1.0` Provenance**;
   - механическое закрытие (`CONDITIONAL_PASS_MECHANICAL`) на `P12.6` **ЗАПРЕЩЕНО**: слияние требует двух независимых квитанций `APPROVED` (`blocker == 0 && major == 0`) от **`codex/gpt-6.2-astra (xhigh)`** и **`agy/gemini-4-carbon-medium (:ro)`** на идентичный `CANDIDATE_SHA` и `evidence_digest` при нулевом пересечении с `author_history` (`D6-4`).

---

## 2. Граф зависимостей карточек фазы (`parallel = 1`)

```mermaid
flowchart LR
    P9_6["P9.6: Шов Agelto 44-ФЗ и спецсчёт 55.ИГК (Phase 09)"] --> P12_1
    P10_6["P10.6: Двухтрековый ЕАЭС и aifina-stock FIFO (Phase 10)"] --> P12_1
    P11_6["P11.6: Квалификация ЗУП 6-НДФЛ/РСВ/ЕФС-1 (Phase 11)"] --> P12_1

    P12_1["P12.1: configs/construction в Rust (поверх aifina-stock, 0 configs/trade, ПБУ 2/2008 46.02, КС-2/КС-3 22%, М-15)"]
    P12_2["P12.2: configs/holding в Rust (Зеркализация, ICMR, 5 классов ВГО, URP FIFO, деревья tax_filing_unit)"]
    P12_3["P12.3: 3-фазный онлайн Promote (cst_* -> plg_* с PrefixedUlid) + Level 3 Headless OEM SDK (UniFFI + Kiota)"]
    P12_4["P12.4: RegHub (TUF Ed25519, Wasmtime WASI 0.2, aifina-parser-sandbox bwrap, SEP-1865 iframe/WebView, Kill-Switch <5мс, MoR)"]
    P12_5["P12.5: Rust VOPR (10 000 трасс), Хаос-сьют F01..F15 и Mutation Score >= 90% (cargo-mutants / aifina-ci)"]
    P12_6["P12.6: M4 GA Full Acceptance (Rust Core + Flutter Native + React 19 Web), OCI + CycloneDX/SPDX/auditable SBOM + Double Review"]

    P12_1 --> P12_2
    P12_1 --> P12_3
    P12_2 --> P12_4
    P12_3 --> P12_4
    P12_4 --> P12_5
    P12_5 --> P12_6
```

---

## 3. Сводная матрица карточек `Phase 12` (`ADR-075`)

P12.1 получает утверждённые формы и проводки строительства в `configs/construction` поверх `aifina-stock`. В P12.2 проверьте исходные книги `RSBU` до и после элиминации и мультиюрисдикционные деревья `tax_filing_unit`. Для P12.3/P12.4 сохраните версии расширения, артефакты OEM SDK (`UniFFI`/`Kiota`) и факт отката. P12.5 передаёт seed и результаты аварийных прогонов `VOPR`/`F01..F15`/`cargo-mutants`. `P12.6` собирает GA-кандидат, обе независимые подписи (`codex/gpt-6.2-astra (xhigh)` и `agy/gemini-4-carbon-medium (:ro)`) привязываются к его точному `CANDIDATE_SHA` и `evidence_digest`.

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P12.1` | [`P12.1-conf-construction-pbu2-4602-ks2-ks3-22pct-and-m15-003.md`](./P12.1-conf-construction-pbu2-4602-ks2-ks3-22pct-and-m15-003.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `agy/gemini-4-carbon-medium` | `P9.6, P10.6, P11.6` | `parallel = 1` | `Stage 2 (M4)` |
| `P12.2` | [`P12.2-conf-holding-vgo-icmr-5class-elimination-and-fifo-urp.md`](./P12.2-conf-holding-vgo-icmr-5class-elimination-and-fifo-urp.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P12.1` | `parallel = 1` | `Stage 2 (M4)` |
| `P12.3` | [`P12.3-studio-3phase-promote-to-code-module-plg-online.md`](./P12.3-studio-3phase-promote-to-code-module-plg-online.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (medium)` | `P12.1` | `parallel = 1` | `Stage 2 (M4)` |
| `P12.4` | [`P12.4-reghub-marketplace-wasi-bwrap-4barrier-killswitch-and-mor.md`](./P12.4-reghub-marketplace-wasi-bwrap-4barrier-killswitch-and-mor.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-xhigh` | `codex/gpt-6.2-astra (high)` | `P12.2, P12.3` | `parallel = 1` | `Stage 2 (M4)` |
| `P12.5` | [`P12.5-vopr-10k-stateful-chaos-f01-f15-and-90pct-mutation-suite.md`](./P12.5-vopr-10k-stateful-chaos-f01-f15-and-90pct-mutation-suite.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (medium)` | `P12.4` | `parallel = 1` | `Stage 2 (M4)` |
| `P12.6` | [`P12.6-ga-full-acceptance-oci-sbom-and-double-review-release-gate.md`](./P12.6-ga-full-acceptance-oci-sbom-and-double-review-release-gate.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (xhigh)` + `agy/gemini-4-carbon-medium (:ro)` | `P12.5` | `parallel = 1` | `GA Gate` |

---

## 4. Критерий приёмки `Phase GREEN Auditor` (`Phase 12` & **M4 GA Release**, `effort = xhigh`)

Команды с доступом к Git и квитанциям выполняет супервизор. Аудитор получает подписанные результаты в read-only архиве. Аудитор запускается Оркестратором строго после `git merge --ff-only` закрывающей релизной карточки **`P12.6`** со строгим уровнем рассуждений **`effort = xhigh`** в свежем `:ro` контексте не-автора фазы внутри ядерной песочницы `bwrap --ro-bind` без `.git/`:

1. **Двойная подпись `P12.6` и полнота родословной всех 89 задач (`ADR-075`, `D6-1`, `D6-4`):**
   - все карточки `P12.1..P12.5` закрыты валидными `APPROVED` (либо `CONDITIONAL_PASS_MECHANICAL` с подтверждением `Adversarial Verifier`), `round3 == 0`;
   - на `P12.6` присутствуют ровно **две независимые квитанции `APPROVED` (`blocker == 0 && major == 0`)** от `codex/gpt-6.2-astra (xhigh)` и `agy/gemini-4-carbon-medium (:ro)` с побайтово совпадающими `candidate_sha` и `evidence_digest`, `0` механических закрытий и `0` пересечений подписантов с `author_history`;
   - закрывающие SHA `P1.7..P12.6` достижимы из принятого `HEAD` AiFina через `git merge-base --is-ancestor`, внешние экосистемные пины (при их наличии в манифесте) проверены каждый в своём репозитории; доказательства супервизора входят в read-only пакет аудитора; на входе 12 подписанных квитанций фаз `00–11`, на выходе — 13-я подпись фазы `12`.
2. **Неприкосновенность границ AiFina 2.0 и эталонного корпуса (`D6-2`):**
   - `0` модификаций в `tools/statutory_harness/vectors/**` и `tools/statutory_harness/vectors.lock.json`;
   - 8-уровневый ацикличный Rust DAG (`9 Core + 5 Platform` крейтов, `0` страновых токенов в `crates/aifina-tax`, `0` зависимости `configs/construction -> configs/trade`) подтверждён `aifina-ci dep-graph` и `aifina-ci lint`;
   - `0` серверного Dart и `0` Flutter Web; `apps/aifina-client` (Thin Flutter Native Desktop/Mobile) и `apps/aifina-web` (Thin React 19 / TS) проходят собственные строгие гейты при `0%` бизнес-логики в UI.
3. **Математическая, регуляторная, OEM и хаос-квалификация (`D6-3`, `D6-5`):**
   - весь корпус Семейства `11_construction_pbu2_holding_vgo` (`20` векторов, включая `CST-PBU2-003` и `HLD-VGO-014`), Golden Parity `packs/ru + packs/ae`, `440/440` векторов RFC 8785 JCS и полный набор `324/324` эталонных векторов НК РФ/ФСБУ проходят в `0` копеек расхождения с офлайн-валидацией XSD (`libxml2` в `aifina-parser-sandbox`) и CEL/КС;
   - `PromoteToModuleService` переносит рабочие записи `cst_* -> plg_*` со `100%` сохранением `PrefixedUlid` и парным `FORCE RLS` (`M01..M14`); Headless OEM SDK собирает `UniFFI` и `Kiota`/`openapi-generator >= 7.25.0`; Kill-Switch `RegHub` срабатывает быстрее `< 5 мс` на 4 рубежах с парковкой джобов в `PARKED_BY_KILL_SWITCH`/`PARKED_IN_DOUBT` и строгой UI-изоляцией `<iframe sandbox>` / WebView SEP-1865;
   - зелёный прогон `aifina-vopr` (`10 000` трасс по `500` шагов), всех `15` хаос-сценариев `F01..F15` (`aifina-chaos`), Mutation Score `>= 90.0%` (`cargo-mutants` / `aifina-ci`), `H10` Coverage `>= 90.0%` (`cargo-llvm-cov`) и воспроизводимая сборка OCI + бинарников со `CycloneDX 1.6` / `SPDX 2.3` / `cargo-auditable` SBOM и `SLSA v1.0` provenance:

```bash
#!/usr/bin/env bash
set -euo pipefail
cd "${AIFINA_REPO_DIR:?candidate checkout required}"
MANIFEST="crates/aifina-rs/Cargo.toml"

# 1. Полный 6-блочный приёмочный харнесс GA (postmerge, SBOM/SLSA, родословная 13 фаз)
bash tools/bin/aifina-acceptance.sh \
  --profile=full \
  --stage=postmerge \
  --verify-sbom-slsa \
  --verify-ancestor-receipts \
  --supervisor-receipts-ro="${AIFINA_SUPERVISOR_STATE_DIR:?supervisor state required}/reviews"

# 2. Чистота 8-уровневого Rust DAG, отсутствие страновых токенов в Core и 0 Flutter Web
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- dep-graph --verify-8-levels
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- lint
test ! -d apps/aifina-client/web

# 3. Контрольная сверка обоих тонких UI-рендереров (Native Flutter + React 19 Web)
(cd apps/aifina-client && flutter analyze --fatal-infos --fatal-warnings && flutter test)
(cd apps/aifina-web && npx tsc --noEmit && npm test)

echo "PHASE 12 & M4 GA RELEASE GREEN AUDIT: PASSED"
```
