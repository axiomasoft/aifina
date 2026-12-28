use super::mandate::Mandate;
use super::*;
use aifina_authz::{HumanActorProofVerifier, OperationProofBinding, TrustedMfaEvidence};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use aifina_crypto_gost::{
    SkziCryptoProvider, SkziIdentity,
    detached_signature::{SignatureSubmission, SigningTarget, prepare_signature, submit_signature},
    streebog_256,
};
use ed25519_dalek::SigningKey;
use aifina_core::{ActorId, BusinessDate, Money, OrgId};
use aifina_ports::{
    CadesLevel, CmsSignature, CryptoProvider, DetachedCadesBesSignature, EgressPort,
    FileCustodyPort, HumanActorProof, QueryRequest, SemanticQuery, XsdValidator,
};
use std::path::PathBuf;

/// Operator-controlled key assignments, SKZI installation, mandate file root and pinned CPRR gateway.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Settings {
    pub(super) signers: Vec<Signer>,
    pub(super) mandate_dir: PathBuf,
    libcades_path: String,
    skzi_product: String,
    skzi_version: String,
    tsa_url: String,
    pub(super) cprr_url: String,
    pub(super) cprr_pin: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Signer {
    pub(super) org_id: OrgId,
    pub(super) actor_id: ActorId,
    pub(super) principal_inn: String,
    pub(super) cert_thumbprint: String,
    pub(super) vault_id: PrefixedUlid,
    pub(super) requires_mandate: bool,
}
/// Server- or hardware-verified factor bound to the current session.
pub type Factors = (HumanActorProof, TrustedMfaEvidence);

