# Phase 00 — Выравнивание `erp-sdk`, `agentools` и пакетов экосистемы (`Zero-Workaround Upstream PRs`)

> **Код фазы:** `Phase 00` (`P0.1 .. P0.7` — `7` механических карточек)
> **Профиль релиза:** `M1 Core` и `Full GA`
> **Связанные документы:** [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](../../EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) · [`specs/safety/03-upstream-packages-pr-blueprint.md`](../../specs/safety/03-upstream-packages-pr-blueprint.md) · [`specs/S05-formal-invariants-golden-tax-and-upstream-prs.md`](../../specs/S05-formal-invariants-golden-tax-and-upstream-prs.md) · [`decisions/01-platform-stack-rust-and-3-contours.md`](../../decisions/01-platform-stack-rust-and-3-contours.md) (`ADR-003`, `ADR-004`, `ADR-008`).

---

## 1. Цель фазы, Входные и Выходные инварианты

### Цель фазы
До написания первой строчки доменного кода в монорепозитории `/home/vostrikov/projects/aifina` выполнить все продуктово-нейтральные апстрим-расширения разделяемых репозиториев экосистемы Axioma (`packages/erp-sdk`, `packages/agentools`, `packages/billium`, `packages/tariffler`, `packages/vaulter`, `packages/knowkit`, `packages/proxyma`) в строгом соответствии с законом **`Zero-Workaround Upstream PRs` (`ADR-008`)** — без единого продуктового идентификатора в общих SDK и без локальных костылей (`dependency_overrides`, форков или второй БД `BridgeDatabase`).

### Входные инварианты (Entry Criteria)
1. Выполнена Preflight-проверка окружения (`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md` §4): каталог управления Супервизора `${AIFINA_SUPERVISOR_STATE_DIR:-/var/lib/aifina-supervisor}` инициализирован вне write-mount исполнителей; все 7 внешних git-репозиториев чисты и находятся на базовых ветках.
2. Базовый граф `packages/erp-sdk` имеет `16` отслеживаемых core-пакетов и `5` контрактных пакетов (`809` зелёных тестов), а `packages/agentools` проходит `213/213` векторов `spec/v1` L1–L3.
3. Все исполнители и ревьюеры назначены со 100% кросс-провайдерным разделением (`Sol -> Neon-RO`, `Hydrogen -> Astra-RO`, `0` пересечений семейств моделей).

### Выходные инварианты (Exit Invariants перед стартом `P1.1`)
1. **Абсолютная продуктовая нейтральность (`ADR-008`):** регистронезависимый поиск по слову `\baifina\b` в кодовых директориях `packages/erp-sdk/{packages,contracts,tools}`, `packages/agentools/{dart,conformance}`, `packages/billium/{specs/versions/0.2.0,packages/contracts-dart}` и `packages/{tariffler,vaulter,knowkit,proxyma}/{packages,src,workers,database}` возвращает строго **`0` совпадений** и **`0` ошибок отсутствующих путей**.
2. **Целостность 17-пакетного DAG `erp-sdk`:** прототип `packages/agentools_bridge` удалён; введён 17-й ядровый пакет `packages/axioma_agentools` (`L3`); константа `expectedCorePackages = 17` и рёбра графа синхронно обновлены в `tools/dep_graph_check/lib/dep_graph_check.dart` и `tools/axioma_lints/lib/src/dep_matrix.dart` (`checkLintMatrix` == `0` нарушений).
3. **Единый lockfile драйверов БД:** `postgres: ^3.5.19` и `sqlite3: ^3.9.0` синхронно подняты во всех 3 манифестах (`packages/axioma_data/pubspec.yaml`, `packages/axioma_authz/pubspec.yaml`, `tools/perf/pubspec.yaml`).
4. **Чистая граница TUF:** `axioma_plugins` зависит только от `TufVerifierPort` из `axioma_core` и не имеет прямой или транзитивной зависимости на `axioma_regcontent`.
5. **Конформность швов и семантический ABI:** `Rfc8785Jcs` побайтово совпадает между `axioma_utils`, `billium_contracts` и `agentools`; пройдены `213/213` векторов `spec/v1` L1–L3 и `51/51` мутантов `p6.2-admission`; `dart_apitool` фиксирует `0` ломающих изменений обратной совместимости публичных контрактов.

---

