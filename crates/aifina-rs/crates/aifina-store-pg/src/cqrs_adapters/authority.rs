use crate::placement_router::PlacementRouter;
use crate::pool_factory::PgStoreError;
use crate::tenant_tx::TenantTx;
use aifina_core::{OrgId, ProblemDetails, ProblemViolation, TenantCtx};
use aifina_ports::CommandEnvelope;
use serde_json::Value;
use std::collections::BTreeSet;

pub(super) async fn enforce_partner_tx2_tokens_in_tx(
    tx: &mut TenantTx<'_>,
    cp_pool: Option<&sqlx::PgPool>,
    org_id: &str,
    payload: &Value,
) -> Result<(), PgStoreError> {
    if let Some(tok_id) = payload
        .get("confirmationTokenId")
        .or_else(|| payload.get("boundConfirmationToken"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        crate::partners::verify_and_consume_confirmation_token_in_tx(tx, cp_pool, org_id, tok_id)
            .await?;
    }
    if let Some(grant_id) = payload
        .get("autonomyGrantId")
        .or_else(|| payload.get("agtGrantId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        crate::partners::verify_autonomy_grant_in_tx(tx, cp_pool, org_id, grant_id).await?;
    }
    Ok(())
}

/// Enforces non-disableable Art. 86 NK RF barriers (`SOD-08` cross-INN batch signing ban +
/// `ClientDirectEgressPolicy` + live `cp_partner_client_grant` MChD 003 check) directly on
/// [`CommandEnvelope`] dispatch so direct `CommandBus` callers cannot bypass HTTP middleware.
pub(super) async fn enforce_command_bus_art86_barriers(
    ctx: &TenantCtx,
    cmd: &CommandEnvelope,
    router: &PlacementRouter,
) -> Result<(), ProblemDetails> {
    let requires_targets = cmd.command_key == "bank.batch_sign_payment_orders";
    if requires_targets || cmd.payload.get("targets").is_some() {
        let raw_targets = cmd
            .payload
            .get("targets")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    "batch signing requires a non-empty `targets` array",
                )
            })?;
        if raw_targets.is_empty() {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "batch signing target list must contain at least one document",
            ));
        }

        let mut distinct_orgs = BTreeSet::new();
        let mut distinct_inns = BTreeSet::new();
        for (idx, item) in raw_targets.iter().enumerate() {
            let inn = item
                .get("inn")
                .and_then(Value::as_str)
                .map(str::trim)
                .ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        format!("targets[{idx}] missing string field `inn`"),
                    )
                })?;
            if !(inn.len() == 10 || inn.len() == 12) || !inn.bytes().all(|b| b.is_ascii_digit()) {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    format!("targets[{idx}] has invalid INN `{inn}` (expected 10 or 12 digits)"),
                ));
            }
            let target_org = match item.get("legalEntityId").and_then(Value::as_str) {
                Some(raw_org) => OrgId::parse(raw_org).map_err(|e| {
                    ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        format!("targets[{idx}] invalid legalEntityId: {e}"),
                    )
                })?,
                None => ctx.org_id.clone(),
            };
            distinct_orgs.insert(target_org.as_str().to_owned());
            distinct_inns.insert(inn.to_owned());
        }

        if distinct_orgs.len() > 1
            || distinct_inns.len() > 1
            || !distinct_orgs.contains(ctx.org_id.as_str())
        {
            let inns_csv = distinct_inns.into_iter().collect::<Vec<_>>().join(", ");
            let orgs_csv = distinct_orgs.into_iter().collect::<Vec<_>>().join(", ");
            return Err(ProblemDetails::from_code(
                "aifina.auth.tax_hygiene_cross_inn_ban",
                format!(
                    "SOD-08 (Art. 86 NK RF): batch signing across multiple legal entities/INNs is strictly prohibited (orgs=[{orgs_csv}], inns=[{inns_csv}])"
                ),
            )
            .with_violations(vec![ProblemViolation {
                field: "targets".to_owned(),
                code: "sod.tax_hygiene.no_batch_cross_inn_sign".to_owned(),
                message: "All documents in a single signing batch MUST belong to exactly one (org_id, inn) pair."
                    .to_owned(),
            }]));
        }
    }

    if let Some(mode_str) = cmd.payload.get("egressMode").and_then(Value::as_str) {
        match mode_str {
            "client_direct" => {}
            "dedicated_org_tunnel" | "shared_corporate_tunnel" => {
                let owner = cmd
                    .payload
                    .get("tunnelOwnerEntityId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        ProblemDetails::from_code(
                            "aifina.validation.invalid_payload",
                            format!("{mode_str} requires `tunnelOwnerEntityId`"),
                        )
                    })?;
                let parsed = OrgId::parse(owner).map_err(|e| {
                    ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        format!("invalid tunnelOwnerEntityId: {e}"),
                    )
                })?;
                if parsed != ctx.org_id {
                    return Err(ProblemDetails::from_code(
                        "aifina.auth.tax_hygiene_cross_inn_ban",
                        format!(
                            "independent legal entity `{}` cannot route direct bank/TKS session through foreign tunnel `{parsed}` (Art. 86 NK RF)",
                            ctx.org_id
                        ),
                    ));
                }
            }
            "partner_l0_gateway" => {
                let firm_id = cmd
                    .payload
                    .get("partnerFirmId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ProblemDetails::from_code(
                            "aifina.auth.mchd_required",
                            "partner_l0_gateway requires non-empty `partnerFirmId` and active MChD 003",
                        )
                    })?;
                let grant = router
                    .lookup_active_partner_client_grant(firm_id, ctx.org_id.as_str())
                    .await
                    .map_err(|e| e.to_problem_details())?;
                let valid = grant.as_ref().is_some_and(|g| {
                    g.status == "ACTIVE"
                        && g.mchd_registry_guid
                            .as_deref()
                            .map(str::trim)
                            .is_some_and(|m| {
                                m.len() >= 8 && m.bytes().all(|b| b.is_ascii_graphic())
                            })
                });
                if !valid {
                    return Err(ProblemDetails::from_code(
                        "aifina.auth.mchd_required",
                        format!(
                            "L0 partner gateway `{firm_id}` lacks an ACTIVE cp_partner_client_grant with valid MChD 003 for org `{}`",
                            ctx.org_id
                        ),
                    ));
                }
            }
            other => {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    format!("unknown egressMode `{other}`"),
                ));
            }
        }
    }

    Ok(())
}
