//! Shared RU VAT 2026 E2E acceptance scenario exercised identically on PG 19 and encrypted SQLite3MC.

/// Purchase-book deduction rules exercise (Rule of 25th, OS/NMA lock, guards, rollback, cap).
pub mod books;
/// Reproducible RU VAT TUF-delegated release, Dual-DB seeds, and predecessor upgrade fixtures.
pub mod fixtures;
/// Shared Stage 6V quarterly close WASM Art. 170 exercise.
pub mod stage_6v;

use serde_json::{Value, json};

use crate::document_scenario::Call;
use crate::tax_bundle::Release;
use fixtures::{
    BUYER_PARTY, DOC_ADV_2025, DOC_ADV_2026, DOC_PURCH_2026, DOC_PURCH_OS, DOC_SHP_2026,
    DOC_TOPUP_2026, DOC_UKD_2025,
};

/// Durable evidence returned by [`exercise`] for post-restart, replay, RLS, and concurrency checks.
pub struct VatEvidence {
    /// Provisioned `ru_osno_vat_22` filing unit ID.
    pub filing_unit_id: String,
    /// Compiled `KND1151001` return snapshot ID.
    pub knd_snapshot_id: String,
    /// E2E-07 shipment invoice ID (`SHIPMENT_UPD1` with `line_5b`).
    pub shipment_invoice_id: String,
    /// Standard purchase invoice ID with `1,200,000` remaining deduction cap (for concurrency race!).
    pub partial_cap_invoice_id: String,
    /// Exact committed `ru.vat.advance.open` call for post-restart idempotency replay.
    pub replay_advance_call: Call,
    /// Aggregate ID of `replay_advance_call`.
    pub replay_advance_id: String,
    /// Genuine sealed RSBU journal entry ID posted via `ledger.post_manual_memo`.
    pub source_entry_id: String,
}

fn rub(minor: i64) -> Value {
    json!({"currency": "RUB", "minor": minor.to_string()})
}

