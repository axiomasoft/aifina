//! Interactive approval over the complete return and its optional response inventory.
use aifina_authz::TrustedMfaEvidence;
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::HumanActorProof;
use aifina_store_sqlite::engines::tks::approval::{ABILITY, Approval};
use aifina_testkit::tks_receipts::{ID, signature};
use serde_json::{Value, json};

pub(super) fn approved(
    c: &TenantCtx,
    now: i64,
    response: Option<Value>,
) -> Result<(Approval, Value), ProblemDetails> {
    let mut body = json!({"authorityCode":"7701","returnId":"tax_01J0000000000000000000041M","submissionId":ID,"signatureB64":signature()});
    if let Some(response) = response {
        body["response"] = response;
    }
    let proof = HumanActorProof {
        actor_user_id: c.actor_id.to_owned(),
        session_id: c.session_id.to_owned(),
        proof_token: "verified-factor".into(),
        issued_at_epoch_seconds: now,
        max_age_seconds: 300,
    };
    let evidence = TrustedMfaEvidence {
        actor_user_id: c.actor_id.to_owned(),
        session_id: c.session_id.to_owned(),
        issued_at_epoch_seconds: now,
        factor_kind: "webauthn_passkey".into(),
        verified: true,
        payment_scope: None,
        bound_operation: Some(ABILITY.into()),
        bound_account: None,
        bound_amount_minor: None,
    };
    Ok((
        Approval::verify(c, &body, proof, &evidence, false, now)?,
        body,
    ))
}
