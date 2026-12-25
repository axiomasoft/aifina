use super::*;
use crate::engines::edo_commands as edo;
use aifina_core::{BusinessDate, Money, OrgId, canonicalize_jcs_bytes};
use aifina_crypto_gost::{
    CprrStatus, CprrThreeFieldEvidence, Mchd003ValidationInput, Mchd003Verdict, MchdParentLink,
};
use aifina_ports::{
    CadesLevel, CmsSignature, CryptoProvider, EgressHttpMethod, EgressRequest, FileCustodyPort,
    VerificationReport,
};
use sha2::Digest;

/// Trusted mandate references and document policy, provisioned for the exact envelope digest.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Mandate {
    id: PrefixedUlid,
    guid: String,
    principal_inn: String,
    representative_vault_id: PrefixedUlid,
    xml: CustodyBlobRef,
    grantor_signature: CustodyBlobRef,
    authority_code: String,
    authority_name: String,
    document_amount: Option<Money>,
    parents: Vec<Parent>,
}
impl Mandate {
    pub(super) fn matches_signer(&self, inn: &str, vault: &PrefixedUlid) -> bool {
        self.principal_inn == inn && self.representative_vault_id == *vault
    }
    pub(super) fn id(&self) -> &str {
        self.id.as_str()
    }
    pub(super) fn guid(&self) -> &str {
        &self.guid
    }
    pub(super) fn document_amount(&self) -> Option<Money> {
        self.document_amount
    }
    pub(super) fn authority_code(&self) -> &str {
        &self.authority_code
    }
    pub(super) fn authority_name(&self) -> &str {
        &self.authority_name
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Parent {
    guid: String,
    allows_subdelegation: bool,
    authority_codes: Vec<String>,
}
pub(crate) enum RegistryCheck {
    Valid(Box<Verified>),
    Hold(Box<(Mandate, CprrThreeFieldEvidence)>),
    Pending,
}
pub(crate) struct Verified {
    mandate: Mandate,
    evidence: CprrThreeFieldEvidence,
    verdict: Mchd003Verdict,
}
impl RegistryCheck {
    pub(super) fn state(&self) -> &'static str {
        match self {
            Self::Valid(_) => "MCHD_VERIFIED",
            Self::Hold(_) => "IN_HOLD_MCHD_2007",
            Self::Pending => "IN_PENDING_CPRR_RETRY",
        }
    }
    pub(super) fn request_id(&self) -> Option<&PrefixedUlid> {
        match self {
            Self::Valid(v) => Some(&v.evidence.request_id),
            _ => None,
        }
    }
    pub(super) fn files(&self) -> Option<[&str; 2]> {
        match self {
            Self::Valid(v) => Some([&v.mandate.xml.0, &v.mandate.grantor_signature.0]),
            _ => None,
        }
    }
    pub(super) fn id(&self) -> Option<&str> {
        match self {
            Self::Valid(v) => Some(v.mandate.id.as_str()),
            _ => None,
        }
    }
    pub(crate) async fn save(
        &self,
        db: &mut impl TaxStorePort,
        ctx: &TenantCtx,
        id: Option<&DocumentId>,
        now: i64,
    ) -> Result<(), ProblemDetails> {
        let org = ctx.org_id.as_str();
        if let Self::Valid(v) = self {
            let m = &v.mandate;
            let evidence = &v.evidence;
            let from = v.verdict.valid_from.to_utc_midnight_ms().map_err(invalid)?;
            let to = v
                .verdict
                .valid_to
                .checked_add_days(1)
                .and_then(|d| d.to_utc_midnight_ms())
                .map_err(invalid)?
                - 1;
            let limit = evidence.amount_limit;
            db.execute("INSERT INTO doc_mchd_registry(org_id,id,mchd_guid,principal_inn,representative_vault_id,valid_from_ms,valid_to_ms,authority_jcs,amount_limit_minor,currency,amount_limit_jcs) VALUES($1,$2,$3,$4,$5,$6,$7,$8,NULLIF($9,-1),NULLIF($10,''),NULLIF($11,'')) ON CONFLICT(org_id,id) DO NOTHING",vec![org.into(),m.id.as_str().into(),m.guid.as_str().into(),m.principal_inn.as_str().into(),m.representative_vault_id.as_str().into(),from.into(),to.into(),jcs(&v.verdict.authority_codes)?.into(),limit.map_or(-1,|a|a.minor).into(),limit.map(|a|a.currency.to_string()).unwrap_or_default().into(),limit.as_ref().map(jcs).transpose()?.unwrap_or_default().into()]).await?;
        }
        let (m, evidence) = match self {
            Self::Valid(v) => (&v.mandate, &v.evidence),
            Self::Hold(pair) => (&pair.0, &pair.1),
            Self::Pending => return Ok(()),
        };
        {
            let status = match evidence.status {
                CprrStatus::Active => "ACTIVE",
                CprrStatus::Revoked => "REVOKED",
                CprrStatus::RevocationPending => "REVOCATION_PENDING",
            };
            let n=db.execute("INSERT INTO doc_mchd_cache(org_id,id,mchd_id,request_id,received_at_ms,consumed_at_ms,status,revocation_effective_at_ms,cache_mode,evidence_jcs) SELECT org_id,$2,id,$4,$5,$6,$7,NULLIF($8,-1),$9,$10 FROM doc_mchd_registry WHERE org_id=$1 AND id=$3 AND mchd_guid=$11 AND principal_inn=$12 AND representative_vault_id=$13 ON CONFLICT(org_id,request_id) DO NOTHING",vec![org.into(),DocumentId::generate().as_str().into(),m.id.as_str().into(),evidence.request_id.as_str().into(),evidence.received_at_ms.into(),now.into(),status.into(),evidence.revocation_effective_at_ms.unwrap_or(-1).into(),if status=="REVOKED" && evidence.revocation_effective_at_ms.is_some(){"PERSISTENT"}else{"SINGLE_USE"}.into(),jcs(&json!({"requestId":evidence.request_id,"status":status}))?.into(),m.guid.as_str().into(),m.principal_inn.as_str().into(),m.representative_vault_id.as_str().into()]).await?;
            if n != 1 && matches!(self, Self::Valid(_)) {
                return Err(conflict());
            }
        }
        if matches!(self, Self::Hold(_)) {
            let id = id.ok_or_else(denied)?;
            let delivery = format!("mchd-2007-{id}");
            if db
                .rows(
                    "SELECT id FROM doc_edo_delivery WHERE org_id=$1 AND delivery_key=$2",
                    vec![org.into(), delivery.as_str().into()],
                )
                .await?
                .is_empty()
            {
                edo::enqueue(
                    db,
                    ctx,
                    edo::REPLY,
                    &json!({"envelopeId":id,"code":"US2007_MCHD_HOLD"}),
                    &delivery,
                )
                .await?;
            }
        }
        Ok(())
    }
}
impl Runtime {
    async fn lookup(
        &self,
        org: &OrgId,
        m: &Mandate,
        inn: &str,
        id: &PrefixedUlid,
    ) -> Result<CprrThreeFieldEvidence, ProblemDetails> {
        let query = json!({"requestId":id,"mchdGuid":m.guid,"principalInn":m.principal_inn,"representativeInn":inn});
        let reply = self
            .egress
            .send_signed_or_pinned_request(&EgressRequest {
                org_id: org.clone(),
                connector_key: "fns_cprr".into(),
                method: EgressHttpMethod::Post,
                target_uri: self.settings.cprr_url.clone(),
                headers: [("Content-Type".into(), "application/json".into())].into(),
                body_bytes: Some(canonicalize_jcs_bytes(&query).map_err(invalid)?),
                enforce_draft_only_payload_guard: false,
                tls_pin_sha256: Some(self.settings.cprr_pin.clone()),
            })
            .await
            .map_err(|_| unavailable())?;
        if reply.status_code != 200 {
            return Err(unavailable());
        }
        aifina_core::scan_json_strict(&reply.body_bytes).map_err(|_| unavailable())?;
        let body: Value = serde_json::from_slice(&reply.body_bytes).map_err(|_| unavailable())?;
        if canonicalize_jcs_bytes(&body).map_err(|_| unavailable())? != reply.body_bytes {
            return Err(unavailable());
        }
        let evidence: CprrThreeFieldEvidence =
            serde_json::from_value(body).map_err(|_| unavailable())?;
        if &evidence.request_id != id
            || evidence.mchd_guid != m.guid
            || evidence.principal_inn != m.principal_inn
            || evidence.representative_inn != inn
        {
            return Err(unavailable());
        }
        Ok(evidence)
    }
    pub(super) async fn check_mandate(
        &self,
        m: Mandate,
        org: &OrgId,
        cas: &dyn FileCustodyPort,
        crypto: &dyn CryptoProvider,
        report: &VerificationReport,
    ) -> Result<RegistryCheck, ProblemDetails> {
        self.validate_binding(m, org, cas, crypto, report, false)
            .await
    }

