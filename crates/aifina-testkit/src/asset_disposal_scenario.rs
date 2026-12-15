//! One business history for the encrypted and server writers.
use crate::{
    asset_history_scenario::{Host, Receipt, Reply, Res, register::*, revise},
    document_scenario::Call,
    month_close_fixtures::{primary_memo_payload, rub_json as rub},
};
use aifina_core::{OrgId, PrefixedUlid, canonicalize_jcs_string, jcs_sha256_hex, scan_json_strict};
use serde_json::{Value, json};
use std::fmt::Write;

/// Currency required by the primary document foreign key.
pub const CURRENCY: &str = "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
 VALUES('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING";

/// A separate commissioned object for positive controls in foreign organizations.
pub const CONTROL: &str = "ast_01J00000000000000000000190";
/// Local revision, distinct from the target organization's expected version.
pub const CONTROL_REV: &str = "rev_01J00000000000000000000190";
const CONFLICT: &str = "aifina.assets.overlap_violation";
const EVENT: &str =
    "SELECT event_id FROM sys_outbox WHERE org_id=$1 AND topic='AssetDisposedEvent'";
const PAYLOAD: &str =
    "SELECT payload_jcs FROM sys_outbox WHERE org_id=$1 AND topic='AssetDisposedEvent'";
const POSTING: &str = "SELECT e.book_code||'|'||d.code||'|'||c.code||'|'||p.base_amount_minor||'|'||p.nu_amount_minor||'|'||e.functional_currency
 FROM fin_journal_entry e JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
 JOIN fin_journal_corr_pair p ON p.org_id=e.org_id AND p.entry_id=e.id
 JOIN fin_account_version d ON d.org_id=p.org_id AND d.id=p.debit_account_ver_id
 JOIN fin_account_version c ON c.org_id=p.org_id AND c.id=p.credit_account_ver_id
 WHERE e.org_id=$1 AND e.occurred_on='2026-04-01' ORDER BY e.book_code";

fn versions() -> std::collections::BTreeMap<&'static str, String> {
    ["91.02", "01.01", "M.OPEX", "M.FA"]
        .into_iter()
        .enumerate()
        .map(|(i, code)| (code, format!("acv_01J0000000000000000000019{i}")))
        .collect()
}

/// A commissioned asset and the four accounts used by the disposal memo.
pub fn seed(org: &OrgId) -> Res<String> {
    let mut sql = history(org);
    for (code, v) in versions() {
        let account = v.replace("acv_", "acc_");
        let book = if code.starts_with("M.") {
            "MGMT"
        } else {
            "RSBU"
        };
        writeln!(sql,"INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on)
 VALUES('{org}','{account}',1,'{code}','{book}','active','RUB','2026-01-01');
 INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at,is_tax_tracked_nu)
 VALUES('{org}','{v}',1,'{account}','{code}','balance','active',TRUE,'{{}}','/','2026-01-01',1,'{code}'='91.02');")?;
    }
    Ok(sql)
}

/// An allowed change in the caller's own register.
pub fn control() -> Call {
    let mut c = revise("own", "2026-03-01");
    c.body["assetId"] = json!(CONTROL);
    c.body["expectedRevisionId"] = json!(CONTROL_REV);
    c
}

/// Verify identity and contents independently, including while recorded_at is absent.
pub async fn history_digest(h: &impl Host) -> Res<String> {
    let original = h.rows(ORIGINAL).await?;
    let charge = h.rows(PRIOR).await?;
    let cip = h
        .rows(
            "SELECT id||'|'||asset_id||'|'||account_code||'|'||cost_minor
         FROM cip_cost_item_08 WHERE org_id=$1 AND no_partial_split",
        )
        .await?;
    assert_eq!(
        original,
        [format!(
            "{FIRST}|{ASSET}|2026-02-01|open|1000|120000|0|6|LINEAR|2026-02-01|120000|6|0"
        )]
    );
    assert_eq!(
        charge,
        [format!(
            "dep_01J00000000000000000000187|{ASSET}|{FIRST}|2026-02-28|20000|20000|100000|100000"
        )]
    );
    assert_eq!(
        cip,
        [format!(
            "lin_01J00000000000000000000187|{ASSET}|08.04|120000"
        )]
    );
    Ok(jcs_sha256_hex(&(original, charge, cip))?)
}

