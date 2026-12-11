//! Expand-only Dual-DB DDL compiler and zero-downtime SQL linter for `plg_<short>_<uid8>`.
use thiserror::Error;

use crate::dual_db_ddl_generator::{ColumnSpec, DualDbDdlCompiler, LogicalType, SchemaGenError};
use crate::rls_compiler::compile_studio_branch_policy;

/// Maximum PostgreSQL identifier byte length (`NAMEDATALEN - 1`).
pub const PG_IDENT_MAX_BYTES: usize = 63;
/// Mandatory transaction-local lock timeout guarding online expand DDL.
pub const PROMOTE_LOCK_TIMEOUT_SQL: &str = "SET LOCAL lock_timeout = '2s';";
const FORBIDDEN_ALTER_PREFIXES: [&str; 6] = ["doc_", "fin_", "cst_", "core_", "tax_", "stk_"];
/// Session-scoped advisory lock functions; only the `*_xact_*` forms survive pooling.
const SESSION_ADVISORY_LOCK_FNS: [&str; 4] = [
    "pg_advisory_lock",
    "pg_advisory_lock_shared",
    "pg_try_advisory_lock",
    "pg_try_advisory_lock_shared",
];

/// Errors raised by [`ZeroDowntimeSqlLint`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ZeroDowntimeLintError {
    /// Forbidden `ALTER TABLE` against core or zero-DDL `cst_*` tables.
    #[error("[aifina.promote.forbidden_alter_table] forbidden ALTER TABLE on `{0}`")]
    ForbiddenAlterTable(String),
    /// SQL identifier exceeds PostgreSQL's 63-byte limit.
    #[error("[aifina.promote.ident_exceeds_63b] identifier `{0}` exceeds 63 bytes")]
    IdentifierExceeds63Bytes(String),
    /// Session-scoped setting or advisory lock forbidden under transaction pooling (`T13`).
    #[error("[aifina.promote.forbidden_session_sql] {0}")]
    ForbiddenSessionSql(String),
}
impl ZeroDowntimeLintError {
    /// Stable RFC 9457 machine error code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::ForbiddenAlterTable(_) => "aifina.promote.forbidden_alter_table",
            Self::IdentifierExceeds63Bytes(_) => "aifina.promote.ident_exceeds_63b",
            Self::ForbiddenSessionSql(_) => "aifina.promote.forbidden_session_sql",
        }
    }
}

/// Column type inside dynamically compiled `plg_<short>_<uid8>` tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DynamicColumnType {
    /// Standard [`LogicalType`] compiled via [`DualDbDdlCompiler`].
    Logical(LogicalType),
    /// Polymorphic reference discriminator (`SMALLINT` in PG 19 / `INTEGER` in SQLite).
    SmallInt,
}

/// Owned column specification for `plg_*` tables (`0` `Box::leak`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DynamicColumnSpec {
    /// Column SQL identifier (`<= 63` bytes).
    pub name: String,
    /// Column logical type.
    pub ty: DynamicColumnType,
    /// Whether `NULL` is permitted.
    pub nullable: bool,
    /// Optional SQL `CHECK (...)` predicate.
    pub extra_check: Option<String>,
}
impl DynamicColumnSpec {
    /// Constructs a `NOT NULL` column.
    #[must_use]
    pub fn not_null(name: impl Into<String>, ty: LogicalType) -> Self {
        Self::raw(name, DynamicColumnType::Logical(ty), false)
    }
    /// Constructs a nullable column.
    #[must_use]
    pub fn nullable(name: impl Into<String>, ty: LogicalType) -> Self {
        Self::raw(name, DynamicColumnType::Logical(ty), true)
    }
    /// Emits the canonical polymorphic reference pair `(target_kind SMALLINT, target_id)`.
    #[must_use]
    pub fn polymorphic_ref(prefix: Option<&str>, nullable: bool) -> [Self; 2] {
        let (k, i) = match prefix {
            Some(p) if !p.is_empty() => (format!("{p}_target_kind"), format!("{p}_target_id")),
            _ => ("target_kind".into(), "target_id".into()),
        };
        [
            Self::raw(k, DynamicColumnType::SmallInt, nullable),
            Self::raw(
                i,
                DynamicColumnType::Logical(LogicalType::PrefixedUlid),
                nullable,
            ),
        ]
    }
    fn raw(name: impl Into<String>, ty: DynamicColumnType, nullable: bool) -> Self {
        Self {
            name: name.into(),
            ty,
            nullable,
            extra_check: None,
        }
    }
}

