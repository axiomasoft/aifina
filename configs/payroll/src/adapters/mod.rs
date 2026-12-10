//! Host-injectable [`PayrollCommandHandler`] adapter bridging `configs/payroll` into PG & SQLite.

use std::sync::Arc;

use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_ports::ports::payroll::adjustment::{AdjustmentPlan, AdjustmentSnapshot};
use aifina_ports::ports::payroll::{
    DynAsyncPayrollRepo, DynSyncPayrollRepo, Efs1DeliveryClaims, PayrollCommandHandler,
    VerifiedNpdReceiptRecord,
};
use aifina_ports::{BoxFuture, EgressPort};
use futures_util::FutureExt;

use crate::application::egress_verify::{
    ConfirmNpdReceiptCommand, PreparedSubmitSignedEfs1, confirm_npd_receipt_via_egress,
    deliver_efs1_via_egress,
};
use crate::application::hr::{
    CreateStaffingSlotCommand, HireEmploymentCommand, HrVaultKeys, SubmitSignedEfs1Command,
    TerminateEmploymentCommand, create_staffing_slot, hire_employment, submit_signed_efs1,
    terminate_employment,
};
use crate::application::payroll::{
    ImportZupReflectionCommand, PostPayrollLiteCommand, calculate_salary_only,
    import_zup_reflection, post_payroll_lite, store_verified_npd_receipt,
};
use crate::domain::{SalaryProrationInput, payroll_err};
use crate::ports::{AsyncRepoAdapter, PayrollRepo, SyncRepoAdapter};

/// Production payroll command handler assembled by `aifina-api` and `aifina-client-bridge`.
#[derive(Clone)]
pub struct PayrollHandler {
    keys: HrVaultKeys,
    egress: Option<Arc<dyn EgressPort>>,
    standalone: bool,
}

impl PayrollHandler {
    /// Creates a handler bound to host-provisioned HR vault keys (fail-closed egress until configured).
    #[must_use]
    pub fn new(keys: HrVaultKeys) -> Self {
        Self {
            keys,
            egress: None,
            standalone: false,
        }
    }

    /// Binds the verified standalone owner persona supplied by the native authority.
    #[must_use]
    pub fn for_local_core(keys: HrVaultKeys) -> Self {
        Self {
            standalone: true,
            ..Self::new(keys)
        }
    }

    /// Attaches a controlled [`EgressPort`] for FNS NPD receipt confirmation and SFR EFS-1 delivery.
    #[must_use]
    pub fn with_egress(mut self, egress: Arc<dyn EgressPort>) -> Self {
        self.egress = Some(egress);
        self
    }

    /// Returns the host HR vault & step-up key bundle.
    #[must_use]
    pub fn keys(&self) -> &HrVaultKeys {
        &self.keys
    }
}

/// Checks the active server persona before accessing a protected external payroll command or its receipt.
pub fn authorize_server_egress(ctx: &TenantCtx, key: &str) -> Result<(), ProblemDetails> {
    if !aifina_ports::ports::payroll::uses_controlled_egress(key) {
        return Ok(());
    }
    let permission = payroll_command_ability(key).and_then(aifina_authz::lookup_ability);
    let persona = aifina_authz::PersonaId::parse(&ctx.active_role_id);
    if persona
        .zip(permission)
        .is_some_and(|(p, a)| p.spec().ability_mask.contains_bit(a.bit_index))
    {
        return Ok(());
    }
    Err(payroll_err(
        "aifina.authz.access_denied",
        "Active role lacks the payroll egress capability",
        403,
    ))
}

