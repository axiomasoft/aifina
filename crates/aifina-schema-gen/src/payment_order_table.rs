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
            req("order_kind", Text),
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

fn shape(pg: bool) -> String {
    let digits = |col: &str, widths: &str| {
        let pattern = if pg {
            format!("{col} ~ '^[0-9]+$' AND octet_length({col}) IN ({widths})")
        } else {
            // GLOB and length(TEXT) both stop at NUL. Require identical byte counts.
            format!(
                "{col} NOT GLOB '*[^0-9]*' AND length({col}) = length(CAST({col} AS BLOB)) AND length({col}) IN ({widths})"
            )
        };
        format!("{col} IS NOT NULL AND {pattern}")
    };
    let account = if pg {
        "payee_account ~ '^[0-9]{5}[0-9ABCEHKMPTX][0-9]{14}$'"
    } else {
        "length(CAST(payee_account AS BLOB)) = 20 AND substr(payee_account,1,5) NOT GLOB '*[^0-9]*' AND substr(payee_account,6,1) GLOB '[0-9ABCEHKMPTX]' AND substr(payee_account,7) NOT GLOB '*[^0-9]*' AND instr(purpose_24,char(0)) = 0"
    };
    let uin = digits("uin_22", "20,25");
    let court = if pg {
        "order_jcs::jsonb ->> 'primaryCourtOrderId'"
    } else {
        "json_extract(order_jcs,'$.primaryCourtOrderId')"
    };
    let protected =
        format!("({uin} AND substr(purpose_24,1,5+length(uin_22)) = 'ИГК ' || uin_22 || ' ')");
    format!("CONSTRAINT payment_requisites CHECK (
        {account} AND {bic} AND {number} AND document_number NOT LIKE '%000'
        AND length(purpose_24) BETWEEN 1 AND 210 AND (
        (order_kind = 'COMMERCIAL' AND payer_status_101 IS NULL AND payer_kpp_102 IS NULL
          AND payee_kpp_103 IS NULL AND kbk_104 IS NULL AND municipality_105 IS NULL
          AND (uin_22 IS NULL OR uin_22 = '0' OR ({uin})))
        OR ({status} AND {recipient} AND {kbk}
          AND payer_kpp_102 IS NOT NULL AND municipality_105 IS NOT NULL AND uin_22 IS NOT NULL AND (
          (order_kind IN ('BUDGET_ENP_58N','BUDGET_THIRD_PARTY_ENP') AND payer_status_101 = '01'
            AND payer_kpp_102 = '0' AND municipality_105 = '0'
            AND (uin_22 = '0' OR (order_kind = 'BUDGET_ENP_58N' AND {protected})))
          OR ((payer_kpp_102 = '0' OR ({payer} AND payer_kpp_102 <> '000000000'))
            AND {municipality} AND municipality_105 <> '00000000' AND (
            (order_kind = 'BUDGET_SFR_TRAUMA_6911' AND payer_status_101 = '08' AND uin_22 = '0')
            OR (order_kind IN ('BUDGET_OTHER_UIN','FSSP_GARNISHMENT') AND payer_status_101 IN ('01','08','19')
              AND ((uin_22 = '0' AND coalesce({court},'') = id) OR ({uin} AND uin_22 NOT IN ('00000000000000000000','0000000000000000000000000'))))))))))",
        bic=digits("payee_bic","9"),number=digits("document_number","1,2,3,4,5,6"),
        status=digits("payer_status_101","2"),recipient=digits("payee_kpp_103","9"),
        kbk=digits("kbk_104","20"),payer=digits("payer_kpp_102","9"),municipality=digits("municipality_105","8"))
}

pub(super) fn append_constraints(ddl: &mut String, postgres: bool) {
    ddl.push_str(concat!(",\n    FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id) ON DELETE RESTRICT",
        ",\n    CHECK (state <> 'EXPORTED_FOR_HUMAN_SIGN_IN_BANK' OR (external_draft_id IS NOT NULL AND bank_signoff_url IS NOT NULL))",
        ",\n    CHECK (substr(id, 1, 4) = 'pay_'),\n    "));
    ddl.push_str(&shape(postgres));
}

pub(super) fn pg_upgrade() -> String {
    format!("DO $payment$ BEGIN
      IF to_regclass('public.{NAME}') IS NOT NULL AND NOT EXISTS
        (SELECT FROM pg_constraint WHERE conrelid=to_regclass('public.{NAME}') AND conname='payment_requisites') THEN
        ALTER TABLE public.{NAME} DROP CONSTRAINT IF EXISTS {NAME}_order_kind_check, ADD {};
      END IF; END $payment$;",shape(true))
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
            assert!(ddl.contains("CONSTRAINT payment_requisites CHECK ("));
            for field in [
                "payer_status_101",
                "payer_kpp_102",
                "payee_kpp_103",
                "kbk_104",
                "municipality_105",
                "uin_22",
            ] {
                assert!(ddl.contains(&format!("{field} IS NOT NULL")));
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
