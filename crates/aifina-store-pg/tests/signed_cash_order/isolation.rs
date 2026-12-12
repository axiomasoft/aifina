use super::*;
use aifina_core::{JournalEntryId, OrgId, TaxId, TenantId};
use aifina_store_pg::{TenantPrologueCtx, begin_write_tx};

pub(super) async fn verify(s: &Cash) -> TestResult {
    let ctx = &s.host.ctx;
    let sibling = TenantCtx {
        org_id: OrgId::generate(),
        ..ctx.clone()
    };
    let stranger = TenantCtx {
        org_id: OrgId::generate(),
        tenant_id: TenantId::generate(),
        ..ctx.clone()
    };
    for other in [&sibling, &stranger] {
        metadata_database::seed_pg_org_and_accounts(
            &s.host.owner,
            other.tenant_id.as_str(),
            other.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
        let err = s
            .svc
            .dispatch(&s.host.bus, other, INGEST, split())
            .await
            .err()
            .ok_or("foreign receipt")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (403, "aifina.authz.access_denied")
        );
        let err = s
            .svc
            .inspect(&s.host.query, other, json!({}))
            .await
            .err()
            .ok_or("foreign query")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (403, "aifina.authz.access_denied")
        );
    }

    let record: String = sqlx::query_scalar(
        "SELECT to_jsonb(k)::text FROM ru_usn_kudir_entry k
        WHERE primary_doc_ref_text='FB-MAX'",
    )
    .fetch_one(&s.host.owner)
    .await?;
    for (actor, expected, code) in [
        (ctx, (6_i64, 1_i64, 2_i64), "23503"),
        (&sibling, (0, 0, 0), "42501"),
        (&stranger, (0, 0, 0), "42501"),
    ] {
        let mut tx = begin_write_tx(
            &s.host.runtime,
            &TenantPrologueCtx::from_verified_tenant_ctx(actor, 1, false)?,
        )
        .await?;
        if actor.org_id == ctx.org_id {
            let protected:Vec<String>=sqlx::query_scalar(
                "SELECT c.relname::text FROM pg_class c JOIN pg_policies p ON p.tablename=c.relname
                 WHERE c.relnamespace='public'::regnamespace AND p.schemaname='public'
                 AND current_setting('server_version_num')::int/10000=19
                 AND c.relname IN ('ru_usn_kudir_entry','tax_threshold_state','finbridge_quarantine')
                 AND c.relforcerowsecurity AND row_security_active(c.oid) AND p.roles='{axioma_app}'
                 AND has_table_privilege(c.oid,'SELECT') AND has_table_privilege(c.oid,'INSERT')
                 AND has_table_privilege(c.oid,'UPDATE')=(c.relname<>'ru_usn_kudir_entry')
                 GROUP BY c.relname HAVING
                  bool_or(permissive='RESTRICTIVE' AND cmd='ALL' AND qual LIKE '%current_org_id%' AND with_check=qual)
                  AND bool_or(permissive='PERMISSIVE' AND cmd='SELECT' AND qual LIKE '%current_actor_id%')
                  AND bool_or(permissive='PERMISSIVE' AND cmd='INSERT' AND with_check LIKE '%current_actor_id%')
                  AND (c.relname<>'finbridge_quarantine' OR bool_or(permissive='RESTRICTIVE' AND cmd='ALL'
                    AND qual LIKE '%axioma.tenant_id%' AND with_check=qual)) ORDER BY 1")
                .fetch_all(tx.conn()).await?;
            assert_eq!(
                protected,
                [
                    "finbridge_quarantine",
                    "ru_usn_kudir_entry",
                    "tax_threshold_state"
                ]
            );
        }
        let visible: (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM ru_usn_kudir_entry),
             (SELECT count(*) FROM finbridge_quarantine WHERE status='OPEN'),
             (SELECT count(*) FROM tax_threshold_state)",
        )
        .fetch_one(tx.conn())
        .await?;
        assert_eq!(visible, expected);
        let updated =
            sqlx::query("UPDATE tax_threshold_state SET tx_count=tx_count WHERE org_id=$1")
                .bind(ctx.org_id.as_str())
                .execute(tx.conn())
                .await?;
        assert_eq!(i64::try_from(updated.rows_affected())?, expected.2);
        // Same missing source entry in every transaction. Only the owner can reach the FK.
        let error=sqlx::query("INSERT INTO ru_usn_kudir_entry SELECT (jsonb_populate_record(
            NULL::ru_usn_kudir_entry,$1::jsonb||jsonb_build_object('id',$2::text,'source_entry_id',$3::text))).*")
            .bind(&record).bind(TaxId::generate().as_str()).bind(JournalEntryId::generate().as_str())
            .execute(tx.conn()).await.err().ok_or("invalid income inserted")?;
        let db = error.as_database_error().ok_or("missing SQLSTATE")?;
        assert_eq!(db.code().as_deref(), Some(code));
        if code == "23503" {
            assert!(
                db.constraint()
                    .is_some_and(|c| c.contains("source_entry_id"))
            );
        }
        tx.rollback().await?;
    }
    s.final_amounts().await
}
