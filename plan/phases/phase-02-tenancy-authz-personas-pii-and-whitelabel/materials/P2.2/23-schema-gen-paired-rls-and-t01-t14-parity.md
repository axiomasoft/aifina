# P2.2 · Материал #23 — `aifina-schema-gen`, 1-RTT 8-GUC пролог `TenantTx`, парный `FORCE RLS` и паритет `T01..T14` + `M01..M14`

> **Карточка задачи:** [`P2.2-paired-force-rls-5guc-prologue-and-rls-ci-diff.md`](../../P2.2-paired-force-rls-5guc-prologue-and-rls-ci-diff.md)
> **Нормативные спецификации:** [`v2/05 §3`](../../../../specs/v2/05-dual-db-sqlite3mc-offline-sync-and-vopr.md) · [`v2/01 §1, §2.2`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`DDL 00 §1, §3.2, §4, §5`](../../../../specs/ddl/00-conventions-types-triggers-and-rls-templates.md) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)
> **Назначение:** Полный механический чертёж Single-Source компилятора схемы `crates/aifina-schema-gen` (`PG 19` + `SQLite 3.54 STRICT`), 1-RTT 8-GUC пролога `TenantTx`, парных политик `ENABLE + FORCE RLS` (`axg_tenant` + `axg_scope_*` + `axg_guard_*`), точного паритета ловушек `T01..T14` (`fin_entry_seal` + `DEFERRABLE INITIALLY DEFERRED` FK) и мутационного CI-гейта `C01..C08` + `M01..M14`.

---

## 1. Карта файлов, крейтов и точных пинов

| Путь в `/home/vostrikov/projects/aifina` | Роль в `P2.2 §2 Locked Write Set` |
| --- | --- |
| `crates/aifina-rs/crates/aifina-schema-gen/Cargo.toml` | CLI + библиотека компилятора схемы (`#![forbid(unsafe_code)]`, 0 ORM, детерминированный вывод) |
| `crates/aifina-rs/crates/aifina-schema-gen/src/{lib.rs,main.rs,rls_manifest.rs,rls_compiler.rs,dual_db_ddl_generator.rs}` | Декларативный `TableSpec` -> `migrations/pg/*.sql` (PG 19 `FORCE RLS`, `aifina_owner`, `TEXT COLLATE "C"`) и `migrations/sqlite/*.sql` (`STRICT`, `T01..T14`, `fin_entry_seal`) |
| `infra/pg19/migrations/0002_8guc_initplan_helpers_and_paired_rls_installer.sql` | 8-GUC `STABLE PARALLEL SAFE` аксессоры `InitPlan`, `axioma.is_valid_iso_date`/`parse_iso_date`, `axioma.assert_write_admission`, `axioma.install_paired_force_rls` (8 параметров), `axioma.fn_worm_append_only_guard` |
| `infra/pg19/migrations/0003_sdk_baseline_tables_paired_force_rls.sql` | Кодогенерируемая накатка парного `FORCE RLS` и `WORM` на все тенантные таблицы ядра (`DDL 01 §2.2` + `core_organization`) |
| `crates/aifina-rs/crates/aifina-store-pg/src/tenant_tx.rs` | `TenantTx` (1-RTT пролог 8 локальных GUC + `pg_advisory_xact_lock_shared` + `SET LOCAL statement_timeout <= 15000ms`), `t07_safe_chunk_rows(cols)` |
| `crates/aifina-rs/crates/aifina-api/src/tenancy/tax_hygiene_art86_guard.rs` | `TaxHygieneArt86Guard`: неотключаемый `SOD-08` (запрет кросс-ИНН пакета), МЧД 003 шлюз `L0`, `ClientDirectEgressPolicy` |
| `crates/aifina-rs/crates/aifina-api/src/middleware/pdp_and_rls_prologue.rs` | Сквозная проводка `TenantTx` и `TaxHygieneArt86Guard` в шаг 5 Tower-конвейера `Axum 0.8` |
| `crates/aifina-rs/crates/aifina-ci/src/rls_mutation_suite.rs` | Статический аудит `C01..C08` + 14 мутантов `M01..M14` в `SAVEPOINT` (`--expect-killed=14`, `EXIT 13`) |
| `crates/aifina-rs/crates/aifina-store-pg/tests/paired_force_rls_and_8guc_isolation.rs` | Сквозной 64-поточный HTTP + `TenantTx` тест изоляции + `EXPLAIN (FORMAT JSON)` `InitPlan` |
| `crates/aifina-rs/crates/aifina-api/tests/rls_mutations_m01_m14_and_art86_e2e.rs` | E2E тест всех 14 мутаций `M01..M14` и барьера ст. 86 НК РФ (`HTTP 403`) |

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1. Single-Source Schema Compiler (`crates/aifina-schema-gen`)

