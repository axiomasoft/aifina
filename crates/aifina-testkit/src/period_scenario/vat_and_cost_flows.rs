//! Shared E2E assertions for persisted buyer consent, UKD 4-measure partial storno,
//! atomic ISF replacement + rollback, and persisted stock lot lineage cost adjustment.
use super::statutory_flows::money;
use super::tax_pack_seed::{TEST_PACK_SHA256, TEST_POLICY_SNAPSHOT_HASH};
use crate::document_scenario::Call;
use aifina_core::{DocumentId, PartyId, PrefixedUlid};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) struct VatAndCostContext<'a> {
    pub dir: &'a str,
    pub party: &'a PartyId,
    pub hot_slots: &'a Value,
    pub inv_set: &'a str,
    pub inv_extra: &'a Value,
    pub versions: &'a BTreeMap<&'static str, String>,
}

pub(super) struct VatAndCostOutcomes {
    pub doc_ukd: DocumentId,
    pub doc_isf_seller: DocumentId,
    pub doc_isf_buyer: DocumentId,
    pub doc_isf_rollback: DocumentId,
    pub lot_id: PrefixedUlid,
    pub ukd_entry_id: String,
    pub cost_entry_id: String,
    pub q1_filing_unit_id: String,
}

fn pair(d: u16, c: u16, base: i64, nu: i64) -> Value {
    json!({"debitLineNo": d, "creditLineNo": c, "baseAmount": money(base), "nuAmount": money(nu)})
}