/// Signing and CPRR preflight outside the writer transaction.
pub struct Runtime {
    pub(super) settings: Settings,
    provider: Option<Arc<dyn CryptoProvider>>,
    issuer: SigningKey,
    pub(super) egress: Arc<dyn EgressPort>,
    pub(super) xsd: Arc<dyn XsdValidator>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BindingCheck {
    #[serde(rename = "documentRevision")]
    _document_revision: String,
    recipient: String,
    #[serde(rename = "title")]
    _title: String,
    mandate_version: String,
    amount: Money,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    envelope_id: DocumentId,
    challenge: Option<OneTimeSignChallenge>,
    signature_id: Option<DocumentId>,
    signature: Option<DetachedCadesBesSignature>,
    #[serde(default)]
    offline: bool,
    #[serde(rename = "approvalIssuedAt")]
    _approval_issued_at: Option<i64>,
    binding: Option<BindingCheck>,
    cert_thumbprint: Option<String>,
}
fn challenge_matches_digest(challenge: &OneTimeSignChallenge, digest: &[u8; 32]) -> bool {
    let Some(payload_b64) = challenge.jws_compact.split('.').nth(1) else {
        return false;
    };
    let Ok(raw) = URL_SAFE_NO_PAD.decode(payload_b64) else {
        return false;
    };
    let Ok(claims) = serde_json::from_slice::<Value>(&raw) else {
        return false;
    };
    claims["streebog256"]
        .as_str()
        .is_some_and(|hex_digest| hex_digest.eq_ignore_ascii_case(&hex::encode(digest)))
}
impl Runtime {
    /// Construct from trusted deployment configuration. Public enrollment never contains a GOST private key.
    pub fn new(
        settings: Settings,
        issuer: SigningKey,
        egress: Arc<dyn EgressPort>,
        xsd: Arc<dyn XsdValidator>,
    ) -> Result<Self, ProblemDetails> {
        let url = url::Url::parse(&settings.cprr_url).map_err(invalid)?;
        if url.scheme() != "https"
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || hex::decode(&settings.cprr_pin).map_or(true, |p| p.len() != 32)
        {
            return Err(invalid("invalid CPRR endpoint or TLS pin"));
        }
        Ok(Self {
            settings,
            provider: None,
            issuer,
            egress,
            xsd,
        })
    }
    /// Bind an operator-managed provider to the host instead of opening the local SKZI for each request.
    #[must_use]
    pub fn with_provider(mut self, provider: Arc<dyn CryptoProvider>) -> Self {
        self.provider = Some(provider);
        self
    }
    pub(crate) fn configured_provider(&self) -> Option<&dyn CryptoProvider> {
        self.provider.as_deref()
    }
    /// Resolve the immutable envelope, authenticate the actor and run certified checks before dispatch.
    pub async fn preflight(
        &self,
        ctx: &TenantCtx,
        key: &str,
        body: &Value,
        io: (&dyn SemanticQuery, &dyn FileCustodyPort),
        factors: Option<&Factors>,
        native: bool,
    ) -> Result<Prepared, ProblemDetails> {
        if let Some(provider) = &self.provider {
            return self
                .verify(ctx, key, body, io, factors, native, provider.as_ref())
                .await;
        }
        let now = jiff::Timestamp::now();
        let mut crypto = SkziCryptoProvider::new(
            SkziIdentity {
                product: self.settings.skzi_product.clone(),
                version: self.settings.skzi_version.clone(),
            },
            BusinessDate::from_utc_ms(now.as_millisecond()).map_err(invalid)?,
            now.as_second(),
        );
        crypto.libcades_path = self.settings.libcades_path.clone();
        crypto.tsa_url = Some(self.settings.tsa_url.clone());
        self.verify(ctx, key, body, io, factors, native, &crypto)
            .await
    }
    #[expect(
        clippy::too_many_arguments,
        reason = "Explicit trusted transport and SKZI dependencies"
    )]
    /// Use a deployment-provided certified provider for this preflight.
    pub async fn verify(
        &self,
        ctx: &TenantCtx,
        key: &str,
        body: &Value,
        (queries, cas): (&dyn SemanticQuery, &dyn FileCustodyPort),
        factors: Option<&Factors>,
        native: bool,
        crypto: &dyn CryptoProvider,
    ) -> Result<Prepared, ProblemDetails> {
        let now = jiff::Timestamp::now().as_second();
        let mut expires = now + 60;
        let ability = command_ability(key).ok_or_else(denied)?;
        if ctx.actor_kind != ActorKind::Human {
            return Err(denied());
        }
        let (proof, ev) = factors.ok_or_else(denied)?;
        HumanActorProofVerifier::verify(
            Some(proof),
            Some(ev),
            &ctx.actor_id,
            &ctx.session_id,
            Some(&OperationProofBinding::from_payload(
                ability,
                &ctx.org_id,
                body,
            )),
            now,
        )?;
        expires = expires.min(
            proof
                .issued_at_epoch_seconds
                .saturating_add(proof.max_age_seconds.min(300))
                .saturating_add(1),
        );
        if matches!(key, SUBMIT | ENHANCE) && ev.bound_operation.as_deref() != Some(ability) {
            return Err(denied());
        }
        // An operator-supplied verifier must pass the same deployment gate as local SKZI.
        aifina_crypto_gost::check_skzi_fsb_gate(
            &SkziIdentity {
                product: self.settings.skzi_product.clone(),
                version: self.settings.skzi_version.clone(),
            },
            BusinessDate::from_utc_ms(now.saturating_mul(1000)).map_err(invalid)?,
        )?;
        let r: Request = serde_json::from_value(body.clone()).map_err(invalid)?;
        if (key == ENHANCE) != r.signature_id.is_some()
            || (r.offline && (!native || key != SUBMIT))
            || (key != SUBMIT && (r.challenge.is_some() || r.signature.is_some()))
        {
            return Err(invalid("unexpected signing fields"));
        }
        let requested_cert = r.cert_thumbprint.as_deref().or_else(|| {
            r.signature
                .as_ref()
                .map(|s| s.cert_thumbprint_stribog.as_str())
        });
        let signer = if matches!(key, PREPARE | SUBMIT | ENHANCE) {
            let mut candidates = self.settings.signers.iter().filter(|s| {
                s.org_id == ctx.org_id
                    && s.actor_id == ctx.actor_id
                    && requested_cert
                        .is_none_or(|cert| s.cert_thumbprint.eq_ignore_ascii_case(cert))
            });
            let signer = candidates.next().ok_or_else(denied)?;
            if candidates.next().is_some() {
                return Err(denied());
            }
            Some(signer)
        } else {
            None
        };
        let page = queries
            .execute(
                ctx,
                QueryRequest {
                    view_key: SOURCE.into(),
                    filters: json!({"envelopeId":r.envelope_id}),
                    cursor: None,
                    limit: 1,
                },
            )
            .await?;
        let source: Source = serde_json::from_value(page.data).map_err(invalid)?;
        // An already consumed claim can only enter the bus receipt lookup. The writer
        // rejects a different idempotency key even after the initial challenge expires.
        let replay = || -> Result<Prepared, ProblemDetails> {
            Ok(Prepared {
                ctx: ctx.clone(),
                key: key.into(),
                source: source.clone(),
                envelope_id: r.envelope_id.clone(),
                body_hash: body_hash(body)?,
                binding: None,
                expires,
                action: Action::Replay,
                mandate: None,
            })
        };
        if let Some(challenge) = &r.challenge
            && recovery::consumed(queries, ctx, &r.envelope_id, challenge).await?
        {
            return replay();
        }
        if key != VALIDATE
            && matches!(
                source.state.as_str(),
                "IN_HOLD_MCHD_2007" | "IN_PENDING_CPRR_RETRY"
            )
        {
            return Err(conflict());
        }
        let payload = cas
            .get_blob_stream(
                &ctx.org_id,
                source
                    .artifacts
                    .first()
                    .ok_or_else(|| invalid("missing envelope artifact"))?,
                None,
                None,
            )
            .await?;
        let digest = streebog_256(&payload);
        if key == SUBMIT
            && let Some(challenge) = &r.challenge
            && !challenge_matches_digest(challenge, &digest)
        {
            return Err(conflict());
        }
        // Binding is provisioned by the trusted document intake, never selected by the caller.
        let mandate = || -> Result<(Mandate, String), ProblemDetails> {
            let path = self
                .settings
                .mandate_dir
                .join(ctx.org_id.as_str())
                .join(r.envelope_id.as_str())
                .join(format!("{}.json", hex::encode(digest)));
            let raw = std::fs::read(path).map_err(|_| unavailable())?;
            aifina_core::scan_json_strict(&raw).map_err(|_| unavailable())?;
            let value: Value = serde_json::from_slice(&raw).map_err(|_| unavailable())?;
            let hash = hex::encode(body_hash(&value)?);
            Ok((
                serde_json::from_value(value).map_err(|_| unavailable())?,
                hash,
            ))
        };
        let mut checked = None;
        let mut binding = None;
        let action = if let Some(signer) = signer {
            let target = SigningTarget {
                actor: ctx.actor_id.clone(),
                org: ctx.org_id.clone(),
                principal_inn: signer.principal_inn.clone(),
                envelope: source.envelope.clone(),
                cert_thumbprint: signer.cert_thumbprint.clone(),
            };
            let delegated = signer.requires_mandate.then(mandate).transpose()?;
            if let Some((m, _)) = &delegated
                && !m.matches_signer(&signer.principal_inn, &signer.vault_id)
            {
                return Err(denied());
            }
            if let Some(b) = &r.binding {
                if !source.counterparty.is_empty() && b.recipient != source.counterparty {
                    return Err(invalid(
                        "binding recipient does not match stored envelope counterparty",
                    ));
                }
                if let Some((m, _)) = &delegated {
                    if b.mandate_version != m.id() && b.mandate_version != m.guid() {
                        return Err(invalid(
                            "binding mandateVersion does not match stored mandate",
                        ));
                    }
                    if let Some(doc_amount) = m.document_amount()
                        && b.amount != doc_amount
                    {
                        return Err(invalid(
                            "binding amount does not match stored document amount",
                        ));
                    }
                }
            }
            binding = Some(hex::encode(body_hash(
                &json!({"purpose":SUBMIT,"vault":signer.vault_id,"mandate":delegated.as_ref().map(|(_,hash)|hash)}),
            )?));
            if key == PREPARE {
                let mut verified_ctx = json!({
                    "orgId": ctx.org_id,
                    "actorId": ctx.actor_id,
                    "principalInn": signer.principal_inn,
                    "envelopeId": r.envelope_id,
                    "signedOriginalRef": source.artifacts[0].0.as_str(),
                    "payloadStreebog256": hex::encode(digest),
                    "recipient": source.counterparty,
                    "certThumbprint": signer.cert_thumbprint,
                    "requiresMandate": signer.requires_mandate,
                });
                if let Some((m, _)) = &delegated {
                    verified_ctx["mandateId"] = json!(m.id());
                    verified_ctx["mandateGuid"] = json!(m.guid());
                    verified_ctx["authorityCode"] = json!(m.authority_code());
                    verified_ctx["authorityName"] = json!(m.authority_name());
                    if let Some(doc_amount) = m.document_amount() {
                        verified_ctx["amount"] =
                            serde_json::to_value(doc_amount).map_err(invalid)?;
                    }
                } else if let Some(b) = &r.binding {
                    verified_ctx["amount"] = serde_json::to_value(b.amount).map_err(invalid)?;
                }
                Action::Prepare(
                    prepare_signature(&target, &payload, now, &self.issuer)?,
                    payload,
                    verified_ctx,
                )
            } else {
                let (claim, cms, time) = if let Some(id) = r.signature_id {
                    let Some(work) = recovery::select(queries, ctx, &r.envelope_id, &id).await?
                    else {
                        return replay();
                    };
                    let (cms, t) = work.enhance(signer, &payload, crypto, binding.as_deref())?;
                    (Claim::Recovery(Box::new(work)), cms, Some(t))
                } else {
                    let challenge = r.challenge.ok_or_else(|| invalid("challenge required"))?;
                    let bes = r
                        .signature
                        .ok_or_else(|| invalid("detached BES required"))?;
                    expires = expires.min(challenge.issued_at_epoch_seconds.saturating_add(60));
                    let submission = SignatureSubmission {
                        target: &target,
                        session_org: &ctx.org_id,
                        session_inn: &signer.principal_inn,
                        proof,
                        payload: &payload,
                        challenge: &challenge,
                        now_seconds: now,
                    };
                    // The writer performs the durable claim using this exact verified ID.
                    let verified = submit_signature(
                        &submission,
                        &bes,
                        &self.issuer.verifying_key(),
                        |p| if p == proof { Ok(()) } else { Err(denied()) },
                        |id| Ok(id == &challenge.challenge_id),
                        crypto,
                    )?;
                    let (cms, time) = if r.offline {
                        (verified.signature().clone(), None)
                    } else {
                        let (cms, t) = verified.enhance(&payload, crypto)?;
                        (cms, Some(t))
                    };
                    (Claim::New(challenge), cms, time)
                };
                if time.is_some()
                    && let Some((m, _)) = delegated
                {
                    let report = crypto.verify_detached(&payload, &cms)?;
                    let check = self
                        .check_mandate(m, &ctx.org_id, cas, crypto, &report)
                        .await?;
                    match check {
                        RegistryCheck::Valid(_) => checked = Some(check),
                        RegistryCheck::Hold(_) => return Err(denied()),
                        RegistryCheck::Pending => return Err(unavailable()),
                    }
                }
                Action::Signature {
                    principal: signer.principal_inn.clone(),
                    cert_thumbprint: signer.cert_thumbprint.clone(),
                    requires_mandate: signer.requires_mandate,
                    claim,
                    vault: signer.vault_id.clone(),
                    digest,
                    cms: cms.der_bytes,
                    time,
                }
            }
        } else if key == VALIDATE {
            let sig = source
                .artifacts
                .get(1)
                .ok_or_else(|| invalid("incoming detached signature absent"))?;
            let cms = CmsSignature {
                level: CadesLevel::CadesXLongType1,
                detached: true,
                der_bytes: cas.get_blob_stream(&ctx.org_id, sig, None, None).await?,
            };
            let report = crypto.verify_detached(&payload, &cms)?;
            let meta = crypto.inspect_cms_metadata(&cms)?;
            if !report.valid
                || meta.detected_level() != report.cades_level
                || !meta.has_signing_cert_v2
                || meta.t_sig_ms != report.trusted_tsp_gen_time_ms
                || report.status_code != 0
                || !matches!(
                    report.cades_level,
                    CadesLevel::CadesXLongType1 | CadesLevel::CadesEA
                )
                || report.trusted_tsp_gen_time_ms.is_none()
            {
                return Err(invalid("verified timestamped incoming signature required"));
            }
            checked = Some(
                self.check_mandate(mandate()?.0, &ctx.org_id, cas, crypto, &report)
                    .await?,
            );
            Action::Validate
        } else {
            return Err(invalid("unknown signing operation"));
        };
        Ok(Prepared {
            ctx: ctx.clone(),
            key: key.into(),
            source,
            envelope_id: r.envelope_id,
            body_hash: body_hash(body)?,
            binding,
            expires,
            action,
            mandate: checked,
        })
    }
}