/// Owned index specification (`ix_<uid8>_<n>` with mandatory leading `org_id`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DynamicIndexSpec {
    /// Bounded index identifier (`<= 63` bytes, starting with `ix_`).
    pub name: String,
    /// Ordered index columns (first column MUST be `"org_id"`).
    pub columns: Vec<String>,
    /// Whether the index enforces uniqueness.
    pub unique: bool,
    /// Optional partial index predicate.
    pub where_clause: Option<String>,
}

/// Owned table specification for a promoted `plg_<short>_<uid8>` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DynamicTableSpec {
    /// PostgreSQL schema (typically `"public"`).
    pub schema: String,
    /// Deterministic physical table name (`^plg_[a-z0-9_]{1,46}_[0-9a-f]{8}$`).
    pub table_name: String,
    /// Immutable UUIDv7 IR identity.
    pub ir_uid: String,
    /// Strictly positive module epoch enforced by `plg_module_epoch`.
    pub module_epoch: i64,
    /// Ordered table columns.
    pub columns: Vec<DynamicColumnSpec>,
    /// Composite primary key columns (must start with `"org_id"`).
    pub primary_key: Vec<String>,
    /// Secondary indexes (each must lead with `"org_id"`).
    pub indexes: Vec<DynamicIndexSpec>,
    /// Whether sandbox sessions may write rows (`studio_branch` isolates branches).
    pub allow_in_sandbox: bool,
    /// Optional direction scope column for RLS.
    pub direction_column: Option<String>,
    /// Optional vertical sensitivity column for RLS.
    pub sensitive_column: Option<String>,
}

/// Compiled expand-only Dual-DB DDL artifact for one `plg_*` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledPromoteDdl {
    /// Validated physical table identifier (`<= 63` bytes).
    pub table_name: String,
    /// PostgreSQL 19.0 expand-only DDL (`SET LOCAL`, Paired `FORCE RLS`, `studio_branch`, `plg_module_epoch`).
    pub pg19_sql: String,
    /// SQLite 3.54+ `STRICT` parity DDL.
    pub sqlite_sql: String,
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'
}

/// Validates a promoted physical table name (`^plg_[a-z0-9_]{1,46}_[0-9a-f]{8}$`, `<= 63B`).
pub fn validate_plg_table_name(name: &str) -> Result<(), SchemaGenError> {
    let bad = |d: &str| SchemaGenError::InvalidTableSpec {
        table: name.into(),
        detail: d.into(),
    };
    let (short, uid8) = name
        .strip_prefix("plg_")
        .and_then(|r| r.rsplit_once('_'))
        .ok_or_else(|| bad("must match `plg_<short>_<uid8>`"))?;
    let ok = name.len() <= PG_IDENT_MAX_BYTES
        && (1..=46).contains(&short.len())
        && short.bytes().all(is_ident_byte)
        && uid8.len() == 8
        && uid8
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    ok.then_some(())
        .ok_or_else(|| bad("must match ^plg_[a-z0-9_]{1,46}_[0-9a-f]{8}$"))
}

fn validate_sql_ident(table: &str, ident: &str) -> Result<(), SchemaGenError> {
    let ok = (1..=PG_IDENT_MAX_BYTES).contains(&ident.len())
        && ident.as_bytes()[0].is_ascii_lowercase()
        && ident.bytes().all(is_ident_byte);
    ok.then_some(())
        .ok_or_else(|| SchemaGenError::InvalidTableSpec {
            table: table.into(),
            detail: format!("bad ident `{ident}`"),
        })
}

