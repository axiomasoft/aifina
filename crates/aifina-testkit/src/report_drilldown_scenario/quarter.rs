use super::*;

/// A backdated collection racing the signed March cell.
pub fn collection() -> Call {
    posting("collection", "2026-03-05", "IDENTICAL", &[(51, 62, 50)])
}
/// Distinguishable peer control.
pub fn peer_post() -> Call {
    posting("peer", "2026-03-05", "IDENTICAL", &[(51, 62, 17)])
}
/// Statutory period after the opening-equity adjustment.
pub fn quarter(key: &str, pin: Option<i64>) -> QueryRequest {
    let mut r = request(key, "RSBU", "2026-01-01", "2026-03-31");
    if let Some(n) = pin {
        r.filters["pinnedWatermark"] = n.to_string().into();
    }
    r
}
/// Two-book quarter, after the 300 isolated future dates.
pub async fn populate(mut send: impl AsyncFnMut(Call) -> Check<Issued>) -> Check {
    let mut post = async |call: Call| {
        let (entry, receipt, retry) = send(call).await?;
        assert!(!retry);
        CommandReceiptId::parse(&receipt)?;
        Ok::<_, Box<dyn std::error::Error>>(JournalEntryId::parse(&entry)?)
    };
    post(posting(
        "opening",
        "2025-12-31",
        "PRIOR_PERIOD_RESTATEMENT_84",
        &[(51, 84, 1000)],
    ))
    .await?;
    post(posting(
        "advance",
        "2026-01-04",
        "IDENTICAL",
        &[(51, 63, 610), (76, 68, 110)],
    ))
    .await?;
    let mut sale = posting(
        "invoice",
        "2026-02-01",
        "VAT_EXTRACTION_BRIDGE",
        &[
            (62, 90, 1000),
            (62, 68, 220),
            (63, 62, 610),
            (68, 76, 110),
            (26, 60, 120),
        ],
    );
    sale.body["vatPeriod"] = "2026-Q1".into();
    sale.body["vatSheetKind"] = "main".into();
    post(sale).await?;
    post(posting(
        "reclass",
        "2026-02-02",
        "IDENTICAL",
        &[(62, 62, 70)],
    ))
    .await?;
    post(posting(
        "return",
        "2026-02-03",
        "IDENTICAL",
        &[(90, 62, 100), (68, 62, 22)],
    ))
    .await?;
    let duplicate = post(posting(
        "duplicate",
        "2026-03-02",
        "IDENTICAL",
        &[(51, 62, 90)],
    ))
    .await?;
    post(Call::new(
        "ledger.red_storno",
        "reverse",
        json!({"entryId":duplicate,"occurredOn":"2026-03-03","reason":"duplicate"}),
    ))
    .await?;
    post(posting(
        "receipt",
        "2026-03-06",
        "IDENTICAL",
        &[(51, 62, 300)],
    ))
    .await?;
    post(posting(
        "closing",
        "2026-03-31",
        "IDENTICAL",
        &[(90, 99, 900), (99, 26, 120)],
    ))
    .await?;
    Ok(())
}

const PAIRS: &[(u8, u8, i64)] = &[
    (51, 63, 610),
    (76, 68, 110),
    (62, 90, 1000),
    (62, 68, 220),
    (63, 62, 610),
    (68, 76, 110),
    (26, 60, 120),
    (90, 62, 100),
    (68, 62, 22),
    (51, 62, 300),
    (90, 99, 900),
    (99, 26, 120),
];

async fn chess(q: &dyn SemanticQuery, c: &TenantCtx, pin: i64, late: i64) -> Check {
    for (key, internal) in [("chess", false), ("chess", true), ("analysis", true)] {
        let mut r = quarter(key, Some(pin));
        r.filters["includeInternalReclass"] = internal.into();
        if key == "analysis" {
            r.filters["accountId"] = id(62).into();
        }
        let mut want = BTreeMap::new();
        for &(d, k, n) in PAIRS {
            if key == "chess" || d == 62 || k == 62 {
                want.insert(
                    (id(d), id(k)),
                    n + if d == 51 && k == 62 { late } else { 0 },
                );
            }
        }
        if internal {
            want.insert((id(62), id(62)), 70);
        }
        for row in rows(q, c, r, pin).await? {
            let key = (
                row["debitAccount"].as_str().ok_or("dr")?.into(),
                row["creditAccount"].as_str().ok_or("cr")?.into(),
            );
            assert_eq!(want.remove(&key), Some(minor(&row["amount"])?));
        }
        assert!(want.is_empty(), "{want:?}");
    }
    Ok(())
}

async fn card(q: &dyn SemanticQuery, c: &TenantCtx, pin: i64, a: u8, members: &Members) -> Check {
    let mut r = quarter("card", Some(pin));
    r.limit = 2;
    r.filters["accountId"] = id(a).into();
    let mut seen = BTreeMap::new();
    loop {
        let p = q.execute(c, r.clone()).await?;
        assert_eq!(p.data["pinnedWatermark"], pin.to_string());
        for line in p.data["rows"].as_array().ok_or("card")? {
            assert_eq!(line["accountId"], id(a));
            let amount = minor(&line["amount"])?;
            let side = line["side"].as_str().ok_or("side")?.to_owned();
            let key = line["lineId"].as_str().ok_or("id")?.to_owned();
            assert!(seen.insert(key, (side, amount)).is_none());
        }
        r.cursor = p.next_cursor;
        if r.cursor.is_none() {
            break;
        }
    }
    assert_eq!(&seen, members);
    Ok(())
}

