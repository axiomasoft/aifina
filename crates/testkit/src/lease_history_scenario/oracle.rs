//! The pinned statutory register and independent revised stream after surrender.
use super::*;
use aifina_core::{BusinessDate, Money, scan_json_strict};
use std::collections::BTreeMap;

// (interest, depreciation, closing obligation, closing carrying value).
// PV = 12,000,000 * sum((80/81)^t), t=1..24. Remaining NBV = 138,303,423
// plus repricing of 97,262,773. Last principal consumes the exact remainder.
const REVISED: [(i64, i64, i64, i64); 24] = [
    (3093635, 9815258, 238584449, 225750938),
    (2982306, 9815258, 229566755, 215935680),
    (2869584, 9815258, 220436339, 206120422),
    (2755454, 9815258, 211191793, 196305164),
    (2639897, 9815258, 201831690, 186489906),
    (2522896, 9815258, 192354586, 176674648),
    (2404432, 9815258, 182759018, 166859390),
    (2284488, 9815258, 173043506, 157044132),
    (2163044, 9815258, 163206550, 147228874),
    (2040082, 9815258, 153246632, 137413616),
    (1915583, 9815258, 143162215, 127598358),
    (1789528, 9815258, 132951743, 117783100),
    (1661897, 9815258, 122613640, 107967842),
    (1532671, 9815258, 112146311, 98152584),
    (1401829, 9815258, 101548140, 88337326),
    (1269352, 9815258, 90817492, 78522068),
    (1135219, 9815259, 79952711, 68706809),
    (999409, 9815258, 68952120, 58891551),
    (861902, 9815259, 57814022, 49076292),
    (722675, 9815258, 46536697, 39261034),
    (581709, 9815259, 35118406, 29445775),
    (438980, 9815258, 23557386, 19630517),
    (294467, 9815259, 11851853, 9815258),
    (148147, 9815258, 0, 0),
];

pub(super) struct Expected {
    pub(super) date: String,
    pub(super) row: Value,
    pub(super) stored: String,
    pub(super) balances: [i64; 5],
    pub(super) legs: Vec<Leg>,
}
pub(super) type Leg = (&'static str, &'static str, i64, i64);

pub(super) fn schedule(revised: bool) -> Res<Vec<Expected>> {
    let bytes = include_bytes!(
        "../../../../tools/statutory_harness/vectors/05_fsbu25_lease_fsbu6_28_4/FSBU25-36M-DISCOUNT-001.json"
    );
    scan_json_strict(bytes)?;
    let v: Value = serde_json::from_slice(bytes)?;
    let mut stream = Vec::new();
    let (mut opening, mut basis) = (276606843, 276606843);
    for m in 1..=36 {
        let e = &v["expected_registers"]["schedule"][m - 1];
        assert_eq!(e["monthNo"], m);
        let date = serde_json::from_value::<BusinessDate>(e["paymentDate"].clone())?;
        let until = date.checked_add_days(1)?;
        let from = format!("{}-{:02}-01", 2026 + (m - 1) / 12, (m - 1) % 12 + 1);
        let cash = |key: &str| -> Res<i64> {
            let value: Money = serde_json::from_value(e[key].clone())?;
            assert_eq!(value.currency, aifina_core::CurrencyCode::RUB);
            Ok(value.minor)
        };
        let changed = revised && m > 12;
        let (net, vat, gross_rou) = if changed {
            (12000000, 2640000, 304717905)
        } else {
            (10000000, 2200000, 276606843)
        };
        let (interest, depr, closing, rou, gross, discount, future) = if changed {
            if m == 13 {
                (opening, basis) = (247490814, 235566196);
            }
            let (i, d, c, r) = REVISED[m - 13];
            let n = i64::try_from(36 - m)?;
            (i, d, c, r, n * (net + vat), n * net - c, n * vat)
        } else {
            assert_eq!(e["openingNetLiabilityMinor"], rub(opening));
            assert_eq!(e["netPaymentMinor"], rub(net));
            assert_eq!(e["vat22Minor"], rub(vat));
            (
                cash("interestExpense91_02Minor")?,
                cash("rouDepreciation02_03Minor")?,
                cash("closingNetLiabilityMinor")?,
                cash("rouRemainingNbvMinor")?,
                cash("closing76_07_1Minor")?,
                cash("closing76_07_5Minor")?,
                cash("closing76_07_9Minor")?,
            )
        };
        let principal = net - interest;
        assert_eq!(opening - principal, closing);
        assert_eq!(basis - depr, rou);
        assert_eq!(gross - discount - future, closing);
        stream.push(Expected{date:date.to_string(),
            row:json!({"from":from,"payment":{"until":until,"net":rub(net),"vat":rub(vat)},
              "opening":{"rou":rub(basis),"liability":rub(opening)},"interest":rub(interest),
              "principal":rub(principal),"depreciation":rub(depr),
              "closing":{"rou":rub(rou),"liability":rub(closing)}}),
            stored:format!("{m}|{from}|{until}|{net}|{vat}|0|{opening}|{interest}|{principal}|{closing}|{basis}|{depr}|{rou}"),
            balances:[gross_rou,gross_rou-rou,gross,discount,future],
            legs:vec![("91.02","76.07.5",interest,0),("26","02.03",depr,0),
            ("76.07.1","60",net,0),("19","76.07.9",vat,0),("76.07.1","60",vat,0),("26","60",0,net)]});
        (opening, basis) = (closing, rou);
    }
    Ok(stream)
}

