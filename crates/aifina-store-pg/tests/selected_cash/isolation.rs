use super::*;
use aifina_ports::{QueryRequest, SemanticQuery};

pub(super) async fn exercise(host: &Host, cash: &SelectedCash) -> TestResult {
    let ctx = &host.ctx;
    let mut tx = write(host).await?;
    let tables:Vec<String>=sqlx::query_scalar(
        "SELECT c.relname::text FROM pg_class c JOIN pg_policies t ON t.tablename=c.relname
        JOIN pg_policies r ON r.tablename=c.relname AND r.schemaname=t.schemaname
        JOIN pg_policies i ON i.tablename=c.relname AND i.schemaname=t.schemaname
        WHERE c.relnamespace='public'::regnamespace AND t.schemaname='public'
        AND current_setting('server_version_num')::int/10000=19 AND c.relforcerowsecurity AND row_security_active(c.oid)
        AND c.relname IN ('ru_usn_kudir_entry','tax_event','tax_ledger_entry','tax_threshold_state')
        AND has_table_privilege(c.oid,'SELECT') AND has_table_privilege(c.oid,'INSERT')
        AND has_table_privilege(c.oid,'UPDATE')=(c.relname='tax_threshold_state')
        AND t.roles='{axioma_app}' AND t.permissive='RESTRICTIVE' AND t.cmd='ALL'
        AND t.qual LIKE '%org_id = %current_org_id()%' AND t.with_check=t.qual
        AND r.roles=t.roles AND r.permissive='PERMISSIVE' AND r.cmd='SELECT' AND r.qual LIKE '%current_actor_id()%'
        AND i.roles=t.roles AND i.permissive='PERMISSIVE' AND i.cmd='INSERT' AND i.with_check LIKE '%current_actor_id()%'
        AND i.with_check LIKE '%is_sandbox()%' ORDER BY 1").fetch_all(tx.conn()).await?;
    assert_eq!(
        tables,
        [
            "ru_usn_kudir_entry",
            "tax_event",
            "tax_ledger_entry",
            "tax_threshold_state"
        ]
    );
    let record: String = sqlx::query_scalar(
        "SELECT to_jsonb(k)::text FROM ru_usn_kudir_entry k WHERE source_entry_id=$1",
    )
    .bind(cash.entry.as_str())
    .fetch_one(tx.conn())
    .await?;
    tx.commit().await?;
    let sibling = TenantCtx {
        org_id: OrgId::generate(),
        ..ctx.clone()
    };
    let stranger = TenantCtx {
        org_id: OrgId::generate(),
        tenant_id: TenantId::generate(),
        ..ctx.clone()
    };
    for actor in [&sibling, &stranger] {
        metadata_database::seed_pg_org_and_accounts(
            &host.owner,
            actor.tenant_id.as_str(),
            actor.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
    }
    let baseline = state(host).await?;
    for (actor, visible, sqlstate) in [
        (ctx, 1_i64, "23503"),
        (&sibling, 0, "42501"),
        (&stranger, 0, "42501"),
    ] {
        let mut tx = begin_write_tx(
            &host.runtime,
            &TenantPrologueCtx::from_verified_tenant_ctx(actor, 1, false)?,
        )
        .await?;
        let counts: (i64, i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM tax_event),(SELECT count(*) FROM tax_ledger_entry),
            (SELECT count(*) FROM ru_usn_kudir_entry),(SELECT count(*) FROM tax_threshold_state)",
        )
        .fetch_one(tx.conn())
        .await?;
        assert_eq!(counts, (visible, visible, visible, visible));
        let changed =
            sqlx::query("UPDATE tax_threshold_state SET tx_count=tx_count WHERE org_id=$1")
                .bind(ctx.org_id.as_str())
                .execute(tx.conn())
                .await?;
        assert_eq!(i64::try_from(changed.rows_affected())?, visible);
        if visible == 0 {
            let error = book(
                &mut tx,
                actor,
                cash,
                "other-org",
                jiff::Timestamp::now().as_millisecond(),
            )
            .await
            .err()
            .ok_or("foreign cash accepted")?;
            assert_eq!(
                (error.status, error.code.as_str(), error.detail.as_str()),
                (
                    422,
                    "aifina.tax.invalid_context",
                    "selected document requires an effective cash filing unit"
                )
            );
        }
        let err = sqlx::query(
            "INSERT INTO ru_usn_kudir_entry SELECT (jsonb_populate_record(NULL::ru_usn_kudir_entry,
            $1::jsonb || jsonb_build_object('id',$2::text,'source_entry_id',$3::text))).*",
        )
        .bind(&record)
        .bind(TaxId::generate().as_str())
        .bind(JournalEntryId::generate().as_str())
        .execute(tx.conn())
        .await
        .err()
        .ok_or("invalid insert allowed")?;
        let db = err.as_database_error().ok_or("expected database refusal")?;
        assert_eq!(db.code().as_deref(), Some(sqlstate));
        if visible == 1 {
            assert!(
                db.constraint()
                    .is_some_and(|c| c.contains("source_entry_id"))
            );
        }
        tx.rollback().await?;
    }
    let unbound = TenantCtx {
        tenant_id: TenantId::generate(),
        ..ctx.clone()
    };
    let viewer = TenantCtx {
        active_role_id: "unprivileged".into(),
        ..ctx.clone()
    };
    for (actor, code) in [
        (&unbound, "axioma.authz.access_denied"),
        (&viewer, "aifina.authz.access_denied"),
    ] {
        let q = QueryRequest {
            view_key: "tax.usn.kudir".into(),
            filters: json!({"filingUnitId":cash.filing_unit,"period":"2026-Q2"}),
            cursor: None,
            limit: 10,
        };
        let e = host
            .query
            .execute(actor, q)
            .await
            .err()
            .ok_or("unauthorized register read")?;
        assert_eq!((e.status, e.code.as_str()), (403, code));
        let mut tx = write(host).await?;
        let e = book(
            &mut tx,
            actor,
            cash,
            "unbound",
            jiff::Timestamp::now().as_millisecond(),
        )
        .await
        .err()
        .ok_or("unauthorized cash accepted")?;
        assert_eq!((e.status, e.code.as_str()), (403, code));
        tx.rollback().await?;
    }
    assert_eq!(state(host).await?, baseline);
    Ok(())
}

