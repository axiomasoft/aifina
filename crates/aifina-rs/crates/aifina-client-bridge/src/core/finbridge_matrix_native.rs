use super::*;
use aifina_store_sqlite::adapters::finbridge::fixtures::{Case, Database, Result, matrix};
use aifina_testkit::finbridge::{AccountingSetup, SettlementSetup};
#[tokio::test]
async fn signed_bus_accounting_matrix_osno() -> Result<()> {
    for case in matrix::OSNO_CASES {
        native(case).await?;
    }
    Ok(())
}

#[tokio::test]
async fn signed_bus_accounting_matrix_usn() -> Result<()> {
    native(Case::Usn).await
}

async fn native(case: Case) -> Result<()> {
    let (_dir, _, _, org, init) = initialize().await?;
    let engine = &init.core.engine;
    let ctx = engine.local_tenant_context(CommandReceiptId::generate())?;
    engine.host.execute(&format!("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES('{org}','{}',1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{{}}')", ctx.tenant_id)).await?;
    matrix::exercise(
        &SettlementSetup,
        engine.host.as_ref(),
        engine.command_bus.as_ref(),
        &NativeSemanticQuery(engine.host.clone()),
        ctx,
        case,
    )
    .await
}

#[tokio::test]
async fn signed_checkpoint_and_close() -> Result<()> {
    native(Case::Checkpoint).await
}

pub(super) async fn provision(engine: &crate::core::LocalCoreEngine) -> Result<()> {
    let owner = engine.local_tenant_context(CommandReceiptId::generate())?;
    SettlementSetup
        .seed(
            engine.host.as_ref(),
            engine.command_bus.as_ref(),
            &owner,
            Case::Checkpoint,
            jiff::Timestamp::now().as_second(),
        )
        .await?;
    Ok(())
}
