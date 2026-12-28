use super::*;

pub(super) async fn verify(pool: &PgPool, contexts: &[&TenantCtx], party: &PartyId) -> TestResult {
    for (i, c) in contexts.iter().enumerate() {
        let p = TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?;
        let mut tx = begin_write_tx(pool, &p).await?;
        let allowed:bool=sqlx::query_scalar("SELECT current_user='aifina_runtime' AND pg_has_role(current_user,'axioma_app','USAGE')
            AND row_security_active('pty_due_diligence_check') AND has_function_privilege('axioma.install_legal_sources(text,text)','EXECUTE')
            AND count(*)=5 AND bool_and(has_table_privilege(oid,'SELECT') AND NOT has_table_privilege(oid,'INSERT,UPDATE,DELETE,TRUNCATE'))
            FROM pg_class WHERE relkind='r' AND (starts_with(relname,'kk_legal_') OR relname='regc_package')").fetch_one(tx.conn()).await?;
        assert!(allowed);
        let scoped:bool=sqlx::query_scalar(
            "SELECT bool_or(policyname='axg_tenant' AND permissive='RESTRICTIVE'
                AND qual LIKE '%current_org_id%' AND with_check LIKE '%current_org_id%')
                AND bool_or(permissive='PERMISSIVE' AND cmd='SELECT' AND qual LIKE '%current_actor_id%')
             FROM pg_policies WHERE tablename='pty_due_diligence_check' AND roles=ARRAY['axioma_app']::name[]"
        ).fetch_one(tx.conn()).await?;
        assert!(scoped);
        if i != 0 {
            let hidden = sqlx::query("UPDATE custody_blob SET hold_mode=hold_mode WHERE org_id=$1")
                .bind(contexts[0].org_id.as_str())
                .execute(tx.conn())
                .await?;
            assert_eq!(hidden.rows_affected(), 0);
        }
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pty_due_diligence_check WHERE disposition='Green' AND score=100",
        )
        .fetch_one(tx.conn())
        .await?;
        assert_eq!(count, i64::from(i == 0));
        let result=sqlx::query("INSERT INTO pty_due_diligence_check VALUES
            ('chk_01J00000000000000000000099',$1,$2,'test','test','2026-03-15','2026-04-15','Green',100,'{}','missing')")
            .bind(contexts[0].org_id.as_str()).bind(PartyId::generate().as_str()).execute(tx.conn()).await;
        state(result, if i == 0 { "23503" } else { "42501" });
        tx.rollback().await?;
        if i != 0 {
            let mut tx = begin_write_tx(pool, &p).await?;
            state(sqlx::query("INSERT INTO pty_due_diligence_check VALUES
                ('chk_01J00000000000000000000099',$1,$2,'foreign','test','2026-03-15','2026-04-15','Green',100,'{}','missing')")
                .bind(c.org_id.as_str()).bind(party.as_str()).execute(tx.conn()).await,"23503");
            tx.rollback().await?;
        }
    }
    for (sql, code) in [
        (
            "INSERT INTO kk_legal_doc_r0 SELECT * FROM kk_legal_doc_r0",
            "42501",
        ),
        ("UPDATE kk_legal_norm_r1 SET evidence='{}'", "42501"),
        ("DELETE FROM kk_legal_toc_r2", "42501"),
        ("TRUNCATE kk_legal_cross_ref_edges", "42501"),
        (
            "SELECT axioma.install_legal_sources('absent','{}')",
            "P0001",
        ),
        ("UPDATE pty_due_diligence_check SET score=0", "42501"),
    ] {
        let p = TenantPrologueCtx::from_verified_tenant_ctx(contexts[0], 1, false)?;
        let mut tx = begin_write_tx(pool, &p).await?;
        state(sqlx::query(sql).execute(tx.conn()).await, code);
        tx.rollback().await?;
    }
    Ok(())
}
pub(super) fn state(result: Result<sqlx::postgres::PgQueryResult, sqlx::Error>, code: &str) {
    assert_eq!(
        result
            .as_ref()
            .err()
            .and_then(sqlx::Error::as_database_error)
            .and_then(|e| e.code())
            .as_deref(),
        Some(code),
        "{result:?}"
    );
}
