# Phase 01 — Монорепозиторий, Rust-каркас `crates/aifina-rs`, Хост `Relic ^2.0.1` и Anti-Decay CI

> **Код фазы:** `Phase 01` (`P1.1 .. P1.7` — `7` механических карточек)
> **Профиль релиза:** `M1 Core` и `Full GA`
> **Связанные документы:** [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](../../EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) · [`01-PLATFORM-ARCHITECTURE-AND-STACK-CONVERGENCE.md`](../../01-PLATFORM-ARCHITECTURE-AND-STACK-CONVERGENCE.md) · [`decisions/01-platform-stack-rust-and-3-contours.md`](../../decisions/01-platform-stack-rust-and-3-contours.md) (`ADR-001..008`) · [`specs/contracts/01-rest-openapi-v1-and-relic-wire-envelope.md`](../../specs/contracts/01-rest-openapi-v1-and-relic-wire-envelope.md) · [`specs/safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md`](../../specs/safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md).

---

## 1. Цель фазы, Входные и Выходные инварианты

### Цель фазы
Развернуть физический каркас монорепозитория `/home/vostrikov/projects/aifina` поверх завершённых в `Phase 00` пакетов экосистемы (`17` core + контрактные пакеты `erp-sdk`, `agentools`, `billium_contracts`), собрать единый детерминированный вычислительно-криптографический движок `crates/aifina-rs` (`Rust Edition 2024`, `rustc 1.99.1`, 5 библиотечных крейтов + 2 оболочки доставки `aifina-ffi` и `aifina-sidecar`), поднять серверный хост `apps/aifina-server` на `Relic ^2.0.1` (`dart build cli` AOT), автономный десктопный контур на `sqlite3mc 2.7.1` с `StorageSafetyGate` и TUF `Slot A / Slot B`, и запечатать монорепозиторий антидеградационным CI из **17 AST-правил `axioma_lints`**, негативного **`Canary Gate < 10 с`** и прогрессивного AST-слайсера `tools/ctx/` (`L0–L3`).

### Входные инварианты (Entry Criteria)
1. `Phase 00 GREEN Auditor` выдал подписанный вердикт `GREEN` на все 7 карточек `P0.1..P0.7` (`0` строк `'aifina'` в апстрим-пакетах, `expectedCorePackages == 17`, `postgres >= 3.5.19`, `sqlite3 >= 3.9.0`).
2. Доступны инструментальные цепочки `Dart ^3.13.0`, `Flutter 3.47.3`, `rustc 1.99.1` (`cargo`), `bwrap`, `sqlite3` и `PostgreSQL 19.0`.
3. Внутри `/home/vostrikov/projects/aifina` действует строгий закон последовательных кандидат-веток **`parallel = 1`** (`git merge --ff-only`).

### Выходные инварианты (Exit Invariants перед стартом `P2.1`)
1. **Единый Pub Workspace и 10 чистых портов `packages/aifina_ports`:** корневой `pubspec.yaml` содержит обязательную директиву `hooks.user_defines.sqlite3.source: sqlite3mc` (`ADR-005`), исключает `tools/axioma_lints*` из `workspace:` (`D78`), разрешает все модульные заготовки без `dependency_overrides` на форки и предоставляет `RustComputePort` + 4 доменных порта РФ (`0` `flutter`/`drift`/`dart:ffi` в `aifina_ports`).
2. **Полный каркас `crates/aifina-rs` (`0%` бухгалтерской логики в Rust, `ADR-002`):** все 7 крейтов (`aifina-render`, `aifina-xml-xsd`, `aifina-crypto-gost`, `aifina-wasm-host`, `aifina-olap`, `aifina-ffi`, `aifina-sidecar`) собираются с `unwrap_used = "deny"`, `expect_used = "deny"`, `float_arithmetic = "deny"`, `unsafe_code = "forbid"` (кроме узкого `catch_unwind` маршалинга в `aifina-ffi`), обслуживая и `@Native` FFI в рабочих `Isolate`, и `Axum 0.8 + bwrap --unshare-net --tmpfs /run` в Cloud.
3. **Серверный и автономный рантаймы 3 контуров:** `apps/aifina-server` собирается через `dart build cli` на `Relic ^2.0.1` с 8-слойным конвейером middleware, RFC 9457, идемпотентностью `cmd_receipt` и тикетным `/ws/v1/intents`; `apps/aifina-client` и `apps/aifina-launcher` открывают зашифрованную БД `sqlite3mc 2.7.1` (`ChaCha20-Poly1305`) строго после 4-шагового `StorageSafetyGate`, блокируют `dart2js` и поддерживают атомарное TUF-обновление `Slot A / Slot B` с автооткатом `VACUUM INTO`.
4. **Непробиваемый Anti-Decay CI (`Premortem К1, К2, К5`):** негативный `Canary Gate` за `< 10 с` подтверждает срабатывание **17 из 17** правил `L01..L17` на фикстурах `tools/axioma_lints_fixtures`, `tools/ctx/bin/ctx.dart verify-freshness` проверяет SHA-256 `architecture/generated/ast-facts.json`, а единый гейт `tools/bin/aifina-gate.sh fast` проходит с `0` предупреждений и `0` пропущенных тестов.

