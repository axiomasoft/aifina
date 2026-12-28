//! Single-source Dual-DB schema for holding consolidation (`grp_*`, PG 19 FORCE RLS & SQLite STRICT).

use crate::{
    LogicalType::{
        BoolFlag as Bool, BusinessDate as Date, CanonicalText as Text, MoneyMinorI64 as Minor,
        PrefixedUlid as Id, QtyMicroI64 as Qty, SignedJcsText as Jcs, UnixEpochMsI64 as Int,
    },
    MutabilityPolicy::{AppendOnlyWorm, MutableTenant},
    RlsConfig, TableSpec,
    dual_db_ddl_generator::{ix, opt, req, tbl, uq},
};

/// Ordered names of all 8 holding consolidation tables.
pub const HOLDING_TABLES: [&str; 8] = [
    "grp_perimeter",
    "grp_ownership_share",
    "grp_sku_crosswalk",
    "grp_ic_mirror_link",
    "grp_intercompany_pair",
    "grp_lot_group_cost",
    "grp_fa_ic_transfer",
    "grp_vgo_elimination",
];

const CUR: &str = "length(currency) = 3 AND upper(currency) = currency";
const VGO: &str = "vgo_class IN ('TURNOVER_AND_TAX','INVENTORY_AND_FIXED_ASSET_URP','LOANS_AND_INTEREST','INTERCOMPANY_LEASE','TRANSLATION_DIVIDENDS_AND_NCI')";
const MATCH: &str = "match_status IN ('MATCHED_EXACT','MATCHED_ASYMMETRIC_NON_RECOVERABLE_TAX','MATCHED_PARTIAL_TAX_CREDIT','TIMING_CASH_TRANSIT','TIMING_GOODS_TRANSIT','UNRESOLVED_DIFF')";

