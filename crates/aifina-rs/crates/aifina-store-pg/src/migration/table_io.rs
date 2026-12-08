//! Canonical schema-driven topological table catalog covering 100% of tenant-scoped
//! and shared-nullable-org tables (`aifina-schema-gen` + operational data-plane tables)
//! and parameterized PG 19 row I/O helpers (`T07` chunking, `> 2^53` safe i64s).

use std::collections::HashMap;
use std::sync::OnceLock;

use aifina_schema_gen::{LogicalType, MutabilityPolicy, baseline_table_specs};
use serde_json::Value;
use sqlx::{AssertSqlSafe, PgConnection, Row};

use crate::migration::digest_verifier::stringify_row_numbers;
use crate::pool_factory::PgStoreError;

/// Canonical topological order for migrating 100% of tenant tables (`fin_journal_entry` +
/// `fin_journal_line` precede `fin_entry_seal` so SQLite's `BEFORE INSERT` balance/seal trigger
/// succeeds alongside PG's `DEFERRABLE INITIALLY DEFERRED` FK).
pub const MIGRATION_TABLE_DAG: &[&str] = &[
    // Core & AuthZ (`core_organization` FIRST so portable org settings & period_locked_until migrate and verify)
    "core_organization",
    "core_membership",
    "authz_role",
    "authz_role_ability",
    "authz_user_role",
    "authz_policy",
    "authz_delegation",
    "authz_resource_grant",
    "authz_sod_rule",
    "authz_role_review",
    "authz_read_audit",
    "authz_approval",
    "authz_rules_version",
    "mode_migration_run",
    "sync_authority",
    "cmd_receipt",
    // Parties, Contracts, Docs, Ext, Import
    "party_party",
    "party_identifier",
    "party_industry_code",
    "party_status",
    "party_registration",
    "cat_contract",
    "fin_contract_fx_rule",
    "ext_identity_link",
    "ext_identity_alias",
    "doc_header",
    "party_party_version",
    "info_register_version",
    "cst_record",
    "cst_module_link",
    "doc_number_sequence",
    "inv_availability_slot",
    "accum_movement_clock",
    "accum_generic_movement",
    "accum_generic_month_bucket",
    "calc_accrual_entry",
    "doc_line",
    "doc_draft_entry",
    "doc_attachment",
    "ext_field_def",
    "ext_plugin_org",
    "imp_batch",
    "imp_row",
    // Refs, Reports, Settings, Audit
    "ref_article",
    "ref_direction",
    "rpt_saved_view",
    "rpt_run",
    "rpt_rollup",
    "sys_audit_record",
    "sys_projection_state",
    "org_setting",
    // Ledger (`fin_journal_entry` + `fin_journal_line` BEFORE `fin_entry_seal`!)
    "fin_account",
    "fin_account_version",
    "fin_coa_profile",
    "fin_settlement_account_role",
    "fin_dimension_set",
    "fin_dimension_set_entry",
    "fin_journal_sequence",
    "fin_tax_period_lock",
    "fin_posting_group",
    "fin_journal_entry",
    "fin_open_item",
    "fin_journal_line",
    "fin_settlement_batch",
    "fin_settlement_leg",
    "fin_fx_revaluation",
    "fin_journal_corr_pair",
    "fin_entry_seal",
    "fin_group_anchor",
    "rpt_rollup_account_day",
    "rpt_rollup_analytic_month",
    "rpt_rollup_corr_month",
    "fin_period_close",
    "fin_period_lock",
    "fin_soft_post_admission",
    "fin_period_reopen_approval",
    "fin_tax_amended_delta",
    "fin_tax_amended_snapshot_link",
    "fin_vat_buyer_consent",
    "fin_vat_register_entry",
    "fin_lot_lineage_edge",
    "fin_storno_ceiling",
    "fin_month_close_run",
    "tax_vat_170_proportion_snap",
    "tax_deferred_item_snap",
    "tax_deferred_balance_snap",
    // HR & Payroll (FK order: vault -> person -> slot -> employment -> efs1 & register)
    "hr_pii_vault",
    "hr_person",
    "hr_staffing_slot",
    "hr_employment",
    "hr_efs1_outbox",
    "pay_calc_register",
    // Tax, RegC, Sync, Fiscal, Print
    "tax_obligation",
    "tax_payer_state",
    "tax_calculation",
    "tax_calc_step",
    "regc_channel_subscription",
    "sync_outbox",
    "sync_inbox",
    "sync_conflict_log",
    "sync_conflict_delivery",
    "fiscal_job",
    "fiscal_journal",
    "receipt_print_job",
    "receipt_print_journal",
    // P2.2 / P2.3 Data-Plane operational tables
    "sys_outbox",
    "sync_entity_changelog",
    "sys_external_effect_intent",
    "custody_blob",
];