## 2. Mermaid-граф зависимостей карточек `Phase 00`

```mermaid
flowchart LR
    subgraph Wave1["Параллельный старт независимых репозиториев (parallel <= 4)"]
        P01["P0.1 erp-sdk: axioma_utils + axioma_core (Rfc8785Jcs, ULID link, TufVerifierPort, .axlic)"]
        P05["P0.5 agentools: ambientTx L3 + Stateless MCP 2026-07-28"]
        P06["P0.6 billium: contracts-dart JCS + 10 фактов accounting.fact.v1 (22%, стр. 5б)"]
        P07["P0.7 tariffler + vaulter + knowkit + proxyma (слоты, 402-ФЗ 423, OCR санитайзер, DraftOnlyGuard)"]
    end

    subgraph ErpSdkChain["Последовательная цепочка внутри packages/erp-sdk (parallel = 1)"]
        P02["P0.2 erp-sdk: axioma_data + axioma_authz + perf (PG 3.5.19, парный RLS, CstSchema, Authority)"]
        P03["P0.3 erp-sdk: axioma_finance + axioma_tax + regcontent (Multi-book, 000.OB, Settlement, .atcp v2)"]
        P04["P0.4 erp-sdk: 17-й пакет axioma_agentools + IR/QueryDSL/SDK 2.0 + AxDataGrid + KillSwitch"]
    end

    P01 --> P02 --> P03 --> P04
    P05 --> P04
    P04 & P06 & P07 --> AUDIT["Phase 00 GREEN Auditor (0 строк aifina + 17 pkg DAG + ABI PASS)"]
    AUDIT --> P11["Открытие Phase 01 (P1.1 Monorepo & Ports)"]
```

---

## 3. Сводная матрица карточек `Phase 00`

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P0.1` | [`P0.1-erp-sdk-utils-core-jcs-ulid-and-tuf-port.md`](./P0.1-erp-sdk-utils-core-jcs-ulid-and-tuf-port.md) | `packages/erp-sdk` | `gpt-6.1-terra (m) / H-med` | `codex/gpt-6.2-sol (xhigh)` | `agy/gemini-4-neon-high (:ro)` | `—` | Parallel (`P0.1, P0.5..P0.7`) | `M1` |
| `P0.2` | [`P0.2-erp-sdk-data-authz-paired-rls-cst-and-authority.md`](./P0.2-erp-sdk-data-authz-paired-rls-cst-and-authority.md) | `packages/erp-sdk` | `gpt-6.1-terra (m) / H-med` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (xhigh)` | `P0.1` | `parallel = 1` (`erp-sdk`) | `M1` |
| `P0.3` | [`P0.3-erp-sdk-finance-tax-multibook-storno-and-atcp-v2.md`](./P0.3-erp-sdk-finance-tax-multibook-storno-and-atcp-v2.md) | `packages/erp-sdk` | `gpt-6.1-terra (m) / H-med` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (xhigh)` | `P0.2` | `parallel = 1` (`erp-sdk`) | `M1` |
| `P0.4` | [`P0.4-erp-sdk-axioma-agentools-17pkg-sdk2-dsl-and-grid.md`](./P0.4-erp-sdk-axioma-agentools-17pkg-sdk2-dsl-and-grid.md) | `packages/erp-sdk` | `gpt-6.1-terra (m) / H-med` | `agy/gemini-4-hydrogen-xhigh` | `codex/gpt-6.2-astra (xhigh)` | `P0.3, P0.5` | `parallel = 1` (`erp-sdk`) | `M1` |
| `P0.5` | [`P0.5-agentools-l3-tx-executor-and-stateless-mcp-prs.md`](./P0.5-agentools-l3-tx-executor-and-stateless-mcp-prs.md) | `packages/agentools` | `gpt-6.1-terra (m) / H-med` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `—` | Parallel (`P0.1, P0.5..P0.7`) | `M1` |
| `P0.6` | [`P0.6-billium-contracts-dart-jcs-22pct-and-5b-prs.md`](./P0.6-billium-contracts-dart-jcs-22pct-and-5b-prs.md) | `packages/billium` | `gpt-6.1-terra (m) / H-med` | `codex/gpt-6.2-sol (high)` | `agy/gemini-4-neon-high (:ro)` | `—` | Parallel (`P0.1, P0.5..P0.7`) | `M1` |
| `P0.7` | [`P0.7-tariffler-vaulter-knowkit-proxyma-alignment-prs.md`](./P0.7-tariffler-vaulter-knowkit-proxyma-alignment-prs.md) | `packages/{tariffler,vaulter,knowkit,proxyma}` | `gpt-6.1-terra (m) / H-med` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `—` | Parallel (`P0.1, P0.5..P0.7`) | `M1` |

---

## 4. Критерий приёмки `Phase GREEN Auditor` (`Phase 00`)

Сразу после `git merge --ff-only` всех 7 карточек (`P0.1..P0.7`) Оркестратор запускает свежего не-авторского **`Phase GREEN Auditor`** (`codex/gpt-6.2-astra` или `agy/gemini-4-neon-high` в `:ro` песочнице без `.git`), который обязан подтвердить все 6 бинарных условий перед стартом `Phase 01`:

```bash
#!/usr/bin/env bash
set -euo pipefail