pub(super) async fn exercise(
    ctx: &VatAndCostContext<'_>,
    dispatch: &mut impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
) -> Result<VatAndCostOutcomes, String> {
    let doc_ship = DocumentId::generate();
    let doc_ukd = DocumentId::generate();
    let doc_isf_seller = DocumentId::generate();
    let doc_isf_buyer = DocumentId::generate();
    let doc_isf_rollback = DocumentId::generate();
    let doc_freight = DocumentId::generate();
    for (tag, id, date) in [
        ("doc-ship", &doc_ship, "2025-12-18"),
        ("doc-ukd", &doc_ukd, "2026-05-18"),
        ("doc-isf-s", &doc_isf_seller, "2026-05-18"),
        ("doc-isf-b", &doc_isf_buyer, "2026-05-18"),
        ("doc-isf-rb", &doc_isf_rollback, "2026-08-10"),
        ("doc-freight", &doc_freight, "2026-05-18"),
    ] {
        dispatch(Call::new(
            "doc.draft.create",
            tag,
            json!({"docId":id,"docType":"PRIMARY_ACT","directionId":ctx.dir,"economicDate":date,"currency":"RUB"}),
        ))
        .await?;
    }

    // 1. Original 2025-12-18 shipment with all 4 nonzero measures (amount, base, nu, qtyMicro=1_000_000_000).
    let line4 = |code: &str, side: &str, amt: i64, nu: i64, qty: i64| {
        json!({
            "leg": {
                "accountVersionId": ctx.versions[code],
                "side": side,
                "amount": money(amt),
                "baseAmount": money(amt),
                "hotSlots": ctx.hot_slots
            },
            "nuAmount": money(nu),
            "qtyMicro": qty.to_string(),
            "pbu18Origin": "pnl_99"
        })
    };
    let ship_body = json!({
        "documentId": doc_ship,
        "economicDate": "2025-12-18",
        "docSignedOn": "2025-12-18",
        "occurredOn": "2025-12-18",
        "taxPeriodNu": "2025-Q4",
        "vatPeriod": "2025-Q4",
        "vatSheetKind": "main",
        "functionalCurrency": "RUB",
        "reconBridgeCode": "IDENTICAL",
        "entries": [
            {
                "bookCode": "RSBU",
                "lines": [
                    line4("62.01", "debit", 10_000_000, 0, 1_000_000_000),
                    line4("90.01.1", "credit", 10_000_000, 10_000_000, 1_000_000_000)
                ],
                "pairs": [pair(1, 2, 10_000_000, 10_000_000)]
            },
            {
                "bookCode": "MGMT",
                "lines": [
                    line4("M.AR", "debit", 10_000_000, 0, 1_000_000_000),
                    line4("M.REV", "credit", 10_000_000, 0, 1_000_000_000)
                ],
                "pairs": [pair(1, 2, 10_000_000, 0)]
            }
        ]
    });
    let (ship_entry_id, _) = dispatch(Call::new(
        "ledger.post_manual_memo",
        "ship-2025-12",
        ship_body,
    ))
    .await?;

    let ukd_partial = |amt: i64, nu: i64, qty: i64| {
        json!([
            {
                "entry": {
                    "bookCode": "RSBU",
                    "lines": [
                        line4("62.01", "debit", amt, 0, qty),
                        line4("90.01.1", "credit", amt, nu, qty)
                    ],
                    "pairs": [pair(1, 2, amt, nu)]
                },
                "originalLines": [1, 2]
            },
            {
                "entry": {
                    "bookCode": "MGMT",
                    "lines": [
                        line4("M.AR", "debit", amt, 0, qty),
                        line4("M.REV", "credit", amt, 0, qty)
                    ],
                    "pairs": [pair(1, 2, amt, 0)]
                },
                "originalLines": [1, 2]
            }
        ])
    };
    let ukd_body = json!({
        "originalDocumentId": doc_ship,
        "adjustmentDocumentId": doc_ukd,
        "originalEntryId": ship_entry_id,
        "signedOn": "2026-05-18",
        "vatDelta": money(-400_000),
        "partyRole": "seller",
        "reason": "agreed price/qty reduction UKD",
        "partialReversal": ukd_partial(-2_000_000, -2_000_000, -200_000_000)
    });

    // UKD MUST fail without persisted buyer consent.
    assert!(
        dispatch(Call::new(
            "ledger.vat.post_ukd_adjustment",
            "ukd-no-consent",
            ukd_body.clone()
        ))
        .await
        .is_err(),
        "UKD without buyer consent must fail"
    );

    // Record buyer consent, then execute UKD with historical 2025 VAT rate (20/100, not 22/100) + 4-measure storno.
    dispatch(Call::new(
        "ledger.vat.record_buyer_consent",
        "ukd-consent",
        json!({
            "originalDocumentId": doc_ship,
            "adjustmentDocumentId": doc_ukd,
            "partyId": ctx.party,
            "consentDate": "2026-05-15",
            "evidenceRef": "EDO-UKD-2026-05-15"
        }),
    ))
    .await?;
    let (ukd_entry_id, _) = dispatch(Call::new(
        "ledger.vat.post_ukd_adjustment",
        "ukd-with-consent",
        ukd_body,
    ))
    .await?;

    let ukd_vat = query("fin.vat_register", json!({"documentId": doc_ukd})).await?;
    assert_eq!(ukd_vat[0]["adjustmentKind"], json!("agreed_change_ukd"));
    assert_eq!(ukd_vat[0]["vatPeriod"], json!("2026-Q2"));
    assert_eq!(ukd_vat[0]["vatSheetKind"], json!("main"));
    assert_eq!(ukd_vat[0]["taxPointDateOverride"], json!("2025-12-18"));
    assert_eq!(ukd_vat[0]["appliedRateNum"], json!(20));
    assert_eq!(ukd_vat[0]["appliedRateDen"], json!(100));
    assert!(ukd_vat[0]["buyerConsentId"].as_str().is_some());

    // 4th-measure ceiling overflow test: qtyMicro remaining is 800_000_000; reversing -800_000_001 MUST fail!
    let overflow = dispatch(Call::new(
        "ledger.red_storno",
        "ukd-qty-overflow",
        json!({
            "entryId": ship_entry_id,
            "occurredOn": "2026-05-19",
            "reason": "qty overflow probe",
            "taxPeriodNu": "2026-Q2",
            "vatPeriod": "2026-Q2",
            "vatSheetKind": "main",
            "partial": ukd_partial(-1_000_000, -1_000_000, -800_000_001)
        }),
    ))
    .await;
    assert!(
        overflow
            .err()
            .is_some_and(|e| e.contains("storno_overflow") || e.contains("I3_STORNO_OVERFLOW")),
        "4th-measure qtyMicro ceiling overflow must fail"
    );

    // 2. File 2026-Q1 VAT declaration -> verify seller & buyer ISF + atomic rollback on filed replacement.
    let q1_filing_unit_id = PrefixedUlid::generate("tax")
        .map_err(|e| e.to_string())?
        .to_string();
    dispatch(Call::new(
        "ledger.period.file_tax_period",
        "file-vat-2026-q1",
        json!({
            "taxRegime": "VAT",
            "periodId": "2026-Q1",
            "nextStatus": "DECLARATION_FILED",
            "expectedEpoch": 1,
            "filingUnitId": q1_filing_unit_id,
            "packSha256": TEST_PACK_SHA256,
            "ruleSnapshotHash": TEST_POLICY_SNAPSHOT_HASH
        }),
    ))
    .await?;

    // Seller ISF: both -500_000 and +1_100_000 land in 2026-Q1 additional_sheet linked to q1 snapshot.
    dispatch(Call::new(
        "ledger.vat.post_isf_correction",
        "isf-seller",
        json!({
            "sourceDocumentId": doc_isf_seller,
            "originalEntryId": null,
            "shipmentDate": "2026-02-01",
            "acceptedOn": "2026-02-01",
            "edoReceivedOn": "2026-05-18",
            "registrationDate": "2026-05-18",
            "oldVat": money(500_000),
            "newVat": money(1_100_000),
            "partyRole": "seller",
            "posting": null
        }),
    ))
    .await?;
    let isf_s = query("fin.vat_register", json!({"documentId": doc_isf_seller})).await?;
    assert_eq!(isf_s.as_array().map(Vec::len), Some(2));
    assert_eq!(isf_s[0]["entryRole"], json!("cancellation"));
    assert_eq!(isf_s[0]["vatPeriod"], json!("2026-Q1"));
    assert_eq!(isf_s[0]["vatSheetKind"], json!("additional_sheet"));
    assert_eq!(isf_s[0]["vatAmount"], money(-500_000));
    assert_eq!(isf_s[0]["snapshotFilingUnitId"], json!(q1_filing_unit_id));
    assert_eq!(isf_s[1]["entryRole"], json!("replacement"));
    assert_eq!(isf_s[1]["vatPeriod"], json!("2026-Q1"));
    assert_eq!(isf_s[1]["vatSheetKind"], json!("additional_sheet"));
    assert_eq!(isf_s[1]["vatAmount"], money(1_100_000));
    assert_eq!(isf_s[1]["cancelsRegisterEntryId"], isf_s[0]["id"]);
    assert_eq!(isf_s[1]["appliedRateNum"], json!(22));

    // Buyer ISF: -500_000 in 2026-Q1 additional_sheet + +1_100_000 in 2026-Q2 main.
    dispatch(Call::new(
        "ledger.vat.post_isf_correction",
        "isf-buyer",
        json!({
            "sourceDocumentId": doc_isf_buyer,
            "originalEntryId": null,
            "shipmentDate": "2026-02-01",
            "acceptedOn": "2026-02-01",
            "edoReceivedOn": "2026-05-18",
            "registrationDate": "2026-05-18",
            "oldVat": money(500_000),
            "newVat": money(1_100_000),
            "partyRole": "buyer",
            "posting": null
        }),
    ))
    .await?;
    let isf_b = query("fin.vat_register", json!({"documentId": doc_isf_buyer})).await?;
    assert_eq!(isf_b[0]["vatPeriod"], json!("2026-Q1"));
    assert_eq!(isf_b[0]["vatSheetKind"], json!("additional_sheet"));
    assert_eq!(isf_b[1]["vatPeriod"], json!("2026-Q2"));
    assert_eq!(isf_b[1]["vatSheetKind"], json!("main"));
    assert_eq!(isf_b[1]["cancelsRegisterEntryId"], isf_b[0]["id"]);

    // Atomic cancel+replace rollback: file 2026-Q3 -> row 1 (2026-Q1 additional_sheet) inserts,
    // row 2 (2026-Q3 main) hits DB trigger ERR_VAT_MAIN_PERIOD_FILED -> entire TX rolls back!
    let q3_fu = PrefixedUlid::generate("tax")
        .map_err(|e| e.to_string())?
        .to_string();
    dispatch(Call::new(
        "ledger.period.file_tax_period",
        "file-vat-2026-q3",
        json!({
            "taxRegime": "VAT",
            "periodId": "2026-Q3",
            "nextStatus": "DECLARATION_FILED",
            "expectedEpoch": 1,
            "filingUnitId": q3_fu,
            "packSha256": TEST_PACK_SHA256,
            "ruleSnapshotHash": TEST_POLICY_SNAPSHOT_HASH
        }),
    ))
    .await?;
    assert!(
        dispatch(Call::new(
            "ledger.vat.post_isf_correction",
            "isf-atomic-rollback",
            json!({
                "sourceDocumentId": doc_isf_rollback,
                "originalEntryId": null,
                "shipmentDate": "2026-02-01",
                "acceptedOn": "2026-02-01",
                "edoReceivedOn": "2026-08-10",
                "registrationDate": "2026-08-10",
                "oldVat": money(500_000),
                "newVat": money(1_100_000),
                "partyRole": "buyer",
                "posting": null
            }),
        ))
        .await
        .is_err(),
        "ISF replacement into filed main quarter must abort atomically"
    );
    assert_eq!(
        query("fin.vat_register", json!({"documentId": doc_isf_rollback})).await?,
        json!([]),
        "cancellation row must be rolled back when replacement fails"
    );

    // 3. Persist stock lot lineage + execute late freight cost_adjustment (50M -> 25M / 15M / 10M).
    let lot_id = PrefixedUlid::generate("lot").map_err(|e| e.to_string())?;
    dispatch(Call::new(
        "ledger.stock.record_lot_lineage",
        "lot-lineage",
        json!({
            "lotId": lot_id,
            "rootNode": "lot",
            "initialQty": "1000",
            "transfers": [
                {"from": "lot", "to": "warehouse", "quantity": "500"},
                {"from": "lot", "to": "shipped", "quantity": "500"},
                {"from": "shipped", "to": "sold", "quantity": "200"}
            ],
            "retained": [
                {"nodeKey": "warehouse", "accountCode": "41.01", "mgmtAccountCode": "M.INV", "targetEconomicDate": "2026-03-10", "quantity": "500"},
                {"nodeKey": "shipped", "accountCode": "45.01", "mgmtAccountCode": "M.INV", "targetEconomicDate": "2026-03-15", "quantity": "300"},
                {"nodeKey": "sold", "accountCode": "90.02.1", "mgmtAccountCode": "M.COGS", "targetEconomicDate": "2026-03-20", "quantity": "200"}
            ],
            "sourceEntryId": null
        }),
    ))
    .await?;

    let (cost_entry_id, _) = dispatch(Call::new(
        "ledger.period.post_cost_adjustment",
        "freight-50m",
        json!({
            "documentId": doc_freight,
            "lotId": lot_id,
            "economicDate": "2026-03-20",
            "docSignedOn": "2026-05-18",
            "occurredOn": "2026-05-18",
            "deltaCost": money(50_000_000),
            "hotSlots": ctx.hot_slots,
            "inventoryDimensionSetId": ctx.inv_set,
            "inventoryExtraDims": ctx.inv_extra,
            "reason": "late freight allocation"
        }),
    ))
    .await?;
    let cost_group = query("fin.journal_entry", json!({"entryId": cost_entry_id})).await?;
    assert_eq!(
        cost_group["identities"][0]["entryKind"],
        json!("cost_adjustment")
    );
    let rsbu_lines = cost_group["posting"]["entries"][0]["lines"]
        .as_array()
        .ok_or("missing cost adjustment lines")?;
    assert_eq!(rsbu_lines.len(), 4);
    let mut by_av: BTreeMap<&str, &str> = BTreeMap::new();
    for line in rsbu_lines {
        let av = line["leg"]["accountVersionId"].as_str().unwrap_or_default();
        let amt = line["leg"]["baseAmount"]["minor"]
            .as_str()
            .unwrap_or_default();
        by_av.insert(av, amt);
    }
    assert_eq!(by_av[ctx.versions["41.01"].as_str()], "25000000");
    assert_eq!(by_av[ctx.versions["45.01"].as_str()], "15000000");
    assert_eq!(by_av[ctx.versions["90.02.1"].as_str()], "10000000");
    assert_eq!(by_av[ctx.versions["60.01"].as_str()], "50000000");

    super::cost_restatement::verify(ctx, dispatch, query).await?;

    let metric = query(
        "fin.profit_reconciliation_bridge",
        json!({"currency": "RUB"}),
    )
    .await?;
    assert_eq!(metric["residual"], money(0));

    Ok(VatAndCostOutcomes {
        doc_ukd,
        doc_isf_seller,
        doc_isf_buyer,
        doc_isf_rollback,
        lot_id,
        ukd_entry_id,
        cost_entry_id,
        q1_filing_unit_id,
    })
}
