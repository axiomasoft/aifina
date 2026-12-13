//! Identical command stream, oracles and verification for the two production hosts.
mod prospective;
pub(crate) mod releases;
mod scenarios;
use aifina_core::{OrgId, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_testkit::{
    document_scenario::Call,
    month_close_fixtures::{close_elections_json, primary_memo_payload, rub_json},
    settlement_scenario::fx::{fx_policy_call, seed_fx_reference_sql},
    tax_bundle::Release,
};
use releases::{archive, expected, inputs, install};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(crate) type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;
const DIR: &str = "dir_01J00000000000000000000001";
const ART: &str = "art_01J00000000000000000000001";
pub(crate) const FINDINGS: &str = "analytics.month_close_findings";
pub(crate) const INVALID_INPUTS: &str = "aifina.copilot.invalid_month_close_inputs";
const INVALID_REPORT: &str = "aifina.analytics.invalid_report";
const OSV: &str = "analytics.month_close_osv";
pub(crate) const TABLES: &[(&str, &str)] = &[
    ("fin_journal_entry", "id"),
    ("fin_journal_line", "id"),
    ("fin_entry_seal", "entry_id"),
    ("fin_journal_corr_pair", "id"),
    ("fin_journal_sequence", "org_id"),
    ("fin_month_close_run", "id"),
    ("fin_fx_revaluation", "id"),
    ("fin_period_lock", "book_code,period_id"),
    ("tax_vat_170_proportion_snap", "id"),
    ("tax_deferred_item_snap", "id"),
    ("tax_deferred_balance_snap", "id"),
    ("cmd_receipt", "idempotency_key"),
    ("sys_outbox", "event_id"),
    ("org_setting", "key"),
    ("tax_rule", "id"),
    ("tax_pack_install", "id"),
];

pub(crate) trait Host {
    async fn write(&self, c: Call) -> Res<(String, bool)>;
    async fn read(&self, key: &str, v: Value) -> Res<(u16, Value)>;
    async fn rows(&self, sql: &'static str) -> Res<Vec<String>>;
    async fn hash(&self) -> Res<String>;
    async fn get(&self, key: &str, v: Value) -> Res<Value> {
        let (status, value) = self.read(key, v).await?;
        assert_eq!(status, 200, "{key}: {value}");
        Ok(value)
    }
    async fn invalid(&self, key: &str, v: Value, code: &str) -> Res {
        let (status, value) = self.read(key, v).await?;
        assert_error(status, &value, code);
        Ok(())
    }
}
fn assert_error(status: u16, v: &Value, code: &str) {
    assert_eq!(status, 422, "{v}");
    assert_eq!(v["code"], code, "{v}");
    assert_eq!(v["status"], 422);
    let uri = match code {
        INVALID_INPUTS => "urn:axioma:problem:unknown:aifina:copilot:invalid_month_close_inputs",
        INVALID_REPORT => "urn:axioma:problem:unknown:aifina:analytics:invalid_report",
        _ => unreachable!(),
    };
    assert_eq!(v["type"], uri, "{v}");
}
fn string(v: &Value) -> Res<&str> {
    v.as_str()
        .ok_or_else(|| format!("string expected: {v}").into())
}
pub(crate) fn period() -> Value {
    json!({"bookCode":"RSBU","postingPeriod":"2026-12"})
}
pub(crate) fn filters(book: &str) -> Value {
    json!({"bookCode":book,"currency":"RUB","period":{"start":"2026-12-01","end":"2026-12-31"}})
}

pub(crate) fn seed(org: &OrgId, pg: bool, packs: &[Release; 2]) -> Res<String> {
    // Use only reference quotes, without the FX fixture's synthetic running jobs.
    let mut sql = seed_fx_reference_sql(pg, org)?
        .lines()
        .filter(|l| !l.contains("fin_month_close_run"))
        .collect::<Vec<_>>()
        .join("\n");
    sql.push_str(
        "INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from)
        SELECT 'tax_01J00000000000000000000001','ZZ','COUNTRY','Fixture','USD','2020-01-01'
        WHERE NOT EXISTS(SELECT 1 FROM tax_jurisdiction WHERE iso_code='ZZ' AND valid_to IS NULL);",
    );
    for r in packs {
        let meta = canonicalize_jcs_string(&json!({"trustedRootJcs":r.root}))?.replace('\'', "''");
        let id = aifina_core::PrefixedUlid::generate("pkg")?;
        sql.push_str(&format!("INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind)
            SELECT '{id}',1000,'{}','stable','global',2,'{meta}','{}','federal_base'
            WHERE NOT EXISTS(SELECT 1 FROM regc_package WHERE manifest_hash='{}');",r.version,r.digest,r.digest));
    }
    Ok(sql)
}

type Accounts = BTreeMap<String, String>;
async fn bootstrap(h: &impl Host, old: &Release) -> Res<(Accounts, [String; 2])> {
    let (install_id, replayed) = h.write(install(old)).await?;
    assert!(!replayed);
    for (key, profile) in [
        (
            "statutory",
            include_str!("../../../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json"),
        ),
        (
            "management",
            include_str!("../../../../aifina-ledger/assets/coa/mgmt_baseline.jcs.json"),
        ),
    ] {
        h.write(Call::new(
            "coa.profile.bootstrap",
            key,
            json!({"profileJcs":profile,"currency":"RUB","effectiveOn":"2026-01-01"}),
        ))
        .await?;
    }
    let mut fx = fx_policy_call("currency", "OSNO", false);
    fx.body["config"]["policy"]["taxDeferralOnMonetaryReval"] = json!(false);
    fx.body["config"]["policy"]["taxDeferralEndDate"] = Value::Null;
    for call in [
        Call::new(
            "org.direction.create",
            "direction",
            json!({"id":DIR,"name":"Operations"}),
        ),
        Call::new(
            "org.article.create",
            "article",
            json!({"id":ART,"name":"Sales","articleKind":"PNL_REV","nuDeductibleMode":"DEDUCTIBLE_100","isSensitive":false}),
        ),
        Call::new(
            "ledger.month_close.policy.configure",
            "policy",
            json!({"effectiveOn":"2026-12-31","elections":close_elections_json()}),
        ),
        fx,
    ] {
        h.write(call).await?;
    }
    let mut ids = Accounts::new();
    let mut versions = BTreeMap::new();
    for row in h.rows("SELECT v.code||'|'||v.account_id||'|'||v.id FROM fin_account_version v WHERE org_id=$1 AND is_postable AND superseded_at IS NULL ORDER BY code").await?{
        let parts=row.split('|').collect::<Vec<_>>();
        ids.insert(parts[0].into(),parts[1].into());
        versions.insert(parts[0].to_owned(),parts[2].to_owned());
    }
    let avs = ["51", "52", "80", "90.01.1", "M.CASH", "M.EQUITY", "M.REV"]
        .map(|k| (k, versions[k].to_owned()))
        .into();
    for (date, dr, cr, mc, bu, nu) in [
        ("2026-11-30", "52", "80", "M.EQUITY", 900_000, 0),
        ("2026-12-15", "51", "90.01.1", "M.REV", 1_000_000, 1_000_000),
    ] {
        let mut memo = primary_memo_payload(
            &avs, date, "2026-Q4", DIR, ART, "", "", dr, cr, "M.CASH", mc, bu, nu, None,
        );
        let entries = &mut memo["entries"];
        entries[0]["lines"][0]["leg"]["hotSlots"] = json!({});
        entries[0]["lines"][0]["nuAmount"] = rub_json(0);
        entries[1]["lines"][0]["leg"]["hotSlots"] = json!({"directionId":DIR});
        if dr == "52" {
            entries[0]["lines"][0]["leg"]["amount"] = json!({"currency":"USD","minor":"10000"});
            entries[0]["lines"][1]["leg"]["hotSlots"] = json!({});
            entries[1]["lines"][1]["leg"]["hotSlots"] = json!({});
        }
        h.write(Call::new("ledger.post_manual_memo", date, memo))
            .await?;
    }
    let (schedule_id, replayed) = h.write(inputs("base", &old.digest, false, false)?).await?;
    assert!(!replayed);
    assert_eq!(h.get(FINDINGS, period()).await?, expected(old, false)?);
    Ok((ids, [install_id, schedule_id]))
}

fn run(tag: &str) -> Call {
    Call::new(
        "ledger.month_close.run",
        tag,
        json!({"bookCode":"RSBU","postingPeriod":"2026-12","isYearReformation":true}),
    )
}

pub(crate) async fn exercise(
    oracle: &impl Host,
    twin: &impl Host,
    old: &Release,
) -> Res<Vec<String>> {
    let (accounts, initial_ids) = bootstrap(oracle, old).await?;
    let (twin_accounts, _) = bootstrap(twin, old).await?;
    let mut receipts = Vec::from(initial_ids);
    for (index, tag) in ["base-close", "fx-close", "reclose"]
        .into_iter()
        .enumerate()
    {
        if index > 0 {
            let mut change = inputs(tag, &old.digest, true, false)?;
            if index == 2 {
                change.body["stageData"]["vat170"]["taxableRevenueMinor"] = rub_json(1_000_001);
            }
            change.idempotency.push_str("-inputs");
            oracle.write(change.clone()).await?;
            twin.write(change).await?;
        }
        let receipt =
            prospective::compare(oracle, twin, &accounts, &twin_accounts, index, tag).await?;
        receipts.push(receipt);
        if index < 2 {
            twin.write(run(tag)).await?;
        }
    }
    prospective::inverted_balances(oracle, &accounts).await?;
    scenarios::matrix(oracle, &accounts).await?;
    Ok(receipts)
}

pub(crate) async fn restart(
    h: &impl Host,
    [old, new]: &[Release; 2],
    receipts: Vec<String>,
) -> Res {
    let frozen = h.hash().await?;
    let saved=h.rows("SELECT idempotency_key||'|'||id FROM cmd_receipt WHERE org_id=$1 ORDER BY idempotency_key").await?;
    assert_eq!(receipts.len(), 5);
    for (command, id) in [
        install(old),
        inputs("base", &old.digest, false, false)?,
        run("base-close"),
        run("fx-close"),
        run("reclose"),
    ]
    .into_iter()
    .zip(receipts)
    {
        assert!(
            saved.contains(&format!("{}|{id}", command.idempotency)),
            "{}",
            command.idempotency
        );
        assert_eq!(h.write(command).await?, (id, true));
    }
    let rows=h.rows("SELECT status||'|'||content_sha256||'|'||lower(hex(pack_bytes)) FROM tax_pack_install WHERE org_id=$1 ORDER BY semver").await?;
    for (row, (pack, status)) in rows.iter().zip([(old, "SUPERSEDED"), (new, "ACTIVE")]) {
        assert_eq!(
            row,
            &format!("{status}|{}|{}", pack.digest, hex::encode(archive(pack)?))
        );
    }
    assert_eq!(rows.len(), 2);
    assert_eq!(h.get(FINDINGS, period()).await?, expected(new, true)?);
    assert_eq!(h.hash().await?, frozen);
    Ok(())
}
