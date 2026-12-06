# Phase 12 — Строительство ПБУ 2/2008, Консолидация Холдинга ВГО, `RegHub` и **M4 GA Release Gate**

> **Эшелон поставки:** `Stage 2 (M4 Construction, Holding VGO, Studio Promote, RegHub & GA Release Gate)` (`--profile=full`: финальная фаза всех `89` карточек `P0.1 .. P12.6`)
> **Репозиторий исполнения:** `/home/vostrikov/projects/aifina` (строгий режим `parallel = 1`, слияние кандидатов исключительно через `git merge --ff-only`)
> **Входной рубеж:** закрытые карточки [`P9.6`](../phase-09-ecosystem-seams-billium-flexcrm-airesto/P9.6-agelto-44fz-223fz-igk-treasury-and-55igk-shield.md), [`P10.6`](../phase-10-conf-trade-fifo-and-marketplace-sellers/P10.6-eaeu-dual-track-mp-buyout-upd-and-fts-statform.md) и [`P11.6`](../phase-11-conf-payroll-hr-zup-and-statutory/P11.6-statutory-6ndfl-rsv-psv-efs1-xsd-and-ks-qualification.md)
> **Выходной рубеж фазы и всей программы:** [`P12.6`](./P12.6-ga-full-acceptance-oci-sbom-and-double-review-release-gate.md) (**M4 GA Release Gate**) с **Mandatory Double Review** (`agy/gemini-4-neon-xhigh (:ro)` + `codex/gpt-6.2-astra (xhigh)`) + финальный вердикт `Phase GREEN Auditor` (`effort = xhigh`)
> **Нормативная база:** [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](../../EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) · [`ADR-016`](../../decisions/02-tenancy-access-licensing-and-whitelabel.md) · [`ADR-061`](../../decisions/09-studio-sdk-agentools-and-ai.md) · [`ADR-068`](../../decisions/10-ecosystem-reghub-verification-and-swarm.md) · [`ADR-070..ADR-075`](../../decisions/10-ecosystem-reghub-verification-and-swarm.md) · [`Домен 06 §5`](../../domains/06-multitenancy-whitelabel-firms-and-holding-vgo.md) · [`Домен 09 §3`](../../domains/09-aifina-studio-dev-sdk-2-and-fluent-query-dsl.md) · [`Домен 10 §4–§5`](../../domains/10-agentools-l3-mcp-ai-copilots-and-ecosystem-seams.md) · [`DDL-04 §1, §6`](../../specs/ddl/04-studio-ai-seams-and-configurations-tables.md) · [`Поток 04 E2E-23`](../../specs/flows/04-marketplace-sellers-payroll-zup-and-ecosystem-seams.md) · [`S05.01..04`](../../specs/safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md).

---

## 1. Цель фазы и незыблемые архитектурные инварианты

**Цель `Phase 12`** — завершить платформу `AiFina 2.0` до уровня полной промышленной готовности **General Availability (`M4 GA`)**: развернуть отраслевую строительную конфигурацию `conf-construction` (ПБУ 2/2008, КС-2/КС-3, `62.ГУ`/`60.ГУ`, `М-15`), холдинговую консолидацию и элиминацию 5 классов ВГО `conf-holding-vgo` без мутации книг `RSBU`, бесшовный онлайн-переход пользовательских сущностей `Promote to Code Module` (`cst_* -> plg_*`), партнёрский маркетплейс `RegHub` с песочницами `WASI 0.2` / `bwrap` и 4-барьерным Kill-Switch (`< 5 мс`), доказательный симулятор `VOPR` (`10 000` трасс + `F01..F15` + Mutation Score `>= 90%`) и воспроизводимый релизный гейт `P12.6` со SPDX SBOM, SLSA v1 provenance и проверкой родословной всех 13 фаз.

### Сквозные инварианты фазы (`Phase 12 Invariants`)

