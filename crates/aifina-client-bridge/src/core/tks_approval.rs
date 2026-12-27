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
    let path = std::env::var_os(key_source);
    verify_factor_from_path(
        ctx,
        env,
        body,
        ability,
        path.as_deref().map(std::path::Path::new),
    )
}

fn verify_factor_from_path(
    ctx: &TenantCtx,
    env: &CommandEnvelopeDto,
    body: &Value,
    ability: &str,
    key_path: Option<&std::path::Path>,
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
    let path = key_path.ok_or_else(forbidden)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::HumanActorProofDto;
    use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantId};
    use ring::rand::SystemRandom;
    use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};

    fn ctx() -> TenantCtx {
        TenantCtx {
            tenant_id: TenantId::from_parts(0, 0, 1),
            org_id: OrgId::from_parts(0, 0, 1),
            actor_id: ActorId::from_parts(0, 0, 1),
            session_id: SessionId::from_parts(0, 0, 1),
            actor_kind: ActorKind::Human,
            active_role_id: "chief_accountant".into(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".into(),
            read_sensitive: false,
            correlation_id: CommandReceiptId::from_parts(0, 0, 1),
            operational_unit_id: None,
            scope_attrs: Default::default(),
        }
    }

    fn assert_403<T>(r: Result<T, ProblemDetails>) {
        let e = r.err().expect("expected 403 refusal");
        assert_eq!(e.code, "aifina.auth.ai_execution_forbidden");
        assert_eq!(e.status, 403);
    }

    #[tokio::test]
    async fn local_factor_fails_closed_on_missing_env_tamper_and_profile_change()
    -> Result<(), Box<dyn std::error::Error>> {
        let now = jiff::Timestamp::now().as_second();
        let c = ctx();
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
            .map_err(|_| "keygen")?;
        let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng)
            .map_err(|_| "parse key")?;

        let dir = tempfile::tempdir()?;
        let keys_path = dir.path().join("enrolled.json");
        std::fs::write(
            &keys_path,
            serde_json::to_vec(&json!([{
                "orgId": c.org_id,
                "actorId": c.actor_id,
                "keyId": "hw-key-1",
                "publicKeyB64": STANDARD.encode(kp.public_key().as_ref())
            }]))?,
        )?;

        let body = json!({
            "returnId": "tax_01J00000000000000000000001",
            "authorityCode": "7701",
            "signatureB64": "AwQ=",
            "approvalIssuedAt": now
        });
        let challenge_id = "chg_01J00000000000000000000001";
        let cmd_id = "cmd_01J00000000000000000000001";
        let idem = "Q2-j21d-local-0001";
        let message = canonicalize_jcs_bytes(&json!({
            "ability": ABILITY,
            "orgId": c.org_id,
            "actorId": c.actor_id,
            "sessionId": c.session_id,
            "commandId": cmd_id,
            "idempotencyKey": idem,
            "challengeId": challenge_id,
            "payload": body
        }))?;
        let sig = kp.sign(&rng, &message).map_err(|_| "sign")?;
        let base_env = CommandEnvelopeDto {
            cmd_id: cmd_id.into(),
            org_id: c.org_id.to_string(),
            idempotency_key: idem.into(),
            command_type: "ru.tks.submit".into(),
            expected_version: None,
            payload_jcs: body.to_string(),
            actor_proof: Some(HumanActorProofDto {
                challenge_id: challenge_id.into(),
                key_id: "hw-key-1".into(),
                algorithm: "ES256_HARDWARE".into(),
                digest_hex: hex::encode(Sha256::digest(&message)),
                signature_b64: STANDARD.encode(sig.as_ref()),
                attestation_level: "tee".into(),
            }),
        };
        let kp_opt = Some(keys_path.as_path());

        // 1. Missing signing environment key file -> 403.
        assert_403(verify_factor_from_path(&c, &base_env, &body, ABILITY, None));
        assert_403(verify_factor(
            &c,
            &base_env,
            &body,
            ABILITY,
            "AIFINA_TKS_HUMAN_KEYS_ABSENT_J21D",
        ));

        // 2. Missing actor_proof / wrong algorithm / wrong challenge prefix -> 403.
        let mut no_proof = base_env.clone();
        no_proof.actor_proof = None;
        assert_403(verify_factor_from_path(
            &c, &no_proof, &body, ABILITY, kp_opt,
        ));

        let mut bad_alg = base_env.clone();
        if let Some(p) = bad_alg.actor_proof.as_mut() {
            p.algorithm = "SOFT_KEY".into();
        }
        assert_403(verify_factor_from_path(
            &c, &bad_alg, &body, ABILITY, kp_opt,
        ));

        let mut bad_chg = base_env.clone();
        if let Some(p) = bad_chg.actor_proof.as_mut() {
            p.challenge_id = "doc_01J00000000000000000000001".into();
        }
        assert_403(verify_factor_from_path(
            &c, &bad_chg, &body, ABILITY, kp_opt,
        ));

        // 3. Valid enrolled hardware factor succeeds.
        let (proof, ev) = verify_factor_from_path(&c, &base_env, &body, ABILITY, kp_opt)?;
        assert_eq!(ev.bound_operation.as_deref(), Some(ABILITY));

        // 4. Profile switch (org / actor / session) invalidates old approval.
        let other_org = TenantCtx {
            org_id: OrgId::from_parts(0, 0, 2),
            ..ctx()
        };
        let other_actor = TenantCtx {
            actor_id: ActorId::from_parts(0, 0, 2),
            ..ctx()
        };
        let other_sess = TenantCtx {
            session_id: SessionId::from_parts(0, 0, 2),
            ..ctx()
        };
        for switched in [&other_org, &other_actor, &other_sess] {
            assert_403(verify_factor_from_path(
                switched, &base_env, &body, ABILITY, kp_opt,
            ));
        }

        // 5. Payload tamper (recipient changed) invalidates signature.
        let mut tampered = body.clone();
        tampered["authorityCode"] = json!("7702");
        assert_403(verify_factor_from_path(
            &c, &base_env, &tampered, ABILITY, kp_opt,
        ));

        // 6. Outside Approval scope or after policy_epoch bump, command check denies before DB write.
        assert_403(aifina_store_sqlite::adapters::ru_tks::approval::check(
            "ru.tks.submit",
            &c,
            &body,
            now,
        ));
        Approval::verify(&c, &body, proof, &ev, false, now)?
            .run(async {
                aifina_store_sqlite::adapters::ru_tks::approval::check(
                    "ru.tks.submit",
                    &c,
                    &body,
                    now,
                )?;
                let bumped = TenantCtx {
                    policy_epoch: c.policy_epoch + 1,
                    ..ctx()
                };
                assert_403(aifina_store_sqlite::adapters::ru_tks::approval::check(
                    "ru.tks.submit",
                    &bumped,
                    &body,
                    now,
                ));
                Ok::<_, ProblemDetails>(())
            })
            .await?;

        Ok(())
    }
}
