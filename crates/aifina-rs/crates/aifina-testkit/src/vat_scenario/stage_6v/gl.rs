//! General ledger setup and balanced posting commands for quarter close scenarios.

use std::collections::BTreeMap;

use aifina_core::PartyId;
use serde_json::{Value, json};

use crate::document_scenario::Call;
use crate::month_close_fixtures::{close_elections_json, new_id, primary_memo_payload};

const STATUTORY_COA: &str =
    include_str!("../../../../../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
const MANAGEMENT_COA: &str =
    include_str!("../../../../aifina-ledger/assets/coa/mgmt_baseline.jcs.json");

/// Bootstrapped GL context providing resolved account version IDs and default close dimensions.
pub struct GlBootstrap {
    /// Direction ID for Stage 6V close inputs.
    pub dir: String,
    /// Article ID for Stage 6V close inputs.
    pub art: String,
    /// Resolved RSBU/MGMT account version IDs keyed by code.
    pub versions: BTreeMap<&'static str, String>,
    party: String,
    contract: String,
}

/// Bootstraps RSBU + MGMT CoA, month-close policy, and posts live 2026-03 revenue, `19.04`, `19.02`,
/// and `76.AV -> 68.02` (`11,500,040`) so Stage 6V exercises NMA `19.02` + Section 3 rounding (`+40` / `-50`).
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
    write(Call::new("org.article.create", "vat-mc-art", json!({"id": art, "name": "VatCloseArt", "articleKind": "PNL_REV", "nuDeductibleMode": "DEDUCTIBLE_100", "isSensitive": false}))).await?;
    write(Call::new(
        "party.create",
        "vat-mc-party",
        json!({"id": party, "kind": "org", "name": "VatCloseParty"}),
    ))
    .await?;
    write(Call::new("party.contract.create", "vat-mc-cnt", json!({"id": contract, "partyId": party, "number": "VC-1", "signedOn": "2026-01-01", "currency": "RUB", "contractKind": "SUPPLIER", "fxClauseMode": "NONE", "fxSpreadBps": 0}))).await?;
    let mut elec = close_elections_json();
    (elec["vat5pctRuleEnabled"], elec["vatOsMonthlyProportion"]) = (json!(true), json!(true));
    write(Call::new(
        "ledger.month_close.policy.configure",
        "vat-mc-policy",
        json!({"effectiveOn": "2026-03-31", "elections": elec}),
    ))
    .await?;

    let mut versions = BTreeMap::new();
    for (book, code) in [
        ("RSBU", "62.01"),
        ("RSBU", "90.01.1"),
        ("RSBU", "19.04"),
        ("RSBU", "19.03"),
        ("RSBU", "19.02"),
        ("RSBU", "08.04"),
        ("RSBU", "60.01"),
        ("RSBU", "68.02"),
        ("RSBU", "76.АВ"),
        ("RSBU", "91.01"),
        ("RSBU", "91.02"),
        ("MGMT", "M.AR"),
        ("MGMT", "M.REV"),
        ("MGMT", "M.VAT_REC"),
        ("MGMT", "M.VAT_PAY"),
        ("MGMT", "M.AP"),
    ] {
        let p = query("coa.account.as_of", json!({"bookScope": book, "code": code, "slice": {"validOn": "2026-03-31", "knownAtMs": 4_000_000_000_000_i64}})).await?;
        let id = p["id"]
            .as_str()
            .ok_or_else(|| format!("missing {book}:{code}"))?
            .to_owned();
        versions.insert(code, id);
    }
    let gl = GlBootstrap {
        dir,
        art,
        versions,
        party,
        contract,
    };
    for (tag, dt, dr, cr, mdr, mcr, bu, nu) in [
        (
            "vat-mc-rev-2026-03",
            "2026-03-20",
            "62.01",
            "90.01.1",
            "M.AR",
            "M.REV",
            20_000_000,
            20_000_000,
        ),
        (
            "vat-mc-vat19-2026-03",
            "2026-03-22",
            "19.04",
            "60.01",
            "M.VAT_REC",
            "M.AP",
            6_600_000,
            0,
        ),
        (
            "vat-mc-vat1902-2026-03",
            "2026-03-22",
            "19.02",
            "60.01",
            "M.VAT_REC",
            "M.AP",
            1_000_000,
            0,
        ),
        (
            "vat-mc-vat68-2026-03",
            "2026-03-25",
            "76.АВ",
            "68.02",
            "M.VAT_REC",
            "M.VAT_PAY",
            11_500_040,
            0,
        ),
    ] {
        write(gl.memo(tag, dt, [dr, cr, mdr, mcr], bu, nu)?).await?;
    }
    Ok(gl)
}

impl GlBootstrap {
    pub(in crate::vat_scenario) fn memo(
        &self,
        tag: &str,
        date: &str,
        accounts: [&str; 4],
        bu: i64,
        nu: i64,
    ) -> Result<Call, String> {
        let quarter =
            aifina_ledger::domain::month_close::quarter_for_period(date).map_err(|e| e.detail)?;
        let [dr, cr, mgmt_dr, mgmt_cr] = accounts;
        let body = primary_memo_payload(
            &self.versions,
            date,
            &quarter,
            &self.dir,
            &self.art,
            &self.party,
            &self.contract,
            dr,
            cr,
            mgmt_dr,
            mgmt_cr,
            bu,
            nu,
            None,
        );
        Ok(Call::new("ledger.post_manual_memo", tag, body))
    }
}