/// Runs the full RU VAT 2026 scenario (TUF delegated install, `KND1151001`, E2E-07, transition
/// scenarios 1 & 4, B2C KVO 26, 4-date cutoff, OS/NMA lock, cap/carryover/window, rollback, Stage 6V).
pub async fn exercise(
    write: impl AsyncFn(Call) -> Result<(String, bool), String>,
    mut query: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    rel: &Release,
) -> Result<VatEvidence, String> {
    // 0. Bootstrap RSBU + MGMT CoA and post genuine sealed GL entries for composite FK + Stage 6V.
    let gl = stage_6v::bootstrap_gl(&write, &mut query).await?;
    let src = &gl.entry_id;

    // 1. Install real signed RU pack via TUF publisher key delegation + idempotent concurrent join.
    let inst = |k| Call::new("tax.install_pack", k, rel.request.clone());
    let (a, b) =
        futures_util::future::join(write(inst("ru-vat-inst-a")), write(inst("ru-vat-inst-b")))
            .await;
    assert_eq!(
        a?.0, b?.0,
        "idempotent RU pack install must return same install ID"
    );

    // 2. Provision OSNO VAT 22% filing unit (2026-Q2 covering 2026-01-01..2026-06-30) and a second unit.
    let (fu, _) = write(Call::new(
        "tax.provision_filing_unit",
        "ru-vat-unit-osno",
        json!({"packCode":"pack.ru.vat.2026","preset":"ru_osno_vat_22","period":"2026-Q2","start":"2026-01-01","end":"2026-06-30"}),
    ))
    .await?;
    let (fu2, _) = write(Call::new(
        "tax.provision_filing_unit",
        "ru-vat-unit-usn5",
        json!({"packCode":"pack.ru.vat.2026","preset":"ru_osno_vat_22","period":"2026-Q1","start":"2026-01-01","end":"2026-03-31"}),
    ))
    .await?;

    // 3. Quote 2026 22/122 advance & 2026 22/100 shipment via installed signed RU pack rules.
    for (doc, want) in [(DOC_ADV_2026, "2200000"), (DOC_SHP_2026, "2200000")] {
        let q = query("tax.quote", json!({"filingUnitId": fu, "sourceDocId": doc})).await?;
        assert_eq!(q["legs"][0]["tax"]["minor"], want, "quote {doc}");
    }

    // 4. Commit immutable tax events for all documents and compile KND1151001 return!
    let mut ev_ids = Vec::new();
    for (idx, (doc, per)) in [
        (DOC_ADV_2026, "2026-Q2"),
        (DOC_SHP_2026, "2026-Q2"),
        (DOC_ADV_2025, "2026-Q2"),
        (DOC_TOPUP_2026, "2026-Q2"),
        (DOC_UKD_2025, "2026-Q2"),
        (DOC_PURCH_2026, "2026-Q2"),
        (DOC_PURCH_OS, "2026-Q2"),
    ]
    .into_iter()
    .enumerate()
    {
        let (ev, _) = write(Call::new(
            "tax.commit",
            &format!("ru-vat-commit-{idx:02}"),
            json!({"filingUnitId": fu, "sourceDocId": doc, "reportingPeriod": per}),
        ))
        .await?;
        ev_ids.push(ev);
    }
    let (ev_adv26, ev_shp26, ev_adv25, ev_topup, ev_ukd25, ev_purch, ev_os) = (
        &ev_ids[0], &ev_ids[1], &ev_ids[2], &ev_ids[3], &ev_ids[4], &ev_ids[5], &ev_ids[6],
    );
    let (knd_snap, _) = write(Call::new(
        "tax.compile_return",
        "ru-vat-knd-1151001",
        json!({"filingUnitId": fu, "period": "2026-Q2", "formCode": "KND1151001"}),
    ))
    .await?;

    // 5. E2E-07: Advance 12,200,000 -> VAT 2,200,000 -> Shipment clearing 2026-04-20 (line 5b, col 11a, col 7a, 76.AV = 0).
    let replay_adv_call = Call::new(
        "ru.vat.advance.open",
        "ru-vat-adv-open-e2e07",
        json!({
            "filingUnitId": fu,
            "taxEventId": ev_adv26,
            "buyerPartyId": BUYER_PARTY,
            "sourceEntryId": src,
            "invoiceKind": "ADVANCE_ASCHF",
            "number": "АСЧФ-2026/01",
            "invoiceDate": "2026-04-08",
            "gross": rub(12_200_000),
            "vat": rub(2_200_000),
            "vatRateCode": "22/122",
            "kvoCode": "02",
            "ipOgrnip": "326774600123456",
            "ipOgrnipDate": "2026-01-15"
        }),
    );
    let (adv26_inv, _) = write(replay_adv_call.clone()).await?;
    let (shp26_inv, _) = write(Call::new(
        "ru.vat.advance.clear",
        "ru-vat-adv-clear-e2e07",
        json!({
            "filingUnitId": fu,
            "taxEventId": ev_shp26,
            "buyerPartyId": BUYER_PARTY,
            "sourceEntryId": src,
            "shipmentSfNo": "УПД-2026/20",
            "shipmentSfDate": "2026-04-20",
            "shipmentGross": rub(12_200_000),
            "shipmentVat": rub(2_200_000),
            "shipmentVatRateCode": "22",
            "salesKvo": "01",
            "advanceDeductionKvo": "22",
            "clearedAdvances": [{"advanceInvoiceId": adv26_inv, "clearVat": rub(2_200_000)}]
        }),
    ))
    .await?;

    // 6. Transition Scenario 1: 2025 advance (2,000,000) + 2026 RATE_TOPUP_KSF (+200,000) -> both cleared in line 5b!
    let (adv25_inv, _) = write(Call::new(
        "ru.vat.advance.open",
        "ru-vat-s1-adv25",
        json!({
            "filingUnitId": fu,
            "taxEventId": ev_adv25,
            "buyerPartyId": BUYER_PARTY,
            "sourceEntryId": src,
            "invoiceKind": "ADVANCE_ASCHF",
            "number": "А-2025/15",
            "invoiceDate": "2025-12-15",
            "gross": rub(12_000_000),
            "vat": rub(2_000_000),
            "vatRateCode": "20/120",
            "kvoCode": "02"
        }),
    ))
    .await?;
    let (topup_inv, _) = write(Call::new(
        "ru.vat.advance.open",
        "ru-vat-s1-topup26",
        json!({
            "filingUnitId": fu,
            "taxEventId": ev_topup,
            "buyerPartyId": BUYER_PARTY,
            "sourceEntryId": src,
            "invoiceKind": "RATE_TOPUP_KSF",
            "number": "КСФ-2026/10",
            "invoiceDate": "2026-01-10",
            "origVatInvoiceId": adv25_inv,
            "gross": rub(200_000),
            "vat": rub(200_000),
            "vatRateCode": "22",
            "kvoCode": "02"
        }),
    ))
    .await?;
    write(Call::new(
        "ru.vat.advance.clear",
        "ru-vat-s1-clear-both",
        json!({
            "filingUnitId": fu,
            "taxEventId": ev_topup,
            "buyerPartyId": BUYER_PARTY,
            "sourceEntryId": src,
            "shipmentSfNo": "УПД-2026/25",
            "shipmentSfDate": "2026-01-25",
            "shipmentGross": rub(12_200_000),
            "shipmentVat": rub(2_200_000),
            "shipmentVatRateCode": "22",
            "salesKvo": "01",
            "advanceDeductionKvo": "22",
            "clearedAdvances": [
                {"advanceInvoiceId": adv25_inv, "clearVat": rub(2_000_000)},
                {"advanceInvoiceId": topup_inv, "clearVat": rub(200_000)}
            ]
        }),
    ))
    .await?;

    // 7. Transition Scenario 4 (UKD 2025 -> col 14a/17a = 2,000,000 / 400,000) & B2C KVO 26 (NULL invoice).
    write(Call::new(
        "ru.vat.sales_book.record",
        "ru-vat-s4-ukd-14a17a",
        json!({
            "filingUnitId": fu,
            "issueInvoice": {
                "taxEventId": ev_ukd25,
                "invoiceKind": "UKD502",
                "number": "УКД-2026/01",
                "invoiceDate": "2026-02-05",
                "taxPointDateOverride": "2025-12-18",
                "counterpartyId": BUYER_PARTY
            },
            "vatPeriod": "2026-Q1",
            "sheetKind": "main",
            "kvoCode": "18",
            "buyerPartyId": BUYER_PARTY,
            "salesGross": rub(2_400_000),
            "base": rub(2_000_000),
            "vat": rub(400_000),
            "vatRateCode": "20",
            "sourceEntryId": src
        }),
    ))
    .await?;
    write(Call::new(
        "ru.vat.sales_book.record",
        "ru-vat-b2c-kvo26-null-sf",
        json!({
            "filingUnitId": fu,
            "vatPeriod": "2026-Q2",
            "sheetKind": "main",
            "kvoCode": "26",
            "salesGross": rub(122_000),
            "base": rub(100_000),
            "vat": rub(22_000),
            "vatRateCode": "22",
            "sourceEntryId": src
        }),
    ))
    .await?;

    // 8. Purchase-book rules, filing-unit guard, atomic rollback & partial cap.
    let cap_inv = books::exercise_purchase_book(
        &write,
        &mut query,
        &books::PurchaseBookCtx {
            fu: &fu,
            fu2: &fu2,
            ev_purch,
            ev_os,
            src_entry: src,
        },
    )
    .await?;

    // 9. Stage 6V quarterly close via production `ledger.month_close.run` (WASM Art. 170 80k -> noop -> 42k).
    stage_6v::exercise_stage_6v_close(&write, &mut query, &gl).await?;

    Ok(VatEvidence {
        filing_unit_id: fu,
        knd_snapshot_id: knd_snap,
        shipment_invoice_id: shp26_inv,
        partial_cap_invoice_id: cap_inv,
        replay_advance_call: replay_adv_call,
        replay_advance_id: adv26_inv,
        source_entry_id: gl.entry_id,
    })
}

