//! Barrier 5 (`PdpAndRlsPrologueLayer`): canonical 8-GUC `RlsPrologue8Guc` construction from
//! validated authorization & placement context + live Art. 86 NK RF (`SOD-08` / MChD 003) gate.

use aifina_core::{OrgId, ProblemDetails, TenantCtx};
use aifina_store_pg::{
    PgStoreError, TenantPrologueCtx, TenantTxPrologue, canonicalize_active_persona,
};
use axum::http::Method;
use serde_json::Value;

use crate::router::ApiState;
use crate::tenancy::{
    ClientDirectEgressPolicy, EgressMode, EgressRouteRequest, SignableTarget, SodGovernanceMode,
    TaxHygieneArt86Guard,
};

/// Canonical 8-GUC transaction prologue descriptor attached by Barrier 5 for `TenantTx`
/// (`DDL 00 §3.2`, `P2.2 §3.3`, R1 Contract Precision Addendum).
///
/// Maps 1:1 in exact order to `$1..$8` `axioma.*` local GUCs:
/// 1. `axioma.tenant_id`
/// 2. `axioma.org_id`
/// 3. `axioma.actor_id`
/// 4. `axioma.active_persona`
/// 5. `axioma.visible_direction_ids`
/// 6. `axioma.read_sensitive`
/// 7. `axioma.sandbox`
/// 8. `axioma.placement_epoch`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RlsPrologue8Guc {
    /// `$1`: `axioma.tenant_id` (`ten_...`).
    pub tenant_id: String,
    /// `$2`: `axioma.org_id` (`org_...`).
    pub org_id: String,
    /// `$3`: `axioma.actor_id` (`usr_...` or `sys:<worker>`).
    pub actor_id: String,
    /// `$4`: `axioma.active_persona` (`|active_persona| == 1`).
    pub active_persona: String,
    /// `$5`: `axioma.visible_direction_ids` (`""` = none, `"*"` = all, or CSV of `dir_...`).
    pub visible_direction_ids: String,
    /// `$6`: `axioma.read_sensitive`.
    pub read_sensitive: bool,
    /// `$7`: `axioma.sandbox`.
    pub sandbox: bool,
    /// `$8`: `axioma.placement_epoch` (`>= 1`).
    pub placement_epoch: i64,
}

impl RlsPrologue8Guc {
    /// Converts this Barrier-5 descriptor into a validated [`TenantPrologueCtx`] for `TenantTx`.
    pub fn to_tenant_prologue_ctx(&self) -> Result<TenantPrologueCtx, PgStoreError> {
        let ctx = TenantPrologueCtx {
            tenant_id: self.tenant_id.clone(),
            org_id: self.org_id.clone(),
            actor_id: self.actor_id.clone(),
            active_persona: self.active_persona.clone(),
            visible_direction_ids: self.visible_direction_ids.clone(),
            read_sensitive: self.read_sensitive,
            sandbox: self.sandbox,
            placement_epoch: self.placement_epoch,
        };
        ctx.validate()?;
        Ok(ctx)
    }

    /// Converts this Barrier-5 descriptor into a full [`TenantTxPrologue`] with explicit write flag.
    pub fn to_tenant_tx_prologue(&self, is_write: bool) -> Result<TenantTxPrologue, PgStoreError> {
        let ctx = self.to_tenant_prologue_ctx()?;
        Ok(if is_write {
            TenantTxPrologue::write(ctx)
        } else {
            TenantTxPrologue::read(ctx)
        })
    }
}

/// Constructs and validates all 8 canonical `axioma.*` GUCs from server-verified [`TenantCtx`],
/// server-verified sandbox state, and `PlacementRouter` placement epoch.
///
/// Empty `visible_direction_ids` is preserved verbatim (`""`) and NEVER expanded to `"*"`.
pub fn build_validated_8guc_prologue(
    tenant_ctx: &TenantCtx,
    sandbox: bool,
    placement_epoch: i64,
) -> Result<RlsPrologue8Guc, ProblemDetails> {
    let prologue = RlsPrologue8Guc {
        tenant_id: tenant_ctx.tenant_id.to_string(),
        org_id: tenant_ctx.org_id.to_string(),
        actor_id: tenant_ctx.actor_id.to_string(),
        active_persona: canonicalize_active_persona(&tenant_ctx.active_role_id),
        visible_direction_ids: tenant_ctx.visible_direction_ids.clone(),
        read_sensitive: tenant_ctx.read_sensitive,
        sandbox,
        placement_epoch,
    };
    prologue
        .to_tenant_prologue_ctx()
        .map_err(|e| e.to_problem_details())?;
    Ok(prologue)
}