/// Dependency-ordered holding tables shared by baseline generation and forward migrations.
#[must_use]
pub fn tables() -> Vec<TableSpec> {
    let mut_ = MutableTenant {
        allow_delete: false,
    };
    let ge0 = |n| {
        req(n, Minor).with_check(match n {
            "seller_net_minor" => "seller_net_minor >= 0",
            "seller_tax_minor" => "seller_tax_minor >= 0",
            "buyer_net_minor" => "buyer_net_minor >= 0",
            "buyer_deducted_tax_minor" => "buyer_deducted_tax_minor >= 0",
            "buyer_capitalized_tax_minor" => "buyer_capitalized_tax_minor >= 0",
            "lot_remaining_cost_minor" => "lot_remaining_cost_minor >= 0",
            "c_ext_rem_minor" => "c_ext_rem_minor >= 0",
            "vat_cap_rem_minor" => "vat_cap_rem_minor >= 0",
            "urp_rem_minor" => "urp_rem_minor >= 0",
            "internal_gain_minor" => "internal_gain_minor >= 0",
            _ => "remaining_gain_minor >= 0",
        })
    };
    vec![
        tbl(
            "grp_perimeter",
            vec![
                req("member_org_id", Id),
                req("root_filing_unit_id", Id),
                opt("parent_filing_unit_id", Id),
                req("functional_currency", Text).with_check(
                    "length(functional_currency) = 3 AND upper(functional_currency) = functional_currency",
                ),
                req("is_elimination_entity", Bool).with_default("FALSE", "0"),
                req("effective_from", Date),
                opt("effective_to", Date),
            ],
            mut_,
            vec![ix("grp_perimeter_root_idx", vec!["org_id", "root_filing_unit_id"])],
        ),
        tbl(
            "grp_ownership_share",
            vec![
                req("parent_org_id", Id),
                req("child_org_id", Id),
                req("ownership_bps", Int).with_check("ownership_bps BETWEEN 0 AND 10000"),
                req("effective_from", Date),
                opt("effective_to", Date),
            ],
            mut_,
            vec![uq(
                "grp_ownership_share_pair_uq",
                vec!["org_id", "parent_org_id", "child_org_id", "effective_from"],
            )],
        ),
        tbl(
            "grp_sku_crosswalk",
            vec![
                req("seller_org_id", Id),
                req("seller_sku_id", Id),
                req("buyer_org_id", Id),
                req("buyer_sku_id", Id),
            ],
            mut_,
            vec![],
        ),
        tbl(
            "grp_ic_mirror_link",
            vec![
                req("ic_link_id", Id),
                req("seller_org_id", Id),
                req("seller_doc_id", Id),
                req("buyer_org_id", Id),
                req("buyer_draft_id", Id),
                req("normalized_contract_ref", Text)
                    .with_check("length(trim(normalized_contract_ref)) > 0"),
                req("mirror_status", Text)
                    .with_check("mirror_status IN ('MIRROR_PENDING_ACCEPT','ACCEPTED','REJECTED')"),
                req("created_at_ms", Int),
            ],
            mut_,
            vec![ix("grp_ic_mirror_buyer_idx", vec!["org_id", "buyer_org_id", "mirror_status"])],
        ),
        tbl(
            "grp_intercompany_pair",
            vec![
                req("posting_period", Text).with_check("length(posting_period) = 7"),
                req("ic_link_id", Id),
                opt("mirror_link_id", Id),
                req("vgo_class", Text).with_check(VGO),
                req("seller_org_id", Id),
                req("buyer_org_id", Id),
                req("seller_filing_unit_id", Id),
                req("buyer_filing_unit_id", Id),
                req("currency", Text).with_check(CUR),
                ge0("seller_net_minor"),
                ge0("seller_tax_minor"),
                ge0("buyer_net_minor"),
                ge0("buyer_deducted_tax_minor"),
                ge0("buyer_capitalized_tax_minor"),
                req("fx_cutoff_diff_91_minor", Minor).with_default("0", "0"),
                req("unresolved_diff_minor", Minor).with_default("0", "0"),
                req("match_status", Text).with_check(MATCH),
            ],
            mut_,
            vec![ix("grp_ic_pair_period_status_idx", vec!["org_id", "posting_period", "match_status"])],
        ),
        TableSpec {
            schema: "public",
            name: "grp_lot_group_cost",
            columns: vec![
                req("org_id", Id),
                req("member_org_id", Id),
                req("cost_lot_id", Id),
                req("currency", Text).with_check(CUR),
                req("remaining_qty_micro", Qty).with_check("remaining_qty_micro >= 0"),
                ge0("lot_remaining_cost_minor"),
                ge0("c_ext_rem_minor"),
                ge0("vat_cap_rem_minor"),
                ge0("urp_rem_minor"),
                req("group_impairment_rem_minor", Minor)
                    .with_default("0", "0")
                    .with_check("group_impairment_rem_minor >= 0"),
                req("upstream_nci_share_bps", Int)
                    .with_default("0", "0")
                    .with_check("upstream_nci_share_bps BETWEEN 0 AND 9999"),
                req("origin_ic_chain_jcs", Jcs).with_default("'[]'", "'[]'"),
            ],
            primary_key: vec!["org_id", "member_org_id", "cost_lot_id"],
            mutability: mut_,
            rls: RlsConfig::tenant(),
            indexes: vec![ix("grp_lot_group_cost_member_idx", vec!["org_id", "member_org_id"])],
            sync_class: crate::SyncClass::ClassBDocuments,
            dialect_scope: crate::DialectScope::DualDb,
            constraints: vec![],
        },
        tbl(
            "grp_fa_ic_transfer",
            vec![
                req("seller_org_id", Id),
                req("buyer_org_id", Id),
                req("asset_id", Id),
                req("transfer_date", Date),
                req("currency", Text).with_check(CUR),
                ge0("internal_gain_minor"),
                req("amortized_gain_minor", Minor)
                    .with_default("0", "0")
                    .with_check("amortized_gain_minor >= 0"),
                ge0("remaining_gain_minor"),
                req("useful_life_months", Int).with_check("useful_life_months > 0"),
            ],
            mut_,
            vec![uq("grp_fa_ic_transfer_asset_uq", vec!["org_id", "buyer_org_id", "asset_id"])],
        ),
        tbl(
            "grp_vgo_elimination",
            vec![
                req("snapshot_id", Id),
                opt("prior_snapshot_reversal_id", Id),
                req("ic_pair_id", Id),
                req("posting_period", Text).with_check("length(posting_period) = 7"),
                req("vgo_class", Text).with_check(VGO),
                req("book_code", Text).with_check("book_code = 'MGMT_ELIM'"),
                req("eliminated_entry_id", Id),
                req("payload_sha256_hex", Text).with_check("length(payload_sha256_hex) = 64"),
                opt("auto_reverse_on", Date),
                req("created_at_ms", Int),
            ],
            AppendOnlyWorm,
            vec![
                uq("grp_vgo_elim_snapshot_pair_uq", vec!["org_id", "snapshot_id", "ic_pair_id", "vgo_class"]),
                // Serves the latest-prior-snapshot lookup in `post_elimination_snapshot`
                // (`ORDER BY created_at_ms DESC LIMIT 1` per pair/period/class) and the pair FK.
                ix(
                    "grp_vgo_elim_pair_latest_idx",
                    vec!["org_id", "ic_pair_id", "posting_period", "vgo_class", "created_at_ms"],
                ),
            ],
        ),
    ]
}

