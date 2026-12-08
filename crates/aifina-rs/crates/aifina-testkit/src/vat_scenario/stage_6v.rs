//! Shared Stage 6V quarterly close WASM Art. 170 E2E exercise (`80_000 ppm` -> noop -> `42_000 ppm` supersede).

use std::collections::BTreeMap;

use aifina_core::PartyId;
use serde_json::{Value, json};

use crate::document_scenario::Call;
use crate::month_close_fixtures::{close_elections_json, new_id, primary_memo_payload};

const STATUTORY_COA: &str =
    include_str!("../../../../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
const MANAGEMENT_COA: &str =
    include_str!("../../../aifina-ledger/assets/coa/mgmt_baseline.jcs.json");

/// Bootstrapped GL context providing a real sealed journal entry ID and default close dimensions.
pub struct GlBootstrap {
    /// Genuine sealed RSBU journal entry ID posted via `ledger.post_manual_memo`.
    pub entry_id: String,
    /// Direction ID for Stage 6V close inputs.
    pub dir: String,
    /// Article ID for Stage 6V close inputs.
    pub art: String,
}

/// Bootstraps RSBU + MGMT CoA, month-close policy, and posts live 2026-03 revenue + 19.04 GL entries.
pub async fn bootstrap_gl(
    write: &impl AsyncFn(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
) -> Result<GlBootstrap, String> {
    for (tag, profile) in [
        ("vat-coa-rsbu", STATUTORY_COA),
        ("vat-coa-mgmt", MANAGEMENT_COA),
    ] {
        write(Call::new(
            "coa.profile.bootstrap",
            tag,
            json!({"profileJcs": profile, "currency": "RUB", "effectiveOn": "2024-01-01"}),
        ))
        .await?;
    }
    let (dir, art, party, contract) = (
        new_id("dir")?,
        new_id("art")?,
        PartyId::generate().to_string(),
        new_id("cnt")?,
    );
    write(Call::new(
        "org.direction.create",
        "vat-mc-dir",
        json!({"id": dir, "name": "VatCloseOps"}),
    ))
    .await?;
    write(Call::new(
        "org.article.create",
        "vat-mc-art",
        json!({"id": art, "name": "VatCloseArt", "articleKind": "PNL_REV", "nuDeductibleMode": "DEDUCTIBLE_100", "isSensitive": false}),
    ))
    .await?;
    write(Call::new(
        "party.create",
        "vat-mc-party",
        json!({"id": party, "kind": "org", "name": "VatCloseParty"}),
    ))
    .await?;
    write(Call::new(
        "party.contract.create",
        "vat-mc-cnt",
        json!({"id": contract, "partyId": party, "number": "VC-1", "signedOn": "2026-01-01", "currency": "RUB", "contractKind": "SUPPLIER", "fxClauseMode": "NONE", "fxSpreadBps": 0}),
    ))
    .await?;
    write(Call::new(
        "ledger.month_close.policy.configure",
        "vat-mc-policy",
        json!({"effectiveOn": "2026-03-31", "elections": close_elections_json()}),
    ))
    .await?;

    let mut versions = BTreeMap::new();
    for (book, code) in [
        ("RSBU", "62.01"),
        ("RSBU", "90.01.1"),
        ("RSBU", "19.04"),
        ("RSBU", "60.01"),
        ("MGMT", "M.AR"),
        ("MGMT", "M.REV"),
        ("MGMT", "M.VAT_REC"),
        ("MGMT", "M.AP"),
    ] {
        let page = query(
            "coa.account.as_of",
            json!({"bookScope": book, "code": code, "slice": {"validOn": "2026-03-31", "knownAtMs": 4_000_000_000_000_i64}}),
        )
        .await?;
        let id = page["id"]
            .as_str()
            .ok_or_else(|| format!("missing account {book}:{code}"))?
            .to_owned();
        versions.insert(code, id);
    }
    // Seed primary 2026-03 revenue + shared input VAT on 19.04 so live GL balances are clean.
    let (entry_id, _) = write(Call::new(
        "ledger.post_manual_memo",
        "vat-mc-rev-2026-03",
        primary_memo_payload(
            &versions,
            "2026-03-20",
            "2026-Q1",
            &dir,
            &art,
            &party,
            &contract,
            "62.01",
            "90.01.1",
            "M.AR",
            "M.REV",
            20_000_000,
            20_000_000,
            None,
        ),
    ))
    .await?;
    write(Call::new(
        "ledger.post_manual_memo",
        "vat-mc-vat19-2026-03",
        primary_memo_payload(
            &versions,
            "2026-03-22",
            "2026-Q1",
            &dir,
            &art,
            &party,
            &contract,
            "19.04",
            "60.01",
            "M.VAT_REC",
            "M.AP",
            6_600_000,
            0,
            None,
        ),
    ))
    .await?;
    Ok(GlBootstrap { entry_id, dir, art })
}

/// Exercises production `ledger.month_close.run` Stage 6V with the installed `packs/ru.wasm`
/// component (Flow 02 E2E-08: 80,000 ppm -> 5,280,000 / 1,320,000 -> noop -> 42,000 ppm supersede).
pub async fn exercise_stage_6v_close(
    write: &impl AsyncFn(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    gl: &GlBootstrap,
) -> Result<(), String> {
    let (dir, art) = (&gl.dir, &gl.art);

    let stage_payload = |exempt_cost: i64| {
        json!({
            "bookCode": "RSBU",
            "postingPeriod": "2026-03",
            "stageData": {
                "vat170": {
                    "taxableOnlyVatMinor": "0",
                    "exemptOnlyVatMinor": "0",
                    "mixedPoolVatMinor": "6600000",
                    "taxableRevenueMinor": "1600000000",
                    "exemptRevenueMinor": "400000000",
                    "directExemptCostMinor": exempt_cost.to_string(),
                    "allocatedOhrExemptMinor": "0",
                    "totalAggregateCostMinor": "1000000000"
                },
                "defaultDirectionId": dir,
                "defaultArticleId": art
            }
        })
    };

    // Run 1: 80,000 ppm (exceeds 5% barrier) -> 5,280,000 deducted / 1,320,000 to cost BU & NU!
    write(Call::new(
        "ledger.month_close.inputs.set",
        "vat-mc-inputs-80k",
        stage_payload(80_000_000),
    ))
    .await?;
    write(Call::new(
        "ledger.month_close.run",
        "vat-mc-run-80k",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-03"}),
    ))
    .await?;
    // Idempotent noop with identical fingerprint (new idempotency key, zero new runs!).
    write(Call::new(
        "ledger.month_close.run",
        "vat-mc-run-80k-noop",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-03"}),
    ))
    .await?;
    let runs1 = query(
        "fin.month_close_run",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-03"}),
    )
    .await?;
    assert_eq!(
        runs1["runs"].as_array().map(Vec::len),
        Some(1),
        "identical fingerprint must noop without creating a second close run"
    );

    let props1 = query("ru.vat.separate_prop", json!({"vatPeriod": "2026-Q1"})).await?;
    let p1 = props1["rows"]
        .as_array()
        .ok_or("missing separate_prop rows")?;
    assert_eq!(
        p1.len(),
        1,
        "expected 1 ru_vat_separate_prop row after run1 + noop"
    );
    assert_eq!(p1[0]["ratioExemptPpm"], 80_000);
    assert_eq!(p1[0]["isWithin5pctBarrier"], false);
    assert_eq!(p1[0]["deductibleShareNano"], 800_000_000);
    assert_eq!(p1[0]["vatDeducted"]["minor"], "5280000");
    assert_eq!(p1[0]["vatToCost"]["minor"], "1320000");
    assert!(p1[0]["stage6vSnapId"].as_str().is_some());
    assert!(p1[0]["adjustmentEntryId"].as_str().is_some());

    // Run 2: change to 42,000 ppm (within 5% barrier) -> supersedes run1 & persists 6,600,000 / 0!
    write(Call::new(
        "ledger.month_close.inputs.set",
        "vat-mc-inputs-42k",
        stage_payload(42_000_000),
    ))
    .await?;
    write(Call::new(
        "ledger.month_close.run",
        "vat-mc-run-42k",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-03"}),
    ))
    .await?;
    let runs2 = query(
        "fin.month_close_run",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-03"}),
    )
    .await?;
    let r2 = runs2["runs"].as_array().ok_or("missing runs after run2")?;
    assert_eq!(r2.len(), 2, "changed Stage 6V slice must supersede run1");
    assert_eq!(r2[0]["status"], json!("SUPERSEDED"));
    assert_eq!(r2[1]["status"], json!("SUCCEEDED"));
    Ok(())
}
