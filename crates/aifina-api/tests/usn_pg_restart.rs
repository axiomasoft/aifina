//! PG19 USN production host restart, fault/rollback, overlay history, and L27 E2E.
#![forbid(unsafe_code)]

use std::sync::OnceLock;

use aifina_core::{TaxId, TenantCtx};
use aifina_store_pg::{
    PgCommandBus, PgPool, PgSemanticQuery, TenantPrologueCtx, TenantTx, TenantTxPrologue,
    metadata_database as database,
};
use aifina_testkit::{TestPg19, document_scenario::Call, usn_scenario, vat_scenario::fixtures};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;

#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/licensed_bus.rs"]
mod licensed_bus;
use journal_host::{command, ctx, initialize, open, placement, query};

const DB: &str = "usn_pg_restart";
const COA: &str = include_str!("../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
const Q_SUP: &str =
    "SELECT effective_to, superseded_by_id FROM tax_filing_unit WHERE org_id=$1 AND id=$2";
const Q_REV: &str =
    "SELECT lattice_rev FROM ru_usn_kudir_lot_lattice WHERE org_id=$1 AND root_cost_lot_id=$2";
const Q_SEALS: &str = "SELECT COUNT(*) FROM fin_entry_seal WHERE org_id=$1";
const Q_PART: &str = "SELECT COUNT(*) FROM ru_usn_lot_event WHERE org_id=$1 AND source_line_id=$2";
const Q_OB: &str = "SELECT payload_jcs FROM sys_outbox WHERE org_id=$1 AND topic='ru.usn.osno_catchup_isf' AND status='PENDING'";
const Q_PROP: &str = "SELECT COUNT(*) FROM tax_amendment_proposal WHERE org_id=$1 AND event_id=$2";

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
async fn open_lic(
    pg: &TestPg19,
    ctxs: &[&TenantCtx],
) -> Result<(PgPool, PgCommandBus, PgSemanticQuery), String> {
    let (p, b, r) = open(pg, ctxs).await?;
    Ok((
        p.clone(),
        licensed_bus::licensed_bus(b, placement(&p, ctxs))?,
        r,
    ))
}
async fn call(
    b: &PgCommandBus,
    c: &TenantCtx,
    k: &'static str,
    id: &str,
    p: Value,
) -> Result<(String, bool), String> {
    command(b, c, Call::new(k, id, p)).await
}
async fn q1(p: &PgPool, sql: &'static str, a: &str) -> Result<i64, String> {
    sqlx::query_scalar(sql)
        .bind(a)
        .fetch_one(p)
        .await
        .map_err(err)
}
async fn q2(p: &PgPool, sql: &'static str, a: &str, b: &str) -> Result<i64, String> {
    sqlx::query_scalar(sql)
        .bind(a)
        .bind(b)
        .fetch_one(p)
        .await
        .map_err(err)
}
async fn raw(p: &PgPool, sql: &str) -> Result<(), String> {
    sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
        .execute(p)
        .await
        .map_err(err)?;
    Ok(())
}
async fn rep_sql(admin: &PgPool, body: String) -> Result<(), String> {
    let mut tx = admin.begin().await.map_err(err)?;
    let s = format!("SET LOCAL session_replication_role = replica;{body}");
    sqlx::raw_sql(AssertSqlSafe(s))
        .execute(&mut *tx)
        .await
        .map_err(err)?;
    tx.commit().await.map_err(err)
}
async fn ten_raw(admin: &PgPool, c: &TenantCtx, sql: String) -> Result<(), String> {
    let p = TenantPrologueCtx::from_tenant_ctx(c, 1, "*", false, false).map_err(err)?;
    let mut tx = TenantTx::begin(admin, TenantTxPrologue::write(p))
        .await
        .map_err(err)?;
    sqlx::raw_sql(AssertSqlSafe(sql))
        .execute(tx.conn())
        .await
        .map_err(err)?;
    tx.commit().await.map_err(err)
}

#[tokio::test]
async fn pg19_usn_restart_fault_rollback_and_l27_lifecycle() -> Result<(), String> {
    static INST: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    let pg = INST
        .get_or_init(|| TestPg19::start("usn_rst", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let (c, b) = (ctx(), ctx());
    let (mut pub_c, mut pub_b) = (c.clone(), b.clone());
    (pub_c.active_role_id, pub_b.active_role_id) = ("org_admin".into(), "org_admin".into());

    let admin = initialize(pg, &[&c, &b]).await?;
    aifina_store_pg::adapters::tax::migrate(&admin)
        .await
        .map_err(err)?;
    let rel = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
    let (seed_c, sources, hard) = usn_scenario::seed_with_hardening(&c.org_id)?;
    let (seed_b, late_b, bdocs) = usn_scenario::seed_backdated(&b.org_id)?;
    let vc = fixtures::seed_ru_vat_sql(&c.org_id, &rel, true)?;
    let vb = fixtures::seed_ru_vat_sql(&b.org_id, &rel, true)?;
    rep_sql(&admin, format!("{vc}{seed_c}{vb}{seed_b}")).await?;

    let (pool, bus, reads) = open_lic(pg, &[&c, &b]).await?;
    let coa = json!({"profileJcs":COA,"currency":"RUB","effectiveOn":"2024-01-01"});
    for (who, adm, tag) in [(&c, &pub_c, "c"), (&b, &pub_b, "b")] {
        licensed_bus::activate_license(&bus, who, 1).await?;
        call(
            &bus,
            who,
            "coa.profile.bootstrap",
            &format!("{tag}-coa"),
            coa.clone(),
        )
        .await?;
        call(
            &bus,
            adm,
            "tax.install_pack",
            &format!("{tag}-pack"),
            rel.request.clone(),
        )
        .await?;
    }

    // 1. Base scenario + L27 supersession & non-exempt USN_VAT_7 refund.
    usn_scenario::exercise(
        async |x| command(&bus, &c, x).await,
        async |k, v| query(&reads, &c, k, v).await,
        &sources,
    )
    .await?;
    let (u1, u2, ref_ev) = usn_scenario::exercise_l27_refund(
        async |x| command(&bus, &c, x).await,
        async |k, v| query(&reads, &c, k, v).await,
        &hard,
    )
    .await?;
    let oc = c.org_id.as_str();
    let sup: (Option<String>, Option<String>) = sqlx::query_as(Q_SUP)
        .bind(oc)
        .bind(&u1)
        .fetch_one(&admin)
        .await
        .map_err(err)?;
    assert_eq!(
        (sup.0.as_deref(), sup.1.as_deref()),
        (Some("2026-03-01"), Some(u2.as_str()))
    );

    // 2. Fault/rollback after ru_usn_lot_event -> rollback -> retry -> 409 conflict.
    let fs = &hard.docs[4];
    let p_fs = json!({"filingUnitId":u1,"sourceDocId":fs.doc});
    let (ev_f, _) = call(&bus, &c, "tax.commit", "flt-ev", p_fs).await?;
    let (rev0, s0) = (
        q2(&admin, Q_REV, oc, hard.root.as_str()).await?,
        q1(&admin, Q_SEALS, oc).await?,
    );
    raw(&admin, usn_scenario::fault_sql(true, false)).await?;
    let fb = json!({"filingUnitId":u1,"sourceEntryId":fs.entry,"sourceLineId":fs.line,"taxEventId":ev_f});
    assert!(
        call(&bus, &c, "tax.usn.record_lot_event", "flt-r", fb.clone())
            .await
            .is_err()
    );
    assert_eq!(q2(&admin, Q_REV, oc, hard.root.as_str()).await?, rev0);
    assert_eq!(q2(&admin, Q_PART, oc, fs.line.as_str()).await?, 0);
    raw(&admin, usn_scenario::fault_sql(true, true)).await?;
    call(&bus, &c, "tax.usn.record_lot_event", "flt-r", fb).await?;
    let cf = json!({"filingUnitId":u1,"sourceEntryId":fs.entry,"sourceLineId":sources[1].line,"taxEventId":ev_f});
    assert!(
        call(&bus, &c, "tax.usn.record_lot_event", "flt-r", cf)
            .await
            .is_err()
    );
    assert_eq!(q1(&admin, Q_SEALS, oc).await?, s0);

    // 3. Multi-period (2026-Q2) + 12Q/4Q lock exit + OSNO loss & idempotent outbox.
    ten_raw(&admin, &c, usn_scenario::q2_exit_prep_sql(&c.org_id, &u2)).await?;
    let osno_ev = usn_scenario::exercise_l27_exit_and_osno(
        async |x| command(&bus, &c, x).await,
        async |k, v| query(&reads, &c, k, v).await,
        &u1,
        &hard,
    )
    .await?;
    let ob: Vec<String> = sqlx::query_scalar(Q_OB)
        .bind(oc)
        .fetch_all(&admin)
        .await
        .map_err(err)?;
    assert_eq!(ob.len(), 1);
    usn_scenario::assert_catchup_outbox(&ob[0], &osno_ev)?;

    // 4. Backdated reassessment on org b.
    let (bu, be1) =
        usn_scenario::backdated_start(async |x| command(&bus, &b, x).await, &bdocs).await?;
    rep_sql(&admin, late_b).await?;
    usn_scenario::backdated_finish(
        async |x| command(&bus, &b, x).await,
        async |k, v| query(&reads, &b, k, v).await,
        &bu,
        &bdocs,
    )
    .await?;
    assert_eq!(q2(&admin, Q_PROP, b.org_id.as_str(), &be1).await?, 1);

    // 5. Pack overlay history invariance + full host restart parity.
    let pre = usn_scenario::snap_jcs(async |k, v| query(&reads, &c, k, v).await, &u1).await?;
    let ov = format!(
        "INSERT INTO tax_pack_install(id,tenant_id,org_id,jurisdiction_id,pack_code,semver,content_sha256,signature_ed25519,status,installed_at_ms,activated_at_ms,package_id,manifest_jcs,pack_data_jcs,module_bytes,pack_bytes,trust_state_jcs) SELECT '{}',tenant_id,org_id,jurisdiction_id,'pack.ru.vat.2026.77','2026.10.0','{}',signature_ed25519,'ACTIVE',installed_at_ms+1000,activated_at_ms+1000,package_id,manifest_jcs,pack_data_jcs,module_bytes,pack_bytes,trust_state_jcs FROM tax_pack_install WHERE org_id='{oc}' AND pack_code='pack.ru.vat.2026' LIMIT 1;",
        TaxId::generate(),
        "a".repeat(64)
    );
    ten_raw(&admin, &c, ov).await?;
    drop((bus, reads));
    pool.close().await;

    let (pool2, bus2, reads2) = open_lic(pg, &[&c, &b]).await?;
    let p_r = json!({"filingUnitId":u1,"sourceDocId":hard.docs[0].doc});
    assert_eq!(
        call(&bus2, &c, "tax.commit", "l27-ref-ok", p_r).await?,
        (ref_ev, true)
    );
    assert_eq!(
        usn_scenario::snap_jcs(async |k, v| query(&reads2, &c, k, v).await, &u1).await?,
        pre
    );
    drop((bus2, reads2));
    pool2.close().await;
    admin.close().await;
    Ok(())
}
