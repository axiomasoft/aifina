//! Placement writer and real QR command rollback/replay.
use super::*;
pub(super) async fn epoch(admin: &PgPool, c: &TenantCtx, n: i64, freeze: bool) -> Check {
    database::seed_pg_org_and_accounts(
        admin,
        c.tenant_id.as_str(),
        c.org_id.as_str(),
        n,
        if freeze { "DRAINING_FREEZE" } else { "ACTIVE" },
        freeze,
    )
    .await?;
    Ok(())
}
pub(super) async fn writer(
    pool: &PgPool,
    c: &TenantCtx,
    db: &str,
    n: i64,
) -> Check<Arc<PgBankStore>> {
    let router = placement_in(pool, &[c], db);
    let mut route = router.resolve(c.org_id.as_str()).await?;
    route.placement_epoch = n;
    router.seed_l1_route(route);
    Ok(Arc::new(PgBankStore(
        router,
        Arc::new(PerOrgTokenBucket::new()),
    )))
}
pub(super) fn request() -> CommandEnvelope {
    let call = qr("refresh");
    CommandEnvelope {
        command_key: call.key.into(),
        idempotency_key: call.idempotency,
        payload: call.body,
    }
}
pub(super) async fn queued(
    pool: &PgPool,
    c: &TenantCtx,
    bus: &crate::pg_session::SessionBus,
) -> Check<(String, String)> {
    let err = with_pg_pre_commit_guard(
        Arc::new(|| Box::pin(async { Err(PgStoreError::Backend("bank precommit".into())) })),
        bus.dispatch(c, request()),
    )
    .await
    .err()
    .ok_or("commit")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (503, "axioma.infra.upstream_unavailable")
    );
    let mut tx = role_tx(pool, c, "axioma_app", false).await?;
    let effects: (i64,i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM bnk_sync_job),
         (SELECT count(*) FROM cmd_receipt WHERE command_type='bank.generate_sbp_qr' AND status='COMPLETED')"
    ).fetch_one(tx.conn()).await?;
    assert_eq!(effects, (0, 0));
    tx.commit().await?;
    drop(bus.dispatch(c, request()).await?);
    let replay = bus.dispatch(c, request()).await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(replay.data["status"], "QUEUED");
    Ok((
        replay.data["aggregateId"].as_str().ok_or("job")?.into(),
        replay.cmd_receipt_id.to_string(),
    ))
}
pub(super) async fn bootstrap(
    pg: &TestPg19,
    contexts: [&TenantCtx; 3],
    expiry: i64,
) -> Check<(
    PgPool,
    PgPool,
    crate::pg_session::SessionBus,
    aifina_store_pg::PgSemanticQuery,
)> {
    let c = contexts[0];
    let admin = initialize(pg, &contexts).await?;
    installation::history(pg, &admin, c).await?;
    let mut tx = role_tx(&admin, c, "postgres", true).await?;
    sqlx::raw_sql(AssertSqlSafe(bank_lease::parents(c.org_id.as_str())))
        .execute(tx.conn())
        .await?;
    sqlx::query("UPDATE bnk_connection SET expires_at_ms=$2 WHERE org_id=$1")
        .bind(c.org_id.as_str())
        .bind(expiry)
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    let (pool, base, reads) = open(pg, &contexts).await?;
    let bus = crate::pg_session::SessionBus::new(base, placement(&pool, &contexts))?;
    let author = TenantCtx {
        active_role_id: "org_admin".into(),
        ..c.clone()
    };
    activate_license(&bus, &author, 1).await?;
    Ok((admin, pool, bus, reads))
}
pub(super) async fn isolation(
    pool: &PgPool,
    reads: &aifina_store_pg::PgSemanticQuery,
    store: &PgBankStore,
    contexts: [&TenantCtx; 3],
) -> Check {
    let [c, sibling, peer] = contexts;
    installation::scope(pool, c, [sibling, peer]).await?;
    for other in [sibling, peer] {
        assert_eq!(
            query(reads, other, CONNECTIONS, json!({})).await?,
            json!([])
        );
    }
    let wrong = TenantCtx {
        tenant_id: TenantId::generate(),
        ..c.clone()
    };
    let e = store
        .apply(
            &wrong,
            Transition::Claim("metadata-contract-refresh".into()),
            195000,
        )
        .await
        .err()
        .ok_or("tenant")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (403, "axioma.authz.access_denied")
    );
    Ok(())
}
