//! Shared statement identities, import receipts, reconciliation and categorization schema.
use crate::{
    LogicalType::{
        BoolFlag as Bool, BusinessDate as Date, CanonicalText as Text, MoneyMinorI64 as Minor,
        PrefixedUlid as Id, SignedJcsText as Jcs, UnixEpochMsI64 as Int,
    },
    MutabilityPolicy, TableSpec,
    dual_db_ddl_generator::{opt, req, tbl, uq, uqw},
};

const IMPORT: &str = "bnk_statement_import";
const TX: &str = "bnk_statement_tx";
const DAILY: &str = "bnk_daily_balance";
const RULE: &str = "bnk_cat_rule";

/// Statement tables in dependency order. All inherit the common tenant primary key and RLS.
pub fn tables() -> Vec<TableSpec> {
    let mutable = MutabilityPolicy::MutableTenant {
        allow_delete: false,
    };
    let account = req("account_id", Id);
    let currency = req("currency_code", Text)
        .with_check("length(currency_code) = 3 AND upper(currency_code) = currency_code");
    vec![
        tbl(
            IMPORT,
            vec![
                account.clone(),
                req("source_sha256", Text).with_check("length(source_sha256) = 64"),
                req("period_start", Date),
                req("period_end", Date).with_check("period_end >= period_start"),
            ],
            MutabilityPolicy::AppendOnlyWorm,
            vec![
                uq(
                    "bnk_import_source_uq",
                    vec!["org_id", "account_id", "source_sha256"],
                ),
                uq(
                    "bnk_import_account_id_uq",
                    vec!["org_id", "account_id", "id"],
                ),
            ],
        ),
        tbl(
            TX,
            vec![
                account.clone(),
                req("import_id", Id),
                req("booking_date", Date),
                req("amount_minor", Minor).with_check("amount_minor BETWEEN 0 AND 999999999999999"),
                currency.clone(),
                req("is_credit", Bool),
                opt("provider_tx_id", Text),
                req("provider_tx_id_mutable", Bool),
                opt("rrn", Text),
                opt("sbp_trx_id", Text),
                opt("settled_rail", Text),
                req("econ_fp_sha256", Text).with_check("length(econ_fp_sha256) = 64"),
                req("occurrence_seq", Int).with_check("occurrence_seq >= 0"),
                req("dedup_slot_key", Text),
                req("status", Text)
                    .with_check("status IN ('PENDING_HOLD','POSTED_SETTLED','EXPIRED_HOLD')"),
                opt("journal_entry_id", Id),
                req("counterparty_name", Text),
                req("counterparty_inn", Text),
                req("purpose", Text),
                req("purpose_taint_source", Text)
                    .with_default("'BANK_MEMO'", "'BANK_MEMO'")
                    .with_check("purpose_taint_source = 'BANK_MEMO'"),
            ],
            mutable,
            vec![
                uqw(
                    "bnk_tx_provider_uq",
                    vec!["org_id", "account_id", "provider_tx_id"],
                    "provider_tx_id IS NOT NULL AND NOT provider_tx_id_mutable",
                ),
                uqw(
                    "bnk_tx_rail_uq",
                    vec!["org_id", "account_id", "sbp_trx_id"],
                    "sbp_trx_id IS NOT NULL",
                ),
                uq(
                    "bnk_tx_slot_uq",
                    vec!["org_id", "account_id", "dedup_slot_key"],
                ),
            ],
        ),
        tbl(
            DAILY,
            vec![
                account,
                req("balance_date", Date),
                currency,
                req("opening_minor", Minor),
                req("inflow_minor", Minor).with_check("inflow_minor >= 0"),
                req("outflow_minor", Minor).with_check("outflow_minor >= 0"),
                req("closing_minor", Minor),
                req("gl_closing_minor", Minor),
                req("movement_variance_minor", Minor),
                req("variance_minor", Minor),
                req("status", Text).with_check("status IN ('RECONCILED','GAP_DETECTED')"),
            ],
            mutable,
            vec![uq(
                "bnk_daily_date_uq",
                vec!["org_id", "account_id", "balance_date", "currency_code"],
            )],
        ),
        tbl(
            RULE,
            vec![
                req("rule_code", Text),
                req("priority", Int).with_check("priority IN (10,20,30,40,50,60)"),
                req("predicate_jcs", Jcs),
                req("account_code", Text),
            ],
            mutable,
            vec![uq("bnk_cat_rule_code_uq", vec!["org_id", "rule_code"])],
        ),
    ]
}

pub(crate) fn append_constraints(name: &str, ddl: &mut String) -> bool {
    match name {
        IMPORT | DAILY | TX => ddl.push_str(",\n    FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id) ON DELETE RESTRICT"),
        RULE => (),
        _ => return false,
    }
    if name == TX {
        ddl.push_str(concat!(",\n    FOREIGN KEY (org_id, account_id, import_id) REFERENCES bnk_statement_import (org_id, account_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, journal_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT",
            ",\n    CONSTRAINT \"INV-BNK-02\" CHECK (status = 'POSTED_SETTLED' OR journal_entry_id IS NULL)"));
    }
    if name == DAILY {
        ddl.push_str(",\n    CHECK ((status = 'RECONCILED') = (variance_minor = 0 AND movement_variance_minor = 0))");
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DualDbDdlCompiler, SchemaGenError, baseline_table_specs};

    #[test]
    fn statement_smoke_categorizer_taint_and_schema() -> Result<(), SchemaGenError> {
        for table in tables() {
            assert!(baseline_table_specs().contains(&table));
            let pg = DualDbDdlCompiler::compile_pg19(&table)?;
            let sqlite = DualDbDdlCompiler::compile_sqlite_strict(&table)?;
            assert!(pg.contains(&format!(
                "CALL axioma.install_paired_force_rls('public', '{}', 'org_id'",
                table.name
            )));
            assert!(sqlite.contains(") STRICT;"));
            if table.name == TX {
                for ddl in [pg, sqlite] {
                    assert!(ddl.contains(
                        "WHERE (provider_tx_id IS NOT NULL AND NOT provider_tx_id_mutable)"
                    ));
                    assert!(ddl.contains("WHERE (sbp_trx_id IS NOT NULL)"));
                    assert!(ddl.contains("\"INV-BNK-02\" CHECK (status = 'POSTED_SETTLED' OR journal_entry_id IS NULL)"));
                    assert!(ddl.contains("CHECK (purpose_taint_source = 'BANK_MEMO')"));
                }
            }
        }
        Ok(())
    }
}
