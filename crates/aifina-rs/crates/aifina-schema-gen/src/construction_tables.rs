//! Single-source Dual-DB schema for construction progress, stage acceptance, retainage,
//! customer-supplied tolling materials, and machinery allocation logs (`cns_*`).

use crate::{
    LogicalType::{
        BusinessDate as Date, CanonicalText as Text, MoneyMinorI64 as Int, PrefixedUlid as Id,
        QtyMicroI64 as Qty, UnixEpochMsI64 as Ts,
    },
    MutabilityPolicy::{AppendOnlyWorm, MutableTenant},
    TableSpec,
    dual_db_ddl_generator::{currency_code_with_default, ix, opt, req, tbl, uq},
};

/// Contract progress ledger header (`cns_contract_pbu2`).
pub const CONTRACT: &str = "cns_contract_pbu2";
/// Append-only bitemporal estimate revisions (`cns_contract_estimate_rev`).
pub const ESTIMATE_REV: &str = "cns_contract_estimate_rev";
/// Signed stage acceptance acts (`cns_ks2_act`).
pub const KS2_ACT: &str = "cns_ks2_act";
/// Warranty retainage header (`cns_retentions`).
pub const RETENTIONS: &str = "cns_retentions";
/// Append-only warranty retainage movement journal (`cns_retention_movement`).
pub const RETENTION_MOVEMENT: &str = "cns_retention_movement";
/// Customer-supplied tolling materials balance (`cns_davalsky_m15`).
pub const DAVALSKY_M15: &str = "cns_davalsky_m15";
/// Append-only machinery hours allocation log (`cns_machinery_esm7_log`).
pub const MACHINERY_ESM7: &str = "cns_machinery_esm7_log";

/// Ordered list of all 7 construction table names (parent-first FK order).
pub const TABLE_NAMES: [&str; 7] = [
    CONTRACT,
    ESTIMATE_REV,
    KS2_ACT,
    RETENTIONS,
    RETENTION_MOVEMENT,
    DAVALSKY_M15,
    MACHINERY_ESM7,
];

fn z_int(name: &'static str, check: &'static str) -> crate::ColumnSpec {
    req(name, Int).with_default("0", "0").with_check(check)
}
fn z_qty(name: &'static str, check: &'static str) -> crate::ColumnSpec {
    req(name, Qty).with_default("0", "0").with_check(check)
}