/// Enforces Art. 86 NK RF (`SOD-08` cross-INN batch signing ban + `ClientDirectEgressPolicy` +
/// live Control Plane `L0` partner MChD 003 gateway check) inside Barrier 5 of the live Tower pipeline.
pub async fn enforce_tax_hygiene_art86_barrier(
    state: &ApiState,
    method: &Method,
    path: &str,
    tenant_ctx: &TenantCtx,
    parsed_body: &Value,
) -> Result<(), ProblemDetails> {
    if *method != Method::POST {
        return Ok(());
    }

    // 1. Non-disableable SOD-08 batch cross-INN signing ban (applies to batch-sign and any
    //    payment/reporting command supplying a `targets` array).
    if path == "/api/v1/bank/payment-orders/batch-sign"
        || (path.ends_with("/push-draft") && parsed_body.get("targets").is_some())
        || (path == "/api/v1/statutory/reports/submit" && parsed_body.get("targets").is_some())
    {
        let mode = match parsed_body
            .get("governanceMode")
            .and_then(Value::as_str)
            .unwrap_or("CONTROLLED_MATRIX")
        {
            "SOLO_FASTTRACK" => SodGovernanceMode::SoloFasttrack,
            _ => SodGovernanceMode::ControlledMatrix,
        };

        let raw_targets = parsed_body
            .get("targets")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    "batch signing requires a non-empty `targets` array",
                )
            })?;

        let mut targets = Vec::with_capacity(raw_targets.len());
        for (idx, item) in raw_targets.iter().enumerate() {
            let inn = item
                .get("inn")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        format!("targets[{idx}] missing string field `inn`"),
                    )
                })?
                .to_owned();
            let document_id = item
                .get("documentId")
                .and_then(Value::as_str)
                .unwrap_or("doc_unknown")
                .to_owned();
            let document_kind = item
                .get("documentKind")
                .and_then(Value::as_str)
                .unwrap_or("payment_order")
                .to_owned();
            let target_org = match item.get("legalEntityId").and_then(Value::as_str) {
                Some(raw_org) => OrgId::parse(raw_org).map_err(|e| {
                    ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        format!("targets[{idx}] invalid legalEntityId: {e}"),
                    )
                })?,
                None => tenant_ctx.org_id.clone(),
            };
            targets.push(SignableTarget {
                org_id: target_org,
                inn,
                document_id,
                document_kind,
            });
        }

        TaxHygieneArt86Guard::assert_single_org_batch_sign(
            &targets,
            mode,
            &tenant_ctx.active_role_id,
        )?;
    }

    // 2. ClientDirectEgressPolicy + L0 Partner Gateway MChD 003 gate on statutory/bank egress.
    if (path == "/api/v1/statutory/reports/submit"
        || path.ends_with("/push-draft")
        || path == "/api/v1/bank/payment-orders/batch-sign"
        || parsed_body.get("egressMode").is_some())
        && let Some(mode_str) = parsed_body.get("egressMode").and_then(Value::as_str)
    {
        let (egress_mode, partner_firm_id_opt) = match mode_str {
            "client_direct" => (EgressMode::ClientDirect, None),
            "dedicated_org_tunnel" => {
                let owner = parsed_body
                    .get("tunnelOwnerEntityId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        ProblemDetails::from_code(
                            "aifina.validation.invalid_payload",
                            "dedicated_org_tunnel requires `tunnelOwnerEntityId`",
                        )
                    })?;
                let parsed = OrgId::parse(owner).map_err(|e| {
                    ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        format!("invalid tunnelOwnerEntityId: {e}"),
                    )
                })?;
                (
                    EgressMode::DedicatedOrgTunnel {
                        tunnel_org_id: parsed,
                    },
                    None,
                )
            }
            "shared_corporate_tunnel" => {
                let owner = parsed_body
                    .get("tunnelOwnerEntityId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        ProblemDetails::from_code(
                            "aifina.validation.invalid_payload",
                            "shared_corporate_tunnel requires `tunnelOwnerEntityId`",
                        )
                    })?;
                let parsed = OrgId::parse(owner).map_err(|e| {
                    ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        format!("invalid tunnelOwnerEntityId: {e}"),
                    )
                })?;
                (
                    EgressMode::SharedCorporateTunnel {
                        owner_org_id: parsed,
                    },
                    None,
                )
            }
            "partner_l0_gateway" => {
                let firm_id = parsed_body
                        .get("partnerFirmId")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            ProblemDetails::from_code(
                                "aifina.auth.mchd_required",
                                "partner_l0_gateway requires non-empty `partnerFirmId` and active MChD 003",
                            )
                        })?
                        .to_owned();
                (
                    EgressMode::PartnerL0Gateway {
                        partner_firm_id: firm_id.clone(),
                    },
                    Some(firm_id),
                )
            }
            other => {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    format!("unknown egressMode `{other}`"),
                ));
            }
        };

        let grant = if let Some(firm) = partner_firm_id_opt.as_deref() {
            state
                .resolve_partner_grant(firm, &tenant_ctx.org_id)
                .await?
        } else {
            None
        };
        let req = EgressRouteRequest {
            org_id: tenant_ctx.org_id.clone(),
            egress_mode,
        };
        ClientDirectEgressPolicy::evaluate(&req, grant.as_ref())?;
    }

    Ok(())
}
