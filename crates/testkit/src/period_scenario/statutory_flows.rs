//! Shared E2E assertions for pinned-policy fail-closed checks, PBU 22 (91/84), Art. 54, and snapshot links.
use super::tax_pack_seed::{TEST_PACK_SHA256, TEST_POLICY_SNAPSHOT_HASH};
use crate::document_scenario::Call;
use aifina_core::{DocumentId, PrefixedUlid};
use serde_json::{Value, json};

pub(super) struct StatutoryOutcomes {
    pub doc_sme_2024: DocumentId,
    pub doc_mat_2024: DocumentId,
    pub sme_entry_id: String,
    pub mat_entry_id: String,
    pub sme_delta_id: String,
    pub filing_unit_id: String,
    pub replay_call: Call,
}

pub(super) fn money(n: i64) -> Value {
    json!({"minor": n.to_string(), "currency": "RUB"})
}

pub(super) fn policy_payload(simplified: bool, valid_from: &str) -> Value {
    json!({
        "validFrom": valid_from,
        "policy": {
            "materiality": money(10_000_000),
            "simplified": simplified,
            "vatReceiptCutoffDay": 25,
            "vatDeductionYears": 3,
            "art54ClaimYears": 3,
            "packSha256": TEST_PACK_SHA256,
            "ruleSnapshotHash": TEST_POLICY_SNAPSHOT_HASH,
            "roles": {
                "operatingExpenseCode": "26",
                "operatingIncomeCode": "90.01.1",
                "pnlExpenseCode": "91.02",
                "pnlIncomeCode": "91.01",
                "equityExpenseCode": "84.01",
                "equityIncomeCode": "84.01",
                "vatInputCode": "19.04",
                "vatOutputCode": "68.02",
                "payableCode": "60.01",
                "receivableCode": "62.01",
                "mgmtExpenseCode": "M.OPEX",
                "mgmtIncomeCode": "M.REV",
                "mgmtPayableCode": "M.AP",
                "mgmtReceivableCode": "M.AR",
                "mgmtVatInputCode": "M.VAT_REC",
                "mgmtVatOutputCode": "M.VAT_PAY"
            }
        }
    })
}

async fn seal_month_bfo(
    dispatch: &mut impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    tag: &str,
    date: &str,
) -> Result<(), String> {
    for (step, key, epoch, reason) in [
        ("soft", "ledger.period.soft_close", 1, "month close started"),
        (
            "hard",
            "ledger.period.hard_close",
            2,
            "month close finished",
        ),
        ("bfo", "ledger.period.seal_bfo", 3, "owners resolution #1"),
    ] {
        dispatch(Call::new(
            key,
            &format!("{tag}-{step}"),
            json!({"bookCode":"RSBU","periodDate":date,"expectedEpoch":epoch,"reason":reason}),
        ))
        .await?;
    }
    Ok(())
}