/// Logical SQL binding type for schema-driven PG/SQLite row I/O.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ColBindType {
    Text,
    BigInt,
    Bool,
    Numeric,
    Json,
    Bytea,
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
}

fn extra_table_metas() -> Vec<MigrationTableMeta> {
    vec![
        MigrationTableMeta {
            name: "sys_outbox".to_owned(),
            org_col: "org_id".to_owned(),
            pk_cols: vec!["event_id".to_owned()],
            conflict_cols: vec!["event_id".to_owned()],
            bucket_col: "event_id".to_owned(),
            append_only_do_nothing: false,
            columns: vec![
                ColMeta {
                    name: "event_id".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "org_id".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "topic".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "payload_jcs".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "status".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "occurred_at_ms".into(),
                    ty: ColBindType::BigInt,
                    nullable: false,
                },
                ColMeta {
                    name: "created_at_ms".into(),
                    ty: ColBindType::BigInt,
                    nullable: false,
                },
                ColMeta {
                    name: "tx_xid".into(),
                    ty: ColBindType::Xid8,
                    nullable: false,
                },
            ],
        },
        MigrationTableMeta {
            name: "sync_entity_changelog".to_owned(),
            org_col: "org_id".to_owned(),
            pk_cols: vec!["org_id".to_owned(), "id".to_owned()],
            conflict_cols: vec!["org_id".to_owned(), "id".to_owned()],
            bucket_col: "id".to_owned(),
            append_only_do_nothing: false,
            columns: vec![
                ColMeta {
                    name: "org_id".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "entity_table".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "id".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "server_commit_seq".into(),
                    ty: ColBindType::BigInt,
                    nullable: false,
                },
                ColMeta {
                    name: "op_kind".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "row_version".into(),
                    ty: ColBindType::BigInt,
                    nullable: false,
                },
                ColMeta {
                    name: "payload_jcs".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "updated_at_ms".into(),
                    ty: ColBindType::BigInt,
                    nullable: false,
                },
            ],
        },
        MigrationTableMeta {
            name: "sys_external_effect_intent".to_owned(),
            org_col: "org_id".to_owned(),
            pk_cols: vec!["org_id".to_owned(), "cmd_id".to_owned()],
            conflict_cols: vec!["org_id".to_owned(), "cmd_id".to_owned()],
            bucket_col: "cmd_id".to_owned(),
            append_only_do_nothing: false,
            columns: vec![
                ColMeta {
                    name: "org_id".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "cmd_id".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "idempotency_key".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "effect_seq".into(),
                    ty: ColBindType::BigInt,
                    nullable: false,
                },
                ColMeta {
                    name: "placement_epoch".into(),
                    ty: ColBindType::BigInt,
                    nullable: false,
                },
                ColMeta {
                    name: "writer_epoch".into(),
                    ty: ColBindType::BigInt,
                    nullable: false,
                },
                ColMeta {
                    name: "gateway_kind".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "payload_jcs".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "state".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "external_receipt_ref".into(),
                    ty: ColBindType::Text,
                    nullable: true,
                },
                ColMeta {
                    name: "updated_at_ms".into(),
                    ty: ColBindType::BigInt,
                    nullable: false,
                },
            ],
        },
        MigrationTableMeta {
            name: "custody_blob".to_owned(),
            org_col: "org_id".to_owned(),
            pk_cols: vec!["org_id".to_owned(), "blob_ref".to_owned()],
            conflict_cols: vec!["org_id".to_owned(), "blob_ref".to_owned()],
            bucket_col: "blob_ref".to_owned(),
            append_only_do_nothing: false,
            columns: vec![
                ColMeta {
                    name: "org_id".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "blob_ref".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "sha256_hex".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "content_type".into(),
                    ty: ColBindType::Text,
                    nullable: false,
                },
                ColMeta {
                    name: "size_bytes".into(),
                    ty: ColBindType::BigInt,
                    nullable: false,
                },
                ColMeta {
                    name: "payload_bytes".into(),
                    ty: ColBindType::Bytea,
                    nullable: false,
                },
                ColMeta {
                    name: "hold_mode".into(),
                    ty: ColBindType::Text,
                    nullable: true,
                },
                ColMeta {
                    name: "retain_until_epoch_secs".into(),
                    ty: ColBindType::BigInt,
                    nullable: true,
                },
                ColMeta {
                    name: "created_at".into(),
                    ty: ColBindType::Timestamptz,
                    nullable: false,
                },
            ],
        },
    ]
}

