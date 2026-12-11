//! Split-signature WYSIWYS challenge orchestrator (`SigningIntentEnvelope` + server CAdES-XLT1 upgrade).
//!
//! Enforces:
//! - Human-only interactive confirmation (`ActorKind::Human`, [`HumanActorProof`])
//! - Server Ed25519 signature over canonical RFC 8785 JCS intent fields (`<= 120s` TTL)
//! - Explicit 4-digit WYSIWYS SAS check for Native Messaging / `127.0.0.1` loopback fallback
//! - Single-use `edo_sign_challenge` consumption (`ISSUED -> CONSUMED/UPGRADED`) in [`DualDbSqlTx`]
//! - Server-side `CAdES-BES -> CAdES-X Long Type 1` upgrade via [`SignatureUpgradePort`].

use aifina_authz::human_actor_proof::{HumanActorProofVerifier, TrustedMfaEvidence};
use aifina_core::{ActorKind, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{
    CadesLevel, CustodyBlobRef, DetachedSignatureArtifact, DocumentSigningPort, DualDbSqlTx,
    FileCustodyPort, HumanActorProof, SIGNING_INTENT_MAX_TTL_SECONDS, SignatureUpgradePort,
    SignatureUpgradeRequest, SigningBridgeTransport, SigningDisplayMetadata, SigningIntentEnvelope,
    SqlParam,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::application::work_store::ensure_mailbox_scope;
use crate::domain::{conflict, invalid, jcs};

/// Input for issuing a server-signed WYSIWYS [`SigningIntentEnvelope`].
#[derive(Clone, Debug)]
pub struct PrepareIntentInput<'a> {
    /// Target envelope ULID (`env_...`).
    pub envelope_id: &'a PrefixedUlid,
    /// Immutable custody reference of the payload bytes being signed.
    pub payload_ref: &'a CustodyBlobRef,
    /// Exact original payload bytes to hash and bind.
    pub payload_bytes: &'a [u8],
    /// Canonical JCS representation displayed to the operator.
    pub canonical_payload_jcs: String,
    /// Human-readable WYSIWYS confirmation metadata.
    pub metadata: SigningDisplayMetadata,
    /// Local client bridge transport (`native_messaging` or `loopback_http_fallback`).
    pub transport: SigningBridgeTransport,
    /// Requested TTL in seconds (clamped/validated strictly in `1..=120`).
    pub ttl_seconds: i64,
    /// Issuance timestamp in Unix epoch seconds.
    pub now_epoch_seconds: i64,
}

/// Input for completing a split signature, upgrading `CAdES-BES -> CAdES-X Long Type 1`, and consuming the challenge.
pub struct CompleteSplitSignatureInput<'a> {
    /// Previously issued server-signed [`SigningIntentEnvelope`].
    pub intent: &'a SigningIntentEnvelope,
    /// Certificate thumbprint selected by the human signer.
    pub cert_thumbprint: &'a str,
    /// Four-digit WYSIWYS SAS code confirmed by the operator on the bridge.
    pub sas_confirmed: &'a str,
    /// Interactive human confirmation proof (`<= 300s`).
    pub human_proof: &'a HumanActorProof,
    /// Trusted server-side MFA evidence bound to the current session.
    pub mfa_evidence: &'a TrustedMfaEvidence,
    /// Optional TSA URL override forwarded to [`SignatureUpgradePort`].
    pub tsa_url: Option<String>,
    /// When `true`, allows staging raw `CAdES-BES` if server upgrade is explicitly skipped offline.
    pub allow_offline_bes: bool,
    /// Evaluation timestamp in Unix epoch seconds.
    pub now_epoch_seconds: i64,
}

/// Persisted result of completing a WYSIWYS split-signature ceremony.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SplitSignatureOutcome {
    /// Challenge row identifier in `edo_sign_challenge`.
    pub challenge_id: PrefixedUlid,
    /// Stored WORM custody reference of the final detached signature bytes.
    pub signature_blob_ref: CustodyBlobRef,
    /// Achieved signature profile (`CadesXLongType1` when server-upgraded, else `CadesBes`).
    pub achieved_level: CadesLevel,
    /// Trusted RFC 3161 TSP generation timestamp in milliseconds (when upgraded).
    pub trusted_tsp_gen_time_ms: Option<i64>,
    /// Whether OCSP revocation evidence was embedded during server upgrade.
    pub ocsp_embedded: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IntentSigningBody<'a> {
    intent_id: &'a PrefixedUlid,
    org_id: &'a aifina_core::OrgId,
    actor_id: &'a aifina_core::ActorId,
    canonical_payload_jcs: &'a str,
    payload_sha256_hex: &'a str,
    metadata: &'a SigningDisplayMetadata,
    issued_at_epoch_seconds: i64,
    ttl_seconds: i64,
    transport: SigningBridgeTransport,
    sas_code: &'a str,
    server_key_id: &'a str,
}

