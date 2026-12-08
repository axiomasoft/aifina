//! Purchase-book rules exercise: 4-date Rule-of-25th TZ cutoff, OS/NMA partial ban,
//! filing-unit mismatch DB guard, atomic rollback, cap, carryover ban, and full OS claim.

use serde_json::{Value, json};

use crate::document_scenario::Call;
use crate::vat_scenario::fixtures::SELLER_PARTY;

fn rub(minor: i64) -> Value {
    json!({"currency": "RUB", "minor": minor.to_string()})
}

/// References shared across the purchase-book scenario checks.
pub struct PurchaseBookCtx<'a> {
    /// Primary filing unit ID.
    pub fu: &'a str,
    /// Secondary filing unit ID for mismatch-guard testing.
    pub fu2: &'a str,
    /// Committed tax event ID for standard purchase.
    pub ev_purch: &'a str,
    /// Committed tax event ID for OS/NMA purchase.
    pub ev_os: &'a str,
    /// Genuine sealed RSBU journal entry ID.
    pub src_entry: &'a str,
}

/// Exercises purchase-book deduction rules and returns the partial-cap `vat_invoice_id`.
pub async fn exercise_purchase_book(
    write: &impl AsyncFn(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    ctx: &PurchaseBookCtx<'_>,
) -> Result<String, String> {
    let (fu, fu2, ev_purch, ev_os, src_entry) =
        (ctx.fu, ctx.fu2, ctx.ev_purch, ctx.ev_os, ctx.src_entry);
    let ts_apr25_2130 = 1_777_152_600_000_i64; // 2026-04-25T21:30:00Z -> Apr 26 in +03:00!
    let mk_new_purch = |ev: &str, num: &str, no_split: bool| {
        json!({
            "taxEventId": ev,
            "invoiceKind": "SHIPMENT_UPD1",
            "number": num,
            "invoiceDate": "2026-03-31",
            "sellerPartyId": SELLER_PARTY,
            "net": rub(10_000_000),
            "vat": rub(2_200_000),
            "gross": rub(12_200_000),
            "noPartialSplit": no_split
        })
    };
    // 8a. OS/NMA partial split forbidden (422).
    let os_partial = write(Call::new(
        "ru.vat.purchase_book.claim",
        "ru-vat-os-partial-deny",
        json!({
            "filingUnitId": fu,
            "newInvoice": mk_new_purch(ev_os, "ОС-2026/01", true),
            "originKind": "FIXED_OR_INTANGIBLE_ASSET",
            "titleTransferDate": "2026-03-31",
            "physicalReceiptDate": "2026-03-31",
            "sfReceivedAtMs": ts_apr25_2130,
            "orgTzOffsetMinutes": 0,
            "targetVatPeriod": "2026-Q1",
            "targetSheetKind": "main",
            "claimDate": "2026-03-31",
            "claimVat": rub(1_100_000),
            "vatRateCode": "22",
            "kvoCode": "01",
            "sourceEntryId": src_entry
        }),
    ))
    .await;
    assert!(
        matches!(os_partial, Err(ref e) if e.contains("aifina.tax.vat_os_partial_deduction_forbidden")),
        "expected OS partial split ban, got {os_partial:?}"
    );
    // 8b. Rule of 25th in +03:00 -> Apr 26 -> 422 deduction_period_too_early.
    let tz_early = write(Call::new(
        "ru.vat.purchase_book.claim",
        "ru-vat-tz-early-deny",
        json!({
            "filingUnitId": fu,
            "newInvoice": mk_new_purch(ev_purch, "П-2026/01", false),
            "originKind": "STANDARD_PURCHASE",
            "titleTransferDate": "2026-03-31",
            "physicalReceiptDate": "2026-03-31",
            "sfReceivedAtMs": ts_apr25_2130,
            "orgTzOffsetMinutes": 180,
            "targetVatPeriod": "2026-Q1",
            "targetSheetKind": "main",
            "claimDate": "2026-03-31",
            "claimVat": rub(1_000_000),
            "vatRateCode": "22",
            "kvoCode": "01",
            "sourceEntryId": src_entry
        }),
    ))
    .await;
    assert!(
        matches!(tz_early, Err(ref e) if e.contains("aifina.tax.deduction_period_too_early")),
        "expected TZ rule-of-25th rejection, got {tz_early:?}"
    );
    // 8c. Filing unit mismatch DB guard (`fu2` vs `ev_purch` owned by `fu`)!
    let fu_bad = write(Call::new(
        "ru.vat.purchase_book.claim",
        "ru-vat-fu-mismatch-deny",
        json!({
            "filingUnitId": fu2,
            "newInvoice": mk_new_purch(ev_purch, "П-2026/01", false),
            "originKind": "STANDARD_PURCHASE",
            "titleTransferDate": "2026-03-31",
            "physicalReceiptDate": "2026-03-31",
            "sfReceivedAtMs": ts_apr25_2130,
            "orgTzOffsetMinutes": 0,
            "targetVatPeriod": "2026-Q1",
            "targetSheetKind": "main",
            "claimDate": "2026-03-31",
            "claimVat": rub(1_000_000),
            "vatRateCode": "22",
            "kvoCode": "01",
            "sourceEntryId": src_entry
        }),
    ))
    .await;
    assert!(
        matches!(fu_bad, Err(ref e) if e.contains("aifina.tax.filing_unit_mismatch")),
        "expected filing_unit_mismatch guard, got {fu_bad:?}"
    );
    // 8d. Injected failure rollback after invoice + cap write -> zero partial rows, then clean retry succeeds!
    let injected = write(Call::new(
        "ru.vat.purchase_book.claim",
        "ru-vat-rollback-inject",
        json!({
            "filingUnitId": fu,
            "newInvoice": mk_new_purch(ev_purch, "П-2026/01", false),
            "originKind": "STANDARD_PURCHASE",
            "titleTransferDate": "2026-03-31",
            "physicalReceiptDate": "2026-03-31",
            "sfReceivedAtMs": ts_apr25_2130,
            "orgTzOffsetMinutes": 0,
            "targetVatPeriod": "2026-Q1",
            "targetSheetKind": "main",
            "claimDate": "2026-03-31",
            "claimVat": rub(1_000_000),
            "vatRateCode": "22",
            "kvoCode": "01",
            "sourceEntryId": src_entry,
            "allocationKey": "__INJECT_ROLLBACK__"
        }),
    ))
    .await;
    assert!(
        matches!(injected, Err(ref e) if e.contains("injected ru_vat rollback")),
        "expected injected rollback, got {injected:?}"
    );
    assert_eq!(
        query("ru.vat.deduction_cap", json!({})).await?["rows"]
            .as_array()
            .map(Vec::len),
        Some(0),
        "rolled-back purchase claim must leave zero deduction cap rows"
    );
    // Clean retry succeeds claiming 1,000,000 of 2,200,000 (1,200,000 remains for concurrency / cap check).
    write(Call::new(
        "ru.vat.purchase_book.claim",
        "ru-vat-purch-claim-1",
        json!({
            "filingUnitId": fu,
            "newInvoice": mk_new_purch(ev_purch, "П-2026/01", false),
            "originKind": "STANDARD_PURCHASE",
            "titleTransferDate": "2026-03-31",
            "physicalReceiptDate": "2026-03-31",
            "sfReceivedAtMs": ts_apr25_2130,
            "orgTzOffsetMinutes": 0,
            "targetVatPeriod": "2026-Q1",
            "targetSheetKind": "main",
            "claimDate": "2026-03-31",
            "claimVat": rub(1_000_000),
            "vatRateCode": "22",
            "kvoCode": "01",
            "sourceEntryId": src_entry,
            "allocationKey": "claim-part-1"
        }),
    ))
    .await?;
    let caps = query("ru.vat.deduction_cap", json!({})).await?;
    let cap_inv = caps["rows"][0]["vatInvoiceId"]
        .as_str()
        .ok_or("missing cap vatInvoiceId")?
        .to_owned();
    assert_eq!(caps["rows"][0]["cumDeducted"]["minor"], "1000000");

    // 8e. Exceeding remaining cap (1,200,001 > 1,200,000) -> 422 vat_deduction_cap_exceeded.
    let cap_over = write(Call::new(
        "ru.vat.purchase_book.claim",
        "ru-vat-cap-exceeded-deny",
        json!({
            "filingUnitId": fu,
            "vatInvoiceId": cap_inv,
            "originKind": "STANDARD_PURCHASE",
            "titleTransferDate": "2026-03-31",
            "physicalReceiptDate": "2026-03-31",
            "sfReceivedAtMs": ts_apr25_2130,
            "orgTzOffsetMinutes": 0,
            "targetVatPeriod": "2026-Q1",
            "targetSheetKind": "main",
            "claimDate": "2026-03-31",
            "claimVat": rub(1_200_001),
            "vatRateCode": "22",
            "kvoCode": "01",
            "sourceEntryId": src_entry,
            "allocationKey": "claim-over"
        }),
    ))
    .await;
    assert!(
        matches!(cap_over, Err(ref e) if e.contains("aifina.tax.vat_deduction_cap_exceeded")),
        "expected cap exceeded, got {cap_over:?}"
    );
    // 8f. Carryover forbidden on AdvanceVat76 -> 422 vat_carryover_not_allowed.
    let carry = write(Call::new(
        "ru.vat.purchase_book.claim",
        "ru-vat-carryover-deny",
        json!({
            "filingUnitId": fu,
            "vatInvoiceId": cap_inv,
            "originKind": "ADVANCE_VAT76",
            "titleTransferDate": "2026-03-31",
            "physicalReceiptDate": "2026-03-31",
            "sfReceivedAtMs": ts_apr25_2130,
            "orgTzOffsetMinutes": 0,
            "targetVatPeriod": "2026-Q2",
            "targetSheetKind": "main",
            "claimDate": "2026-04-15",
            "claimVat": rub(100_000),
            "vatRateCode": "22",
            "kvoCode": "22",
            "sourceEntryId": src_entry,
            "allocationKey": "carry-deny"
        }),
    ))
    .await;
    assert!(
        matches!(carry, Err(ref e) if e.contains("aifina.tax.vat_carryover_not_allowed")),
        "expected carryover ban, got {carry:?}"
    );
    // 8g. Full OS/NMA deduction succeeds!
    write(Call::new(
        "ru.vat.purchase_book.claim",
        "ru-vat-os-full-ok",
        json!({
            "filingUnitId": fu,
            "newInvoice": mk_new_purch(ev_os, "ОС-2026/01", true),
            "originKind": "FIXED_OR_INTANGIBLE_ASSET",
            "titleTransferDate": "2026-03-31",
            "physicalReceiptDate": "2026-03-31",
            "sfReceivedAtMs": ts_apr25_2130,
            "orgTzOffsetMinutes": 0,
            "targetVatPeriod": "2026-Q1",
            "targetSheetKind": "main",
            "claimDate": "2029-03-31",
            "claimVat": rub(2_200_000),
            "vatRateCode": "22",
            "kvoCode": "01",
            "sourceEntryId": src_entry,
            "allocationKey": "os-full"
        }),
    ))
    .await?;
    Ok(cap_inv)
}
