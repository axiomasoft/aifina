//! PG19 USN predecessor upgrade, Paired FORCE RLS/WORM negative matrix, and concurrency tests.
#![forbid(unsafe_code)]

use std::sync::{Arc, OnceLock};

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TaxId, TenantCtx, TenantId,
};
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
    ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL, PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, PerOrgTokenBucket,
    PgCommandBus, PgPool, PlacementFreezeState, PlacementRouter, PodRoute, PodTierKind,
    TenantPrologueCtx, TenantTx, TenantTxPrologue, adapters::tax, apply_data_plane_p23_migrations,
};
use aifina_testkit::{TestPg19, tax_history, usn_scenario, vat_scenario::fixtures};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;

pub mod support;
use support::metadata_database as database;

const DB: &str = "usn_matrix";
const COA: &str = include_str!("../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
const Q_RLS: &str = "SELECT relrowsecurity, relforcerowsecurity FROM pg_class WHERE oid=to_regclass('public.' || $1)";
const Q_IDX: &str =
    "SELECT EXISTS(SELECT 1 FROM pg_indexes WHERE schemaname='public' AND indexname=$1)";
const Q_XORG: &str = "INSERT INTO public.ru_usn_kudir_lot_lattice(org_id,id,filing_unit_id,root_cost_lot_id,item_variant_id,currency_code,lattice_rev,expense_category,is_received_in_stock,qty_rec_micro,sold_qty_cum_micro,written_off_qty_micro,cost_net_minor,input_vat_minor,gross_tot_minor,paid_cum_minor,recognized_net_cum_minor,recognized_vat_cum_minor,vat_kudir_mode) VALUES($1,$2,$3,$4,$5,'RUB',1,'GOODS_RESALE',false,0,0,0,0,0,0,0,0,0,'SEPARATE_KUDIR_LINE')";
const Q_REVS: &str =
    "SELECT lattice_rev FROM public.ru_usn_lot_event WHERE org_id=$1 ORDER BY lattice_rev";
const Q_TOT: &str = "SELECT paid_cum_minor, sold_qty_cum_micro FROM public.ru_usn_kudir_lot_lattice WHERE org_id=$1 AND root_cost_lot_id=$2";
const Q_DUP: &str =
    "SELECT COUNT(*) FROM public.ru_usn_lot_event WHERE org_id=$1 AND source_line_id=$2";

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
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
async fn cmd(
    b: &PgCommandBus,
    c: &TenantCtx,
    k: &str,
    id: &str,
    p: Value,
) -> Result<String, String> {
    let e = CommandEnvelope {
        command_key: k.into(),
        idempotency_key: id.into(),
        payload: p,
    };
    let r = b.dispatch(c, e).await.map_err(err)?;
    Ok(r.data["aggregateId"]
        .as_str()
        .unwrap_or(r.cmd_receipt_id.as_str())
        .to_owned())
}
async fn raw(pool: &PgPool, sql: String) -> Result<(), String> {
    sqlx::raw_sql(AssertSqlSafe(sql))
        .execute(pool)
        .await
        .map_err(err)?;
    Ok(())
}
async fn rep_sql(admin: &PgPool, body: String) -> Result<(), String> {
    let mut tx = admin.begin().await.map_err(err)?;
    let sql = format!("SET LOCAL session_replication_role = replica;{body}");
    sqlx::raw_sql(AssertSqlSafe(sql))
        .execute(&mut *tx)
        .await
        .map_err(err)?;
    tx.commit().await.map_err(err)
}
async fn tx_w<'a>(rt: &'a PgPool, c: &TenantCtx) -> Result<TenantTx<'a>, String> {
    let p = TenantPrologueCtx::from_tenant_ctx(c, 1, "*", false, false).map_err(err)?;
    TenantTx::begin(rt, TenantTxPrologue::write(p))
        .await
        .map_err(err)
}
async fn ev(admin: &PgPool) -> Result<(Vec<String>, Vec<String>), String> {
    let a = sqlx::query_scalar(tax_history::EVIDENCE)
        .fetch_all(admin)
        .await
        .map_err(err)?;
    let b = sqlx::query_scalar(fixtures::P41_TAX_EVIDENCE)
        .fetch_all(admin)
        .await
        .map_err(err)?;
    Ok((a, b))
}

