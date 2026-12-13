//! Ordered admission shared by special commands and the transactional dispatcher.
use super::super::authority::enforce_command_bus_art86_barriers;
use super::{
    CommandEnvelope, PgCommandBus, ProblemDetails, TenantCtx, current_pg_sandbox_mode,
    legal_evidence,
};

/// Checks that must run inside the write transaction, before claiming the lease.
#[derive(Clone, Copy)]
pub(super) struct Admission {
    pub(super) verify_tax_org: bool,
}

impl PgCommandBus {
    pub(super) async fn admit(
        &self,
        ctx: &TenantCtx,
        cmd: &CommandEnvelope,
    ) -> Result<Admission, ProblemDetails> {
        aifina_store_sqlite::adapters::sibling::admit_unsigned_command(&cmd.command_key)?;
        crate::adapters::finbridge::authorize(ctx, &cmd.command_key)?;
        use aifina_store_sqlite::adapters::agent_events;
        use aifina_store_sqlite::adapters::scenario;
        if let Some(ability) = legal_evidence::command_ability(&cmd.command_key) {
            if current_pg_sandbox_mode() {
                return Err(aifina_store_sqlite::adapters::hitl::denied());
            }
            aifina_tax::adapters::dispatch::authorize(ctx, Some(ability), false)?;
        }
        if scenario::command(&cmd.command_key) {
            if current_pg_sandbox_mode() {
                return Err(aifina_store_sqlite::adapters::hitl::denied());
            }
            aifina_tax::adapters::dispatch::authorize(
                ctx,
                scenario::ability(&cmd.command_key),
                false,
            )?;
        }
        if cmd.command_key == aifina_store_sqlite::adapters::assistant_metering::WRITE {
            aifina_store_sqlite::adapters::assistant_metering::authorize()?;
        }
        if cmd.command_key == agent_events::RECORD {
            agent_events::Evidence::current(|_| ())?;
        }
        crate::adapters::ru_tks::approval::check(
            &cmd.command_key,
            ctx,
            &cmd.payload,
            jiff::Timestamp::now().as_second(),
        )?;
        if aifina_migration::opening::command(&cmd.command_key) {
            aifina_migration::opening::admit(ctx, &cmd.command_key, false)?;
            if current_pg_sandbox_mode() {
                return Err(ProblemDetails::from_code(
                    "aifina.authz.access_denied",
                    "migration requires live organization",
                )
                .with_status(403));
            }
        }
        aifina_store_sqlite::engines::check_register_scope(ctx, &cmd.command_key)?;
        let tax_ability = crate::adapters::tax::command_ability(&cmd.command_key)
            .or((cmd.command_key == "coa.profile.bootstrap").then_some("ledger.coa.manage"))
            .or_else(|| crate::adapters::ru_vat::command_ability(&cmd.command_key))
            .or_else(|| crate::adapters::ru_regimes::command_ability(&cmd.command_key));
        if let Some(ability) = tax_ability {
            aifina_tax::adapters::dispatch::authorize(ctx, Some(ability), false)?;
        }
        if matches!(
            cmd.command_key.as_str(),
            "studio.schema.preview" | "studio.schema.publish" | "studio.schema.rollback"
        ) {
            let sandbox = current_pg_sandbox_mode();
            aifina_store_sqlite::adapters::metadata::studio_revision::authorize_write(
                ctx, sandbox, false,
            )?;
            aifina_studio::application::overlay_sandbox::RevisionCommand::parse(
                &cmd.command_key,
                &cmd.payload,
                sandbox,
            )?;
        }
        // Non-disableable Art. 86 NK RF (`SOD-08` cross-INN batch signing ban +
        // `ClientDirectEgressPolicy` + live `cp_partner_client_grant` MChD 003 check)
        // enforced directly at the CommandBus boundary regardless of caller transport!
        enforce_command_bus_art86_barriers(ctx, cmd, &self.router).await?;

        aifina_store_sqlite::engines::ukep::admit(
            ctx,
            &cmd.command_key,
            &cmd.payload,
            jiff::Timestamp::now().as_millisecond(),
        )?;
        Ok(Admission {
            verify_tax_org: tax_ability.is_some(),
        })
    }
}