fn catalog_map() -> &'static HashMap<String, MigrationTableMeta> {
    static MAP: OnceLock<HashMap<String, MigrationTableMeta>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut map = HashMap::new();
        for spec in baseline_table_specs() {
            if !(spec.rls.tenant_scoped || spec.rls.shared_nullable_org) {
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

            let (pk_cols, conflict_cols) = if spec.name == "cmd_receipt" {
                (
                    vec!["org_id".to_owned(), "idempotency_key".to_owned()],
                    vec!["org_id".to_owned(), "idempotency_key".to_owned()],
                )
            } else {
                let pks: Vec<String> = spec.primary_key.iter().map(|s| (*s).to_owned()).collect();
                (pks.clone(), pks)
            };

            let bucket_col = match spec.name {
                "fin_entry_seal"
                | "fin_soft_post_admission"
                | "rpt_rollup_account_day"
                | "rpt_rollup_analytic_month"
                | "rpt_rollup_corr_month" => "entry_id",
                "fin_group_anchor" => "posting_group_id",
                "fin_period_lock" | "fin_tax_period_lock" => "period_id",
                "doc_number_sequence" | "accum_movement_clock" | "fin_journal_sequence" => "org_id",
                "inv_availability_slot" | "accum_generic_month_bucket" => "warehouse_id",
                "fin_storno_ceiling" => "orig_line_id",
                "fin_settlement_account_role" => "role_code",
                _ => "id",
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
                    pk_cols,
                    conflict_cols,
                    bucket_col,
                    columns,
                    append_only_do_nothing,
                },
            );
        }
        for extra in extra_table_metas() {
            map.insert(extra.name.clone(), extra);
        }
        map
    })
}

pub(crate) fn table_meta(table_name: &str) -> Result<&'static MigrationTableMeta, PgStoreError> {
    catalog_map().get(table_name).ok_or_else(|| {
        PgStoreError::CutoverAborted(format!(
            "unsupported or unmapped migration table `{table_name}` (fail-closed, 0 silent skips)"
        ))
    })
}

pub(super) fn s_opt(row: &Value, key: &str) -> Option<String> {
    match row.get(key) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(Value::Bool(b)) => Some(b.to_string()),
        Some(other) => Some(other.to_string()),
    }
}

pub(super) fn s_req(row: &Value, key: &str) -> Result<String, PgStoreError> {
    s_opt(row, key).ok_or_else(|| PgStoreError::Backend(format!("missing text col `{key}`")))
}