/// Fail-closed zero-downtime SQL linter (`INV-STUDIO-ZERO-LOCK`).
pub struct ZeroDowntimeSqlLint;
impl ZeroDowntimeSqlLint {
    /// Rejects any identifier longer than 63 bytes.
    pub fn check_identifier(ident: &str) -> Result<(), ZeroDowntimeLintError> {
        (ident.len() <= PG_IDENT_MAX_BYTES)
            .then_some(())
            .ok_or_else(|| ZeroDowntimeLintError::IdentifierExceeds63Bytes(ident.into()))
    }
    /// Rejects `ALTER TABLE` on core/`cst_*` tables, identifiers `> 63` bytes, and session SQL.
    pub fn check_sql(sql: &str) -> Result<(), ZeroDowntimeLintError> {
        let toks: Vec<&str> = sql
            .split(|c: char| c.is_ascii_whitespace() || matches!(c, '(' | ')' | ',' | ';'))
            .filter(|t| !t.is_empty())
            .collect();
        // Token match also catches `pg_try_*`, `*_shared`, `pg_catalog.` and `fn (` spacing.
        if toks.iter().any(|t| {
            let name = t.rsplit_once('.').map_or(*t, |(_, f)| f);
            SESSION_ADVISORY_LOCK_FNS
                .iter()
                .any(|f| name.eq_ignore_ascii_case(f))
        }) {
            return Err(ZeroDowntimeLintError::ForbiddenSessionSql(
                "use pg_advisory_xact_lock".into(),
            ));
        }
        for (i, w) in toks.windows(2).enumerate() {
            if w[0].eq_ignore_ascii_case("SET")
                && matches!(
                    w[1].to_ascii_lowercase().as_str(),
                    "lock_timeout" | "statement_timeout" | "search_path"
                )
            {
                return Err(ZeroDowntimeLintError::ForbiddenSessionSql(w[1].into()));
            }
            if let Some(target) = toks.get(i + 2) {
                let raw = target.trim_matches('"');
                let id = raw
                    .rsplit_once('.')
                    .map_or(raw, |(_, t)| t.trim_matches('"'));
                if w[0].eq_ignore_ascii_case("ALTER")
                    && w[1].eq_ignore_ascii_case("TABLE")
                    && FORBIDDEN_ALTER_PREFIXES
                        .iter()
                        .any(|p| id.to_ascii_lowercase().starts_with(p))
                {
                    return Err(ZeroDowntimeLintError::ForbiddenAlterTable(id.into()));
                }
                if w[0].eq_ignore_ascii_case("CREATE")
                    && (w[1].eq_ignore_ascii_case("TABLE") || w[1].eq_ignore_ascii_case("INDEX"))
                {
                    Self::check_identifier(id)?;
                }
            }
        }
        for seg in sql
            .split('"')
            .skip(1)
            .step_by(2)
            .filter(|s| !s.is_empty() && !s.contains(' '))
        {
            Self::check_identifier(seg)?;
        }
        Ok(())
    }
}

fn dyn_col_sql(c: &DynamicColumnSpec, pg: bool) -> String {
    let mut s = match c.ty {
        DynamicColumnType::SmallInt => format!(
            "{} {}{}",
            c.name,
            if pg { "SMALLINT" } else { "INTEGER" },
            if c.nullable { "" } else { " NOT NULL" }
        ),
        DynamicColumnType::Logical(ty) => {
            let t = if c.nullable {
                ColumnSpec::nullable("__c__", ty)
            } else {
                ColumnSpec::not_null("__c__", ty)
            };
            (if pg {
                DualDbDdlCompiler::pg19_column(&t)
            } else {
                DualDbDdlCompiler::sqlite_strict_column(&t)
            })
            .replace("__c__", &c.name)
        }
    };
    if let Some(ex) = &c.extra_check {
        s.push_str(&format!(" CHECK ({ex})"));
    }
    s
}

