//! Licensed settlement commands under paired FORCE RLS, with a second host after shutdown.
#![forbid(unsafe_code)]
use aifina_core::{ActorKind, TenantCtx};
use aifina_ports::{CommandBus, CommandEnvelope};
pub mod support;
use aifina_store_sqlite::adapters::finbridge::{
    fixtures::{
        Case,
        matrix::{self, Exercise},
        service,
    },
    service::INGEST,
};
use aifina_testkit::finbridge::SettlementSetup;
use ed25519_dalek::SigningKey;
use metadata_database as database;
use serde_json::{Value, json};
use std::sync::Arc;
use support::metadata_database;
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
const DB: &str = "settle";
#[path = "support/finbridge_host.rs"]
mod finbridge_host;
use finbridge_host::{FixtureDb, Host};
#[expect(
    dead_code,
    reason = "The isolated database host supplies its own cluster and pools"
)]
#[path = "../../aifina-api/tests/support/journal_host.rs"]
mod journal_host;
#[path = "../../aifina-api/tests/support/licensed_bus.rs"]
mod licensed_bus;
#[expect(
    dead_code,
    reason = "Reuse the PG role and journal adapter without the cash matrix assertions"
)]
#[path = "../src/adapters/finbridge/settlement_scenario/matrix_restart.rs"]
mod matrix_restart;
#[expect(dead_code, reason = "The shared exercise owns license and tax seeding")]
#[path = "support/signed_setup.rs"]
mod signed_setup;