pub(crate) fn append_constraints(name: &str, ddl: &mut String) {
    let sql = match name {
        "grp_perimeter" => {
            ",\n    UNIQUE (org_id, member_org_id),\n    FOREIGN KEY (org_id) REFERENCES core_organization (id),\n    FOREIGN KEY (member_org_id) REFERENCES core_organization (id),\n    CHECK (effective_to IS NULL OR effective_to >= effective_from)"
        }
        "grp_ownership_share" => {
            ",\n    FOREIGN KEY (org_id, parent_org_id) REFERENCES grp_perimeter (org_id, member_org_id),\n    FOREIGN KEY (org_id, child_org_id) REFERENCES grp_perimeter (org_id, member_org_id),\n    CHECK (parent_org_id <> child_org_id),\n    CHECK (effective_to IS NULL OR effective_to >= effective_from)"
        }
        "grp_sku_crosswalk" => {
            ",\n    UNIQUE (org_id, seller_org_id, seller_sku_id, buyer_org_id),\n    FOREIGN KEY (org_id, seller_org_id) REFERENCES grp_perimeter (org_id, member_org_id),\n    FOREIGN KEY (org_id, buyer_org_id) REFERENCES grp_perimeter (org_id, member_org_id),\n    CHECK (seller_org_id <> buyer_org_id)"
        }
        "grp_ic_mirror_link" => {
            ",\n    UNIQUE (org_id, ic_link_id),\n    FOREIGN KEY (org_id, seller_org_id) REFERENCES grp_perimeter (org_id, member_org_id),\n    FOREIGN KEY (org_id, buyer_org_id) REFERENCES grp_perimeter (org_id, member_org_id),\n    FOREIGN KEY (buyer_org_id, buyer_draft_id) REFERENCES doc_draft_entry (org_id, id),\n    CHECK (seller_org_id <> buyer_org_id)"
        }
        "grp_intercompany_pair" => {
            ",\n    UNIQUE (org_id, posting_period, ic_link_id, vgo_class),\n    FOREIGN KEY (org_id, seller_org_id) REFERENCES grp_perimeter (org_id, member_org_id),\n    FOREIGN KEY (org_id, buyer_org_id) REFERENCES grp_perimeter (org_id, member_org_id),\n    FOREIGN KEY (seller_org_id, seller_filing_unit_id) REFERENCES tax_filing_unit (org_id, id),\n    FOREIGN KEY (buyer_org_id, buyer_filing_unit_id) REFERENCES tax_filing_unit (org_id, id),\n    FOREIGN KEY (org_id, mirror_link_id) REFERENCES grp_ic_mirror_link (org_id, id),\n    CHECK (seller_org_id <> buyer_org_id)"
        }
        "grp_lot_group_cost" => {
            ",\n    FOREIGN KEY (org_id, member_org_id) REFERENCES grp_perimeter (org_id, member_org_id),\n    FOREIGN KEY (member_org_id, cost_lot_id) REFERENCES inv_cost_lot_state (org_id, id),\n    CHECK (c_ext_rem_minor + vat_cap_rem_minor + urp_rem_minor = lot_remaining_cost_minor)"
        }
        "grp_fa_ic_transfer" => {
            ",\n    FOREIGN KEY (org_id, seller_org_id) REFERENCES grp_perimeter (org_id, member_org_id),\n    FOREIGN KEY (org_id, buyer_org_id) REFERENCES grp_perimeter (org_id, member_org_id),\n    FOREIGN KEY (buyer_org_id, asset_id) REFERENCES fa_asset (org_id, id),\n    CHECK (seller_org_id <> buyer_org_id),\n    CHECK (amortized_gain_minor + remaining_gain_minor = internal_gain_minor)"
        }
        "grp_vgo_elimination" => {
            ",\n    CHECK (book_code = 'MGMT_ELIM'),\n    FOREIGN KEY (org_id, ic_pair_id) REFERENCES grp_intercompany_pair (org_id, id),\n    FOREIGN KEY (org_id, eliminated_entry_id, book_code) REFERENCES fin_journal_entry (org_id, id, book_code)"
        }
        _ => "",
    };
    ddl.push_str(sql);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DualDbDdlCompiler, baseline_table_specs, compile_all_pg19_migration};

    #[test]
    fn holding_dual_db_schema_fk_and_rls() -> Result<(), Box<dyn std::error::Error>> {
        let specs = baseline_table_specs();
        let full_pg = compile_all_pg19_migration(&specs)?;
        assert!(full_pg.contains("TO axioma_app"));
        let jrn = specs
            .iter()
            .find(|s| s.name == "fin_journal_entry")
            .ok_or("fin_journal_entry")?;
        for ddl in [
            DualDbDdlCompiler::compile_pg19(jrn)?,
            DualDbDdlCompiler::compile_sqlite_strict(jrn)?,
        ] {
            assert!(ddl.contains("CREATE UNIQUE INDEX IF NOT EXISTS fin_entry_book_uq"));
            assert!(ddl.contains("(org_id, id, book_code)"));
        }
        for name in HOLDING_TABLES {
            let spec = specs.iter().find(|s| s.name == name).ok_or(name)?;
            let (pg, sq) = (
                DualDbDdlCompiler::compile_pg19(spec)?,
                DualDbDdlCompiler::compile_sqlite_strict(spec)?,
            );
            let rls = format!("CALL axioma.install_paired_force_rls('public', '{name}', 'org_id'");
            assert!(pg.contains(&rls) && full_pg.contains(&rls) && sq.contains("STRICT"));
            for ddl in [&pg, &sq] {
                if name == "grp_intercompany_pair" {
                    assert!(
                        ddl.contains("UNIQUE (org_id, posting_period, ic_link_id, vgo_class)")
                            && ddl.contains("CHECK (seller_org_id <> buyer_org_id)")
                    );
                } else if name == "grp_lot_group_cost" {
                    assert!(ddl.contains("c_ext_rem_minor + vat_cap_rem_minor + urp_rem_minor = lot_remaining_cost_minor") && ddl.contains("REFERENCES inv_cost_lot_state (org_id, id)"));
                } else if name == "grp_vgo_elimination" {
                    assert!(ddl.contains("CHECK (book_code = 'MGMT_ELIM')") && ddl.contains("FOREIGN KEY (org_id, eliminated_entry_id, book_code) REFERENCES fin_journal_entry (org_id, id, book_code)"));
                }
            }
        }
        Ok(())
    }
}