/// Orchestrates WYSIWYS [`SigningIntentEnvelope`] issuance, Ed25519 verification,
/// single-use persistence in `edo_sign_challenge`, and server `CAdES-X Long Type 1` upgrade.
pub struct SigningChallengeOrchestrator {
    server_key_id: String,
    signing_key: SigningKey,
}

impl SigningChallengeOrchestrator {
    /// Creates an orchestrator backed by a server Ed25519 intent signing key.
    pub fn new(
        server_key_id: impl Into<String>,
        signing_key: SigningKey,
    ) -> Result<Self, ProblemDetails> {
        let key_id = server_key_id.into();
        if key_id.trim().is_empty() {
            return Err(invalid("server_key_id must not be empty"));
        }
        Ok(Self {
            server_key_id: key_id,
            signing_key,
        })
    }

    /// Returns the Ed25519 public verifying key for local client bridge verification.
    #[must_use]
    pub fn verifying_key(&self) -> VerifyingKey {
        self.signing_key.verifying_key()
    }

    /// Derives a deterministic 4-digit WYSIWYS SAS code (`"0000"..="9999"`) from `(intent_id, payload_sha256_hex)`.
    #[must_use]
    pub fn derive_sas_code(intent_id: &PrefixedUlid, payload_sha256_hex: &str) -> String {
        let digest =
            Sha256::digest(format!("axioma-sas:{intent_id}:{payload_sha256_hex}").as_bytes());
        let n = u16::from_be_bytes([digest[0], digest[1]]) % 10_000;
        format!("{n:04}")
    }

    /// Verifies the server Ed25519 signature embedded in `intent`.
    pub fn verify_server_signature(
        verifying_key: &VerifyingKey,
        intent: &SigningIntentEnvelope,
    ) -> Result<(), ProblemDetails> {
        let body_bytes = canonical_intent_bytes(intent)?;
        let raw_sig = STANDARD
            .decode(&intent.server_ed25519_sig_base64)
            .map_err(|_| invalid("malformed base64 server Ed25519 signature"))?;
        let sig = Signature::from_slice(&raw_sig)
            .map_err(|_| invalid("invalid Ed25519 signature length"))?;
        verifying_key.verify(&body_bytes, &sig).map_err(|_| {
            ProblemDetails::from_code(
                "axioma.signing.invalid_server_signature",
                "signing intent server Ed25519 signature verification failed",
            )
            .with_status(403)
        })
    }

