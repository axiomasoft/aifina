//! Purchase-book rules exercise + shared post-lock precedence and admitted sibling-org assertions.

use serde_json::{Value, json};

use crate::document_scenario::Call;
use crate::tax_bundle::Release;
use crate::vat_scenario::VatEvidence;
use crate::vat_scenario::fixtures::{DOC_PURCH_2026, DOC_PURCH_OS, SELLER_PARTY};

/// `2026-04-25T21:30:00Z` -> Apr 25 in UTC, Apr 26 in `+03:00` (Rule of 25th boundary).
pub const TS_APR25_2130: i64 = 1_777_152_600_000;

/// References shared across the purchase-book scenario checks.
pub struct PurchaseBookCtx<'a> {
    /// Primary filing unit ID.
    pub fu: &'a str,
    /// Secondary filing unit ID for mismatch-guard testing.
    pub fu2: &'a str,
}

fn assert_err_has(res: Result<(String, bool), String>, needle: &str) {
    assert!(
        matches!(res, Err(ref e) if e.contains(needle)),
        "expected `{needle}`, got {res:?}"
    );
}

/// Concise builder for a `ru.vat.purchase_book.claim` call against an existing received invoice.
#[must_use]
pub fn claim_ex(idem: &str, fu: &str, inv: &str, period: &str, vat: i64, patch: Value) -> Call {
    let mut b = json!({
        "filingUnitId": fu, "vatInvoiceId": inv, "originKind": "STANDARD_PURCHASE",
        "titleTransferDate": "2026-03-31", "physicalReceiptDate": "2026-03-31",
        "sfReceivedAtMs": TS_APR25_2130, "orgTzOffsetMinutes": 0,
        "targetVatPeriod": period, "targetSheetKind": "main",
        "claimDate": "2026-03-31", "claimVat": {"currency": "RUB", "minor": vat.to_string()},
        "kvoCode": "01", "allocationKey": idem
    });
    if let (Some(dst), Some(src)) = (b.as_object_mut(), patch.as_object()) {
        dst.extend(src.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    Call::new("ru.vat.purchase_book.claim", idem, b)
}

fn claim_new(idem: &str, fu: &str, doc: &str, num: &str, vat: i64, patch: Value) -> Call {
    let mut b = json!({
        "filingUnitId": fu,
        "newInvoice": {"sourceDocId": doc, "invoiceKind": "SHIPMENT_UPD1", "number": num, "sellerPartyId": SELLER_PARTY, "noPartialSplit": false},
        "originKind": "STANDARD_PURCHASE", "titleTransferDate": "2026-03-31", "physicalReceiptDate": "2026-03-31",
        "sfReceivedAtMs": TS_APR25_2130, "orgTzOffsetMinutes": 0,
        "targetVatPeriod": "2026-Q1", "targetSheetKind": "main",
        "claimDate": "2026-03-31", "claimVat": {"currency": "RUB", "minor": vat.to_string()}, "kvoCode": "01"
    });
    if let (Some(dst), Some(src)) = (b.as_object_mut(), patch.as_object()) {
        for (k, v) in src {
            if k == "noPartialSplit" {
                dst["newInvoice"]["noPartialSplit"] = v.clone();
            } else {
                dst.insert(k.clone(), v.clone());
            }
        }
    }
    Call::new("ru.vat.purchase_book.claim", idem, b)
}

/// Exercises purchase-book deduction rules and returns the partial-cap `vat_invoice_id`.
pub async fn exercise_purchase_book(
    write: &impl AsyncFn(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    ctx: &PurchaseBookCtx<'_>,
) -> Result<String, String> {
    let (fu, fu2) = (ctx.fu, ctx.fu2);
    let os_p = json!({"originKind": "FIXED_OR_INTANGIBLE_ASSET", "noPartialSplit": true});
    assert_err_has(
        write(claim_new(
            "ru-vat-os-partial-deny",
            fu,
            DOC_PURCH_OS,
            "ОС-2026/01",
            1_100_000,
            os_p.clone(),
        ))
        .await,
        "aifina.tax.vat_os_partial_deduction_forbidden",
    );
    assert_err_has(
        write(claim_new(
            "ru-vat-tz-early-deny",
            fu,
            DOC_PURCH_2026,
            "П-2026/01",
            1_000_000,
            json!({"orgTzOffsetMinutes": 180}),
        ))
        .await,
        "aifina.tax.deduction_period_too_early",
    );

    let inv_n = query("ru.vat.invoice", json!({})).await?["invoices"]
        .as_array()
        .map(Vec::len);
    assert_err_has(
        write(claim_new(
            "ru-vat-rollback-inject",
            fu,
            DOC_PURCH_2026,
            "П-2026/01",
            1_000_000,
            json!({"allocationKey": "__INJECT_ROLLBACK__"}),
        ))
        .await,
        "injected ru_vat rollback",
    );
    assert_eq!(
        query("ru.vat.invoice", json!({})).await?["invoices"]
            .as_array()
            .map(Vec::len),
        inv_n
    );
    assert_eq!(
        query("ru.vat.deduction_cap", json!({})).await?["rows"]
            .as_array()
            .map(Vec::len),
        Some(0)
    );

    write(claim_new(
        "ru-vat-purch-claim-1",
        fu,
        DOC_PURCH_2026,
        "П-2026/01",
        1_000_000,
        json!({"allocationKey": "claim-part-1"}),
    ))
    .await?;
    let caps = query("ru.vat.deduction_cap", json!({})).await?;
    let inv = caps["rows"][0]["vatInvoiceId"]
        .as_str()
        .ok_or("missing cap inv")?
        .to_owned();
    assert_eq!(
        (
            &caps["rows"][0]["cumDeducted"]["minor"],
            &caps["rows"][0]["windowExpiresOn"]
        ),
        (&json!("1000000"), &json!("2029-03-31"))
    );

    assert_err_has(
        write(claim_ex(
            "ru-vat-fu-mismatch-deny",
            fu2,
            &inv,
            "2026-Q1",
            100_000,
            json!({}),
        ))
        .await,
        "aifina.tax.filing_unit_mismatch",
    );
    let exp_p = json!({"titleTransferDate": "2027-01-01", "physicalReceiptDate": "2027-01-01", "claimDate": "2029-04-01"});
    assert_err_has(
        write(claim_ex(
            "ru-vat-window-altered-deny",
            fu,
            &inv,
            "2029-Q2",
            100_000,
            exp_p,
        ))
        .await,
        "aifina.tax.vat_deduction_window_expired",
    );
    write(claim_ex(
        "ru-vat-window-lastday-ok",
        fu,
        &inv,
        "2029-Q1",
        100_000,
        json!({"claimDate": "2029-03-31"}),
    ))
    .await?;
    assert_err_has(
        write(claim_ex(
            "ru-vat-cap-exceeded-deny",
            fu,
            &inv,
            "2026-Q1",
            1_100_001,
            json!({}),
        ))
        .await,
        "aifina.tax.vat_deduction_cap_exceeded",
    );
    let carry_p = json!({"originKind": "ADVANCE_VAT76", "titleTransferDate": "2026-04-15", "physicalReceiptDate": "2026-04-15", "claimDate": "2026-04-15", "kvoCode": "22"});
    assert_err_has(
        write(claim_ex(
            "ru-vat-carryover-deny",
            fu,
            &inv,
            "2026-Q2",
            100_000,
            carry_p,
        ))
        .await,
        "aifina.tax.vat_carryover_not_allowed",
    );
    write(claim_new(
        "ru-vat-os-full-ok",
        fu,
        DOC_PURCH_OS,
        "ОС-2026/01",
        2_200_000,
        os_p,
    ))
    .await?;
    Ok(inv)
}

/// Verifies Blocker 6 lock-vs-mismatch precedence on locked `2026-Q2` (`fu`) and `2026-Q4` (`fu2`).
pub async fn verify_locked_precedence(
    write: &impl AsyncFn(Call) -> Result<(String, bool), String>,
    ev: &VatEvidence,
    tag: &str,
) -> Result<(), String> {
    let early = json!({"titleTransferDate": "2026-07-05", "physicalReceiptDate": "2026-07-10", "sfReceivedAtMs": 1_783_728_000_000_i64, "claimDate": "2026-06-30"});
    assert_err_has(
        write(claim_ex(
            &format!("{tag}-lock"),
            &ev.filing_unit_id,
            &ev.partial_cap_invoice_id,
            "2026-Q2",
            100_000,
            early,
        ))
        .await,
        "aifina.tax.period_locked",
    );
    assert_err_has(
        write(claim_ex(
            &format!("{tag}-mism"),
            &ev.filing_unit_2_id,
            &ev.partial_cap_invoice_id,
            "2026-Q4",
            100_000,
            json!({"claimDate": "2026-10-15"}),
        ))
        .await,
        "aifina.tax.filing_unit_mismatch",
    );
    Ok(())
}

/// Verifies Major 3 admitted sibling-org read isolation & foreign-reference write rejection.
pub async fn verify_sibling_isolation(
    sib_write: &impl AsyncFn(Call) -> Result<(String, bool), String>,
    mut sib_query: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    rel: &Release,
    owner_inv: &str,
    tag: &str,
) -> Result<(), String> {
    sib_write(Call::new(
        "tax.install_pack",
        &format!("{tag}-inst"),
        rel.request.clone(),
    ))
    .await?;
    let unit_b = json!({"packCode":"pack.ru.vat.2026","preset":"ru_osno_vat_22","period":"2026-Q2","start":"2026-01-01","end":"2026-06-30"});
    let (sib_fu, _) = sib_write(Call::new(
        "tax.provision_filing_unit",
        &format!("{tag}-unit"),
        unit_b,
    ))
    .await?;
    for (view, field) in [
        ("ru.vat.invoice", "invoices"),
        ("ru.vat.purchase_book", "rows"),
        ("ru.vat.sales_book", "rows"),
        ("ru.vat.advance_ledger", "rows"),
        ("ru.vat.deduction_cap", "rows"),
        ("ru.vat.separate_prop", "rows"),
    ] {
        assert_eq!(
            sib_query(view, json!({})).await?[field]
                .as_array()
                .map(Vec::len),
            Some(0),
            "sibling saw rows in {view}"
        );
    }
    let bad = sib_write(claim_ex(
        &format!("{tag}-xref"),
        &sib_fu,
        owner_inv,
        "2026-Q2",
        100_000,
        json!({"claimDate": "2026-04-15"}),
    ))
    .await;
    assert!(bad.is_err(), "sibling foreign-ref write must fail");
    Ok(())
}