```rust
// crates/aifina-rs/crates/aifina-schema-gen/src/dual_db_ddl_generator.rs
#![forbid(unsafe_code)]

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogicalType {
    PrefixedUlid,    // PG: TEXT COLLATE "C" | SQLite STRICT: TEXT COLLATE BINARY + CHECK (length BETWEEN 30 AND 31)
    MoneyMinorI64,   // PG: BIGINT           | SQLite STRICT: INTEGER (0 REAL/FLOAT)
    QtyMicroI64,     // PG: BIGINT           | SQLite STRICT: INTEGER (10^6)
    QtyScaled11,     // PG: NUMERIC(28, 0)   | SQLite STRICT: TEXT (^-?(0|[1-9][0-9]{0,27})$)
    BusinessDate,    // PG: TEXT COLLATE "C" CHECK (axioma.is_valid_iso_date(col)) | SQLite: TEXT CHECK (length=10 AND date(col,'+0 days') IS col)
    UnixEpochMsI64,  // PG: BIGINT           | SQLite STRICT: INTEGER
    BoolFlag,        // PG: BOOLEAN          | SQLite STRICT: INTEGER CHECK (col IN (0, 1))
    SignedJcsText,   // PG: TEXT COLLATE "C" CHECK (col::jsonb IS NOT NULL) | SQLite: TEXT CHECK (json_valid(col) = 1)
    SearchableJson,  // PG: JSONB            | SQLite STRICT: TEXT CHECK (json_valid(col) = 1)
    // ВНИМАНИЕ: json_valid(col, 8) проверяет строгий бинарный JSONB-BLOB и для TEXT ВСЕГДА = 0 (каждый INSERT падает)!
    // Флаг по умолчанию (1) = строгий RFC 8259 текст — строго как в DDL 00 §1.1 / 0004.sql.
    CanonicalText,   // PG: TEXT COLLATE "C" | SQLite STRICT: TEXT COLLATE BINARY
    DigestBlob,      // PG: BYTEA            | SQLite STRICT: BLOB
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutabilityPolicy {
    /// Абсолютный WORM: BEFORE UPDATE/DELETE (+ BEFORE TRUNCATE в PG 19)
    AppendOnlyWorm,
    /// Шапка проводки с отложенным FK -> fin_entry_seal DEFERRABLE INITIALLY DEFERRED (T12)
    LedgerSealedHeader,
    /// Битемпоральный срез [valid_from, valid_to): только NULL -> (superseded_by_id, superseded_at)
    TemporalSupersedeOnly {
        scope_key_col: &'static str,
        valid_from_col: &'static str,
        valid_to_col: &'static str,
    },
    /// Обычная тенантная таблица (например, черновики DRAFT / справочники)
    MutableTenant { allow_delete: bool },
}

#[derive(Debug, Clone, Copy)]
pub struct RlsConfig {
    pub tenant_scoped: bool,
    pub org_column: &'static str,           // 'org_id' (или 'id' для core_organization)
    pub direction_column: Option<&'static str>,
    pub sensitive_column: Option<&'static str>,
    pub allow_in_sandbox: bool,             // TRUE только для cst_record
    /// Глобально-тенантные справочники с nullable org_id (authz_role, authz_policy, authz_sod_rule, ext_field_def):
    /// чтение `org_id IS NULL OR org_id = current_org_id()`, запись строго в свой `org_id IS NOT NULL`.
    /// Без этого флага ветка `tenant_scoped = false` выдала бы GRANT SELECT без RLS -> межтенантная утечка org-строк!
    pub shared_nullable_org: bool,
}

#[derive(Debug, Clone)]
pub struct ColumnSpec {
    pub name: &'static str,
    pub ty: LogicalType,
    pub nullable: bool,
    pub extra_check: Option<&'static str>,
}

#[derive(Debug, Clone)]
pub struct TableSpec {
    pub schema: &'static str, // "public"
    pub name: &'static str,
    pub columns: Vec<ColumnSpec>,
    pub primary_key: Vec<&'static str>,
    pub mutability: MutabilityPolicy,
    pub rls: RlsConfig,
}

pub struct DualDbDdlCompiler;

impl DualDbDdlCompiler {
    pub fn compile_pg19(t: &TableSpec) -> String {
        let mut out = format!("CREATE TABLE {}.{} (\n", t.schema, t.name);
        for c in &t.columns {
            let (ty_sql, auto_chk) = match c.ty {
                LogicalType::PrefixedUlid => (
                    r#"TEXT COLLATE "C""#,
                    Some(format!(
                        "{} ~ '^[a-z]{{3,4}}_[0-7][0-9A-HJKMNP-TV-Z]{{25}}$'",
                        c.name
                    )),
                ),
                LogicalType::MoneyMinorI64 | LogicalType::QtyMicroI64 | LogicalType::UnixEpochMsI64 => {
                    ("BIGINT", None)
                }
                LogicalType::QtyScaled11 => ("NUMERIC(28, 0)", None),
                LogicalType::BusinessDate => (
                    r#"TEXT COLLATE "C""#,
                    Some(format!("axioma.is_valid_iso_date({})", c.name)),
                ),
                LogicalType::BoolFlag => ("BOOLEAN", None),
                LogicalType::SignedJcsText => (
                    r#"TEXT COLLATE "C""#,
                    Some(format!("({}::jsonb IS NOT NULL)", c.name)),
                ),
                LogicalType::SearchableJson => ("JSONB", None),
                LogicalType::CanonicalText => (r#"TEXT COLLATE "C""#, None),
                LogicalType::DigestBlob => ("BYTEA", None),
            };
            let null_sql = if c.nullable { "" } else { " NOT NULL" };
            let mut checks = Vec::new();
            if let Some(ch) = auto_chk {
                if c.nullable {
                    checks.push(format!("({} IS NULL OR ({ch}))", c.name));
                } else {
                    checks.push(ch);
                }
            }
            if let Some(ex) = c.extra_check {
                checks.push(ex.to_owned());
            }
            let chk_sql = if checks.is_empty() {
                String::new()
            } else {
                format!(" CHECK ({})", checks.join(" AND "))
            };
            out.push_str(&format!("    {} {}{}{},\n", c.name, ty_sql, null_sql, chk_sql));
        }

        out.push_str(&format!("    PRIMARY KEY ({})", t.primary_key.join(", ")));

        if let MutabilityPolicy::LedgerSealedHeader = t.mutability {
            out.push_str(
                ",\n    CONSTRAINT fk_fin_entry_seal FOREIGN KEY (org_id, seal_entry_id) \
                 REFERENCES public.fin_entry_seal (org_id, entry_id) DEFERRABLE INITIALLY DEFERRED",
            );
        }
        if let MutabilityPolicy::TemporalSupersedeOnly {
            scope_key_col,
            valid_from_col,
            valid_to_col,
        } = t.mutability
        {
            out.push_str(&format!(
                ",\n    CHECK ((superseded_by_id IS NULL) = (superseded_at IS NULL)),\
                 \n    FOREIGN KEY (org_id, superseded_by_id) REFERENCES {s}.{n} (org_id, id) DEFERRABLE INITIALLY DEFERRED,\
                 \n    CONSTRAINT excl_{n}_active_slice EXCLUDE USING gist (\
                 org_id WITH =, {sk} WITH =, \
                 daterange(axioma.parse_iso_date({vf}), axioma.parse_iso_date({vt}), '[)') WITH &&) \
                 WHERE (superseded_by_id IS NULL)",
                s = t.schema,
                n = t.name,
                sk = scope_key_col,
                vf = valid_from_col,
                vt = valid_to_col,
            ));
        }
        out.push_str("\n);\n");

        // Владелец + парный ENABLE + FORCE RLS строго через процедуру axioma.install_paired_force_rls (0 ручных CREATE POLICY!)
        if t.rls.shared_nullable_org {
            // Единственная кодогенерируемая (rls_compiler.rs, префикс axg_%) пара для nullable org_id; C01..C08/M01..M05 применимы.
            let s = t.schema;
            let n = t.name;
            let own = "(SELECT axioma.current_org_id())";
            let actor = "(SELECT axioma.current_actor_id()) IS NOT NULL";
            let writer = "COALESCE((SELECT axioma.current_active_persona()), '') <> 'external_auditor' \
                          AND NOT (SELECT axioma.is_sandbox())";
            out.push_str(&format!(
                "ALTER TABLE {s}.{n} OWNER TO aifina_owner;\n\
                 REVOKE ALL ON TABLE {s}.{n} FROM PUBLIC, axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;\n\
                 GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE {s}.{n} TO axioma_app;\n\
                 GRANT SELECT ON TABLE {s}.{n} TO axioma_ledger_guard;\n\
                 ALTER TABLE {s}.{n} ENABLE ROW LEVEL SECURITY;\n\
                 ALTER TABLE {s}.{n} FORCE ROW LEVEL SECURITY;\n\
                 CREATE POLICY axg_tenant ON {s}.{n} AS RESTRICTIVE FOR ALL TO axioma_app \
                 USING (org_id IS NULL OR org_id = {own}) WITH CHECK (org_id IS NOT NULL AND org_id = {own});\n\
                 CREATE POLICY axg_scope_select ON {s}.{n} AS PERMISSIVE FOR SELECT TO axioma_app USING ({actor});\n\
                 CREATE POLICY axg_scope_insert ON {s}.{n} AS PERMISSIVE FOR INSERT TO axioma_app \
                 WITH CHECK ({actor} AND {writer});\n\
                 CREATE POLICY axg_scope_update ON {s}.{n} AS PERMISSIVE FOR UPDATE TO axioma_app \
                 USING ({actor} AND {writer} AND org_id IS NOT NULL) WITH CHECK ({actor} AND {writer} AND org_id IS NOT NULL);\n\
                 CREATE POLICY axg_scope_delete ON {s}.{n} AS PERMISSIVE FOR DELETE TO axioma_app \
                 USING ({actor} AND {writer} AND org_id IS NOT NULL);\n\
                 CREATE POLICY axg_guard_tenant ON {s}.{n} AS RESTRICTIVE FOR ALL TO axioma_ledger_guard \
                 USING (org_id IS NULL OR org_id = {own}) WITH CHECK (org_id = {own});\n\
                 CREATE POLICY axg_guard_scope ON {s}.{n} AS PERMISSIVE FOR ALL TO axioma_ledger_guard \
                 USING ({own} IS NOT NULL) WITH CHECK (org_id = {own});\n"
            ));
        } else if t.rls.tenant_scoped {
            let worm = matches!(
                t.mutability,
                MutabilityPolicy::AppendOnlyWorm | MutabilityPolicy::LedgerSealedHeader
            );
            let allow_del = matches!(t.mutability, MutabilityPolicy::MutableTenant { allow_delete: true });
            let dir_arg = t
                .rls
                .direction_column
                .map_or("NULL".to_string(), |c| format!("'{c}'"));
            let sens_arg = t
                .rls
                .sensitive_column
                .map_or("NULL".to_string(), |c| format!("'{c}'"));
            out.push_str(&format!(
                "CALL axioma.install_paired_force_rls('{}', '{}', '{}', {}, {}, {}, {}, {});\n",
                t.schema, t.name, t.rls.org_column, dir_arg, sens_arg, worm, allow_del, t.rls.allow_in_sandbox
            ));
        } else {
            out.push_str(&format!(
                "ALTER TABLE {s}.{n} OWNER TO aifina_owner;\n\
                 REVOKE ALL ON TABLE {s}.{n} FROM PUBLIC, axioma_app, axioma_ledger_guard;\n\
                 GRANT SELECT ON TABLE {s}.{n} TO axioma_app, axioma_ledger_guard;\n",
                s = t.schema,
                n = t.name
            ));
        }

        // WORM / Supersede триггеры PG 19 (включая BEFORE TRUNCATE FOR EACH STATEMENT!)
        match t.mutability {
            MutabilityPolicy::AppendOnlyWorm | MutabilityPolicy::LedgerSealedHeader => {
                out.push_str(&format!(
                    "CREATE TRIGGER trg_worm_{n} BEFORE UPDATE OR DELETE ON {s}.{n} \
                     FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();\n\
                     CREATE TRIGGER trg_worm_{n}_trunc BEFORE TRUNCATE ON {s}.{n} \
                     FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();\n",
                    s = t.schema,
                    n = t.name
                ));
            }
            MutabilityPolicy::TemporalSupersedeOnly { .. } => {
                out.push_str(&format!(
                    "CREATE TRIGGER trg_{n}_supersede_only BEFORE UPDATE ON {s}.{n} \
                     FOR EACH ROW EXECUTE FUNCTION axioma.fn_enforce_temporal_supersede_only();\n\
                     CREATE TRIGGER trg_worm_{n}_del BEFORE DELETE ON {s}.{n} \
                     FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();\n\
                     CREATE TRIGGER trg_worm_{n}_trunc BEFORE TRUNCATE ON {s}.{n} \
                     FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();\n",
                    s = t.schema,
                    n = t.name
                ));
            }
            MutabilityPolicy::MutableTenant { .. } => {
                out.push_str(&format!(
                    "CREATE TRIGGER trg_worm_{n}_trunc BEFORE TRUNCATE ON {s}.{n} \
                     FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();\n",
                    s = t.schema,
                    n = t.name
                ));
            }
        }
        out
    }

    pub fn compile_sqlite_strict(t: &TableSpec) -> String {
        let mut out = format!("CREATE TABLE {} (\n", t.name);
        for c in &t.columns {
            let (ty_sql, collate_sql, auto_chk) = match c.ty {
                LogicalType::PrefixedUlid => (
                    "TEXT",
                    " COLLATE BINARY",
                    Some(format!("length({}) BETWEEN 30 AND 31", c.name)),
                ),
                LogicalType::MoneyMinorI64 | LogicalType::QtyMicroI64 | LogicalType::UnixEpochMsI64 => {
                    ("INTEGER", "", None)
                }
                LogicalType::QtyScaled11 => ("TEXT", " COLLATE BINARY", None),
                LogicalType::BusinessDate => (
                    "TEXT",
                    " COLLATE BINARY",
                    Some(format!(
                        "length({0}) = 10 AND date({0}, '+0 days') IS {0}",
                        c.name
                    )),
                ),
                LogicalType::BoolFlag => ("INTEGER", "", Some(format!("{} IN (0, 1)", c.name))),
                LogicalType::SignedJcsText | LogicalType::SearchableJson => (
                    "TEXT",
                    "",
                    Some(format!("json_valid({}) = 1", c.name)),
                ),
                LogicalType::CanonicalText => ("TEXT", " COLLATE BINARY", None),
                LogicalType::DigestBlob => ("BLOB", "", None),
            };
            let null_sql = if c.nullable { "" } else { " NOT NULL" };
            let mut checks = Vec::new();
            if let Some(ch) = auto_chk {
                if c.nullable {
                    checks.push(format!("({} IS NULL OR ({ch}))", c.name));
                } else {
                    checks.push(ch);
                }
            }
            if let Some(ex) = c.extra_check {
                checks.push(ex.to_owned());
            }
            let chk_sql = if checks.is_empty() {
                String::new()
            } else {
                format!(" CHECK ({})", checks.join(" AND "))
            };
            out.push_str(&format!(
                "    {} {}{}{}{},\n",
                c.name, ty_sql, null_sql, collate_sql, chk_sql
            ));
        }
        out.push_str(&format!("    PRIMARY KEY ({})", t.primary_key.join(", ")));

        if let MutabilityPolicy::LedgerSealedHeader = t.mutability {
            out.push_str(
                ",\n    FOREIGN KEY (org_id, seal_entry_id) \
                 REFERENCES fin_entry_seal (org_id, entry_id) DEFERRABLE INITIALLY DEFERRED",
            );
        }
        if let MutabilityPolicy::TemporalSupersedeOnly { .. } = t.mutability {
            out.push_str(&format!(
                ",\n    CHECK ((superseded_by_id IS NULL) = (superseded_at IS NULL)),\
                 \n    FOREIGN KEY (org_id, superseded_by_id) REFERENCES {} (org_id, id) DEFERRABLE INITIALLY DEFERRED",
                t.name
            ));
        }
        out.push_str("\n) STRICT;\n");

        // Паритетные триггеры SQLite 3.54 STRICT (DDL 00 §5.3–5.4)
        match t.mutability {
            MutabilityPolicy::AppendOnlyWorm | MutabilityPolicy::LedgerSealedHeader => {
                out.push_str(&format!(
                    "CREATE TRIGGER trg_sqlite_worm_{n}_upd BEFORE UPDATE ON {n} \
                     BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;\n\
                     CREATE TRIGGER trg_sqlite_worm_{n}_del BEFORE DELETE ON {n} \
                     BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;\n",
                    n = t.name
                ));
            }
            MutabilityPolicy::TemporalSupersedeOnly {
                scope_key_col,
                valid_from_col,
                valid_to_col,
            } => {
                // Полноколонный *_supersede_only: обходит 100% колонок кроме superseded_by_id и superseded_at!
                let col_guards: Vec<String> = t
                    .columns
                    .iter()
                    .filter(|c| c.name != "superseded_by_id" && c.name != "superseded_at")
                    .map(|c| format!("NEW.{0} IS NOT OLD.{0}", c.name))
                    .collect();
                out.push_str(&format!(
                    "CREATE TRIGGER trg_sqlite_{n}_no_overlap BEFORE INSERT ON {n} FOR EACH ROW \
                     WHEN NEW.superseded_by_id IS NULL BEGIN \
                       SELECT CASE WHEN EXISTS (\
                         SELECT 1 FROM {n} e \
                         WHERE e.org_id = NEW.org_id AND e.{sk} = NEW.{sk} AND e.superseded_by_id IS NULL \
                           AND (e.{vt} IS NULL OR NEW.{vf} < e.{vt}) \
                           AND (NEW.{vt} IS NULL OR e.{vf} < NEW.{vt})\
                       ) THEN RAISE(ABORT, 'ERR_TEMPORAL_OVERLAP: 23P01') END; END;\n\
                     CREATE TRIGGER trg_sqlite_{n}_supersede_only BEFORE UPDATE ON {n} FOR EACH ROW \
                     WHEN OLD.superseded_by_id IS NOT NULL OR NEW.superseded_by_id IS NULL \
                       OR NEW.superseded_at IS NULL OR {guards} \
                     BEGIN SELECT RAISE(ABORT, 'ERR_TEMPORAL_UPDATE_FORBIDDEN'); END;\n\
                     CREATE TRIGGER trg_sqlite_worm_{n}_del BEFORE DELETE ON {n} \
                     BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;\n",
                    n = t.name,
                    sk = scope_key_col,
                    vf = valid_from_col,
                    vt = valid_to_col,
                    guards = col_guards.join(" OR "),
                ));
            }
            MutabilityPolicy::MutableTenant { .. } => {}
        }
        out
    }
}
```