/// Compiles a validated [`DynamicTableSpec`] into expand-only PG 19 + SQLite `STRICT` DDL.
pub fn compile_promote_ddl(spec: &DynamicTableSpec) -> Result<CompiledPromoteDdl, SchemaGenError> {
    validate_plg_table_name(&spec.table_name)?;
    validate_sql_ident(&spec.table_name, &spec.schema)?;
    let bad = |d: String| SchemaGenError::InvalidTableSpec {
        table: spec.table_name.clone(),
        detail: d,
    };
    if spec.module_epoch <= 0
        || !["org_id", "id", "is_sandbox"]
            .iter()
            .all(|k| spec.columns.iter().any(|c| c.name == *k))
        || spec.primary_key.first().map(String::as_str) != Some("org_id")
    {
        return Err(bad("invalid epoch, required cols, or org_id PK".into()));
    }
    for c in &spec.columns {
        validate_sql_ident(&spec.table_name, &c.name)?;
    }
    // Key, index and RLS column names are spliced into the DDL; only declared (and therefore
    // validated) columns may appear there.
    let declared = |name: &String| spec.columns.iter().any(|c| &c.name == name);
    let referenced = spec
        .primary_key
        .iter()
        .chain(spec.indexes.iter().flat_map(|i| &i.columns));
    let rls = spec.direction_column.iter().chain(&spec.sensitive_column);
    if let Some(unknown) = referenced.chain(rls).find(|name| !declared(name)) {
        return Err(bad(format!("`{unknown}` is not a declared column")));
    }
    for idx in &spec.indexes {
        validate_sql_ident(&spec.table_name, &idx.name)?;
        if !idx.name.starts_with("ix_") || idx.columns.first().map(String::as_str) != Some("org_id")
        {
            return Err(bad(format!("index `{}` needs ix_ + org_id", idx.name)));
        }
    }
    let (q, pk, s) = (
        format!("\"{}\"", spec.table_name),
        spec.primary_key.join(", "),
        &spec.schema,
    );
    let mut pg = format!("{PROMOTE_LOCK_TIMEOUT_SQL}\nCREATE TABLE {q} (\n");
    let mut sq = format!("CREATE TABLE {q} (\n");
    for c in &spec.columns {
        pg.push_str(&format!("    {},\n", dyn_col_sql(c, true)));
        sq.push_str(&format!("    {},\n", dyn_col_sql(c, false)));
    }
    pg.push_str(&format!("    PRIMARY KEY ({pk})\n);\n"));
    sq.push_str(&format!("    PRIMARY KEY ({pk})\n) STRICT;\n"));
    for idx in &spec.indexes {
        let uq = if idx.unique { "UNIQUE " } else { "" };
        let wh = idx
            .where_clause
            .as_deref()
            .map_or(String::new(), |w| format!(" WHERE ({w})"));
        let line = format!(
            "CREATE {uq}INDEX IF NOT EXISTS {} ON {q} ({}){wh};\n",
            idx.name,
            idx.columns.join(", ")
        );
        pg.push_str(&line);
        sq.push_str(&line);
    }
    let opt_c = |o: &Option<String>| {
        o.as_deref()
            .map_or_else(|| "NULL".into(), |c| format!("'{c}'"))
    };
    let (dir, sens, ep) = (
        opt_c(&spec.direction_column),
        opt_c(&spec.sensitive_column),
        spec.module_epoch,
    );
    pg.push_str(&format!("CALL axioma.install_paired_force_rls('{s}', '{}', 'org_id', {dir}, {sens}, false, false, {});\n", spec.table_name, spec.allow_in_sandbox));
    pg.push_str(&compile_studio_branch_policy(s, &q));
    pg.push_str(&format!(
        "DROP POLICY IF EXISTS plg_module_epoch ON {s}.{q};\n\
         CREATE POLICY plg_module_epoch ON {s}.{q} AS RESTRICTIVE FOR ALL TO axioma_app \
         USING (COALESCE(NULLIF(current_setting('axioma.plg_module_epoch', true), ''), '0')::BIGINT >= {ep}) \
         WITH CHECK (COALESCE(NULLIF(current_setting('axioma.plg_module_epoch', true), ''), '0')::BIGINT >= {ep});\n"
    ));
    for sql in [&pg, &sq] {
        ZeroDowntimeSqlLint::check_sql(sql).map_err(|e| bad(e.to_string()))?;
    }
    Ok(CompiledPromoteDdl {
        table_name: spec.table_name.clone(),
        pg19_sql: pg,
        sqlite_sql: sq,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DualDbDdlCompiler, baseline_table_specs, is_metadata_table};

    #[test]
    fn promote_dual_db_ddl_rls_and_zero_lock_lint() -> Result<(), Box<dyn std::error::Error>> {
        let specs = baseline_table_specs();
        for name in ["studio_promote_run", "ext_physical_name_map"] {
            let spec = specs.iter().find(|s| s.name == name).ok_or(name)?;
            assert!(is_metadata_table(name));
            let pg = DualDbDdlCompiler::compile_pg19(spec)?;
            assert!(
                pg.contains(&format!(
                    "CALL axioma.install_paired_force_rls('public', '{name}', 'org_id'"
                )) && pg.contains(&format!("CREATE POLICY studio_branch ON public.{name}"))
            );
            assert!(DualDbDdlCompiler::compile_sqlite_strict(spec)?.contains("STRICT"));
        }
        let mut cols = vec![
            DynamicColumnSpec::not_null("org_id", LogicalType::PrefixedUlid),
            DynamicColumnSpec::not_null("id", LogicalType::PrefixedUlid),
            DynamicColumnSpec::not_null("is_sandbox", LogicalType::BoolFlag),
            DynamicColumnSpec::not_null("amount_minor", LogicalType::MoneyMinorI64),
        ];
        cols.extend(DynamicColumnSpec::polymorphic_ref(None, true));
        let mut spec = DynamicTableSpec {
            schema: "public".into(),
            table_name: "plg_acme_fleet_00000001".into(),
            ir_uid: "01950000-0000-7000-8000-000000000001".into(),
            module_epoch: 7,
            columns: cols,
            primary_key: vec!["org_id".into(), "id".into()],
            indexes: vec![DynamicIndexSpec {
                name: "ix_00000001_0".into(),
                columns: vec!["org_id".into(), "is_sandbox".into(), "id".into()],
                unique: false,
                where_clause: None,
            }],
            allow_in_sandbox: true,
            direction_column: None,
            sensitive_column: None,
        };
        let ddl = compile_promote_ddl(&spec)?;
        for (key, index_column) in [("id", "id; --"), ("id) --", "id")] {
            spec.primary_key[1] = key.into();
            spec.indexes[0].columns[2] = index_column.into();
            assert!(
                compile_promote_ddl(&spec).is_err(),
                "{key} / {index_column}"
            );
        }
        (spec.primary_key[1], spec.indexes[0].columns[2]) = ("id".into(), "id".into());
        spec.sensitive_column = Some("x', true, true); --".into());
        assert!(compile_promote_ddl(&spec).is_err());
        for tok in [
            r#"CREATE TABLE "plg_acme_fleet_00000001""#,
            r#"TEXT COLLATE "C""#,
            "BIGINT",
            "target_kind SMALLINT",
            r#"target_id TEXT COLLATE "C""#,
            "ix_00000001_0",
            "SET LOCAL lock_timeout = '2s'",
            "CALL axioma.install_paired_force_rls",
            "CREATE POLICY studio_branch",
            "CREATE POLICY plg_module_epoch",
        ] {
            assert!(ddl.pg19_sql.contains(tok), "missing `{tok}`");
        }
        assert!(ddl.sqlite_sql.contains(") STRICT;"));
        for tbl in [
            "doc_header",
            "fin_journal_entry",
            "cst_record",
            "core_organization",
            "tax_event",
            "stk_lot",
        ] {
            let bad = format!("{} TABLE public.{tbl} ADD COLUMN x INT;", "ALTER");
            assert_eq!(
                ZeroDowntimeSqlLint::check_sql(&bad)
                    .err()
                    .ok_or(tbl)?
                    .code(),
                "aifina.promote.forbidden_alter_table"
            );
        }
        for lock in SESSION_ADVISORY_LOCK_FNS {
            let bad = format!("SELECT pg_catalog.{lock} (7);");
            assert_eq!(
                ZeroDowntimeSqlLint::check_sql(&bad)
                    .err()
                    .ok_or(lock)?
                    .code(),
                "aifina.promote.forbidden_session_sql"
            );
        }
        ZeroDowntimeSqlLint::check_sql("SELECT pg_advisory_xact_lock(7);")
            .map_err(|e| e.to_string())?;
        assert_eq!(
            ZeroDowntimeSqlLint::check_identifier(&format!("plg_{}_00000001", "a".repeat(55)))
                .err()
                .ok_or("63b")?
                .code(),
            "aifina.promote.ident_exceeds_63b"
        );
        Ok(())
    }
}