    /// Issues a server-signed [`SigningIntentEnvelope`] (`<= 120s` TTL) and persists it in `edo_sign_challenge`.
    pub async fn prepare_intent(
        &self,
        tx: &mut impl DualDbSqlTx,
        ctx: &TenantCtx,
        input: PrepareIntentInput<'_>,
    ) -> Result<(PrefixedUlid, SigningIntentEnvelope), ProblemDetails> {
        ensure_mailbox_scope(tx, ctx).await?;
        if ctx.actor_kind != ActorKind::Human {
            return Err(ProblemDetails::from_code(
                "axioma.auth.ai_execution_forbidden",
                "AI actors may not initiate document signing intents",
            )
            .with_status(403));
        }
        if input.payload_bytes.is_empty() {
            return Err(invalid("payload_bytes must not be empty"));
        }
        if input.ttl_seconds <= 0 || input.ttl_seconds > SIGNING_INTENT_MAX_TTL_SECONDS {
            return Err(invalid("signing intent TTL must be within 1..=120 seconds"));
        }

        let challenge_id = PrefixedUlid::generate("chl").map_err(invalid)?;
        let intent_id = PrefixedUlid::generate("sig").map_err(invalid)?;
        let payload_sha256_hex = hex::encode(Sha256::digest(input.payload_bytes));
        let sas_code = Self::derive_sas_code(&intent_id, &payload_sha256_hex);

        let mut intent = SigningIntentEnvelope {
            intent_id,
            org_id: ctx.org_id.clone(),
            actor_id: ctx.actor_id.clone(),
            canonical_payload_jcs: input.canonical_payload_jcs,
            payload_sha256_hex: payload_sha256_hex.clone(),
            metadata: input.metadata,
            issued_at_epoch_seconds: input.now_epoch_seconds,
            ttl_seconds: input.ttl_seconds,
            transport: input.transport,
            sas_code: sas_code.clone(),
            server_key_id: self.server_key_id.clone(),
            server_ed25519_sig_base64: String::new(),
        };
        let to_sign = canonical_intent_bytes(&intent)?;
        let sig = self.signing_key.sign(&to_sign);
        intent.server_ed25519_sig_base64 = STANDARD.encode(sig.to_bytes());
        intent.validate(input.now_epoch_seconds)?;

        let issued_at_ms = input.now_epoch_seconds.saturating_mul(1000);
        let expires_at_ms = input
            .now_epoch_seconds
            .saturating_add(input.ttl_seconds)
            .saturating_mul(1000);
        let transport_str = match input.transport {
            SigningBridgeTransport::NativeMessaging => "native_messaging",
            SigningBridgeTransport::LoopbackHttpFallback => "loopback_http_fallback",
        };

        tx.execute(
            "INSERT INTO edo_sign_challenge(org_id,id,envelope_id,actor_id,session_id,intent_id,payload_sha256_hex,payload_ref,sas_code,transport,intent_jcs,state,issued_at_ms,expires_at_ms) \
             VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,'ISSUED',$12,$13)",
            vec![
                SqlParam::from(ctx.org_id.as_str()),
                SqlParam::from(challenge_id.as_str()),
                SqlParam::from(input.envelope_id.as_str()),
                SqlParam::from(ctx.actor_id.as_str()),
                SqlParam::from(ctx.session_id.as_str()),
                SqlParam::from(intent.intent_id.as_str()),
                SqlParam::from(payload_sha256_hex),
                SqlParam::from(input.payload_ref.0.as_str()),
                SqlParam::from(sas_code),
                SqlParam::from(transport_str),
                SqlParam::Json(jcs(&intent)?),
                SqlParam::from(issued_at_ms),
                SqlParam::from(expires_at_ms),
            ],
        )
        .await?;

        Ok((challenge_id, intent))
    }