fn denied(reply: Reply, status: u16, code: &str) {
    assert_eq!(
        reply.as_ref().err().map(|(s, c, _)| (*s, c.as_str())),
        Some((status, code)),
        "{reply:?}"
    );
}
fn accepted(reply: Reply) -> Res<Receipt> {
    let result = reply.map_err(|e| format!("{e:?}"))?;
    PrefixedUlid::parse(&result.0)?;
    assert!(!result.1);
    Ok(result)
}

async fn card(h: &impl Host, day: &str, known: Option<i64>) -> Res<Value> {
    h.get(
        "assets.card",
        json!({"assetId":ASSET,"asOf":day,"knownAt":known}),
    )
    .await
}

async fn contend(h: &impl Host, race: bool) -> Res<String> {
    let before = checkpoint(h).await?;
    let mut locked = revise("locked", "2026-02-28");
    locked.body["estimate"] = Value::Null;
    denied(h.send(locked).await, 409, "aifina.ledger.period_closed");
    for (tag, key, value) in [
        ("life", "lifeMonths", json!(0)),
        (
            "overflow",
            "salvage",
            json!({"currency":"RUB","minor":"1000000000000000"}),
        ),
        ("currency", "salvage", json!({"currency":"USD","minor":"1"})),
    ] {
        let mut bad = revise(&format!("invalid-{tag}"), "2026-03-01");
        bad.body["estimate"][key] = value;
        denied(h.send(bad).await, 422, "aifina.validation.invalid_payload");
    }
    let mut cross = revise("foreign-version", "2026-03-01");
    cross.body["expectedRevisionId"] = json!(CONTROL_REV);
    denied(h.send(cross).await, 409, CONFLICT);
    assert_eq!(checkpoint(h).await?, before);

    // Distinguishable estimates both expense exactly 12,000 in March.
    let a = revise("eight", "2026-03-01");
    let mut b = revise("five", "2026-03-01");
    b.body["estimate"] = json!({"salvage":rub(40000),"lifeMonths":5,"method":"LINEAR"});
    let (a, b) = if race {
        h.race(a, b).await?
    } else {
        (h.send(a).await, h.send(b).await)
    };
    let (ok, bad, life, salvage) = if a.is_ok() {
        (a, b, 8, 4000)
    } else {
        (b, a, 5, 40000)
    };
    assert_eq!(accepted(ok)?.2, ASSET);
    denied(bad, 409, CONFLICT);
    let live = card(h, "2026-03-01", None).await?;
    let version = live["revisionId"].as_str().ok_or("missing winner")?;
    PrefixedUlid::parse_with_prefix("rev", version)?;
    assert_eq!(live["opening"], rub(100000));
    assert_eq!(live["lifeMonths"], life);
    assert_eq!(live["salvage"], rub(salvage));
    assert_eq!(h.rows("SELECT id FROM fa_asset_revision WHERE org_id=$1 AND valid_to IS NULL AND superseded_at IS NULL").await?,[version]);
    assert_eq!(
        h.rows("SELECT CAST(count(*) AS TEXT) FROM fa_asset_revision WHERE org_id=$1")
            .await?,
        ["3"]
    );
    Ok(version.to_owned())
}

// The event is the durable handoff. The journal writer uses that event's own key.
fn memo(id: &str, payload: &str) -> Res<Call> {
    scan_json_strict(payload.as_bytes())?;
    let event: Value = serde_json::from_str(payload)?;
    let amount = |k: &str| -> Res<i64> { Ok(event[k]["minor"].as_str().ok_or("amount")?.parse()?) };
    let mut body = primary_memo_payload(
        &versions(),
        event["disposedOn"].as_str().ok_or("exit")?,
        "2026-Q2",
        "",
        "",
        "",
        "",
        "91.02",
        "01.01",
        "M.OPEX",
        "M.FA",
        amount("carryingAmount")?,
        amount("taxBasis")?,
        Some("TEMP_CARRYING_DIFF"),
    );
    for entry in body["entries"].as_array_mut().ok_or("books")? {
        for line in entry["lines"].as_array_mut().ok_or("lines")? {
            line["leg"]["hotSlots"] = json!({});
        }
        entry["lines"][1]["nuAmount"] = rub(0);
    }
    Ok(Call::new("ledger.post_manual_memo", id, body))
}

