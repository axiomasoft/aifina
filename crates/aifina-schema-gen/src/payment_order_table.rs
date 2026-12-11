//! Unsigned payment orders, keyed by tenant and linked to the tenant's payer account.
use crate::{
    LogicalType::{
        BusinessDate, CanonicalText as Text, MoneyMinorI64, PrefixedUlid, SignedJcsText,
    },
    MutabilityPolicy, TableSpec,
    dual_db_ddl_generator::{opt, req, tbl},
};

pub(super) const NAME: &str = "bnk_payment_order_58n";

pub(super) fn table() -> TableSpec {
    tbl(
        NAME,
        vec![
            req("account_id", PrefixedUlid),
            req("payee_party_id", PrefixedUlid),
            req("order_kind", Text).with_check("order_kind IN ('COMMERCIAL', 'BUDGET_ENP_58N')"),
            req("document_number", Text).with_check("length(trim(document_number)) > 0"),
            req("document_date", BusinessDate),
            req("amount_minor", MoneyMinorI64)
                .with_check("amount_minor BETWEEN 1 AND 999999999999999"),
            req("currency_code", Text)
                .with_check("length(currency_code) = 3 AND upper(currency_code) = currency_code"),
            req("state", Text)
                .with_check("state IN ('DRAFT', 'VALIDATED', 'EXPORTED_FOR_HUMAN_SIGN_IN_BANK')"),
            req("purpose_24", Text).with_check("length(trim(purpose_24)) > 0"),
            req("payee_account", Text).with_check("length(payee_account) = 20"),
            req("payee_bic", Text).with_check("length(payee_bic) = 9"),
            opt("payer_status_101", Text),
            opt("payer_kpp_102", Text),
            opt("payee_kpp_103", Text),
            opt("kbk_104", Text),
            opt("municipality_105", Text),
            opt("uin_22", Text),
            req("order_jcs", SignedJcsText),
            opt("external_draft_id", Text),
            opt("bank_signoff_url", Text),
        ],
        MutabilityPolicy::MutableTenant {
            allow_delete: false,
        },
        vec![],
    )
}

pub(super) fn append_constraints(ddl: &mut String) {
    ddl.push_str(concat!(",\n    FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id) ON DELETE RESTRICT",
        ",\n    CHECK (state <> 'EXPORTED_FOR_HUMAN_SIGN_IN_BANK' OR (external_draft_id IS NOT NULL AND bank_signoff_url IS NOT NULL))",
        ",\n    CHECK (substr(id, 1, 4) = 'pay_')",
        ",\n    CHECK (order_kind <> 'BUDGET_ENP_58N' OR (",
        "payer_status_101 IS NOT NULL AND length(payer_status_101) = 2 AND ",
        "payer_kpp_102 IS NOT NULL AND length(trim(payer_kpp_102)) > 0 AND ",
        "payee_kpp_103 IS NOT NULL AND length(payee_kpp_103) = 9 AND ",
        "kbk_104 IS NOT NULL AND length(kbk_104) = 20 AND ",
        "municipality_105 IS NOT NULL AND length(trim(municipality_105)) > 0 AND ",
        "uin_22 IS NOT NULL AND length(trim(uin_22)) > 0 AND ",
        "payer_status_101 = '01' AND payer_kpp_102 = '0' AND municipality_105 = '0'))"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DualDbDdlCompiler, SchemaGenError, baseline_table_specs};

    #[test]
    fn payment_order_smoke_dual_db_ddl_check_and_rls() -> Result<(), SchemaGenError> {
        let spec = table();
        assert!(baseline_table_specs().contains(&spec));
        let sqlite = DualDbDdlCompiler::compile_sqlite_strict(&spec)?;
        let pg = DualDbDdlCompiler::compile_pg19(&spec)?;
        assert!(sqlite.contains(") STRICT;"));
        assert!(pg.contains("CALL axioma.install_paired_force_rls('public', 'bnk_payment_order_58n', 'org_id', NULL, NULL, false, false, false)"));
        for ddl in [pg, sqlite] {
            assert!(ddl.contains("CHECK (order_kind <> 'BUDGET_ENP_58N' OR ("));
            for field in [
                "payer_status_101",
                "payer_kpp_102",
                "payee_kpp_103",
                "kbk_104",
                "municipality_105",
                "uin_22",
            ] {
                assert!(ddl.contains(&format!("{field} IS NOT NULL AND length(")));
            }
            assert!(
                ddl.contains(
                    "FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id)"
                )
            );
        }
        Ok(())
    }
}