/// Parent-first [`TableSpec`] definitions shared by baseline migrations, SQLite upgrades, and PG19.
#[must_use]
pub fn tables() -> Vec<TableSpec> {
    let mutable = MutableTenant {
        allow_delete: false,
    };
    let cur = || currency_code_with_default("'RUB'");
    vec![
        tbl(
            CONTRACT,
            vec![
                req("contract_id", Id),
                req("contractor_role", Text).with_check("contractor_role IN ('GENERAL_CONTRACTOR','SUBCONTRACTOR','DEVELOPER')"),
                req("progress_method", Text).with_default("'COST_TO_COST'", "'COST_TO_COST'").with_check("progress_method IN ('COST_TO_COST')"),
                req("wip_alloc_method", Text).with_default("'ESTIMATE_SHARE'", "'ESTIMATE_SHARE'").with_check("wip_alloc_method IN ('ESTIMATE_SHARE','DIRECT_STAGE')"),
                cur(),
                req("estimate_rev_no", Int).with_default("1", "1").with_check("estimate_rev_no >= 1"),
                req("total_contract_rev_net_minor", Int).with_check("total_contract_rev_net_minor > 0"),
                req("expected_total_cost_minor", Int).with_check("expected_total_cost_minor > 0"),
                z_int("incurred_direct_cost_minor", "incurred_direct_cost_minor >= 0"),
                z_int("cum_billed_net_minor", "cum_billed_net_minor >= 0"),
                z_int("unbilled_asset_minor", "unbilled_asset_minor >= 0"),
                z_int("unbilled_net_minor", "unbilled_net_minor >= 0"),
                z_int("overbilled_liab_minor", "overbilled_liab_minor >= 0"),
                z_int("deferred_vat_minor", "deferred_vat_minor >= 0"),
                z_int("loss_provision_minor", "loss_provision_minor >= 0"),
                z_int("tax_wip_minor", "tax_wip_minor >= 0"),
                z_int("retainage_rate_bps", "retainage_rate_bps BETWEEN 0 AND 3000"),
                z_int("gen_service_fee_bps", "gen_service_fee_bps BETWEEN 0 AND 10000"),
                req("status", Text).with_default("'ACTIVE'", "'ACTIVE'").with_check("status IN ('ACTIVE','COMPLETED_CLOSED')"),
                req("created_at", Ts),
            ],
            mutable,
            vec![uq("uq_cns_contract_pbu2_contract", vec!["org_id", "contract_id"])],
        ),
        tbl(
            ESTIMATE_REV,
            vec![
                req("pbu2_contract_id", Id),
                req("contract_id", Id),
                req("rev_no", Int).with_check("rev_no >= 1"),
                req("effective_period", Text).with_check("length(effective_period) = 7"),
                cur(),
                req("contract_price_net_minor", Int).with_check("contract_price_net_minor > 0"),
                req("expected_total_cost_minor", Int).with_check("expected_total_cost_minor > 0"),
                req("smeta421_digest", Text).with_check("length(smeta421_digest) = 64"),
                req("created_at", Ts),
            ],
            AppendOnlyWorm,
            vec![uq("uq_cns_estimate_rev_period", vec!["org_id", "contract_id", "effective_period"])],
        ),
        tbl(
            KS2_ACT,
            vec![
                req("pbu2_contract_id", Id),
                req("stage_number", Int).with_check("stage_number >= 1"),
                req("act_number", Text),
                req("signed_on", Date),
                req("acceptance_mode", Text).with_default("'BILATERAL'", "'BILATERAL'").with_check("acceptance_mode IN ('BILATERAL','PARTIAL_WITH_PROTOCOL','UNILATERAL_753_4')"),
                cur(),
                req("claimed_net_minor", Int).with_check("claimed_net_minor > 0"),
                req("accepted_net_minor", Int).with_check("accepted_net_minor >= 0"),
                z_int("disputed_net_minor", "disputed_net_minor >= 0"),
                req("works_net_minor", Int).with_check("works_net_minor >= 0"),
                req("vat_full_minor", Int).with_check("vat_full_minor >= 0"),
                req("works_gross_minor", Int).with_check("works_gross_minor >= 0"),
                z_int("released_nu_wip_minor", "released_nu_wip_minor >= 0"),
                z_int("withheld_retainage_minor", "withheld_retainage_minor >= 0"),
                req("payable_ks3_minor", Int).with_check("payable_ks3_minor >= 0"),
                req("smeta421_digest", Text).with_check("length(smeta421_digest) = 64"),
                req("edo_envelope_ref", Text),
                opt("journal_entry_id", Id),
                req("created_at", Ts),
            ],
            mutable,
            vec![
                uq("uq_cns_ks2_act_stage", vec!["org_id", "pbu2_contract_id", "stage_number"]),
                ix("ix_cns_ks2_act_date", vec!["org_id", "signed_on"]),
            ],
        ),
        tbl(
            RETENTIONS,
            vec![
                req("ks2_act_id", Id),
                req("retention_side", Text).with_check("retention_side IN ('CONTRACTOR_ASSET','CUSTOMER_LIABILITY')"),
                cur(),
                req("retained_amount_minor", Int).with_check("retained_amount_minor > 0"),
                req("open_retained_minor", Int).with_check("open_retained_minor >= 0"),
                req("retainage_release_date", Date),
                opt("ukd_doc_id", Id),
                req("status", Text).with_default("'HELD_WARRANTY'", "'HELD_WARRANTY'").with_check("status IN ('HELD_WARRANTY','PARTIALLY_RELEASED','RELEASED_TO_AR_AP','PRICE_REDUCTION_UKD','DAMAGE_CLAIM_76_02','WRITTEN_OFF_LIMITATION')"),
                req("created_at", Ts),
            ],
            mutable,
            vec![ix("ix_cns_retentions_act", vec!["org_id", "ks2_act_id"])],
        ),
        tbl(
            RETENTION_MOVEMENT,
            vec![
                req("retention_id", Id),
                req("movement_kind", Text).with_check("movement_kind IN ('RELEASED_TO_AR_AP','PARTIALLY_RELEASED','PRICE_REDUCTION_UKD','DAMAGE_CLAIM_76_02','WRITTEN_OFF_LIMITATION')"),
                req("movement_date", Date),
                cur(),
                req("applied_minor", Int).with_check("applied_minor > 0"),
                req("open_after_minor", Int).with_check("open_after_minor >= 0"),
                opt("ukd_doc_id", Id),
                opt("journal_entry_id", Id),
                req("created_at", Ts),
            ],
            AppendOnlyWorm,
            vec![ix("ix_cns_ret_mov_parent", vec!["org_id", "retention_id", "created_at"])],
        ),
        tbl(
            DAVALSKY_M15,
            vec![
                req("pbu2_contract_id", Id),
                req("accounting_side", Text).with_check("accounting_side IN ('CONTRACTOR_OFF_BALANCE','CUSTOMER_TOLLING')"),
                req("m15_number", Text),
                req("transfer_date", Date),
                req("item_code", Text),
                cur(),
                req("transferred_qty_micro", Qty).with_check("transferred_qty_micro > 0"),
                z_qty("consumed_qty_micro", "consumed_qty_micro >= 0"),
                z_qty("returned_qty_micro", "returned_qty_micro >= 0"),
                z_qty("bought_out_qty_micro", "bought_out_qty_micro >= 0"),
                z_qty("overrun_qty_micro", "overrun_qty_micro >= 0"),
                req("collateral_value_minor", Int).with_check("collateral_value_minor >= 0"),
                opt("journal_entry_id", Id),
                req("created_at", Ts),
            ],
            mutable,
            vec![uq("uq_cns_davalsky_m15_ref", vec!["org_id", "pbu2_contract_id", "m15_number", "item_code"])],
        ),
        tbl(
            MACHINERY_ESM7,
            vec![
                req("pbu2_contract_id", Id),
                req("log_date", Date),
                req("machine_code", Text),
                req("machine_hours_milli", Qty).with_check("machine_hours_milli > 0"),
                cur(),
                req("allocated_cost_minor", Int).with_check("allocated_cost_minor >= 0"),
                req("created_at", Ts),
            ],
            AppendOnlyWorm,
            vec![ix("ix_cns_esm7_contract_date", vec!["org_id", "pbu2_contract_id", "log_date"])],
        ),
    ]
}