1. **`INV-CNS-PBU2` и `INV-CNS-KS2-VAT22` (Строительный подряд ПБУ 2/2008, КС-2/КС-3 и давальческое сырьё `М-15`, `ADR-068`):**
   - степень готовности переходящего договора подряда в `cns_contract_pbu2` считается способом `COST_TO_COST_2001` строго по списанным прямым затратам счёта `20.01` при полном исключении неуложенных материалов `10.01`/`10.08`, авансов субподрядчикам `60.02` и давальческого сырья заказчика `003` (ожидаемый убыток признаётся немедленно по п. 19 ПБУ 2/2008);
   - до подписания КС-2 непредъявленная выручка отражается на активе `46.02` с резервированием отложенного НДС на `76.Н` (`0` записей в Книге продаж) и балансовым начислением ОНО `77` / ОНА `09` по ставке ПБУ 18/02 из `.atcp` (`25%`);
   - подписание пакета КС-2/КС-3 из `FlexCRM vert_construction` начисляет **НДС `22%` (КВО `01`) со `100%` выполненного объёма КС-2**, закрывает `46.02`, `76.Н`, `09` и `77`, обособляет гарантийное удержание на `62.ГУ`/`60.ГУ` без уменьшения налоговой базы НДС, запрещает сальдирование генподрядного `%` (строго встречный УПД + взаимозачёт) и изолирует давальческое сырьё `М-15` за балансом `003.01 -> 003.02` у подрядчика (`I1b` через `000.OB`) и на `10.07` у заказчика.
2. **`INV-CONSOL-RSBU-IMMUTABLE` и `INV-CONSOL-KOPECK` (Консолидация Холдинга и 5 классов ВГО, `ADR-016`):**
   - модуль `conf-holding-vgo` физически лишён прав записи в `book_code = 'RSBU'` и регистры `tax_*` дочерних ЮЛ: 100% элиминационных поправок пишутся сбалансированными проводками в `book_code = 'MGMT_ELIM'` виртуальной организации `VIRTUAL_ELIMINATION` внутри единой БД холдинга (`Holding Affinity`);
   - матрица `ICMR` (`grp_intercompany_pair`) сводит пары в 5 статусов (блокируя `CONSOLIDATED_HARD_CLOSE` при `UNRESOLVED_DIFF`), а `HoldingEliminationEngine` (`grp_vgo_elimination`) до копейки элиминирует все 5 классов ВГО, выделяя невозмещаемый НДС при продаже с ОСНО `22%` на УСН `5%/7%/до 20М` на статью `91.02.VGO_VAT` и очищая нереализованную прибыль `URP` в слоях FIFO (`41`, `43`, `10`, `45.01` FBO) и ОС (`01`/`02`) до внешней себестоимости `C_ext`.
3. **`INV-STUDIO-ZERO-LOCK` и `INV-PROMOTE-ULID` (3-фазный онлайн `Promote to Code Module`, `ADR-061`):**
   - перевод сущностей Studio из `Zero-DDL cst_*` в скомпилированный пакет `axioma_dev_sdk 2.0` с физическими таблицами `plg_<vendor>_<module>_*` и парным PG 19 `FORCE RLS` выполняется онлайн в 3 фазы (`dual_write_promoting` -> батчевый бэкфилл по `<= 500` строк -> атомарный cutover `plugin_physical` под сверкой SHA-256 и копеек) с `0` `ACCESS EXCLUSIVE` блокировок чужих таблиц и **100% сохранением 26-символьных первичных `Ulid`** и всех рёбер `fin_journal_entry` / `cst_ref_edges`.
4. **`INV-REGHUB-SANDBOX`, `INV-KILLSWITCH-5MS` и `INV-MOR-LIFO` (Маркетплейс `RegHub`, `ADR-070`):**
   - сторонние модули `.axpkg` подписываются 4-ролевой цепочкой TUF `Ed25519 + Rfc8785Jcs` (`2-из-3` офлайн HSM для `root.json` и `revocations.json`) и исполняются исключительно вне памяти Dart VM — в `crates/aifina-rs/crates/aifina-wasm-host` (`WASI 0.2`, `fuel <= 10M`, `RAM <= 32–64 MiB`, `0` ФС/сети) или внутри `bwrap --die-with-parent --new-session --unshare-all --unshare-net --cap-drop ALL --tmpfs /tmp --tmpfs /run`;
   - 4-барьерный `KillSwitchSnapshot` гасит отозванный модуль за **`< 5 мс`** на HTTP (`503`), `/mcp`, `CommandBus`/`PDP` и в `DurableJobStorage`, переводя фоновые задачи в **`PARKED_BY_KILL_SWITCH` без сжигания `attempt_count` и без потери задач в DLQ**;
   - биллинг `RegHub = Merchant of Record` (чеки ФФД 1.2 с агентскими тегами `1222`, `1224`, `1226`) ведёт накопительный порог по `vendor_inn` под `SELECT ... FOR UPDATE`: **`0%` до `1 000 000,00 ₽`** и **`15%` свыше** со строгой **LIFO-размоткой возвратов** (сначала из 15%-го транша, затем восстановление квоты `0%`) и перепроверкой чека НПД ФНС перед раскрытием 14-дневного `10%` holdback.