pub(super) async fn exercise(
    dir: &str,
    hot_slots: &Value,
    av_91_02: &str,
    av_84_01: &str,
    dispatch: &mut impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
) -> Result<StatutoryOutcomes, String> {
    let doc_sme_2024 = DocumentId::generate();
    let doc_mat_2024 = DocumentId::generate();
    let doc_eq_2025 = DocumentId::generate();
    for (tag, id, date) in [
        ("doc-sme-2024", &doc_sme_2024, "2024-11-18"),
        ("doc-mat-2024", &doc_mat_2024, "2024-11-18"),
        ("doc-eq-2025", &doc_eq_2025, "2025-11-18"),
    ] {
        dispatch(Call::new(
            "doc.draft.create",
            tag,
            json!({"docId":id,"docType":"PRIMARY_ACT","directionId":dir,"economicDate":date,"currency":"RUB"}),
        ))
        .await?;
    }

    // Seal 2024-11 and 2025-11 through OPEN -> SOFT_CLOSED -> HARD_CLOSED -> BFO_APPROVED_SEALED.
    seal_month_bfo(dispatch, "rsbu-2024-11", "2024-11-30").await?;
    seal_month_bfo(dispatch, "rsbu-2025-11", "2025-11-30").await?;

    // BFO_APPROVED_SEALED rejects any further transition.
    let rejection = dispatch(Call::new(
        "ledger.period.soft_close",
        "rsbu-2024-11-immutable",
        json!({"bookCode":"RSBU","periodDate":"2024-11-30","expectedEpoch":4,"reason":"tamper"}),
    ))
    .await
    .err()
    .ok_or("a sealed period accepted a transition")?;
    assert!(
        rejection.starts_with("[409") && rejection.contains("aifina.ledger.sealed_bfo_immutable"),
        "{rejection}"
    );

    let sme_body = json!({
        "documentId": doc_sme_2024,
        "economicDate": "2024-11-18",
        "docSignedOn": "2024-11-18",
        "acceptedOn": "2024-11-18",
        "edoReceivedOn": "2026-05-18",
        "firstOpenDate": "2026-05-18",
        "netAmount": money(10_000_000),
        "vatAmount": money(2_000_000),
        "isBuyer": true,
        "hotSlots": hot_slots,
        "reason": "late act 2024 SME"
    });
    // A scheduled version must leave earlier postings on the SME policy.
    dispatch(Call::new(
        "ledger.period.pin_policy",
        "pin-large",
        policy_payload(false, "2026-05-19"),
    ))
    .await?;

    // No version is effective yet on May 18.
    let rejection = dispatch(Call::new(
        "ledger.period.post_late_document",
        "late-before-policy",
        sme_body.clone(),
    ))
    .await
    .err()
    .ok_or("accepted a posting before the first effective policy")?;
    assert!(
        rejection.starts_with("[422")
            && rejection.contains("aifina.ledger.missing_statutory_policy"),
        "{rejection}"
    );

    // Pin SME policy + fiscal year bases (2024, 2025, 2026 profitable).
    dispatch(Call::new(
        "ledger.period.pin_policy",
        "pin-sme",
        policy_payload(true, "2024-01-01"),
    ))
    .await?;
    for (year, paid) in [
        (2024, "2025-03-28"),
        (2025, "2026-03-28"),
        (2026, "2027-03-28"),
    ] {
        dispatch(Call::new(
            "ledger.period.record_fiscal_tax_state",
            &format!("fiscal-{year}"),
            json!({"state":{"fiscalYear":year,"profitBase":money(50_000_000),"paidOn":paid}}),
        ))
        .await?;
    }

    // 1. SME PBU 22 (91.02) + Art. 54 barrier (20% -> 25%): NU=0 + PERM_ART54_PRIOR_YEAR_RATE + delta -10M/-2M.
    let replay_call = Call::new(
        "ledger.period.post_late_document",
        "late-sme-2024",
        sme_body,
    );
    let (sme_entry_id, _) = dispatch(replay_call.clone()).await?;
    let sme_group = query("fin.journal_entry", json!({"entryId": sme_entry_id})).await?;
    let sme_rsbu_line = &sme_group["posting"]["entries"][0]["lines"][0];
    assert_eq!(sme_rsbu_line["leg"]["accountVersionId"], json!(av_91_02));
    assert_eq!(sme_rsbu_line["nuAmount"], money(0));
    assert_eq!(sme_rsbu_line["pbu18Origin"], json!("pnl_99"));
    assert_eq!(
        sme_rsbu_line["taxDiffCode"],
        json!("PERM_ART54_PRIOR_YEAR_RATE")
    );
    assert_eq!(
        sme_group["posting"]["entries"][0]["occurredOn"],
        json!("2026-05-18")
    );
    assert_eq!(
        sme_group["posting"]["entries"][1]["occurredOn"],
        json!("2024-11-18")
    );
    assert_eq!(sme_group["posting"]["edoReceivedOn"], json!("2026-05-18"));

    let sme_deltas = query(
        "fin.tax_amended_delta",
        json!({"sourceDocumentId": doc_sme_2024}),
    )
    .await?;
    let sme_delta = &sme_deltas[0];
    assert_eq!(sme_delta["errFiscalYear"], json!(2024));
    assert_eq!(sme_delta["baseDelta"], money(-10_000_000));
    assert_eq!(sme_delta["taxDelta"], money(-2_000_000));
    assert_eq!(sme_delta["errYearRateNum"], json!(20));
    assert_eq!(sme_delta["errYearRateDen"], json!(100));
    assert_eq!(sme_delta["errYearTaxRateBps"], json!(2000));
    assert_eq!(sme_delta["packSha256"], json!(TEST_PACK_SHA256));
    assert!(sme_delta["retroBfoRestatementYear"].is_null());
    let sme_delta_id = sme_delta["id"]
        .as_str()
        .ok_or("missing amended delta id")?
        .to_owned();

    // Link immutable delta to a declaration snapshot via append-only link table.
    let filing_unit_id = PrefixedUlid::generate("tax")
        .map_err(|e| e.to_string())?
        .to_string();
    dispatch(Call::new(
        "ledger.period.link_amended_snapshot",
        "link-sme-snapshot",
        json!({
            "amendedDeltaId": sme_delta_id,
            "filingUnitId": filing_unit_id,
            "packSha256": TEST_PACK_SHA256,
            "ruleSnapshotHash": TEST_POLICY_SNAPSHOT_HASH
        }),
    ))
    .await?;
    let sme_vat = query("fin.vat_register", json!({"documentId": doc_sme_2024})).await?;
    assert_eq!(sme_vat[0]["vatPeriod"], json!("2026-Q2"));
    assert_eq!(sme_vat[0]["vatSheetKind"], json!("main"));
    assert_eq!(sme_vat[0]["vatAmount"], money(2_000_000));

    // 2. Material error (simplified=false, net=10M >= materiality=10M) -> 84.01, equity_84, retro year 2024.
    let (mat_entry_id, _) = dispatch(Call::new(
        "ledger.period.post_late_document",
        "late-mat-2024",
        json!({
            "documentId": doc_mat_2024,
            "economicDate": "2024-11-18",
            "docSignedOn": "2024-11-18",
            "acceptedOn": "2024-11-18",
            "edoReceivedOn": "2026-05-18",
            "firstOpenDate": "2026-05-19",
            "netAmount": money(10_000_000),
            "vatAmount": money(2_000_000),
            "isBuyer": true,
            "hotSlots": hot_slots,
            "reason": "late act 2024 material"
        }),
    ))
    .await?;
    let mat_group = query("fin.journal_entry", json!({"entryId": mat_entry_id})).await?;
    assert_eq!(
        mat_group["posting"]["reconBridgeCode"],
        json!("PRIOR_PERIOD_RESTATEMENT_84")
    );
    assert_eq!(
        mat_group["posting"]["entries"][0]["lines"][0]["leg"]["accountVersionId"],
        json!(av_84_01)
    );
    assert_eq!(
        mat_group["posting"]["entries"][0]["lines"][0]["nuAmount"],
        money(0)
    );
    assert_eq!(
        mat_group["posting"]["entries"][0]["lines"][0]["pbu18Origin"],
        json!("equity_84")
    );
    let mat_deltas = query(
        "fin.tax_amended_delta",
        json!({"sourceDocumentId": doc_mat_2024}),
    )
    .await?;
    assert_eq!(mat_deltas[0]["retroBfoRestatementYear"], json!(2024));
    assert_eq!(mat_deltas[0]["baseDelta"], money(-10_000_000));
    assert_eq!(mat_deltas[0]["taxDelta"], money(-2_000_000));

    // 3. Equal-rate control (2025 25/100 -> 2026 25/100): passes with current NU = 5_000_000, 0 amended delta.
    let (eq_entry_id, _) = dispatch(Call::new(
        "ledger.period.post_late_document",
        "late-eq-2025",
        json!({
            "documentId": doc_eq_2025,
            "economicDate": "2025-11-18",
            "docSignedOn": "2025-11-18",
            "acceptedOn": "2025-11-18",
            "edoReceivedOn": "2026-05-18",
            "firstOpenDate": "2026-05-18",
            "netAmount": money(5_000_000),
            "vatAmount": null,
            "isBuyer": true,
            "hotSlots": hot_slots,
            "reason": "late act 2025 equal rate"
        }),
    ))
    .await?;
    let eq_group = query("fin.journal_entry", json!({"entryId": eq_entry_id})).await?;
    assert_eq!(
        eq_group["posting"]["entries"][0]["lines"][0]["nuAmount"],
        money(5_000_000)
    );
    let eq_deltas = query(
        "fin.tax_amended_delta",
        json!({"sourceDocumentId": doc_eq_2025}),
    )
    .await?;
    assert_eq!(eq_deltas, json!([]));

    Ok(StatutoryOutcomes {
        doc_sme_2024,
        doc_mat_2024,
        sme_entry_id,
        mat_entry_id,
        sme_delta_id,
        filing_unit_id,
        replay_call,
    })
}