assert_no_matches() {
  local repo_dir="$1"
  local pattern="$2"
  shift 2
  local targets=()
  local sub=""
  for sub in "$@"; do
    if [ -e "$repo_dir/$sub" ]; then
      targets+=("$repo_dir/$sub")
    fi
  done
  if [ "${#targets[@]}" -eq 0 ]; then
    echo "MISSING CODE TARGETS IN: $repo_dir ($*)" >&2
    exit 2
  fi
  local rc=0
  rg -i --no-messages -n "$pattern" "${targets[@]}" >&2 || rc=$?
  case "$rc" in
    0) exit 1 ;;
    1) return 0 ;;
    *) exit "$rc" ;;
  esac
}

assert_no_matches /home/vostrikov/projects/packages/erp-sdk '\baifina\b' packages contracts tools
assert_no_matches /home/vostrikov/projects/packages/agentools '\baifina\b' dart conformance
assert_no_matches /home/vostrikov/projects/packages/billium '\baifina\b' specs/versions/0.2.0 packages/contracts-dart
for repo in \
  /home/vostrikov/projects/packages/tariffler \
  /home/vostrikov/projects/packages/vaulter \
  /home/vostrikov/projects/packages/knowkit \
  /home/vostrikov/projects/packages/proxyma; do
  assert_no_matches "$repo" '\baifina\b' packages src workers database python
done

test ! -e /home/vostrikov/projects/packages/erp-sdk/packages/agentools_bridge
dart --directory=/home/vostrikov/projects/packages/erp-sdk run tools/dep_graph_check/bin/check.dart
dart --directory=/home/vostrikov/projects/packages/agentools/dart/agentools test --concurrency=4
dart --directory=/home/vostrikov/projects/packages/billium/packages/contracts-dart test --concurrency=4
```

- **Чеклист `Phase GREEN Auditor`:**
  1. На все 7 карточек `P0.1..P0.7` в `${AIFINA_SUPERVISOR_STATE_DIR:-/var/lib/aifina-supervisor}/reviews/review-attempts.jsonl` присутствуют подписанные кросс-провайдерные квитанции `APPROVED` (или `CONDITIONAL_PASS_MECHANICAL` с подтверждением `Adversarial Verifier`), `blocker == 0`, `major == 0`, `round3 == 0`.
  2. Ни в одном из 7 разделяемых репозиториев экосистемы нет подстроки `aifina` (в любом регистре) и не осталось каталога `packages/erp-sdk/packages/agentools_bridge`.
  3. Скрипт `dep_graph_check` подтверждает `expectedCorePackages == 17`, `0` циклов и 100% паритет `kAllowedDirect` с `_direct` в `tools/axioma_lints/lib/src/dep_matrix.dart`.
  4. Во всех 3 манифестах БД (`axioma_data`, `axioma_authz`, `tools/perf`) разрешён единый `postgres >= 3.5.19` и `sqlite3 >= 3.9.0`.
  5. Все тесты `erp-sdk`, `agentools` (`213/213` векторов L1–L3), `billium/packages/contracts-dart` и модулей PHP (`tariffler`, `vaulter`, `knowkit`, `proxyma`) пройдены с `skipped == 0`.
  6. Метрики `plan/runtime/plan-retrospective-log.jsonl` удерживают целевой коридор `first_pass >= 85%`, `round2 <= 15%`. При вердикте `RED` срабатывает триггер `D6-3`.