pub(super) fn i_req(row: &Value, key: &str) -> Result<i64, PgStoreError> {
    match row.get(key) {
        Some(Value::String(s)) => s
            .parse::<i64>()
            .map_err(|e| PgStoreError::Backend(format!("bad i64 string `{key}`={s}: {e}"))),
        Some(Value::Number(n)) => n
            .as_i64()
            .ok_or_else(|| PgStoreError::Backend(format!("bad i64 number `{key}`"))),
        _ => Err(PgStoreError::Backend(format!("missing i64 col `{key}`"))),
    }
}

pub(super) fn i_opt(row: &Value, key: &str) -> Result<Option<i64>, PgStoreError> {
    match row.get(key) {
        None | Some(Value::Null) => Ok(None),
        _ => i_req(row, key).map(Some),
    }
}

pub(super) fn b_req(row: &Value, key: &str) -> Result<bool, PgStoreError> {
    match row.get(key) {
        Some(Value::Bool(b)) => Ok(*b),
        Some(Value::Number(n)) => Ok(n.as_i64().unwrap_or(0) != 0),
        Some(Value::String(s)) => Ok(s == "true" || s == "1"),
        _ => Err(PgStoreError::Backend(format!("missing bool col `{key}`"))),
    }
}

pub(super) fn b_opt(row: &Value, key: &str) -> Result<Option<bool>, PgStoreError> {
    match row.get(key) {
        None | Some(Value::Null) => Ok(None),
        _ => b_req(row, key).map(Some),
    }
}

pub(super) fn portable_row(
    table: &str,
    mut value: Value,
    sqlite_text: bool,
) -> Result<Value, PgStoreError> {
    aifina_store_sqlite::migration_cdc::canonical_json_columns(table, &mut value, sqlite_text)
        .map_err(PgStoreError::Backend)?;
    Ok(stringify_row_numbers(value))
}
pub(super) fn parse_portable_row(
    table: &str,
    raw: &str,
    sqlite_text: bool,
) -> Result<Value, PgStoreError> {
    portable_row(
        table,
        serde_json::from_str(raw).map_err(|e| PgStoreError::Backend(format!("{table}: {e}")))?,
        sqlite_text,
    )
}

/// Reads all rows of `table_name` for `org_id` from PostgreSQL with `i64`s stringified.
pub async fn read_pg_table_canonical_rows(
    conn: &mut PgConnection,
    org_id: &str,
    table_name: &str,
    bucket_filter: Option<&str>,
) -> Result<Vec<Value>, PgStoreError> {
    let meta = table_meta(table_name)?;
    let order_csv = meta
        .pk_cols
        .iter()
        .map(|c| format!("t.{c} ASC"))
        .collect::<Vec<_>>()
        .join(", ");
    let proj = if meta.name == "core_organization" {
        "(to_jsonb(t) - 'placement_epoch' - 'write_fence_state')::text AS j"
    } else {
        "to_jsonb(t)::text AS j"
    };
    let sql = match bucket_filter {
        None => format!(
            "SELECT {proj} FROM public.{} t WHERE t.{} = $1 ORDER BY {order_csv}",
            meta.name, meta.org_col
        ),
        Some(_) => format!(
            "SELECT {proj} FROM public.{} t \
             WHERE t.{} = $1 AND substr(t.{}, strpos(t.{}, '_') + 1, 6) = $2 ORDER BY {order_csv}",
            meta.name, meta.org_col, meta.bucket_col, meta.bucket_col
        ),
    };

    let mut q = sqlx::query(AssertSqlSafe(sql)).bind(org_id);
    if let Some(bk) = bucket_filter {
        q = q.bind(bk);
    }
    let rows = q
        .fetch_all(conn)
        .await
        .map_err(|e| PgStoreError::Backend(format!("read_pg_table `{table_name}` failed: {e}")))?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let j_str: String = r.get("j");
        let val: Value = serde_json::from_str(&j_str)
            .map_err(|e| PgStoreError::Backend(format!("parse row json `{table_name}`: {e}")))?;
        out.push(portable_row(table_name, val, false)?);
    }
    Ok(out)
}

