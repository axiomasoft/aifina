//! Runtime-role wallet contention, lost-response recovery and paired chat isolation.
#![forbid(unsafe_code)]
#[path = "support/pg_databases.rs"]
mod pg_databases;
pub mod support;

use aifina_core::{ActorId, CommandReceiptId, PrefixedUlid, TenantCtx};
use aifina_licensing::{
    CreditReserveRequest, CreditSettleRequest, TrustedKeyRing, Tx1LeaseBinding,
    versioned::axlic_issuer::sign_payload_value_as_axlic,
};
use aifina_store_pg::{
    PgEntitlementStore, PgLicensingConfig, PlacementFreezeState, PlacementRouter, PodRoute,
    PodTierKind, TenantPrologueCtx, apply_control_plane_migrations, begin_write_tx,
    licensing::credits::CreditEvent,
};
use aifina_testkit::{
    human_ctx,
    license::{signed_license, test_signing_key},
};
use pg_databases::TestDatabases;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::sync::Arc;
use support::metadata_database::{apply_dp_ddl, seed_pg_org_and_accounts};

type Error = Box<dyn std::error::Error>;
const KEY: &str = "axioma-lic-ed25519-2026-q4";

fn store(pool: &PgPool, ctx: &TenantCtx, cp: Option<PgPool>) -> Result<PgEntitlementStore, Error> {
    let router = Arc::new(match &cp {
        Some(p) => PlacementRouter::with_control_plane(p.clone()),
        None => PlacementRouter::new_empty(),
    });
    router.register_pod_pools("chat", pool.clone(), pool.clone());
    router.seed_l1_route(PodRoute {
        org_id: ctx.org_id.to_string(),
        pod_id: "chat".into(),
        db_name: "chat".into(),
        tier_kind: PodTierKind::DedicatedDb,
        placement_epoch: 1,
        freeze_state: PlacementFreezeState::Active,
        rw_pool: pool.clone(),
        ro_pool: pool.clone(),
    });
    let mut keys = TrustedKeyRing::empty();
    keys.insert(KEY, test_signing_key().verifying_key());
    Ok(PgEntitlementStore::try_new(
        router,
        cp,
        PgLicensingConfig {
            verifying_keys: keys,
            custom_schema_json: None,
            local_instance_id: None,
            local_hw_traits: None,
        },
    )?)
}

async fn chat(pool: &PgPool, ctx: &TenantCtx, other: &TenantCtx) -> Result<(), Error> {
    let scope = TenantPrologueCtx::from_verified_tenant_ctx(ctx, 1, false)?;
    let mut tx = begin_write_tx(pool, &scope).await?;
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM pg_class c WHERE relname IN
        ('ai_chat_thread','ai_chat_message','ai_chat_tool_call','ai_chat_ui_directive')
        AND relforcerowsecurity AND row_security_active(c.oid)
        AND EXISTS(SELECT 1 FROM pg_policy WHERE polrelid=c.oid AND NOT polpermissive AND 'axioma_app'::regrole=ANY(polroles))
        AND EXISTS(SELECT 1 FROM pg_policy WHERE polrelid=c.oid AND polpermissive AND 'axioma_app'::regrole=ANY(polroles))")
        .fetch_one(tx.conn()).await?;
    assert_eq!(count, 4);
    let insert = "INSERT INTO ai_chat_thread(org_id,id,actor_id,title,created_at_ms) VALUES($1,$2,$3,'Test',1)";
    let thread = PrefixedUlid::generate("thr")?;
    sqlx::query(insert)
        .bind(ctx.org_id.as_str())
        .bind(thread.as_str())
        .bind(ctx.actor_id.as_str())
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    let other_scope = TenantPrologueCtx::from_verified_tenant_ctx(other, 1, false)?;
    let mut tx = begin_write_tx(pool, &other_scope).await?;
    let visible: i64 = sqlx::query_scalar("SELECT count(*) FROM ai_chat_thread")
        .fetch_one(tx.conn())
        .await?;
    assert_eq!(visible, 0);
    let err = sqlx::query(insert)
        .bind(ctx.org_id.as_str())
        .bind(PrefixedUlid::generate("thr")?.as_str())
        .bind(other.actor_id.as_str())
        .execute(tx.conn())
        .await
        .err()
        .ok_or("unexpectedly accepted foreign write")?;
    assert_eq!(
        err.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("42501")
    );
    tx.rollback().await?;
    let mut tx = begin_write_tx(pool, &scope).await?;
    let err = sqlx::query(insert)
        .bind(ctx.org_id.as_str())
        .bind(PrefixedUlid::generate("msg")?.as_str())
        .bind(ctx.actor_id.as_str())
        .execute(tx.conn())
        .await
        .err()
        .ok_or("unexpectedly accepted wrong prefix")?;
    assert_eq!(
        err.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("23514")
    );
    tx.rollback().await?;
    Ok(())
}

