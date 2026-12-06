# Phase 02 — Мультиарендность `Tiered PG 19`, Персоны, `PII Vault`, `.axlic` и Бухфирма

> **Код фазы:** `Phase 02` (`P2.1 .. P2.7` — `7` механических карточек)
> **Профиль релиза:** `M1 Core` и `Full GA`
> **Связанные документы:** [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](../../EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) · [`domains/06-multitenancy-whitelabel-firms-and-holding-vgo.md`](../../domains/06-multitenancy-whitelabel-firms-and-holding-vgo.md) · [`decisions/02-tenancy-access-licensing-and-whitelabel.md`](../../decisions/02-tenancy-access-licensing-and-whitelabel.md) (`ADR-009..015`) · [`specs/ddl/00-conventions-types-triggers-and-rls-templates.md`](../../specs/ddl/00-conventions-types-triggers-and-rls-templates.md) · [`specs/ddl/01-control-plane-and-sdk-baseline-tables.md`](../../specs/ddl/01-control-plane-and-sdk-baseline-tables.md) · [`specs/ddl/02-core-org-parties-pii-and-ledger-tables.md`](../../specs/ddl/02-core-org-parties-pii-and-ledger-tables.md) · [`specs/S04-access-personas-sod-and-3plane-licensing.md`](../../specs/S04-access-personas-sod-and-3plane-licensing.md).

---

## 1. Цель фазы, Входные и Выходные инварианты

### Цель фазы
Развернуть поверх монорепозитория и антидеградационного шасси `Phase 01` непробиваемый фундамент владения данными, криптографической изоляции и коммерциализации `AiFina 2.0` сразу для всех трёх контуров (`Cloud SaaS`, `Local Server On-Prem`, `Standalone Desktop`):
1. Двухъярусный облачный Data Plane `Tiered PostgreSQL 19.0` (`Shared Pods` на `2 500–4 000` ЮЛ/ИП и `Dedicated DBs` для холдингов) за транзакционным пулером `Yandex Odyssey 1.3+`, отделённый от 11-табличного Control Plane `aifina_cp` с 7 бесправными ролями `NOBYPASSRLS` и защитой от шумного соседа (`Noisy Neighbor Shield`).
2. 100% кодогенерируемую парную защиту `ENABLE + FORCE ROW LEVEL SECURITY` (`axg_tenant AS RESTRICTIVE` + `axg_scope_{select,insert,update,delete} AS PERMISSIVE`), атомарный 1-RTT пролог из 8 локальных GUC (`set_config(..., true)` + `SET LOCAL statement_timeout`), мутационный гейт `rls_mutation_suite.dart` (`M01..M14`) и налоговую гигиену ст. 86 НК РФ.
3. Бесшовный переезд организаций между контурами и подами `Online ModeMigration` с окном заморозки записи `1.5–4.0 с` (`0` простоя чтения ОСВ) и внешний крипто-анкер `RuntimeAuthority` против двойной отправки платёжек/чеков после PITR-отката или клонирования `.aifina` файла.
4. Закон единственной активной персоны сессии (`|active_persona| == 1`, переключение `< 50 мс` по 8 каноническим бизнес-персонам), адаптивную матрицу разделения полномочий `SOD-01..SOD-10` (`SOLO_FASTTRACK` vs `CONTROLLED_MATRIX` + 3-барьерный `ai_forbidden = true` для 9 критических привилегий) и двухногую защиту зарплатной/коммерческой тайны (`is_sensitive`, `k >= 3`, синхронный `AuditReadObligation`).
5. Пятитабличный контур `PII Vault` 152-ФЗ (`XChaCha20-Poly1305` per-subject DEK, слепые индексы `HMAC-SHA256`, замок `RESTRICTED_LEGAL_HOLD` под 402-ФЗ/НК РФ/125-ФЗ и неизменяемый WORM Акт об уничтожении ПДн по Приказу РКН № 179 при `0` сырых ПДн в проводках и аудите).
6. Единый 3-плоскостной конверт лицензий `AxiomaEntitlementEnvelope v1` (`.axlic`, `PureEdDSA Ed25519` + `Rfc8785Jcs`, аппаратный кворум `K = 3 из N = 5`, слоты `Tariffler`, этика `VALID -> GRACE_14D -> READ_ONLY*` с вечным чтением и экспортом по `INV-BILL-2`).
7. Кабинет B2B2C бухфирмы-аутсорсера (`L0 Partner Firm`): межбазовый «Радар 500 клиентов» (`p95 < 80 мс` без fan-out по подам), 4 ролевых конвейера, отзыв уволенного бухгалтера за `< 1 с` с транзитивным гашением `authz_delegation` (`0` SQL к подам), 1-клик `Client Handover` (`14d GRACE_RW`) и генератор White-Label палитры `DTCG 2025.10` в перцептивном пространстве `oklch`.

