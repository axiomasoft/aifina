//! PG19 USN predecessor upgrade, Paired FORCE RLS/WORM negative matrix, and concurrency tests.
#![forbid(unsafe_code)]
use aifina_core::*;
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
    ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL, PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, PerOrgTokenBucket,
    PgCommandBus, PgPool, PlacementFreezeState, PlacementRouter, PodRoute, PodTierKind,
    TenantPrologueCtx, TenantTx, TenantTxPrologue, adapters::tax, apply_data_plane_p23_migrations,
};
use aifina_testkit::{tax_history, usn_scenario as sc, vat_scenario::fixtures};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::error::Error;
use std::sync::Arc;

#[path = "support/pg_databases.rs"]
mod pg_databases;
pub mod support;
use support::metadata_database as db;

type Res<T = ()> = Result<T, Box<dyn Error>>;
const DB: &str = "usn_matrix";
const COA: &str = include_str!("../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
const Q_XORG: &str = "INSERT INTO public.ru_usn_kudir_lot_lattice(org_id,id,filing_unit_id,root_cost_lot_id,item_variant_id,currency_code,lattice_rev,expense_category,is_received_in_stock,qty_rec_micro,sold_qty_cum_micro,written_off_qty_micro,cost_net_minor,input_vat_minor,gross_tot_minor,paid_cum_minor,recognized_net_cum_minor,recognized_vat_cum_minor,vat_kudir_mode) VALUES($1,$2,$3,$4,$5,'RUB',1,'GOODS_RESALE',false,0,0,0,0,0,0,0,0,0,'SEPARATE_KUDIR_LINE')";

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
    }
}
async fn cmd(b: &PgCommandBus, c: &TenantCtx, k: &str, id: &str, p: Value) -> Res<String> {
    let e = CommandEnvelope {
        command_key: k.into(),
        idempotency_key: id.into(),
        payload: p,
    };
    let r = b.dispatch(c, e).await.map_err(|e| e.to_string())?;
    Ok(r.data["aggregateId"]
        .as_str()
        .unwrap_or(r.cmd_receipt_id.as_str())
        .into())
}
async fn rep(admin: &PgPool, body: String) -> Res {
    let mut tx = admin.begin().await?;
    let s = format!("SET LOCAL session_replication_role = replica;{body}");
    sqlx::raw_sql(AssertSqlSafe(s)).execute(&mut *tx).await?;
    Ok(tx.commit().await?)
}
async fn tx_w<'a>(rt: &'a PgPool, c: &TenantCtx) -> Res<TenantTx<'a>> {
    let p = TenantPrologueCtx::from_tenant_ctx(c, 1, "*", false, false)?;
    Ok(TenantTx::begin(rt, TenantTxPrologue::write(p)).await?)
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
    sqlx::raw_sql(AssertSqlSafe(ddl)).execute(&admin).await?;
    let t0 = "ten_01J00000000000000000000001";
    db::seed_pg_org_and_accounts(&admin, t0, fixtures::P41_ORG_ID, 1, "ACTIVE", false).await?;
    let h0 = format!(
        "{}{}",
        tax_history::seed(true),
        fixtures::seed_p41_tax_event_history_sql(true)
    );
    rep(&admin, h0).await?;
    let pre = ev(&admin).await?;
    assert_eq!((pre.0.len(), pre.1.len()), (2, 1));
    sqlx::raw_sql(AssertSqlSafe(DATA_PLANE_IDEMPOTENCY_DDL_SQL))
        .execute(&admin)
        .await?;
    apply_data_plane_p23_migrations(&admin).await?;
    tax::migrate(&admin).await?;
    tax::migrate(&admin).await?;
    let qrls = "SELECT relrowsecurity, relforcerowsecurity FROM pg_class WHERE oid=to_regclass('public.' || $1)";
    let tbls = [
        "ru_usn_kudir_lot_lattice",
        "ru_usn_lot_event",
        "ru_usn_kudir_entry",
    ];
    for t in tbls {
        let f: (bool, bool) = sqlx::query_as(qrls).bind(t).fetch_one(&admin).await?;
        assert_eq!(f, (true, true));
    }
    let qidx = "SELECT EXISTS(SELECT 1 FROM pg_indexes WHERE schemaname='public' AND indexname=$1)";
    for i in [
        "ru_usn_lot_root_uq",
        "ru_usn_lot_unit_uq",
        "ru_usn_event_source_uq",
        "ru_usn_event_rev_uq",
        "ru_usn_cash_source_uq",
    ] {
        assert!(
            sqlx::query_scalar::<_, bool>(qidx)
                .bind(i)
                .fetch_one(&admin)
                .await?,
            "{i}"
        );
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
    let lic = sc::pg_license_sql(&c_a.org_id, &c_a.tenant_id)?;
    let vat = fixtures::seed_ru_vat_sql(&c_a.org_id, &rel, true)?;
    rep(&admin, format!("{lic}{vat}{seed_sql}")).await?;

    let bus = PgCommandBus::new(router, Arc::new(PerOrgTokenBucket::new()));
    let coa = json!({"profileJcs":COA,"currency":"RUB","effectiveOn":"2024-01-01"});
    cmd(&bus, &c_a, "coa.profile.bootstrap", "m-coa", coa).await?;
    cmd(&bus, &pub_a, "tax.install_pack", "m-pack", rel.request).await?;
    let pu = json!({"packCode":"pack.ru.vat.2026","preset":"ru_usn_vat_5","period":"2026-Q1","start":"2026-02-01","end":"2026-03-31"});
    let u = cmd(&bus, &c_a, "tax.provision_filing_unit", "m-unit", pu).await?;
    let e1 = cmd(
        &bus,
        &c_a,
        "tax.commit",
        "m-e1",
        sc::commit_payload(&u, &sources[1].doc),
    )
    .await?;
    cmd(
        &bus,
        &c_a,
        "tax.usn.record_lot_event",
        "m-l1",
        sc::lot_payload(&u, &sources[1], &e1),
    )
    .await?;
    cmd(
        &bus,
        &c_a,
        "tax.commit",
        "m-e4",
        sc::commit_payload(&u, &sources[4].doc),
    )
    .await?;

    let org_s = c_a.org_id.as_str();
    for out in [&c_b, &c_f] {
        let mut t = tx_w(&rt, out).await?;
        for tbl in tbls {
            let q = AssertSqlSafe(format!("SELECT COUNT(*) FROM public.{tbl}"));
            assert_eq!(
                sqlx::query_scalar::<_, i64>(q).fetch_one(t.conn()).await?,
                0
            );
        }
        let (i1, i2) = (TaxId::generate(), TaxId::generate());
        let q = sqlx::query(Q_XORG).bind(org_s).bind(i1.as_str()).bind(&u);
        assert!(
            q.bind(i2.as_str())
                .bind(hard.item.as_str())
                .execute(t.conn())
                .await
                .is_err()
        );
        t.rollback().await?;
    }
    for stmt in [
        "UPDATE public.ru_usn_lot_event SET delta_paid_minor = 1",
        "DELETE FROM public.ru_usn_lot_event",
        "UPDATE public.ru_usn_kudir_entry SET income_gr4_minor = 1",
        "DELETE FROM public.ru_usn_kudir_entry",
    ] {
        let mut t = tx_w(&rt, &c_a).await?;
        assert!(sqlx::query(stmt).execute(t.conn()).await.is_err());
        t.rollback().await?;
    }
    let mut dt = tx_w(&rt, &c_a).await?;
    let del = sqlx::query("DELETE FROM public.ru_usn_kudir_lot_lattice")
        .execute(dt.conn())
        .await?;
    assert_eq!(del.rows_affected(), 0);
    dt.rollback().await?;

    let (xp, xs) = (&hard.docs[7], &hard.docs[8]);
    let ep = cmd(
        &bus,
        &c_a,
        "tax.commit",
        "c-ep",
        sc::commit_payload(&u, &xp.doc),
    )
    .await?;
    let es = cmd(
        &bus,
        &c_a,
        "tax.commit",
        "c-es",
        sc::commit_payload(&u, &xs.doc),
    )
    .await?;
    let (r1, r2) = tokio::try_join!(
        cmd(
            &bus,
            &c_a,
            "tax.usn.record_lot_event",
            "c-lp",
            sc::lot_payload(&u, xp, &ep)
        ),
        cmd(
            &bus,
            &c_a,
            "tax.usn.record_lot_event",
            "c-ls",
            sc::lot_payload(&u, xs, &es)
        ),
    )?;
    assert_ne!(r1, r2);
    let qrev =
        "SELECT lattice_rev FROM public.ru_usn_lot_event WHERE org_id=$1 ORDER BY lattice_rev";
    let revs: Vec<i64> = sqlx::query_scalar(qrev)
        .bind(org_s)
        .fetch_all(&admin)
        .await?;
    assert_eq!(revs, vec![1, 2, 3]);
    let qtot = "SELECT paid_cum_minor, sold_qty_cum_micro FROM public.ru_usn_kudir_lot_lattice WHERE org_id=$1 AND root_cost_lot_id=$2";
    let tot: (i64, i64) = sqlx::query_as(qtot)
        .bind(org_s)
        .bind(hard.root.as_str())
        .fetch_one(&admin)
        .await?;
    assert_eq!(tot, (6_100_000, 500_000));

    let ed = cmd(
        &bus,
        &c_a,
        "tax.commit",
        "c-ed",
        sc::commit_payload(&u, &sources[2].doc),
    )
    .await?;
    let dup = sc::lot_payload(&u, &sources[2], &ed);
    let (d1, d2) = tokio::join!(
        cmd(&bus, &c_a, "tax.usn.record_lot_event", "c-da", dup.clone()),
        cmd(&bus, &c_a, "tax.usn.record_lot_event", "c-db", dup),
    );
    assert!(d1.is_ok() || d2.is_ok());
    let qdup = "SELECT COUNT(*) FROM public.ru_usn_lot_event WHERE org_id=$1 AND source_line_id=$2";
    let n: i64 = sqlx::query_scalar(qdup)
        .bind(org_s)
        .bind(sources[2].line.as_str())
        .fetch_one(&admin)
        .await?;
    assert_eq!(n, 1);
    rt.close().await;
    admin.close().await;
    Ok(())
}