/// Fetches one PG pre-image row by primary key (if present), stringified for `hash_canonical_row_blake3`.
pub async fn fetch_pg_row_by_pk(
    conn: &mut PgConnection,
    org_id: &str,
    table_name: &str,
    pk: &Value,
) -> Result<Option<Value>, PgStoreError> {
    let meta = table_meta(table_name)?;
    let mut clauses = vec![format!("t.{} = $1", meta.org_col)];
    let mut bind_vals = Vec::new();
    let mut idx = 2usize;
    for pk_col in &meta.pk_cols {
        if pk_col == &meta.org_col {
            continue;
        }
        clauses.push(format!("t.{pk_col} = ${idx}"));
        bind_vals.push(s_req(pk, pk_col)?);
        idx += 1;
    }
    let proj = if meta.name == "core_organization" {
        "(to_jsonb(t) - 'placement_epoch' - 'write_fence_state')::text AS j"
    } else {
        "to_jsonb(t)::text AS j"
    };
    let sql = format!(
        "SELECT {proj} FROM public.{} t WHERE {}",
        meta.name,
        clauses.join(" AND ")
    );
    let mut q = sqlx::query(AssertSqlSafe(sql)).bind(org_id);
    for v in &bind_vals {
        q = q.bind(v);
    }
    let row = q
        .fetch_optional(conn)
        .await
        .map_err(|e| PgStoreError::Backend(format!("fetch_pg_row_by_pk `{table_name}`: {e}")))?;

    row.map(|r| {
        let s: String = r.get("j");
        parse_portable_row(table_name, &s, false)
    })
    .transpose()
}

/// Applies an idempotent upsert of `row` into PostgreSQL `table_name` (inside scoped `aifina_migrator` TX).
pub async fn upsert_pg_row(
    conn: &mut PgConnection,
    table_name: &str,
    row: &Value,
) -> Result<(), PgStoreError> {
    let meta = table_meta(table_name)?;
    let mut col_names: Vec<&str> = meta.columns.iter().map(|c| c.name.as_str()).collect();
    let mut placeholders: Vec<String> = meta
        .columns
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let p = i + 1;
            match c.ty {
                ColBindType::Numeric => format!("${p}::TEXT::NUMERIC"),
                ColBindType::Json => format!("${p}::TEXT::JSONB"),
                ColBindType::Bytea => format!("${p}::BYTEA"),
                ColBindType::Timestamptz => format!("${p}::TIMESTAMPTZ"),
                ColBindType::Xid8 => format!("${p}::TEXT::xid8"),
                ColBindType::Text | ColBindType::BigInt | ColBindType::Bool => format!("${p}"),
            }
        })
        .collect();
    // For brand-new `core_organization` rows on a target pod, seed fail-closed fenced defaults
    // (`placement_epoch = 1`, `write_fence_state = 'DRAINING_FREEZE'`); on conflict, NEVER
    // overwrite target's pod-local `placement_epoch` or `write_fence_state`.
    if meta.name == "core_organization" {
        col_names.push("placement_epoch");
        col_names.push("write_fence_state");
        placeholders.push("1".to_owned());
        placeholders.push("'DRAINING_FREEZE'".to_owned());
    }

    let conflict_csv = meta.conflict_cols.join(", ");
    let on_conflict_clause = if meta.append_only_do_nothing {
        format!("ON CONFLICT ({conflict_csv}) DO NOTHING")
    } else {
        let updates: Vec<String> = meta
            .columns
            .iter()
            .filter(|c| {
                !meta.conflict_cols.contains(&c.name) && c.name != "org_id" && c.name != "id"
            })
            .map(|c| format!("{n} = EXCLUDED.{n}", n = c.name))
            .collect();
        if updates.is_empty() {
            format!("ON CONFLICT ({conflict_csv}) DO NOTHING")
        } else {
            format!(
                "ON CONFLICT ({conflict_csv}) DO UPDATE SET {}",
                updates.join(", ")
            )
        }
    };

    let sql = format!(
        "INSERT INTO public.{} ({}) VALUES ({}) {}",
        meta.name,
        col_names.join(", "),
        placeholders.join(", "),
        on_conflict_clause
    );

    let mut q = sqlx::query(AssertSqlSafe(sql));
    for col in &meta.columns {
        match col.ty {
            ColBindType::BigInt => {
                if col.nullable {
                    q = q.bind(i_opt(row, &col.name)?);
                } else {
                    q = q.bind(i_req(row, &col.name)?);
                }
            }
            ColBindType::Bool => {
                if col.nullable {
                    q = q.bind(b_opt(row, &col.name)?);
                } else {
                    q = q.bind(b_req(row, &col.name)?);
                }
            }
            ColBindType::Text
            | ColBindType::Json
            | ColBindType::Numeric
            | ColBindType::Bytea
            | ColBindType::Timestamptz
            | ColBindType::Xid8 => {
                if col.nullable {
                    q = q.bind(s_opt(row, &col.name));
                } else if col.name == "sealed_by" {
                    q = q.bind(s_opt(row, &col.name).unwrap_or_else(|| "sys:migrator".to_owned()));
                } else if col.name == "tx_xid" {
                    q = q.bind(s_opt(row, &col.name).unwrap_or_else(|| "0".to_owned()));
                } else {
                    q = q.bind(s_req(row, &col.name)?);
                }
            }
        }
    }

    q.execute(conn)
        .await
        .map_err(|e| crate::tenant_tx::map_sqlx_error(e, &row_org_hint(row)))?;
    Ok(())
}