> **Инварианты генератора (иначе DDL/DML падает в рантайме):** (1) `TemporalSupersedeOnly` и `LedgerSealedHeader` требуют родительский ключ `PRIMARY KEY (org_id, id)` / `fin_entry_seal PRIMARY KEY (org_id, entry_id)` — композитный FK на одиночный `PRIMARY KEY (id)` даёт `42830` в PG и `foreign key mismatch` в SQLite; `compile_*` обязан `panic!`/`Err` при нарушении. (2) `EXCLUDE ... WITH &&` в PG немедленный (не `DEFERRABLE`): supersede-транзакция сначала `UPDATE` старой версии (`superseded_by_id = :new_id`, self-FK отложен), затем `INSERT` новой — в обратном порядке `23P01` в PG и `ERR_TEMPORAL_OVERLAP` в SQLite. (3) `btree_gist` уже установлен в схеме `ext` (`DDL 00 §3.1`), повторно не создавать.

### 2.2. 1-RTT 8-GUC пролог `TenantTx` (`crates/aifina-store-pg/src/tenant_tx.rs`)

```rust
// crates/aifina-rs/crates/aifina-store-pg/src/tenant_tx.rs
#![forbid(unsafe_code)]

use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use crate::pool_factory::PgStoreError;

pub const MAX_OLTP_STATEMENT_TIMEOUT_MS: u32 = 15_000;

#[derive(Debug, Clone)]
pub struct TenantTxPrologue {
    pub tenant_id: String,             // ten_01J...
    pub org_id: String,                // org_01J...
    pub actor_id: String,              // usr_01J...
    pub active_persona: String,        // builtin.owner | lead_accountant | external_auditor | ...
    pub visible_direction_ids: String, // "*" или CSV ULID
    pub read_sensitive: bool,
    pub sandbox: bool,
    pub placement_epoch: i64,          // >= 1
    pub is_write: bool,
    pub statement_timeout_ms: u32,     // зажимается <= 15_000 ms
}

impl TenantTxPrologue {
    pub fn validate(&self) -> Result<(), PgStoreError> {
        // Строго ^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$ (первый символ ULID <= '7', иначе переполнение 48-бит timestamp)
        let is_prefixed_ulid = |s: &str, prefix: &str| -> bool {
            let Some(body) = s.strip_prefix(prefix) else { return false };
            body.len() == 26
                && matches!(body.as_bytes()[0], b'0'..=b'7')
                && body
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'H' | b'J'..=b'K' | b'M'..=b'N' | b'P'..=b'T' | b'V'..=b'Z'))
        };
        if !is_prefixed_ulid(&self.tenant_id, "ten_")
            || !is_prefixed_ulid(&self.org_id, "org_")
            || !is_prefixed_ulid(&self.actor_id, "usr_")
            || self.active_persona.is_empty()
            || self.placement_epoch < 1
        {
            return Err(PgStoreError::InvalidPrologue(
                "invalid PrefixedUlid / active_persona / placement_epoch".into(),
            ));
        }
        Ok(())
    }
}

pub struct TenantTx {
    prologue: TenantTxPrologue,
    tx: Transaction<'static, Postgres>,
}

impl TenantTx {
    /// Строго 1-RTT пролог транзакции (DDL 00 §3.2, P2.2 §3):
    /// 8 локальных set_config(..., true) + pg_advisory_xact_lock_shared на пишущих транзакциях
    /// + SET LOCAL statement_timeout (<= 15000ms) в одном round-trip.
    pub async fn begin(pool: &PgPool, prologue: TenantTxPrologue) -> Result<Self, PgStoreError> {
        prologue.validate()?;
        let capped_timeout_ms = prologue.statement_timeout_ms.clamp(100, MAX_OLTP_STATEMENT_TIMEOUT_MS);

        let mut tx = if prologue.is_write {
            pool.begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))?
        } else {
            pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))?
        };

        // 1-RTT параметризованный SELECT: 0 SQL-интерполяции, 0 session-level SET (только is_local = true!).
        // Нумерация $1..$9 тождественна DDL 00 §3.2 и чек-листу P2.2 §6 ($2 = org_id в ключе замка); $10 = statement_timeout
        // (эквивалент SET LOCAL в том же RTT; действует со СЛЕДУЮЩЕГО оператора — ожидание замка ограничено ролевым 5s).
        // ЗАПРЕЩЕНО вызывать axioma.assert_write_admission в этом же операторе: его снимок READ COMMITTED взят ДО
        // ожидания shared-замка и не увидит DRAINING_FREEZE, закоммиченный оркестратором cutover (P2.3) -> потерянная запись.
        // Допуск проверяется statement-level триггером на первом пишущем операторе (свежий снимок, P2.3 §3.1).
        sqlx::query(
            "SELECT \
                set_config('statement_timeout',            $10, true), \
                set_config('axioma.tenant_id',             $1, true), \
                set_config('axioma.org_id',                $2, true), \
                set_config('axioma.actor_id',              $3, true), \
                set_config('axioma.active_persona',        $4, true), \
                set_config('axioma.visible_direction_ids', $5, true), \
                set_config('axioma.read_sensitive',        $6, true), \
                set_config('axioma.sandbox',               $7, true), \
                set_config('axioma.placement_epoch',       $8, true), \
                CASE WHEN $9::boolean THEN pg_advisory_xact_lock_shared(hashtextextended('org:' || $2, 0)) END;",
        )
        .bind(&prologue.tenant_id)
        .bind(&prologue.org_id)
        .bind(&prologue.actor_id)
        .bind(&prologue.active_persona)
        .bind(&prologue.visible_direction_ids)
        .bind(if prologue.read_sensitive { "true" } else { "false" })
        .bind(if prologue.sandbox { "true" } else { "false" })
        .bind(prologue.placement_epoch.to_string())
        .bind(prologue.is_write)
        .bind(format!("{capped_timeout_ms}ms"))
        .execute(&mut *tx)
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;

        Ok(Self { prologue, tx })
    }

    pub fn conn(&mut self) -> &mut PgConnection {
        &mut *self.tx
    }

    pub fn prologue(&self) -> &TenantTxPrologue {
        &self.prologue
    }

    pub async fn commit(self) -> Result<(), PgStoreError> {
        self.tx
            .commit()
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))
    }

    pub async fn rollback(self) -> Result<(), PgStoreError> {
        self.tx
            .rollback()
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))
    }
}
```

