# Phase 00 — Выравнивание `erp-sdk`, `agentools` и пакетов экосистемы (`Zero-Workaround Upstream PRs`)

> **Код фазы:** `Phase 00` (`P0.1 .. P0.7` — `7` механических карточек)
> **Профиль релиза:** `M1 Core` и `Full GA`
> **Связанные документы:** [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](../../EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) · [`specs/safety/03-upstream-packages-pr-blueprint.md`](../../specs/safety/03-upstream-packages-pr-blueprint.md) · [`specs/S05-formal-invariants-golden-tax-and-upstream-prs.md`](../../specs/S05-formal-invariants-golden-tax-and-upstream-prs.md) · [`decisions/01-platform-stack-rust-and-3-contours.md`](../../decisions/01-platform-stack-rust-and-3-contours.md) (`ADR-003`, `ADR-004`, `ADR-008`).

---

## 1. Цель фазы, Входные и Выходные инварианты

### Цель фазы
До написания первой строчки доменного кода в монорепозитории `/home/vostrikov/projects/aifina` выполнить все продуктово-нейтральные апстрим-расширения разделяемых репозиториев экосистемы Axioma (`packages/erp-sdk`, `packages/agentools`, `packages/billium`, `packages/tariffler`, `packages/vaulter`, `packages/knowkit`, `packages/proxyma`) в строгом соответствии с законом **`Zero-Workaround Upstream PRs` (`ADR-008`)** — без единого продуктового идентификатора в общих SDK и без локальных костылей (`dependency_overrides`, форков или второй БД `BridgeDatabase`).

### Входные инварианты (Entry Criteria)
1. Выполнена Preflight-проверка окружения (`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md` §4): каталог управления Супервизора `${AIFINA_SUPERVISOR_STATE_DIR}` инициализирован вне write-mount исполнителей; супервизор закрепил базовые SHA семи репозиториев. Для каждой готовой карточки используйте чистый изолированный worktree её репозитория. Пользовательские checkout сохраняются. Scout и остальные готовые дорожки начинают работу независимо от подготовки зависимостей соседней карточки.
2. Scout сверяет исходный DAG erp-sdk с pinned SHA (исходный ориентир — 16 core и 5 contracts). 809 тестов — число в исследованной ревизии. Для приёмки действуют точные гейты текущей карточки, включая 213/213 ID в agentools.
3. Все исполнители и ревьюеры назначены со 100% кросс-провайдерным разделением (`Antigravity -> Codex Astra-RO`, `0` пересечений семейств моделей).

### Выходные инварианты (Exit Invariants перед стартом `P1.1`)
1. **Продуктовая нейтральность (ADR-008).** Для erp-sdk применяется закреплённый список прежних вхождений в `check-sdk-neutrality.py`. Новое упоминание проваливает гейт. Для шести остальных репозиториев регистронезависимый поиск бренда в кодовых каталогах из §4 возвращает ноль совпадений.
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
    P04 & P06 & P07 --> AUDIT["Phase 00 GREEN Auditor (0 новых упоминаний бренда + 17 pkg DAG + ABI PASS)"]
    AUDIT --> P11["Открытие Phase 01 (P1.1 Monorepo & Ports)"]
```

---

## 3. Сводная матрица карточек `Phase 00`

Стартуют P0.1, P0.5, P0.6 и P0.7. Scout каждого репозитория сверяет живые пути и точки входа тестов на его базовом SHA. Для P0.6 эталоны JCS берутся из плана. После P0.1 открывается P0.2. P0.4 требует принятые P0.3 и P0.5. Для P0.7 супервизор сопоставляет четыре SHA с четырьмя репозиториями в одной квитанции. До перехода к P1.1 проверяет все семь репозиториев.

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P0.1` | [`P0.1-erp-sdk-utils-core-jcs-ulid-and-tuf-port.md`](./P0.1-erp-sdk-utils-core-jcs-ulid-and-tuf-port.md) | `packages/erp-sdk` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `—` | Parallel (`P0.1, P0.5..P0.7`) | `M1` |
| `P0.2` | [`P0.2-erp-sdk-data-authz-paired-rls-cst-and-authority.md`](./P0.2-erp-sdk-data-authz-paired-rls-cst-and-authority.md) | `packages/erp-sdk` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P0.1` | `parallel = 1` (`erp-sdk`) | `M1` |
| `P0.3` | [`P0.3-erp-sdk-finance-tax-multibook-storno-and-atcp-v2.md`](./P0.3-erp-sdk-finance-tax-multibook-storno-and-atcp-v2.md) | `packages/erp-sdk` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P0.2` | `parallel = 1` (`erp-sdk`) | `M1` |
| `P0.4` | [`P0.4-erp-sdk-axioma-agentools-17pkg-sdk2-dsl-and-grid.md`](./P0.4-erp-sdk-axioma-agentools-17pkg-sdk2-dsl-and-grid.md) | `packages/erp-sdk` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P0.3, P0.5` | `parallel = 1` (`erp-sdk`) | `M1` |
| `P0.5` | [`P0.5-agentools-l3-tx-executor-and-stateless-mcp-prs.md`](./P0.5-agentools-l3-tx-executor-and-stateless-mcp-prs.md) | `packages/agentools` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `—` | Parallel (`P0.1, P0.5..P0.7`) | `M1` |
| `P0.6` | [`P0.6-billium-contracts-dart-jcs-22pct-and-5b-prs.md`](./P0.6-billium-contracts-dart-jcs-22pct-and-5b-prs.md) | `packages/billium` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `codex/gpt-6.2-astra (medium)` | `—` | Parallel (`P0.1, P0.5..P0.7`) | `M1` |
| `P0.7` | [`P0.7-tariffler-vaulter-knowkit-proxyma-alignment-prs.md`](./P0.7-tariffler-vaulter-knowkit-proxyma-alignment-prs.md) | `packages/{tariffler,vaulter,knowkit,proxyma}` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (medium)` | `—` | Parallel (`P0.1, P0.5..P0.7`) | `M1` |

