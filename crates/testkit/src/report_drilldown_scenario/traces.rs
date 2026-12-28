use super::*;
use aifina_core::BusinessDate;
use sha2::{Digest, Sha256};

/// Post newest first. Each earlier day is an isolated ledger prefix, with no opening activity.
/// Seed 73 generates a permutation of all 300 sale sizes, with independent settlement amounts.
pub async fn management(
    q: &dyn SemanticQuery,
    c: &TenantCtx,
    mut send: impl AsyncFnMut(Call) -> Check<Issued>,
) -> Check {
    let mut digest = Sha256::new();
    let mut receipts = BTreeSet::new();
    for index in 1_i64..=300 {
        let pin = 2 * index;
        let day = BusinessDate::parse("2027-01-01")?
            .checked_add_days(i32::try_from(300 - index)?)?
            .to_string();
        let k = (index * 137 + 73) % 300;
        let offset = 5 + (index * 7) % 11;
        let capex = 25 + (index * 13) % 17;
        let fx = 1 + (index * 3) % 7;
        let cost = 9 + (index * 17) % 19;
        // Credit sale, part payment, mutual offset, unpaid investment, cash FX gain,
        // and a management accrual. The FX posting has no transaction units.
        let sale = posting(
            &format!("sale-{index}"),
            &day,
            "IDENTICAL",
            &[(62, 90, 100 + k)],
        );
        let common = send(sale).await?;
        JournalEntryId::parse(&common.0)?;
        assert!(!common.2 && receipts.insert(CommandReceiptId::parse(&common.1)?));
        let mut call = posting(
            &format!("trace-{pin}"),
            &day,
            "SCOPE_MGMT_ONLY",
            &[
                (51, 62, 40),
                (60, 62, offset),
                (8, 60, capex),
                (52, 91, fx),
                (26, 60, cost),
            ],
        );
        call.body["entries"][0]["lines"][6]["leg"]["amount"] =
            json!({"minor":"0","currency":"EUR"});
        let issued = send(call).await?;
        JournalEntryId::parse(&issued.0)?;
        assert!(!issued.2 && receipts.insert(CommandReceiptId::parse(&issued.1)?));
        let roles: BTreeMap<_, _> = ROLES.iter().map(|&(n, s)| (id(n), s)).collect();
        let make = |key| {
            let mut r = request(key, "MGMT", &day, &day);
            r.filters["roles"] = json!(roles);
            r.filters["pinnedWatermark"] = pin.to_string().into();
            r
        };
        let day_rows = async |key| rows(q, c, make(key), pin).await;
        let expected = [
            (8, capex, 0),
            (26, cost, 0),
            (51, 40, 0),
            (52, fx, 0),
            (60, offset, capex + cost),
            (62, 100 + k, 40 + offset),
            (90, 0, 100 + k),
            (91, 0, fx),
        ];
        let osv = day_rows("osv").await?;
        assert_eq!(osv.len(), expected.len());
        let mut net = BTreeMap::new();
        let mut ids = BTreeSet::new();
        for (row, (account, dr, cr)) in osv.iter().zip(expected) {
            assert_eq!(row["accountId"], id(account));
            assert_eq!(row["turnoverDr"], money(dr));
            assert_eq!(row["turnoverCr"], money(cr));
            assert_eq!(row["closingDr"], money((dr - cr).max(0)));
            assert_eq!(row["closingCr"], money((cr - dr).max(0)));
            for (side, token, total, sign) in [
                ("debit", "debitToken", dr, 1),
                ("credit", "creditToken", cr, -1),
            ] {
                if total != 0 {
                    let d = drill(&make("osv"), row, token);
                    for (line, (_, amount)) in detail(q, c, d, pin, side, total).await? {
                        assert!(ids.insert(line));
                        *net.entry(account).or_insert(0_i64) += sign * amount;
                    }
                }
            }
        }
        assert_eq!(ids.len(), 12);
        let sales = 100 + k;
        let profit = sales - cost + fx;
        let cash = 40 + fx;
        let assets = sales - offset + capex + fx;
        let due = capex + cost - offset;
        let mut statutory = make("account_osv");
        statutory.filters["bookCode"] = "RSBU".into();
        statutory.filters["accountId"] = id(90).into();
        let base = rows(q, c, statutory.clone(), pin).await?;
        assert_eq!(base.len(), 1);
        assert_eq!(base[0]["turnoverCr"], money(sales));
        let signed = drill(&statutory, &base[0], "creditToken");
        assert_eq!(detail(q, c, signed, pin, "credit", sales).await?.len(), 1);
        let pnl = day_rows("pnl").await?;
        let cf = day_rows("cashflow").await?;
        let balance = day_rows("balance").await?;
        let bridge = day_rows("bridge").await?;
        assert_eq!(
            pnl,
            [json!({"revenue":money(sales),"grossProfit":money(sales),
            "ebitda":money(sales-cost),"ebit":money(sales-cost),"preTax":money(profit),"netIncome":money(profit)})]
        );
        assert_eq!(
            cf,
            [json!({"direct":money(cash),"indirect":money(cash),"changeInCash":money(cash)})]
        );
        assert_eq!(
            balance,
            [json!({"assets":money(assets),"liabilities":money(due),"equity":money(profit)})]
        );
        assert_eq!(assets, due + profit);
        assert_eq!(sales, -net[&90]);
        assert_eq!(sales - cost, -net[&90] - net[&26]);
        assert_eq!(profit, -net[&90] - net[&26] - net[&91]);
        assert_eq!(assets, net[&51] + net[&52] + net[&8] + net[&62]);
        assert_eq!(due, -net[&60]);
        assert_eq!(cash, net[&51] + net[&52]);
        assert_eq!(bridge.len(), 10);
        let mut explained = 0;
        for row in &bridge {
            let n = if row["code"] == "SCOPE_MGMT_ONLY" {
                fx - cost
            } else {
                0
            };
            assert_eq!(row["amount"], money(n));
            assert_eq!(row["residual"], money(0));
            explained += minor(&row["amount"])?;
        }
        assert_eq!(explained, profit - minor(&base[0]["turnoverCr"])?);
        digest.update(canonicalize_jcs_bytes(&(
            pin.to_string(),
            pnl,
            cf,
            balance,
            bridge,
        ))?);
        if index == 1 {
            let mut plan = make("plan_fact");
            plan.filters["plan"] = money(0);
            assert_eq!(
                rows(q, c, plan.clone(), pin).await?,
                [
                    json!({"plan":money(0),"actual":money(288),"variance":money(288),"varianceBps":null})
                ]
            );
            plan.filters["plan"] = money(-999_999_999_999_999);
            problem(q, c, plan.clone()).await?;
            plan.filters["plan"]["currency"] = "EUR".into();
            problem(q, c, plan).await?;
            let mut unit = make("unit_economics");
            unit.filters["units"] = "2".into();
            assert_eq!(
                rows(q, c, unit.clone(), pin).await?,
                [
                    json!({"unitRevenue":money(155),"unitCost":money(0),"unitContribution":money(155)})
                ]
            );
            unit.filters["units"] = "0".into();
            problem(q, c, unit).await?;
        }
    }
    let digest = hex::encode(digest.finalize());
    // SHA-256 of concatenated JCS tuples derived independently from the sale schedule.
    assert_eq!(
        digest,
        "1fce57ac933b640dc7ae9c9a9c15957feda2ef5ae634c68fadd565c07b3213a5"
    );
    eprintln!("300 management traces seed=73 JCS SHA256={digest}");
    Ok(())
}