---

## 2. Mermaid-граф зависимостей карточек `Phase 01`

```mermaid
flowchart LR
    subgraph Upstream["Из Phase 00 (Merged)"]
        P04["P0.4 erp-sdk (17 pkg)"]
        P06["P0.6 billium_contracts"]
        P07["P0.7 tariffler / vaulter / knowkit / proxyma"]
    end

    subgraph Phase01["Phase 01: Монорепозиторий, crates/aifina-rs, Relic и Anti-Decay CI (parallel = 1)"]
        P11["P1.1 Monorepo Workspace, Skeleton & packages/aifina_ports"]
        P12["P1.2 Rust Workspace + aifina-render (Typst 0.15.1 PDF/A & O(1) ZIP64 XLSX)"]
        P13["P1.3 aifina-xml-xsd + aifina-crypto-gost (XSD/GNIVC, CAdES-X, MChD 003, StorageSafetyGate)"]
        P14["P1.4 aifina-wasm-host + aifina-olap + aifina-ffi Build Hooks + Axum bwrap Sidecar"]
        P15["P1.5 apps/aifina-server: Relic ^2.0.1, 8-Middleware, RFC 9457, Idempotency & WS"]
        P16["P1.6 Standalone Desktop: sqlite3mc 2.7.1, 3-Slot Keystore, VACUUM INTO & TUF Slot A/B"]
        P17["P1.7 Anti-Decay CI: 17 AST Lints, <10s Canary Gate, Zero-Skip, tools/ctx & aifina-gate.sh"]
    end

    P04 & P06 & P07 --> P11
    P11 --> P12 --> P13 --> P14
    P14 --> P15
    P14 --> P16
    P15 & P16 --> P17
    P17 --> AUDIT["Phase 01 GREEN Auditor (Canary 17/17 + FFI/Sidecar Parity + Gate PASS)"]
    AUDIT --> P21["Открытие Phase 02 (P2.1 Control Plane & Tiered PG 19)"]
```

---

## 3. Сводная матрица карточек `Phase 01`

