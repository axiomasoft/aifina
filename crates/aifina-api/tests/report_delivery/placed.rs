//! Exercise the production placement adapter with a disk pod and no container.
use super::*;
use aifina_core::{CommandReceiptId, OrgId, TenantId};
use aifina_store_pg::{
    PgPool, PgSemanticQuery, PlacementFreezeState, PlacementRouter, PodRoute, PodTierKind,
};
use aifina_store_sqlite::adapters::{apply_data_plane_migrations, journal};
use aifina_testkit::{
    journal_compaction_scenario::{OWNER, post as posting},
    journal_fixture::cash_and_receivable_accounts,
    report_delivery_scenario::{card, verify},
};

#[tokio::test]
async fn placed_journal_and_export() -> Check {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("report.db");
    let owner = TenantCtx {
        org_id: OrgId::parse(OWNER)?,
        tenant_id: TenantId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "chief_accountant".into(),
        correlation_id: CommandReceiptId::generate(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: "*".into(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let peers = [
        TenantCtx {
            org_id: OrgId::generate(),
            ..owner.clone()
        },
        TenantCtx {
            org_id: OrgId::generate(),
            tenant_id: TenantId::generate(),
            ..owner.clone()
        },
    ];
    let all = [&owner, &peers[0], &peers[1]];
    let db = rusqlite::Connection::open(&path)?;
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; BEGIN IMMEDIATE")?;
    apply_data_plane_migrations(&db)?;
    for c in all {
        db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Company','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}')",[c.org_id.as_str(),c.tenant_id.as_str()])?;
        db.execute_batch(&cash_and_receivable_accounts(c.org_id.as_str(), "USD"))?;
        let posts: &[i64] = if c.org_id == owner.org_id {
            &[1, 2]
        } else {
            &[3]
        };
        for n in posts {
            let call = posting(*n);
            journal::dispatch(
                &db,
                &TenantCtx {
                    correlation_id: CommandReceiptId::generate(),
                    ..c.clone()
                },
                call.key,
                &call.body,
                &call.idempotency,
                1_780_000_000_000,
            )?
            .ok_or("fixture post")?;
        }
    }
    db.execute_batch("COMMIT")?;
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    drop(db);
    for _ in 0..2 {
        let pool = PgPool::connect_lazy("postgres://unused@localhost/unused")?;
        let router = Arc::new(PlacementRouter::new_empty());
        router.register_sqlite_pod("local", path.clone(), None);
        for c in all {
            router.seed_l1_route(PodRoute {
                org_id: c.org_id.to_string(),
                pod_id: "local".into(),
                db_name: "report".into(),
                tier_kind: PodTierKind::DedicatedDb,
                placement_epoch: 1,
                freeze_state: PlacementFreezeState::Active,
                rw_pool: pool.clone(),
                ro_pool: pool.clone(),
            });
        }
        let q = Arc::new(PgSemanticQuery::new(router));
        verify(q.as_ref(), &owner, &peers).await?;
        let mut state = ApiState::new(ApiConfig::default(), Default::default());
        state.default_org_id = owner.org_id.clone();
        state.default_tenant_id = owner.tenant_id.clone();
        authorize(&state, owner.actor_id.clone(), owner.session_id.clone())?;
        state.semantic_query = q;
        let app = build_router(Arc::new(state));
        let r = export(app, "placed-delivery-001", None).await?;
        let (head, body) = r.into_parts();
        let data = body.collect().await?.to_bytes();
        assert_eq!(head.status, 200, "{}", String::from_utf8_lossy(&data));
        assert_eq!(head.headers["x-pinned-watermark"], "2");
        workbook(&data)?;
        pool.close().await;
    }
    Ok(())
}

pub(super) async fn export(app: axum::Router, key: &str, range: Option<&str>) -> Check<Response> {
    let mut req = Request::post("/api/v1/reports/export/xlsx")
        .header("Authorization", "Bearer reader")
        .header("Content-Type", "application/json")
        .header("Idempotency-Key", key);
    if let Some(range) = range {
        req = req.header("Range", range);
    }
    let req = req.body(Body::from(canonicalize_jcs_bytes(&card())?))?;
    Ok(app.oneshot(req).await?)
}

pub(super) fn workbook(data: &[u8]) -> Check<String> {
    use std::io::{Cursor, Read};
    let mut book = zip::ZipArchive::new(Cursor::new(data))?;
    let mut xml = String::new();
    book.by_name("xl/worksheets/sheet1.xml")?
        .read_to_string(&mut xml)?;
    assert_eq!(xml.matches("<row ").count(), 5);
    for (amount, count) in [("0.04", 1), ("0.05", 1), ("0.07", 2)] {
        assert_eq!(xml.matches(&format!("<v>{amount}</v>")).count(), count);
    }
    Ok(xml)
}