### 2.3. Парный `ENABLE + FORCE RLS` и 2-ролевая физика (`axioma_app` vs `axioma_ledger_guard`)

Булева формула PostgreSQL: `ROW_VISIBLE = (P_1 OR ... OR P_m) AND (R_1 AND ... AND R_k)`.

1. **Контур `axioma_app` (`axg_tenant` + `axg_scope_{select,insert,update,delete}`):**
   - `axg_tenant AS RESTRICTIVE FOR ALL TO axioma_app`: `USING (org_id = (SELECT axioma.current_org_id())) WITH CHECK (org_id = (SELECT axioma.current_org_id()))`.
   - `axg_scope_select AS PERMISSIVE FOR SELECT`: `(SELECT axioma.current_actor_id()) IS NOT NULL AND <dir_initplan> AND <sens_predicate>`.
   - `axg_scope_insert` / `axg_scope_update`: добавляют `COALESCE((SELECT axioma.current_active_persona()), '') <> 'external_auditor'`, `NOT (SELECT axioma.is_sandbox())` (если `p_allow_in_sandbox = FALSE`) и **вертикально-симметричный** `<sens_predicate> = (NOT is_sensitive OR (SELECT axioma.can_read_sensitive()))` (нельзя вслепую вставить `is_sensitive = TRUE` или зондировать скрытые ULID!).
   - Индексный `InitPlan` для направлений ЦФО: `(%I IS NULL OR (SELECT axioma.scope_all_directions()) OR %I = ANY ((SELECT axioma.visible_direction_ids())::TEXT[]))`.