/// Cash-funded acquisition, depreciation, and a separate consolidation-only loss.
pub async fn capital(
    q: &dyn SemanticQuery,
    c: &TenantCtx,
    mut send: impl AsyncFnMut(Call) -> Check<Issued>,
) -> Check {
    let day = "2026-05-01";
    let p = posting(
        "capital",
        day,
        "TAX_TEMPORARY_DIFF",
        &[(51, 84, 100), (8, 51, 30), (26, 8, 6)],
    );
    assert!(!send(p).await?.2);
    let e = posting(
        "elimination",
        day,
        "INTERCOMPANY_ELIMINATION",
        &[(90, 62, 11)],
    );
    assert!(!send(e).await?.2);
    let mut roles: BTreeMap<_, _> = ROLES.iter().map(|&(n, s)| (id(n), s)).collect();
    roles.insert(id(26), "depreciation");
    let make = |key, book| {
        let mut r = request(key, book, day, day);
        r.filters["roles"] = json!(roles);
        r
    };
    for (book, net) in [("MGMT", -6), ("MGMT_ELIM", -11)] {
        let pnl = rows(q, c, make("pnl", book), 619).await?;
        assert_eq!(pnl[0]["netIncome"], money(net));
        let req = make("osv", book);
        let osv = rows(q, c, req.clone(), 619).await?;
        let mut unique = BTreeSet::new();
        for row in osv {
            for (field, token, side) in [
                ("turnoverDr", "debitToken", "debit"),
                ("turnoverCr", "creditToken", "credit"),
            ] {
                let n = minor(&row[field])?;
                if n != 0 {
                    for key in detail(q, c, drill(&req, &row, token), 619, side, n)
                        .await?
                        .keys()
                    {
                        assert!(unique.insert(key.to_owned()));
                    }
                }
            }
        }
        assert_eq!(unique.len(), if book == "MGMT" { 6 } else { 2 });
    }
    let cf = rows(q, c, make("cashflow", "MGMT"), 619).await?;
    assert_eq!(
        cf,
        [json!({"direct":money(70),"indirect":money(70),"changeInCash":money(70)})]
    );
    let bridge = rows(q, c, make("bridge", "MGMT"), 619).await?;
    assert_eq!(bridge.len(), 10);
    for row in bridge {
        assert_eq!(row["amount"], money(0));
        assert_eq!(row["residual"], money(0));
    }
    Ok(())
}