// Install cluster-wide licensing roles once before cloning either database.
async fn database(name: &'static str) -> Result<TestDatabases, String> {
    TestDatabases::create("chat", name, None, async |pool| {
        apply_control_plane_migrations(pool)
            .await
            .map_err(|e| e.to_string())
    })
    .await
}

#[tokio::test]
async fn upgrade_legacy_credit_reservations() -> Result<(), Error> {
    let pg = database("credit_upgrade").await?;
    let admin = pg.superuser(pg.src_db).await?;
    // Restore the predecessor's composite key, state check and absence of lease IDs.
    sqlx::raw_sql(
        "DROP TRIGGER immutable_credit_terms ON aifina_cp.cp_account_ai_credit_reservation;
         ALTER TABLE aifina_cp.cp_account_ai_credit_reservation
             DROP COLUMN id, DROP CONSTRAINT ai_lease_state,
             ADD PRIMARY KEY (tenant_account_id, period_ym, operation_key_uuid),
             ADD CHECK (state IN ('RESERVED','SETTLED','EXPIRE_RELEASED'));
         INSERT INTO aifina_cp.cp_tenant_account(id,owner_identity_id,display_name,tier_plan)
             VALUES ('ten_01J00000000000000000000001','owner','Legacy','PRO');
         INSERT INTO aifina_cp.cp_account_ai_credit_budget
             (tenant_account_id,period_ym,configured_limit_minor,limit_minor,reserved_minor,spent_minor)
             SELECT id,'2026-12',75,100,31,20 FROM aifina_cp.cp_tenant_account;
         INSERT INTO aifina_cp.cp_account_ai_credit_reservation
             (tenant_account_id,period_ym,operation_key_uuid,org_id,plan_id,step_id,lease_token,
              cmd_receipt_id,tx1_lease_token,request_fingerprint,reserved_minor,settled_minor,state,lease_expires_at)
             SELECT id,'2026-12','op-'||step,'org_01J00000000000000000000001','pln_01J00000000000000000000001',
                    step,'token-'||step,'receipt','lease',repeat('a',64),31,spent,status,now()
             FROM aifina_cp.cp_tenant_account CROSS JOIN (VALUES
                 ('1','RESERVED',0),('2','SETTLED',20),('3','EXPIRE_RELEASED',0)
             ) AS legacy(step,status,spent);",
    ).execute(&admin).await?;
    apply_control_plane_migrations(&admin).await?;
    let rows = sqlx::query_as::<_, (String, String, String, i64)>(
        "SELECT id,operation_key_uuid,state,settled_minor
         FROM aifina_cp.cp_account_ai_credit_reservation ORDER BY step_id",
    )
    .fetch_all(&admin)
    .await?;
    let expected = [
        ("op-1", "HELD", 0),
        ("op-2", "SETTLED", 20),
        ("op-3", "EXPIRED", 0),
    ];
    assert_eq!(rows.len(), expected.len());
    for ((id, op, state, spent), want) in rows.iter().zip(expected) {
        PrefixedUlid::parse_with_prefix("ail", id)?;
        assert_eq!((op.as_str(), state.as_str(), *spent), want);
    }
    apply_control_plane_migrations(&admin).await?;
    let stable: i64 = sqlx::query_scalar(
        "SELECT count(DISTINCT id) FROM aifina_cp.cp_account_ai_credit_reservation
         WHERE (operation_key_uuid,id) IN (('op-1',$1),('op-2',$2),('op-3',$3))",
    )
    .bind(&rows[0].0)
    .bind(&rows[1].0)
    .bind(&rows[2].0)
    .fetch_one(&admin)
    .await?;
    assert_eq!(stable, 3);
    let receipt: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT usage_minor,receipt_reserved,receipt_spent,receipt_limit
         FROM aifina_cp.cp_account_ai_credit_reservation WHERE operation_key_uuid='op-2'",
    )
    .fetch_one(&admin)
    .await?;
    assert_eq!(receipt, (20, 31, 20, 75));
    let invalid = sqlx::query(
        "INSERT INTO aifina_cp.cp_account_ai_credit_reservation
             (id,tenant_account_id,period_ym,operation_key_uuid,org_id,plan_id,step_id,lease_token,
              cmd_receipt_id,tx1_lease_token,request_fingerprint,reserved_minor,state,lease_expires_at)
         SELECT 'ail_0'||repeat('a',25),tenant_account_id,period_ym,'bad',org_id,plan_id,'4',lease_token,
                cmd_receipt_id,tx1_lease_token,request_fingerprint,reserved_minor,state,lease_expires_at
         FROM aifina_cp.cp_account_ai_credit_reservation WHERE step_id='1'",
    ).execute(&admin).await.err().ok_or("accepted lowercase lease ID")?;
    let violation = invalid
        .as_database_error()
        .ok_or("expected database constraint error")?;
    assert_eq!(violation.code().as_deref(), Some("23514"));
    assert_eq!(violation.constraint(), Some("ai_lease_id"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 10)]