### Входные инварианты (Entry Criteria)
1. `Phase 01 GREEN Auditor` выдал подписанный вердикт `GREEN` на карточки `P1.1..P1.7`: `canary_lint_gate.dart --expect=17` зелёный за `< 10 с`, `tools/ctx/bin/ctx.dart verify-freshness` актуален, `aifina-gate.sh fast` возвращает `EXIT 0`.
2. Апстрим-пакеты `../packages/erp-sdk` из `P0.1..P0.4` содержат синхронный `postgres: ^3.5.19`, `sqlite3: ^3.9.0`, обновлённый `rls_compiler.dart` (пара `RESTRICTIVE + PERMISSIVE`), `MandatorySecurityRewriter`, `AuditReadObligation` и расширенные `ModeMigration` / `RuntimeAuthority`.
3. Внутри `/home/vostrikov/projects/aifina` действует строгий последовательный режим интеграции **`parallel = 1`** (`git merge --ff-only`).

### Выходные инварианты (Exit Invariants перед стартом `P3.1`)
1. **`INV-RLS-PAIR-FORCE`:** 100% таблиц `tenant: true` в Data Plane создаются под владельцем `aifina_owner` (`NOLOGIN`) с `ENABLE + FORCE ROW LEVEL SECURITY`, несут ровно пару `axg_tenant AS RESTRICTIVE` + `axg_scope_{select,insert,update,delete} AS PERMISSIVE` для `axioma_app` (`NOBYPASSRLS`), проходят мутационный дифф `M01..M14` (`RLS-allow >= PDP-allow`, `0` политик вне `axg_%`) и открывают каждую транзакцию 1-RTT прологом из 8 локальных GUC (`0` сессионных `SET`).
2. **`INV-MIGR-4S` & `INV-AUTH-FENCE-BEFORE-EFFECT`:** онлайн-переезд `SQLite <-> Shared Pod <-> Dedicated PG` удерживает запись в диапазоне `<= 4.0 с` при `0` простоя чтения и 100% совпадении потабличных `SHA-256` и `SUM(Dr) == SUM(Cr)`; любой PITR-откат эпохи ниже внешнего анкера (`cp_runtime_authority_ledger` / `seal.jcs` + OS Keychain) мгновенно блокирует исходящие очереди в `FENCED_RECONCILIATION_MODE`, а клонированный `.aifina` файл открывается строго в `CLONED_INSTANCE_READ_ONLY`.
3. **`INV-ACTIVE-PERSONA-1` & `INV-SENSITIVE-DUAL-LEG`:** в любой сессии `|active_persona| == 1` (переключение `< 50 мс`, `PDP.can()` `p99 <= 2 мкс` AOT), 9 привилегий `ai_forbidden = true` защищены 3 барьерами, правило `SOD-08` (`sod.tax_hygiene.no_batch_cross_inn_sign`) неотключаемо даже в `SOLO_FASTTRACK`, а чувствительные статьи и ФОТ (`k < 3` или `is_sensitive = true`) вырезаются сразу по обеим ногам проводки с флагом `maskedSensitiveRows: true` и синхронным `authz_read_audit` (`Δ1`).
4. **`INV-PII-ZERO-LEDGER` & `INV-BILL-2`:** в таблицах `fin_*`, `tax_*`, `sys_audit_record`, `agt_*` — `0` байт сырых ПДн; крипто-шреддинг `DEK_subject` блокируется при активном удержании 402-ФЗ/НК РФ/125-ФЗ (`RESTRICTED_LEGAL_HOLD`), а после `effective_retain_until` выпускает неизменяемый WORM Акт по Приказу РКН № 179 (хранение `>= 3 лет`); конверт `.axlic` (`K = 3/5` HW) гарантирует 100% чтение, печать и экспорт базы при истечении подписки, а установленные `.atcp` работают вечно (`INV-REGC-9`).
5. **`INV-PARTNER-REVOKE-1S` & `INV-PARTNER-HANDOVER`:** экран «Радар 500 клиентов» в `aifina_cp` отвечает за `p95 < 80 мс`; увольнение сотрудника бухфирмы (`staff_epoch + 1`) гасит его доступ и все выданные им транзитивные `authz_delegation` на 500 базах за `< 1 с` с `0` SQL к подам; односторонний 1-клик `Handover` собственника `L1` открывает `14d GRACE_RW`, а компилятор `oklch` DTCG-бренда защищает семантику красного сторно (`Hue 15..42°`, `Chroma > 0.12`).

---

## 2. Mermaid-граф зависимостей карточек `Phase 02`

