use std::collections::HashMap;
use std::sync::OnceLock;

use super::operational_tables::extra_table_metas;
use crate::pool_factory::PgStoreError;
use aifina_schema_gen::{LogicalType, MutabilityPolicy, baseline_table_specs};

/// Canonical topological order for migrating 100% of tenant tables (`fin_journal_entry` +
/// `fin_journal_line` precede `fin_entry_seal` so SQLite's `BEFORE INSERT` balance/seal trigger
/// succeeds alongside PG's `DEFERRABLE INITIALLY DEFERRED` FK).
/// Global catalogs belong to the destination and are never copied with an organization.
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
    "cst_entity_def",
    "cst_field_def",
    "cst_lines",
    "cst_ref_edges",
    "cst_reg_movements",
    "studio_schema_revision",
    "studio_schema_head",
    "studio_index_job",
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
    "imp_migration_run",
    "imp_identity_map",
    "imp_account_map",
    "imp_onec_osv_staging",
    "imp_anomaly",
    "imp_subledger_opening",
    "imp_doc_sync_state",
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
    "rpt_bucket_delta",
    "rpt_turnover_bucket",
    "fin_period_close",
    // Historical payroll is validated on insert and must precede its period lock.
    "hr_pii_vault",
    "hr_person",
    "hr_staffing_slot",
    "hr_employment",
    "hr_position_occupancy",
    "hr_avg_earnings_12m",
    "hr_efs1_outbox",
    "hr_efs1_delivery_claim",
    "pay_calc_register",
    "pay_npd_receipt",
    "hr_leave_working_year_ledger",
    "pay_sedo_eln_case",
    "pay_sedo_message_log",
    "pay_vacation_reserve_9601_snap",
    "pay_earnings_posting",
    "fin_period_lock",
    "fin_statutory_policy_version",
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
    // Opening lots and movements are the sources of valuation and stock reconciliation.
    "inv_cost_lot",
    "inv_stock_movement",
    "inv_movement_sequence",
    "inv_cost_lot_state",
    "inv_cost_consumption",
    "inv_cost_adjustment",
    "inv_lot_lineage",
    "inv_short_position",
    "inv_short_position_cover",
    "inv_unbilled_receipt_link",
    "inv_cost_adjustment_allocation",
    "inv_stocktake",
    "inv_stocktake_line",
    "inv_sscc_container",
    "inv_marking_unit",
    "inv_customs_batch",
    "inv_rnpt_report_entry",
    // Primary documents and signed EDO envelopes depend on the document header and HR vault.
    "doc_primary_header",
    "doc_primary_line",
    "doc_supplier_item_map",
    "doc_primary_dedup_idx",
    "doc_advance_invoice_link",
    "doc_line_marking_trace",
    "doc_edo_sync_cursor",
    "doc_edo_envelope",
    "doc_edo_artifact",
    "doc_edo_delivery",
    "doc_ukep_challenge",
    "doc_mchd_registry",
    "doc_mchd_cache",
    "doc_ukep_signature",
    "local_cades_enhance_queue",
    // Tax, RegC, Sync, Fiscal, Print
    "tax_pack_install",
    "tax_regime",
    "tax_filing_unit",
    "tax_rule",
    "tax_period_lock",
    "tax_event",
    "tax_ledger_entry",
    "tax_entry_tag",
    // Both books reference invoices and sealed entries. Rate rows reference a book,
    // and an advance clearance references its purchase-book row and settlement leg.
    "ru_vat_invoice",
    "ru_vat_purchase_book",
    "ru_vat_sales_book",
    "ru_vat_book_line_rate",
    "ru_vat_deduction_cap",
    "ru_vat_advance_ledger",
    "ru_vat_advance_clear",
    "ru_vat_separate_prop",
    "tax_threshold_state",
    "tax_return_snapshot",
    "tax_return_file",
    "tax_control_finding",
    "tax_pack_apply_log",
    "tax_amendment_proposal",
    "bnk_connection",
    "bnk_account",
    "bnk_sbp_qr",
    "bnk_sync_job",
    "bnk_provider_quota",
    "bnk_statement_import",
    "bnk_statement_tx",
    "procurement_contract",
    "procurement_event_log",
    "treasury_shield_incident",
    "agt_session",
    "agt_run",
    "agt_confirmation_tokens",
    "agt_events",
    "cllm_metering_records",
    "agt_taint_envelope",
    "agt_scenario_runs",
    "agt_idempotency_records",
    "agt_bank_grant_terms",
    "org_categorization_memory",
    "pty_due_diligence_check",
    "finbridge_stream",
    "finbridge_economic_identity",
    "finbridge_quarantine",
    "finbridge_delivery",
    "finbridge_inbox_fact",
    "finbridge_fact_posting_group",
    "finbridge_balance",
    "finbridge_deferred_rev_schedule",
    "finbridge_installment",
    "finbridge_schedule_adjustment",
    "finbridge_recognition",
    "finbridge_posting_provenance",
    "finbridge_acc62_recon",
    "resto_shift_report",
    "resto_kitchen_consumption_doc",
    "resto_catering_149_status",
    "bnk_daily_balance",
    "bnk_cat_rule",
    "bnk_payment_order_58n",
    "bnk_acquiring_batch",
    "bnk_acquiring_receipt",
    "bnk_acquiring_slip",
    "trs_bdds_limit",
    "trs_budget_scope",
    "trs_payment_request",
    "trs_payment_instruction",
    "trs_financial_contract",
    "trs_contract_schedule",
    "trs_cash_forecast_snap",
    "ru_tax_submission_outbox",
    "ru_tks_docflow",
    "ru_tks_demand",
    "ru_tks_demand_item_submission",
    "fa_asset",
    "fa_asset_revision",
    "fa_lease_contract",
    "fa_lease_schedule",
    "fa_lease_state",
    "cip_cost_item_08",
    "fa_nu_nonlinear_pool",
    "fa_depreciation_entry",
    "doc_archive_manifest",
    "doc_archive_artifact",
    "doc_archive_evidence",
    "ru_tks_demand_archive_response",
    "ru_tks_demand_archive_item",
    "regcloud_source_cursor",
    "regcloud_raw_act",
    "regcloud_norm_diff",
    "regcloud_candidate_patch",
    "regcloud_shadow_run",
    "regcloud_hitl_review",
    "regcloud_tuf_ceremony",
    "ru_usn_kudir_lot_lattice",
    "ru_usn_lot_event",
    "ru_usn_kudir_entry",
    "ru_tax_loss_pool",
    "ru_ausn_monthly_settlement",
    "ru_patent_registry",
    "tax_obligation",
    // The attendance inbox references the obligation and is the parent of both detail tables.
    "seam_attendance_inbox",
    "pay_timesheet_t13",
    "pay_retro_recalc_queue",
    "pay_revision_result",
    "pay_time_claim_day",
    "pay_retro_advance_balance",
    "pay_employee_kedo_consent",
    "hr_pay_period_tranche",
    "pay_ndfl_ledger",
    "pay_pit_deduction_ledger",
    "pay_contrib_rsv_buckets_ledger",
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
    // P10-P12 payroll, Studio promote, marketplace sellers, construction, holding and RegHub.
    "pay_gl_subledger_link",
    "pay_garnishment_order",
    "pay_fssp_withholding_log",
    "pay_bank_salary_registry",
    "pay_eio_imputed_mrot_ledger",
    "studio_promote_run",
    "ext_physical_name_map",
    "mkt_seller_account",
    "mkt_seller_report",
    "mkt_seller_report_line",
    "mkt_payout_reconciliation",
    "mkt_reward_netting_period",
    "mkt_eaeu_customs_stat_queue",
    "mkt_eaeu_import_statement_165nk",
    "cns_contract_pbu2",
    "cns_contract_estimate_rev",
    "cns_ks2_act",
    "cns_retentions",
    "cns_retention_movement",
    "cns_davalsky_m15",
    "cns_machinery_esm7_log",
    "grp_perimeter",
    "grp_ownership_share",
    "grp_sku_crosswalk",
    "grp_ic_mirror_link",
    "grp_intercompany_pair",
    "grp_lot_group_cost",
    "grp_fa_ic_transfer",
    "grp_vgo_elimination",
    "reghub_org_installation",
    "work_step_log",
    "reghub_mor_order_ledger",
    "reghub_fee_layer",
    "reghub_vendor_settlement",
    "reghub_payout_holdback",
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