/// Static ability map for HR & payroll write commands.
#[must_use]
pub fn payroll_command_ability(key: &str) -> Option<&'static str> {
    match key {
        "hr.staffing_slot.create"
        | "hr.order.hire"
        | "hr.order.terminate"
        | "hr.efs1.submit_signed" => Some("hr.order.manage"),
        "payroll.run.calculate" => Some("payroll.run.calculate"),
        "payroll.retro.recalculate"
        | "payroll.average_earnings.post"
        | "payroll.tranche.post"
        | "payroll.run.post"
        | "payroll.npd.confirm_receipt"
        | "payroll.zup.import_reflection" => Some("payroll.run.post"),
        _ => None,
    }
}

/// Static query ability map for HR & payroll read views.
#[must_use]
pub fn payroll_query_ability(key: &str) -> Option<&'static str> {
    match key {
        "hr.person.read" | "hr.employment.list" | "hr.efs1.outbox" => Some("hr.employee.read"),
        "payroll.summary.read" => Some("payroll.summary.read"),
        "payroll.register.read" | "hr.pii_vault.reveal" => Some("payroll.sensitive.read"),
        _ => None,
    }
}

fn parse<T: serde::de::DeserializeOwned>(raw: &str, k: &str) -> Result<T, ProblemDetails> {
    serde_json::from_str(raw).map_err(|e| {
        payroll_err(
            "aifina.validation.invalid_payload",
            format!("{k}: {e}"),
            422,
        )
    })
}

async fn dispatch_inner<R: PayrollRepo>(
    keys: &HrVaultKeys,
    ctx: &TenantCtx,
    repo: &mut R,
    key: &str,
    raw: &str,
    now: i64,
) -> Result<Option<String>, ProblemDetails> {
    let out = match key {
        "hr.staffing_slot.create" => {
            let id = create_staffing_slot(repo, parse::<CreateStaffingSlotCommand>(raw, key)?, now)
                .await?;
            canonicalize_jcs_string(&serde_json::json!({"staffingSlotId": id}))
        }
        "hr.order.hire" => {
            let r = hire_employment(
                repo,
                ctx,
                keys,
                parse::<HireEmploymentCommand>(raw, key)?,
                now,
            )
            .await?;
            canonicalize_jcs_string(&r)
        }
        "hr.order.terminate" => {
            let id =
                terminate_employment(repo, parse::<TerminateEmploymentCommand>(raw, key)?, now)
                    .await?;
            canonicalize_jcs_string(&serde_json::json!({"efs1OutboxId": id}))
        }
        "hr.efs1.submit_signed" => {
            let prepared = parse::<PreparedSubmitSignedEfs1>(raw, key)?;
            let delivery_id = prepared.delivery.delivery_receipt_id.clone();
            let id = submit_signed_efs1(repo, ctx, keys, prepared, now).await?;
            canonicalize_jcs_string(&serde_json::json!({
                "efs1OutboxId": id,
                "status": "SIGNED_SENT",
                "deliveryReceiptId": delivery_id,
            }))
        }
        "payroll.npd.confirm_receipt" => {
            let rec = parse::<VerifiedNpdReceiptRecord>(raw, key)?;
            let r = store_verified_npd_receipt(repo, ctx, keys, rec, now).await?;
            canonicalize_jcs_string(&r)
        }
        "payroll.run.calculate" => {
            canonicalize_jcs_string(&calculate_salary_only(&parse::<SalaryProrationInput>(
                raw, key,
            )?)?)
        }
        "payroll.run.post" => {
            let cmd: PostPayrollLiteCommand = parse(raw, key)?;
            if cmd.is_retro_delta
                || cmd.displaces_entry_id.is_some()
                || cmd.in_period_month != cmd.for_period_month
            {
                use crate::ports::{PayrollRepoAnswer, PayrollRepoQuery};
                if matches!(repo.query(PayrollRepoQuery::LoadEngineMode).await?, PayrollRepoAnswer::EngineMode(mode) if mode == "M1_LITE")
                {
                    return Err(payroll_err(
                        "aifina.payroll.m1_retro_forbidden",
                        "ERR_PAY_M1_RETRO_FORBIDDEN",
                        422,
                    ));
                }
                return Err(crate::domain::invalid(
                    "retro posting requires a verified revision",
                ));
            }
            let r = post_payroll_lite(repo, ctx, keys, cmd, now).await?;
            canonicalize_jcs_string(&r)
        }
        "payroll.zup.import_reflection" => {
            let r =
                import_zup_reflection(repo, parse::<ImportZupReflectionCommand>(raw, key)?, now)
                    .await?;
            canonicalize_jcs_string(&r)
        }
        _ => return Ok(None),
    };
    out.map(Some)
        .map_err(|e| payroll_err("aifina.payroll.serialize_failed", e.to_string(), 500))
}