pub(super) async fn persisted(
    h: &impl Host,
    id: &str,
    rev: u8,
    rows: &[Expected],
) -> Res<Vec<String>> {
    let sql = format!(
        "FROM fa_lease_schedule WHERE org_id=$1 AND lease_contract_id='{id}' AND revision_seq={rev} ORDER BY period_no"
    );
    let actual = h.rows(&format!("SELECT {} {sql}", register::ROW)).await?;
    assert_eq!(
        actual,
        rows.iter().map(|r| r.stored.as_str()).collect::<Vec<_>>()
    );
    h.rows(&format!("SELECT id||'|'||{} {sql}", register::ROW))
        .await
}

pub(super) async fn journal(h: &impl Host, id: &str, version: usize, expected: &[Leg]) -> Res {
    let mut legs=h.rows(&format!("SELECT d.code||'|'||c.code||'|'||p.base_amount_minor||'|'||p.nu_amount_minor||'|'||j.functional_currency
        FROM fin_journal_corr_pair p JOIN fin_journal_entry j ON j.org_id=p.org_id AND j.id=p.entry_id
        JOIN fin_account_version d ON d.org_id=p.org_id AND d.id=p.debit_account_ver_id
        JOIN fin_account_version c ON c.org_id=p.org_id AND c.id=p.credit_account_ver_id
        JOIN fin_entry_seal s ON s.org_id=p.org_id AND s.entry_id=p.entry_id
        WHERE p.org_id=$1 AND p.book_code='RSBU' AND j.idempotency_key='{id}/{version}'")).await?;
    legs.sort();
    let mut want: Vec<_> = expected
        .iter()
        .map(|(d, c, b, n)| format!("{d}|{c}|{b}|{n}|RUB"))
        .collect();
    want.sort();
    assert_eq!(legs, want, "{id}/{version}");
    Ok(())
}

pub(super) async fn verify(
    h: &impl Host,
    id: &str,
    posted: usize,
    rev: usize,
    terminated: bool,
    bals: [i64; 5],
) -> Res<Value> {
    let version = posted + rev + usize::from(terminated);
    let mut totals = BTreeMap::new();
    let rows = h
        .rows(&format!(
            "SELECT a.code||'|'||l.side||'|'||l.base_amount_minor FROM fin_journal_line l
        JOIN fin_account_version a ON a.org_id=l.org_id AND a.id=l.account_version_id
        JOIN fin_journal_entry j ON j.org_id=l.org_id AND j.id=l.entry_id
        WHERE l.org_id=$1 AND j.book_code='RSBU' AND substr(j.idempotency_key,1,31)='{id}/'"
        ))
        .await?;
    for line in &rows {
        let mut fields = line.split('|');
        let code = fields.next().ok_or("code")?;
        let sign = match fields.next() {
            Some("debit") => 1,
            Some("credit") => -1,
            _ => return Err(format!("invalid side {line}").into()),
        };
        *totals.entry(code).or_insert(0_i64) +=
            sign * fields.next().ok_or("amount")?.parse::<i64>()?;
    }
    let balance = |k: &str| totals.get(k).copied().unwrap_or_default();
    assert_eq!(
        [
            balance("01.03"),
            -balance("02.03"),
            -balance("76.07.1"),
            balance("76.07.5"),
            balance("76.07.9")
        ],
        bals,
        "{id}/{version}"
    );
    let card = h
        .get(
            "leases.list",
            json!({"contractId":id,"deferredTaxRate":{"num":1,"den":4}}),
        )
        .await?;
    let rou = bals[0] - bals[1];
    let net = bals[2] - bals[3] - bals[4];
    assert_eq!(card["aggregateId"], id);
    assert_eq!(card["assetId"], asset(id));
    assert_eq!(card["version"], version);
    assert_eq!(card["revision"], rev);
    assert_eq!(card["postedPeriods"], posted);
    assert_eq!(card["terminated"], terminated);
    assert_eq!(card["liability"], rub(net));
    assert_eq!(card["rou"], rub(rou));
    assert_eq!(
        card["deferredTax"],
        json!([
        {"kind":"LEASE_ROU","id":asset(id),"difference":rub(rou),"tax":rub((rou+2)/4)},
        {"kind":"LEASE_LIABILITY","id":id,"difference":rub(-net),"tax":rub(-((net+2)/4))}])
    );
    Ok(card)
}