#[tokio::test]
async fn pg19_usn_predecessor_upgrade_rls_worm_and_concurrent_lot_revisions() -> Result<(), String>
{
    static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    let pg = INSTANCE
        .get_or_init(|| TestPg19::start("usn_mat", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let admin = PgPool::connect(&pg.dsn(DB, "postgres", "metadata_admin"))
        .await
        .map_err(err)?;

    // 1. Populated predecessor upgrade + idempotency.
    let pre_ddl = format!(
        "{}ALTER ROLE aifina_runtime PASSWORD 'metadata_runtime';{}{}{}{}",
        include_str!("../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"),
        PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
        fixtures::predecessor_p41_schema(true)?.0,
        ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
        ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL,
    );
    raw(&admin, pre_ddl).await?;
    let p41_t = "ten_01J00000000000000000000001";
    database::seed_pg_org_and_accounts(&admin, p41_t, fixtures::P41_ORG_ID, 1, "ACTIVE", false)
        .await?;
    let p41_s = format!(
        "{}{}",
        tax_history::seed(true),
        fixtures::seed_p41_tax_event_history_sql(true)
    );
    rep_sql(&admin, p41_s).await?;
    let pre = ev(&admin).await?;
    assert_eq!((pre.0.len(), pre.1.len()), (2, 1));
    raw(&admin, DATA_PLANE_IDEMPOTENCY_DDL_SQL.to_owned()).await?;
    apply_data_plane_p23_migrations(&admin).await.map_err(err)?;
    tax::migrate(&admin).await.map_err(err)?;
    tax::migrate(&admin).await.map_err(err)?;
    for tbl in [
        "ru_usn_kudir_lot_lattice",
        "ru_usn_lot_event",
        "ru_usn_kudir_entry",
    ] {
        let f: (bool, bool) = sqlx::query_as(Q_RLS)
            .bind(tbl)
            .fetch_one(&admin)
            .await
            .map_err(err)?;
        assert_eq!(f, (true, true));
    }
    let idxs = [
        "ru_usn_lot_root_uq",
        "ru_usn_lot_unit_uq",
        "ru_usn_event_source_uq",
        "ru_usn_event_rev_uq",
        "ru_usn_cash_source_uq",
    ];
    for idx in idxs {
        let ok: bool = sqlx::query_scalar(Q_IDX)
            .bind(idx)
            .fetch_one(&admin)
            .await
            .map_err(err)?;
        assert!(ok, "{idx}");
    }
    assert_eq!(ev(&admin).await?, pre);

    // 2. Seed org_a, org_b, foreign_org + populate USN rows via CommandBus.
    let t_a = TenantId::generate();
    let (c_a, c_b, c_f) = (
        mk_ctx(t_a.clone()),
        mk_ctx(t_a),
        mk_ctx(TenantId::generate()),
    );
    let mut pub_a = c_a.clone();
    pub_a.active_role_id = "org_admin".into();
    for c in [&c_a, &c_b, &c_f] {
        let (t, o) = (c.tenant_id.as_str(), c.org_id.as_str());
        database::seed_pg_org_and_accounts(&admin, t, o, 1, "ACTIVE", false).await?;
    }
    let rel = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
    let (seed_sql, sources, hard) = usn_scenario::seed_with_hardening(&c_a.org_id)?;
    let lic = usn_scenario::pg_license_sql(&c_a.org_id, &c_a.tenant_id)?;
    let vat = fixtures::seed_ru_vat_sql(&c_a.org_id, &rel, true)?;
    rep_sql(&admin, format!("{lic}{vat}{seed_sql}")).await?;

    let rt = PgPool::connect(&pg.dsn(DB, "aifina_runtime", "metadata_runtime"))
        .await
        .map_err(err)?;
    let router = Arc::new(PlacementRouter::new_empty());
    router.register_pod_pools(DB, rt.clone(), rt.clone());
    for c in [&c_a, &c_b, &c_f] {
        let route = PodRoute {
            org_id: c.org_id.to_string(),
            pod_id: DB.into(),
            db_name: DB.into(),
            tier_kind: PodTierKind::DedicatedDb,
            placement_epoch: 1,
            freeze_state: PlacementFreezeState::Active,
            rw_pool: rt.clone(),
            ro_pool: rt.clone(),
        };
        router.seed_l1_route(route);
    }
    let bus = PgCommandBus::new(router, Arc::new(PerOrgTokenBucket::new()));
    let coa = json!({"profileJcs":COA,"currency":"RUB","effectiveOn":"2024-01-01"});
    cmd(&bus, &c_a, "coa.profile.bootstrap", "m-coa", coa).await?;
    cmd(&bus, &pub_a, "tax.install_pack", "m-pack", rel.request).await?;
    let pu = json!({"packCode":"pack.ru.vat.2026","preset":"ru_usn_vat_5","period":"2026-Q1","start":"2026-02-01","end":"2026-03-31"});
    let u = cmd(&bus, &c_a, "tax.provision_filing_unit", "m-unit", pu).await?;
    let p_e1 = json!({"filingUnitId":u,"sourceDocId":sources[1].doc});
    let e1 = cmd(&bus, &c_a, "tax.commit", "m-e1", p_e1).await?;
    let l1 = json!({"filingUnitId":u,"sourceEntryId":sources[1].entry,"sourceLineId":sources[1].line,"taxEventId":e1});
    cmd(&bus, &c_a, "tax.usn.record_lot_event", "m-l1", l1).await?;
    let p_e4 = json!({"filingUnitId":u,"sourceDocId":sources[4].doc});
    cmd(&bus, &c_a, "tax.commit", "m-e4", p_e4).await?;

    // 3. Paired FORCE RLS isolation & WORM negative matrix under axioma_app + 8-GUC.
    let org_s = c_a.org_id.as_str();
    for out in [&c_b, &c_f] {
        let mut t = tx_w(&rt, out).await?;
        for tbl in [
            "ru_usn_kudir_lot_lattice",
            "ru_usn_lot_event",
            "ru_usn_kudir_entry",
        ] {
            let q = AssertSqlSafe(format!("SELECT COUNT(*) FROM public.{tbl}"));
            let n: i64 = sqlx::query_scalar(q)
                .fetch_one(t.conn())
                .await
                .map_err(err)?;
            assert_eq!(n, 0);
        }
        let (i1, i2) = (TaxId::generate(), TaxId::generate());
        let q = sqlx::query(Q_XORG)
            .bind(org_s)
            .bind(i1.as_str())
            .bind(&u)
            .bind(i2.as_str())
            .bind(hard.item.as_str());
        assert!(q.execute(t.conn()).await.is_err());
        t.rollback().await.map_err(err)?;
    }
    for stmt in [
        "UPDATE public.ru_usn_lot_event SET delta_paid_minor = 1",
        "DELETE FROM public.ru_usn_lot_event",
        "UPDATE public.ru_usn_kudir_entry SET income_gr4_minor = 1",
        "DELETE FROM public.ru_usn_kudir_entry",
    ] {
        let mut t = tx_w(&rt, &c_a).await?;
        let r = sqlx::query(AssertSqlSafe(stmt.to_owned()))
            .execute(t.conn())
            .await;
        assert!(r.is_err());
        t.rollback().await.map_err(err)?;
    }
    let mut dt = tx_w(&rt, &c_a).await?;
    let qd = sqlx::query("DELETE FROM public.ru_usn_kudir_lot_lattice");
    assert_eq!(qd.execute(dt.conn()).await.map_err(err)?.rows_affected(), 0);
    dt.rollback().await.map_err(err)?;

    // 4. Concurrent same-lot events & duplicate natural key.
    let (xp, xs) = (&hard.docs[5], &hard.docs[6]);
    let ep = cmd(
        &bus,
        &c_a,
        "tax.commit",
        "c-ep",
        json!({"filingUnitId":u,"sourceDocId":xp.doc}),
    )
    .await?;
    let es = cmd(
        &bus,
        &c_a,
        "tax.commit",
        "c-es",
        json!({"filingUnitId":u,"sourceDocId":xs.doc}),
    )
    .await?;
    let pp =
        json!({"filingUnitId":u,"sourceEntryId":xp.entry,"sourceLineId":xp.line,"taxEventId":ep});
    let ps =
        json!({"filingUnitId":u,"sourceEntryId":xs.entry,"sourceLineId":xs.line,"taxEventId":es});
    let (r1, r2) = tokio::try_join!(
        cmd(&bus, &c_a, "tax.usn.record_lot_event", "c-lp", pp),
        cmd(&bus, &c_a, "tax.usn.record_lot_event", "c-ls", ps),
    )?;
    assert_ne!(r1, r2);
    let revs: Vec<i64> = sqlx::query_scalar(Q_REVS)
        .bind(org_s)
        .fetch_all(&admin)
        .await
        .map_err(err)?;
    assert_eq!(revs, vec![1, 2, 3]);
    let tot: (i64, i64) = sqlx::query_as(Q_TOT)
        .bind(org_s)
        .bind(hard.root.as_str())
        .fetch_one(&admin)
        .await
        .map_err(err)?;
    assert_eq!(tot, (6_100_000, 500_000));

    let p_ed = json!({"filingUnitId":u,"sourceDocId":sources[2].doc});
    let ed = cmd(&bus, &c_a, "tax.commit", "c-ed", p_ed).await?;
    let dup = json!({"filingUnitId":u,"sourceEntryId":sources[2].entry,"sourceLineId":sources[2].line,"taxEventId":ed});
    let (d1, d2) = tokio::join!(
        cmd(&bus, &c_a, "tax.usn.record_lot_event", "c-da", dup.clone()),
        cmd(&bus, &c_a, "tax.usn.record_lot_event", "c-db", dup)
    );
    assert!(d1.is_ok() || d2.is_ok());
    let n: i64 = sqlx::query_scalar(Q_DUP)
        .bind(org_s)
        .bind(sources[2].line.as_str())
        .fetch_one(&admin)
        .await
        .map_err(err)?;
    assert_eq!(n, 1);
    rt.close().await;
    admin.close().await;
    Ok(())
}