2. **Контур `axioma_ledger_guard` (`axg_guard_tenant` + `axg_guard_scope` — СТРОГО `FOR ALL`!):**
   - Триггеры `SECURITY DEFINER SET search_path = pg_catalog` (`fn_enforce_entry_period_lock`, `fn_enforce_journal_entry_dual_balance`, `fn_enforce_red_storno_ceiling_i3`, `assert_write_admission`) исполняются от `axioma_ledger_guard` (`NOLOGIN NOBYPASSRLS`) и делают `SELECT ... FOR SHARE` на `fin_period_lock`/`tax_period_lock` и `INSERT ... ON CONFLICT DO UPDATE` на `fin_storno_ceiling`.
   - В PostgreSQL `SELECT ... FOR SHARE` проверяет RLS политики **одновременно для `SELECT` и `UPDATE`**. Если бы `axg_guard_scope` была `FOR SELECT` вместо `FOR ALL`, то `SELECT ... FOR SHARE` молча возвращал бы `0` строк (**fail-open в закрытый период!** — ловится мутантом `M13`).

### 2.4. Точная матрица паритета `T01..T14` (`PG 19 === SQLite 3.54 STRICT`)

| Код | Ловушка (`DDL 00 §1.2`) | Реализация в PostgreSQL 19 (`aifina-store-pg`) | Паритет в SQLite 3.54 (`aifina-store-sqlite`) |
| --- | --- | --- | --- |
| `T01` | Strict Affinity / типы | Строгие типы PG (`BIGINT`, `BOOLEAN`, `TEXT COLLATE "C"`) | Все таблицы `) STRICT;` (`SQLITE_CONSTRAINT_DATATYPE = 3091`, 0 тихой конверсии в `REAL`) |
| `T02` | Int64 Sum Overflow | `BIGINT` + `CHECK (BETWEEN -999999999999999 AND 999999999999999)` + `line_no BETWEEN 1 AND 9000` | `INTEGER` в `STRICT` + идентичные `CHECK` (`9000 * 10^15 < 2^63 - 1`); пропорции в Rust `i128` |
| `T03` | Negative Div / Mod | 0 деления денег в SQL; расчёт в `aifina-core` (`RationalRate` + явный `RoundingMode`) | Тождественно (вся арифметика в Rust `aifina-core`) |
| `T04` | Cyrillic & ULID Collation | `TEXT COLLATE "C"` на всех `PrefixedUlid`, кодах счетов, КБК + `name_sort_key` | `TEXT COLLATE BINARY` (побайтовый порядок идентичен `COLLATE "C"`) |
| `T05` | NULL Ordering & Tie-Break | Явные `NULLS FIRST`/`NULLS LAST` + обязательный `, id ASC` в `ORDER BY` | Тождественные `NULLS FIRST`/`NULLS LAST` + `, id ASC` (поддержано в SQLite 3.30+) |
| `T06` | JSON1 vs JSONB | Подписываемые JCS — `TEXT COLLATE "C"`; поисковые мешки — `JSONB` (`lz4` + GIN) | `TEXT CHECK (json_valid(col) = 1)` (строгий RFC 8259; флаг `8` = бинарный JSONB-BLOB, для `TEXT` всегда `0` — запрещён) |
| `T07` | Bind Placeholders & Limits | `$1..$N`, протокольный потолок `65 535`; `t07_safe_chunk_rows(cols)` `<= 500` строк / `<= 16 000` пар. | `?1..?N`, `SQLITE_MAX_VARIABLE_NUMBER = 32 766`; единый `t07_safe_chunk_rows(cols)` |
| `T08` | Locking Semantics | `pg_advisory_xact_lock_shared('org:' || org_id)` + строковые `FOR SHARE` / `fin_storno_ceiling` | `BEGIN IMMEDIATE` + `busy_timeout = 5000` + сериализованный writer-канал (`0` ошибок `517`) |
| `T09` | Calendar `BusinessDate` | `TEXT COLLATE "C" CHECK (axioma.is_valid_iso_date(col))` (`IMMUTABLE STRICT`) | `TEXT CHECK (length(col)=10 AND date(col,'+0 days') IS col)` (0 `.toUtc()`) |
| `T10` | Partial Unique Indexes | `CREATE UNIQUE INDEX ... WHERE superseded_by_id IS NULL` (`NULLS NOT DISTINCT` при нужде) | Идентичный `CREATE UNIQUE INDEX ... WHERE superseded_by_id IS NULL` (и пара частичных для `NULL`) |
| `T11` | Temporal Non-Overlap | Без-сентинельный `EXCLUDE USING gist (org_id WITH =, key WITH =, daterange(axioma.parse_iso_date(valid_from), axioma.parse_iso_date(valid_to), '[)') WITH &&) WHERE (superseded_by_id IS NULL)` | `BEFORE INSERT` триггер `(e.valid_to IS NULL OR NEW.valid_from < e.valid_to) AND (NEW.valid_to IS NULL OR e.valid_from < NEW.valid_to)` + полноколонный `*_supersede_only` |
| `T12` | Deferred Balance Triggers | `fin_entry_seal` + `FOREIGN KEY (org_id, seal_entry_id) REFERENCES fin_entry_seal (org_id, entry_id) DEFERRABLE INITIALLY DEFERRED` + `fn_enforce_journal_entry_dual_balance` + O(1) `fin_storno_ceiling` | Идентичный `DEFERRABLE INITIALLY DEFERRED` FK к `fin_entry_seal` + `BEFORE INSERT ON fin_entry_seal` триггер баланса `I1a/I1b` + запрет дозаписи строк после печати (`trg_sqlite_fin_line_no_post_after_seal`) |
| `T13` | Transaction Pooling | Только `set_config(..., true)` за 1 RTT, Odyssey `pool "transaction"`, `pool_discard no`, `pool_rollback yes`, `pool_cancel yes`, `pool_reserve_prepared_statement yes` (строго `DDL 00 §3.3`), `pooler-tx-lint` | Изолированный writer, откат в `Drop`, `temp_store = MEMORY` |
| `T14` | Idempotent Upsert under RLS | PG 19 `INSERT ... ON CONFLICT (org_id, idempotency_key) DO SELECT FOR UPDATE RETURNING *, (OLD.idempotency_key IS NULL) AS is_new` | Внутри `BEGIN IMMEDIATE`: `INSERT ... ON CONFLICT DO NOTHING` + `SELECT` |

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1. Матрица статического аудита `C01..C08` и 14 мутантов `M01..M14` (`aifina-ci rls-mutation-suite`)