impl PayrollCommandHandler for PayrollHandler {
    fn plan_adjustment(
        &self,
        snapshot: &AdjustmentSnapshot<'_>,
    ) -> Result<AdjustmentPlan, ProblemDetails> {
        crate::application::adjustment::calculate(snapshot)
    }

    fn authorize_egress(&self, ctx: &TenantCtx, key: &str) -> Result<(), ProblemDetails> {
        if self.standalone && ctx.active_role_id == "standalone_owner" {
            return Ok(());
        }
        authorize_server_egress(ctx, key)
    }

    fn ability(&self, key: &str) -> Option<&'static str> {
        payroll_command_ability(key)
    }

    fn redaction_key_material(&self) -> Option<[u8; 32]> {
        Some(self.keys.attestation_secret)
    }

    fn pre_tx_prepare<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        key: &'a str,
        raw: &'a str,
        now_ms: i64,
        claims: &'a dyn Efs1DeliveryClaims,
    ) -> BoxFuture<'a, Result<Option<String>, ProblemDetails>> {
        Box::pin(async move {
            match key {
                "payroll.npd.confirm_receipt" => {
                    let cmd: ConfirmNpdReceiptCommand = parse(raw, key)?;
                    let rec = confirm_npd_receipt_via_egress(
                        self.egress.as_deref(),
                        &self.keys,
                        ctx,
                        cmd,
                        now_ms,
                    )
                    .await?;
                    let jcs = canonicalize_jcs_string(&rec).map_err(|e| {
                        payroll_err("aifina.payroll.serialize_failed", e.to_string(), 500)
                    })?;
                    Ok(Some(jcs))
                }
                "hr.efs1.submit_signed" => {
                    let cmd: SubmitSignedEfs1Command = parse(raw, key)?;
                    let prepared = deliver_efs1_via_egress(
                        self.egress.as_deref(),
                        &self.keys,
                        ctx,
                        cmd,
                        now_ms,
                        claims,
                    )
                    .await?;
                    let jcs = canonicalize_jcs_string(&prepared).map_err(|e| {
                        payroll_err("aifina.payroll.serialize_failed", e.to_string(), 500)
                    })?;
                    Ok(Some(jcs))
                }
                _ => Ok(None),
            }
        })
    }

    fn dispatch_async<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        repo: &'a mut dyn DynAsyncPayrollRepo,
        key: &'a str,
        raw: &'a str,
        now: i64,
    ) -> BoxFuture<'a, Result<Option<String>, ProblemDetails>> {
        Box::pin(async move {
            let mut ad = AsyncRepoAdapter(repo);
            dispatch_inner(&self.keys, ctx, &mut ad, key, raw, now).await
        })
    }

    fn dispatch_sync(
        &self,
        ctx: &TenantCtx,
        repo: &mut dyn DynSyncPayrollRepo,
        key: &str,
        raw: &str,
        now: i64,
    ) -> Result<Option<String>, ProblemDetails> {
        let mut ad = SyncRepoAdapter(repo);
        dispatch_inner(&self.keys, ctx, &mut ad, key, raw, now)
            .now_or_never()
            .ok_or_else(|| payroll_err("aifina.payroll.sync_yield", "sync yield", 500))?
    }
}
