//! GL profile role reconciliation across mixed payments and store-backed regional coverage tests.
use crate::{
    document_scenario::Call,
    tax_bundle::{
        ADVANCE_DOCUMENT, BILL_DOCUMENT, Release, catalog_sql, dated_release,
        profile_account_id as acv, regional_overlay, release,
    },
};
use aifina_core::OrgId;
use serde_json::{Value, json};

/// Complete set of signed base, amendment, and regional overlay releases for a scenario run.
pub struct PackSet {
    /// Initial valid federal base pack (`1.0.0`).
    pub valid: Release,
    /// Tampered golden-vector successor pack (`2.0.0`) exercising F05 rollback.
    pub bad: Release,
    /// Future-dated amendment pack (`15.0.0`, effective `2026-03-08`).
    pub future: Release,
    /// Post-expiry pack (`16.0.0`) refused after entitlement expiration.
    pub newer: Release,
    /// Regional overlays: bad range, bad slot, exempt, not introduced, unverified.
    pub overlays: Vec<Release>,
}

impl PackSet {
    /// Build all releases with monotonic TUF revisions (`1`, `2`, `10..=16`).
    pub fn build(at: i64) -> Result<Self, String> {
        let mut overlays = Vec::with_capacity(5);
        for (r, id, cov, ok_r, ok_s) in [
            (10, "reg_bad_range", "VerifiedRateActive", false, true),
            (11, "reg_bad_slot", "VerifiedRateActive", true, false),
            (12, "reg_exempt", "ConditionalExemption", true, true),
            (13, "reg_not_intro", "VerifiedNotIntroduced", true, true),
            (14, "reg_unverified", "UnverifiedNoPackCoverage", true, true),
        ] {
            let rng = if ok_r { "^1.0.0" } else { "^9.0.0" };
            let sl = if ok_s {
                "regional_rate"
            } else {
                "forbidden_slot"
            };
            overlays.push(regional_overlay(at, r, id, cov, rng, sl)?);
        }
        Ok(Self {
            valid: release(at, 1, 101)?,
            bad: release(at, 2, 102)?,
            future: dated_release(at, 15, 201, "2026-03-08", 2)?,
            newer: release(at, 16, 101)?,
            overlays,
        })
    }

    /// Generate idempotent publisher catalog SQL for all releases in this set.
    pub fn catalog(&self, org: &OrgId) -> Result<String, String> {
        let mut all = vec![&self.valid, &self.bad, &self.future, &self.newer];
        all.extend(self.overlays.iter());
        catalog_sql(org, &all)
    }
}

fn usd(m: i64) -> Value {
    json!({"minor": m.to_string(), "currency": "USD"})
}

fn dual_memo(legs: &[(&str, i64, i64)], pairs: &[(u16, u16, i64)]) -> Result<Value, String> {
    let mut entries = Vec::with_capacity(2);
    for book in ["RSBU", "MGMT"] {
        let mut lines = Vec::with_capacity(legs.len());
        for &(code, signed, nu) in legs {
            let (side, amt) = (if signed >= 0 { "debit" } else { "credit" }, signed.abs());
            let nu_val = if book == "RSBU" { nu } else { 0 };
            lines.push(json!({"leg":{"accountVersionId":acv(book,code)?,"side":side,"amount":usd(amt),"baseAmount":usd(amt),"hotSlots":{}},"nuAmount":usd(nu_val),"qtyMicro":"0","pbu18Origin":"pnl_99"}));
        }
        let p: Vec<_> = pairs.iter().map(|&(d, c, a)| json!({"debitLineNo":d,"creditLineNo":c,"baseAmount":usd(a),"nuAmount":usd(0)})).collect();
        entries.push(json!({"bookCode":book,"lines":lines,"pairs":p}));
    }
    Ok(
        json!({"taxPeriodNu":"2026-Q1","vatPeriod":"2026-Q1","vatSheetKind":"main","functionalCurrency":"USD","economicDate":"2026-03-07","docSignedOn":"2026-03-07","occurredOn":"2026-03-07","reconBridgeCode":"IDENTICAL","entries":entries}),
    )
}

