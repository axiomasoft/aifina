//! Shared close, stale epoch, statutory posting, UKD/ISF, and delta-costing restart contract.
mod cost_restatement;
mod statutory_flows;
pub mod tax_pack_seed;
mod vat_and_cost_flows;

use super::document_scenario::Call;
use aifina_core::{DocumentId, PartyId, PrefixedUlid};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const STATUTORY_COA: &str =
    include_str!("../../../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
const MANAGEMENT_COA: &str = include_str!("../../aifina-ledger/assets/coa/mgmt_baseline.jcs.json");

/// Create an explicit month-close command for an initially absent period.
pub fn close() -> Call {
    Call::new(
        "ledger.period.soft_close",
        "book-close",
        json!({"periodDate":"2026-03-31","bookCode":"RSBU","expectedEpoch":1,"reason":"review completed"}),
    )
}

/// Verify state, replay identity and denial of a second close against the same epoch.
pub async fn verify(
    receipt: &str,
    mut dispatch: impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    mut query: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
) -> Result<(), String> {
    let state = query(
        "fin.period_lock",
        json!({"bookCode":"RSBU","periodDate":"2026-03-31"}),
    )
    .await?;
    assert_eq!(
        state,
        json!({"bookCode":"RSBU","postingPeriod":"2026-03","lockStatus":"SOFT_CLOSED","lockEpoch":2})
    );
    assert_eq!(dispatch(close()).await?, (receipt.to_owned(), true));
    let mut stale = close();
    stale.idempotency.push_str("-again");
    let rejection = dispatch(stale)
        .await
        .err()
        .ok_or("repeated close against a stale epoch succeeded")?;
    assert!(
        rejection.starts_with("[409")
            && rejection.contains("aifina.ledger.invalid_period_transition"),
        "{rejection}"
    );
    let mut conflict = close();
    conflict.body["reason"] = json!("changed after commit");
    assert!(dispatch(conflict).await.is_err());
    Ok(())
}

/// Retained identifiers and replay command verified across full host shutdown and reopen.
pub struct StatutoryScenario {
    /// Prior-year SME late document.
    pub doc_sme_2024: DocumentId,
    /// Prior-year material late document.
    pub doc_mat_2024: DocumentId,
    /// UKD agreed-change document.
    pub doc_ukd: DocumentId,
    /// Seller ISF document.
    pub doc_isf_seller: DocumentId,
    /// Buyer ISF document.
    pub doc_isf_buyer: DocumentId,
    /// Rolled-back ISF document (must have 0 rows).
    pub doc_isf_rollback: DocumentId,
    /// Persisted stock lot identifier.
    pub lot_id: PrefixedUlid,
    /// Sealed SME 91.02 entry ID.
    pub sme_entry_id: String,
    /// Sealed material 84.01 entry ID.
    pub mat_entry_id: String,
    /// Sealed UKD 4-measure partial storno entry ID.
    pub ukd_entry_id: String,
    /// Sealed cost-adjustment entry ID.
    pub cost_entry_id: String,
    /// Persisted amendment delta ID.
    pub sme_delta_id: String,
    /// Filing unit linked to the amendment delta.
    pub delta_filing_unit_id: String,
    /// Filing unit sealing VAT 2026-Q1.
    pub q1_filing_unit_id: String,
    /// Replayable late-document command.
    pub replay_call: Call,
    /// Direction ID for creating extra documents (e.g. HTTP route probe).
    pub direction_id: String,
    /// Valid hot slots JSON for additional postings.
    pub hot_slots: Value,
}

fn id(prefix: &str) -> Result<String, String> {
    PrefixedUlid::generate(prefix)
        .map(|p| p.to_string())
        .map_err(|e| e.to_string())
}

/// Run the full PBU 22, Art. 54, UKD, ISF, and Delta Costing contract on either PG19 or SQLite.
pub async fn exercise_statutory_and_adjustments(
    mut dispatch: impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    mut query: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
) -> Result<StatutoryScenario, String> {
    for (name, profile) in [
        ("statutory-period", STATUTORY_COA),
        ("management-period", MANAGEMENT_COA),
    ] {
        dispatch(Call::new(
            "coa.profile.bootstrap",
            name,
            json!({"profileJcs": profile, "currency": "RUB", "effectiveOn": "2024-01-01"}),
        ))
        .await?;
    }
    let dir = id("dir")?;
    let art = id("art")?;
    let party = PartyId::generate();
    let contract = id("cnt")?;
    dispatch(Call::new(
        "org.direction.create",
        "p-dir",
        json!({"id": dir, "name": "CoreTrade"}),
    ))
    .await?;
    dispatch(Call::new(
        "org.article.create",
        "p-art",
        json!({"id": art, "name": "Ops", "articleKind": "PNL_REV", "nuDeductibleMode": "DEDUCTIBLE_100", "isSensitive": false}),
    ))
    .await?;
    dispatch(Call::new(
        "party.create",
        "p-party",
        json!({"id": party, "kind": "org", "name": "Counterparty"}),
    ))
    .await?;
    dispatch(Call::new(
        "party.contract.create",
        "p-contract",
        json!({"id": contract, "partyId": party, "number": "C-2024", "signedOn": "2024-01-01", "currency": "RUB", "contractKind": "SUPPLIER", "fxClauseMode": "NONE", "fxSpreadBps": 0}),
    ))
    .await?;
    let item = id("itm")?;
    let wh = id("whs")?;
    let lot_dim = id("lot")?;
    let mut dims = Vec::new();
    for (kind, target) in [("ITEM", &item), ("WAREHOUSE", &wh), ("COST_LOT", &lot_dim)] {
        dispatch(Call::new(
            "org.identity.register",
            &format!("p-{kind}"),
            json!({"id": id("lnk")?, "externalSystem": "FLEXCRM", "entityKind": kind, "externalId": format!("P-{kind}"), "internalId": target, "validFrom": 1000}),
        ))
        .await?;
        dims.push(json!({"dimTypeCode": kind, "targetUlid": target}));
    }
    dispatch(Call::new(
        "coa.dimension_set.intern",
        "p-inv-dims",
        json!({"dimensions": dims}),
    ))
    .await?;
    let sets = query(
        "coa.dimension_set.by_target",
        json!({"dimTypeCode": "ITEM", "targetUlid": item}),
    )
    .await?;
    let inv_set = sets[0]
        .as_str()
        .ok_or("missing inventory dimension set")?
        .to_owned();
    let inv_extra = json!({"ITEM": item, "WAREHOUSE": wh, "COST_LOT": lot_dim});

    let mut versions = BTreeMap::new();
    for (book, codes) in [
        (
            "RSBU",
            &[
                "26", "91.02", "84.01", "19.04", "60.01", "62.01", "68.02", "90.01.1", "90.02.1",
                "41.01", "45.01",
            ][..],
        ),
        (
            "MGMT",
            &["M.OPEX", "M.REV", "M.AP", "M.AR", "M.INV", "M.COGS"][..],
        ),
    ] {
        for &code in codes {
            let av = query(
                "coa.account.as_of",
                json!({"code": code, "bookScope": book, "slice": {"validOn": "2026-05-18", "knownAtMs": 4_000_000_000_000_i64}}),
            )
            .await?;
            versions.insert(
                code,
                av["id"]
                    .as_str()
                    .ok_or_else(|| format!("missing account version {book}/{code}"))?
                    .to_owned(),
            );
        }
    }

    let hot_slots = json!({
        "articleId": art,
        "directionId": dir,
        "partyId": party,
        "contractId": contract
    });
    let st = statutory_flows::exercise(
        &dir,
        &hot_slots,
        &versions["91.02"],
        &versions["84.01"],
        &mut dispatch,
        &mut query,
    )
    .await?;
    let vc = vat_and_cost_flows::exercise(
        &vat_and_cost_flows::VatAndCostContext {
            dir: &dir,
            party: &party,
            hot_slots: &hot_slots,
            inv_set: &inv_set,
            inv_extra: &inv_extra,
            versions: &versions,
        },
        &mut dispatch,
        &mut query,
    )
    .await?;

    Ok(StatutoryScenario {
        doc_sme_2024: st.doc_sme_2024,
        doc_mat_2024: st.doc_mat_2024,
        doc_ukd: vc.doc_ukd,
        doc_isf_seller: vc.doc_isf_seller,
        doc_isf_buyer: vc.doc_isf_buyer,
        doc_isf_rollback: vc.doc_isf_rollback,
        lot_id: vc.lot_id,
        sme_entry_id: st.sme_entry_id,
        mat_entry_id: st.mat_entry_id,
        ukd_entry_id: vc.ukd_entry_id,
        cost_entry_id: vc.cost_entry_id,
        sme_delta_id: st.sme_delta_id,
        delta_filing_unit_id: st.filing_unit_id,
        q1_filing_unit_id: vc.q1_filing_unit_id,
        replay_call: st.replay_call,
        direction_id: dir,
        hot_slots,
    })
}

impl StatutoryScenario {
    /// Verify durable state, snapshot links, VAT registers, lot lineage, replay and JCS conflict after restart.
    pub async fn verify_restart(
        &self,
        mut dispatch: impl AsyncFnMut(Call) -> Result<(String, bool), String>,
        mut query: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    ) -> Result<(), String> {
        let bfo = query(
            "fin.period_lock",
            json!({"bookCode": "RSBU", "periodDate": "2024-11-18"}),
        )
        .await?;
        assert_eq!(bfo["lockStatus"], json!("BFO_APPROVED_SEALED"));
        assert_eq!(bfo["lockEpoch"], json!(4));

        let q1 = query(
            "fin.tax_period_lock",
            json!({"taxRegime": "VAT", "periodId": "2026-Q1"}),
        )
        .await?;
        assert_eq!(q1["lockStatus"], json!("DECLARATION_FILED"));
        assert_eq!(q1["filingUnitId"], json!(self.q1_filing_unit_id));

        let deltas = query(
            "fin.tax_amended_delta",
            json!({"sourceDocumentId": self.doc_sme_2024}),
        )
        .await?;
        assert_eq!(deltas[0]["id"], json!(self.sme_delta_id));
        assert_eq!(deltas[0]["baseDelta"]["minor"], json!("-10000000"));
        assert_eq!(deltas[0]["taxDelta"]["minor"], json!("-2000000"));
        assert_eq!(
            deltas[0]["snapshotLinks"][0]["filingUnitId"],
            json!(self.delta_filing_unit_id)
        );

        let ukd_vat = query("fin.vat_register", json!({"documentId": self.doc_ukd})).await?;
        assert_eq!(ukd_vat[0]["taxPointDateOverride"], json!("2025-12-18"));
        assert_eq!(ukd_vat[0]["appliedRateNum"], json!(20));
        assert_eq!(ukd_vat[0]["appliedRateDen"], json!(100));

        assert_eq!(
            query(
                "fin.vat_register",
                json!({"documentId": self.doc_isf_rollback})
            )
            .await?,
            json!([])
        );

        let lineage = query("fin.lot_lineage", json!({"lotId": self.lot_id})).await?;
        assert_eq!(lineage["initialQty"], json!("1000"));
        assert_eq!(lineage["retained"].as_array().map(Vec::len), Some(3));

        let cost_entry = query("fin.journal_entry", json!({"entryId": self.cost_entry_id})).await?;
        assert_eq!(
            cost_entry["identities"][0]["entryKind"],
            json!("cost_adjustment")
        );

        let metric = query(
            "fin.profit_reconciliation_bridge",
            json!({"currency": "RUB"}),
        )
        .await?;
        assert_eq!(metric["residual"]["minor"], json!("0"));

        // Replay returns cached receipt identity without duplicate writes.
        let (replayed_id, replayed) = dispatch(self.replay_call.clone()).await?;
        assert!(replayed);
        assert_eq!(replayed_id, self.sme_entry_id);

        // Conflicting JCS with same idempotency key is rejected.
        let mut conflict = self.replay_call.clone();
        conflict.body["reason"] = json!("mutated payload after commit");
        assert!(dispatch(conflict).await.is_err());

        Ok(())
    }
}