- **Статические инварианты `C01..C08`:** `C01` владелец `aifina_owner`; `C02` `relrowsecurity = true`; `C03` `relforcerowsecurity = true`; `C04` префикс всех политик `axg_%`; `C05` наличие узла `InitPlan` в `EXPLAIN (FORMAT JSON)` (0 построчных `Filter` с `current_org_id()`); `C06` `0` `GRANT UPDATE/DELETE/TRUNCATE` на WORM-таблицах; `C07` инвариант `RLS-allow >= PDP-allow`; `C08` пустой GUC -> `0` строк на `SELECT` и `42501` на `INSERT`.
- **14 мутантов `M01..M14` (выполняются в изолированных `SAVEPOINT`, `14/14` обязаны быть убиты, иначе `EXIT 13`):**

| ID | Мутация / атака (`P2.2 §3`, `S05.04 §3`) | Детектор и ожидаемый вердикт |
| --- | --- | --- |
| `M01` | Снятие `FORCE ROW LEVEL SECURITY` (`relforcerowsecurity = false`) | `catalog_diff` -> `KILLED` |
| `M02` | **`Premortem К4` #1:** удаление `axg_scope_select` (`PERMISSIVE`) при оставленной `axg_tenant` (`RESTRICTIVE`) | Канареечный `SELECT` владельца тенанта возвращает `0` строк вместо эталона -> `KILLED` |
| `M03` | **`Premortem К4` #2:** замена `axg_tenant` с `RESTRICTIVE` на `PERMISSIVE` | Кросс-тенантное чтение `org_b` из сессии `org_a` перехватывается ассертом `0` чужих строк -> `KILLED` |
| `M04` | Транзакция без вызова пролога 8 GUC (`axioma.org_id` пуст / `NULL`) | `0` строк на `SELECT`, `SQLSTATE 42501` на `INSERT` |
| `M05` | `INSERT` / `UPDATE` строки с чужим `org_id != axioma.current_org_id()` | Блок `WITH CHECK` политики `axg_tenant` (`SQLSTATE 42501`) |
| `M06` | Сессионный `SET axioma.org_id` вместо `set_config(..., true)` через Odyssey | Соседнее соединение пула после `COMMIT` проверяет `current_setting('axioma.org_id', true) IS NULL` |
| `M07` | Сложный отчётный `WITH cte AS (...) LEFT JOIN` без фильтра `org_id` внутри CTE | `FORCE RLS` отсекает чужие строки внутри CTE (`0` утечек) |
| `M08` | Линейный бухгалтер (`read_sensitive = 'false'`) читает счёт `26` с проводкой ФОТ (`k < 3` или лидер `> 50%`) | Двуногий фильтр скрывает обе ноги и применяет SCP (`k >= 3 & 2 * max <= total`) |
| `M09` | Чтение `pay_ndfl_ledger` при искусственном сбое записи в `authz_read_audit` | Откат всей транзакции `AuditReadObligation` (fail-closed `Δ1`: `0` строк) |
| `M10` | Чтение `pii_vault_subject` под активным `pii_vault_retention_hold` операционной ролью / AI | Отказ `PDP` + фильтрация RLS (доступ только `pii.statutory_archive.read`) |
| `M11` | Запрос уволенного сотрудника / прежней бухфирмы после бампа `staff_epoch` / `assignment_epoch` / `engagement_epoch` | Мгновенный отказ `< 1 с` + отклонение старых `agt_confirmation_tokens` |
| `M12` | Смешение `OverlaySandbox` (`axioma.sandbox = 'true'`) с боевой ОСВ или запись в `pii_vault_*` | `axg_tenant` + `NOT (SELECT axioma.is_sandbox())` -> `SQLSTATE 42501` |
| `M13` | Понижение `axg_guard_scope` (`axioma_ledger_guard`) с `FOR ALL` до `FOR SELECT` (`FOR SHARE` fail-open) | `catalog_diff` (`cmd == 'ALL'`) + тест постинга в `HARD_CLOSED` период -> `KILLED` |
| `M14` | Слепая вставка `is_sensitive = TRUE` или зондирование скрытого `PrefixedUlid` через `storno_of_line_id` при `read_sensitive = 'false'` | Симметричный `v_sens_predicate` в `INSERT/UPDATE WITH CHECK` -> `42501`; скрытый и отсутствующий ULID неразличимы |