    /// Executes client-side split signing (`DocumentSigningPort`), optional server-side
    /// `CAdES-BES -> CAdES-X Long Type 1` upgrade (`SignatureUpgradePort`), WORM custody storage,
    /// and single-use challenge consumption in `edo_sign_challenge`.
    pub async fn complete_split_signature(
        &self,
        tx: &mut impl DualDbSqlTx,
        ctx: &TenantCtx,
        signer: &dyn DocumentSigningPort,
        upgrader: Option<&dyn SignatureUpgradePort>,
        custody: &dyn FileCustodyPort,
        input: CompleteSplitSignatureInput<'_>,
    ) -> Result<SplitSignatureOutcome, ProblemDetails> {
        ensure_mailbox_scope(tx, ctx).await?;
        if ctx.actor_kind != ActorKind::Human {
            return Err(ProblemDetails::from_code(
                "axioma.auth.ai_execution_forbidden",
                "interactive human actor required for split signing",
            )
            .with_status(403));
        }
        if input.intent.org_id != ctx.org_id || input.intent.actor_id != ctx.actor_id {
            return Err(ProblemDetails::from_code(
                "axioma.authz.access_denied",
                "signing intent does not belong to authenticated org/actor",
            )
            .with_status(403));
        }
        Self::verify_server_signature(&self.signing_key.verifying_key(), input.intent)?;
        input.intent.validate(input.now_epoch_seconds)?;
        input.intent.verify_sas_confirmation(input.sas_confirmed)?;
        HumanActorProofVerifier::verify(
            Some(input.human_proof),
            Some(input.mfa_evidence),
            &ctx.actor_id,
            &ctx.session_id,
            None,
            input.now_epoch_seconds,
        )?;

        let artifact: DetachedSignatureArtifact = signer
            .sign_intent(
                input.intent,
                input.cert_thumbprint,
                input.sas_confirmed,
                input.human_proof,
            )
            .await?;
        if artifact.intent_id != input.intent.intent_id || !artifact.signature.detached {
            return Err(invalid(
                "signer returned unbound or non-detached signature artifact",
            ));
        }

        let (final_sig, tsp_ms, ocsp_embedded, final_state) = match upgrader {
            Some(hook) => {
                let upgraded = hook
                    .upgrade_bes_to_xlt1(&SignatureUpgradeRequest {
                        intent_id: input.intent.intent_id.clone(),
                        original_payload_sha256_hex: input.intent.payload_sha256_hex.clone(),
                        bes_signature: artifact.signature,
                        target_level: CadesLevel::CadesXLongType1,
                        tsa_url: input.tsa_url,
                    })
                    .await?;
                if !upgraded.upgraded_signature.detached {
                    return Err(invalid("upgraded signature must remain detached"));
                }
                (
                    upgraded.upgraded_signature,
                    Some(upgraded.trusted_tsp_gen_time_ms),
                    upgraded.ocsp_embedded,
                    "UPGRADED",
                )
            }
            None if input.allow_offline_bes => (artifact.signature, None, false, "CONSUMED"),
            None => {
                return Err(ProblemDetails::from_code(
                    "axioma.signing.upgrade_required",
                    "server CAdES-X Long Type 1 upgrade port required for online signing",
                )
                .with_status(503));
            }
        };

        let custody_receipt = custody
            .put_immutable_blob(
                &ctx.org_id,
                &final_sig.der_bytes,
                "application/pkcs7-signature",
                input.intent.intent_id.as_str(),
            )
            .await?;

        let org = ctx.org_id.as_str();
        let intent_id = input.intent.intent_id.as_str();
        tx.lock_entity(org, intent_id).await?;
        let rows = tx
            .query_rows(
                "SELECT id FROM edo_sign_challenge \
                 WHERE org_id=$1 AND intent_id=$2 AND actor_id=$3 AND session_id=$4 AND state='ISSUED'",
                vec![
                    SqlParam::from(org),
                    SqlParam::from(intent_id),
                    SqlParam::from(ctx.actor_id.as_str()),
                    SqlParam::from(ctx.session_id.as_str()),
                ],
            )
            .await?;
        let challenge_id_str = rows
            .first()
            .ok_or_else(|| conflict("signing challenge absent or already consumed"))?
            .s("id")?;
        let challenge_id = PrefixedUlid::parse(&challenge_id_str).map_err(invalid)?;

        let level_label = cades_level_label(final_sig.level);
        let consumed_at_ms = input.now_epoch_seconds.saturating_mul(1000);
        let updated = tx
            .execute(
                "UPDATE edo_sign_challenge \
                 SET state=$3, consumed_at_ms=$4, signature_blob_ref=$5, cades_level=$6, trusted_tsp_gen_time_ms=$7 \
                 WHERE org_id=$1 AND id=$2 AND state='ISSUED'",
                vec![
                    SqlParam::from(org),
                    SqlParam::from(challenge_id.as_str()),
                    SqlParam::from(final_state),
                    SqlParam::from(consumed_at_ms),
                    SqlParam::from(custody_receipt.blob_ref.0.as_str()),
                    SqlParam::from(level_label),
                    SqlParam::from(tsp_ms),
                ],
            )
            .await?;
        if updated != 1 {
            return Err(conflict("signing challenge already consumed concurrently"));
        }

        Ok(SplitSignatureOutcome {
            challenge_id,
            signature_blob_ref: custody_receipt.blob_ref,
            achieved_level: final_sig.level,
            trusted_tsp_gen_time_ms: tsp_ms,
            ocsp_embedded,
        })
    }
}

fn canonical_intent_bytes(intent: &SigningIntentEnvelope) -> Result<Vec<u8>, ProblemDetails> {
    let body = IntentSigningBody {
        intent_id: &intent.intent_id,
        org_id: &intent.org_id,
        actor_id: &intent.actor_id,
        canonical_payload_jcs: &intent.canonical_payload_jcs,
        payload_sha256_hex: &intent.payload_sha256_hex,
        metadata: &intent.metadata,
        issued_at_epoch_seconds: intent.issued_at_epoch_seconds,
        ttl_seconds: intent.ttl_seconds,
        transport: intent.transport,
        sas_code: &intent.sas_code,
        server_key_id: &intent.server_key_id,
    };
    canonicalize_jcs_bytes(&body).map_err(invalid)
}

const fn cades_level_label(level: CadesLevel) -> &'static str {
    match level {
        CadesLevel::CadesBes => "CADES_BES",
        CadesLevel::CadesT => "CADES_T",
        CadesLevel::CadesXLongType1 => "CADES_X_LONG_TYPE1",
        CadesLevel::CadesEA => "CADES_E_A",
    }
}
