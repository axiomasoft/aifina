use super::*;
use aifina_core::{JournalEntryId, OrgId, PrefixedUlid, TenantId};
use aifina_store_pg::adapters::finbridge::storage;

#[tokio::test]
async fn reopened_capture_is_scoped_to_its_tenant_and_org() -> TestResult {
    let c = Capture::new("scope", Case::Usn, &SPLIT).await?;
    let posted = c.ingest(SPLIT.original()).await?;
    let actor = c.actor();
    let sibling = TenantCtx {
        org_id: OrgId::generate(),
        ..actor.clone()
    };
    let other = TenantCtx {
        org_id: OrgId::generate(),
        tenant_id: TenantId::generate(),
        ..actor.clone()
    };
    for foreign in [&sibling, &other] {
        metadata_database::seed_pg_org_and_accounts(
            &c.host.owner,
            foreign.tenant_id.as_str(),
            foreign.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
    }
    let c = c.reopen().await?;
    c.verify(&posted, false).await?;
    let before = c.state().await?;
    let reference = source(&SPLIT.original());
    let mut tx = c.write(&actor).await?;
    let policies: Vec<String> = sqlx::query_scalar(
        "SELECT c.relname::text FROM pg_class c JOIN pg_policies p ON c.relname=p.tablename
         WHERE c.relnamespace='public'::regnamespace AND p.schemaname='public' AND p.roles='{axioma_app}'
           AND current_setting('server_version_num')::int/10000=19
           AND c.relname IN ('finbridge_inbox_fact','finbridge_fact_posting_group',
               'finbridge_posting_provenance','finbridge_balance')
           AND c.relforcerowsecurity AND row_security_active(c.oid)
           AND has_table_privilege(c.oid,'SELECT') AND has_table_privilege(c.oid,'INSERT')
           AND has_table_privilege(c.oid,'UPDATE')=(c.relname='finbridge_balance')
         GROUP BY c.relname HAVING
           bool_or(permissive='RESTRICTIVE' AND cmd='ALL' AND qual LIKE '%current_org_id%' AND with_check=qual)
           AND bool_or(permissive='RESTRICTIVE' AND cmd='ALL' AND qual LIKE '%axioma.tenant_id%' AND with_check=qual)
           AND bool_or(permissive='PERMISSIVE' AND cmd='SELECT' AND qual LIKE '%current_actor_id%')
           AND bool_or(permissive='PERMISSIVE' AND cmd='INSERT' AND with_check LIKE '%current_active_persona%')
         ORDER BY 1").fetch_all(tx.conn()).await?;
    assert_eq!(
        policies,
        [
            "finbridge_balance",
            "finbridge_fact_posting_group",
            "finbridge_inbox_fact",
            "finbridge_posting_provenance"
        ]
    );
    tx.commit().await?;
    for (ctx, visible, state) in [
        (&actor, 1_i64, "23503"),
        (&sibling, 0, "42501"),
        (&other, 0, "42501"),
    ] {
        let mut tx = c.write(ctx).await?;
        let rows: (i64,i64,i64,i64,i64,i64,i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM finbridge_inbox_fact),(SELECT count(*) FROM finbridge_balance),
              (SELECT count(*) FROM finbridge_fact_posting_group),(SELECT count(*) FROM finbridge_posting_provenance),
              (SELECT count(*) FROM fin_open_item),(SELECT count(*) FROM tax_event),(SELECT count(*) FROM ru_usn_kudir_entry)")
            .fetch_one(tx.conn()).await?;
        assert_eq!(
            rows,
            (
                visible,
                visible,
                visible * 2,
                visible * 8,
                visible,
                visible,
                visible
            )
        );
        let updated =
            sqlx::query("UPDATE finbridge_balance SET gross_minor=gross_minor WHERE org_id=$1")
                .bind(actor.org_id.as_str())
                .execute(tx.conn())
                .await?;
        assert_eq!(i64::try_from(updated.rows_affected())?, visible);
        let lines = storage(&mut tx, ctx)
            .await?
            .provenance(&reference, 10401, 1)
            .await?;
        assert_eq!(i64::try_from(lines.len())?, visible * 8);
        let error = sqlx::query(
            "INSERT INTO finbridge_fact_posting_group
            (id,org_id,tenant_id,source_fact_ref,posting_group_id) VALUES($1,$2,$3,$4,$5)",
        )
        .bind(PrefixedUlid::generate("ext")?.as_str())
        .bind(actor.org_id.as_str())
        .bind(actor.tenant_id.as_str())
        .bind(&reference)
        .bind(JournalEntryId::generate().as_str())
        .execute(tx.conn())
        .await
        .err()
        .ok_or("invalid group accepted")?;
        let db = error
            .as_database_error()
            .ok_or("expected database refusal")?;
        assert_eq!(db.code().as_deref(), Some(state), "{error}");
        if visible == 1 {
            assert!(
                db.constraint()
                    .is_some_and(|s| s.contains("posting_group_id")),
                "{db}"
            );
        }
        tx.rollback().await?;
    }
    let unbound = TenantCtx {
        tenant_id: TenantId::generate(),
        ..actor.clone()
    };
    let prologue = TenantPrologueCtx::from_verified_tenant_ctx(&unbound, 1, false)?;
    let mut tx = aifina_store_pg::begin_read_tx(&c.host.runtime, &prologue).await?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM finbridge_fact_posting_group")
        .fetch_one(tx.conn())
        .await?;
    assert_eq!(count, 0);
    tx.commit().await?;
    for foreign in [&sibling, &other, &unbound] {
        let read = c
            .svc
            .inspect(&c.host.query, foreign, json!({"sourceFactRef":reference}))
            .await
            .err()
            .ok_or("foreign read")?;
        let write = c
            .svc
            .dispatch(&c.host.bus, foreign, INGEST, SPLIT.original())
            .await
            .err()
            .ok_or("foreign write")?;
        for e in [read, write] {
            assert_eq!(
                (e.status, e.code.as_str()),
                (403, "aifina.authz.access_denied")
            );
        }
    }
    assert_eq!(c.state().await?, before);
    Ok(())
}