### 3.2. Барьер налоговой гигиены ст. 86 НК РФ (`TaxHygieneArt86Guard`) и коды RFC 9457

- **`SOD-08` (`sod.tax_hygiene.no_batch_cross_inn_sign`):** `assert_single_org_batch_sign(&[SignableTarget])` проверяет единственность пары `(org_id, inn)` во всём пакете платёжек/деклараций — неотключаемо даже для `builtin.owner` в режиме `SOLO_FASTTRACK`.
- **Шлюз МЧД 003 (`L0`):** отправка отчётности через контур бухфирмы требует активного непустого `mchd_registry_guid` в `cp_partner_client_grant`.

| `type` (`urn:aifina:problem:*`) | `code` | HTTP | Причина и `hint` |
| --- | --- | --- | --- |
| `urn:aifina:problem:auth:tax-hygiene-cross-inn-ban` | `aifina.auth.tax_hygiene_cross_inn_ban` | `403` | Пакетная подпись документов разных ИНН (`SOD-08`, ст. 86 НК РФ). `hint`: «Разделите пакет по организациям и подпишите документы каждого ИНН отдельной сессией». |
| `urn:aifina:problem:auth:mchd-required` | `aifina.auth.mchd_required` | `403` | Отправка из контура `L0` без активного `mchd_registry_guid`. `hint`: «Зарегистрируйте действующую МЧД формата 003 в карточке клиентского гранта». |
| `urn:aifina:problem:security:rls-violation` | `aifina.security.rls_violation` | `403` | `SQLSTATE 42501` от `axg_tenant` / `axg_scope_*` / `ERR_SANDBOX_WRITE_FORBIDDEN`. `hint`: «Проверьте активную организацию, права на ЦФО/чувствительные строки и режим песочницы». |
| `urn:aifina:problem:ledger:worm-immutable` | `aifina.ledger.worm_immutable` | `409` | `SQLSTATE 55000` (`ERR_WORM_IMMUTABLE` / `ERR_TEMPORAL_UPDATE_FORBIDDEN`). `hint`: «Проведённые записи неизменяемы (402-ФЗ); оформите красное сторно или supersede-версию». |

