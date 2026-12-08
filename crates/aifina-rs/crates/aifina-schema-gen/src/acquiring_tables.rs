//! Acquiring register batches and their immutable provider slip identities.
use crate::{
    LogicalType::{
        BoolFlag, BusinessDate, CanonicalText as Text, MoneyMinorI64 as Minor, PrefixedUlid as Id,
    },
    MutabilityPolicy, TableSpec,
    ru_vat_tables::{opt, req, tbl, uq},
};

const BATCH: &str = "bnk_acquiring_batch";
const SLIP: &str = "bnk_acquiring_slip";

pub(super) fn tables() -> [TableSpec; 2] {
    let policy = MutabilityPolicy::MutableTenant {
        allow_delete: false,
    };
    let amounts = [
        req("gross_minor", Minor).with_check("gross_minor BETWEEN 1 AND 999999999999999"),
        req("net_minor", Minor).with_check("net_minor BETWEEN 0 AND 999999999999999"),
        req("fee_gross_minor", Minor).with_check("fee_gross_minor BETWEEN 0 AND 999999999999999"),
        req("fee_net_minor", Minor).with_check("fee_net_minor BETWEEN 0 AND 999999999999999"),
        req("fee_vat_minor", Minor).with_check("fee_vat_minor BETWEEN 0 AND 999999999999999"),
    ];
    let currency = req("currency_code", Text)
        .with_check("length(currency_code) = 3 AND upper(currency_code) = currency_code");
    let mut batch = vec![
        req("account_id", Id),
        req("settlement_date", BusinessDate),
        opt("settlement_tx_id", Id),
        opt("journal_entry_id", Id),
        req("status", Text).with_check(
            "status IN ('REGISTERED','RECONCILED','SUBSET_SUM_PROVISIONAL','DISCREPANCY_HOLD')",
        ),
        currency,
    ];
    batch.extend(amounts.clone());
    let mut slip = vec![
        req("batch_id", Id),
        req("provider_slip_id", Text).with_check("length(trim(provider_slip_id)) > 0"),
        req("is_sbp", BoolFlag),
        opt("network_id", Text),
        opt("rrn", Text),
        opt("authorization_code", Text),
        opt("terminal_id", Text),
        opt("shift_ref", Text),
    ];
    slip.extend(amounts);
    [
        tbl(
            BATCH,
            batch,
            policy,
            vec![uq(
                "bnk_acquiring_settlement_uq",
                vec!["org_id", "settlement_tx_id"],
            )],
        ),
        tbl(
            SLIP,
            slip,
            policy,
            vec![uq(
                "bnk_acquiring_batch_slip_uq",
                vec!["org_id", "batch_id", "provider_slip_id"],
            )],
        ),
    ]
}

pub(super) fn append_constraints(name: &str, ddl: &mut String) -> bool {
    match name {
        BATCH => ddl.push_str(concat!(
            ",\n    FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, settlement_tx_id) REFERENCES bnk_statement_tx (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, journal_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT",
            ",\n    CHECK (status <> 'RECONCILED' OR settlement_tx_id IS NOT NULL)",
            ",\n    CHECK (status = 'RECONCILED' OR journal_entry_id IS NULL)"
        )),
        SLIP => ddl.push_str(concat!(
            ",\n    FOREIGN KEY (org_id, batch_id) REFERENCES bnk_acquiring_batch (org_id, id) ON DELETE RESTRICT",
            ",\n    CHECK (NOT is_sbp OR fee_vat_minor = 0)"
        )),
        _ => return false,
    }
    ddl.push_str(concat!(
        ",\n    CHECK (gross_minor = net_minor + fee_gross_minor)",
        ",\n    CHECK (fee_gross_minor = fee_net_minor + fee_vat_minor)"
    ));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DualDbDdlCompiler, SchemaGenError, baseline_table_specs};

    #[test]
    fn acquiring_schema_dual_db_ddl_smoke() -> Result<(), SchemaGenError> {
        let installer = include_str!(
            "../../../../../infra/pg19/migrations/0002_8guc_initplan_helpers_and_paired_rls_installer.sql"
        );
        for policy in [
            "FORCE ROW LEVEL SECURITY",
            "AS RESTRICTIVE FOR ALL TO axioma_app",
            "AS PERMISSIVE FOR SELECT TO axioma_app",
            "AS PERMISSIVE FOR INSERT TO axioma_app",
            "AS PERMISSIVE FOR UPDATE TO axioma_app",
        ] {
            assert!(installer.contains(policy));
        }
        let baseline = baseline_table_specs();
        for table in tables() {
            assert!(baseline.contains(&table));
            let pg = DualDbDdlCompiler::compile_pg19(&table)?;
            let sqlite = DualDbDdlCompiler::compile_sqlite_strict(&table)?;
            assert!(sqlite.contains(") STRICT;"));
            assert!(include_str!("../../aifina-store-pg/sql/treasury/bank.sql").contains(&pg));
            assert!(
                include_str!("../../aifina-store-sqlite/sql/treasury/bank.sql").contains(&sqlite)
            );
            assert!(pg.contains(&format!("CALL axioma.install_paired_force_rls('public', '{}', 'org_id', NULL, NULL, false, false, false);", table.name)));
            for ddl in [pg, sqlite] {
                assert!(ddl.contains("CHECK (gross_minor = net_minor + fee_gross_minor)"));
                assert!(ddl.contains("CHECK (fee_gross_minor = fee_net_minor + fee_vat_minor)"));
                assert!(ddl.contains("FOREIGN KEY (org_id) REFERENCES core_organization (id)"));
                if table.name == BATCH {
                    assert!(
                        table
                            .columns
                            .iter()
                            .any(|c| c.name == "settlement_tx_id" && c.nullable)
                    );
                    assert!(ddl.contains("FOREIGN KEY (org_id, settlement_tx_id) REFERENCES bnk_statement_tx (org_id, id)"));
                    assert!(
                        ddl.contains("CHECK (status = 'RECONCILED' OR journal_entry_id IS NULL)")
                    );
                } else {
                    assert!(ddl.contains(
                        "FOREIGN KEY (org_id, batch_id) REFERENCES bnk_acquiring_batch (org_id, id)"
                    ));
                    assert!(ddl.contains("CHECK (NOT is_sbp OR fee_vat_minor = 0)"));
                }
            }
        }
        Ok(())
    }
}
