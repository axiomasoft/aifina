//! Shared RU VAT 2026 E2E acceptance scenario exercised identically on PG 19 and encrypted SQLite3MC.

/// Purchase-book deduction rules exercise (Rule of 25th, OS/NMA lock, persisted 3y window, guards, rollback, cap).
pub mod books;
/// Reproducible RU VAT TUF-delegated release, Dual-DB seeds, and immutable P4.1 upgrade fixtures.
pub mod fixtures;
/// Foreign-currency invoices and immutable event-to-GL evidence.
pub mod foreign_invoice;
/// Historical FX deduction sealed using the original conversion of document VAT.
pub mod foreign_purchase_history;
mod fx_advances;
mod fx_reclassification;
mod fx_rewind;
/// Settlement unallocation and its statutory VAT book inverse across both stores.
pub mod fx_unallocation;
/// Durable evidence for a failed purchase deduction and same-key retry.
pub mod rollback;
/// Persisted Art. 170 snapshot evidence.
pub mod snapshots;
/// Shared Stage 6V quarterly close WASM Art. 170 + NMA `19.02` + Section 3 ruble rounding exercise.
pub mod stage_6v;

use serde_json::{Value, json};

use crate::document_scenario::Call;
use crate::tax_bundle::Release;
use fixtures::{
    BUYER_CONTRACT, BUYER_PARTY, DOC_ADV_2025, DOC_ADV_2026, DOC_ADV_USD_2026, DOC_B2C_2026,
    DOC_SHP_2026, DOC_SHP_S1_2026, DOC_TOPUP_2026, DOC_UKD_2025, SELLER_PARTY,
};

/// Durable evidence returned by [`exercise`] for post-restart, replay, RLS, lock-order, and concurrency checks.
pub struct VatEvidence {
    /// Provisioned primary `ru_osno_vat_22` filing unit ID (`2025-10-01..2026-06-30`, `2026-Q2`).
    pub filing_unit_id: String,
    /// Secondary `ru_osno_vat_22` filing unit ID (`2026-10-01..2026-12-31`, `2026-Q4`) for locked-mismatch tests.
    pub filing_unit_2_id: String,
    /// Compiled `KND1151001` return snapshot ID.
    pub knd_snapshot_id: String,
    /// E2E-07 shipment invoice ID (`SHIPMENT_UPD1` with `line_5b`).
    pub shipment_invoice_id: String,
    /// Standard purchase invoice ID with `1,100,000` remaining deduction cap (for concurrency race).
    pub partial_cap_invoice_id: String,
    /// Open USD advance invoice ID (`22,000` USD remaining after rejected RUB clearings).
    pub usd_advance_invoice_id: String,
    /// Old purchase-book row and statutory journal evidence for post-restart claims.
    pub historic_purchase: foreign_purchase_history::HistoricDeductions,
    settled_advance: fx_advances::Evidence,
    /// Exact committed `ru.vat.advance.open` call for post-restart idempotency replay.
    pub replay_advance_call: Call,
    /// Aggregate ID of `replay_advance_call`.
    pub replay_advance_id: String,
}

fn ccy(code: &str, minor: i64) -> Value {
    json!({"currency": code, "minor": minor.to_string()})
}

fn adv_open_call(
    idem: &str,
    fu: &str,
    doc: &str,
    kind: &str,
    num: &str,
    orig: Option<&str>,
) -> Call {
    let mut b = json!({
        "filingUnitId": fu, "sourceDocId": doc, "buyerPartyId": BUYER_PARTY, "contractId": BUYER_CONTRACT,
        "invoiceKind": kind, "number": num, "kvoCode": "02"
    });
    if let Some(o) = orig {
        b["origVatInvoiceId"] = json!(o);
    }
    Call::new("ru.vat.advance.open", idem, b)
}

fn adv_clear_call(idem: &str, fu: &str, doc: &str, buyer: &str, sf: &str, items: Value) -> Call {
    Call::new(
        "ru.vat.advance.clear",
        idem,
        json!({
            "filingUnitId": fu, "sourceDocId": doc, "buyerPartyId": buyer, "contractId": BUYER_CONTRACT,
            "shipmentSfNo": sf, "salesKvo": "01", "advanceDeductionKvo": "22", "clearedAdvances": items
        }),
    )
}