/// Verifies every persisted RU VAT view via `SemanticQuery` after a full store/host restart.
pub async fn verify_after_restart(
    mut query: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    ev: &VatEvidence,
) -> Result<(), String> {
    let inv = query(
        "ru.vat.invoice",
        json!({"invoiceId": ev.shipment_invoice_id}),
    )
    .await?;
    let i0 = &inv["invoices"][0];
    assert_eq!(i0["invoiceKind"], "SHIPMENT_UPD1");
    assert_eq!(i0["vat"]["currency"], "RUB");
    assert_eq!(i0["vat"]["minor"], "2200000");
    assert!(
        i0["line5bAdvanceSfJcs"]
            .as_str()
            .is_some_and(|s| s.contains("АСЧФ-2026/01") && s.contains("2026-04-08")),
        "missing line 5b after restart: {i0}"
    );

    let sales = query(
        "ru.vat.sales_book",
        json!({"filingUnitId": ev.filing_unit_id}),
    )
    .await?;
    let srows = sales["rows"].as_array().ok_or("missing sales rows")?;
    assert!(
        srows.len() >= 7,
        "expected >= 7 sales rows, got {}",
        srows.len()
    );
    assert!(srows.iter().any(|r| {
        r["col11aAdvanceSfLine5b"]
            .as_str()
            .is_some_and(|s| s.contains("А-2025/15") && s.contains("КСФ-2026/10"))
    }));
    assert!(
        srows
            .iter()
            .any(|r| r["col14aPre2026Base"]["minor"] == "2000000"
                && r["col17aPre2026Vat20"]["minor"] == "400000")
    );
    assert!(
        srows
            .iter()
            .any(|r| r["kvoCode"] == "26" && r["vatInvoiceId"].is_null())
    );

    let purch = query(
        "ru.vat.purchase_book",
        json!({"filingUnitId": ev.filing_unit_id}),
    )
    .await?;
    let prows = purch["rows"].as_array().ok_or("missing purchase rows")?;
    assert!(
        prows.len() >= 4,
        "expected >= 4 purchase rows, got {}",
        prows.len()
    );
    assert!(prows.iter().any(|r| {
        r["kvoCode"] == "22"
            && r["col7aShipmentSfRef"]
                .as_str()
                .is_some_and(|s| s.contains("УПД-2026/20"))
    }));

    let adv = query("ru.vat.advance_ledger", json!({"partyId": BUYER_PARTY})).await?;
    let arows = adv["rows"].as_array().ok_or("missing advance rows")?;
    assert_eq!(
        arows.len(),
        3,
        "expected 3 advance ledger rows (all cleared to 0)"
    );
    for r in arows {
        assert_eq!(
            r["openVat"]["minor"], "0",
            "76.AV must be 0 after clear: {r}"
        );
    }

    let props = query("ru.vat.separate_prop", json!({"vatPeriod": "2026-Q1"})).await?;
    let prows = props["rows"]
        .as_array()
        .ok_or("missing separate_prop rows")?;
    assert_eq!(
        prows.len(),
        2,
        "expected 2 immutable WORM separate_prop snapshots (80k + 42k)"
    );
    assert_eq!(prows[0]["vatDeducted"]["minor"], "5280000");
    assert_eq!(prows[0]["vatToCost"]["minor"], "1320000");
    assert_eq!(prows[1]["ratioExemptPpm"], 42_000);
    assert_eq!(prows[1]["isWithin5pctBarrier"], true);
    assert_eq!(prows[1]["vatDeducted"]["minor"], "6600000");
    assert_eq!(prows[1]["vatToCost"]["minor"], "0");
    Ok(())
}
