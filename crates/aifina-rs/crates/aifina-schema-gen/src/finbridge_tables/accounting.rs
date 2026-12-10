use super::*;

pub(super) fn tables() -> Vec<TableSpec> {
    vec![
        fact_posting_group(),
        balance(),
        deferred_rev_schedule(),
        installment(),
        schedule_adjustment(),
        recognition(),
        posting_provenance(),
        acc62_recon(),
    ]
}
pub(super) fn constraints(name: &str, out: &mut String) {
    const GROUP: &str =
        ", FOREIGN KEY (org_id,posting_group_id) REFERENCES fin_posting_group(org_id,id)";
    match name {
        "finbridge_balance" | "finbridge_deferred_rev_schedule" => out.push_str(", FOREIGN KEY (tenant_id,org_id,source_fact_ref,currency) REFERENCES finbridge_inbox_fact(tenant_id,org_id,source_fact_ref,currency)"),
        "finbridge_fact_posting_group" | "finbridge_posting_provenance" => out.push_str(", FOREIGN KEY (tenant_id,org_id,source_fact_ref) REFERENCES finbridge_inbox_fact(tenant_id,org_id,source_fact_ref)"),
        _ => {}
    }
    if name == "finbridge_acc62_recon" {
        // Split each signed i64 into quotient and remainder before summing. Neither
        // engine can overflow an intermediate or silently compare rounded REALs.
        for terms in [
            &[
                (1, "subledger_open_ar_minor"),
                (-1, "gl_saldo_dt_6201_minor"),
                (1, "gl_net_fx_reval_6201_minor"),
                (-1, "quarantine_ar_delta_minor"),
                (-1, "delta_6201_minor"),
            ][..],
            &[
                (1, "subledger_unapplied_cash_minor"),
                (-1, "gl_saldo_kt_6202_minor"),
                (-1, "quarantine_cash_delta_minor"),
                (-1, "delta_6202_minor"),
            ][..],
        ] {
            let sum = |operator| {
                terms
                    .iter()
                    .map(|(sign, field)| {
                        let sign = if *sign == 1 { "+" } else { "-" };
                        format!(" {sign} ({field} {operator} 1000000)")
                    })
                    .collect::<String>()
            };
            let high = sum("/");
            let low = sum("%");
            out.push_str(&format!(
                ", CHECK ((0{low}) % 1000000 = 0 AND (0{high}) = -((0{low}) / 1000000))"
            ));
        }
    }
    match name {
        "finbridge_balance" => out.push_str(", FOREIGN KEY (tenant_id,org_id,basis_ref,currency) REFERENCES finbridge_inbox_fact(tenant_id,org_id,source_fact_ref,currency)"),
        "finbridge_deferred_rev_schedule" => out.push_str(", FOREIGN KEY (org_id,buyer_party_id) REFERENCES party_party(org_id,id), FOREIGN KEY (org_id,contract_id) REFERENCES cat_contract(org_id,id)"),
        "finbridge_installment" => out.push_str(", FOREIGN KEY (tenant_id,org_id,source_fact_ref) REFERENCES finbridge_deferred_rev_schedule(tenant_id,org_id,source_fact_ref)"),
        "finbridge_schedule_adjustment" => out.push_str(", FOREIGN KEY (tenant_id,org_id,source_fact_ref,recognition_date) REFERENCES finbridge_installment(tenant_id,org_id,source_fact_ref,recognition_date), FOREIGN KEY (tenant_id,org_id,adjustment_ref) REFERENCES finbridge_inbox_fact(tenant_id,org_id,source_fact_ref) DEFERRABLE INITIALLY DEFERRED"),
        "finbridge_recognition" => {
            out.push_str(", FOREIGN KEY (tenant_id,org_id,source_fact_ref,recognition_date) REFERENCES finbridge_installment(tenant_id,org_id,source_fact_ref,recognition_date)");
            out.push_str(GROUP);
        }
        "finbridge_fact_posting_group" => out.push_str(GROUP),
        "finbridge_posting_provenance" => {
            out.push_str(GROUP);
            out.push_str(", FOREIGN KEY (org_id,entry_id,posting_group_id) REFERENCES fin_journal_entry(org_id,id,posting_group_id), FOREIGN KEY (org_id,line_id) REFERENCES fin_journal_line(org_id,id), FOREIGN KEY (org_id,open_item_id) REFERENCES fin_open_item(org_id,id), FOREIGN KEY (org_id,fx_revaluation_id) REFERENCES fin_fx_revaluation(org_id,id)");
        }
        _ => {}
    }
}

fn fact_posting_group() -> TableSpec {
    scoped(
        "finbridge_fact_posting_group",
        vec![source(), req("posting_group_id", Id)],
        Worm,
        vec![uq(
            "uq_finbridge_group_owner",
            vec!["org_id", "posting_group_id"],
        )],
    )
}

