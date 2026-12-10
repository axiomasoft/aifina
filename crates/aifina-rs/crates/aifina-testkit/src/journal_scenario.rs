//! Common statutory and management posting contract for both persistent hosts.
mod ceilings;
use crate::document_scenario::Call;
use aifina_core::{PartyId, PrefixedUlid};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const STATUTORY: &str = include_str!("../../../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
const MANAGEMENT: &str = include_str!("../../aifina-ledger/assets/coa/mgmt_baseline.jcs.json");

fn id(prefix: &str) -> Result<String, String> {
    PrefixedUlid::generate(prefix)
        .map(|p| p.to_string())
        .map_err(|e| e.to_string())
}
fn money(n: i64) -> Value {
    json!({"minor":n.to_string(),"currency":"RUB"})
}
fn pair(debit: u16, credit: u16, base: i64) -> Value {
    json!({"debitLineNo":debit,"creditLineNo":credit,"baseAmount":money(base),"nuAmount":money(0)})
}
fn group(code: &str, statutory: Value, management: Value) -> Value {
    json!({"taxPeriodNu":"2026-Q1","vatPeriod":"2026-Q1","vatSheetKind":"main","functionalCurrency":"RUB","economicDate":"2026-03-06","docSignedOn":"2026-03-06","occurredOn":"2026-03-06","reconBridgeCode":code,"entries":[statutory,management]})
}
fn post(tag: &str, body: Value) -> Call {
    Call::new("ledger.post_manual_memo", tag, body)
}
fn entry(book: &str, lines: Vec<Value>, pairs: Vec<Value>) -> Value {
    json!({"bookCode":book,"lines":lines,"pairs":pairs})
}
/// Stable posting, reversal and balances for restart and concurrent-reversal checks.
pub struct JournalScenario {
    /// Original posted entry.
    pub original: String,
    /// Full reversal command.
    pub reversal: Call,
    /// Actual database ID of the full reversal.
    pub reversed: String,
    /// Additional original for the concurrent full reversal.
    pub race_target: String,
    /// An entry whose article makes the entire posting sensitive.
    pub sensitive_entry: String,
    /// Expected trial balance before racing.
    pub balance: Value,
    /// Valid manual payload for HTTP or fault-injection testing.
    pub manual: Value,
}
/// Run the same command/query contract through a live server or native store.
pub async fn exercise(
    mut dispatch: impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    mut query: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
) -> Result<JournalScenario, String> {
    for (name, profile) in [("statutory", STATUTORY), ("management", MANAGEMENT)] {
        dispatch(Call::new(
            "coa.profile.bootstrap",
            name,
            json!({"profileJcs":profile,"currency":"RUB","effectiveOn":"2026-01-01"}),
        ))
        .await?;
    }
    let dir = id("dir")?;
    let art = id("art")?;
    let party = PartyId::generate();
    let contract = id("cnt")?;
    dispatch(Call::new(
        "org.direction.create",
        "direction",
        json!({"id":dir,"name":"Trade"}),
    ))
    .await?;
    dispatch(Call::new("org.article.create","article",json!({"id":art,"name":"Operating","articleKind":"PNL_REV","nuDeductibleMode":"DEDUCTIBLE_100","isSensitive":false}))).await?;
    dispatch(Call::new(
        "party.create",
        "supplier",
        json!({"id":party,"kind":"org","name":"Supplier"}),
    ))
    .await?;
    dispatch(Call::new("party.contract.create","contract",json!({"id":contract,"partyId":party,"number":"S-1","signedOn":"2026-01-01","currency":"RUB","contractKind":"SUPPLIER","fxClauseMode":"NONE","fxSpreadBps":0}))).await?;
    let item = id("itm")?;
    let wh = id("whs")?;
    let lot = id("lot")?;
    let mut dimensions = Vec::new();
    for (kind, target) in [("ITEM", &item), ("WAREHOUSE", &wh), ("COST_LOT", &lot)] {
        dispatch(Call::new("org.identity.register",kind,json!({"id":id("lnk")?,"externalSystem":"EXT_CRM","entityKind":kind,"externalId":kind,"internalId":target,"validFrom":1000}))).await?;
        dimensions.push(json!({"dimTypeCode":kind,"targetUlid":target}));
    }
    dispatch(Call::new(
        "coa.dimension_set.intern",
        "inventory-dimensions",
        json!({"dimensions":dimensions}),
    ))
    .await?;
    let sets = query(
        "coa.dimension_set.by_target",
        json!({"dimTypeCode":"ITEM","targetUlid":item}),
    )
    .await?;
    let set = sets[0].as_str().ok_or("missing inventory dimension set")?;
    let mut versions = BTreeMap::new();
    for (book, codes) in [
        (
            "RSBU",
            &[
                "26", "19.04", "19.03", "41.01", "60.01", "68.02", "001", "000.OB", "62.01",
                "90.01.1", "90.03", "90.02.1",
            ][..],
        ),
        (
            "MGMT",
            &[
                "M.REV",
                "M.AR",
                "M.AP",
                "M.VAT_PAY",
                "M.VAT_REC",
                "M.INV",
                "M.COGS",
                "M.OPEX",
            ][..],
        ),
    ] {
        for &code in codes {
            let av=query("coa.account.as_of",json!({"code":code,"bookScope":book,"slice":{"validOn":"2026-03-06","knownAtMs":4_000_000_000_000_i64}})).await?;
            versions.insert(
                code,
                av["id"]
                    .as_str()
                    .ok_or_else(|| format!("missing version {code}"))?
                    .to_owned(),
            );
        }
    }
    let line = |code: &str, side: &str, n: i64, nu: i64| {
        let mut v = json!({"leg":{"accountVersionId":versions[code],"side":side,"amount":money(n),"baseAmount":money(n),
            "hotSlots":{"articleId":art,"directionId":dir,"partyId":party,"contractId":contract}},
            "nuAmount":money(nu),"qtyMicro":"0","pbu18Origin":"pnl_99"});
        if matches!(code, "M.INV" | "41.01") {
            v["dimensionSetId"] = json!(set);
            v["leg"]["extraDims"] = json!({"ITEM":item,"WAREHOUSE":wh,"COST_LOT":lot});
        }
        v
    };
    let act = |base: i64, tax: i64| {
        group(
            "IDENTICAL",
            entry(
                "RSBU",
                vec![
                    line("26", "debit", base, base),
                    line("19.04", "debit", tax, 0),
                    line("60.01", "credit", base + tax, 0),
                ],
                vec![pair(1, 3, base), pair(2, 3, tax)],
            ),
            entry(
                "MGMT",
                vec![
                    line("M.OPEX", "debit", base, 0),
                    line("M.VAT_REC", "debit", tax, 0),
                    line("M.AP", "credit", base + tax, 0),
                ],
                vec![pair(1, 3, base), pair(2, 3, tax)],
            ),
        )
    };
    let manual = act(3_000_000, 660_000);
    let (original, _) = dispatch(post("consulting", manual.clone())).await?;
    let reversal = Call::new(
        "ledger.red_storno",
        "full",
        json!({"entryId":original,"occurredOn":"2026-03-06","reason":"duplicate"}),
    );
    let (reversed, replay) = dispatch(reversal.clone()).await?;
    assert!(!replay);
    for view in [
        "fin.trial_balance",
        "fin.analytic_month",
        "fin.correspondence_month",
    ] {
        assert_eq!(query(view, json!({"currency":"RUB"})).await?, json!([]));
    }
    let (adjusted, _) = dispatch(post("adjusted", manual.clone())).await?;
    for (tag, base, tax) in [
        ("first", -1_000_000, -220_000),
        ("second", -2_000_000, -440_000),
        ("excess", -1, -1),
    ] {
        let slices = act(base, tax)["entries"]
            .as_array()
            .ok_or("invalid act")?
            .iter()
            .map(|e| json!({"entry":e,"originalLines":[1,2,3]}))
            .collect::<Vec<_>>();
        let result = dispatch(Call::new(
            "ledger.red_storno",
            tag,
            json!({"entryId":adjusted,"occurredOn":"2026-03-06","reason":tag,"partial":slices}),
        ))
        .await;
        if tag == "excess" {
            assert!(
                result.err().is_some_and(
                    |e| e.contains("storno_overflow") || e.contains("I3_STORNO_OVERFLOW")
                )
            );
        } else {
            result?;
        }
    }
    let receipt = group(
        "IDENTICAL",
        entry(
            "RSBU",
            vec![
                line("41.01", "debit", 10_000_000, 10_000_000),
                line("19.03", "debit", 2_200_000, 0),
                line("60.01", "credit", 12_200_000, 0),
                line("68.02", "debit", 2_200_000, 0),
                line("19.03", "credit", 2_200_000, 0),
                line("001", "debit", 50_000_000, 0),
                line("000.OB", "credit", 50_000_000, 0),
            ],
            vec![
                pair(1, 3, 10_000_000),
                pair(2, 3, 2_200_000),
                pair(4, 5, 2_200_000),
                pair(6, 7, 50_000_000),
            ],
        ),
        entry(
            "MGMT",
            vec![
                line("M.INV", "debit", 10_000_000, 0),
                line("M.VAT_REC", "debit", 2_200_000, 0),
                line("M.AP", "credit", 12_200_000, 0),
            ],
            vec![pair(1, 3, 10_000_000), pair(2, 3, 2_200_000)],
        ),
    );
    dispatch(post("inventory", receipt)).await?;
    let mut sale = line("90.01.1", "credit", 7_320_000, 6_000_000);
    sale["taxDiffCode"] = json!("STRUCT_VAT_EXTRACTION");
    let revenue = group(
        "VAT_EXTRACTION_BRIDGE",
        entry(
            "RSBU",
            vec![
                line("62.01", "debit", 7_320_000, 0),
                sale,
                line("90.03", "debit", 1_320_000, 0),
                line("68.02", "credit", 1_320_000, 0),
            ],
            vec![pair(1, 2, 7_320_000), pair(3, 4, 1_320_000)],
        ),
        entry(
            "MGMT",
            vec![
                line("M.AR", "debit", 7_320_000, 0),
                line("M.REV", "credit", 6_000_000, 0),
                line("M.VAT_PAY", "credit", 1_320_000, 0),
            ],
            vec![pair(1, 2, 6_000_000), pair(1, 3, 1_320_000)],
        ),
    );
    dispatch(post("sale", revenue)).await?;
    dispatch(post(
        "cost",
        group(
            "IDENTICAL",
            entry(
                "RSBU",
                vec![
                    line("90.02.1", "debit", 4_000_000, 4_000_000),
                    line("41.01", "credit", 4_000_000, 4_000_000),
                ],
                vec![pair(1, 2, 4_000_000)],
            ),
            entry(
                "MGMT",
                vec![
                    line("M.COGS", "debit", 4_000_000, 0),
                    line("M.INV", "credit", 4_000_000, 0),
                ],
                vec![pair(1, 2, 4_000_000)],
            ),
        ),
    ))
    .await?;
    let mut gift = line("26", "debit", 1_500_000, 0);
    gift["taxDiffCode"] = json!("PERM_ART270_NONDED");
    dispatch(post(
        "gift",
        group(
            "TAX_NON_DEDUCTIBLE_PERM",
            entry(
                "RSBU",
                vec![gift, line("60.01", "credit", 1_500_000, 0)],
                vec![pair(1, 2, 1_500_000)],
            ),
            entry(
                "MGMT",
                vec![
                    line("M.OPEX", "debit", 1_500_000, 0),
                    line("M.AP", "credit", 1_500_000, 0),
                ],
                vec![pair(1, 2, 1_500_000)],
            ),
        ),
    ))
    .await?;
    let metric = query(
        "fin.profit_reconciliation_bridge",
        json!({"currency":"RUB"}),
    )
    .await?;
    assert_eq!(metric["residual"], money(0));
    let sensitive_article = id("art")?;
    dispatch(Call::new("org.article.create","confidential-article",json!({"id":sensitive_article,"name":"Compensation","articleKind":"PNL_REV","nuDeductibleMode":"DEDUCTIBLE_100","isSensitive":true}))).await?;
    let mut sensitive = manual.clone();
    sensitive["entries"][0]["lines"][0]["leg"]["hotSlots"]["articleId"] = json!(sensitive_article);
    let (sensitive_entry, _) = dispatch(post("compensation", sensitive)).await?;
    ceilings::exercise(&manual, &mut dispatch).await?;
    let (race_target, _) = dispatch(post("race", manual.clone())).await?;
    let balance = query("fin.trial_balance", json!({"currency":"RUB"})).await?;
    Ok(JournalScenario {
        original,
        reversal,
        reversed,
        race_target,
        sensitive_entry,
        balance,
        manual,
    })
}
impl JournalScenario {
    /// Verify the same immutable identities, payload conflict and signed balances after reopen.
    pub async fn verify_restart(
        &self,
        mut dispatch: impl AsyncFnMut(Call) -> Result<(String, bool), String>,
        mut query: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    ) -> Result<(), String> {
        assert_eq!(
            dispatch(self.reversal.clone()).await?,
            (self.reversed.clone(), true)
        );
        let mut conflict = self.reversal.clone();
        conflict.body["reason"] = json!("other");
        assert!(dispatch(conflict).await.is_err());
        let sealed = query("fin.journal_entry", json!({"entryId":self.reversed})).await?;
        assert_eq!(sealed["identities"][0]["id"], json!(self.reversed));
        assert_eq!(
            sealed["identities"][0]["reversal"]["entryId"],
            json!(self.original)
        );
        assert_eq!(
            query("fin.trial_balance", json!({"currency":"RUB"})).await?,
            self.balance
        );
        Ok(())
    }
}
