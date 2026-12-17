//! PG19 USN production host restart, fault/rollback, real pack overlay history, and L27 E2E.
#![forbid(unsafe_code)]
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_core::TenantCtx;
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{metadata_database as database, *};
use aifina_testkit::{
    TestPg19, document_scenario::Call, usn_scenario as sc, vat_scenario::fixtures,
};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::{error::Error, sync::OnceLock};

#[path = "support/journal_host.rs"]
mod journal_host;
use journal_host::{command, ctx, initialize, open, placement, query};
use pg_session::client::license as licensed_bus;
type Res<T = ()> = Result<T, Box<dyn Error>>;
const DB: &str = "usn_pg_restart";
const COA: &str = include_str!("../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
const LOT: &str = "tax.usn.record_lot_event";
type Lic = (PgPool, pg_session::SessionBus, PgSemanticQuery);
async fn open_lic(pg: &TestPg19, cs: &[&TenantCtx]) -> Res<Lic> {
    let (p, b, r) = open(pg, cs).await?;
    let lb = pg_session::SessionBus::new(b, placement(&p, cs))?;
    Ok((p, lb, r))
}
async fn go(
    b: &crate::pg_session::SessionBus,
    c: &TenantCtx,
    k: &'static str,
    id: &str,
    p: Value,
) -> Res<(String, bool)> {
    Ok(command(b, c, Call::new(k, id, p)).await?)
}
async fn qi(p: &PgPool, key: &str, a: &str, b: Option<&str>) -> Res<i64> {
    let q = sqlx::query_scalar(AssertSqlSafe(sc::sql_tpl(key)?)).bind(a);
    Ok(match b {
        Some(v) => q.bind(v).fetch_one(p).await?,
        None => q.fetch_one(p).await?,
    })
}
async fn raw(p: &PgPool, s: String, rep: bool) -> Res {
    let mut tx = p.begin().await?;
    let pre = if rep {
        "SET LOCAL session_replication_role = replica;"
    } else {
        ""
    };
    let q = AssertSqlSafe(format!("{pre}{s}"));
    sqlx::raw_sql(q).execute(&mut *tx).await?;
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
    let st = || TestPg19::start("usn_rst", DB, "metadata_admin");
    let pg = PG.get_or_init(st).as_ref().map_err(Clone::clone)?;
    let (c, b) = (ctx(), ctx());
    let (mut pub_c, mut pub_b) = (c.clone(), b.clone());
    (pub_c.active_role_id, pub_b.active_role_id) = ("org_admin".into(), "org_admin".into());
    let admin = initialize(pg, &[&c, &b]).await?;
    aifina_store_pg::adapters::tax::migrate(&admin).await?;
    let now = jiff::Timestamp::now().as_second();
    let rel = fixtures::build_ru_vat_release(now)?;
    let rel2 = sc::build_ru_vat_later_pack(now)?;
    let (seed_c, sources, hard) = sc::seed_with_hardening(&c.org_id)?;
    let (seed_b, late_b, bdocs) = sc::seed_backdated(&b.org_id)?;
    let pkg2 = sc::regc_package_sql(&rel2)?;
    let vc = fixtures::seed_ru_vat_sql(&c.org_id, &rel, true)?;
    let vb = fixtures::seed_ru_vat_sql(&b.org_id, &rel, true)?;
    raw(&admin, format!("{vc}{pkg2}{seed_c}{vb}{seed_b}"), true).await?;
    let (pool, bus, reads) = open_lic(pg, &[&c, &b]).await?;
    let coa = json!({"profileJcs":COA,"currency":"RUB","effectiveOn":"2024-01-01"});
    for (t, u, pu) in [("c", &c, &pub_c), ("b", &b, &pub_b)] {
        licensed_bus::activate_license(&bus, u, 1).await?;
        let (kc, kp) = (format!("{t}-c"), format!("{t}-p"));
        go(&bus, u, "coa.profile.bootstrap", &kc, coa.clone()).await?;
        go(&bus, pu, "tax.install_pack", &kp, rel.request.clone()).await?;
    }
    let mut rc = runner!(bus, reads, c);
    sc::exercise(&mut rc.0, &mut rc.1, &sources).await?;
    let (u1, u2, ref_ev) = rc.l27_refund(&hard).await?;
    let (oc, rt) = (c.org_id.as_str(), hard.root.as_str());
    let qs = AssertSqlSafe(sc::sql_tpl("sup_pg")?);
    let q = sqlx::query_as::<_, (Option<String>, Option<String>)>(qs)
        .bind(oc)
        .bind(&u1);
    let sup = q.fetch_one(&admin).await?;
    assert_eq!(sup.0.as_deref(), Some("2026-03-01"));
    assert_eq!(sup.1.as_deref(), Some(u2.as_str()));
    let fs = &hard.docs[6];
    let cp = sc::commit_payload(&u1, &fs.doc);
    let (ev_f, _) = go(&bus, &c, "tax.commit", "flt-ev", cp).await?;
    let rev0 = qi(&admin, "rev_pg", oc, Some(rt)).await?;
    let s0 = qi(&admin, "seals_pg", oc, None).await?;
    raw(&admin, sc::fault_sql(true, false)?, false).await?;
    let fb = sc::lot_payload(&u1, fs, &ev_f);
    assert!(go(&bus, &c, LOT, "flt-r", fb.clone()).await.is_err());
    assert_eq!(qi(&admin, "rev_pg", oc, Some(rt)).await?, rev0);
    assert_eq!(qi(&admin, "part_pg", oc, Some(fs.line.as_str())).await?, 0);
    raw(&admin, sc::fault_sql(true, true)?, false).await?;
    go(&bus, &c, LOT, "flt-r", fb).await?;
    let cf_p = json!({"filingUnitId":u1,"sourceEntryId":fs.entry,"sourceLineId":sources[1].line,"taxEventId":ev_f});
    let cf_e = CommandEnvelope {
        command_key: LOT.into(),
        idempotency_key: Call::new(LOT, "flt-r", Value::Null).idempotency,
        payload: cf_p,
    };
    let mismatch = bus
        .dispatch(&c, cf_e)
        .await
        .expect_err("conflicting lot payload");
    assert_eq!(
        (mismatch.status, mismatch.code.as_str()),
        (422, "axioma.idempotency.fingerprint_mismatch")
    );
    assert_eq!(qi(&admin, "seals_pg", oc, None).await?, s0);
    let pr = TenantPrologueCtx::from_tenant_ctx(&c, 1, "*", false, false)?;
    let mut tx = TenantTx::begin(&admin, TenantTxPrologue::write(pr)).await?;
    let q2s = AssertSqlSafe(sc::q2_exit_prep_sql(&c.org_id, &u2)?);
    sqlx::raw_sql(q2s).execute(tx.conn()).await?;
    tx.commit().await?;
    let osno_ev = rc.run_seq("seq_l27_exit", &u1, &hard.docs).await?;
    let qob = AssertSqlSafe(sc::sql_tpl("ob_pg")?);
    let ob: Vec<String> = sqlx::query_scalar(qob).bind(oc).fetch_all(&admin).await?;
    assert_eq!(ob.len(), 1);
    sc::assert_catchup_outbox(&ob[0], &osno_ev)?;
    let mut rb = runner!(bus, reads, b);
    let (bu, be1) = rb.backdated_start(&bdocs).await?;
    raw(&admin, late_b, true).await?;
    rb.run_seq("seq_bd_finish", &bu, &bdocs).await?;
    let np = qi(&admin, "prop_pg", b.org_id.as_str(), Some(&be1)).await?;
    assert_eq!(np, 2);
    let pre = rc.snap_jcs(&u1).await?;
    go(&bus, &pub_c, "tax.install_pack", "c-ov", rel2.request).await?;
    assert_eq!(qi(&admin, "ov_pg", oc, None).await?, 1);
    drop((bus, reads));
    pool.close().await;
    let (pool2, bus2, reads2) = open_lic(pg, &[&c, &b]).await?;
    let rcp = sc::commit_payload(&u1, &hard.docs[0].doc);
    let rep = go(&bus2, &c, "tax.commit", "l27-ref7-ok", rcp).await?;
    assert_eq!(rep, (ref_ev, true));
    assert_eq!(runner!(bus2, reads2, c).snap_jcs(&u1).await?, pre);
    drop((bus2, reads2));
    pool2.close().await;
    admin.close().await;
    Ok(())
}