---

## 4. Критерий приёмки `Phase GREEN Auditor` (`Phase 00`)

Сразу после `git merge --ff-only` всех 7 карточек (`P0.1..P0.7`) Оркестратор запускает свежего не-авторского **`Phase GREEN Auditor`** (`codex/gpt-6.2-astra` в `:ro` песочнице без `.git`), который обязан подтвердить все 6 бинарных условий перед стартом `Phase 01`:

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

python3 "$AIFINA_PLAN_DIR/аудит/check-sdk-neutrality.py" "$AIFINA_PACKAGES_DIR/erp-sdk"
assert_no_matches "$AIFINA_PACKAGES_DIR/agentools" '\baifina\b' dart conformance
assert_no_matches "$AIFINA_PACKAGES_DIR/billium" '\baifina\b' specs/versions/0.2.0 specs/versions/0.3.0 packages/contracts packages/contracts-dart
for repo in \
  "$AIFINA_PACKAGES_DIR/tariffler" \
  "$AIFINA_PACKAGES_DIR/vaulter" \
  "$AIFINA_PACKAGES_DIR/knowkit" \
  "$AIFINA_PACKAGES_DIR/proxyma"; do
  assert_no_matches "$repo" '\baifina\b' packages src workers database python
done

test ! -e "$AIFINA_PACKAGES_DIR/erp-sdk/packages/agentools_bridge"
(cd "$AIFINA_PACKAGES_DIR/erp-sdk" && dart run tools/dep_graph_check/bin/dep_graph_check.dart)
(cd "$AIFINA_PACKAGES_DIR/agentools/dart/agentools" && dart test --concurrency=4)
(cd "$AIFINA_PACKAGES_DIR/billium/packages/contracts-dart" && dart test --concurrency=4)
```

- **Чеклист `Phase GREEN Auditor`:**
  1. На все 7 карточек `P0.1..P0.7` в `${AIFINA_SUPERVISOR_STATE_DIR}/reviews/review-attempts.jsonl` присутствуют подписанные кросс-провайдерные квитанции `APPROVED` (или `CONDITIONAL_PASS_MECHANICAL` с подтверждением `Adversarial Verifier`), `blocker == 0`, `major == 0`, `round3 == 0`.
  2. Семь проверок нейтральности из §4 прошли. В erp-sdk допустим только документированный ABI baseline. Каталог `packages/erp-sdk/packages/agentools_bridge` удалён.
  3. Скрипт `dep_graph_check` подтверждает `expectedCorePackages == 17`, `0` циклов и 100% паритет `kAllowedDirect` с `_direct` в `tools/axioma_lints/lib/src/dep_matrix.dart`.
  4. Во всех 3 манифестах БД (`axioma_data`, `axioma_authz`, `tools/perf`) разрешён единый `postgres >= 3.5.19` и `sqlite3 >= 3.9.0`.
  5. Все тесты `erp-sdk`, `agentools` (`213/213` векторов L1–L3), `billium/packages/contracts-dart` и модулей PHP (`tariffler`, `vaulter`, `knowkit`, `proxyma`) пройдены с `skipped == 0`.
  6. Супервизор записывает доли первого прохода и повторного ревью в журнал ретроспективы. Процент служит для настройки следующих назначений. Вердикт GREEN определяется техническими проверками и квитанциями.
