//! Licensed command bus and tax personas shared by signed settlement scenarios.
use super::{
    TestResult,
    finbridge_host::{FixtureDb, Host},
};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_sqlite::adapters::finbridge::fixtures::Case;
use aifina_testkit::finbridge::{AccountingSetup, SettlementSetup};

// The shared setup spans chart management, publishing and provisioning.
// Dispatch under the appropriate PG persona for each real command.
pub(super) struct SetupBus<'a>(pub(super) &'a dyn CommandBus);
impl CommandBus for SetupBus<'_> {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> aifina_ports::BoxFuture<'a, Result<aifina_ports::CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            let mut actor = ctx.clone();
            if cmd.command_key == "tax.install_pack" {
                actor.active_role_id = "org_admin".into();
            }
            self.0.dispatch(&actor, cmd).await
        })
    }
}

pub(super) async fn seed(name: &'static str, case: Case) -> TestResult<(Host, String, i64)> {
    let host = Host::fresh(name).await?;
    let signed_at = jiff::Timestamp::now().as_second();
    let digest = SettlementSetup
        .seed(
            &FixtureDb::new(&host.owner, &host.ctx),
            &SetupBus(&host.bus),
            &host.ctx,
            case,
            signed_at,
        )
        .await?;
    Ok((host, digest, signed_at))
}
