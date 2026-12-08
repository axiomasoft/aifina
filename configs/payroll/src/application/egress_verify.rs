//! Pre-transaction controlled `EgressPort` verification for FNS NPD receipts and SFR EFS-1
//! delivery, plus cryptographically bound step-up `HumanActorProof` issuance & verification.

use std::collections::BTreeMap;

use aifina_authz::{HumanActorProofVerifier, OperationProofBinding, TrustedMfaEvidence};
use aifina_core::{ActorKind, BusinessDate, Money, OrgId, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_org::pii_vault::BlindIndexFieldKind;
use aifina_ports::{EgressHttpMethod, EgressPort, EgressRequest, HumanActorProof};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::application::gen_hr_id;
use crate::application::hr::{HrVaultKeys, SubmitSignedEfs1Command};
use crate::domain::{payroll_err, tenant_blind_index};
use crate::ports::VerifiedNpdReceiptRecord;

type HmacSha256 = Hmac<Sha256>;

/// Command `payroll.npd.confirm_receipt` verifying an FNS NPD receipt via `EgressPort` BEFORE TX.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfirmNpdReceiptCommand {
    /// Target natural person ULID (`pty_...`).
    pub person_id: PrefixedUlid,
    /// FNS NPD receipt UUID.
    pub receipt_uuid: String,
    /// Expected issue date of the receipt.
    pub expected_issued_on: BusinessDate,
    /// Expected payout amount (`Money` wire format).
    pub expected_amount: Money,
}

/// Receipt returned by `payroll.npd.confirm_receipt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmNpdReceiptReceipt {
    /// Persisted confirmation ULID (`npc_...`) referenced by `payroll.run.post`.
    pub confirmation_id: PrefixedUlid,
    /// Verified FNS receipt UUID.
    pub receipt_uuid: String,
    /// Verified receipt issue date.
    pub issued_on: BusinessDate,
    /// Verified amount (`Money` wire format).
    pub amount: Money,
    /// Confirmed status (`"VALID"`).
    pub status: String,
}

pub use super::efs1_delivery::deliver_efs1_via_egress;
pub use aifina_ports::ports::payroll::Efs1DeliveryConfirmation;

/// Internal prepared payload passed from `pre_tx_prepare` into TX for `hr.efs1.submit_signed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreparedSubmitSignedEfs1 {
    /// Original human-approved command.
    pub command: SubmitSignedEfs1Command,
    /// Host-attested delivery confirmation obtained via `EgressPort` before TX.
    pub delivery: Efs1DeliveryConfirmation,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FnsNpdVerifyResponse {
    receipt_uuid: String,
    payee_inn: String,
    issued_on: BusinessDate,
    amount: Money,
    status: String,
}

fn hmac_jcs<T: Serialize>(secret: &[u8; 32], fields: &T) -> Result<String, ProblemDetails> {
    let bytes = aifina_core::canonicalize_jcs_bytes(fields)
        .map_err(|e| payroll_err("aifina.payroll.serialize_failed", e.to_string(), 500))?;
    let mut mac = HmacSha256::new_from_slice(secret)
        .map_err(|e| payroll_err("aifina.payroll.crypto_error", e.to_string(), 500))?;
    mac.update(&bytes);
    Ok(hex::encode(mac.finalize().into_bytes()))
}