fn row_org_hint(row: &Value) -> String {
    row.get("org_id")
        .or_else(|| row.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("unknown_org")
        .to_owned()
}

/// Deletes one row by primary key in PostgreSQL.
pub async fn delete_pg_row(
    conn: &mut PgConnection,
    org_id: &str,
    table_name: &str,
    pk: &Value,
) -> Result<(), PgStoreError> {
    let meta = table_meta(table_name)?;
    let mut clauses = vec![format!("{} = $1", meta.org_col)];
    let mut bind_vals = Vec::new();
    let mut idx = 2usize;
    for pk_col in &meta.pk_cols {
        if pk_col == &meta.org_col {
            continue;
        }
        clauses.push(format!("{pk_col} = ${idx}"));
        bind_vals.push(s_req(pk, pk_col)?);
        idx += 1;
    }
    let sql = format!(
        "DELETE FROM public.{} WHERE {}",
        meta.name,
        clauses.join(" AND ")
    );
    let mut q = sqlx::query(AssertSqlSafe(sql)).bind(org_id);
    for v in &bind_vals {
        q = q.bind(v);
    }
    q.execute(conn)
        .await
        .map_err(|e| crate::tenant_tx::map_sqlx_error(e, org_id))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use aifina_schema_gen::baseline_table_specs;

    use super::{MIGRATION_TABLE_DAG, table_meta};

    #[test]
    fn migration_dag_covers_every_baseline_tenant_and_shared_table() {
        let dag_set: BTreeSet<&str> = MIGRATION_TABLE_DAG.iter().copied().collect();
        for spec in baseline_table_specs() {
            if spec.rls.tenant_scoped || spec.rls.shared_nullable_org {
                assert!(
                    dag_set.contains(spec.name),
                    "baseline table `{}` missing from MIGRATION_TABLE_DAG",
                    spec.name
                );
                assert!(table_meta(spec.name).is_ok());
            }
        }
        for op_tbl in [
            "sys_outbox",
            "sync_entity_changelog",
            "sys_external_effect_intent",
            "custody_blob",
        ] {
            assert!(dag_set.contains(op_tbl), "missing `{op_tbl}`");
            assert!(table_meta(op_tbl).is_ok());
        }
    }
}
