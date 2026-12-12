//! Native approval against operator-enrolled public credentials, scoped to actor and organization.
use crate::api::CommandEnvelopeDto;
use aifina_authz::TrustedMfaEvidence;
use aifina_core::{PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::HumanActorProof;
use aifina_store_sqlite::adapters::ru_tks::approval::{ABILITY, Approval, forbidden};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Enrolled {
    org_id: String,
    actor_id: String,
    key_id: String,
    public_key_b64: String,
}

pub(super) fn verify_factor(
    ctx: &TenantCtx,
    env: &CommandEnvelopeDto,
    body: &Value,
    ability: &str,
    key_source: &str,
) -> Result<(HumanActorProof, TrustedMfaEvidence), ProblemDetails> {
    let p = env.actor_proof.as_ref().ok_or_else(forbidden)?;
    let issued = body
        .get("approvalIssuedAt")
        .and_then(Value::as_i64)
        .ok_or_else(forbidden)?;
    PrefixedUlid::parse_with_prefix("chg", &p.challenge_id).map_err(|_| forbidden())?;
    if p.algorithm != "ES256_HARDWARE" {
        return Err(forbidden());
    }
    let path = std::env::var_os(key_source).ok_or_else(forbidden)?;
    let keys: Vec<Enrolled> =
        serde_json::from_slice(&std::fs::read(path).map_err(|_| forbidden())?)
            .map_err(|_| forbidden())?;
    let key = keys
        .iter()
        .find(|k| {
            k.org_id == ctx.org_id.as_str()
                && k.actor_id == ctx.actor_id.as_str()
                && k.key_id == p.key_id
        })
        .ok_or_else(forbidden)?;
    let message=canonicalize_jcs_bytes(&json!({"ability":ability,"orgId":ctx.org_id,"actorId":ctx.actor_id,"sessionId":ctx.session_id,"commandId":env.cmd_id,"idempotencyKey":env.idempotency_key,"challengeId":p.challenge_id,"payload":body})).map_err(|_|forbidden())?;
    if hex::encode(Sha256::digest(&message)) != p.digest_hex {
        return Err(forbidden());
    }
    ring::signature::UnparsedPublicKey::new(
        &ring::signature::ECDSA_P256_SHA256_ASN1,
        STANDARD
            .decode(&key.public_key_b64)
            .map_err(|_| forbidden())?,
    )
    .verify(
        &message,
        &STANDARD.decode(&p.signature_b64).map_err(|_| forbidden())?,
    )
    .map_err(|_| forbidden())?;
    let proof = HumanActorProof {
        actor_user_id: ctx.actor_id.clone(),
        session_id: ctx.session_id.clone(),
        proof_token: p.challenge_id.clone(),
        issued_at_epoch_seconds: issued,
        max_age_seconds: 300,
    };
    let ev = TrustedMfaEvidence {
        actor_user_id: ctx.actor_id.clone(),
        session_id: ctx.session_id.clone(),
        factor_kind: "webauthn_passkey".into(),
        verified: true,
        issued_at_epoch_seconds: issued,
        payment_scope: None,
        bound_operation: Some(ability.into()),
        bound_amount_minor: None,
        bound_account: None,
    };
    Ok((proof, ev))
}

pub(super) async fn verify(
    engine: &super::LocalCoreEngine,
    ctx: &TenantCtx,
    env: &CommandEnvelopeDto,
    body: &Value,
) -> Result<Approval, ProblemDetails> {
    let (proof, ev) = verify_factor(ctx, env, body, ABILITY, "AIFINA_TKS_HUMAN_KEYS")?;
    let approval = Approval::verify(
        ctx,
        body,
        proof,
        &ev,
        false,
        jiff::Timestamp::now().as_second(),
    )?;
    let runtime = crate::UKEP_CONNECTOR.try_with(std::sync::Arc::clone).ok();
    approval
        .preflight(
            ctx,
            body,
            &crate::adapters::NativeSemanticQuery(engine.host.clone()),
            engine.cas.as_ref(),
            runtime.as_deref(),
        )
        .await
}

/// The enrolled hardware key signs the exact order, amount, account, organization and session.
pub(super) fn payment(
    ctx: &TenantCtx,
    env: &CommandEnvelopeDto,
    body: &Value,
) -> Result<aifina_store_sqlite::engines::bank::proxyma::Approval, ProblemDetails> {
    let deny = || {
        ProblemDetails::from_code(
            "aifina.auth.ai_execution_forbidden",
            "verified hardware payment approval required",
        )
    };
    let (proof, mut evidence) = verify_factor(
        ctx,
        env,
        body,
        "bank.draft.push_unsigned",
        "AIFINA_BANK_HUMAN_KEYS",
    )
    .map_err(|_| deny())?;
    let id = body["orderId"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .ok_or_else(deny)?;
    let amount: aifina_core::Money =
        serde_json::from_value(body["amount"].clone()).map_err(|_| deny())?;
    let account = body["payeeAccount20"].as_str().ok_or_else(deny)?;
    evidence.payment_scope = Some((ctx.org_id.clone(), id));
    evidence.bound_amount_minor = Some(amount.minor);
    evidence.bound_account = Some(account.to_owned());
    if !proof.is_valid_at(jiff::Timestamp::now().as_second()) {
        return Err(deny());
    }
    let registry_dir = std::env::var_os("AIFINA_BANK_PREFLIGHT_DIR")
        .ok_or_else(deny)?
        .into();
    Ok(aifina_store_sqlite::engines::bank::proxyma::Approval {
        proof,
        evidence,
        registry_dir,
    })
}
