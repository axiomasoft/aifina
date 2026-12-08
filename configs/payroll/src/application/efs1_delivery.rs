//! Delivery of a claimed EFS-1 outbox event with durable acknowledgement.

use super::egress_verify::{
    PreparedSubmitSignedEfs1, efs1_delivery_hmac, verify_efs1_delivery_attestation,
    verify_efs1_human_proof,
};
use super::hr::{HrVaultKeys, SubmitSignedEfs1Command};
use crate::domain::payroll_err;
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_ports::{
    EgressHttpMethod, EgressPort, EgressRequest,
    ports::payroll::{Efs1DeliveryClaim, Efs1DeliveryClaims, Efs1DeliveryConfirmation},
};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SfrEfs1DeliveryResponse {
    delivered: bool,
    delivery_receipt_id: String,
}

/// Verifies bound step-up `HumanActorProof` and delivers signed EFS-1 container via [`EgressPort`]
/// between the committed delivery reservation and the payroll business transaction.
pub async fn deliver_efs1_via_egress(
    egress: Option<&dyn EgressPort>,
    keys: &HrVaultKeys,
    ctx: &TenantCtx,
    cmd: SubmitSignedEfs1Command,
    now_ms: i64,
    claims: &dyn Efs1DeliveryClaims,
) -> Result<PreparedSubmitSignedEfs1, ProblemDetails> {
    verify_efs1_human_proof(
        keys,
        ctx,
        &cmd.efs1_id,
        &cmd.xml_vaulter_ref,
        cmd.human_actor_proof.as_ref(),
        now_ms / 1000,
    )?;
    let eg = egress.ok_or_else(|| {
        payroll_err(
            "aifina.payroll.egress_not_configured",
            "EgressPort required for SFR EFS-1 delivery",
            503,
        )
    })?;
    let delivery_key = format!("{}/{}", ctx.org_id, cmd.efs1_id);
    let response = match claims.claim(&cmd.efs1_id, &cmd.xml_vaulter_ref).await? {
        Efs1DeliveryClaim::Confirmed(delivery) => {
            verify_efs1_delivery_attestation(
                keys,
                &ctx.org_id,
                &cmd.efs1_id,
                &cmd.xml_vaulter_ref,
                &delivery,
            )?;
            return Ok(PreparedSubmitSignedEfs1 {
                command: cmd,
                delivery,
            });
        }
        Efs1DeliveryClaim::AwaitingAcknowledgement => eg
            .lookup_delivery_receipt(&ctx.org_id, &delivery_key)
            .await?
            .ok_or_else(Efs1DeliveryClaim::conflict)?,
        Efs1DeliveryClaim::Acquired => {
            let body = canonicalize_jcs_string(&super::egress_routes::SignedSubmission {
                efs1_id: cmd.efs1_id.clone(),
                xml_vaulter_ref: cmd.xml_vaulter_ref.clone(),
                actor_id: ctx.actor_id.clone(),
            })
            .map_err(|e| payroll_err("aifina.payroll.serialize_failed", e.to_string(), 500))?;
            let req = EgressRequest {
                org_id: ctx.org_id.clone(),
                connector_key: "sfr_efs1".into(),
                method: EgressHttpMethod::Post,
                target_uri: super::egress_routes::EFS1_SUBMIT.into(),
                headers: BTreeMap::from([("Idempotency-Key".to_owned(), delivery_key)]),
                body_bytes: Some(body.into_bytes()),
                enforce_draft_only_payload_guard: false,
                tls_pin_sha256: None,
            };
            eg.send_signed_or_pinned_request(&req).await?
        }
    };
    if !(200..300).contains(&response.status_code) {
        return Err(payroll_err(
            "aifina.payroll.efs1_delivery_failed",
            format!(
                "SFR EFS-1 delivery failed with HTTP {}",
                response.status_code
            ),
            502,
        ));
    }
    let sfr: SfrEfs1DeliveryResponse =
        serde_json::from_slice(&response.body_bytes).map_err(|e| {
            payroll_err(
                "aifina.payroll.efs1_delivery_failed",
                format!("invalid SFR delivery response: {e}"),
                502,
            )
        })?;
    if !sfr.delivered || sfr.delivery_receipt_id.trim().is_empty() {
        return Err(payroll_err(
            "aifina.payroll.efs1_delivery_failed",
            "SFR EFS-1 delivery was not confirmed",
            502,
        ));
    }
    let delivery_attestation_hmac = efs1_delivery_hmac(
        keys,
        &ctx.org_id,
        &cmd.efs1_id,
        &cmd.xml_vaulter_ref,
        &sfr.delivery_receipt_id,
    )?;
    let delivery = Efs1DeliveryConfirmation {
        delivery_receipt_id: sfr.delivery_receipt_id,
        delivery_attestation_hmac,
    };
    claims
        .acknowledge(&cmd.efs1_id, &cmd.xml_vaulter_ref, &delivery)
        .await?;
    Ok(PreparedSubmitSignedEfs1 {
        command: cmd,
        delivery,
    })
}
