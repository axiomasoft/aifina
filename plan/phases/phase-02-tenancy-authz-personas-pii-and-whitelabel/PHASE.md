# Phase 02 — Мультиарендность `Tiered PG 19` (`aifina-store-pg`), Персоны (`aifina-authz`), `PII Vault` (`aifina-org`), `.axlic` (`aifina-licensing`) и Бухфирма (`aifina-partners`)

> **Архитектурный оверрайд ([`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md)):** Вся инфраструктура данных PG 19, онлайн-миграция между SQLite и PG, авторизация/персоны/SoD/FLS, крипто-сейф ПДн 152-ФЗ, 3-плоскостное лицензирование `.axlic` и B2B2C-конвейер бухфирмы реализуются нативно на **Rust** (`crates/aifina-rs/crates/{aifina-store-pg,aifina-authz,aifina-org,aifina-licensing,aifina-partners,aifina-api,aifina-server}`) с 0% серверного Dart и 0% runtime-зависимости от `../packages/erp-sdk`. Два тонких UI-рендерера (`apps/aifina-client` Native Flutter Desktop/Mobile и `apps/aifina-web` React 19/TS) получают только декларативные дескрипторы персон и скомпилированные DTCG `oklch` токены бренда (`0%` бизнес-логики, `0%` прямых БД). В `P2.1` выполняется финальная зачистка устаревших Dart-заглушек (`modules/*`, `packages/aifina_*`, корневой `pubspec.yaml`).

> **Код фазы:** `Phase 02` (`P2.1 .. P2.7` — `7` механических карточек)
> **Профиль релиза:** `M1 Core` и `Full GA`
> **Связанные документы:** [`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md) · [`specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md`](../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`specs/v2/04-execution-sequence-and-jit-playbook.md`](../../specs/v2/04-execution-sequence-and-jit-playbook.md) · [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](../../EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) · [`domains/06-multitenancy-whitelabel-firms-and-holding-vgo.md`](../../domains/06-multitenancy-whitelabel-firms-and-holding-vgo.md) · [`decisions/02-tenancy-access-licensing-and-whitelabel.md`](../../decisions/02-tenancy-access-licensing-and-whitelabel.md) (`ADR-009..015`) · [`specs/ddl/00-conventions-types-triggers-and-rls-templates.md`](../../specs/ddl/00-conventions-types-triggers-and-rls-templates.md) · [`specs/ddl/01-control-plane-and-sdk-baseline-tables.md`](../../specs/ddl/01-control-plane-and-sdk-baseline-tables.md) · [`specs/ddl/02-core-org-parties-pii-and-ledger-tables.md`](../../specs/ddl/02-core-org-parties-pii-and-ledger-tables.md) · [`specs/S04-access-personas-sod-and-3plane-licensing.md`](../../specs/S04-access-personas-sod-and-3plane-licensing.md).

---

## 1. Цель фазы, Входные и Выходные инварианты

### Цель фазы
Развернуть поверх толстого Rust Core и антидеградационного шасси `Phase 01` непробиваемый фундамент владения данными, криптографической изоляции и коммерциализации `AiFina 2.0` сразу для всех трёх контуров (`Cloud SaaS`, `Local Server On-Prem`, `Standalone Desktop`):
1. Двухъярусный облачный Data Plane `Tiered PostgreSQL 19.0` (`Shared Pods` на `2 500–4 000` ЮЛ/ИП и `Dedicated DBs` для холдингов) за транзакционным пулером `Yandex Odyssey 1.3+`, отделённый от 11-табличного Control Plane `aifina_cp` с бесправными ролями `NOBYPASSRLS` и защитой от шумного соседа (`Noisy Neighbor Shield`) в `crates/aifina-rs/crates/aifina-store-pg` (`sqlx 0.9`), плюс зачистка устаревших Dart-заглушек (`modules/*`, `packages/aifina_*`, корневой `pubspec.yaml`).
2. 100% кодогенерируемую парную защиту `ENABLE + FORCE ROW LEVEL SECURITY` (`axg_tenant AS RESTRICTIVE` + `axg_scope_{select,insert,update,delete} AS PERMISSIVE` + `axioma_ledger_guard`), атомарный 1-RTT пролог `TenantTx` из 8 локальных GUC (`set_config(..., true)` + `pg_advisory_xact_lock_shared` + `SET LOCAL statement_timeout`), Dual-DB генератор паритета DDL (`PG 19 <-> SQLite 3 STRICT`), `Outbox`/`cmd_receipt`, мутационный Rust-гейт `aifina-ci rls-mutation-suite` (`M01..M14`) и налоговую гигиену ст. 86 НК РФ.
3. Бесшовный переезд организаций между контурами и подами `Online ModeMigration` (`aifina-store-sqlite <-> aifina-store-pg`) с окном заморозки записи `1.5–4.0 с` (`0` простоя чтения ОСВ) и внешний крипто-анкер `RuntimeAuthority` против двойной отправки платёжек/чеков после PITR-отката или клонирования `.aifina` файла.
4. Крейт `crates/aifina-rs/crates/aifina-authz` (Уровень 1 DAG, `#![forbid(unsafe_code)]`): закон единственной активной персоны сессии (`|active_persona| == 1`, переключение `< 50 мс` по 8 каноническим бизнес-персонам), `PDP`, `Boundary-Free Payload Law`, адаптивную матрицу разделения полномочий `SOD-01..SOD-10` (`SOLO_FASTTRACK` vs `CONTROLLED_MATRIX` + 3-барьерный `ai_forbidden = true` для 9 критических привилегий) и двухногую защиту зарплатной/коммерческой тайны (`is_sensitive`, `k >= 3`, синхронный `AuditReadObligation`).
5. Шеститабличный контур `PII Vault` 152-ФЗ в `crates/aifina-rs/crates/aifina-org` (`XChaCha20-Poly1305` per-subject DEK + `ExternalRetentionKeyringPort`, событийный реестр `pii_vault_retention_hold`, слепые индексы `HMAC-SHA256`, замок `RESTRICTED_LEGAL_HOLD` под 402-ФЗ/НК РФ/125-ФЗ и неизменяемый WORM Акт об уничтожении ПДн по Приказу РКН № 179 в `PDF/A` через `Typst 0.15.1` при `0` сырых ПДн в проводках и аудите).
6. Крейт `crates/aifina-rs/crates/aifina-licensing`: единый 3-плоскостной конверт лицензий `AxiomaEntitlementEnvelope v1` (`.axlic`, `PureEdDSA Ed25519` + RFC 8785 JCS, аппаратный кворум `K = 3 из N = 5`, слоты `Tariffler`, 5 состояний `EntitlementPort`, этика `ACTIVE -> GRACE_FULL -> LEGACY_STATUTORY_COMPLETION -> EXPIRED_READ_EXPORT_ONLY` с вечным чтением и экспортом по `INV-BILL-2`).
7. Крейт `crates/aifina-rs/crates/aifina-partners`: кабинет B2B2C бухфирмы-аутсорсера (`L0 Partner Firm`), межбазовый «Радар 500 клиентов» (`p95 < 80 мс` без fan-out по подам), 4 ролевых конвейера, отзыв уволенного бухгалтера за `< 1 с` с транзитивным гашением `authz_delegation` (`0` SQL к подам), 1-клик `Client Handover` (`14d GRACE_RW`) и компилятор White-Label палитры `DTCG 2025.10 oklch`, потребляемый обоими тонкими UI-рендерерами (`apps/aifina-client` Flutter Native и `apps/aifina-web` React 19).

### Входные инварианты (Entry Criteria)
1. `Phase 01 GREEN Auditor` выдал подписанный вердикт `GREEN` на карточки `P1.1..P1.7`: Wave 0 завершена, Слой 0 (`aifina-core`, `aifina-ports`) и Слой 1 (`aifina-api`, `aifina-server`, `aifina-store-sqlite`, `aifina-launcher`, `aifina-client-bridge`, `aifina-ci`, `aifina-ctx`) проходят все тесты, `aifina-ci canary` зелёный за `< 10 с`, `aifina-ctx verify-freshness` актуален, `tools/bin/aifina-gate.sh fast` возвращает `EXIT 0`.
2. Golden-векторы `MoneyAllocation`, `CumulativeTargetPoster`, JCS (440 векторов) и Paired RLS перенесены в Rust CI (`P1.7`); runtime-зависимость от Dart `../packages/erp-sdk` равна `0`.
3. Внутри `/home/vostrikov/projects/aifina` действует строгий последовательный режим интеграции **`parallel = 1`** (`git merge --ff-only`).

### Выходные инварианты (Exit Invariants перед стартом `P3.1`)
1. **`INV-CLEAN-MONOREPO-V2`:** в репозитории удалены все устаревшие Dart-заглушки (`modules/*`, `packages/aifina_ports`, `packages/aifina_rust_bridge`, корневой `pubspec.yaml`); единственный Dart-манифест — тонкий нативный `apps/aifina-client/pubspec.yaml` (`0` бизнес-логики, `0` прямых БД, `0` Flutter Web), а `apps/aifina-web` компилируется `npx tsc --noEmit` (`strict: true`, `0 any`, строковый `MoneyDto`).
2. **`INV-RLS-PAIR-FORCE`:** 100% таблиц `tenant: true` в Data Plane создаются под владельцем `aifina_owner` (`NOLOGIN`) с `ENABLE + FORCE ROW LEVEL SECURITY`, несут ровно пару `axg_tenant AS RESTRICTIVE` + `axg_scope_{select,insert,update,delete} AS PERMISSIVE` для `axioma_app` (`NOBYPASSRLS`) и `axg_guard_tenant` + `axg_guard_scope FOR ALL` для `axioma_ledger_guard`, проходят мутационный дифф `aifina-ci rls-mutation-suite --mutations=M01..M14 --expect-killed=14` (`RLS-allow >= PDP-allow`, `0` политик вне `axg_%`) и открывают каждую транзакцию 1-RTT прологом `TenantTx` из 8 локальных GUC (`0` сессионных `SET`).
3. **`INV-MIGR-4S` & `INV-AUTH-FENCE-BEFORE-EFFECT`:** онлайн-переезд `aifina-store-sqlite <-> Shared Pod <-> Dedicated PG` (`aifina-store-pg`) удерживает запись в диапазоне `<= 4.0 с` при `0` простоя чтения и 100% совпадении потабличных инкрементальных хешей/`SHA-256` и `SUM(Dr) == SUM(Cr)`; любой PITR-откат эпохи ниже внешнего анкера (`cp_runtime_authority_ledger` / `seal.jcs` + OS Keychain) мгновенно блокирует исходящие очереди в `FENCED_RECONCILIATION_MODE`, а клонированный `.aifina` файл открывается строго в `CLONED_INSTANCE_READ_ONLY`.
4. **`INV-ACTIVE-PERSONA-1` & `INV-SENSITIVE-DUAL-LEG`:** в любой сессии `|active_persona| == 1` (переключение `< 50 мс`, `Pdp::can()` `p99 <= 2 мкс`), 9 привилегий `ai_forbidden = true` защищены 3 барьерами, правило `SOD-08` (`sod.tax_hygiene.no_batch_cross_inn_sign`) неотключаемо даже в `SOLO_FASTTRACK`, а чувствительные статьи и ФОТ (`k < 3` или целочисленное `2 * max_gross_minor > total_gross_minor`) вырезаются сразу по обеим ногам проводки с флагом `maskedSensitiveRows: true` и синхронным `authz_read_audit` (`Δ1`).
5. **`INV-PII-ZERO-LEDGER` & `INV-BILL-2`:** в таблицах `fin_*`, `tax_*`, `sys_audit_record`, `agt_*` — `0` байт сырых ПДн (`aifina-ci pii-ledger-leak-gate`); крипто-шреддинг `DEK_subject` блокируется при активном удержании 402-ФЗ/НК РФ/125-ФЗ (`RESTRICTED_LEGAL_HOLD`), а после `effective_retain_until` выпускает неизменяемый WORM Акт по Приказу РКН № 179 в `PDF/A` через `Typst 0.15.1` (хранение `>= 3 лет`); конверт `.axlic` (`K = 3/5` HW) гарантирует 100% чтение, печать и экспорт базы при истечении подписки, а установленные `.atcp` работают вечно (`INV-REGC-9`).
6. **`INV-PARTNER-REVOKE-1S` & `INV-PARTNER-HANDOVER`:** экран «Радар 500 клиентов» в `aifina_cp` отвечает за `p95 < 80 мс` (`0` SQL к подам); увольнение сотрудника бухфирмы (`staff_epoch + 1`) гасит его доступ и все выданные им транзитивные `authz_delegation` на 500 базах за `< 1 с`; односторонний 1-клик `Handover` собственника `L1` открывает `14d GRACE_FULL`, а компилятор `DTCG 2025.10 oklch` в `aifina-partners` защищает семантику красного сторно (`Hue 15..42°`, `ΔE_OK >= 0.12`) в обоих UI (`apps/aifina-client` и `apps/aifina-web`).

---

## 2. Mermaid-граф зависимостей карточек `Phase 02`

```mermaid
flowchart LR
    subgraph Upstream["Из Phase 01 (Merged)"]
        P17["P1.7 Anti-Decay CI (aifina-ci + Canary <10s + aifina-ctx + aifina-gate.sh)"]
    end

    subgraph Phase02["Phase 02: Rust Tenancy, Authz, Personas, PII Vault, .axlic & Partner Firm (parallel = 1)"]
        P21["P2.1 aifina-store-pg (sqlx 0.9) + Control Plane (11 aifina_cp), Tiered PG 19, Odyssey, Legacy Dart Cleanup"]
        P22["P2.2 TenantTx 1-RTT 8-GUC + Paired FORCE RLS + Dual-DB DDL + aifina-ci rls-mutation-suite M01..M14 & Art.86"]
        P23["P2.3 Online ModeMigration (sqlite <-> pg <=4s Cutover, 0 Read Pause) & RuntimeAuthority PITR Fence"]
        P24["P2.4 aifina-authz: Active Persona (8 Roles, <50ms), Adaptive SoD-01..10, 9 ai_forbidden, Sensitive FLS"]
        P25["P2.5 aifina-org PII Vault 152-FZ (6 Tables, XChaCha20 DEK, ExternalRetentionKeyring) & Typst RKN-179 Act"]
        P26["P2.6 aifina-licensing: .axlic 3-Plane (Ed25519+JCS, 3/5 HW), 5 States, Tariffler Slots & Grace/Read-Only"]
        P27["P2.7 aifina-partners: 500-DB Radar (<80ms), 4 Conveyors, <1s Revoke, Handover & oklch (Flutter + React 19)"]
    end

    P17 --> P21 --> P22
    P22 --> P23
    P22 --> P24
    P24 --> P25
    P24 & P25 --> P26
    P23 & P25 & P26 --> P27
    P27 --> AUDIT["Phase 02 GREEN Auditor (effort=xhigh: RLS M01..M14 + <4s Cutover + <1s Revoke + 0 PII)"]
    AUDIT --> P31["Открытие Phase 03 (P3.1 aifina-org/aifina-parties & Metadata Kernel)"]
```

---

## 3. Сводная матрица карточек `Phase 02`

P2.1 поднимает `aifina-store-pg` (`sqlx 0.9`), роли Control Plane, DDL на чистом PG 19 и зачищает устаревшие Dart-заглушки. Для P2.2 передайте схему ролей, для P2.3 — вывод tenant-теста на двух соединениях с реальным пулом Odyssey. Кандидат на переключение хранилища проверяется на повторе после разрыва. Для P2.7 Hydrogen получает принятый контракт `aifina-licensing` и отрицательный сценарий отзыва доступа.

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P2.1` | [`P2.1-control-plane-ddl-tiered-pg19-odyssey-and-roles.md`](./P2.1-control-plane-ddl-tiered-pg19-odyssey-and-roles.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P1.7` | `parallel = 1` | `M1` |
| `P2.2` | [`P2.2-paired-force-rls-5guc-prologue-and-rls-ci-diff.md`](./P2.2-paired-force-rls-5guc-prologue-and-rls-ci-diff.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-xhigh` | `codex/gpt-6.2-astra (high)` | `P2.1` | `parallel = 1` | `M1` |
| `P2.3` | [`P2.3-online-mode-migration-4s-cutover-and-authority-fence.md`](./P2.3-online-mode-migration-4s-cutover-and-authority-fence.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P2.2` | `parallel = 1` | `M1` |
| `P2.4` | [`P2.4-active-persona-8roles-adaptive-sod-and-sensitive-fls.md`](./P2.4-active-persona-8roles-adaptive-sod-and-sensitive-fls.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (medium)` | `P2.2` | `parallel = 1` | `M1` |
| `P2.5` | [`P2.5-pii-vault-152fz-crypto-shredding-and-rkn179-act.md`](./P2.5-pii-vault-152fz-crypto-shredding-and-rkn179-act.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P2.4` | `parallel = 1` | `M1` |
| `P2.6` | [`P2.6-axlic-3plane-licensing-tariffler-and-grace-readonly.md`](./P2.6-axlic-3plane-licensing-tariffler-and-grace-readonly.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P2.4, P2.5` | `parallel = 1` | `M1` |
| `P2.7` | [`P2.7-b2b2c-partner-conveyor-radar-500db-and-oklch-brand.md`](./P2.7-b2b2c-partner-conveyor-radar-500db-and-oklch-brand.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `agy/gemini-4-carbon-medium` | `P2.3, P2.5, P2.6` | `parallel = 1` | `M1` |

---

## 4. Критерий приёмки `Phase GREEN Auditor` (`Phase 02`, `effort=xhigh`)

После слияния `P2.7` Оркестратор запускает свежего не-авторского **`Phase GREEN Auditor`** с повышенным уровнем строгости **`effort=xhigh`** (`codex/gpt-6.2-astra` в `:ro` песочнице без `.git`), который проверяет квитанции `P2.1..P2.7` и выполняет квалификационный прогон:

```bash
#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="${AIFINA_REPO_DIR:?candidate checkout required}"
MANIFEST="$REPO_DIR/crates/aifina-rs/Cargo.toml"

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

# 1. Подтверждение зачистки устаревших Dart-заглушек (modules/*, packages/aifina_*, корневой pubspec.yaml)
for legacy_path in modules packages/aifina_ports packages/aifina_rust_bridge pubspec.yaml; do
  [ ! -e "$REPO_DIR/$legacy_path" ] || { echo "LEGACY DART STUB STILL EXISTS: $legacy_path" >&2; exit 1; }
done

# 2. Запрет рукописного CREATE POLICY вне генератора RLS, запрет BYPASSRLS / RS256 JWT / serde_jcs 0.1
assert_no_matches "$REPO_DIR" 'CREATE[[:space:]]+POLICY' crates/aifina-rs/crates/aifina-org crates/aifina-rs/crates/aifina-authz crates/aifina-rs/crates/aifina-licensing crates/aifina-rs/crates/aifina-partners crates/aifina-rs/crates/aifina-api apps
assert_no_matches "$REPO_DIR" '\bBYPASSRLS\b' infra crates/aifina-rs/crates
assert_no_matches "$REPO_DIR" '\bRS256\b' crates/aifina-rs/crates apps

# 3. Полная проверка Rust Workspace (fmt, clippy -D warnings, workspace tests)
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" --workspace --all-targets -- -D warnings
cargo test --manifest-path "$MANIFEST" --workspace

# 4. Мутационный гейт парного FORCE RLS (M01..M14), гейт нулевого PII в леджере и pooler_tx_lint
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- rls-mutation-suite --mutations=M01..M14 --expect-killed=14
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- pii-ledger-leak-gate
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- pooler-tx-lint

# 5. Тонкие UI-клиенты (Native Flutter + React 19 / TS)
(cd "$REPO_DIR/apps/aifina-client" && flutter analyze --fatal-infos --fatal-warnings && flutter test)
(cd "$REPO_DIR/apps/aifina-web" && npx tsc --noEmit)

# 6. Актуальность AST-слайсера aifina-ctx и сквозной прогон единого гейта монорепозитория
cargo run --manifest-path "$MANIFEST" -p aifina-ctx -- verify-freshness
"$REPO_DIR/tools/bin/aifina-gate.sh" fast
```

- **Чеклист `Phase GREEN Auditor` (`effort=xhigh`):**
  1. Все 7 карточек `P2.1..P2.7` закрыты кросс-провайдерными квитанциями `APPROVED` (`blocker == 0`, `major == 0`, `round3 == 0`), устаревшие Dart-заглушки (`modules/*`, `packages/aifina_ports`, `packages/aifina_rust_bridge`, корневой `pubspec.yaml`) удалены, а `tools/statutory_harness/vectors.lock.json` неизменен (`D6-2`).
  2. Крейт `aifina-store-pg` (`sqlx 0.9`) разворачивает все 11 таблиц Control Plane `aifina_cp` без единого кросс-базового запроса в кластер `FlexCRM`, а все роли PG 19 (включая `axioma_ledger_guard`) имеют `NOSUPERUSER NOBYPASSRLS`.
  3. Гейт `aifina-ci rls-mutation-suite --mutations=M01..M14 --expect-killed=14` убивает 14 из 14 синтетических мутаций RLS (включая одиночный `RESTRICTIVE` и одиночный `PERMISSIVE` без рамки тенанта), а `aifina-ci pii-ledger-leak-gate` подтверждает `0` сырых ПДн в проводках и аудите.
  4. Интеграционные тесты подтверждают окно `Online ModeMigration <= 4000 мс` при `0` простоя чтения между `aifina-store-sqlite` и `aifina-store-pg`, переключение активной персоны `< 50 мс` в `aifina-authz`, отзыв уволенного сотрудника бухфирмы на 500 базах `< 1000 мс` (`0` SQL к подам) в `aifina-partners`, корректный рендер `oklch` токенов в обоих тонких UI (`apps/aifina-client` и `apps/aifina-web`) и незыблемое сохранение чтения/экспорта в режимах `READ_ONLY*` конверта `.axlic` (`aifina-licensing`).