    async fn validate_binding(
        &self,
        m: Mandate,
        org: &OrgId,
        cas: &dyn FileCustodyPort,
        crypto: &dyn CryptoProvider,
        report: &VerificationReport,
        tax: bool,
    ) -> Result<RegistryCheck, ProblemDetails> {
        let time = report
            .trusted_tsp_gen_time_ms
            .ok_or_else(|| invalid("missing trusted signature time"))?;
        let xml = cas.get_blob_stream(org, &m.xml, None, None).await?;
        let cms = CmsSignature {
            detached: true,
            level: CadesLevel::CadesXLongType1,
            der_bytes: cas
                .get_blob_stream(org, &m.grantor_signature, None, None)
                .await?,
        };
        if tax && (m.xml.0 != reference(&xml) || m.grantor_signature.0 != reference(&cms.der_bytes))
        {
            return Err(denied());
        }
        let id = PrefixedUlid::generate("req").map_err(invalid)?;
        let evidence = match self.lookup(org, &m, &report.signer_inn, &id).await {
            Ok(e) => e,
            Err(_) => return Ok(RegistryCheck::Pending),
        };
        let parents = m
            .parents
            .iter()
            .map(|p| MchdParentLink {
                guid: p.guid.clone(),
                allows_subdelegation: p.allows_subdelegation,
                authority_codes: p.authority_codes.clone(),
            })
            .collect::<Vec<_>>();
        let now = jiff::Timestamp::now().as_millisecond();
        let input = Mchd003ValidationInput {
            xml_bytes: &xml,
            schema_id: "EMCHD_1_003",
            grantor_signature: &cms,
            signer_inn: &report.signer_inn,
            signer_snils: report.signer_snils.as_deref().unwrap_or_default(),
            required_authority_code: &m.authority_code,
            required_authority_name: &m.authority_name,
            t_sig_ms: time,
            now_ms: now,
            request_id: Some(&id),
            document_amount: m.document_amount,
            is_tax_declaration: tax,
            cprr_evidence: Some(&evidence),
            parent_chain: &parents,
        };
        match crate::engines::mchd_003_validator::validate_mchd_003(
            &input,
            self.xsd.as_ref(),
            crypto,
            &mut |claim| Ok(claim == &id),
        ) {
            Ok(verdict) => Ok(RegistryCheck::Valid(Box::new(Verified {
                mandate: m,
                evidence,
                verdict,
            }))),
            Err(e) if e.code == "aifina.edo.mchd_invalid_or_revoked" => {
                Ok(RegistryCheck::Hold(Box::new((m, evidence))))
            }
            Err(e) if e.status == 503 => Ok(RegistryCheck::Pending),
            Err(e) => Err(e),
        }
    }
}

impl RegistryCheck {
    pub(crate) fn fresh_at(&self, now: i64) -> bool {
        matches!(self, Self::Valid(v) if now.checked_sub(v.evidence.received_at_ms)
            .is_some_and(|age| (0..1000).contains(&age))
            && BusinessDate::from_utc_ms(now).is_ok_and(|d| d <= v.verdict.valid_to))
    }
}

impl Runtime {
    // Reuse the enrolled identity, trusted mandate catalog, custody, pinned gateway and worker.
    pub(crate) async fn declaration(
        &self,
        ctx: &TenantCtx,
        (xml, filer): (&[u8], Option<(String, bool)>),
        signature: &CmsSignature,
        attachment: Option<&aifina_ports::MchdAttachment>,
        cas: &dyn FileCustodyPort,
        crypto: &dyn CryptoProvider,
    ) -> Result<Option<RegistryCheck>, ProblemDetails> {
        let meta = crypto.inspect_cms_metadata(signature)?;
        let mut enrolled = self.settings.signers.iter().filter(|s| {
            s.org_id == ctx.org_id
                && s.actor_id == ctx.actor_id
                && !s.cert_thumbprint.is_empty()
                && s.cert_thumbprint
                    .eq_ignore_ascii_case(&meta.signer_thumbprint)
        });
        let signer = enrolled.next().ok_or_else(denied)?;
        if meta.signature_value_digest.is_empty()
            || enrolled.next().is_some()
            || signer.principal_inn.is_empty()
            || filer.is_some_and(|(inn, delegated)| {
                inn != signer.principal_inn || delegated != signer.requires_mandate
            })
            || signer.requires_mandate != attachment.is_some()
        {
            return Err(denied());
        }
        let report = crypto.verify_detached(xml, signature)?;
        if !report.valid || report.status_code != 0 || report.signer_inn.is_empty() {
            return Err(denied());
        }
        let Some(file) = attachment else {
            return (report.signer_inn == signer.principal_inn)
                .then_some(None)
                .ok_or_else(denied);
        };
        // A 5.02/5.03 profile needs its own verifier. Never reinterpret it as 003.
        if file.format_version != "EMCHD_1_003" {
            return Err(denied());
        }
        let digest = hex::encode(aifina_crypto_gost::streebog_256(xml));
        let path = self
            .settings
            .mandate_dir
            .join(ctx.org_id.as_str())
            .join("declarations")
            .join(format!("{digest}.json"));
        let m: Mandate = serde_json::from_slice(&std::fs::read(path).map_err(|_| unavailable())?)
            .map_err(|_| unavailable())?;

        if !m.matches_signer(&signer.principal_inn, &signer.vault_id)
            || m.guid != file.mchd_guid
            || m.authority_code.trim().is_empty()
            || m.authority_name.trim().is_empty()
            || m.document_amount.is_some()
            || m.xml.0 != reference(&file.xml_bytes)
            || m.grantor_signature.0 != reference(&file.signature_bytes)
        {
            return Err(denied());
        }
        match self
            .validate_binding(m, &ctx.org_id, cas, crypto, &report, true)
            .await?
        {
            v @ RegistryCheck::Valid(_) => Ok(Some(v)),
            RegistryCheck::Hold(_) => Err(denied()),
            RegistryCheck::Pending => Err(unavailable()),
        }
    }
}

fn reference(b: &[u8]) -> String {
    format!("vault://sha256/{}", hex::encode(sha2::Sha256::digest(b)))
}
