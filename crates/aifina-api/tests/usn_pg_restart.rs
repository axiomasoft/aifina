//! PG19 USN production host restart, fault/rollback, real pack overlay history, and L27 E2E.
#![forbid(unsafe_code)]
use aifina_core::TenantCtx;
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{
    PgCommandBus, PgPool, PgSemanticQuery, TenantPrologueCtx, TenantTx, TenantTxPrologue,
    metadata_database as database,
};
use aifina_testkit::{
    TestPg19, document_scenario::Call, usn_scenario as sc, vat_scenario::fixtures,
};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::error::Error;
use std::sync::OnceLock;

#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/licensed_bus.rs"]
mod licensed_bus;
use journal_host::{command, ctx, initialize, open, placement, query};

type Res<T = ()> = Result<T, Box<dyn Error>>;
const DB: &str = "usn_pg_restart";
const COA: &str = include_str!("../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
const Q_OV: &str = "SELECT COUNT(*) FROM tax_pack_install i JOIN tax_rule r ON r.org_id=i.org_id AND r.pack_install_id=i.id WHERE i.org_id=$1 AND i.semver='2026.9.2-test.2' AND i.status='ACTIVE' AND r.rule_code='ru.vat.22.h2_overlay' AND r.valid_from='2026-07-01'";
const Q_SUP: &str =
    "SELECT effective_to, superseded_by_id FROM tax_filing_unit WHERE org_id=$1 AND id=$2";
const Q_REV: &str =
    "SELECT lattice_rev FROM ru_usn_kudir_lot_lattice WHERE org_id=$1 AND root_cost_lot_id=$2";
const Q_SEALS: &str = "SELECT COUNT(*) FROM fin_entry_seal WHERE org_id=$1";
const Q_PART: &str = "SELECT COUNT(*) FROM ru_usn_lot_event WHERE org_id=$1 AND source_line_id=$2";
const Q_OB: &str = "SELECT payload_jcs FROM sys_outbox WHERE org_id=$1 AND topic='ru.usn.osno_catchup_isf' AND status='PENDING'";
const Q_PROP: &str = "SELECT COUNT(*) FROM tax_amendment_proposal WHERE org_id=$1 AND event_id=$2";

async fn open_lic(
    pg: &TestPg19,
    cs: &[&TenantCtx],
) -> Res<(PgPool, PgCommandBus, PgSemanticQuery)> {
    let (p, b, r) = open(pg, cs).await?;
    Ok((
        p.clone(),
        licensed_bus::licensed_bus(b, placement(&p, cs))?,
        r,
    ))
}
async fn call(
    b: &PgCommandBus,
    c: &TenantCtx,
    k: &'static str,
    id: &str,
    p: Value,
) -> Res<(String, bool)> {
    Ok(command(b, c, Call::new(k, id, p)).await?)
}
async fn q1(p: &PgPool, sql: &'static str, a: &str) -> Res<i64> {
    Ok(sqlx::query_scalar(sql).bind(a).fetch_one(p).await?)
}
async fn q2(p: &PgPool, sql: &'static str, a: &str, b: &str) -> Res<i64> {
    Ok(sqlx::query_scalar(sql).bind(a).bind(b).fetch_one(p).await?)
}
async fn rep_sql(admin: &PgPool, body: String) -> Res {
    let mut tx = admin.begin().await?;
    let sql = format!("SET LOCAL session_replication_role = replica;{body}");
    sqlx::raw_sql(AssertSqlSafe(sql)).execute(&mut *tx).await?;
    Ok(tx.commit().await?)
}
macro_rules! runner {
    ($b:expr, $r:expr, $c:expr) => {
        sc::UsnRunner(
            async |x: Call| command(&$b, &$c, x).await,
            async |k: &str, v: Value| query(&$r, &$c, k, v).await,
        )
    };
}

#[tokio::test]
async fn pg19_usn_restart_fault_rollback_and_l27_lifecycle() -> Res {
    static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    let pg = PG
        .get_or_init(|| TestPg19::start("usn_rst", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let (c, b) = (ctx(), ctx());
    let (mut pub_c, mut pub_b) = (c.clone(), b.clone());
    (pub_c.active_role_id, pub_b.active_role_id) = ("org_admin".into(), "org_admin".into());
    let admin = initialize(pg, &[&c, &b]).await?;
    aifina_store_pg::adapters::tax::migrate(&admin).await?;
    let now_s = jiff::Timestamp::now().as_second();
    let rel = fixtures::build_ru_vat_release(now_s)?;
    let rel2 = fixtures::build_ru_vat_later_pack(now_s)?;
    let (seed_c, sources, hard) = sc::seed_with_hardening(&c.org_id)?;
    let (seed_b, late_b, bdocs) = sc::seed_backdated(&b.org_id)?;
    let pkg2 = sc::regc_package_sql(&rel2)?;
    let vc = fixtures::seed_ru_vat_sql(&c.org_id, &rel, true)?;
    let vb = fixtures::seed_ru_vat_sql(&b.org_id, &rel, true)?;
    rep_sql(&admin, format!("{vc}{pkg2}{seed_c}{vb}{seed_b}")).await?;

    let (pool, bus, reads) = open_lic(pg, &[&c, &b]).await?;
    let coa = json!({"profileJcs":COA,"currency":"RUB","effectiveOn":"2024-01-01"});
    for (t, u, pu) in [("c", &c, &pub_c), ("b", &b, &pub_b)] {
        licensed_bus::activate_license(&bus, u, 1).await?;
        call(
            &bus,
            u,
            "coa.profile.bootstrap",
            &format!("{t}-c"),
            coa.clone(),
        )
        .await?;
        call(
            &bus,
            pu,
            "tax.install_pack",
            &format!("{t}-p"),
            rel.request.clone(),
        )
        .await?;
    }

    let mut rc = runner!(bus, reads, c);
    sc::exercise(&mut rc.0, &mut rc.1, &sources).await?;
    let (u1, u2, ref_ev) = rc.l27_refund(&hard).await?;
    let oc = c.org_id.as_str();
    let sup: (Option<String>, Option<String>) = sqlx::query_as(Q_SUP)
        .bind(oc)
        .bind(&u1)
        .fetch_one(&admin)
        .await?;
    assert_eq!(
        (sup.0.as_deref(), sup.1.as_deref()),
        (Some("2026-03-01"), Some(u2.as_str()))
    );

    let fs = &hard.docs[6];
    let (ev_f, _) = call(
        &bus,
        &c,
        "tax.commit",
        "flt-ev",
        sc::commit_payload(&u1, &fs.doc),
    )
    .await?;
    let (rev0, s0) = (
        q2(&admin, Q_REV, oc, hard.root.as_str()).await?,
        q1(&admin, Q_SEALS, oc).await?,
    );
    sqlx::raw_sql(AssertSqlSafe(sc::fault_sql(true, false)?))
        .execute(&admin)
        .await?;
    let fb = sc::lot_payload(&u1, fs, &ev_f);
    assert!(
        call(&bus, &c, "tax.usn.record_lot_event", "flt-r", fb.clone())
            .await
            .is_err()
    );
    assert_eq!(q2(&admin, Q_REV, oc, hard.root.as_str()).await?, rev0);
    assert_eq!(q2(&admin, Q_PART, oc, fs.line.as_str()).await?, 0);
    sqlx::raw_sql(AssertSqlSafe(sc::fault_sql(true, true)?))
        .execute(&admin)
        .await?;
    call(&bus, &c, "tax.usn.record_lot_event", "flt-r", fb).await?;
    let cf_p = json!({"filingUnitId":u1,"sourceEntryId":fs.entry,"sourceLineId":sources[1].line,"taxEventId":ev_f});
    let cf = Call::new("tax.usn.record_lot_event", "flt-r", cf_p);
    let cf_e = CommandEnvelope {
        command_key: cf.key.into(),
        idempotency_key: cf.idempotency,
        payload: cf.body,
    };
    assert_eq!(bus.dispatch(&c, cf_e).await.expect_err("409").status, 409);
    assert_eq!(q1(&admin, Q_SEALS, oc).await?, s0);

    let pr = TenantPrologueCtx::from_tenant_ctx(&c, 1, "*", false, false)?;
    let mut tx = TenantTx::begin(&admin, TenantTxPrologue::write(pr)).await?;
    sqlx::raw_sql(AssertSqlSafe(sc::q2_exit_prep_sql(&c.org_id, &u2)))
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    let osno_ev = rc.l27_exit_osno(&u1, &hard).await?;
    let ob: Vec<String> = sqlx::query_scalar(Q_OB).bind(oc).fetch_all(&admin).await?;
    assert_eq!(ob.len(), 1);
    sc::assert_catchup_outbox(&ob[0], &osno_ev)?;

    let mut rb = runner!(bus, reads, b);
    let (bu, be1) = rb.backdated_start(&bdocs).await?;
    rep_sql(&admin, late_b).await?;
    rb.backdated_finish(&bu, &bdocs).await?;
    assert_eq!(q2(&admin, Q_PROP, b.org_id.as_str(), &be1).await?, 2);

    let pre = rc.snap_jcs(&u1).await?;
    call(&bus, &pub_c, "tax.install_pack", "c-ov", rel2.request).await?;
    assert_eq!(q1(&admin, Q_OV, oc).await?, 1);
    drop((bus, reads));
    pool.close().await;

    let (pool2, bus2, reads2) = open_lic(pg, &[&c, &b]).await?;
    let rep = call(
        &bus2,
        &c,
        "tax.commit",
        "l27-ref7-ok",
        sc::commit_payload(&u1, &hard.docs[0].doc),
    )
    .await?;
    assert_eq!(rep, (ref_ev, true));
    assert_eq!(runner!(bus2, reads2, c).snap_jcs(&u1).await?, pre);
    drop((bus2, reads2));
    pool2.close().await;
    admin.close().await;
    Ok(())
}
