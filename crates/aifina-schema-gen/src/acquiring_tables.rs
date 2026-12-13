//! Acquiring register batches and their immutable provider slip identities.
use crate::{
    LogicalType::{
        BoolFlag, BusinessDate, CanonicalText as Text, MoneyMinorI64 as Minor, PrefixedUlid as Id,
    },
    MutabilityPolicy, TableSpec,
    dual_db_ddl_generator::{opt, req, tbl, uq},
};

const BATCH: &str = "bnk_acquiring_batch";
const SLIP: &str = "bnk_acquiring_slip";

const FINAL_CONSTRAINTS: [&str; 3] = [
    "FOREIGN KEY (org_id, fee_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT",
    "CHECK (refunds_minor >= 0 AND chargebacks_minor >= 0 AND representments_minor >= 0 AND reserve_hold_minor >= 0 AND reserve_release_minor >= 0)",
    "CHECK (gross_minor - refunds_minor - chargebacks_minor + representments_minor - reserve_hold_minor + reserve_release_minor + carry_in_minor - carry_out_minor - fee_gross_minor = net_minor)",
];

const SLIP_LINKS: [&str; 3] = [
    "FOREIGN KEY (org_id, receipt_id) REFERENCES bnk_acquiring_receipt (org_id, id)",
    "FOREIGN KEY (org_id, fee_document_id) REFERENCES doc_header (org_id, id)",
    "FOREIGN KEY (org_id, filing_unit_id) REFERENCES tax_filing_unit (org_id, id)",
];

const EVIDENCE_CHECKS: [&str; 4] = [
    "CHECK (carry_out_minor >= 0 OR net_minor = 0)",
    "CHECK (channel_kind <> 'SBP_NSPK_EXEMPT' OR fee_vat_minor = 0)",
    "CHECK (refunds_minor <= 999999999999999 AND chargebacks_minor <= 999999999999999 AND representments_minor <= 999999999999999 AND reserve_hold_minor <= 999999999999999 AND reserve_release_minor <= 999999999999999 AND carry_in_minor BETWEEN -999999999999999 AND 999999999999999 AND carry_out_minor BETWEEN -999999999999999 AND 999999999999999)",
    "FOREIGN KEY (org_id, fee_upd_invoice_id) REFERENCES ru_vat_invoice (org_id, id)",
];

pub(super) fn tables() -> [TableSpec; 3] {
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
    let mut batch_amounts = amounts.clone();
    batch_amounts[0] =
        req("gross_minor", Minor).with_check("gross_minor BETWEEN 0 AND 999999999999999");
    batch.extend(batch_amounts);
    for name in [
        "refunds_minor",
        "chargebacks_minor",
        "representments_minor",
        "reserve_hold_minor",
        "reserve_release_minor",
        "carry_in_minor",
        "carry_out_minor",
    ] {
        batch.push(req(name, Minor).with_default("0", "0"));
    }
    batch.extend([opt("fee_entry_id", Id), opt("registry_hash", Text)]);
    batch.extend([
        opt("channel_kind", Text).with_check(
            "channel_kind IN ('CARD','SBP_NSPK_EXEMPT','SBP_PSP','BNPL','DIGITAL','MIXED')",
        ),
        opt("fee_upd_invoice_id", Id),
        opt("carry_from_id", Id),
    ]);
    let evidence = opt("evidence_jcs", crate::LogicalType::SignedJcsText);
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
    slip.extend([
        evidence.clone(),
        opt("fee_document_id", Id),
        opt("filing_unit_id", Id),
        opt("receipt_id", Id),
    ]);
    [
        tbl(
            BATCH,
            batch,
            policy,
            vec![
                uq(
                    "bnk_acquiring_settlement_uq",
                    vec!["org_id", "settlement_tx_id"],
                ),
                uq("bnk_acquiring_carry_uq", vec!["org_id", "carry_from_id"]),
            ],
        ),
        tbl(
            "bnk_acquiring_receipt",
            vec![
                req("account_id", Id),
                req("shift_id", Id),
                req("closed_on", BusinessDate),
                req("currency_code", Text),
                req("gross_minor", Minor).with_check("gross_minor > 0"),
                req("expected_minor", Minor).with_check("expected_minor BETWEEN 0 AND gross_minor"),
                opt("network_id", Text),
                opt("batch_id", Id),
                evidence,
            ],
            policy,
            vec![uq(
                "bnk_acquiring_receipt_ref_uq",
                vec!["org_id", "account_id", "network_id"],
            )],
        ),
        tbl(
            SLIP,
            slip,
            policy,
            vec![
                uq(
                    "bnk_acquiring_batch_slip_uq",
                    vec!["org_id", "batch_id", "provider_slip_id"],
                ),
                uq("bnk_acquiring_claim_uq", vec!["org_id", "receipt_id"]),
                uq(
                    "bnk_acquiring_fee_doc_uq",
                    vec!["org_id", "fee_document_id"],
                ),
            ],
        ),
    ]
}

