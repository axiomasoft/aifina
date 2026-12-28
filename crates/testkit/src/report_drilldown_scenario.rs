//! One journal and one independent report oracle for both production stores.
mod quarter;
mod traces;
use crate::{
    document_scenario::Call,
    journal_compaction_scenario::{Check, Issued},
    journal_fixture::cash_and_receivable_accounts,
    report_delivery_scenario::denied,
};
use aifina_core::{
    CommandReceiptId, JournalEntryId, OrgId, PrefixedUlid, TenantCtx, canonicalize_jcs_bytes,
};
use aifina_ports::{QueryRequest, SemanticQuery};
pub use quarter::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
pub use traces::{capital, management};

const ROLES: &[(u8, &str)] = &[
    (8, "investing"),
    (26, "expense"),
    (51, "cash"),
    (52, "cash"),
    (60, "working_liability"),
    (62, "working_asset"),
    (63, "working_liability"),
    (68, "working_liability"),
    (76, "working_asset"),
    (84, "equity"),
    (90, "revenue"),
    (91, "other_income"),
    (99, "equity"),
];
fn id(n: u8) -> String {
    format!("acc_01J000000000000000000000{n:02}")
}
fn version(n: u8) -> String {
    format!("acv_01J000000000000000000000{n:02}")
}
fn party(n: u8) -> String {
    format!("pty_01J000000000000000000000{n:02}")
}
const CONTRACT: &str = "cnt_01J00000000000000000000001";
const DIR: &str = "dir_01J00000000000000000000001";