pub(crate) fn constraints(name: &str, out: &mut String) {
    let extra = match name {
        CONTRACT => concat!(
            ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, contract_id) REFERENCES cat_contract (org_id, id) ON DELETE RESTRICT",
            ",\n    CHECK (unbilled_asset_minor = 0 OR overbilled_liab_minor = 0)",
        ),
        ESTIMATE_REV => concat!(
            ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, pbu2_contract_id) REFERENCES cns_contract_pbu2 (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, contract_id) REFERENCES cat_contract (org_id, id) ON DELETE RESTRICT",
        ),
        KS2_ACT => concat!(
            ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, pbu2_contract_id) REFERENCES cns_contract_pbu2 (org_id, id) ON DELETE RESTRICT",
            ",\n    CHECK (accepted_net_minor <= claimed_net_minor)",
            ",\n    CHECK (disputed_net_minor = claimed_net_minor - accepted_net_minor)",
            ",\n    CHECK (works_net_minor = accepted_net_minor)",
            ",\n    CHECK (works_net_minor + vat_full_minor = works_gross_minor)",
            ",\n    CHECK (payable_ks3_minor = works_gross_minor - withheld_retainage_minor)",
        ),
        RETENTIONS => concat!(
            ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, ks2_act_id) REFERENCES cns_ks2_act (org_id, id) ON DELETE RESTRICT",
            ",\n    CHECK (open_retained_minor <= retained_amount_minor)",
            ",\n    CHECK (status <> 'PRICE_REDUCTION_UKD' OR ukd_doc_id IS NOT NULL)",
        ),
        RETENTION_MOVEMENT => concat!(
            ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, retention_id) REFERENCES cns_retentions (org_id, id) ON DELETE RESTRICT",
            ",\n    CHECK (movement_kind <> 'PRICE_REDUCTION_UKD' OR ukd_doc_id IS NOT NULL)",
        ),
        DAVALSKY_M15 => concat!(
            ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, pbu2_contract_id) REFERENCES cns_contract_pbu2 (org_id, id) ON DELETE RESTRICT",
            ",\n    CHECK (consumed_qty_micro + returned_qty_micro + bought_out_qty_micro <= transferred_qty_micro)",
        ),
        MACHINERY_ESM7 => concat!(
            ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, pbu2_contract_id) REFERENCES cns_contract_pbu2 (org_id, id) ON DELETE RESTRICT",
        ),
        _ => return,
    };
    out.push_str(extra);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DualDbDdlCompiler, SchemaGenError, baseline_table_specs};

    #[test]
    fn construction_dual_db_schema_and_rls() -> Result<(), SchemaGenError> {
        let specs = baseline_table_specs();
        let policy = include_str!(
            "../../../../../infra/pg19/migrations/0002_8guc_initplan_helpers_and_paired_rls_installer.sql"
        );
        for t in [
            "ENABLE ROW LEVEL SECURITY",
            "FORCE ROW LEVEL SECURITY",
            "TO axioma_app",
        ] {
            assert!(policy.contains(t), "missing {t}");
        }
        let worms = [ESTIMATE_REV, RETENTION_MOVEMENT, MACHINERY_ESM7];
        for (name, chk, fk) in [
            (
                CONTRACT,
                "unbilled_asset_minor = 0 OR overbilled_liab_minor = 0",
                "REFERENCES cat_contract (org_id, id)",
            ),
            (
                ESTIMATE_REV,
                "expected_total_cost_minor > 0",
                "REFERENCES cns_contract_pbu2 (org_id, id)",
            ),
            (
                KS2_ACT,
                "payable_ks3_minor = works_gross_minor - withheld_retainage_minor",
                "REFERENCES cns_contract_pbu2 (org_id, id)",
            ),
            (
                RETENTIONS,
                "status <> 'PRICE_REDUCTION_UKD' OR ukd_doc_id IS NOT NULL",
                "REFERENCES cns_ks2_act (org_id, id)",
            ),
            (
                RETENTION_MOVEMENT,
                "movement_kind <> 'PRICE_REDUCTION_UKD' OR ukd_doc_id IS NOT NULL",
                "REFERENCES cns_retentions (org_id, id)",
            ),
            (
                DAVALSKY_M15,
                "consumed_qty_micro + returned_qty_micro + bought_out_qty_micro <= transferred_qty_micro",
                "REFERENCES cns_contract_pbu2 (org_id, id)",
            ),
            (
                MACHINERY_ESM7,
                "machine_hours_milli > 0",
                "REFERENCES cns_contract_pbu2 (org_id, id)",
            ),
        ] {
            let spec = specs.iter().find(|t| t.name == name).ok_or_else(|| {
                SchemaGenError::InvalidTableSpec {
                    table: name.into(),
                    detail: "missing".into(),
                }
            })?;
            let (pg, sq) = (
                DualDbDdlCompiler::compile_pg19(spec)?,
                DualDbDdlCompiler::compile_sqlite_strict(spec)?,
            );
            assert!(pg.contains(&format!(
                "CALL axioma.install_paired_force_rls('public', '{name}', 'org_id'"
            )));
            assert!(sq.contains(") STRICT;"));
            for ddl in [&pg, &sq] {
                assert!(
                    ddl.contains(chk)
                        && ddl.contains(fk)
                        && ddl.contains("REFERENCES core_organization (id)")
                );
            }
            if worms.contains(&name) {
                assert!(
                    pg.contains("BEFORE UPDATE OR DELETE")
                        && sq.contains("BEFORE UPDATE")
                        && sq.contains("BEFORE DELETE")
                );
            }
        }
        Ok(())
    }
}