pub(super) fn append_constraints(name: &str, ddl: &mut String) -> bool {
    match name {
        "bnk_acquiring_receipt" => {
            ddl.push_str(",\n    FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id),\n    FOREIGN KEY (org_id, batch_id) REFERENCES bnk_acquiring_batch (org_id, id)");
            return true;
        }
        BATCH => ddl.push_str(concat!(
            ",\n    FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, settlement_tx_id) REFERENCES bnk_statement_tx (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, journal_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT",
            ",\n    CHECK (status <> 'RECONCILED' OR settlement_tx_id IS NOT NULL)"
        )),
        SLIP => ddl.push_str(concat!(
            ",\n    FOREIGN KEY (org_id, batch_id) REFERENCES bnk_acquiring_batch (org_id, id) ON DELETE RESTRICT",
            ",\n    CHECK (NOT is_sbp OR fee_vat_minor = 0),\n    CHECK (gross_minor = net_minor + fee_gross_minor)"
        )),
        _ => return false,
    }
    if name == SLIP {
        for link in SLIP_LINKS {
            ddl.push_str(",\n    ");
            ddl.push_str(link);
        }
    } else {
        for constraint in FINAL_CONSTRAINTS.into_iter().chain(EVIDENCE_CHECKS) {
            ddl.push_str(",\n    ");
            ddl.push_str(constraint);
        }
    }
    ddl.push_str(",\n    CHECK (fee_gross_minor = fee_net_minor + fee_vat_minor)");
    true
}

/// Extend the merged register-only schema using the current column definitions.
pub(super) fn pg_upgrade() -> String {
    let [batch, _, _] = tables();
    let mut clauses = Vec::new();
    for column in batch
        .columns
        .iter()
        .skip_while(|c| c.name != "refunds_minor")
        .take_while(|c| c.name != "channel_kind")
    {
        clauses.push(format!(
            "ADD COLUMN {}",
            crate::DualDbDdlCompiler::pg19_column(column)
        ));
    }
    clauses.extend(FINAL_CONSTRAINTS.map(|c| format!("ADD {c}")));
    let mut extension = String::new();
    for (table, first) in tables()
        .iter()
        .zip(["channel_kind", "evidence_jcs", "evidence_jcs"])
    {
        let name = table.name;
        let mut changes = table
            .columns
            .iter()
            .skip_while(|c| c.name != first)
            .map(|c| format!("ADD COLUMN {}", crate::DualDbDdlCompiler::pg19_column(c)))
            .collect::<Vec<_>>();
        if name == BATCH {
            changes.push("DROP CONSTRAINT IF EXISTS bnk_acquiring_batch_gross_minor_check, ADD CHECK (gross_minor BETWEEN 0 AND 999999999999999)".into());
            changes.extend(EVIDENCE_CHECKS.map(|c| format!("ADD {c}")));
        } else if name == SLIP {
            changes.extend(SLIP_LINKS.map(|c| format!("ADD {c}")));
        } else {
            changes.push("ALTER COLUMN network_id DROP NOT NULL".into());
        }
        extension.push_str(&format!("IF to_regclass('public.{name}') IS NOT NULL AND NOT EXISTS
            (SELECT FROM information_schema.columns WHERE table_schema='public' AND table_name='{name}' AND column_name='{first}') THEN
            ALTER TABLE public.{name} {}; END IF;",changes.join(", ")));
    }
    format!("DO $upgrade$ DECLARE c record; BEGIN
      IF to_regclass('public.bnk_acquiring_batch') IS NOT NULL AND NOT EXISTS
        (SELECT FROM information_schema.columns WHERE table_schema='public' AND table_name='bnk_acquiring_batch' AND column_name='refunds_minor') THEN
        FOR c IN SELECT conname FROM pg_constraint WHERE conrelid=to_regclass('public.bnk_acquiring_batch') AND contype='c' AND
         ((pg_get_constraintdef(oid) LIKE '%status%' AND pg_get_constraintdef(oid) LIKE '%journal_entry_id%') OR
          (pg_get_constraintdef(oid) LIKE '%gross_minor =%' AND pg_get_constraintdef(oid) LIKE '%net_minor + fee_gross_minor%'))
        LOOP EXECUTE format('ALTER TABLE public.bnk_acquiring_batch DROP CONSTRAINT %I', c.conname); END LOOP;
        ALTER TABLE public.bnk_acquiring_batch {};
      END IF; {extension} END $upgrade$;",clauses.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DualDbDdlCompiler, SchemaGenError, baseline_table_specs};

    #[test]
    fn acquiring_schema_dual_db_ddl_smoke() -> Result<(), SchemaGenError> {
        let installer = include_str!(
            "../../../infra/pg19/migrations/0002_8guc_initplan_helpers_and_paired_rls_installer.sql"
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
        let bank_pg: String = crate::bank_tables::store_tables()
            .iter()
            .map(DualDbDdlCompiler::compile_pg19)
            .collect::<Result<_, _>>()?;
        let bank_sq: String = crate::bank_tables::store_tables()
            .iter()
            .map(DualDbDdlCompiler::compile_sqlite_strict)
            .collect::<Result<_, _>>()?;
        let baseline = baseline_table_specs();
        for table in tables() {
            assert!(baseline.contains(&table));
            let pg = DualDbDdlCompiler::compile_pg19(&table)?;
            let sqlite = DualDbDdlCompiler::compile_sqlite_strict(&table)?;
            assert!(sqlite.contains(") STRICT;"));
            assert!(bank_pg.contains(&pg));
            assert!(bank_sq.contains(&sqlite));
            assert!(pg.contains(&format!("CALL axioma.install_paired_force_rls('public', '{}', 'org_id', NULL, NULL, false, false, false);", table.name)));
            for ddl in [pg, sqlite] {
                if table.name == "bnk_acquiring_receipt" {
                    continue;
                }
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
                    assert!(ddl.contains(
                        "carry_in_minor - carry_out_minor - fee_gross_minor = net_minor"
                    ));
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