// Observe the locks in a second session before journal triggers can take
// any of their own. Both probes are non-blocking.
pub(super) async fn locks(host: &Host) -> TestResult {
    use aifina_tax::ports::TaxStorePort;
    let mut reader = write(host).await?;
    let mut peer = write(host).await?;
    let org = host.ctx.org_id.as_str();
    let tenant = host.ctx.tenant_id.as_str();
    let mut adapter = transaction::Transaction(reader.conn());
    let period = concat!(
        include_str!("../../../aifina-store-sqlite/sql/finbridge/posting_period.sql"),
        " FOR SHARE OF l"
    );
    let bank = concat!(
        include_str!("../../../aifina-store-sqlite/sql/finbridge/settled_bank_entry.sql"),
        " FOR SHARE OF l"
    );
    let rows = adapter
        .rows(period, vec![tenant.into(), org.into(), "2026-04".into()])
        .await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["lock_status"], "OPEN");
    assert_eq!(rows[0]["epoch"], "1");
    let rows = adapter
        .rows(
            bank,
            vec![
                tenant.into(),
                org.into(),
                "pay_01JEF901A2B3C4D5E6F7G8H9JB".into(),
                "RUB".into(),
                COMBINED.gross.into(),
            ],
        )
        .await?;
    assert_eq!(rows.len(), 1);
    let exclusive = async |tx: &mut TenantTx<'_>| {
        sqlx::query_scalar::<_, bool>(
            "SELECT pg_try_advisory_xact_lock(hashtextextended($1||':period:RSBU:2026-04',0))",
        )
        .bind(org)
        .fetch_one(tx.conn())
        .await
    };
    assert!(!exclusive(&mut peer).await?);
    let lock_bank = async |tx: &mut TenantTx<'_>| {
        sqlx::query_scalar::<_,i64>(
        "SELECT amount_minor FROM bnk_statement_tx WHERE dedup_slot_key='ordinary' FOR UPDATE NOWAIT")
        .fetch_one(tx.conn()).await
    };
    let error = lock_bank(&mut peer)
        .await
        .err()
        .ok_or("bank row was not locked")?;
    assert_eq!(
        error.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("55P03")
    );
    peer.rollback().await?;
    reader.commit().await?;
    let mut peer = write(host).await?;
    assert!(exclusive(&mut peer).await?);
    assert_eq!(lock_bank(&mut peer).await?, 7_320_000);
    peer.rollback().await?;
    Ok(())
}
