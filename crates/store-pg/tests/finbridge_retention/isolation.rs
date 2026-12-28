use super::*;

fn state(error: sqlx::Error, expected: &str) {
    assert_eq!(
        error.as_database_error().and_then(|e| e.code()).as_deref(),
        Some(expected),
        "{error}"
    );
}

pub(super) async fn exercise(
    pool: &PgPool,
    c: &TenantCtx,
    sibling: &TenantCtx,
    other: &TenantCtx,
) -> TestResult {
    let protected: Vec<String> = sqlx::query_scalar(
        "SELECT relname::text FROM pg_class t
        WHERE relnamespace='public'::regnamespace AND current_user='aifina_runtime'
        AND pg_has_role(current_user,'axioma_app','USAGE') AND row_security_active(t.oid)
        AND relforcerowsecurity AND has_table_privilege(t.oid,'SELECT')
        AND has_table_privilege(t.oid,'INSERT')
        AND has_table_privilege(t.oid,'UPDATE')=(relname<>'finbridge_delivery')
        AND relname IN ('finbridge_stream','finbridge_delivery','finbridge_quarantine','sync_inbox')
        AND EXISTS(SELECT FROM pg_policies WHERE tablename=t.relname AND schemaname='public'
            AND roles=ARRAY['axioma_app']::name[] AND permissive='RESTRICTIVE'
            AND qual LIKE '%current_org_id%' AND with_check LIKE '%current_org_id%')
        AND EXISTS(SELECT FROM pg_policies WHERE tablename=t.relname AND schemaname='public'
            AND roles=ARRAY['axioma_app']::name[] AND permissive='PERMISSIVE' AND cmd='SELECT'
            AND qual LIKE '%current_actor_id%')
        AND (relname='sync_inbox' OR EXISTS(SELECT FROM pg_policies WHERE tablename=t.relname
            AND roles=ARRAY['axioma_app']::name[] AND permissive='RESTRICTIVE'
            AND qual LIKE '%axioma.tenant_id%' AND with_check LIKE '%axioma.tenant_id%'))
        ORDER BY 1",
    )
    .fetch_all(pool)
    .await?;
    assert_eq!(
        protected,
        [
            "finbridge_delivery",
            "finbridge_quarantine",
            "finbridge_stream",
            "sync_inbox"
        ]
    );
    for (actor, expected) in [
        (c, (1, 3, 3, 1)),
        (sibling, (0, 0, 0, 0)),
        (other, (0, 0, 0, 0)),
    ] {
        let mut tx = writer(pool, actor).await?;
        let visible:(i64,i64,i64,i64)=sqlx::query_as("SELECT
            (SELECT count(*) FROM finbridge_stream),
            (SELECT count(*) FROM finbridge_delivery),
            (SELECT count(*) FROM finbridge_quarantine),
            (SELECT count(*) FROM sync_inbox WHERE status='0' AND item_type='finbridge.signed_collection')")
            .fetch_one(tx.conn()).await?;
        assert_eq!(visible, expected);
        for sql in [
            "UPDATE sync_inbox SET status='1' WHERE org_id=$1",
            "UPDATE finbridge_stream SET effect_version=4 WHERE org_id=$1",
        ] {
            let result = sqlx::query(AssertSqlSafe(sql))
                .bind(c.org_id.as_str())
                .execute(tx.conn())
                .await?;
            assert_eq!(result.rows_affected(), u64::try_from(expected.0)?);
        }
        tx.rollback().await?;
    }
    let mut crossed = TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?;
    crossed.tenant_id = other.tenant_id.to_string();
    let mut read = aifina_store_pg::begin_read_tx(pool, &crossed).await?;
    let visible: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM finbridge_stream)
         + (SELECT count(*) FROM finbridge_delivery) + (SELECT count(*) FROM finbridge_quarantine)",
    )
    .fetch_one(read.conn())
    .await?;
    assert_eq!(visible, 0);
    read.rollback().await?;
    // Hold each dimension fixed independently, including a foreign tenant with
    // the correct organization. Only the last row is in scope but lacks its FK.
    for (org, tenant, sqlstate) in [
        (&sibling.org_id, &c.tenant_id, "42501"),
        (&c.org_id, &other.tenant_id, "42501"),
        (&c.org_id, &c.tenant_id, "23503"),
    ] {
        let mut tx = writer(pool, c).await?;
        let err = sqlx::query(
            "INSERT INTO finbridge_delivery(id,tenant_id,org_id,stream_id,cursor_seq,
            source_fact_ref,raw_envelope_jcs,signature_evidence_jcs,outcome)
            VALUES('ext_01J00000000000000000000001',$1,$2,'ext_01J00000000000000000000002',
            90,'missing','{}','{}','DUPLICATE')",
        )
        .bind(tenant.as_str())
        .bind(org.as_str())
        .execute(tx.conn())
        .await
        .unwrap_err();
        state(err, sqlstate);
        tx.rollback().await?;
    }
    let mut tx = writer(pool, c).await?;
    let error =
        sqlx::query("CALL axioma.install_paired_force_rls('public','finbridge_stream','org_id')")
            .execute(tx.conn())
            .await
            .unwrap_err();
    state(error, "42501");
    tx.rollback().await?;
    Ok(())
}
