#[path = "../../../aifina-store-sqlite/src/adapters/flexcrm/attendance_smoke.rs"]
mod fixtures;
use super::attendance::PATH;
use crate::{
    ApiConfig, ApiState, build_router,
    wire::{WireSignatureInput, sibling_host},
};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_core::{ActorKind, PrefixedUlid, canonicalize_jcs_bytes};
use aifina_store_sqlite::{
    adapters::{coa, journal, settlement},
    licensing::{self, SqliteEntitlementStore, SqliteLicensingConfig},
    standalone_db_opener::SqliteLifecycleHost,
};
use aifina_testkit::license::{signed_license, test_signing_key};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use fixtures::*;
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;
const NOW: i64 = 1_800_000_000;
type Fixture = (
    tempfile::TempDir,
    Arc<SqliteLifecycleHost>,
    Router,
    SqliteEntitlementStore,
);
async fn setup() -> Result<Fixture, Error> {
    let mut s = ApiState::new(ApiConfig::default(), Default::default());
    let (dir, host) = sibling_host::configure(&mut s).await?;
    let ctx = context()?;
    s.authz.grant_role(
        UserRoleAssignment {
            id: "attendance".into(),
            org_id: ctx.org_id,
            user_id: ACTOR.into(),
            role_id: "builtin.payroll_specialist".into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "import".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    s.authz.with_lock(|a| {
        a.direction_scopes
            .insert((ORG.into(), ACTOR.into()), vec!["*".into()]);
        Ok(())
    })?;
    s.set_clock_override_epoch_secs(Some(NOW));
    let pubkey = test_signing_key().verifying_key();
    let mut keys = aifina_licensing::TrustedKeyRing::empty();
    keys.insert("axioma-lic-ed25519-2026-q4", pubkey);
    let license = SqliteEntitlementStore::try_new(SqliteLicensingConfig {
        verifying_keys: keys,
        custom_schema_json: None,
        local_instance_id: None,
        local_hw_traits: None,
    })?;
    let config = json!({"payroll":{"key":STANDARD.encode(pubkey.as_bytes()),"persona":"hr_payroll","actor_id":ACTOR,"tenant_id":ctx.tenant_id,"org_id":ORG}});
    s.configure_attendance_sqlite(
        host.clone(),
        license.clone(),
        &canonicalize_jcs_bytes(&config)?,
    )?;
    Ok((dir, host, build_router(Arc::new(s)), license))
}
async fn post(
    app: &Router,
    body: &Value,
    signed: &Value,
    nonce: u8,
) -> Result<(u16, Value), Error> {
    let signature = WireSignatureInput {
        method: "POST",
        target: PATH,
        timestamp_secs: NOW,
        nonce: &format!("attendance-test-{nonce}"),
        jcs_body: &canonicalize_jcs_bytes(signed)?,
    }
    .header_value("payroll", &test_signing_key());
    let req = Request::post(PATH)
        .header("content-type", "application/json")
        .header("X-Axioma-Wire-Signature", signature)
        .header("Idempotency-Key", body["batchId"].as_str().ok_or("uuid")?)
        .body(Body::from(canonicalize_jcs_bytes(body)?))?;
    let r = app.clone().oneshot(req).await?;
    Ok((
        r.status().as_u16(),
        serde_json::from_slice(&to_bytes(r.into_body(), 65536).await?)?,
    ))
}
#[tokio::test]
async fn attendance_raw_slot_and_open_month() -> Result<(), Error> {
    let (_dir, host, app, license) = setup().await?;
    let tx = host.begin_immediate_write().await?;
    licensing::apply_sqlite_licensing_migrations(tx.conn()?)?;
    employment(tx.conn()?)?;
    tx.commit()?;
    let body = batch(1);
    let (status, p) = post(&app, &body, &body, 1).await?;
    assert_eq!(status, 402, "{p}");
    assert_eq!(p["code"], "aifina.lic.slot_payroll_zup_required");
    assert!(p["hint"].is_string());
    let tx = host.begin_immediate_write().await?;
    let effects = "SELECT (SELECT count(*) FROM seam_attendance_inbox)+(SELECT count(*) FROM sys_outbox)+(SELECT count(*) FROM cmd_receipt)";
    assert_eq!(count(tx.conn()?, effects)?, 0);
    let mut human = context()?;
    human.actor_kind = ActorKind::Human;
    let signed: Value = serde_json::from_str(&signed_license(&test_signing_key())?)?;
    license
        .activate_axlic_on_conn(tx.conn()?, &human, &signed["envelope"].to_string(), NOW)
        .map_err(|e| format!("{e:?}"))?;
    tx.commit()?;
    let (status, p) = post(&app, &body, &body, 2).await?;
    assert_eq!(status, 200, "{p}");
    let tx = host.begin_immediate_write().await?;
    let shifts = "SELECT count(*) FROM pay_timesheet_t13 WHERE code='Я' AND hours_scaled_2=800 AND is_sensitive AND direction_id='dir_00000000000000000000000006'";
    assert_eq!(count(tx.conn()?, shifts)?, 1);
    let jobs = "SELECT count(*) FROM sys_outbox WHERE topic='payroll.draft.recalculate' AND payload_jcs->>'halfMonthScope'='FULL_MONTH' AND payload_jcs->>'periodMonth'='2026-04'";
    assert_eq!(count(tx.conn()?, jobs)?, 1);
    Ok(())
}
#[tokio::test]
async fn attendance_signed_summary_replay() -> Result<(), Error> {
    let (_dir, host, app, _license) = setup().await?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    coa::apply_coa_dimensions_migration(db)?;
    journal::apply_journal_migration(db)?;
    settlement::apply_settlement_migration(db)?;
    let article = PrefixedUlid::generate("art")?;
    db.execute("INSERT INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode) VALUES(?1,?2,1,'Payroll','payroll',TRUE,'/',FALSE,'EXPENSE','FULL')",[ORG,article.as_str()])?;
    let roles = json!({"26":{"code":"26","articleId":article},"70.01":{"code":"70.01"}});
    db.execute("INSERT INTO fin_statutory_policy_version(org_id,id,valid_from,recorded_at,policy_jcs) VALUES(?1,?2,'2026-01-01',1,?3)",[ORG,PrefixedUlid::generate("pol")?.as_str(),&json!({"payrollAccounts":{"RSBU":roles,"MGMT":roles}}).to_string()])?;
    for book in ["RSBU", "MGMT"] {
        for code in ["26", "70.01"] {
            let acc = PrefixedUlid::generate("acc")?;
            db.execute("INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES(?1,?2,1,?3,?4,'active_passive','RUB','2026-01-01')",[ORG,acc.as_str(),code,book])?;
            db.execute("INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) VALUES(?1,?2,1,?3,?4,'balance','active_passive',TRUE,'{}','/','2026-01-01',1)",[ORG,PrefixedUlid::generate("acv")?.as_str(),acc.as_str(),code])?;
        }
    }
    tx.commit()?;
    let summary = |rev, amount: &str| {
        let mut b = batch(rev);
        let money = |v: &str| json!({"currency":"RUB","minor":v});
        b["mode"] = json!("SUMMARY_GL_POSTINGS");
        b["employeeShifts"] = json!([]);
        b["summaryLines"] = json!([{"headcount":2,"directionExtRef":"private","containsExecutiveSecret":true,"grossMinor":money(amount),"ndflMinor":money("0"),"insUnifiedMinor":money("0"),"insTraumaMinor":money("0")}]);
        b
    };
    let a = summary(1, "1500");
    let b = summary(2, "1900");
    assert_eq!(post(&app, &b, &a, 1).await?.0, 401);
    let (status, r) = post(&app, &a, &a, 2).await?;
    assert_eq!(status, 200, "{r}");
    let replay = post(&app, &a, &a, 3).await?.1;
    assert_eq!(replay["cmdReceiptId"], r["cmdReceiptId"]);
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    assert_eq!(count(db, "SELECT count(*) FROM seam_attendance_inbox")?, 1);
    assert_eq!(count(db, "SELECT count(*) FROM fin_posting_group")?, 1);
    let books = "SELECT count(DISTINCT book_code) FROM fin_journal_entry";
    assert_eq!(count(db, books)?, 2);
    tx.commit()?;
    let (status, p) = post(&app, &b, &b, 4).await?;
    assert_eq!(status, 200, "{p}");
    let replay = post(&app, &a, &a, 5).await?.1;
    assert_eq!(replay["cmdReceiptId"], r["cmdReceiptId"]);
    let tx = host.begin_immediate_write().await?;
    let reversals = "SELECT count(*) FROM fin_journal_entry WHERE is_red_storno";
    assert_eq!(count(tx.conn()?, reversals)?, 2);
    let balance = "SELECT sum(l.amount_minor) FROM fin_journal_line l JOIN fin_account_version a ON a.id=l.account_version_id AND a.org_id=l.org_id WHERE l.book_code='RSBU' AND a.code='70.01' AND l.side='credit'";
    assert_eq!(count(tx.conn()?, balance)?, 1900);
    Ok(())
}
