# AiFina Слой 1 (Волна 1 MVP) — Боевой Оркестратор, Ростер 24 Слайсов (32 Физические Операции) и Анти-Пинг-Понг Протокол

> **Основа:** Все 5 ретроспектив PASS-2 ([`plan/PASS2-LESSONS-LEARNED.md`](../PASS2-LESSONS-LEARNED.md) — доказанная метрика **91.7% R1 APPROVED**, 7/7 = 100% PG19 Docker R1 APPROVED, 5.9 слайсов/час), 2-й независимый аудит **GPT-6.3 Astra xHigh** (закрыты все `A01–A19`, `B01–B08`, `C01–C08`) и мультирепо/мультиязычный [`plan/supervisor-kit/`](../supervisor-kit/).  
> **Архитектурный статус:** **`35 / 35` развилок `RESOLVED`** (`17 / 17` Deep Research отчётов включая `DR-07` Flutter UI & `Themeply` + Flutter 3.50 `A2UI 1.0` / `ffigen` / отказ от `Genkit Dart 1.0`), пакет кросс-языкового паритета назван **`Paritone`** (`packages/paritone`).  
> **Жёсткая граница `D6-2`:** `$AIFINA_PROJECTS_ROOT/flexcrm` (`~/projects/flexcrm`) строго **READ-ONLY** (охраняется полным content-hash `flexcrm-fingerprint.sh` — HEAD + index + содержимое всех tracked/untracked файлов — ДО и ПОСЛЕ каждого `scout`/`slice`/`review`/`merge`!).

---

## 1. Назначение моделей (строго кросс-семейное: `Исполнитель ≠ Ревьюер`)

| Роль в конвейере | Модель / Раннер | Полномочия и жёсткие ограничения |
|---|---|---|
| **Supervisor-Orchestrator** | **`agy/gemini-4-neon-low`** | Ультра-тонкий диспетчер (`Silent-Chat Protocol`). **НИКОГДА** сам не читает исходный код, полные ADR и длинные логи (`> 30` строк — только `tail -n 30`). В чат владельцу — 1–3 строки на событие. |
| **Stage 0 Context Scout** | **`agy/gemini-4-hydrogen-low` (`:ro`)** | Запускается через `run-scout.sh` (`timeout=480s`, цель `<= 1,500` токенов) перед каждой физической операцией (`job_id`): сверяет живой `BASE_SHA`, пути `§2<x>`, символы `Reuse Manifest` и команду `§5<x>`. |
| **Stage 1 Executor (`PG19=false` / pure / CLI / Vue / Flutter / PHP-policy)** | **`codex/gpt-6.3-astra (medium` при `<= 1,400 LOC`, `high` для сложного)** | Запускается строго через `run-slice.sh --mode wave1` внутри `( cd -- "$WT" && export AIFINA_REPO_DIR="$WT" SLICE_BASE="$BASE_SHA" ... )` + `systemd-run` (`MemoryHigh=7G`, `MemoryMax=9G`, `nice -n 15`, `ionice -c 3`). |
| **Stage 1 Executor (`PG19=true` / RLS / OIDC / Crypto / Deployer / LAN Hub / MCP Security)** | **`agy/gemini-4-neon-high`** *(или `astra-high` в парной схеме)* | Строго **другое семейство** относительно Stage 2 (проверяется механически в `run-review.sh` и `merge-slice.sh`!). **`Hydrogen xHigh` НАВСЕГДА ЗАПРЕЩЁН в Stage 1** (механический отказ в `run-slice.sh`). `neon-xhigh` запрещён на R1/R2 (только `--round 3 --allow-r3-recovery` после RCA!). |
| **Stage 2 Independent Reviewer** | **`agy/gemini-4-neon-medium` / `neon-high` (`:ro`)** при авторе `Astra`; **`codex/gpt-6.3-astra (:ro bwrap 0 .git)`** (`medium`/`high` на R1) при авторе `Neon` | Запускается через `run-review.sh --mode wave1`: стейджит автономный пакет `review-inputs/` (`spec.md`, `active-job.json`, `AGENTS.md`, `architecture-override.md`, `reviewer-skill.md`, `diff.patch`, `r1-to-r2.patch` на R2, `stat.txt`, `stage1-report.md`). На **R2** механически допускается ТОЛЬКО **`neon-low`** или **`codex-low`** (`timeout=900s`). Выпускает строгий **`review-receipt.json`**. |

