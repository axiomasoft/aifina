# Phase 01 — Монорепозиторий, Толстый Rust Core (`crates/aifina-rs`), Единый `aifina-api`, Два Тонких UI-каркаса и Anti-Decay CI

> **Код фазы:** `Phase 01` (`P1.1 .. P1.7` — `7` механических карточек; `P1.1..P1.4` завершены, `P1.5..P1.7` работают по [`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md))
> **Профиль релиза:** `M1 Core` и `Full GA`
> **Связанные документы:** [`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md) · [`specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md`](../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`specs/v2/04-execution-sequence-and-jit-playbook.md`](../../specs/v2/04-execution-sequence-and-jit-playbook.md) · [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](../../EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) · [`specs/contracts/01-rest-openapi-v1-and-relic-wire-envelope.md`](../../specs/contracts/01-rest-openapi-v1-and-relic-wire-envelope.md) · [`specs/safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md`](../../specs/safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md).

---

## 1. Цель фазы, Входные и Выходные инварианты

### Цель фазы
Завершить переход монорепозитория `/home/vostrikov/projects/aifina` на архитектуру **AiFina 2.0 (`Thick Unified Rust Core` + `Thin Flutter Desktop/Mobile` + `Thin React 19 Web` + `Reuse First`)**: выполнить Wave 0 (снести 4 самописных велосипеда 9 900 LOC и закрыть CVE в `Cargo.toml`), поднять Слой 0 Rust ERP SDK (`aifina-core`, `aifina-ports`), единый Rust-хост `aifina-api` / `aifina-server` (`Axum 0.8 + utoipa 6 + rmcp 3.12 + WS`), автономное ядро `aifina-store-sqlite` (`sqlite3mc 2.7.1` на SQLite ≥ 3.54) + `aifina-launcher` (TUF `Slot A/B`) + `aifina-client-bridge` (нативный `flutter_rust_bridge` v2) + два ультра-тонких UI-каркаса (`apps/aifina-client` и `apps/aifina-web`), и запечатать монорепозиторий антидеградационным Rust + UI CI (`aifina-ci`, Canary `< 10 с`, `Zero-Skip`, `aifina-ctx`, `tools/bin/aifina-gate.sh`).

### Входные инварианты (Entry Criteria)
1. Карточки `P1.1..P1.4` приняты; действуют мастер-оверрайд [`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md) и спецификации [`specs/v2/01..04`](../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md).
2. Доступны `rustc >= 1.99.1` (`cargo`), `Flutter 3.47+` / `Dart`, `Node.js` (`npx tsc`), `bwrap`, `sqlite3` и `PostgreSQL 19.0`.
3. Внутри `/home/vostrikov/projects/aifina` действует строгий закон последовательных кандидат-веток **`parallel = 1`** (`git merge --ff-only`).

### Выходные инварианты (Exit Invariants перед стартом `P2.1`)
1. **Wave 0 (`Reuse First`) + Слой 0 Rust ERP SDK:** удалены 4 самописных велосипеда (`gost_verify.rs`, `cades_enhancer.rs`, `xsd_offline_validator.rs`, `xlsx_zip64_stream.rs`), `serde_jcs 0.1`, `duckdb`, `gost3410`, ручной `aifina-ffi/src/lib.rs` и `packages/aifina_rust_bridge`; работают `aifina-core`, `aifina-ports` (`#![forbid(unsafe_code)]`, 0 `axum`/`sqlx`/`rusqlite`/`tokio`) и `aifina-parser-sandbox`.
2. **Единый Rust-сервер и Offline Core:** `aifina-api` / `aifina-server` проходят сквозные HTTP/WS-тесты 9-барьерного Tower-конвейера, RFC 8785 JCS (440 векторов), 40 кодов RFC 9457 (+ `hint`), `cmd_receipt`, `utoipa` OpenAPI 3.1 и `rmcp >= 3.12.1` (без `chrono`); `aifina-store-sqlite` (`sqlite3mc 2.7.1`, SQLite ≥ 3.54) и `aifina-launcher` (4-ролевой TUF `Slot A/B`) проходят все fail-closed тесты.
3. **Два ультра-тонких UI-каркаса (`0%` бизнес-логики, `0%` прямых БД):** `apps/aifina-client` (Native Flutter Desktop/Mobile + `aifina-client-bridge` FRB v2, без Flutter Web) и `apps/aifina-web` (React 19 + `tsc --strict`, строковый `MoneyDto`).
4. **Непробиваемый Anti-Decay CI:** `aifina-ci canary` за `< 10 с` детектирует 100% негативных фикстур (`EXIT 11`), `zero-skip` блокирует `ignored`/`skipped` (`EXIT 12`), golden-векторы `../packages/erp-sdk` перенесены в `aifina-ports`, `aifina-ctx verify-freshness` зелёный, а `tools/bin/aifina-gate.sh fast` завершается с `EXIT 0`.

---

## 2. Mermaid-граф зависимостей карточек `Phase 01`

```mermaid
flowchart LR
    subgraph Done["Завершено (P1.1..P1.4)"]
        P14["P1.1..P1.4 Baseline"]
    end

    subgraph Phase01V2["Завершение Phase 01 по Architecture Override 2.0 (parallel = 1)"]
        P15["P1.5 Wave 0 Reuse First + aifina-core/ports/parser-sandbox + aifina-api/server"]
        P16["P1.6 aifina-store-sqlite + aifina-launcher + FRB v2 + Thin Flutter & React Shells"]
        P17["P1.7 aifina-ci (Canary + Zero-Skip + Country Ban) + erp-sdk Parity + aifina-ctx + aifina-gate.sh"]
    end

    P14 --> P15 --> P16 --> P17 --> AUDIT["Phase 01 GREEN Auditor (Wave 0 + Canary + Gate PASS)"]
    AUDIT --> P21["JIT Phase 02 -> P2.1 (aifina-store-pg + Control Plane + Tiered PG 19)"]
```

---

## 3. Сводная матрица карточек `Phase 01`

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P1.1` | [`P1.1-monorepo-workspace-manifests-and-aifina-ports.md`](./P1.1-monorepo-workspace-manifests-and-aifina-ports.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `codex/gpt-6.2-astra (medium)` | `P0.4, P0.6, P0.7` | `parallel = 1` | `M1` |
| `P1.2` | [`P1.2-rust-workspace-render-typst-pdfa-and-xlsx-zip64.md`](./P1.2-rust-workspace-render-typst-pdfa-and-xlsx-zip64.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `agy/gemini-4-carbon-medium` | `P1.1` | `parallel = 1` | `M1` |
| `P1.3` | [`P1.3-rust-xml-xsd-gost-cades-mchd-and-storage-gate.md`](./P1.3-rust-xml-xsd-gost-cades-mchd-and-storage-gate.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P1.2` | `parallel = 1` | `M1` |
| `P1.4` | [`P1.4-rust-wasm-host-olap-ffi-hooks-and-axum-sidecar.md`](./P1.4-rust-wasm-host-olap-ffi-hooks-and-axum-sidecar.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P1.3` | `parallel = 1` | `M1` |
| `P1.5` | [`P1.5-relic-server-host-wire-jcs-idempotency-and-ws.md`](./P1.5-relic-server-host-wire-jcs-idempotency-and-ws.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (medium)` | `P1.4` | `parallel = 1` | `M1` |
| `P1.6` | [`P1.6-sqlite3mc-standalone-client-and-tuf-autoupdate.md`](./P1.6-sqlite3mc-standalone-client-and-tuf-autoupdate.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (medium)` | `P1.4, P1.5` | `parallel = 1` | `M1` |
| `P1.7` | [`P1.7-anti-decay-ci-17-lints-canary-parity-and-ctx.md`](./P1.7-anti-decay-ci-17-lints-canary-parity-and-ctx.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `agy/gemini-4-carbon-medium` | `P1.5, P1.6` | `parallel = 1` | `M1` |

---

## 4. Критерий приёмки `Phase GREEN Auditor` (`Phase 01`)

После слияния `P1.7` Оркестратор запускает свежего не-авторского **`Phase GREEN Auditor`** (`codex/gpt-6.2-astra` в `:ro` песочнице без `.git`), который проверяет квитанции `P1.1..P1.7` и выполняет квалификационный прогон:

```bash
#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="${AIFINA_REPO_DIR:?candidate checkout required}"
MANIFEST="$REPO_DIR/crates/aifina-rs/Cargo.toml"

# 1. Wave 0 + запрещённые технологии отсутствуют
for banned in \
  crates/aifina-rs/crates/aifina-crypto-gost/src/gost_verify.rs \
  crates/aifina-rs/crates/aifina-crypto-gost/src/cades_enhancer.rs \
  crates/aifina-rs/crates/aifina-xml-xsd/src/xsd_offline_validator.rs \
  crates/aifina-rs/crates/aifina-render/src/xlsx_zip64_stream.rs; do
  [ ! -e "$REPO_DIR/$banned" ] || { echo "BANNED FILE EXISTS: $banned" >&2; exit 1; }
done
! grep -E '^\s*(serde_jcs|duckdb|gost3410)\s*=' "$MANIFEST"

# 2. Единый Rust Workspace + Thin Flutter + Thin React + Anti-Decay Gate
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" --workspace --all-targets -- -D warnings
cargo test --manifest-path "$MANIFEST" --workspace
(cd "$REPO_DIR/apps/aifina-client" && flutter analyze --fatal-infos --fatal-warnings && flutter test)
(cd "$REPO_DIR/apps/aifina-web" && npx tsc --noEmit)
"$REPO_DIR/tools/bin/aifina-gate.sh" fast
```

- **Чеклист `Phase GREEN Auditor`:**
  1. Все 7 карточек `P1.1..P1.7` закрыты кросс-провайдерными квитанциями `APPROVED` (`blocker == 0`, `major == 0`, `round3 == 0`).
  2. Wave 0 полностью закрыта (0 удалённых велосипедов, 0 `serde_jcs 0.1`/`duckdb`/`gost3410`), а golden-векторы `erp-sdk` пройдены в Rust CI.
  3. `aifina-ci canary` за `< 10 с` ловит 100% фикстур, `aifina-ctx verify-freshness` возвращает `EXIT 0`, а `tools/statutory_harness/vectors.lock.json` неизменен (`D6-2`).
  4. `tools/bin/aifina-gate.sh fast` проходит с `0` предупреждений и `0` пропущенных тестов.
