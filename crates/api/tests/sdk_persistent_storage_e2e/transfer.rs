//! Move the posted document through encrypted SQLite and into a second PostgreSQL pod.
use super::*;
use aifina_sdk::erp_sdk_ports::{InboxClaimVerdict, InboxPort};
use aifina_store_pg::migration::{
    CutoverOutcome, FaultInjectionHooks, MigrationDirection, MigrationEndpoint,
    ack_covered_boundary_on_source, enable_cdc_capture_drained, execute_4s_cutover,
    export_consistent_snapshot_with_boundary, import_snapshot_scoped, poll_and_apply_cdc_batch,
};
use aifina_store_sqlite::standalone_db_opener::open_hardened_connection;
use std::collections::BTreeSet;

#[path = "../../../store-pg/tests/support/online_placement.rs"]
mod online_placement;

async fn pod(
    name: &'static str,
    user: &BearerSession,
    epoch: i64,
) -> Result<(Pod, MigrationEndpoint)> {
    let (db, admin) = TestDatabase::create(name, false).await?;
    aifina_store_pg::apply_data_plane_p23_migrations(&admin).await?;
    let fenced = epoch != 1;
    seed_pg_org_and_accounts(
        &admin,
        user.tenant_id.as_str(),
        user.org_id.as_str(),
        epoch,
        if fenced { "DRAINING_FREEZE" } else { "ACTIVE" },
        fenced,
    )
    .await?;
    let migrator_pool = PgPool::connect(&db.dsn("aifina_migrator", "aifina_mig_pw")).await?;
    let forced: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_class WHERE relnamespace='public'::regnamespace
         AND relname=ANY($1) AND relrowsecurity AND relforcerowsecurity AND row_security_active(oid)"
    ).bind(aifina_schema_gen::sdk_domain_tables::SDK_TENANT_TABLES).fetch_one(&migrator_pool).await?;
    assert_eq!(forced, 29);
    Ok((
        Pod { name, db, admin },
        MigrationEndpoint::Pg { migrator_pool },
    ))
}

struct Transfer<'a> {
    cp: &'a PgPool,
    user: &'a BearerSession,
    source: &'a MigrationEndpoint,
    target: &'a MigrationEndpoint,
    epoch: i64,
    from: &'static str,
    to: &'static str,
    direction: MigrationDirection,
}

impl Transfer<'_> {
    async fn run(&self, write: impl AsyncFnOnce() -> Result) -> Result {
        let ten = self.user.tenant_id.as_str();
        let org = self.user.org_id.as_str();
        let epoch = self.epoch;
        let job = aifina_core::PrefixedUlid::generate("job")?;
        let job = job.as_str();
        sqlx::query(
            "INSERT INTO aifina_cp.cp_mode_migration_job
            (id,org_id,migration_kind,source_pod_id,target_pod_id,source_epoch,target_epoch,state)
            VALUES ($1,$2,$3,$4,$5,$6,$7,'SEEDING')",
        )
        .bind(job)
        .bind(org)
        .bind(self.direction.as_str())
        .bind(self.from)
        .bind(self.to)
        .bind(epoch)
        .bind(epoch + 1)
        .execute(self.cp)
        .await?;
        enable_cdc_capture_drained(self.source, ten, org, epoch, 1000).await?;
        let snap = export_consistent_snapshot_with_boundary(self.source, ten, org, epoch).await?;
        for name in [
            "sdk_documents",
            "sdk_journal_entries",
            "sdk_journal_legs",
            "sdk_accum_movements",
            "sdk_outbox",
            "sdk_event_inbox",
            "cmd_receipt",
        ] {
            assert!(!snap.tables[name].is_empty(), "empty snapshot for {name}");
        }
        let mut target = import_snapshot_scoped(self.target, job, &snap, 1100).await?;
        ack_covered_boundary_on_source(self.source, ten, org, epoch, &snap.covered_cdc_seqs, 1200)
            .await?;
        sqlx::query("UPDATE aifina_cp.cp_mode_migration_job SET state='CDC_CATCHUP' WHERE id=$1")
            .bind(job)
            .execute(self.cp)
            .await?;
        write().await?;
        let mut source = snap.verifiers;
        let mut dirty = BTreeSet::new();
        let applied = poll_and_apply_cdc_batch(
            self.source,
            self.target,
            ten,
            org,
            job,
            epoch,
            500,
            &mut source,
            &mut target,
            &mut dirty,
            1300,
            false,
        )
        .await?;
        assert!(applied > 0);
        assert!(dirty.iter().any(|(name, _)| name == "sdk_event_inbox"));
        let latest = export_consistent_snapshot_with_boundary(self.source, ten, org, epoch).await?;
        sqlx::query(
            "UPDATE aifina_cp.cp_mode_migration_job SET state='WRITE_FENCED_CUTOVER' WHERE id=$1",
        )
        .bind(job)
        .execute(self.cp)
        .await?;
        let outcome = execute_4s_cutover(
            self.cp,
            self.source,
            self.target,
            ten,
            org,
            job,
            epoch,
            self.to,
            self.to,
            &mut source,
            &mut target,
            &mut dirty,
            1400,
            &FaultInjectionHooks::default(),
        )
        .await?;
        assert!(
            matches!(outcome,CutoverOutcome::Committed {new_epoch,..} if new_epoch==epoch+1),
            "{outcome:?}"
        );
        let after =
            export_consistent_snapshot_with_boundary(self.target, ten, org, epoch + 1).await?;
        for &name in aifina_schema_gen::sdk_domain_tables::SDK_TENANT_TABLES
            .iter()
            .chain(["cmd_receipt"].iter())
        {
            assert_eq!(latest.tables[name], after.tables[name], "{name}");
        }
        Ok(())
    }
}