---

## 2. Единый DAG, 24 Логических Слайса и 32 Физические Операции (`job_id`)

> **Закон физической атомарности (`A06`):** Каждый `git worktree`, diff, ревью и merge принадлежат **ровно одному git-репозиторию** (`job_id`). Многорепозиторные слайсы (`M1a`, `M1c`, `M2c`, `M3a`, `M4a`, `M7a`, `M8a`) разбиты на последовательные физические операции `провайдер → потребитель`. Между операциями логического слайса действует статус **`WAITING_FOR_PROVIDER`** — ревьюер провайдера проверяет строго свой `§6`-подпункт и **не имеет права** блокировать за ещё не стартовавшего потребителя!  
> **Правило слотов и PG19 (`A11`):** 3 слота (`a`, `b`, `c`); **слот `c` механически запрещён для `PG19=true`**; одновременно не более **2** `PG19=true` слотов (`a` + `b`, атомарный `.pg19-pool.lock`, `ALLOW_3_PG19` запрещён в Wave 1). `requires_docker_build` (`--docker-build`) отделён от `requires_pg19` (`--pg19`).  
> **Единый канонический старт (`A14`):** все 3 параллельных трека (`M2`, `M4`, `M6`) стартуют строго после **M1 GREEN (`W1-M1c-packman`)**.

### 2.1. Таблица 24 логических слайсов и 32 физических операций