В P1.1 Hydrogen собирает манифесты и порты по перечню файлов. Зафиксируйте зелёный запуск минимального workspace перед FFI и sidecar. Для передачи в P1.3/P1.4 сохраните сборку Rust и ABI-фикстуру, а для P1.7 — команду и фактическую диагностику каждой канарейки.

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P1.1` | [`P1.1-monorepo-workspace-manifests-and-aifina-ports.md`](./P1.1-monorepo-workspace-manifests-and-aifina-ports.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `codex/gpt-6.2-astra (medium)` | `P0.4, P0.6, P0.7` | `parallel = 1` | `M1` |
| `P1.2` | [`P1.2-rust-workspace-render-typst-pdfa-and-xlsx-zip64.md`](./P1.2-rust-workspace-render-typst-pdfa-and-xlsx-zip64.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `agy/gemini-4-carbon-medium` | `P1.1` | `parallel = 1` | `M1` |
| `P1.3` | [`P1.3-rust-xml-xsd-gost-cades-mchd-and-storage-gate.md`](./P1.3-rust-xml-xsd-gost-cades-mchd-and-storage-gate.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P1.2` | `parallel = 1` | `M1` |
| `P1.4` | [`P1.4-rust-wasm-host-olap-ffi-hooks-and-axum-sidecar.md`](./P1.4-rust-wasm-host-olap-ffi-hooks-and-axum-sidecar.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P1.3` | `parallel = 1` | `M1` |
| `P1.5` | [`P1.5-relic-server-host-wire-jcs-idempotency-and-ws.md`](./P1.5-relic-server-host-wire-jcs-idempotency-and-ws.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (medium)` | `P1.4` | `parallel = 1` | `M1` |
| `P1.6` | [`P1.6-sqlite3mc-standalone-client-and-tuf-autoupdate.md`](./P1.6-sqlite3mc-standalone-client-and-tuf-autoupdate.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (medium)` | `P1.4` | `parallel = 1` | `M1` |
| `P1.7` | [`P1.7-anti-decay-ci-17-lints-canary-parity-and-ctx.md`](./P1.7-anti-decay-ci-17-lints-canary-parity-and-ctx.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `agy/gemini-4-carbon-medium` | `P1.5, P1.6` | `parallel = 1` | `M1` |

---

## 4. Критерий приёмки `Phase GREEN Auditor` (`Phase 01`)

После слияния `P1.7` Оркестратор запускает свежего не-авторского **`Phase GREEN Auditor`** (`codex/gpt-6.2-astra` в `:ro` песочнице без `.git`), который проверяет квитанции `P1.1..P1.7` и выполняет квалификационный прогон:

```bash
#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="${AIFINA_REPO_DIR:?candidate checkout required}"

assert_no_matches() {
  local repo_dir="$1"
  local pattern="$2"
  shift 2
  local rc=1
  local file_rc=0
  local rel_path=""
  while IFS= read -r -d '' rel_path; do
    [ -f "$repo_dir/$rel_path" ] || continue
    file_rc=0
    grep -I -n -E -e "$pattern" "$repo_dir/$rel_path" >&2 || file_rc=$?
    case "$file_rc" in
      0) rc=0 ;;
      1) ;;
      *) rc="$file_rc"; break ;;
    esac
  done < <(git -C "$repo_dir" ls-files -z -- "$@")
  case "$rc" in
    0) exit 1 ;;
    1) return 0 ;;
    *) exit "$rc" ;;
  esac
}

assert_no_matches "$REPO_DIR" '(serverpod|build_runner|dart2js)' pubspec.yaml apps packages modules configurations
cargo clippy --manifest-path "$REPO_DIR/crates/aifina-rs/Cargo.toml" --workspace --all-targets -- -D warnings
cargo test --manifest-path "$REPO_DIR/crates/aifina-rs/Cargo.toml" --workspace
"$REPO_DIR/tools/bin/aifina-gate.sh" fast
```

- **Чеклист `Phase GREEN Auditor`:**
  1. Все 7 карточек `P1.1..P1.7` закрыты кросс-провайдерными квитанциями `APPROVED` (`blocker == 0`, `major == 0`, `round3 == 0`), а внешние репозитории `/home/vostrikov/projects/packages/*` не имеют незапланированных модификаций со времени закрытия `Phase 00`.
  2. `canary_lint_gate.dart --expect=17` за `< 10 с` детектирует ровно все 17 негативных фикстур `L01..L17` в `tools/axioma_lints_fixtures`.
  3. Сборка `dart build cli --target apps/aifina-server/bin/aifina_server.dart` и все тесты паритета `FfiRustComputeAdapter === SidecarRustComputeAdapter` зелёные (`skipped == 0`).
  4. Файл заморозки векторов `tools/statutory_harness/vectors.lock.json` неизменен (`D6-2`), а `tools/ctx/bin/ctx.dart verify-freshness` возвращает `EXIT 0`.