/// Verify openings, movements, closings, every side's signed members, and account-card pages.
pub async fn reconcile(q: &dyn SemanticQuery, c: &TenantCtx, pin: i64) -> Check<Vec<u8>> {
    let late = match pin {
        609 => 0,
        610 => 50,
        _ => return Err("unexpected quarter horizon".into()),
    };
    let expected = [
        (26, 0_i64, 120, 120, 0_i64),
        (51, 1000, 910 + late, 0, 1910 + late),
        (60, 0, 0, 120, -120),
        (62, 0, 1290, 1102 + late, 188 - late),
        (63, 0, 610, 610, 0),
        (68, 0, 132, 330, -198),
        (76, 0, 110, 110, 0),
        (84, -1000, 0, 0, -1000),
        (90, 0, 1000, 1000, 0),
        (99, 0, 120, 900, -780),
    ];
    let req = quarter("osv", Some(pin));
    let mut all = rows(q, c, req.clone(), pin).await?;
    assert_eq!(all.len(), expected.len());
    let ledger = rows(q, c, quarter("ledger", Some(pin)), pin).await?;
    for (row, (a, open, dr, cr, close)) in all.iter_mut().zip(expected) {
        assert_eq!(row["accountId"], id(a));
        let mut r = quarter("account_osv", Some(pin));
        r.filters["accountId"] = id(a).into();
        assert_eq!(
            rows(q, c, r, pin).await?.as_slice(),
            std::slice::from_ref(&*row)
        );
        for (field, v) in [
            ("openingDr", open.max(0)),
            ("openingCr", (-open).max(0)),
            ("turnoverDr", dr),
            ("turnoverCr", cr),
            ("closingDr", close.max(0)),
            ("closingCr", (-close).max(0)),
        ] {
            assert_eq!(row[field], money(v), "{a} {field}");
        }
        let mut members = Members::new();
        for (side, token, n) in [("debit", "debitToken", dr), ("credit", "creditToken", cr)] {
            let part = detail(q, c, drill(&req, row, token), pin, side, n).await?;
            for (key, value) in part {
                assert!(members.insert(key, value).is_none());
            }
            row.as_object_mut().ok_or("row")?.remove(token);
        }
        if a == 51 {
            let mut values = members.values().map(|(_, n)| *n).collect::<Vec<_>>();
            values.sort_unstable();
            assert_eq!(
                values,
                if late == 0 {
                    vec![-90, 90, 300, 610]
                } else {
                    vec![-90, 50, 90, 300, 610]
                }
            );
        }
        card(q, c, pin, a, &members).await?;
        if a == 62 {
            let mut act = quarter("reconciliation", Some(pin));
            act.filters["partyId"] = party(1).into();
            act.filters["contractId"] = CONTRACT.into();
            act.filters["roles"] = json!({(id(62)):"working_asset"});
            let mut selected = BTreeSet::new();
            for line in rows(q, c, act.clone(), pin).await? {
                let key = line["lineId"].as_str().ok_or("settlement")?;
                assert!(selected.insert(key.to_owned()));
                let (side, amount) = members.get(key).ok_or("foreign settlement")?;
                assert_eq!(line["accountId"], id(62));
                assert_eq!(line["amount"], money(*amount));
                assert_eq!(line["side"], side.as_str());
            }
            assert_eq!(selected.len(), members.len());
            act.filters["partyId"] = party(2).into();
            assert!(rows(q, c, act, pin).await?.is_empty());
        }
        let mut monthly = Members::new();
        let mut balance = open;
        for m in ledger.iter().filter(|v| v["accountId"] == id(a)) {
            assert_eq!(minor(&m["openingDr"])? - minor(&m["openingCr"])?, balance);
            for (side, token, field, sign) in [
                ("debit", "debitToken", "turnoverDr", 1),
                ("credit", "creditToken", "turnoverCr", -1),
            ] {
                let n = minor(&m[field])?;
                balance += sign * n;
                if n != 0 {
                    for (k, v) in detail(q, c, drill(&req, m, token), pin, side, n).await? {
                        assert!(monthly.insert(k, v).is_none());
                    }
                }
            }
            assert_eq!(minor(&m["closingDr"])? - minor(&m["closingCr"])?, balance);
        }
        assert_eq!(balance, close);
        assert_eq!(monthly, members);
    }
    chess(q, c, pin, late).await?;
    let stable = canonicalize_jcs_bytes(&all)?;
    // Independent canonical encoding of the literal quarter above, excluding signatures.
    let digest = aifina_core::jcs_sha256_hex(&all)?;
    assert_eq!(
        digest,
        if late == 0 {
            "cb7588f5b1de6aa2b7a0e2e38eae0a0bb564662227f1bee1b3b1e7f50ef0f21b"
        } else {
            "eb6c8cd42707a45396f1d0516b88bc7b5db282091c847ac25e73273bf44b8e1e"
        }
    );
    eprintln!("quarter pin {pin} OSV SHA256={digest}");
    Ok(stable)
}
/// Issue from the live horizon, then redeem without a client-selected pin.
pub async fn cash(q: &dyn SemanticQuery, c: &TenantCtx, pin: i64) -> Check<QueryRequest> {
    let mut r = quarter("account_osv", None);
    r.filters["accountId"] = id(51).into();
    let v = rows(q, c, r.clone(), pin).await?;
    assert_eq!(v.len(), 1);
    assert_eq!(
        v[0]["turnoverDr"],
        money(if pin == 609 { 910 } else { 960 })
    );
    Ok(drill(&r, &v[0], "debitToken"))
}
/// No new backdated line may enter the signed four-member selection.
pub async fn pinned(q: &dyn SemanticQuery, c: &TenantCtx, d: &QueryRequest) -> Check {
    let members = detail(q, c, d.clone(), 609, "debit", 910).await?;
    assert_eq!(members.len(), 4);
    Ok(())
}