```mermaid
flowchart LR
    subgraph Upstream["Из Phase 01 (Merged)"]
        P17["P1.7 Anti-Decay CI (17 AST Lints + Canary <10s + ctx)"]
    end

    subgraph Phase02["Phase 02: Tenancy, Authz, Personas, PII Vault, .axlic & Partner Firm (parallel = 1)"]
        P21["P2.1 Control Plane DDL (9 aifina_cp tables), Tiered PG 19, Odyssey & 7 Roles"]
        P22["P2.2 Paired FORCE RLS, 1-RTT 5-GUC Prologue, rls_ci_diff M1..M14 & Art.86 Hygiene"]
        P23["P2.3 Online ModeMigration (<=4s Cutover, 0 Read Pause) & RuntimeAuthority PITR Fence"]
        P24["P2.4 Active Persona (8 Roles, <50ms), Adaptive SoD-01..10, 8 ai_forbidden & Sensitive FLS"]
        P25["P2.5 152-FZ PII Vault (5 Tables, XChaCha20 DEK), 402-FZ Hold & RKN Order 179 Act"]
        P26["P2.6 .axlic 3-Plane Envelope (Ed25519+JCS, 3/5 HW), Tariffler Slots & Grace/Read-Only"]
        P27["P2.7 B2B2C Partner Firm: 500-DB Radar (<80ms), 4 Conveyors, <1s Revoke, Handover & oklch"]
    end

    P17 --> P21 --> P22
    P22 --> P23
    P22 --> P24
    P24 --> P25
    P24 & P25 --> P26
    P23 & P25 & P26 --> P27
    P27 --> AUDIT["Phase 02 GREEN Auditor (effort=xhigh: RLS M1..M14 + <4s Cutover + <1s Revoke + 0 PII)"]
    AUDIT --> P31["Открытие Phase 03 (P3.1 Metadata Kernel & Gapless Numerator)"]
```

---

## 3. Сводная матрица карточек `Phase 02`

P2.1 начинает с ролей control plane и DDL на чистом PG. Для P2.2 передайте схему ролей, для P2.3 — вывод tenant-теста на двух соединениях с реальным пулом. Кандидат на переключение хранилища проверяется на повторе после разрыва. Для P2.7 Hydrogen получает принятый контракт лицензии и отрицательный сценарий отзыва доступа.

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

# 1. Запрет рукописного CREATE POLICY в прикладных модулях и запрет RS256 JWT / BYPASSRLS
assert_no_matches "$REPO_DIR" 'CREATE[[:space:]]+POLICY' apps modules configurations
assert_no_matches "$REPO_DIR" '\bBYPASSRLS\b' infra apps modules
assert_no_matches "$REPO_DIR" '\bRS256\b' apps packages modules configurations

# 2. Мутационный гейт парного FORCE RLS (M01..M14), гейт нулевого PII в леджере и pooler_tx_lint
(cd "$REPO_DIR" && dart run tools/gates/rls_mutation_suite.dart --mutations=M01..M14 --expect-killed=14)
(cd "$REPO_DIR" && dart run tools/gates/pii_ledger_leak_gate.dart)
(cd "$REPO_DIR" && dart run tools/gates/pooler_tx_lint.dart)

# 3. Актуальность AST-слайсера и сквозной прогон единого гейта монорепозитория
(cd "$REPO_DIR" && dart run tools/ctx/bin/ctx.dart verify-freshness)
"$REPO_DIR/tools/bin/aifina-gate.sh" fast
```

- **Чеклист `Phase GREEN Auditor` (`effort=xhigh`):**
  1. Все 7 карточек `P2.1..P2.7` закрыты кросс-провайдерными квитанциями `APPROVED` (`blocker == 0`, `major == 0`, `round3 == 0`), а внешние репозитории `/home/vostrikov/projects/packages/*` и `tools/statutory_harness/vectors.lock.json` неизменны (`D6-2`).
  2. Схема `aifina_cp` разворачивает все 11 таблиц Control Plane без единого кросс-базового запроса в кластер `FlexCRM`, а все 7 ролей PG 19 имеют `NOSUPERUSER NOBYPASSRLS`.
  3. Гейт `rls_mutation_suite.dart --mutations=M01..M14 --expect-killed=14` убивает 14 из 14 синтетических мутаций RLS (включая одиночный `RESTRICTIVE` и одиночный `PERMISSIVE` без рамки тенанта), а `pii_ledger_leak_gate.dart` подтверждает `0` сырых ПДн в проводках и аудите.
  4. Интеграционные тесты подтверждают окно `Online ModeMigration <= 4000 мс` при `0` простоя чтения, переключение активной персоны `< 50 мс`, отзыв уволенного сотрудника бухфирмы на 500 базах `< 1000 мс` (`0` SQL к подам) и незыблемое сохранение чтения/экспорта в режимах `READ_ONLY*` конверта `.axlic`.