5. **`VOPR-01`, `CHAOS-F01-F15` и `MUT-90` (Формальная и хаос-верификация банковского класса, `ADR-071`, `ADR-074`):**
   - детерминированный симулятор `tools/vopr_sim/` доказывает тождество `BLAKE3(online_projection) === BLAKE3(rebuild_from_genesis)` и паритет `rpt_rollup === raw_lines` на **`10 000` трассах по `500` конкурирующих операций**;
   - все **15 сценариев отказов и гонок `F01..F15`** завершаются с `0` нарушений баланса (`I1a`/`I1b`), `0` дедлоков и `0` повторных внешних списаний при PITR-откате (`F06`), а мутационный раннер на пакетах денег, Главной книги и налогов пробивает порог **Mutation Kill Score `>= 90.0%`** и покрытие `H10 >= 90.0%`.
6. **`GA-DOUBLE-REVIEW-GATE` (Финальная приёмка `P12.6`, `ADR-075`):**
   - единый 6-блочный приёмочный харнесс `tools/bin/aifina-acceptance.sh` верифицирует все 3 контура деплоя, `324/324` векторов НК РФ/ФСБУ (включая Семейство 11), `213/213` векторов `agentools` L3, `14/14` мутантов RLS `M01..M14`, родословную всех **13 квитанций `Phase GREEN Auditor` (`Phase 00..12`)** в истории `HEAD` через `git merge-base --is-ancestor`, воспроизводимую сборку OCI-образов и бинарников со **SPDX 2.3 SBOM** и **SLSA v1.0 Provenance**;
   - механическое закрытие (`CONDITIONAL_PASS_MECHANICAL`) на `P12.6` **ЗАПРЕЩЕНО**: слияние требует двух независимых квитанций `APPROVED` (`blocker == 0 && major == 0`) от **`agy/gemini-4-neon-xhigh (:ro)`** и **`codex/gpt-6.2-astra (xhigh)`** на идентичный `CANDIDATE_SHA` и `evidence_digest` при нулевом пересечении с `author_history` (`D6-4`).

---

## 2. Граф зависимостей карточек фазы (`parallel = 1`)

```mermaid
flowchart LR
    P9_6["P9.6: Шов Agelto 44-ФЗ и спецсчёт 55.ИГК (Phase 09)"] --> P12_1
    P10_6["P10.6: Двухтрековый ЕАЭС и склад FIFO (Phase 10)"] --> P12_1
    P11_6["P11.6: Квалификация ЗУП 6-НДФЛ/РСВ/ЕФС-1 (Phase 11)"] --> P12_1

    P12_1["P12.1: Конфигурация conf-construction (ПБУ 2/2008 46.02, КС-2/КС-3 22%, 62.ГУ, М-15 003/10.07)"]
    P12_2["P12.2: Конфигурация conf-holding-vgo (Зеркализация, ICMR, элиминация 5 классов ВГО и URP FIFO)"]
    P12_3["P12.3: 3-фазный онлайн Promote to Code Module (Zero-DDL cst_* -> plg_* с сохранением Ulid)"]
    P12_4["P12.4: Маркетплейс RegHub (TUF Ed25519, WASI 0.2 / bwrap --tmpfs /run, Kill-Switch <5мс, MoR 0%/15%)"]
    P12_5["P12.5: Симулятор VOPR (10 000 трасс), Хаос-сьют F01..F15 и Mutation Score >= 90%"]
    P12_6["P12.6: M4 GA Full Acceptance, OCI SPDX SBOM / SLSA v1 и Double-Review Release Gate"]

    P12_1 --> P12_2
    P12_1 --> P12_3
    P12_2 --> P12_4
    P12_3 --> P12_4
    P12_4 --> P12_5
    P12_5 --> P12_6
```