async fn run(case: Exercise, name: &'static str) -> TestResult {
    let mut host = signed_setup::licensed(Host::fresh(name).await?)?;
    licensed_bus::activate_license(&host.bus, &host.ctx, 1).await?;
    for reopened in [false, true] {
        if reopened {
            host = signed_setup::licensed(host.reopen().await?)?;
        }
        let bus = matrix_restart::MatrixBus {
            setup: signed_setup::SetupBus(&host.bus),
            refusals: Default::default(),
        };
        matrix::annual(
            &SettlementSetup,
            &FixtureDb::new(&host.owner, &host.ctx),
            &bus,
            &host.query,
            host.ctx.clone(),
            case,
            reopened,
        )
        .await?;
        if matches!(case, Exercise::Recovery) {
            if reopened {
                contend(&host).await?;
            } else {
                isolation(&host).await?;
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn annual_revenue() -> TestResult {
    run(Exercise::Revenue, "annual").await
}
#[tokio::test]
async fn pending_prefix() -> TestResult {
    run(Exercise::Recovery, "prefix").await
}
#[tokio::test]
async fn checkpoint_close() -> TestResult {
    run(Exercise::Close, "closing").await
}

async fn isolation(host: &Host) -> TestResult {
    use aifina_store_pg::{TenantPrologueCtx, begin_read_tx, begin_write_tx};
    let c = &host.ctx;
    let sibling = TenantCtx {
        org_id: aifina_core::OrgId::generate(),
        ..c.clone()
    };
    let foreign = journal_host::ctx();
    for actor in [&sibling, &foreign] {
        database::seed_pg_org_and_accounts(
            &host.owner,
            actor.tenant_id.as_str(),
            actor.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
    }
    let protected: Vec<String> = sqlx::query_scalar(
        "SELECT relname::text FROM pg_class t
        WHERE relnamespace='public'::regnamespace AND current_user='aifina_runtime'
        AND pg_has_role(current_user,'axioma_app','USAGE') AND row_security_active(t.oid)
        AND relforcerowsecurity AND has_table_privilege(t.oid,'SELECT')
        AND has_table_privilege(t.oid,'INSERT')
        AND has_table_privilege(t.oid,'UPDATE')=(relname='finbridge_stream')
        AND relname IN ('finbridge_stream','finbridge_acc62_recon')
        AND EXISTS(SELECT FROM pg_policies WHERE tablename=t.relname AND schemaname='public'
            AND roles=ARRAY['axioma_app']::name[] AND permissive='RESTRICTIVE'
            AND qual LIKE '%current_org_id%' AND with_check LIKE '%current_org_id%')
        AND EXISTS(SELECT FROM pg_policies WHERE tablename=t.relname AND schemaname='public'
            AND roles=ARRAY['axioma_app']::name[] AND permissive='PERMISSIVE' AND cmd='SELECT'
            AND qual LIKE '%current_actor_id%')
        AND EXISTS(SELECT FROM pg_policies WHERE tablename=t.relname AND schemaname='public'
            AND roles=ARRAY['axioma_app']::name[] AND permissive='RESTRICTIVE'
            AND qual LIKE '%axioma.tenant_id%' AND with_check LIKE '%axioma.tenant_id%')
        ORDER BY 1",
    )
    .fetch_all(&host.runtime)
    .await?;
    assert_eq!(protected, ["finbridge_acc62_recon", "finbridge_stream"]);
    for (actor, expected) in [(c, 1), (&sibling, 0), (&foreign, 0)] {
        let ctx = TenantPrologueCtx::from_verified_tenant_ctx(actor, 1, false)?;
        let mut tx = begin_write_tx(&host.runtime, &ctx).await?;
        let n:i64=sqlx::query_scalar("SELECT count(*) FROM finbridge_acc62_recon WHERE cursor_seq=49 AND effect_version=49 AND is_zero_delta_verified")
            .fetch_one(tx.conn()).await?;
        assert_eq!(n, expected);
        let rows = sqlx::query(
            "UPDATE finbridge_stream SET effect_version=effect_version+1 WHERE org_id=$1",
        )
        .bind(c.org_id.as_str())
        .execute(tx.conn())
        .await?;
        assert_eq!(rows.rows_affected(), u64::try_from(expected)?);
        tx.rollback().await?;
    }
    let scope = TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?;
    let mut crossed = scope.clone();
    crossed.tenant_id = foreign.tenant_id.to_string();
    let mut tx = begin_read_tx(&host.runtime, &crossed).await?;
    let visible: i64 = sqlx::query_scalar("SELECT count(*) FROM finbridge_acc62_recon")
        .fetch_one(tx.conn())
        .await?;
    assert_eq!(visible, 0);
    tx.rollback().await?;
    for (tenant, org, code) in [
        (&c.tenant_id, &sibling.org_id, "42501"),
        (&foreign.tenant_id, &c.org_id, "42501"),
        (&c.tenant_id, &c.org_id, "23503"),
    ] {
        let mut tx = begin_write_tx(&host.runtime, &scope).await?;
        let error=sqlx::query("INSERT INTO finbridge_acc62_recon
            (id,org_id,tenant_id,stream_id,cursor_seq,effect_version,currency,signed_checkpoint_jcs,
             subledger_exposure_minor,subledger_open_ar_minor,gl_saldo_dt_6201_minor,gl_net_fx_reval_6201_minor,
             quarantine_ar_delta_minor,delta_6201_minor,subledger_unapplied_cash_minor,gl_saldo_kt_6202_minor,
             quarantine_cash_delta_minor,delta_6202_minor,is_zero_delta_verified,checked_at_utc_ms)
            VALUES('ext_01J00000000000000000000015',$1,$2,'ext_01J00000000000000000000016',49,49,'RUB','{}',0,4,4,0,0,0,47,47,0,0,true,110)")
            .bind(org.as_str()).bind(tenant.as_str()).execute(tx.conn()).await.err().ok_or("cross-scope insert succeeded")?;
        assert_eq!(
            error.as_database_error().and_then(|e| e.code()).as_deref(),
            Some(code),
            "{error}"
        );
        tx.rollback().await?;
    }
    Ok(())
}

// Hold the same transaction lock used by both application paths until two
// distinct PG backends are queued. No scheduling assumptions or sleeps.
async fn contend(host: &Host) -> TestResult {
    use aifina_store_pg::{TenantPrologueCtx, begin_write_tx};
    use aifina_store_sqlite::adapters::finbridge::{fixtures::facts::*, service::SignedCheckpoint};
    use tokio::{
        sync::Barrier,
        time::{Duration, timeout},
    };
    let c = TenantCtx {
        actor_kind: ActorKind::Service,
        correlation_id: aifina_core::CommandReceiptId::generate(),
        ..host.ctx.clone()
    };
    let signer = SigningKey::from_bytes(&[13; 32]);
    let svc = service(&c, &signer);
    let proof:String=sqlx::query_scalar("SELECT signed_checkpoint_jcs FROM finbridge_acc62_recon WHERE cursor_seq=50 AND effect_version=51").fetch_one(&host.owner).await?;
    let stored: Value = serde_json::from_str(&proof)?;
    let checkpoint: SignedCheckpoint = serde_json::from_value(stored["exchange"].clone())?;
    let duplicate = signed_fact(&signer, 50, 0, |f| {
        f["cursorSeq"] = json!("51");
        f["money"]["amount"] = json!("0.01");
        f["taxContext"]["vatRateCode"] = json!("VAT_22_122");
    });
    let mut gate = begin_write_tx(
        &host.runtime,
        &TenantPrologueCtx::from_verified_tenant_ctx(&c, 1, false)?,
    )
    .await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1),hashtext('finbridge.period.close'))")
        .bind(c.org_id.as_str())
        .execute(gate.conn())
        .await?;
    let start = Barrier::new(3);
    let observe = async {
        start.wait().await;
        loop {
            let waiting:i64=sqlx::query_scalar("SELECT count(DISTINCT w.pid) FROM pg_locks w JOIN pg_locks g
                USING(database,classid,objid,objsubid,locktype) WHERE g.pid=pg_backend_pid() AND g.granted
                AND w.locktype='advisory' AND NOT w.granted AND g.objid=hashtext('finbridge.period.close')::oid")
                .fetch_one(gate.conn()).await?;
            if waiting == 2 {
                break;
            }
            tokio::task::yield_now().await;
        }
        gate.rollback().await?;
        TestResult::Ok(())
    };
    let writer = async {
        start.wait().await;
        svc.dispatch(&host.bus, &c, INGEST, duplicate).await
    };
    let reconcile = async {
        start.wait().await;
        svc.record_checkpoint(&host.bus, &c, checkpoint).await
    };
    // Bound the wait for two lock contenders separately from rechecking
    // all fifty signed facts after the gate opens.
    let contenders = async {
        timeout(Duration::from_secs(45), observe)
            .await
            .map_err(|_| "writer and reconciliation did not queue on the period lock")?
    };
    let (_, delivered, checked) = timeout(Duration::from_secs(120), async {
        tokio::try_join!(contenders, async { TestResult::Ok(writer.await?) }, async {
            TestResult::Ok(reconcile.await)
        })
    })
    .await
    .map_err(|_| "PG writer and checkpoint did not finish after lock release")??;
    assert_eq!(delivered.data["outcome"], "DUPLICATE");
    match checked {
        Ok(r) => assert_eq!(r.data["outcome"], "VERIFIED"),
        Err(e) => assert_eq!(
            (e.status, e.code.as_str(), e.detail.as_str()),
            (
                409,
                "aifina.finbridge.storage",
                "checkpoint snapshot changed"
            )
        ),
    }
    let current = svc
        .inspect(&host.query, &c, json!({"currency":"RUB"}))
        .await?
        .data;
    assert_eq!(current["processed"], "51");
    assert_eq!(current["effectVersion"], "52");
    assert_eq!(current["syncStatus"], "SUBLEDGER_SYNC_STALE");
    assert!(current["checkpoint"].is_null());
    Ok(())
}