| Логич. слайс | Физические операции (`job_id` в порядке выполнения) | Репозиторий (`--repo`) | Стек | PG19 | DBuild | Slot | Max LOC | Executor | Reviewer (`R1 / R2`) | Зависит от |
|---|---|---|---|---|---|---|---:|---|---|---|
| `W1-M1a` | `W1-M1a-sdk` → `W1-M1a-aifina` | `erp-sdk` → `aifina` | `rust` | `false` | `true` | `c` | `800 / 1200` | `astra-high` | `neon-medium` / `neon-low` | Preflight (`PLAN_SHA`) |
| `W1-M1b` | `W1-M1b-paritone` | `packages/paritone` *(new)* | `polyglot` | `false` | `false` | `c` | `2200` | `astra-high` | `neon-medium` / `neon-low` | `W1-M1a-aifina` |
| `W1-M1c` | `W1-M1c-tariffler` → `W1-M1c-billium` → `W1-M1c-packman` | `tariffler` → `billium-rust` → `packman` | `polyglot` | `true` | `false` | `a` | `1200 / 800 / 600` | `neon-high` | `codex-medium` / `codex-low` | `W1-M1b-paritone` |
| `W1-M2a` | `W1-M2a-portal` | `packages/portal-kit` *(new)* | `php` | `true` | `false` | `a` | `2200` | `neon-high` | `codex-medium` / `codex-low` | `M1 GREEN` (`W1-M1c`) |
| `W1-M2b` | `W1-M2b-portal-ui` | `packages/portal-kit` | `vue` | `false` | `false` | `c` | `1800` | `astra-medium` | `neon-medium` / `neon-low` | `W1-M2a-portal` |
| `W1-M2c` | `W1-M2c-billium` → `W1-M2c-aifina` | `billium-rust` → `aifina` | `rust` | `true` | `false` | `b` | `900 / 1800` | `neon-high` | `codex-medium` / `codex-low` | `W1-M2a-portal` |
| `W1-M2d` | `W1-M2d-aifina` | `aifina` | `rust` | `true` | `true` | `b` | `2000` | `neon-high` | `codex-medium` / `codex-low` | `W1-M2b`, `W1-M2c`, `W1-M3a` |
| `W1-M3a` | `W1-M3a-tariffler` → `W1-M3a-portal` | `tariffler` → `portal-kit` | `php` | `true` | `false` | `a` | `1200 / 1000` | `astra-high` | `neon-medium` / `neon-low` | `W1-M2c` |
| `W1-M3b` | `W1-M3b-aifina` | `aifina` | `rust` | `true` | `false` | `a` | `2000` | `neon-high` | `codex-medium` / `codex-low` | `W1-M3a` |
| `W1-M3c` | `W1-M3c-aifina` | `aifina` | `rust` | `true` | `false` | `a` | `1900` | `neon-high` | `codex-medium` / `codex-low` | `W1-M3b` |
| `W1-M4a` | `W1-M4a-themeon` → `W1-M4a-aifina` *(PoC + `Design Lock`)* | `themeon` → `aifina` | `flutter` | `false` | `false` | `c` | `1200 / 2200` | `astra-high` | `neon-medium` / `neon-low` | `M1 GREEN` (`W1-M1c`) |
| `W1-M4b` | `W1-M4b-aifina` *(mixed Flutter + Rust crates)* | `aifina` | `flutter` | `false` | `false` | `c` | `2200` | `astra-high` | `neon-medium` / `neon-low` | `W1-M4a` + **Design Lock** |
| `W1-M4c` | `W1-M4c-aifina` | `aifina` | `rust` | `false` | `false` | `c` | `1800` | `astra-high` | `neon-medium` / `neon-low` | `W1-M4b` |
| `W1-M5a` | `W1-M5a-aifina` | `aifina` (`apps/aifina-web`) | `vue` | `false` | `true` | `c` | `1800` | `astra-medium` | `neon-medium` / `neon-low` | `W1-M4a`, `W1-M2c` |
| `W1-M5b` | `W1-M5b-aifina` | `aifina` (`apps/aifina-web`) | `vue` | `false` | `false` | `c` | `2000` | `astra-high` | `neon-medium` / `neon-low` | `W1-M5a`, `W1-M4b`, `W1-M2d` |
| `W1-M6a` | `W1-M6a-aifina` | `aifina` | `rust` | `true` | `false` | `b` | `2000` | `neon-high` | `codex-medium` / `codex-low` | `M1 GREEN` (`W1-M1c`) |
| `W1-M6b` | `W1-M6b-aifina` | `aifina` | `rust` | `true` | `false` | `a` | `2000` | `astra-high` | `neon-medium` / `neon-low` | `W1-M6a` |
| `W1-M6c` | `W1-M6c-aifina` | `aifina` | `rust` | `false` | `false` | `c` | `1800` | `astra-high` | `neon-medium` / `neon-low` | `W1-M6b` (**Чекпоинт C**) |
| `W1-M7a` | `W1-M7a-controllm` → `W1-M7a-aifina` | `controllm` → `aifina` | `rust` | `true` | `false` | `a` | `900 / 1800` | `neon-high` | `codex-medium` / `codex-low` | **Чекпоинты A + B + C** |
| `W1-M7b` | `W1-M7b-aifina` | `aifina` | `rust` | `true` | `false` | `b` | `2100` | `neon-high` | `codex-medium` / `codex-low` | `W1-M7a` |
| `W1-M7c` | `W1-M7c-aifina` | `aifina` (Flutter + Vue) | `vue` | `false` | `false` | `c` | `1800` | `astra-high` | `neon-medium` / `neon-low` | `W1-M7b` |
| `W1-M8a` | `W1-M8a-pubhub` → `W1-M8a-portal` | `pubhub` → `portal-kit` | `polyglot` | `true` | `false` | `a` | `1600 / 1000` | `neon-high` | `codex-medium` / `codex-low` | `W1-M7c` |
| `W1-M8b` | `W1-M8b-aifina` | `aifina` | `rust` | `true` | `false` | `b` | `1700` | `neon-high` | `codex-medium` / `codex-low` | `W1-M8a` |
| `W1-M8c` | `W1-M8c-aifina` *(readonly refs на остальные репо)* | `aifina` (+ pinned packages `:ro`) | `polyglot` | `true` | `false` | `a` | `1200` | `neon-high` | `codex-high` / `codex-low` | `W1-M8b` (**LAYER 1 GREEN**) |