---

## 4. Матрица верификации и тестов

| Тест / гейт | Проверяемый инвариант | Ожидаемый результат |
| --- | --- | --- |
| `aifina-schema-gen --emit-migrations` | Детерминизм генерации `migrations/pg` и `migrations/sqlite` | `git diff --exit-code migrations/` == `0`; 0 ручных `CREATE POLICY` в прикладных крейтах (`L15`) |
| `paired_force_rls_and_8guc_isolation::concurrent_64_threads_with_rollbacks_and_timeouts` | Живой `Axum 0.8` + 64 конкурентных потока `Org_Alpha`/`Org_Beta` (`Dir_1`/`Dir_2`, `is_sensitive=true`) + намеренные `ROLLBACK` и таймауты | `0` утечек между организациями; `INSERT`/`UPDATE` с чужим `org_id` -> `42501`; запрос без `TenantTx` -> `0` строк; `EXPLAIN (FORMAT JSON)` содержит узел `InitPlan` |
| `paired_force_rls_and_8guc_isolation::worm_and_t12_fin_entry_seal_parity` | Вставка `fin_journal_entry` без `fin_entry_seal` или с дисбалансом 1 копейки; `UPDATE`/`DELETE`/`TRUNCATE` WORM-таблиц в PG 19 и SQLite STRICT | Откат на `COMMIT` по `DEFERRABLE INITIALLY DEFERRED` FK в обеих СУБД; под `aifina_runtime`/`axioma_app` — `42501` (привилегии проверяются ДО триггеров), под владельцем `aifina_owner` (привилегии есть) — `ERR_WORM_IMMUTABLE` (`55000`) от триггера на `UPDATE`/`DELETE`/`TRUNCATE`; в SQLite — `ERR_WORM_IMMUTABLE` |
| `rls_mutations_m01_m14_and_art86_e2e::all_14_mutants_killed_and_art86_blocked` | Поочерёдный инжект `M01..M14` в `SAVEPOINT`; пакет 2 платёжек с разными ИНН; отправка `L0` без `mchd_registry_guid` | `14/14` мутантов убиты с точным кодом `M01..M14` (при выжившем -> `EXIT 13`); HTTP `403 aifina.auth.tax_hygiene_cross_inn_ban` (JCS) и `403 aifina.auth.mchd_required` |

### Команды приёмки

```bash
MANIFEST="crates/aifina-rs/Cargo.toml"
# 1. Запрет рукописных CREATE POLICY (L15) и сессионных set_config(..., false)
! grep -rnE 'CREATE[[:space:]]+POLICY' crates/aifina-rs/crates/aifina-org crates/aifina-rs/crates/aifina-api apps
! grep -rnE "set_config\([^,]+,[^,]+,[[:space:]]*false\)" crates/aifina-rs/crates infra

# 2. Проверка нулевого дрейфа Single-Source генератора схемы
cargo run --locked --manifest-path "$MANIFEST" -p aifina-schema-gen -- --emit-migrations
git diff --exit-code migrations/

# 3. Форматирование, clippy, pooler-tx-lint, мутационный гейт M01..M14 и zero-skip тесты
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" -p aifina-schema-gen -p aifina-store-pg -p aifina-api -p aifina-ci --all-targets -- -D warnings
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- pooler-tx-lint
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- rls-mutation-suite --mutations=M01..M14 --expect-killed=14
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- zero-skip -- \
  -p aifina-store-pg --test paired_force_rls_and_8guc_isolation \
  -p aifina-api --test rls_mutations_m01_m14_and_art86_e2e
```
