//! PG19 USN predecessor upgrade, Paired FORCE RLS/WORM negative matrix, and concurrency tests.
#![forbid(unsafe_code)]
use aifina_core::*;
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{adapters::tax, *};
use aifina_testkit::{tax_history, usn_scenario as sc, vat_scenario::fixtures};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::{error::Error, sync::Arc};

#[path = "support/pg_databases.rs"]
mod pg_databases;
pub mod support;
use support::metadata_database as db;
type Res<T = ()> = Result<T, Box<dyn Error>>;
const DB: &str = "usn_matrix";
const COA: &str = include_str!("../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
const LOT: &str = "tax.usn.record_lot_event";
fn mk_ctx(tenant_id: TenantId) -> TenantCtx {
    TenantCtx {
        org_id: OrgId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        tenant_id,
        session_id: SessionId::generate(),
        active_role_id: "chief_accountant".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}
async fn cmd(b: &impl CommandBus, c: &TenantCtx, k: &str, id: &str, p: Value) -> Res<String> {
    let e = CommandEnvelope {
        command_key: k.into(),
        idempotency_key: id.into(),
        payload: p,
    };
    let r = b.dispatch(c, e).await.map_err(|e| e.to_string())?;
    let a = r.data["aggregateId"]
        .as_str()
        .unwrap_or(r.cmd_receipt_id.as_str());
    Ok(a.into())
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
async fn tx_w<'a>(rt: &'a PgPool, c: &TenantCtx) -> Res<TenantTx<'a>> {
    let p = TenantPrologueCtx::from_tenant_ctx(c, 1, "*", false, false)?;
    Ok(TenantTx::begin(rt, TenantTxPrologue::write(p)).await?)
}
async fn qi2(p: &PgPool, k: &str, a: &str, b: &str) -> Res<i64> {
    let q = sqlx::query_scalar(AssertSqlSafe(sc::sql_tpl(k)?))
        .bind(a)
        .bind(b);
    Ok(q.fetch_one(p).await?)
}
async fn ev(p: &PgPool) -> Res<(Vec<String>, Vec<String>)> {
    let a = sqlx::query_scalar(tax_history::EVIDENCE)
        .fetch_all(p)
        .await?;
    let b = sqlx::query_scalar(fixtures::P41_TAX_EVIDENCE)
        .fetch_all(p)
        .await?;
    Ok((a, b))
}
#[tokio::test]
async fn pg19_usn_predecessor_upgrade_rls_worm_and_concurrent_lot_revisions() -> Res {
    let dbs = pg_databases::TestDatabases::create("usn_mat", DB, None, async |_| Ok(())).await?;
    let admin = dbs.superuser(dbs.src_db).await?;
    let ps = fixtures::predecessor_p41_schema(true)?.0;
    let ddl = format!(
        "{PG19_8GUC_AND_PAIRED_RLS_DDL_SQL}{ps}{ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL}{ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL}"
    );
    raw(&admin, ddl, false).await?;
    let t0 = "ten_01J00000000000000000000001";
    db::seed_pg_org_and_accounts(&admin, t0, fixtures::P41_ORG_ID, 1, "ACTIVE", false).await?;
    let h1 = tax_history::seed(true);
    let h2 = fixtures::seed_p41_tax_event_history_sql(true);
    raw(&admin, format!("{h1}{h2}"), true).await?;
    let pre = ev(&admin).await?;
    assert_eq!((pre.0.len(), pre.1.len()), (2, 1));
    raw(&admin, DATA_PLANE_IDEMPOTENCY_DDL_SQL.into(), false).await?;
    apply_data_plane_p23_migrations(&admin).await?;
    tax::migrate(&admin).await?;
    tax::migrate(&admin).await?;
    let tbls = sc::list("usn_tables")?;
    let (qrls, qidx) = (sc::sql_tpl("rls_pg")?, sc::sql_tpl("idx_pg")?);
    for t in &tbls {
        let q = sqlx::query_as::<_, (bool, bool)>(AssertSqlSafe(qrls.as_str())).bind(t);
        assert_eq!(q.fetch_one(&admin).await?, (true, true));
    }
    for i in sc::list("usn_indexes")? {
        let q = sqlx::query_scalar::<_, bool>(AssertSqlSafe(qidx.as_str())).bind(&i);
        assert!(q.fetch_one(&admin).await?, "{i}");
    }
    assert_eq!(ev(&admin).await?, pre);
    let t_a = TenantId::generate();
    let (c_a, c_b, c_f) = (
        mk_ctx(t_a.clone()),
        mk_ctx(t_a),
        mk_ctx(TenantId::generate()),
    );
    let mut pub_a = c_a.clone();
    pub_a.active_role_id = "org_admin".into();
    let rt = PgPool::connect(&dbs.dsn(DB, "aifina_runtime", "aifina_rt_pw")).await?;
    let router = Arc::new(PlacementRouter::new_empty());
    router.register_pod_pools(DB, rt.clone(), rt.clone());
    for c in [&c_a, &c_b, &c_f] {
        let (t, o) = (c.tenant_id.as_str(), c.org_id.as_str());
        db::seed_pg_org_and_accounts(&admin, t, o, 1, "ACTIVE", false).await?;
        router.seed_l1_route(PodRoute {
            org_id: o.into(),
            pod_id: DB.into(),
            db_name: DB.into(),
            tier_kind: PodTierKind::DedicatedDb,
            placement_epoch: 1,
            freeze_state: PlacementFreezeState::Active,
            rw_pool: rt.clone(),
            ro_pool: rt.clone(),
        });
    }
    let rel = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
    let (seed_sql, sources, hard) = sc::seed_with_hardening(&c_a.org_id)?;
    let vat = fixtures::seed_ru_vat_sql(&c_a.org_id, &rel, true)?;
    raw(&admin, format!("{vat}{seed_sql}"), true).await?;
    let bus = seated_bus::SeatedBus::open(router, &c_a, true).await?;
    let run = |id, k, p| cmd(&bus, &c_a, k, id, p);
    let coa = json!({"profileJcs":COA,"currency":"RUB","effectiveOn":"2024-01-01"});
    run("m-coa", "coa.profile.bootstrap", coa).await?;
    cmd(&bus, &pub_a, "tax.install_pack", "m-pack", rel.request).await?;
    let pu = json!({"packCode":"pack.ru.vat.2026","preset":"ru_usn_vat_5","period":"2026-Q1","start":"2026-02-01","end":"2026-03-31"});
    let u = run("m-unit", "tax.provision_filing_unit", pu).await?;
    let cm = |id, d| cmd(&bus, &c_a, "tax.commit", id, sc::commit_payload(&u, d));
    let lt = |id, s, e| cmd(&bus, &c_a, LOT, id, sc::lot_payload(&u, s, e));
    let e1 = cm("m-e1", &sources[1].doc).await?;
    lt("m-l1", &sources[1], &e1).await?;
    cm("m-e4", &sources[4].doc).await?;
    let (org_s, xorg) = (c_a.org_id.as_str(), sc::sql_tpl("xorg")?);
    for out in [&c_b, &c_f] {
        let mut t = tx_w(&rt, out).await?;
        for tbl in &tbls {
            let q = AssertSqlSafe(format!("SELECT COUNT(*) FROM public.{tbl}"));
            let n: i64 = sqlx::query_scalar(q).fetch_one(t.conn()).await?;
            assert_eq!(n, 0);
        }
        let (i1, i2) = (TaxId::generate(), TaxId::generate());
        let q = sqlx::query(AssertSqlSafe(xorg.as_str()))
            .bind(org_s)
            .bind(i1.as_str());
        let q = q.bind(&u).bind(i2.as_str()).bind(hard.item.as_str());
        assert!(q.execute(t.conn()).await.is_err());
        t.rollback().await?;
    }
    for stmt in sc::list("worm_sql")? {
        let mut t = tx_w(&rt, &c_a).await?;
        let r = sqlx::query(AssertSqlSafe(stmt.as_str()))
            .execute(t.conn())
            .await;
        assert!(r.is_err());
        t.rollback().await?;
    }
    let mut dt = tx_w(&rt, &c_a).await?;
    let qd = "DELETE FROM public.ru_usn_kudir_lot_lattice";
    assert_eq!(sqlx::query(qd).execute(dt.conn()).await?.rows_affected(), 0);
    dt.rollback().await?;
    let (xp, xs) = (&hard.docs[7], &hard.docs[8]);
    let (ep, es) = (cm("c-ep", &xp.doc).await?, cm("c-es", &xs.doc).await?);
    let (r1, r2) = tokio::try_join!(lt("c-lp", xp, &ep), lt("c-ls", xs, &es))?;
    assert_ne!(r1, r2);
    let qr = AssertSqlSafe(sc::sql_tpl("revs_pg")?);
    let revs: Vec<i64> = sqlx::query_scalar(qr).bind(org_s).fetch_all(&admin).await?;
    let qt = AssertSqlSafe(sc::sql_tpl("tot_pg")?);
    let q = sqlx::query_as::<_, (i64, i64)>(qt)
        .bind(org_s)
        .bind(hard.root.as_str());
    let tot = q.fetch_one(&admin).await?;
    assert_eq!((revs, tot), (vec![1, 2, 3], (6_100_000, 500_000)));
    let ed = cm("c-ed", &sources[2].doc).await?;
    let ln = sources[2].line.as_str();
    assert_eq!(qi2(&admin, "part_pg", org_s, ln).await?, 0);
    let (d1, d2) = tokio::join!(lt("c-da", &sources[2], &ed), lt("c-db", &sources[2], &ed));
    assert!(d1.is_ok() || d2.is_ok());
    let n = qi2(&admin, "part_pg", org_s, ln).await?;
    let rev = qi2(&admin, "rev_pg", org_s, hard.root.as_str()).await?;
    assert_eq!((n, rev), (1, 4));
    rt.close().await;
    admin.close().await;
    Ok(())
}

#[path = "../../aifina-api/tests/support/journal_command.rs"]
mod journal_host;
#[path = "../../aifina-api/tests/support/licensed_bus.rs"]
mod licensed_bus;
#[path = "../../aifina-api/tests/support/seated_bus.rs"]
mod seated_bus;