#[tokio::test]
async fn posted_document_survives_online_sdk_transfer() -> Result {
    let user = session_for(OrgId::generate(), 1, 1);
    let ten = user.tenant_id.as_str();
    let org = user.org_id.as_str();
    let (first, source) = pod("source_claims", &user, 1).await?;
    let (last, target) = pod("target_claims", &user, 2).await?;
    aifina_store_pg::apply_control_plane_migrations(&first.admin).await?;
    let cp = PgPool::connect(&first.db.dsn("aifina_cp_runtime", "aifina_cp_pw")).await?;
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("transfer.sqlite");
    let dek = Zeroizing::new([42; 32]);
    online_placement::bootstrap_sqlite_p23_encrypted(
        &path,
        &dek,
        ten,
        org,
        1,
        "DRAINING_FREEZE",
        true,
    )?;
    let local = MigrationEndpoint::sqlite_encrypted(path.clone(), dek.clone());
    for name in ["appliance", last.name] {
        online_placement::register_cp_org_placement(
            &cp, ten, org, first.name, first.name, name, name, 1,
        )
        .await?;
    }
    let writer = Replica::open(pg_state(&[(&user, &first)]).await?, &user)?;
    writer.ready(200).await?;
    let (id, receipt) = writer.post().await?;
    let inbox = writer.state.sdk_runtime.inbox.as_ref();
    let ctx = tenant(&user);
    let event = aifina_core::EventId::generate();
    assert_eq!(
        InboxPort::claim_once(inbox, &ctx, "claims", "snapshot", &event, &"a".repeat(64)).await?,
        InboxClaimVerdict::Admitted
    );
    Transfer {
        cp: &cp,
        user: &user,
        source: &source,
        target: &local,
        epoch: 1,
        from: first.name,
        to: "appliance",
        direction: MigrationDirection::CloudToOnprem,
    }
    .run(async || {
        InboxPort::mark_processed(inbox, &ctx, "claims", "snapshot").await?;
        writer.create("sdk-transfer-live-draft-0001").await?;
        Ok(())
    })
    .await?;
    Transfer {cp:&cp,user:&user,source:&local,target:&target,epoch:2,from:"appliance",to:last.name,
        direction:MigrationDirection::OnpremToCloud}.run(async || {
        let (mut conn,_guard)=open_hardened_connection(&path,&dek,false,Normal,Desktop)?;
        let tx=conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        assert_eq!(tx.execute("INSERT INTO sdk_event_inbox
            (org_id,subscriber_id,event_id,payload_sha256,processed,claimed_at_ms)
            VALUES (?1,'offline','live',?2,1,9007199254740993)",(org,"b".repeat(64)))?,1);
        tx.execute("INSERT INTO sdk_info_register(org_id,register_key,valid_from,dimensions_json,values_json)
                    VALUES (?1,'offline','2026-06-02','{}','{}')",[org])?;
        tx.commit()?;
        Ok(())
    }).await?;
    let restored = Replica::open(pg_state(&[(&user, &last)]).await?, &user)?;
    restored.ready(200).await?;
    restored.restored(&user, &id).await?;
    let replay = restored
        .write(
            &format!("/api/v1/sdk/documents/ext.goods_claim/{id}/post"),
            "sdk-persist-claim-post-000001",
            json!({"expectedVersion":2}),
            200,
            true,
        )
        .await?;
    assert_eq!(receipt, replay);
    let runtime = last.pool().await?;
    let prologue = TenantPrologueCtx::from_verified_tenant_ctx(&ctx, 3, false)?;
    let mut tx = aifina_store_pg::begin_write_tx(&runtime, &prologue).await?;
    let next: i64 = sqlx::query_scalar(
        "INSERT INTO sdk_info_register(org_id,register_key,valid_from,dimensions_json,values_json)
        VALUES ($1,'offline','2026-06-03','{}','{}') RETURNING seq",
    )
    .bind(org)
    .fetch_one(tx.conn())
    .await?;
    assert!(next > 1);
    tx.commit().await?;
    Ok(())
}