### 2.2. Интеграционные барьеры (Чекпоинты A / B / C — отделены от локальных слайсов!)
- **Гейт `Design Lock`:** после `W1-M4a-aifina` (визуальный sign-off владельца 5 экранов `aifina_ui_gallery`; треки 1 и 3 не останавливаются!).
- **Чекпоинт A (Commercial + LAN + Enterprise `J1.4`, `J2.1..J2.4`):** запускается после слияния **`W1-M3c` + `W1-M6b`** (когда доступны и LAN Hub/лицензии, и реальный `conf:enterprise`!).
- **Чекпоинт B (Full Desktop `J1` + Full Cloud Web `J3`):** запускается после слияния **`W1-M2d` + `W1-M3c` + `W1-M4c` + `W1-M5b`**.
- **Чекпоинт C (Vibe SDK «Туризм» `J5.1`):** закрывается сразу в **`W1-M6c`**.
- **Вход в `W1-M7`:** строго после **A + B + C** (единый чистый барьер без гонок!).

---

## 3. Анти-Пинг-Понг Протокол (7 законов `R1 APPROVED`)

1. **Единый источник gate-команд (`B01`):** единственная исполняемая команда гейта для каждого `job_id` указана в `§5<x>` карточки (включая `tools/bin/card-gate.sh` для Rust). В `Slice Manifest` стоит ссылка `См. §5<x>`.
2. **Единый чек-лист `§6<x>` + `Reviewer Anti-Blocker Shield`:** ревьюер блокирует строго по пунктам своего `job_id` в `§6<x>`, законам `AGENTS.md` L0, реальным багам сборки/безопасности и production-заглушкам. Запрещено блокировать за `DEFERRED_TO_SLICE(...)`, `WAITING_FOR_PROVIDER`, `OUT_OF_SCOPE_W2` и обоснованное `WRITE_SET_EXPANSION` внутри того же репо.
3. **Защита R1 при переходе на R2 (`A09`):** `run-slice.sh --round 2` **сохраняет R1 worktree и коммит**, подаёт `logs/<job>-stage2-r1.md`, пишет `stage1-r2.md`. `run-review.sh --round 2` подаёт `r1-to-r2.patch` + полный контекст и механически требует `neon-low` или `codex-low`. `MAX_ROUNDS = 2` (R3 возможен только после явного RCA с `--round 3 --allow-r3-recovery`).
4. **Строгая привязка merge к проверенной квитанции (`A10`):** `merge-slice.sh --mode wave1` запрещает `--allow-dev-hardened`, проверяет `review-receipt.json` (`verdict == APPROVED`, `0B/0M`, точное совпадение `candidate_sha`, `base_sha`, `repo`, `spec_sha256`, `executor_family != reviewer_family`), берёт per-repo `flock` и выполняет `git merge --ff-only` (при ушедшем `main` → отказ + пересборка/ре-ревью, никаких «непроверенных авторезолвов»!).
5. **Единый шаблон 5× Lost-Response (`C04`):** все 5 тестов (`J1..J5`) обязаны прогонять цикл `Commit → потеря ответа → реальный restart процесса → повтор → исходная квитанция → ровно 1 бизнес-эффект`.
6. **6-точечный протокол Stage 1:** независимые литеральные `EXPECT` (0 `.clone()` round-trip), негативные тесты через production-entrypoint с точными кодами ошибок, чистые доменные имена (0 `w1_`/`wave1_`/`r2_`), файлы `<= 480 LOC`, обязательный `--lib` smoke при правках schema/store, `clippy --all-targets` ровно 1 раз в финале.
7. **Воспроизводимость зависимостей в linked worktree (`B03`):** в `packages/{tariffler,packman,controllm}` и `apps/aifina-{web,client}` каждый worktree поднимает/линкует локальные зависимости и гоняет **PG19** (НЕ старые `postgres:16-alpine` скрипты из CI `tariffler`/`packman` — всегда проверять `SELECT current_setting('server_version_num')::int >= 190000`!).