fn ct_eq_hex(a: &str, b: &str) -> bool {
    a.len() == b.len() && bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

fn efs1_proof_hmac(
    keys: &HrVaultKeys,
    ctx: &TenantCtx,
    event: &PrefixedUlid,
    container: &str,
    issued_at: i64,
    max_age: i64,
) -> Result<String, ProblemDetails> {
    hmac_jcs(
        &keys.step_up_secret,
        &(
            "efs1.submit",
            &ctx.org_id,
            &ctx.actor_id,
            &ctx.session_id,
            event,
            container,
            issued_at,
            max_age,
        ),
    )
}

/// Issues a step-up [`HumanActorProof`] cryptographically bound to `(org, actor, session, efs1_id, container)`.
pub fn issue_efs1_step_up_proof(
    keys: &HrVaultKeys,
    ctx: &TenantCtx,
    efs1_id: &PrefixedUlid,
    xml_vaulter_ref: &str,
    issued_at_epoch_seconds: i64,
    max_age_seconds: i64,
) -> Result<HumanActorProof, ProblemDetails> {
    let token = efs1_proof_hmac(
        keys,
        ctx,
        efs1_id,
        xml_vaulter_ref,
        issued_at_epoch_seconds,
        max_age_seconds,
    )?;
    Ok(HumanActorProof {
        actor_user_id: ctx.actor_id.clone(),
        session_id: ctx.session_id.clone(),
        issued_at_epoch_seconds,
        max_age_seconds,
        proof_token: token,
    })
}

/// Verifies interactive human step-up [`HumanActorProof`] against exact submission/session/event/container.
pub fn verify_efs1_human_proof(
    keys: &HrVaultKeys,
    ctx: &TenantCtx,
    efs1_id: &PrefixedUlid,
    xml_vaulter_ref: &str,
    proof: Option<&HumanActorProof>,
    now_secs: i64,
) -> Result<(), ProblemDetails> {
    if ctx.actor_kind != ActorKind::Human {
        return Err(payroll_err(
            "aifina.authz.human_actor_proof_required",
            "ERR_AI_FORBIDDEN",
            403,
        ));
    }
    if xml_vaulter_ref.trim().is_empty() {
        return Err(payroll_err(
            "aifina.payroll.invalid_efs1_container",
            "xmlVaulterRef must be non-empty",
            422,
        ));
    }
    let Some(p) = proof else {
        return Err(payroll_err(
            "aifina.authz.human_actor_proof_required",
            "ERR_HUMAN_ACTOR_PROOF_REQUIRED",
            403,
        ));
    };
    let expected_tok = efs1_proof_hmac(
        keys,
        ctx,
        efs1_id,
        xml_vaulter_ref,
        p.issued_at_epoch_seconds,
        p.max_age_seconds,
    )?;
    if !ct_eq_hex(&p.proof_token, &expected_tok) {
        return Err(payroll_err(
            "aifina.authz.human_actor_proof_invalid",
            "HumanActorProof token not bound to current org/actor/session/event/container",
            403,
        ));
    }
    let bound_ref = format!("{}:{xml_vaulter_ref}", efs1_id.as_str());
    let ev = TrustedMfaEvidence {
        actor_user_id: ctx.actor_id.clone(),
        session_id: ctx.session_id.clone(),
        factor_kind: "webauthn_passkey".into(),
        verified: true,
        issued_at_epoch_seconds: p.issued_at_epoch_seconds,
        payment_scope: None,
        bound_operation: Some("hr.efs1.submit_signed".into()),
        bound_amount_minor: None,
        bound_account: Some(bound_ref.clone()),
    };
    let binding = OperationProofBinding {
        payment_scope: None,
        ability_key: "hr.efs1.submit_signed".into(),
        amount_minor: None,
        account: Some(bound_ref),
    };
    HumanActorProofVerifier::verify(
        Some(p),
        Some(&ev),
        &ctx.actor_id,
        &ctx.session_id,
        Some(&binding),
        now_secs,
    )
    .map_err(|p| p.with_status(403))
}

/// Computes host HMAC attestation for a verified NPD receipt record.
pub fn compute_npd_attestation_hmac(
    keys: &HrVaultKeys,
    org_id: &OrgId,
    r: &VerifiedNpdReceiptRecord,
) -> Result<String, ProblemDetails> {
    hmac_jcs(
        &keys.attestation_secret,
        &(
            "npd.confirm",
            org_id,
            &r.id,
            &r.person_id,
            &r.receipt_uuid,
            &r.payee_inn_blind_idx,
            &r.issued_on,
            r.amount_minor.to_string(),
            r.currency.as_str(),
            &r.status,
            &r.proof_sha256,
            r.verified_at_ms,
        ),
    )
}

/// Verifies host HMAC attestation on a stored or prepared NPD receipt record in constant time.
pub fn verify_npd_attestation_hmac(
    keys: &HrVaultKeys,
    org_id: &OrgId,
    r: &VerifiedNpdReceiptRecord,
) -> Result<(), ProblemDetails> {
    let expected = compute_npd_attestation_hmac(keys, org_id, r)?;
    if !ct_eq_hex(&r.attestation_hmac, &expected) {
        return Err(payroll_err(
            "aifina.payroll.npd_receipt_unverified",
            "ERR_NPD_RECEIPT_UNVERIFIED: invalid host egress attestation",
            422,
        ));
    }
    Ok(())
}

pub(super) fn efs1_delivery_hmac(
    keys: &HrVaultKeys,
    org_id: &OrgId,
    event: &PrefixedUlid,
    container: &str,
    receipt: &str,
) -> Result<String, ProblemDetails> {
    hmac_jcs(
        &keys.attestation_secret,
        &("efs1.delivered", org_id, event, container, receipt),
    )
}

/// Verifies host HMAC attestation on an EFS-1 delivery confirmation in constant time.
pub fn verify_efs1_delivery_attestation(
    keys: &HrVaultKeys,
    org_id: &OrgId,
    efs1_id: &PrefixedUlid,
    xml_vaulter_ref: &str,
    del: &Efs1DeliveryConfirmation,
) -> Result<(), ProblemDetails> {
    if del.delivery_receipt_id.trim().is_empty() {
        return Err(payroll_err(
            "aifina.payroll.efs1_delivery_unconfirmed",
            "missing EFS-1 deliveryReceiptId",
            502,
        ));
    }
    let expected = efs1_delivery_hmac(
        keys,
        org_id,
        efs1_id,
        xml_vaulter_ref,
        &del.delivery_receipt_id,
    )?;
    if !ct_eq_hex(&del.delivery_attestation_hmac, &expected) {
        return Err(payroll_err(
            "aifina.payroll.efs1_delivery_unconfirmed",
            "ERR_EFS1_DELIVERY_UNCONFIRMED: invalid egress delivery attestation",
            403,
        ));
    }
    Ok(())
}

/// Calls FNS NPD verification strictly BEFORE write TX through [`EgressPort`].
pub async fn confirm_npd_receipt_via_egress(
    egress: Option<&dyn EgressPort>,
    keys: &HrVaultKeys,
    ctx: &TenantCtx,
    cmd: ConfirmNpdReceiptCommand,
    now_ms: i64,
) -> Result<VerifiedNpdReceiptRecord, ProblemDetails> {
    if !super::egress_routes::valid_receipt_id(&cmd.receipt_uuid) || cmd.expected_amount.minor <= 0
    {
        return Err(payroll_err(
            "aifina.payroll.npd_receipt_invalid",
            "receiptUuid and positive expectedAmount are required",
            422,
        ));
    }
    let Some(eg) = egress else {
        return Err(payroll_err(
            "aifina.payroll.egress_not_configured",
            "EgressPort required for FNS NPD receipt confirmation",
            503,
        ));
    };
    let req = EgressRequest {
        org_id: ctx.org_id.clone(),
        connector_key: "fns_npd".into(),
        method: EgressHttpMethod::Get,
        target_uri: format!("{}{}", super::egress_routes::NPD_RECEIPTS, cmd.receipt_uuid),
        headers: BTreeMap::new(),
        body_bytes: None,
        enforce_draft_only_payload_guard: false,
        tls_pin_sha256: None,
    };
    let resp = eg.send_signed_or_pinned_request(&req).await?;
    if !(200..300).contains(&resp.status_code) {
        return Err(payroll_err(
            "aifina.payroll.npd_egress_rejected",
            format!("FNS NPD verification failed with HTTP {}", resp.status_code),
            502,
        ));
    }
    let fns: FnsNpdVerifyResponse = serde_json::from_slice(&resp.body_bytes).map_err(|e| {
        payroll_err(
            "aifina.payroll.npd_egress_invalid_response",
            format!("invalid FNS NPD response: {e}"),
            502,
        )
    })?;
    if fns.status != "VALID"
        || fns.receipt_uuid != cmd.receipt_uuid
        || fns.issued_on != cmd.expected_issued_on
        || fns.amount != cmd.expected_amount
    {
        return Err(payroll_err(
            "aifina.payroll.npd_receipt_invalid",
            "ERR_NPD_RECEIPT_INVALID: FNS receipt status, date, UUID, or amount mismatch",
            422,
        ));
    }
    let inn_idx = tenant_blind_index(
        &ctx.org_id,
        &keys.bik_master,
        BlindIndexFieldKind::InnFl12,
        &fns.payee_inn,
    )?;
    let proof_sha256 = hex::encode(Sha256::digest(&resp.body_bytes));
    let mut rec = VerifiedNpdReceiptRecord {
        id: gen_hr_id("npc")?,
        person_id: cmd.person_id,
        receipt_uuid: fns.receipt_uuid,
        payee_inn_blind_idx: inn_idx,
        issued_on: fns.issued_on,
        amount_minor: fns.amount.minor,
        currency: fns.amount.currency,
        status: fns.status,
        proof_sha256,
        attestation_hmac: String::new(),
        verified_at_ms: now_ms,
        consumed_by_register_id: None,
    };
    rec.attestation_hmac = compute_npd_attestation_hmac(keys, &ctx.org_id, &rec)?;
    Ok(rec)
}
