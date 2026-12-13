//! Persona projections through the native opaque handle and its encrypted store.
#![forbid(unsafe_code)]
#[expect(
    unused_macros,
    reason = "Use typed envelopes and the full schema response"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "../../aifina-api/tests/support/persona_cash.rs"]
mod persona_cash;
use aifina_client_bridge::api::*;
use aifina_testkit::document_scenario::Call;
use journal_host::*;
use persona_cash::*;
use serde_json::json;

#[tokio::test]
async fn native_screens_preserve_net_reserves_after_reopen() -> Check {
    let (_root, dir, seal, org, init) = initialize().await?;
    let core = init.core;
    let day = today()?;
    let (sql, credit) = facts(&org, day)?;
    {
        let (host, _, _, _) = core.settlement_ports();
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
            VALUES(?1,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",[org.as_str()])?;
        db.execute_batch(&sql)?;
        tx.commit()?;
    }
    dispatch_command(&core, envelope(&org, credit)?).await?;
    let (_, _, q, ctx) = core.settlement_ports();
    permissions(&q, &ctx?, day).await?;
    drop(q);
    let unsigned = Call::new(
        "bank.push_payment_order_draft",
        "owner-without-proof",
        json!({"orderId":"pay_01J00000000000000000000042","amount":{"minor":"215","currency":"RUB"},"payeeAccount20":"12345678901234567890"}),
    );
    let err = dispatch_command(&core, envelope(&org, unsigned)?)
        .await
        .err()
        .ok_or("unsigned push accepted")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (403, "aifina.auth.ai_execution_forbidden"),
        "{err:?}"
    );
    {
        let (host, _, _, _) = core.settlement_ports();
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM bnk_sync_job WHERE org_id=?1 AND job_kind='DRAFT'",
                [org.as_str()],
                |r| r.get::<_, i64>(0)
            )?,
            0
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r
                .get::<_, i64>(
                0
            ))?,
            0
        );
        assert_eq!(
            db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
            "ok"
        );
        tx.commit()?;
    }
    let verify = async |core: &flutter_rust_bridge::RustOpaqueNom<AifinaLocalCore>| -> Check {
        for key in [CHIEF, OWNER] {
            let raw = fetch_ui_schema_v2(core, key.into()).await?;
            page(raw.as_bytes(), key)?;
        }
        shutdown_graceful(core, 5000).await?;
        Ok(())
    };
    verify(&core).await?;
    drop(core);
    let reopened = open_local_core(
        dir,
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
        seal,
    )
    .await?;
    verify(&reopened).await
}