---

## 3. Сводная матрица карточек `Phase 12` (`ADR-075`)

P12.1 получает утверждённые формы и проводки строительства. В P12.2 проверьте исходные книги до и после элиминации. Для P12.3/P12.4 сохраните версии расширения и факт отката. P12.5 передаёт seed и результаты аварийных прогонов. Carbon собирает GA-кандидат P12.6, обе подписи привязываются к его точному SHA и digest.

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
   - на `P12.6` присутствуют ровно **две независимые квитанции `APPROVED` (`blocker == 0 && major == 0`)** от `agy/gemini-4-neon-xhigh (:ro)` и `codex/gpt-6.2-astra (xhigh)` с побайтово совпадающими `candidate_sha` и `evidence_digest`, `0` механических закрытий и `0` пересечений подписантов с `author_history`;
   - закрывающие SHA P1.7…P12.6 достижимы из принятого HEAD AiFina. Семь upstream-пинов P0.4…P0.7 проверены каждый в своём репозитории. Доказательства супервизора входят в read-only пакет аудитора. На входе 12 подписанных квитанций фаз 00–11, на выходе — подпись фазы 12.
2. **Неприкосновенность границ и эталонного корпуса (`D6-2`):** `0` модификаций в `tools/statutory_harness/vectors/**` и `vectors.lock.json`, пройдена проверка SDK `check-sdk-neutrality.py`, `expectedCorePackages = 17` в `dep_graph_check.dart` и `0` артефактов `*.dart.js`.
3. **Математическая, регуляторная и хаос-квалификация (`D6-3`, `D6-5`):**
   - весь корпус Семейства `11_construction_pbu2_holding_vgo` (`20` векторов, включая `CST-PBU2-003` и `HLD-VGO-014`) и полный набор `324/324` эталонных векторов НК РФ/ФСБУ проходят в `0` копеек расхождения с офлайн-валидацией XSD/КС;
   - `PromoteToModuleService` переносит рабочие записи `cst_* -> plg_*` со 100% сохранением `Ulid` и парным `FORCE RLS` (`M01..M14`); Kill-Switch `RegHub` срабатывает быстрее `< 5 мс` на 4 рубежах с парковкой джобов в `PARKED_BY_KILL_SWITCH`;
   - зелёный прогон `VOPR` (`10 000` трасс по `500` шагов), всех `15` хаос-сценариев `F01..F15`, Mutation Score `>= 90.0%`, `H10` Coverage `>= 90.0%` и воспроизводимая сборка артефактов со SPDX 2.3 SBOM и SLSA v1.0 provenance:

```bash
#!/usr/bin/env bash
set -euo pipefail
cd "${AIFINA_REPO_DIR:?candidate checkout required}"

assert_no_matches() {
  local pattern="$1"
  shift
  local rc=0
  rg -n -- "$pattern" "$@" >/dev/null 2>&1 || rc=$?
  if [[ "$rc" -eq 0 ]]; then
    echo "FORBIDDEN PATTERN MATCHED: $pattern" >&2
    rg -n -- "$pattern" "$@" >&2 || true
    exit 1
  elif [[ "$rc" -gt 1 ]]; then
    echo "SEARCH ERROR (exit $rc) for pattern: $pattern" >&2
    exit "$rc"
  fi
}

bash tools/bin/aifina-acceptance.sh --profile=full --stage=postmerge --verify-sbom-slsa --verify-ancestor-receipts --supervisor-receipts-ro="$AIFINA_SUPERVISOR_STATE_DIR/reviews"
python3 "$AIFINA_PLAN_DIR/аудит/check-sdk-neutrality.py" "$AIFINA_PACKAGES_DIR/erp-sdk"
test ! -f apps/aifina-client/build/web/main.dart.js
echo "PHASE 12 & M4 GA RELEASE GREEN AUDIT: PASSED"
```
