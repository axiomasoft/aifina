use std::collections::HashMap;
use std::sync::OnceLock;

pub use super::dag::MIGRATION_TABLE_DAG;
use super::operational_tables::extra_table_metas;
use crate::pool_factory::PgStoreError;
use aifina_schema_gen::{DialectScope, LogicalType, MutabilityPolicy, baseline_table_specs};

/// Logical SQL binding type for schema-driven PG/SQLite row I/O.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ColBindType {
    Text,
    BigInt,
    Bool,
    Numeric,
    Json,
    Bytea,
    /// Operational custody blobs use PostgreSQL BYTEA and canonical hex TEXT in SQLite.
    ByteaAsSqliteText,
    Timestamptz,
    Xid8,
}

/// Column descriptor derived from `aifina-schema-gen` or operational DDL.
#[derive(Debug, Clone)]
pub(crate) struct ColMeta {
    pub name: String,
    pub ty: ColBindType,
    pub nullable: bool,
}

/// Full migration metadata for one tenant table.
#[derive(Debug, Clone)]
pub(crate) struct MigrationTableMeta {
    pub name: String,
    pub org_col: String,
    pub pk_cols: Vec<String>,
    pub conflict_cols: Vec<String>,
    pub bucket_col: String,
    pub columns: Vec<ColMeta>,
    pub append_only_do_nothing: bool,
    pub upserts: super::upsert::Statements,
}

fn catalog_map() -> &'static HashMap<String, MigrationTableMeta> {
    static MAP: OnceLock<HashMap<String, MigrationTableMeta>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut map = HashMap::new();
        for spec in baseline_table_specs() {
            if spec.dialect_scope != DialectScope::DualDb
                || spec.rls.tenant_account_scoped
                || !(spec.rls.tenant_scoped || spec.rls.shared_nullable_org)
            {
                continue;
            }
            let columns: Vec<ColMeta> = spec
                .columns
                .iter()
                // `core_organization.placement_epoch` and `write_fence_state` are pod-local
                // cutover control fields managed per-pod; all portable domain fields (`settings`,
                // `period_locked_until`, `name`, etc.) are migrated, CDC-captured, and verified.
                .filter(|c| {
                    !(spec.name == "core_organization"
                        && matches!(c.name, "placement_epoch" | "write_fence_state"))
                })
                .map(|c| {
                    let ty = match c.ty {
                        LogicalType::BoolFlag => ColBindType::Bool,
                        LogicalType::MoneyMinorI64
                        | LogicalType::QtyMicroI64
                        | LogicalType::UnixEpochMsI64 => ColBindType::BigInt,
                        LogicalType::SearchableJson => ColBindType::Json,
                        LogicalType::QtyScaled11 => ColBindType::Numeric,
                        LogicalType::SnapshotXid => ColBindType::Xid8,
                        LogicalType::DigestBlob => ColBindType::Bytea,
                        LogicalType::PrefixedUlid
                        | LogicalType::BusinessDate
                        | LogicalType::SignedJcsText
                        | LogicalType::CanonicalText => ColBindType::Text,
                    };
                    ColMeta {
                        name: c.name.to_owned(),
                        ty,
                        nullable: c.nullable,
                    }
                })
                .collect();

            let keys = if spec.name == "cmd_receipt" {
                &["org_id", "idempotency_key"][..]
            } else {
                &spec.primary_key
            };
            let pk_cols: Vec<String> = keys.iter().map(|&name| name.to_owned()).collect();

            let bucket_col = match spec.name {
                "fin_entry_seal"
                | "fin_soft_post_admission"
                | "rpt_rollup_account_day"
                | "rpt_rollup_analytic_month"
                | "rpt_turnover_bucket"
                | "rpt_rollup_corr_month" => "entry_id",
                "fin_group_anchor" => "posting_group_id",
                "fin_period_lock" | "fin_tax_period_lock" => "period_id",
                "doc_number_sequence" | "accum_movement_clock" | "fin_journal_sequence" => "org_id",
                "inv_availability_slot" | "accum_generic_month_bucket" => "warehouse_id",
                "fin_storno_ceiling" => "orig_line_id",
                "fin_settlement_account_role" => "role_code",
                "tax_entry_tag" => "ledger_entry_id",
                "fin_dimension_set_entry" => "dimension_set_id",
                "cst_ref_edges" => "source_id",
                "studio_schema_revision" => "revision_id",
                _ if spec.columns.iter().any(|c| c.name == "id") => "id",
                _ => spec.rls.org_column,
            }
            .to_owned();

            let append_only_do_nothing = matches!(
                spec.mutability,
                MutabilityPolicy::AppendOnlyWorm | MutabilityPolicy::LedgerSealedHeader
            );

            map.insert(
                spec.name.to_owned(),
                MigrationTableMeta {
                    name: spec.name.to_owned(),
                    org_col: spec.rls.org_column.to_owned(),
                    conflict_cols: pk_cols.clone(),
                    pk_cols,
                    bucket_col,
                    columns,
                    append_only_do_nothing,
                    upserts: Default::default(),
                },
            );
        }
        for table in aifina_schema_gen::sdk_domain_tables::tenant_tables() {
            use aifina_schema_gen::sdk_domain_tables::Storage;
            let columns = table
                .columns()
                .map(|(name, ty, nullable)| ColMeta {
                    name: name.into(),
                    ty: match ty {
                        Storage::Text => ColBindType::Text,
                        Storage::Integer | Storage::BigInt | Storage::Serial => ColBindType::BigInt,
                        Storage::Bool => ColBindType::Bool,
                    },
                    nullable,
                })
                .collect();
            let pk_cols: Vec<_> = table
                .primary_key
                .iter()
                .map(|&name| name.to_owned())
                .collect();
            let bucket_col = table
                .primary_key
                .iter()
                .copied()
                .find(|&key| key != "org_id" && key != "seq")
                .unwrap_or("org_id");
            map.insert(
                table.name.into(),
                MigrationTableMeta {
                    name: table.name.into(),
                    org_col: "org_id".into(),
                    conflict_cols: if table.has_sequence() {
                        vec!["org_id".into(), "seq".into()]
                    } else {
                        pk_cols.clone()
                    },
                    pk_cols,
                    bucket_col: bucket_col.into(),
                    columns,
                    append_only_do_nothing: false,
                    upserts: Default::default(),
                },
            );
        }
        for extra in extra_table_metas() {
            map.insert(extra.name.clone(), extra);
        }
        map
    })
}

pub(crate) fn bucket_column(name: &str) -> Option<&'static str> {
    catalog_map().get(name).map(|meta| meta.bucket_col.as_str())
}

pub(crate) fn table_meta(table_name: &str) -> Result<&'static MigrationTableMeta, PgStoreError> {
    catalog_map().get(table_name).ok_or_else(|| {
        PgStoreError::CutoverAborted(format!(
            "unsupported or unmapped migration table `{table_name}` (fail-closed, 0 silent skips)"
        ))
    })
}