/// Run serially or interrupt the winning writer after staging its event. The
/// returned payload is consumed by the real retention policy and vault ports.
pub async fn exercise(h: &mut impl Host, interrupt: bool) -> Res<(String, String)> {
    let history = history_digest(h).await?;
    let winner = contend(h, interrupt).await?;
    let charge = Call::new(
        "assets.depreciate",
        "march",
        json!({"assetId":ASSET,"effectiveOn":"2026-03-31"}),
    );
    accepted(h.send(charge).await)?;
    let charges = json!([
        {"periodEnd":"2026-02-28","revisionId":FIRST,"bu":rub(20000),"nu":rub(20000)},
        {"periodEnd":"2026-03-31","revisionId":winner,"bu":rub(12000),"nu":rub(20000)}
    ]);
    assert_eq!(card(h, "2026-03-31", None).await?["charges"], charges);
    let dispose = Call::new(
        "assets.dispose",
        "dispose",
        json!({"assetId":ASSET,"effectiveOn":"2026-04-01","expectedRevisionId":winner}),
    );
    if interrupt {
        let before = checkpoint(h).await?;
        h.reopen(true).await?;
        let err = h.send(dispose.clone()).await;
        assert!(
            matches!(&err,Err((_,_,detail)) if h.storage_failure(detail, "asset_cut")),
            "{err:?}"
        );
        denied(err, 500, "aifina.tax.storage_error");
        h.reopen(false).await?;
        assert_eq!(checkpoint(h).await?, before);
        assert!(h.rows(EVENT).await?.is_empty());
    }
    let committed = accepted(h.send(dispose.clone()).await)?;
    let ids = h.rows(EVENT).await?;
    let [id] = ids.as_slice() else {
        return Err("expected one disposal".into());
    };
    PrefixedUlid::parse_with_prefix("evt", id)?;
    let after = checkpoint(h).await?;
    h.reopen(false).await?;
    let replay = h
        .send(dispose.clone())
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(replay, (committed.0, true, ASSET.to_owned()));
    let mut duplicate = dispose;
    duplicate.idempotency.push_str("-other");
    denied(h.send(duplicate).await, 409, CONFLICT);
    assert_eq!(checkpoint(h).await?, after);

    let payloads = h.rows(PAYLOAD).await?;
    let [payload] = payloads.as_slice() else {
        return Err("event count".into());
    };
    assert_eq!(
        *payload,
        canonicalize_jcs_string(
            &json!({"assetId":ASSET,"disposedOn":"2026-04-01","carryingAmount":rub(88000),"taxBasis":rub(80000)})
        )?
    );
    let posting = accepted(h.send(memo(id, payload)?).await)?;
    let sealed = checkpoint(h).await?;
    h.reopen(false).await?;
    let retry = h
        .send(memo(id, payload)?)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(retry, (posting.0, true, posting.2));
    assert_eq!(checkpoint(h).await?, sealed);
    let journal = h.rows(POSTING).await?;
    assert_eq!(
        journal,
        [
            "MGMT|M.OPEX|M.FA|88000|0|RUB",
            "RSBU|91.02|01.01|88000|80000|RUB"
        ]
    );
    assert_eq!(h.rows(EVENT).await?, [id.as_str()]);
    assert_eq!(history_digest(h).await?, history);
    assert_eq!(
        h.rows("SELECT disposed_on FROM fa_asset WHERE org_id=$1")
            .await?,
        ["2026-04-01"]
    );
    let march = card(h, "2026-03-31", None).await?;
    assert_eq!(march["charges"], charges);
    assert_eq!(march["validTo"], "2026-04-01");
    let feb = card(h, "2026-02-28", None).await?;
    assert_eq!(feb["validTo"], "2026-03-01");
    assert_eq!(feb["opening"], rub(120000));
    assert_eq!(feb["lifeMonths"], 6);
    let prior = card(h, "2026-04-01", Some(1000)).await?;
    assert_eq!(prior["revisionId"], FIRST);
    assert_eq!(prior["opening"], rub(120000));
    assert_eq!(prior["charges"], json!([]));
    let digest = jcs_sha256_hex(&(&history, &journal, payload))?;
    // SHA-256 from the independent literal history, journal and event tuple.
    assert_eq!(
        digest,
        "24e762b2102af0da1881d745fc49ee4a3321a4879189d0482ae0fb2fcdb1209b"
    );
    eprintln!("interrupted={interrupt} history={history} event={id} digest={digest}");
    Ok((digest, payload.to_owned()))
}