---

## 4. Preflight и Операционная гигиена хоста (`A02`, `A03`, `A05`, `A08`, `A11`, `B08`)

### 4.1. Строгий Preflight (`set -euo pipefail` — выполняется ДО первого `run-scout.sh`!)
```bash
set -euo pipefail

export AIFINA_REPO_DIR="${AIFINA_REPO_DIR:-$(git rev-parse --show-toplevel)}"
export AIFINA_PROJECTS_ROOT="${AIFINA_PROJECTS_ROOT:-$(dirname "$AIFINA_REPO_DIR")}"
export AIFINA_SPEC_ROOT="$AIFINA_REPO_DIR"
export AIFINA_FLEXCRM_DIR="${AIFINA_FLEXCRM_DIR:-$AIFINA_PROJECTS_ROOT/flexcrm}"
export AIFINA_SDK_DIR="${AIFINA_SDK_DIR:-$AIFINA_PROJECTS_ROOT/packages/erp-sdk}"
export AIFINA_SUPERVISOR_STATE_DIR="${AIFINA_SUPERVISOR_STATE_DIR:-$HOME/.local/state/aifina-supervisor}"
export STATE_DIR="$AIFINA_SUPERVISOR_STATE_DIR"
mkdir -p "$STATE_DIR"/{logs,worktrees,review-inputs,shared-bins}

# 1. Проверить, что план и supervisor-kit зафиксированы в Git HEAD (A02: чистый PLAN_SHA!)
if ! git -C "$AIFINA_REPO_DIR" diff --quiet || ! git -C "$AIFINA_REPO_DIR" diff --cached --quiet; then
  echo "HARD_STOP_A02: $AIFINA_REPO_DIR has uncommitted tracked changes! Commit launch kit & supervisor-kit first." >&2
  exit 10
fi
[[ -n "$(git -C "$AIFINA_REPO_DIR" ls-files plan/product-launch/WAVE1-ORCHESTRATOR-AND-ROSTER.md)" ]] || {
  echo "HARD_STOP_A02: plan/product-launch/ is not committed in Git HEAD!" >&2; exit 10
}
export PLAN_SHA=$(git -C "$AIFINA_REPO_DIR" rev-parse HEAD)

# 2. Проверить Rust v2 в erp-sdk (A04) и ветки main/master в существующих внешних репо!
SDK_DIR="$AIFINA_SDK_DIR"
[[ -f "$SDK_DIR/Cargo.toml" && -f "$SDK_DIR/crates/axioma-core/Cargo.toml" ]] || {
  echo "HARD_STOP_A04: Sync Rust v2 branch in $SDK_DIR before starting W1-M1a!" >&2; exit 10
}
for ext_repo in tariffler billium-rust packman themeon controllm pubhub; do
  rp="$AIFINA_PROJECTS_ROOT/packages/$ext_repo"
  br=$(git -C "$rp" rev-parse --abbrev-ref HEAD)
  case "$br" in
    main|master) ;;
    *) echo "HARD_STOP_BRANCH: $rp is on branch '$br' (merge to main/master or checkout main before W1!)" >&2; exit 10 ;;
  esac
done

# 3. Атомарно синхронизировать supervisor-kit с проверкой bash -n ДО mv (A03 + Retro #5!)
for f in cargo-env.sh codex-stage2.sh disk-guard.sh disk-watchdog.sh flexcrm-fingerprint.sh run-scout.sh run-slice.sh run-review.sh merge-slice.sh sync-tech-debt.py; do
  cp -f "$AIFINA_REPO_DIR/plan/supervisor-kit/$f" "$STATE_DIR/$f.tmp"
  [[ "$f" == *.sh ]] && bash -n "$STATE_DIR/$f.tmp"
  mv -f "$STATE_DIR/$f.tmp" "$STATE_DIR/$f"
done
chmod +x "$STATE_DIR"/*.sh

# 4. Зафиксировать НЕИЗМЕНЯЕМЫЙ content-hash baseline для FlexCRM (A08 — 1 раз на run_id!)
"$STATE_DIR/flexcrm-fingerprint.sh" --init "$STATE_DIR/flexcrm-baseline.sha"

# 5. Bootstrap новых репозиториев paritone & portal-kit (A05 — только если ещё не существуют!)
for new_repo in paritone portal-kit; do
  nrp="$AIFINA_PROJECTS_ROOT/packages/$new_repo"
  if [[ ! -e "$nrp/.git" ]]; then
    mkdir -p "$nrp"
    git -C "$nrp" init -b main
    printf '# %s\n\nBootstrapped for AiFina Wave 1 (PLAN_SHA=%s).\n' "$new_repo" "$PLAN_SHA" > "$nrp/README.md"
    git -C "$nrp" add README.md
    git -C "$nrp" commit -m "chore: bootstrap $new_repo repository for Wave 1"
  fi
done

# 6. Проверить реестр бизнес-решений B1..B7, диск, тулчейны и запустить watchdog
python3 -c 'import json, os; d=json.load(open(os.path.join(os.environ["AIFINA_REPO_DIR"], "plan/product-launch/owner-decisions.v1.json"))); assert len(d["decisions"])==7; print("OWNER_DECISIONS_OK")'
"$STATE_DIR/disk-guard.sh" --check-only
pgrep -f "$STATE_DIR/disk-watchdog.sh" >/dev/null || nohup "$STATE_DIR/disk-watchdog.sh" >/dev/null 2>&1 &
agy models >/dev/null && codex --version >/dev/null
echo "PREFLIGHT_GREEN: PLAN_SHA=${PLAN_SHA:0:12} PROJECTS_ROOT=$AIFINA_PROJECTS_ROOT"
```

