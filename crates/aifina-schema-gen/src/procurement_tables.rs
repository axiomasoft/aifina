//! Earmarked contracts, immutable procurement milestones and statement quarantine.
use crate::{
    LogicalType::{
        BusinessDate, CanonicalText as Text, MoneyMinorI64 as Minor, PrefixedUlid as Id,
        SignedJcsText as Jcs, UnixEpochMsI64 as Int,
    },
    MutabilityPolicy, TableSpec,
    dual_db_ddl_generator::{currency_code_with_default, ix, opt, req, tbl, uq},
};

pub(super) fn tables() -> Vec<TableSpec> {
    let mutable = MutabilityPolicy::MutableTenant {
        allow_delete: false,
    };
    vec![
        tbl("procurement_contract", vec![
            req("tenant_id", Id), req("local_contract_id", Id), req("external_uuid", Text),
            req("regime", Text).with_check("regime IN ('44FZ','223FZ','275FZ')"),
            req("mode", Text).with_check("mode IN ('TREASURY_LS_44FZ','BANK_SUPPORT_223FZ','SPECIAL_55_IGK_275FZ')"),
            req("role", Text).with_check("role IN ('HEAD_CONTRACTOR','SUBCONTRACTOR_BUYER','SUBCONTRACTOR_SUPPLIER')"),
            req("registry_number", Text), req("igk_code", Text), opt("account_id", Id), currency_code_with_default("'RUB'"),
            req("contract_total_minor", Minor).with_check("contract_total_minor >= 0"),
            req("advance_target_minor", Minor).with_check("advance_target_minor BETWEEN 0 AND contract_total_minor"),
            req("bid_security_minor", Minor).with_check("bid_security_minor >= 0"),
            req("confirmed_profit_minor", Minor).with_check("confirmed_profit_minor BETWEEN 0 AND contract_total_minor").with_default("0","0"),
            req("allowlist_jcs", Jcs), req("effective_on", BusinessDate), opt("accepted_on", BusinessDate), req("updated_at_ms", Int),
            req("status", Text).with_check("status IN ('BID_LOCKED','ACTIVE_EXECUTION','EIS_ACCEPTED','CLOSED')"),
        ], mutable, vec![
            uq("procurement_external_uuid_uq",vec!["org_id","external_uuid"]),
            uq("procurement_local_contract_uq",vec!["org_id","local_contract_id"]),
            ix("procurement_igk_role_idx",vec!["org_id","igk_code","role"]),
            ix("procurement_account_idx",vec!["org_id","account_id"]),
        ]),
        tbl("procurement_event_log", vec![
            req("contract_id",Id),req("event_kind",Text).with_check("event_kind IN ('BID_SECURITY_LOCKED','CONTRACT_AWARDED','EIS_ACCEPTANCE_SIGNED')"),
            req("digest",Text).with_check("length(digest)=64"),req("recorded_at_ms",Int),
            req("result_jcs",Jcs),opt("posting_entry_id",Id),
        ], MutabilityPolicy::AppendOnlyWorm,vec![
            uq("procurement_digest_uq",vec!["org_id","digest"]),
            uq("procurement_milestone_uq",vec!["org_id","contract_id","event_kind"]),
        ]),
        tbl("treasury_shield_incident",vec![
            req("statement_tx_id",Id),req("reason",Text),req("category",Text).with_check("category='IGK_EXTERNAL_VIOLATION'"),
            req("status",Text).with_check("status IN ('OPEN','RESOLVED')"),
        ],mutable,vec![uq("treasury_shield_tx_uq",vec!["org_id","statement_tx_id"])]),
    ]
}

pub(super) fn constraints(name: &str, ddl: &mut String, pg: bool) -> bool {
    let constraints = match name {
        "procurement_contract" => {
            ddl.push_str(if pg {",\n    CHECK (igk_code ~ '^([0-9]{20}|[0-9]{25})$')"} else {",\n    CHECK (length(CAST(igk_code AS BLOB)) IN (20,25) AND length(igk_code)=length(CAST(igk_code AS BLOB)) AND igk_code NOT GLOB '*[^0-9]*')"});
            ",\n    CHECK (substr(id,1,4)='ext_' AND (status='BID_LOCKED' OR account_id IS NOT NULL)),\n    FOREIGN KEY (org_id,id) REFERENCES ext_identity_link(org_id,id),\n    FOREIGN KEY (org_id,local_contract_id) REFERENCES cat_contract(org_id,id),\n    FOREIGN KEY (org_id,account_id) REFERENCES bnk_account(org_id,id)"
        }
        "procurement_event_log" => {
            ",\n    FOREIGN KEY (org_id,contract_id) REFERENCES procurement_contract(org_id,id),\n    FOREIGN KEY (org_id,posting_entry_id) REFERENCES fin_journal_entry(org_id,id)"
        }
        "treasury_shield_incident" => {
            ",\n    FOREIGN KEY (org_id,statement_tx_id) REFERENCES bnk_statement_tx(org_id,id)"
        }
        _ => return false,
    };
    ddl.push_str(constraints);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DualDbDdlCompiler, SchemaGenError, baseline_table_specs};
    #[test]
    fn procurement_schema_parity() -> Result<(), SchemaGenError> {
        let bank_pg: String = crate::bank_tables::store_tables()
            .iter()
            .map(DualDbDdlCompiler::compile_pg19)
            .collect::<Result<_, _>>()?;
        let bank_sq: String = crate::bank_tables::store_tables()
            .iter()
            .map(DualDbDdlCompiler::compile_sqlite_strict)
            .collect::<Result<_, _>>()?;
        for t in tables() {
            assert!(baseline_table_specs().contains(&t));
            let pg = DualDbDdlCompiler::compile_pg19(&t)?;
            let sq = DualDbDdlCompiler::compile_sqlite_strict(&t)?;
            assert!(sq.contains(") STRICT;"));
            assert!(pg.contains(&format!(
                "install_paired_force_rls('public', '{}', 'org_id'",
                t.name
            )));
            assert!(bank_pg.contains(&pg));
            assert!(bank_sq.contains(&sq));
            for ddl in [pg, sq] {
                match t.name {
                    "procurement_contract" => {
                        assert!(ddl.contains("CREATE UNIQUE INDEX IF NOT EXISTS procurement_external_uuid_uq"));
                        assert!(ddl.contains("(org_id, external_uuid)"));
                        assert!(ddl.contains("CREATE INDEX IF NOT EXISTS procurement_igk_role_idx"));
                        assert!(ddl.contains("(org_id, igk_code, role)"));
                    },
                    "procurement_event_log" => {
                        assert!(ddl.contains("CREATE UNIQUE INDEX IF NOT EXISTS procurement_digest_uq"));
                        assert!(ddl.contains("(org_id, digest)"));
                    },
                    _ => assert!(ddl.contains("FOREIGN KEY (org_id,statement_tx_id) REFERENCES bnk_statement_tx(org_id,id)")),
                }
            }
        }
        Ok(())
    }
}
