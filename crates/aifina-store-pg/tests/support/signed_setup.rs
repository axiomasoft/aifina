//! Licensed command bus and tax personas shared by signed settlement scenarios.
use super::{
    TestResult,
    finbridge_host::{FixtureDb, Host},
    journal_host, licensed_bus,
};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_sqlite::adapters::finbridge::fixtures::Case;
use aifina_testkit::finbridge::{AccountingSetup, SettlementSetup};

// The shared setup spans chart management, publishing and provisioning.
// Dispatch under the appropriate PG persona for each real command.
pub(super) struct SetupBus<'a>(pub(super) &'a aifina_store_pg::PgCommandBus);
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

pub(super) fn licensed(mut host: Host) -> TestResult<Host> {
    let router = journal_host::placement(&host.runtime, &[&host.ctx]);
    host.bus = licensed_bus::licensed_bus(host.bus, router)?;
    Ok(host)
}

pub(super) async fn seat(
    host: &Host,
) -> TestResult<aifina_ports::licensing::seat_lease::SeatLeaseGrant> {
    let grant = host
        .bus
        .dispatch(
            &host.ctx,
            CommandEnvelope {
                command_key: "lic.seat.acquire".into(),
                idempotency_key: aifina_core::CommandReceiptId::generate().to_string(),
                payload: serde_json::json!({"productCode":aifina_licensing::PRODUCT_CODE,
            "executionContextId":"settlement","clientKind":"kiosk_pos"}),
            },
        )
        .await?;
    Ok(serde_json::from_value(grant.data)?)
}

pub(super) async fn seed(name: &'static str, case: Case) -> TestResult<(Host, String, i64)> {
    let host = licensed(Host::fresh(name).await?)?;
    licensed_bus::activate_license(&host.bus, &host.ctx, 1).await?;
    let signed_at = jiff::Timestamp::now().as_second();
    let digest = aifina_store_pg::licensing::seat_lease_repo::with_seat_grant(
        Some(seat(&host).await?),
        SettlementSetup.seed(
            &FixtureDb::new(&host.owner, &host.ctx),
            &SetupBus(&host.bus),
            &host.ctx,
            case,
            signed_at,
        ),
    )
    .await?;
    Ok((host, digest, signed_at))
}