### 4.2. Типовой 4-командный цикл одной физической операции (`job_id`)
```bash
# 1. Stage 0 Context Scout (Hydrogen Low :ro, 480s)
"$STATE_DIR/run-scout.sh" --slice W1-M1a-aifina --spec plan/product-launch/wave1/W1-M1.md \
  --slice-label "Slice a" --repo "$AIFINA_REPO_DIR" --stack rust --mode wave1

# 2. Stage 1 Executor (Round 1; на Round 2 добавить --round 2 — R1 worktree сохраняется!)
"$STATE_DIR/run-slice.sh" --slice W1-M1a-aifina --slot c --spec plan/product-launch/wave1/W1-M1.md \
  --slice-label "Slice a" --job-scope "W1-M1a-aifina" --repo "$AIFINA_REPO_DIR" \
  --mode wave1 --stack rust --round 1 --executor astra-high --docker-build \
  --crates "aifina-core,aifina-server" --max-loc 1200

# 3. Stage 2 Independent Review (strict cross-family != Executor; R2 строго neon-low/codex-low)
"$STATE_DIR/run-review.sh" --slice W1-M1a-aifina --spec plan/product-launch/wave1/W1-M1.md \
  --slice-label "Slice a" --job-scope "W1-M1a-aifina" --repo "$AIFINA_REPO_DIR" \
  --mode wave1 --stack rust --round 1 --reviewer neon-medium

# 4. Stage 3 Merge (проверяет review-receipt.json, FlexCRM content-hash, per-repo lock, ff-only)
"$STATE_DIR/merge-slice.sh" --slice W1-M1a-aifina --slot c --repo "$AIFINA_REPO_DIR" \
  --mode wave1 --stack rust --exec "astra-high" --rev "neon-medium" --notes "0B/0M/0N" --desc "Wave-0 Hygiene"
```