fn balance() -> TableSpec {
    scoped(
        "finbridge_balance",
        vec![
            source(),
            currency(),
            req("balance_kind", Text).with_check("balance_kind IN ('INVOICE','LOT','ALLOCATION')"),
            req("basis_ref", Text),
            req("gross_minor", Int).with_check("gross_minor BETWEEN 0 AND 999999999999999"),
            req("vat_minor", Int).with_check("vat_minor BETWEEN 0 AND gross_minor"),
        ],
        MUTABLE,
        vec![uq(
            "uq_finbridge_balance",
            vec!["tenant_id", "org_id", "source_fact_ref", "balance_kind"],
        )],
    )
}

fn deferred_rev_schedule() -> TableSpec {
    scoped(
        "finbridge_deferred_rev_schedule",
        vec![
            source(),
            currency(),
            req("buyer_party_id", Id),
            req("contract_id", Id),
            req("service_start_date", Date),
            req("service_end_date", Date).with_check("service_start_date <= service_end_date"),
            req("total_net_minor", Int),
            req("recognized_net_minor", Int)
                .with_check("recognized_net_minor BETWEEN 0 AND total_net_minor"),
            req("status", Text).with_check("status IN ('ACTIVE','COMPLETED','CANCELLED_STORNO')"),
        ],
        MUTABLE,
        vec![uq(
            "uq_finbridge_schedule",
            vec!["tenant_id", "org_id", "source_fact_ref"],
        )],
    )
}

fn installment() -> TableSpec {
    scoped(
        "finbridge_installment",
        vec![
            source(),
            req("recognition_date", Date),
            req("pending_minor", Int).with_check("pending_minor >= 0"),
        ],
        MUTABLE,
        vec![uq(
            "uq_finbridge_installment",
            vec!["tenant_id", "org_id", "source_fact_ref", "recognition_date"],
        )],
    )
}

fn recognition() -> TableSpec {
    scoped(
        "finbridge_recognition",
        vec![
            source(),
            req("recognition_date", Date),
            req("book_code", Text).with_check("book_code IN ('RSBU','NU','MGMT')"),
            req("recognized_minor", Int),
            req("posting_group_id", Id),
        ],
        Worm,
        vec![uq(
            "uq_finbridge_recognition",
            vec![
                "tenant_id",
                "org_id",
                "source_fact_ref",
                "recognition_date",
                "book_code",
            ],
        )],
    )
}

fn posting_provenance() -> TableSpec {
    scoped(
        "finbridge_posting_provenance",
        vec![
            source(),
            cursor(),
            version(),
            req("posting_group_id", Id),
            req("entry_id", Id),
            req("line_id", Id),
            opt("open_item_id", Id),
            opt("fx_revaluation_id", Id),
        ],
        Worm,
        vec![uq("uq_finbridge_posted_line", vec!["org_id", "line_id"])],
    )
}

fn acc62_recon() -> TableSpec {
    scoped(
        "finbridge_acc62_recon",
        vec![
            stream(),
            cursor(),
            version(),
            currency(),
            req("signed_checkpoint_jcs", Jcs),
            req("subledger_exposure_minor", Int),
            req("subledger_open_ar_minor", Int),
            req("gl_saldo_dt_6201_minor", Int),
            req("gl_net_fx_reval_6201_minor", Int),
            req("quarantine_ar_delta_minor", Int),
            req("delta_6201_minor", Int),
            req("subledger_unapplied_cash_minor", Int),
            req("gl_saldo_kt_6202_minor", Int),
            req("quarantine_cash_delta_minor", Int),
            req("delta_6202_minor", Int),
            req("is_zero_delta_verified", BoolFlag).with_check(
                "is_zero_delta_verified = (delta_6201_minor = 0 AND delta_6202_minor = 0)",
            ),
            req("checked_at_utc_ms", Int),
        ],
        Worm,
        vec![uq(
            "uq_finbridge_checkpoint",
            vec![
                "tenant_id",
                "org_id",
                "stream_id",
                "currency",
                "cursor_seq",
                "effect_version",
            ],
        )],
    )
}

fn schedule_adjustment() -> TableSpec {
    scoped(
        "finbridge_schedule_adjustment",
        vec![
            source(),
            req("recognition_date", Date),
            req("adjustment_ref", Text),
            req("reduction_minor", Int).with_check("reduction_minor >= 0"),
        ],
        Worm,
        vec![uq(
            "uq_finbridge_schedule_adjustment",
            vec![
                "tenant_id",
                "org_id",
                "source_fact_ref",
                "adjustment_ref",
                "recognition_date",
            ],
        )],
    )
}