/// Stable identities allow byte comparisons across hosts without sorting by random IDs.
pub fn setup(org: &OrgId) -> Check<String> {
    let mut sql = cash_and_receivable_accounts(org.as_str(), "USD");
    for &(n, _) in ROLES {
        if matches!(n, 51 | 62) {
            continue;
        }
        let a = id(n);
        let v = version(n);
        writeln!(sql,"INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on)
        VALUES('{org}','{a}',1000,'{n}','SHARED','active_passive','USD','2026-01-01');
        INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at)
        VALUES('{org}','{v}',1000,'{a}','{n}','balance','active_passive',TRUE,'{{}}','/','2026-01-01',1000);")?;
    }
    writeln!(sql,"INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
    VALUES('{org}','{DIR}',1,'Unit','unit',TRUE,'/');")?;
    for n in 1..=4 {
        let p = party(n);
        writeln!(sql,"INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path)
        VALUES('{org}','{p}',1,'org','Party {n}','party {n}','{{}}',TRUE,FALSE,'/');")?;
    }
    writeln!(sql,"INSERT INTO cat_contract(org_id,id,created_at,party_id,contract_number,contract_date,currency,is_active)
        VALUES('{org}','{CONTRACT}',1,'{}','Q1','2026-01-01','USD',TRUE);",party(1))?;
    // The opening restatement needs accounts valid at the preceding year-end.
    Ok(sql.replace("2026-01-01", "2025-12-31"))
}
fn money(n: i64) -> Value {
    json!({"minor":n.to_string(),"currency":"USD"})
}

fn posting(tag: &str, date: &str, code: &str, moves: &[(u8, u8, i64)]) -> Call {
    let mut lines = Vec::new();
    let mut pairs = Vec::new();
    for &(dr, cr, n) in moves {
        for (account, side) in [(dr, "debit"), (cr, "credit")] {
            let slots = if account == 62 && date <= "2026-03-31" {
                json!({"partyId":party(1),"contractId":CONTRACT})
            } else {
                json!({})
            };
            lines.push(
                json!({"leg":{"accountVersionId":version(account),"side":side,"amount":money(n),
            "baseAmount":money(n),"hotSlots":slots},"nuAmount":money(0),"qtyMicro":"0"}),
            );
        }
        pairs.push(json!({"debitLineNo":lines.len()-1,"creditLineNo":lines.len(),"baseAmount":money(n),"nuAmount":money(0)}));
    }
    let books: &[&str] = match code {
        "SCOPE_MGMT_ONLY" => &["MGMT"],
        "INTERCOMPANY_ELIMINATION" => &["MGMT_ELIM"],
        _ => &["RSBU", "MGMT"],
    };
    let entries = books
        .iter()
        .map(|b| json!({"bookCode":b,"lines":lines,"pairs":pairs}))
        .collect::<Vec<_>>();
    Call::new(
        "ledger.post_manual_memo",
        tag,
        json!({"economicDate":date,"docSignedOn":date,"occurredOn":date,
    "functionalCurrency":"USD","reconBridgeCode":code,"entries":entries}),
    )
}
fn request(key: &str, book: &str, start: &str, end: &str) -> QueryRequest {
    QueryRequest {
        view_key: format!("reports.{key}"),
        cursor: None,
        limit: 100,
        filters: json!({"bookCode":book,"currency":"USD","period":{"start":start,"end":end}}),
    }
}
async fn rows(
    q: &dyn SemanticQuery,
    c: &TenantCtx,
    r: QueryRequest,
    pin: i64,
) -> Check<Vec<Value>> {
    let mut page = q.execute(c, r).await?;
    assert_eq!(page.data["pinnedWatermark"], pin.to_string());
    assert_eq!(page.next_cursor, None);
    let Value::Array(rows) = page.data["rows"].take() else {
        return Err("report rows".into());
    };
    Ok(rows)
}
async fn problem(q: &dyn SemanticQuery, c: &TenantCtx, r: QueryRequest) -> Check {
    let err = q
        .execute(c, r)
        .await
        .err()
        .ok_or("accepted invalid measure")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (422, "aifina.analytics.invalid_report")
    );
    Ok(())
}
fn minor(v: &Value) -> Check<i64> {
    let n = v["minor"].as_str().ok_or("minor")?.parse()?;
    assert_eq!(v, &money(n));
    Ok(n)
}

fn drill(req: &QueryRequest, row: &Value, token: &str) -> QueryRequest {
    let mut d = req.clone();
    d.view_key = "reports.drilldown".into();
    d.filters["accountId"] = row["accountId"].clone();
    d.filters["period"] = row["period"].clone();
    d.filters["token"] = row[token].clone();
    d
}
type Members = BTreeMap<String, (String, i64)>;

// Independent side totals and exact membership, including signed cancellations.
async fn detail(
    q: &dyn SemanticQuery,
    c: &TenantCtx,
    r: QueryRequest,
    pin: i64,
    side: &str,
    total: i64,
) -> Check<Members> {
    let account = r.filters["accountId"].clone();
    let mut found = Members::new();
    let mut sum = 0;
    for line in rows(q, c, r, pin).await? {
        let key = line["lineId"].as_str().ok_or("line")?;
        PrefixedUlid::parse_with_prefix("jln", key)?;
        JournalEntryId::parse(line["entryId"].as_str().ok_or("entry")?)?;
        assert_eq!(line["accountId"], account);
        assert_eq!(line["side"], side);
        assert!(line.get("claim").is_none() && line.get("blobRef").is_none());
        let n = minor(&line["amount"])?;
        sum += n;
        assert!(found.insert(key.into(), (side.into(), n)).is_none());
    }
    assert_eq!(sum, total);
    Ok(found)
}

/// Compare restricted reports with the only disclosable balanced aggregate.
pub async fn contours(
    q: &dyn SemanticQuery,
    c: &TenantCtx,
    mut send: impl AsyncFnMut(Call) -> Check<Issued>,
) -> Check {
    let mut limited = c.clone();
    limited.visible_direction_ids.clear();
    limited.read_sensitive = false;
    for (i, (who, n, release)) in [
        (1, 49, None),
        (2, 25, None),
        (2, 1, None),
        (3, 25, Some(100)),
        (1, 2, Some(102)),
        (1, 1, None),
        (4, 1, Some(104)),
    ]
    .into_iter()
    .enumerate()
    {
        let day = "2026-04-04";
        let mut call = posting(
            &format!("cohort-{i}"),
            day,
            "SCOPE_MGMT_ONLY",
            &[(51, 62, n)],
        );
        for (j, line) in call.body["entries"][0]["lines"]
            .as_array_mut()
            .ok_or("legs")?
            .iter_mut()
            .enumerate()
        {
            line["leg"]["hotSlots"]["partyId"] = party(who).into();
            if j == 1 {
                line["leg"]["hotSlots"]["directionId"] = DIR.into();
            }
        }
        assert!(!send(call).await?.2);
        let mut r = request("osv", "MGMT", day, day);
        let control = q.execute(c, r.clone()).await?;
        let row = control.data["rows"]
            .as_array()
            .ok_or("cohort")?
            .iter()
            .find(|r| r["accountId"] == id(51))
            .ok_or("cash")?;
        let d = drill(&r, row, "debitToken");
        assert_eq!(
            q.execute(c, d.clone()).await?.data["rows"]
                .as_array()
                .ok_or("members")?
                .len(),
            i + 1
        );
        denied(q, &limited, d).await?;
        denied(q, &limited, r.clone()).await?;
        r.view_key = "analytics.turnover".into();
        r.filters["partialPolicy"] = "sealed_contour_partial".into();
        let data = q.execute(&limited, r).await?.data;
        let expected=release.map(|v|json!({"scope":"__SEALED__","grpMask":3,"turnoverDr":money(v),"turnoverCr":money(v)}));
        assert_eq!(
            data,
            json!({"partialScope":true,"rows":expected.into_iter().collect::<Vec<_>>() })
        );
    }
    Ok(())
}

/// Keep the URI, canonical payload and MAC length intact, altering one signature bit.
pub fn altered_signature(r: &QueryRequest) -> Check<QueryRequest> {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let (payload, signature) = r.filters["token"]
        .as_str()
        .ok_or("token")?
        .split_once("&sig=")
        .ok_or("signature")?;
    let mut bytes = URL_SAFE_NO_PAD.decode(signature)?;
    assert_eq!(bytes.len(), 32);
    bytes[0] ^= 1;
    let mut forged = r.clone();
    forged.filters["token"] = format!("{payload}&sig={}", URL_SAFE_NO_PAD.encode(bytes)).into();
    Ok(forged)
}

/// Reject stale authorization or forged membership even if the request has another validation error.
pub async fn permissions(
    q: &dyn SemanticQuery,
    c: &TenantCtx,
    peers: &[TenantCtx],
    d: &QueryRequest,
) -> Check {
    for peer in peers {
        let own = rows(q, peer, quarter("osv", None), 1).await?;
        assert_eq!(own.len(), 2);
        assert_eq!(own[0]["turnoverDr"], money(17));
        denied(q, peer, d.clone()).await?;
    }
    for ctx in [
        TenantCtx {
            read_sensitive: !c.read_sensitive,
            ..c.clone()
        },
        TenantCtx {
            actor_id: aifina_core::ActorId::generate(),
            ..c.clone()
        },
        TenantCtx {
            session_id: aifina_core::SessionId::generate(),
            ..c.clone()
        },
        TenantCtx {
            active_role_id: "external_auditor".into(),
            ..c.clone()
        },
        TenantCtx {
            policy_epoch: c.policy_epoch + 1,
            ..c.clone()
        },
        TenantCtx {
            staff_epoch: c.staff_epoch + 1,
            ..c.clone()
        },
        TenantCtx {
            tenant_id: aifina_core::TenantId::generate(),
            ..c.clone()
        },
        TenantCtx {
            visible_direction_ids: String::new(),
            ..c.clone()
        },
    ] {
        denied(q, &ctx, d.clone()).await?;
    }
    denied(q, c, altered_signature(d)?).await?;
    for (key, value) in [
        ("accountId", json!(id(62))),
        ("bookCode", json!("MGMT")),
        ("currency", json!("EUR")),
        ("period", json!({"start":"2026-03-01","end":"2026-03-31"})),
        ("orgId", json!(peers[0].org_id)),
        (
            "attachmentClaim",
            json!(format!("vault://sha256/{}", "ab".repeat(32))),
        ),
    ] {
        let mut bad = d.clone();
        bad.filters[key] = value;
        bad.limit = 0;
        denied(q, c, bad).await?;
    }
    let mut bad = d.clone();
    bad.filters["pinnedWatermark"] = "0".into();
    problem(q, c, bad).await?;
    Ok(())
}