/// Reconcile every GL profile role (`liability`, `credit`, `transit`) and mixed payment accounts
/// immediately after commit via `SemanticQuery`, then prove zero net balance after full reversal.
pub async fn reconcile_gl_and_roles(
    unit: &str,
    write: &impl AsyncFn(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
) -> Result<(), String> {
    let bill = json!({"filingUnitId": unit, "sourceDocId": BILL_DOCUMENT});
    let adv = json!({"filingUnitId": unit, "sourceDocId": ADVANCE_DOCUMENT});
    let bq = query("tax.quote", bill.clone()).await?;
    assert_eq!(bq["legs"][0]["entry_kind"], "TAX_INPUT");
    assert_eq!(
        (&bq["legs"][0]["tax"]["minor"], &bq["legs"][0]["gl_role"]),
        (&json!("51"), &json!("credit"))
    );
    let aq = query("tax.quote", adv.clone()).await?;
    let alegs = aq["legs"].as_array().ok_or("missing advance legs")?;
    assert_eq!(alegs.len(), 2);
    let mut asum = 0i64;
    for l in alegs {
        assert_eq!(l["gl_role"], "transit");
        assert_eq!(l["entry_kind"], "TAX_ADVANCE");
        asum += l["tax"]["minor"]
            .as_str()
            .unwrap_or("0")
            .parse::<i64>()
            .map_err(|e| e.to_string())?;
    }
    assert_eq!(asum, 91);

    let (bill_ev, _) = write(Call::new("tax.commit", "role-bill", bill)).await?;
    let (adv_ev, _) = write(Call::new("tax.commit", "role-advance", adv)).await?;
    let m1 = dual_memo(
        &[("1100", 1106, 0), ("4000", -1005, 905), ("2100", -101, 0)],
        &[(1, 2, 1005), (1, 3, 101)],
    )?;
    let m2 = dual_memo(
        &[("1010", 1001, 0), ("1100", -910, 0), ("1900", -91, 0)],
        &[(1, 2, 910), (1, 3, 91)],
    )?;
    let l3 = [
        ("5000", 505, 505),
        ("1400", 51, 0),
        ("1900", 46, 0),
        ("2000", -556, 0),
        ("2100", -46, 0),
    ];
    let m3 = dual_memo(&l3, &[(1, 4, 505), (2, 4, 51), (3, 5, 46)])?;
    let mut gl_ids = Vec::with_capacity(3);
    for (k, body) in [("gl-inv", m1), ("gl-pay", m2), ("gl-bill", m3)] {
        let (id, _) = write(Call::new("ledger.post_manual_memo", k, body)).await?;
        gl_ids.push(id);
    }

    let tb = query("fin.trial_balance", json!({"currency": "USD"})).await?;
    let rows = tb.as_array().ok_or("expected trial balance")?;
    for book in ["RSBU", "MGMT"] {
        for (c, dr, cr, bal) in [
            ("2100", 0, 147, -147),
            ("1400", 51, 0, 51),
            ("1900", 46, 91, -45),
            ("1010", 1001, 0, 1001),
            ("1100", 1106, 910, 196),
            ("2000", 0, 556, -556),
            ("4000", 0, 1005, -1005),
            ("5000", 505, 0, 505),
        ] {
            let id = acv(book, c)?;
            let r = rows
                .iter()
                .find(|r| r["bookCode"] == book && r["accountVersionId"] == id);
            let r = r.ok_or_else(|| format!("missing {book}:{c}"))?;
            assert_eq!(r["turnoverDr"]["minor"], dr.to_string(), "{book}:{c} dr");
            assert_eq!(r["turnoverCr"]["minor"], cr.to_string(), "{book}:{c} cr");
            assert_eq!(r["balance"]["minor"], bal.to_string(), "{book}:{c} bal");
        }
    }
    let th = query("tax.evaluate_thresholds", json!({"asOfDate": "2026-03-31"})).await?;
    assert_eq!(th[0]["gross"]["minor"], "1506");
    assert_eq!(th[0]["txCount"], 2);
    assert_eq!(th[0]["status"], "BREACHED");

    for (k, ev) in [("role-bill-rev", bill_ev), ("role-adv-rev", adv_ev)] {
        write(Call::new("tax.reverse", k, json!({"eventId": ev}))).await?;
    }
    for (i, id) in gl_ids.into_iter().enumerate() {
        let rev = json!({"entryId": id, "occurredOn": "2026-03-07", "reason": "full reversal"});
        write(Call::new("ledger.red_storno", &format!("gl-rev-{i}"), rev)).await?;
    }
    let empty = query("fin.trial_balance", json!({"currency": "USD"})).await?;
    assert_eq!(empty, json!([]));
    let after = query("tax.evaluate_thresholds", json!({"asOfDate": "2026-03-31"})).await?;
    assert_eq!(after[0]["gross"]["minor"], "0");
    assert_eq!(after[0]["txCount"], 0);
    Ok(())
}

/// Exercise overlay parent/slot guards, all regional coverage states, and payload spoof refusal.
pub async fn exercise_coverage_and_overlays(
    ov: &[Release],
    unit: &str,
    write: impl AsyncFn(Call) -> Result<(String, bool), String>,
    read: impl AsyncFn(&str, Value) -> Result<Value, String>,
) -> Result<String, String> {
    let want = |res: Result<(String, bool), String>, code: &str| match res {
        Err(e) if e.contains(code) => Ok(()),
        other => Err(format!("expected {code}, got {other:?}")),
    };
    for (k, r, code) in [
        ("ov-bad-r", &ov[0], "aifina.tax.overlay_parent_incompatible"),
        ("ov-bad-s", &ov[1], "aifina.tax.overlay_slot_unauthorized"),
    ] {
        let c = Call::new("tax.install_pack", k, r.request.clone());
        want(write(c).await, code)?;
    }
    for (k, r) in [("ov-ex", &ov[2]), ("ov-ni", &ov[3]), ("ov-uv", &ov[4])] {
        write(Call::new("tax.install_pack", k, r.request.clone())).await?;
    }
    let prov = |k, p, pre| {
        let body = json!({"packCode":p,"preset":pre,"period":"2026-03","start":"2026-03-01","end":"2026-03-31"});
        Call::new("tax.provision_filing_unit", k, body)
    };
    let ni = write(prov("cov-ni", "reg_not_intro", "general")).await;
    want(ni, "aifina.tax.territory_not_introduced")?;
    let uv = write(prov("cov-uv", "reg_unverified", "general")).await;
    want(uv, "aifina.tax.territory_unverified_no_pack_coverage")?;
    assert!(
        write(prov("cov-bad", "reg_exempt", "ineligible"))
            .await
            .is_err()
    );
    let (ex_unit, _) = write(prov("cov-ok", "reg_exempt", "conditional")).await?;
    let ret = json!({"filingUnitId":ex_unit,"period":"2026-03","formCode":"general"});
    let (snap, _) = write(Call::new("tax.compile_return", "ov-ret", ret)).await?;
    let spoof = json!({"filingUnitId": unit, "sourceDocId": BILL_DOCUMENT, "rateNum": 999, "glAccountCode": "9999"});
    assert!(read("tax.quote", spoof).await.is_err());
    Ok(snap)
}
