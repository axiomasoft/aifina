use super::super::journal_host::initialize;
use aifina_core::{CommandReceiptId, OrgId, PrefixedUlid, TenantId};
use aifina_ports::CommandEnvelope;
use serde_json::json;

#[tokio::test]
async fn tenant_binding_precedes_receipt_and_mismatch_on_every_command()
-> Result<(), Box<dyn std::error::Error>> {
    let (_temp, _, _, org, init) = initialize().await?;
    let engine = &init.core.engine;
    let ctx = engine.local_tenant_context(CommandReceiptId::generate())?;
    let bus = engine.command_bus.as_ref();
    let id = PrefixedUlid::generate("dir")?;
    let command = |name: &str| CommandEnvelope {
        command_key: "org.direction.create".into(),
        idempotency_key: "direction-owner-replay".into(),
        payload: json!({"id":id,"name":name}),
    };
    let first = bus.dispatch(&ctx, command("Operations")).await?;
    let replay = bus.dispatch(&ctx, command("Operations")).await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(first.cmd_receipt_id, replay.cmd_receipt_id);
    assert_eq!(
        bus.dispatch(&ctx, command("Changed"))
            .await
            .unwrap_err()
            .status,
        409
    );

    let mut other = ctx.clone();
    other.tenant_id = TenantId::generate();
    for name in ["Operations", "Changed"] {
        let err = bus.dispatch(&other, command(name)).await.unwrap_err();
        assert_eq!(
            (err.status, err.code.as_str()),
            (403, "aifina.authz.access_denied")
        );
    }
    let mut unrelated = ctx.clone();
    unrelated.org_id = OrgId::generate();
    unrelated.tenant_id = TenantId::parse(&format!(
        "{}_{}",
        TenantId::PREFIX,
        &unrelated.org_id.as_str()[4..]
    ))?;
    assert_eq!(
        bus.dispatch(&unrelated, command("Operations"))
            .await
            .unwrap_err()
            .status,
        403
    );

    let tx = engine.host.begin_immediate_write().await?;
    tx.conn()?.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",[org.as_str(),other.tenant_id.as_str()])?;
    tx.commit()?;
    assert_eq!(
        bus.dispatch(&ctx, command("Operations"))
            .await
            .unwrap_err()
            .status,
        403
    );
    crate::api::shutdown_graceful(&init.core, 5000).await?;
    Ok(())
}