/// Runs the full RU VAT 2026 scenario across authoritative `tax_event` + GL + books, E2E-07,
/// USD/counterparty guards, transition scenarios 1 & 4, B2C KVO 26, `KND1151001`, purchase book rules,
/// and production Stage 6V + NMA `19.02` + Section 3 ruble rounding.
pub async fn exercise(
    write: impl AsyncFn(Call) -> Result<(String, bool), String>,
    mut query: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    rel: &Release,
) -> Result<VatEvidence, String> {
    let write = async |call: Call| {
        let idempotency = call.idempotency.clone();
        let operation = call.key;
        write(call)
            .await
            .map_err(|e| format!("{operation} ({idempotency}): {e}"))
    };
    let mut query = async |key: &str, filters: Value| {
        let context = filters.to_string();
        query(key, filters)
            .await
            .map_err(|e| format!("{key} {context}: {e}"))
    };
    let gl = stage_6v::bootstrap_gl(&write, &mut query).await?;
    let inst = |k| Call::new("tax.install_pack", k, rel.request.clone());
    let mut mismatched = inst("ru-vat-mismatched-component");
    // A valid empty WASI component has a different digest from the signed release.
    mismatched.body["module"] = json!("AGFzbQ0AAQA=");
    let rejected = write(mismatched)
        .await
        .err()
        .ok_or("installer accepted a mismatched WASM digest")?;
    assert!(
        rejected.contains("companion component digest mismatch"),
        "{rejected}"
    );
    let (a, b) =
        futures_util::future::join(write(inst("ru-vat-inst-a")), write(inst("ru-vat-inst-b")))
            .await;
    assert_eq!(
        a?.0, b?.0,
        "idempotent RU pack install must return same install ID"
    );

    let (fu, _) = write(Call::new("tax.provision_filing_unit", "ru-vat-unit-osno",
        json!({"packCode":"pack.ru.vat.2026","preset":"ru_osno_vat_22","period":"2026-Q2","start":"2025-10-01","end":"2026-06-30"}))).await?;
    let (fu2, _) = write(Call::new("tax.provision_filing_unit", "ru-vat-unit-alt",
        json!({"packCode":"pack.ru.vat.2026","preset":"ru_osno_vat_22","period":"2026-Q4","start":"2026-10-01","end":"2026-12-31"}))).await?;

    for (doc, want) in [
        (DOC_ADV_2026, "2200000"),
        (DOC_SHP_2026, "2200000"),
        (DOC_ADV_2025, "2000000"),
        (DOC_TOPUP_2026, "200000"),
        (DOC_UKD_2025, "400000"),
    ] {
        assert_eq!(
            query("tax.quote", json!({"filingUnitId": fu, "sourceDocId": doc})).await?["legs"][0]["tax"]
                ["minor"],
            want,
            "quote {doc}"
        );
    }

    // E2E-07: Authoritative advance.open (`tax_event` + sealed GL `76.AV/68.02` + books in ONE TX).
    let mut replay_adv_call = adv_open_call(
        "ru-vat-adv-open-e2e07",
        &fu,
        DOC_ADV_2026,
        "ADVANCE_ASCHF",
        "АСЧФ-2026/01",
        None,
    );
    (
        replay_adv_call.body["ipOgrnip"],
        replay_adv_call.body["ipOgrnipDate"],
    ) = (json!("326774600123457"), json!("2026-01-15"));
    let (adv26_inv, _) = write(replay_adv_call.clone()).await?;
    let adv_chk = query("ru.vat.invoice", json!({"invoiceId": adv26_inv})).await?;
    let a0 = &adv_chk["invoices"][0];
    assert_eq!(
        (
            &a0["invoiceDate"],
            &a0["vat"]["minor"],
            &a0["gross"]["minor"]
        ),
        (&json!("2026-04-08"), &json!("2200000"), &json!("12200000"))
    );
    let adv_sb = query("ru.vat.sales_book", json!({"filingUnitId": fu})).await?;
    let adv_gl_id = adv_sb["rows"][0]["sourceEntryId"]
        .as_str()
        .ok_or("missing adv sourceEntryId")?;
    let adv_gl = query("fin.journal_entry", json!({"entryId": adv_gl_id})).await?;
    let ls = &adv_gl["posting"]["entries"][0]["lines"];
    assert_eq!(
        (
            &ls[0]["leg"]["accountVersionId"],
            &ls[1]["leg"]["accountVersionId"],
            &ls[0]["leg"]["baseAmount"]["minor"]
        ),
        (
            &json!(gl.versions["76.АВ"]),
            &json!(gl.versions["68.02"]),
            &json!("2200000")
        )
    );

    // Counterparty mismatch & USD cross-currency clearings rejected without mutating open balances.
    let wp = write(adv_clear_call(
        "ru-vat-adv-wrong-party-deny",
        &fu,
        DOC_SHP_2026,
        SELLER_PARTY,
        "УПД-BAD-PARTY",
        json!([{"advanceInvoiceId": adv26_inv, "clearVat": ccy("RUB", 2_200_000)}]),
    ))
    .await;
    assert!(
        matches!(wp, Err(ref e) if e.contains("aifina.tax.counterparty_mismatch")),
        "got {wp:?}"
    );
    let (usd_adv_inv, _) = write(adv_open_call(
        "ru-vat-adv-open-usd",
        &fu,
        DOC_ADV_USD_2026,
        "ADVANCE_ASCHF",
        "АСЧФ-USD/01",
        None,
    ))
    .await?;
    for (tag, cv) in [
        ("ru-vat-usd-ccy-rub-deny", ccy("RUB", 22_000)),
        ("ru-vat-usd-ccy-nobatch-deny", ccy("USD", 22_000)),
    ] {
        let bad = write(adv_clear_call(
            tag,
            &fu,
            DOC_SHP_2026,
            BUYER_PARTY,
            "УПД-BAD-CCY",
            json!([{"advanceInvoiceId": usd_adv_inv, "clearVat": cv}]),
        ))
        .await;
        assert!(
            matches!(bad, Err(ref e) if e.contains("aifina.tax.currency_mismatch")),
            "{tag}: {bad:?}"
        );
    }

    let settled_advance = fx_advances::exercise(&write, &mut query, &fu, &gl, &usd_adv_inv).await?;

    // E2E-07 RUB shipment clearing + Transition Scenario 1 (2025 advance + 2026 RATE_TOPUP_KSF).
    let (shp26_inv, _) = write(adv_clear_call(
        "ru-vat-adv-clear-e2e07",
        &fu,
        DOC_SHP_2026,
        BUYER_PARTY,
        "УПД-2026/20",
        json!([{"advanceInvoiceId": adv26_inv, "clearVat": ccy("RUB", 2_200_000)}]),
    ))
    .await?;
    let (adv25_inv, _) = write(adv_open_call(
        "ru-vat-s1-adv25",
        &fu,
        DOC_ADV_2025,
        "ADVANCE_ASCHF",
        "А-2025/15",
        None,
    ))
    .await?;
    let (topup_inv, _) = write(adv_open_call(
        "ru-vat-s1-topup26",
        &fu,
        DOC_TOPUP_2026,
        "RATE_TOPUP_KSF",
        "КСФ-2026/10",
        Some(&adv25_inv),
    ))
    .await?;
    write(adv_clear_call("ru-vat-s1-clear-both", &fu, DOC_SHP_S1_2026, BUYER_PARTY, "УПД-2026/25",
        json!([{"advanceInvoiceId": adv25_inv, "clearVat": ccy("RUB", 2_000_000)}, {"advanceInvoiceId": topup_inv, "clearVat": ccy("RUB", 200_000)}]))).await?;

    // Transition Scenario 4 (archival 2025 UKD -> col 14a/17a) & B2C KVO 26 (NULL invoice).
    write(Call::new("ru.vat.sales_book.record", "ru-vat-s4-ukd-14a17a", json!({
        "filingUnitId": fu, "sourceDocId": DOC_UKD_2025,
        "issueInvoice": {"invoiceKind": "UKD502", "number": "УКД-2026/01", "invoiceDate": "2026-02-05", "counterpartyId": BUYER_PARTY},
        "vatPeriod": "2026-Q1", "sheetKind": "main", "kvoCode": "18", "buyerPartyId": BUYER_PARTY
    }))).await?;
    write(Call::new("ru.vat.sales_book.record", "ru-vat-b2c-kvo26-null-sf", json!({
        "filingUnitId": fu, "sourceDocId": DOC_B2C_2026, "vatPeriod": "2026-Q2", "sheetKind": "main", "kvoCode": "26"
    }))).await?;

    let cap_inv = books::exercise_purchase_book(
        &write,
        &mut query,
        &books::PurchaseBookCtx { fu: &fu, fu2: &fu2 },
    )
    .await?;
    let (knd_snap, _) = write(Call::new(
        "tax.compile_return",
        "ru-vat-knd-1151001",
        json!({"filingUnitId": fu, "period": "2026-Q2", "formCode": "KND1151001"}),
    ))
    .await?;
    stage_6v::exercise_stage_6v_close(&write, &mut query, &gl).await?;
    foreign_invoice::exercise(&write, &mut query, &fu).await?;
    let historic_purchase = foreign_purchase_history::prepare(&write, &mut query, &fu, &gl).await?;

    Ok(VatEvidence {
        filing_unit_id: fu,
        filing_unit_2_id: fu2,
        knd_snapshot_id: knd_snap,
        shipment_invoice_id: shp26_inv,
        partial_cap_invoice_id: cap_inv,
        usd_advance_invoice_id: usd_adv_inv,
        historic_purchase,
        settled_advance,
        replay_advance_call: replay_adv_call,
        replay_advance_id: adv26_inv,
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
    assert_eq!(
        (
            &i0["invoiceKind"],
            &i0["invoiceDate"],
            &i0["vat"]["currency"],
            &i0["vat"]["minor"]
        ),
        (
            &json!("SHIPMENT_UPD1"),
            &json!("2026-04-20"),
            &json!("RUB"),
            &json!("2200000")
        )
    );
    assert!(
        i0["line5bAdvanceSfJcs"]
            .as_str()
            .is_some_and(|s| s.contains("АСЧФ-2026/01") && s.contains("2026-04-08"))
    );

    let sales = query(
        "ru.vat.sales_book",
        json!({"filingUnitId": ev.filing_unit_id}),
    )
    .await?;
    let srows = sales["rows"].as_array().ok_or("missing sales rows")?;
    assert!(
        srows.len() >= 8,
        "expected >= 8 sales rows, got {}",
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
        prows.len() >= 5,
        "expected >= 5 purchase rows, got {}",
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
    ev.settled_advance.verify(arows)?;
    assert_eq!(arows.len(), 6);
    for r in arows {
        if r["vatInvoiceId"] == ev.usd_advance_invoice_id {
            assert_eq!(
                (&r["openVat"]["currency"], &r["openVat"]["minor"]),
                (&json!("USD"), &json!("22000"))
            );
        } else if r["openVat"]["currency"] == "RUB" {
            assert_eq!(r["openVat"]["minor"], "0", "RUB 76.АВ must be 0: {r}");
        }
    }

    let props = query("ru.vat.separate_prop", json!({"vatPeriod": "2026-Q1"})).await?;
    let sp = props["rows"]
        .as_array()
        .ok_or("missing separate_prop rows")?;
    assert_eq!(sp.len(), 4);
    assert_eq!(
        (&sp[0]["vatDeducted"]["minor"], &sp[0]["vatToCost"]["minor"]),
        (&json!("5780000"), &json!("1820000"))
    );
    assert_eq!(
        (
            &sp[1]["ratioExemptPpm"],
            &sp[1]["isWithin5pctBarrier"],
            &sp[1]["vatToCost"]["minor"]
        ),
        (&json!(42_000), &json!(false), &json!("1820000"))
    );
    assert_eq!(
        (
            &sp[2]["ratioExemptPpm"],
            &sp[2]["isWithin5pctBarrier"],
            &sp[2]["vatDeducted"]["minor"],
            &sp[2]["vatToCost"]["minor"]
        ),
        (&json!(42_000), &json!(true), &json!("7599990"), &json!("0"))
    );
    Ok(())
}