async fn budget_and_chat_isolation() -> Result<(), Error> {
    let pg = database("chat").await?;
    let admin = pg.superuser(pg.src_db).await?;
    apply_dp_ddl(&admin).await?;
    let ctx = human_ctx("chief_accountant");
    let other = human_ctx("chief_accountant");
    for c in [&ctx, &other] {
        seed_pg_org_and_accounts(
            &admin,
            c.tenant_id.as_str(),
            c.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
    }
    let tenant = ctx.tenant_id.as_str();
    let org = ctx.org_id.as_str();
    sqlx::query("INSERT INTO aifina_cp.cp_tenant_account(id,owner_identity_id,display_name,tier_plan) VALUES($1,'owner','Tenant','PRO')")
        .bind(tenant).execute(&admin).await?;
    sqlx::query("INSERT INTO aifina_cp.cp_pod_catalog(pod_id,tier_kind,odyssey_rw_endpoint,odyssey_ro_endpoint,direct_pg_migrator_dsn_ref,capacity_max_orgs,status)
        VALUES('chat','DEDICATED_DB','rw','ro','ref',20,'ONLINE_ACCEPTING')").execute(&admin).await?;
    sqlx::query("INSERT INTO aifina_cp.cp_tenant_placement(org_id,tenant_account_id,pod_id,db_name) VALUES($1,$2,'chat','chat')")
        .bind(org).bind(tenant).execute(&admin).await?;
    // A pod still sees the older, larger signed ceiling.
    sqlx::query("INSERT INTO aifina_cp.cp_account_ai_credit_budget(tenant_account_id,period_ym,configured_limit_minor,limit_minor) VALUES($1,'2026-12',5000,5000)")
        .bind(tenant).execute(&admin).await?;
    let dsn = pg.dsn(pg.src_db, "aifina_runtime", "aifina_rt_pw");
    let cp_dsn = pg.dsn(pg.src_db, "aifina_cp_runtime", "aifina_cp_pw");
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(24)
        .connect(&dsn)
        .await?;
    chat(&pool, &ctx, &other).await?;
    let pod = store(&pool, &ctx, None)?;
    let key = test_signing_key();
    let mut ring = aifina_licensing::versioned::TrustedKeyRing::empty();
    ring.insert(KEY, key.verifying_key());
    let mut template: Value = serde_json::from_str(&signed_license(&key)?)?;
    let payload = &mut template["envelope"]["payload"];
    payload["accountId"] = json!(tenant);
    payload["planeCTariffler"]["activeSlots"] = json!(["app:accounting", "addon:ai_metered"]);
    let signed = sign_payload_value_as_axlic(KEY, &key, payload, &ring)?;
    pod.activate_axlic_for_ctx(
        &ctx,
        &signed.envelope_jcs,
        jiff::Timestamp::now().as_second(),
    )
    .await?;
    let cp = PgPool::connect(&cp_dsn).await?;
    let ledger = store(&pool, &ctx, Some(cp.clone()))?;
    let scope = TenantPrologueCtx::from_verified_tenant_ctx(&ctx, 1, false)?;
    let mut tx = begin_write_tx(&pool, &scope).await?;
    let mut requests = Vec::new();
    for _ in 0..12 {
        let id = CommandReceiptId::generate().to_string();
        let lease = CommandReceiptId::generate().to_string();
        sqlx::query("INSERT INTO cmd_receipt(org_id,id,command_type,idempotency_key,payload_sha256,status,lease_token,lease_until_epoch_secs,created_at,updated_at)
            VALUES($1,$2,'agent.provider_round',$2,repeat('a',64),'IN_PROGRESS',$3,extract(epoch from now())::bigint+300,1,1)")
            .bind(org).bind(&id).bind(&lease).execute(tx.conn()).await?;
        requests.push(CreditReserveRequest {
            tenant_account_id: tenant.into(),
            org_id: org.into(),
            billing_month: "2026-12".into(),
            plan_id: PrefixedUlid::generate("pln")?.to_string(),
            step: "1".into(),
            request_fingerprint: "a".repeat(64),
            max_estimated_minor: 5000,
            requested_ttl_secs: 60,
            tx1_binding: Some(Tx1LeaseBinding {
                cmd_receipt_id: id,
                lease_token: lease,
                deadline_epoch_secs: None,
            }),
        });
    }
    tx.commit().await?;
    let settle = |hold: aifina_store_pg::licensing::CreditReserveOutcome| CreditSettleRequest {
        tenant_account_id: tenant.into(),
        billing_month: "2027-01".into(),
        operation_key: hold.operation_key_uuid,
        lease_token: hold.lease_token,
        actual_minor: 4321,
    };
    assert_eq!(pod.expire_release_stale_credit_leases().await?, 0);
    let first = requests.remove(0);
    let expired = pod.reserve_ai_credits(&ctx, &first).await?;
    assert!(!expired.idempotent_replayed);
    let replay = pod.reserve_ai_credits(&ctx, &first).await?;
    assert!(replay.idempotent_replayed);
    assert_eq!(replay.operation_key_uuid, expired.operation_key_uuid);
    assert_eq!(replay.lease_token, expired.lease_token);
    assert_eq!(replay.ledger.reserved_minor, 5000);
    let mut tx = begin_write_tx(&pool, &scope).await?;
    let changed = sqlx::query("UPDATE lic_ai_credit_reservation SET lease_expires_at=now() WHERE org_id=$1 AND operation_key_uuid=$2")
        .bind(org).bind(&expired.operation_key_uuid).execute(tx.conn()).await?;
    assert_eq!(changed.rows_affected(), 1);
    tx.commit().await?;
    // A different organization on the very same pool cannot release this hold.
    let other_scope = TenantPrologueCtx::from_verified_tenant_ctx(&other, 1, false)?;
    let mut tx = begin_write_tx(&pool, &other_scope).await?;
    let count: i32 = sqlx::query_scalar("SELECT axioma.lic_expire_release_ai_credits()")
        .fetch_one(tx.conn())
        .await?;
    assert_eq!(count, 0);
    tx.commit().await?;
    assert_eq!(pod.expire_release_stale_credit_leases().await?, 1);
    assert_eq!(pod.expire_release_stale_credit_leases().await?, 0);
    let mut tx = begin_write_tx(&pool, &scope).await?;
    let state: (String,i64,i64) = sqlx::query_as("SELECT r.state,b.reserved_minor,b.spent_minor FROM lic_ai_credit_reservation r JOIN lic_ai_credit_budget b USING(org_id,period_ym) WHERE r.org_id=$1 AND r.operation_key_uuid=$2")
        .bind(org).bind(&expired.operation_key_uuid).fetch_one(tx.conn()).await?;
    assert_eq!(state, ("EXPIRED".into(), 0, 0));
    tx.commit().await?;
    let local = settle(pod.reserve_ai_credits(&ctx, &requests.remove(0)).await?);
    pod.apply_credit_event(&ctx, &local, CreditEvent::Dispatch)
        .await?;
    pod.apply_credit_event(&ctx, &local, CreditEvent::Cancel)
        .await?;
    let result = pod.settle_ai_credits(&ctx, &local).await?;
    assert_eq!(
        (result.ledger.reserved_minor, result.ledger.spent_minor),
        (0, 4321)
    );

    let mut tasks = tokio::task::JoinSet::new();
    let barrier = Arc::new(tokio::sync::Barrier::new(10));
    for req in requests {
        let mut actor = ctx.clone();
        actor.actor_id = ActorId::generate();
        let gate = barrier.clone();
        let worker = ledger.clone();
        tasks.spawn(async move {
            gate.wait().await;
            worker.reserve_ai_credits(&actor, &req).await
        });
    }
    let mut winners = Vec::new();
    let mut rejected = 0;
    while let Some(task) = tasks.join_next().await {
        match task? {
            Ok(hold) => winners.push(hold),
            Err(p) => {
                assert_eq!((p.status, p.code.as_str()), (402, "CAP_EXCEEDED"), "{p:?}");
                rejected += 1;
            }
        }
    }
    assert_eq!((winners.len(), rejected), (1, 9));
    let req = settle(winners.remove(0));
    ledger
        .apply_credit_event(&ctx, &req, CreditEvent::Dispatch)
        .await?;
    let original = ledger.settle_ai_credits(&ctx, &req).await?;
    pool.close().await;
    cp.close().await;
    let pool = PgPool::connect(&dsn).await?;
    let reopened = store(&pool, &ctx, Some(PgPool::connect(&cp_dsn).await?))?;
    let receipt = reopened.settle_ai_credits(&ctx, &req).await?.ledger;
    assert_eq!(receipt, original.ledger);
    assert_eq!(
        (
            receipt.reserved_minor,
            receipt.spent_minor,
            receipt.limit_minor
        ),
        (0, 4321, 5000)
    );
    let rows:Vec<(i64,i64,i64,String,String)>=sqlx::query_as("SELECT b.reserved_minor,b.spent_minor,b.configured_limit_minor,r.period_ym,r.state
        FROM aifina_cp.cp_account_ai_credit_budget b JOIN aifina_cp.cp_account_ai_credit_reservation r USING(tenant_account_id,period_ym)
        WHERE b.tenant_account_id=$1 AND r.id LIKE 'ail_%'").bind(tenant).fetch_all(&admin).await?;
    assert_eq!(rows, [(0, 4321, 5000, "2026-12".into(), "SETTLED".into())]);
    Ok(())
}
