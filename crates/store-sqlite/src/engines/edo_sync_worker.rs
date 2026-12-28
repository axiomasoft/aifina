//! Run operator I/O and immutable custody between two short fenced transactions.
use crate::engines::{
    edo_commands::{Change, EdoWorkStore, Envelope, Mailbox, Operator, invalid, jcs},
    universal_message_cutoff_policy::UniversalMessageCutoffPolicy,
    universal_messages_us::UniversalMessage,
};
use aifina_authz::human_actor_proof::{
    HumanActorProofVerifier, OperationProofBinding, TrustedMfaEvidence,
};
use aifina_core::{
    ActorKind, BusinessDate, OrgId, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_bytes,
};
use aifina_ports::{
    BoxFuture, EgressHttpMethod, EgressPort, EgressRequest, EgressResponse, FileCustodyPort,
    HumanActorProof, XsdValidator, edo::*,
};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

/// Pack-supplied binary attachment transport. The request carries the validated origin and pin.
pub type AttachmentUpload = for<'a> fn(
    &'a dyn EgressPort,
    EgressRequest,
    &'a [u8],
) -> BoxFuture<'a, Result<String, ProblemDetails>>;

/// Deployment-owned operator mailbox. The authenticated organization selects the configuration.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MailboxConfig {
    /// Organization owning the remote credentials.
    pub org_id: OrgId,
    /// Remote operator and box.
    pub mailbox: Mailbox,
    /// Trusted operator or air-gap exchange gateway origin.
    pub endpoint: String,
    /// Certificate fingerprint enforced by controlled egress.
    pub pin: String,
    /// JCS bootstrap cursor used before the first successful commit.
    pub initial_cursor: String,
    /// Trusted first universal-only business day. Cannot postpone the default cutoff.
    pub universal_messages_start_date: Option<BusinessDate>,
    /// Local exchange root for offline ZIP mailboxes.
    pub spool: Option<std::path::PathBuf>,
    /// Installed by the transport host, never selected by untrusted JSON.
    #[serde(skip)]
    pub attachment_upload: Option<AttachmentUpload>,
}
/// Side effects and authentication context for exactly one worker invocation.
pub struct EdoSyncWorker<'a> {
    /// Admitted tenant and session.
    pub ctx: &'a TenantCtx,
    /// Controlled transport.
    pub egress: &'a dyn EgressPort,
    /// Immutable artifact storage.
    pub custody: &'a dyn FileCustodyPort,
    /// Offline schema validator.
    pub validator: &'a dyn XsdValidator,
    /// Selected mailbox.
    pub config: &'a MailboxConfig,
    /// Trusted execution timestamp.
    pub now: jiff::Timestamp,
    /// Approved legacy technical receipt and detached signature held in custody.
    pub legacy_receipt: Option<&'a [aifina_ports::CustodyBlobRef; 2]>,
    /// Independent MFA evidence when dispatching a signed title.
    pub evidence: Option<&'a TrustedMfaEvidence>,
}
pub(crate) fn upstream(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.edo.upstream", e.to_string()).with_status(502)
}
pub(crate) fn field<'a>(v: &'a Value, k: &str) -> Result<&'a str, ProblemDetails> {
    v[k].as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| upstream(format!("missing operator field {k}")))
}
pub(crate) fn array<'a>(v: &'a Value, k: &str) -> Result<&'a Vec<Value>, ProblemDetails> {
    v[k].as_array()
        .ok_or_else(|| upstream(format!("missing operator array {k}")))
}
impl EdoSyncWorker<'_> {
    pub(crate) fn receipt(&self, message: &str, entity: &str) -> EdoDispatchReceipt {
        EdoDispatchReceipt {
            message_id: message.into(),
            entity_id: entity.into(),
            dispatched_at_epoch_seconds: self.now.as_second(),
            dual_receipt_policy_applied: false,
        }
    }
    fn scope(&self, org: &OrgId, b: &EdoBoxId) -> Result<(), ProblemDetails> {
        if self.ctx.org_id != *org || self.config.org_id != *org || self.config.mailbox.box_id != *b
        {
            return Err(ProblemDetails::from_code(
                "aifina.authz.access_denied",
                "mailbox outside organization",
            )
            .with_status(403));
        }
        Ok(())
    }
    pub(crate) fn url(&self, path: &str, params: &[(&str, &str)]) -> Result<Url, ProblemDetails> {
        let base = Url::parse(&self.config.endpoint).map_err(invalid)?;
        let mut u = base.join(path).map_err(invalid)?;
        if u.scheme() != "https"
            || u.origin() != base.origin()
            || !u.username().is_empty()
            || u.password().is_some()
            || u.fragment().is_some()
            || self.config.pin.len() != 64
            || !self.config.pin.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(invalid("unconfigured EDO destination or certificate pin"));
        }
        if !params.is_empty() {
            u.query_pairs_mut().extend_pairs(params);
        }
        Ok(u)
    }
    fn pinned_request(
        &self,
        url: Url,
        body: Option<Value>,
    ) -> Result<EgressRequest, ProblemDetails> {
        let method = if body.is_some() {
            EgressHttpMethod::Post
        } else {
            EgressHttpMethod::Get
        };
        Ok(EgressRequest {
            org_id: self.ctx.org_id.clone(),
            connector_key: self.config.mailbox.operator_code.code().to_owned(),
            method,
            target_uri: url.into(),
            headers: [
                ("Accept".into(), "application/json".into()),
                ("Content-Type".into(), "application/json".into()),
            ]
            .into(),
            body_bytes: body
                .map(|v| canonicalize_jcs_bytes(&v))
                .transpose()
                .map_err(invalid)?,
            enforce_draft_only_payload_guard: false,
            tls_pin_sha256: Some(self.config.pin.clone()),
        })
    }
    pub(crate) async fn request(
        &self,
        url: Url,
        body: Option<Value>,
    ) -> Result<EgressResponse, ProblemDetails> {
        self.egress
            .send_signed_or_pinned_request(&self.pinned_request(url, body)?)
            .await
    }
    pub(crate) async fn json(
        &self,
        url: Url,
        body: Option<Value>,
    ) -> Result<Value, ProblemDetails> {
        let response = self.request(url, body).await?;
        let bytes = success(response)?;
        aifina_core::scan_json_strict(&bytes).map_err(upstream)?;
        serde_json::from_slice(&bytes).map_err(upstream)
    }
    pub(crate) async fn put(
        &self,
        bytes: &[u8],
        kind: &str,
        key: &str,
    ) -> Result<String, ProblemDetails> {
        if bytes.is_empty() {
            return Err(upstream("operator returned an empty artifact"));
        }
        Ok(self
            .custody
            .put_immutable_blob(&self.ctx.org_id, bytes, kind, key)
            .await?
            .blob_ref
            .0)
    }
    pub(crate) fn event(&self, id: &str, e: Envelope) -> Result<EdoEventItem, ProblemDetails> {
        Ok(EdoEventItem {
            event_id: id.into(),
            message_id: e.message_id.clone(),
            entity_id: e.entity_id.clone(),
            event_type: e.state.clone(),
            occurred_at_epoch_seconds: self.now.as_second(),
            payload_jcs: jcs(&e)?,
        })
    }
    async fn process(
        &self,
        w: crate::engines::edo_commands::Work,
    ) -> Result<Change, ProblemDetails> {
        let b = &self.config.mailbox.box_id;
        let (next, events, more) = if let Some((target, code, reason)) = w.effect.reply {
            self.send_universal_message(&self.ctx.org_id, &w.id, &target, code, reason.as_deref())
                .await?;
            (None, vec![], false)
        } else {
            let cursor = EdoSyncCursor {
                cursor_token: w
                    .cursor
                    .clone()
                    .unwrap_or_else(|| self.config.initial_cursor.clone()),
                overlap_window_seconds: 60,
            };
            let page = self
                .pull_new_events(&self.ctx.org_id, b, &cursor, 250)
                .await?;
            if page.has_more && page.next_cursor.cursor_token == cursor.cursor_token {
                return Err(upstream("operator cursor stalled"));
            }
            let events = page
                .events
                .into_iter()
                .map(|e| serde_json::from_str(&e.payload_jcs).map_err(invalid))
                .collect::<Result<_, _>>()?;
            (Some(page.next_cursor.cursor_token), events, page.has_more)
        };
        Ok(Change::Finish {
            expected: w.cursor,
            next,
            events,
            more,
        })
    }
    async fn signed_content(
        &self,
        id: &PrefixedUlid,
        bytes: &[u8],
        signature: &[u8],
    ) -> Result<Value, ProblemDetails> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let mut signed = json!({"Signature": STANDARD.encode(signature)});
        if self.config.mailbox.operator_code == Operator::Diadoc && bytes.len() > 512_000 {
            if id.prefix() != "cmd" {
                return Err(invalid("operation requires a command ULID"));
            }
            let upload = self
                .config
                .attachment_upload
                .ok_or_else(|| invalid("missing attachment transport"))?;
            let req = self.pinned_request(self.url("/", &[])?, None)?;
            signed["NameOnShelf"] = json!(upload(self.egress, req, bytes).await?);
        } else {
            signed["Content"] = json!(STANDARD.encode(bytes));
        }
        Ok(signed)
    }
    async fn dispatch(
        &self,
        id: &PrefixedUlid,
        body: Value,
        patch: bool,
    ) -> Result<EdoDispatchReceipt, ProblemDetails> {
        if id.prefix() != "cmd" {
            return Err(invalid("operation requires a command ULID"));
        }
        match self.config.mailbox.operator_code {
            Operator::Diadoc => {
                crate::engines::diadoc_v8_adapter::send(self, id, body, patch).await
            }
            Operator::Saby => crate::engines::saby_4tuple_adapter::send(self, id, body).await,
            Operator::OfflineZip => crate::engines::offline_zip_edo_adapter::send(self, id, body),
            Operator::GisEpd => crate::engines::gis_epd_adapter::send(self, id, body).await,
        }
    }
}
pub(crate) fn success(r: EgressResponse) -> Result<Vec<u8>, ProblemDetails> {
    if (200..300).contains(&r.status_code) {
        Ok(r.body_bytes)
    } else {
        Err(upstream(format!("operator HTTP {}", r.status_code)))
    }
}
impl EdoProviderPort for EdoSyncWorker<'_> {
    fn check_counterparty_routing<'a>(
        &'a self,
        org: &'a OrgId,
        b: &'a EdoBoxId,
        id: &'a str,
    ) -> BoxFuture<'a, Result<CounterpartyRoutingInfo, ProblemDetails>> {
        Box::pin(async move {
            self.scope(org, b)?;
            let operator = match id.split_once('-') {
                Some(("2BM", s)) if !s.is_empty() => "DIADOC",
                Some(("2BE", s)) if !s.is_empty() => "SABY",
                _ => return Err(invalid("unknown participant prefix")),
            };
            let roaming = operator != self.config.mailbox.operator_code.code();
            Ok(CounterpartyRoutingInfo {
                counterparty_participant_id: id.into(),
                operator_code: operator.into(),
                is_roaming: roaming,
                roaming_requires_single_document_per_envelope: roaming,
            })
        })
    }
    fn pull_new_events<'a>(
        &'a self,
        org: &'a OrgId,
        b: &'a EdoBoxId,
        c: &'a EdoSyncCursor,
        limit: u32,
    ) -> BoxFuture<'a, Result<EdoEventBatch, ProblemDetails>> {
        Box::pin(async move {
            self.scope(org, b)?;
            if limit == 0 {
                return Err(invalid("positive page size required"));
            }
            match self.config.mailbox.operator_code {
                Operator::Diadoc => {
                    crate::engines::diadoc_v8_adapter::pull(self, c, limit.min(250)).await
                }
                Operator::Saby => {
                    crate::engines::saby_4tuple_adapter::pull(self, c, limit.min(50)).await
                }
                Operator::OfflineZip => {
                    crate::engines::offline_zip_edo_adapter::pull(self, c, limit).await
                }
                Operator::GisEpd => crate::engines::gis_epd_adapter::pull(self, c, limit).await,
            }
        })
    }
    fn send_signed_upd<'a>(
        &'a self,
        org: &'a OrgId,
        id: &'a PrefixedUlid,
        proof: &'a HumanActorProof,
        p: &'a OutboundEdoPackage,
    ) -> BoxFuture<'a, Result<EdoDispatchReceipt, ProblemDetails>> {
        Box::pin(async move {
            self.scope(org, &p.sender_box_id)?;
            let ability = "edo.document.sign_ukep";
            if self.ctx.actor_kind != ActorKind::Human
                || self.evidence.and_then(|e| e.bound_operation.as_deref()) != Some(ability)
            {
                return Err(ProblemDetails::from_code(
                    "aifina.auth.ai_execution_forbidden",
                    "interactive EDO signing approval required",
                )
                .with_status(403));
            }
            HumanActorProofVerifier::verify(
                Some(proof),
                self.evidence,
                &self.ctx.actor_id,
                &self.ctx.session_id,
                Some(&OperationProofBinding {
                    ability_key: ability.into(),
                    payment_scope: None,
                    amount_minor: None,
                    account: None,
                }),
                self.now.as_second(),
            )?;
            self.check_counterparty_routing(org, &p.sender_box_id, &p.counterparty_participant_id)
                .await?;
            let sig = p
                .detached_signature_bytes
                .as_ref()
                .filter(|v| !v.is_empty())
                .ok_or_else(|| invalid("missing detached signature"))?;
            if p.xml_bytes.is_empty() {
                return Err(invalid("empty formalized title"));
            }
            let signed = self.signed_content(id, &p.xml_bytes, sig).await?;
            self.dispatch(id,json!({"FromBoxId":p.sender_box_id,"ToBoxId":p.counterparty_participant_id,"DocumentAttachments":[{"TypeNamedId":p.document_format_code,"SignedContent":signed}]}),false).await
        })
    }
    fn send_universal_message<'a>(
        &'a self,
        org: &'a OrgId,
        id: &'a PrefixedUlid,
        target: &'a EdoEnvelopeRef,
        code: UniversalMessageCode,
        reason: Option<&'a str>,
    ) -> BoxFuture<'a, Result<EdoDispatchReceipt, ProblemDetails>> {
        Box::pin(async move {
            use base64::{Engine, engine::general_purpose::STANDARD};
            self.scope(org, &target.box_id)?;
            let xml = UniversalMessage {
                code,
                reason_text: reason.map(str::to_owned),
            }
            .encode(self.validator, "ON_UNIVSOOB_1_997_00_05_01_01")?;
            let dual = matches!(
                code,
                UniversalMessageCode::Us1999Receipt | UniversalMessageCode::Us2999Clarify
            ) && UniversalMessageCutoffPolicy::for_mailbox(
                BusinessDate::from_utc_ms(self.now.as_millisecond()).map_err(invalid)?,
                self.config.universal_messages_start_date,
            ) == UniversalMessageCutoffPolicy::DualReceipt;
            let mut body = json!({"BoxId":target.box_id,"MessageId":target.message_id,"UniversalMessages":[{"ParentEntityId":target.entity_id,"UniversalMessageContent":STANDARD.encode(xml)}]});
            if dual {
                let [xml, sig] = self.legacy_receipt.ok_or_else(|| {
                    invalid("dual receipt requires legacyReceipt custody references")
                })?;
                let original = self.custody.get_blob_stream(org, xml, None, None).await?;
                let signature = self.custody.get_blob_stream(org, sig, None, None).await?;
                let signed = self.signed_content(id, &original, &signature).await?;
                let key = if code == UniversalMessageCode::Us1999Receipt {
                    "Receipts"
                } else {
                    "InvoiceCorrectionRequests"
                };
                body[key] = json!([{"ParentEntityId":target.entity_id,"SignedContent":signed}]);
            }
            let mut receipt = self.dispatch(id, body, true).await?;
            receipt.dual_receipt_policy_applied = dual;
            Ok(receipt)
        })
    }
}

/// Configured operator mailboxes shared by HTTPS and native dispatch.
pub struct EdoRuntime {
    /// Deployment-owned mailboxes.
    pub mailboxes: Vec<MailboxConfig>,
    /// Controlled egress implementation.
    pub egress: std::sync::Arc<dyn EgressPort>,
    /// Trusted schema catalog for unsigned technological replies.
    pub validator: std::sync::Arc<dyn XsdValidator>,
}
impl EdoRuntime {
    /// Resume the command identified by the original idempotency key.
    pub async fn deliver(
        &self,
        ctx: &TenantCtx,
        key: &str,
        store: &dyn EdoWorkStore,
        custody: &dyn FileCustodyPort,
        now: jiff::Timestamp,
    ) -> Result<(), ProblemDetails> {
        while let Some(work) = store.apply(ctx, key, Change::Load).await? {
            let config = self
                .mailboxes
                .iter()
                .find(|c| c.org_id == ctx.org_id && c.mailbox == work.effect.mailbox)
                .ok_or_else(|| invalid("organization mailbox is not configured"))?;
            let legacy = work.effect.legacy_receipt.clone();
            let worker = EdoSyncWorker {
                ctx,
                egress: self.egress.as_ref(),
                validator: self.validator.as_ref(),
                custody,
                config,
                now,
                evidence: None,
                legacy_receipt: legacy.as_ref(),
            };
            let step = worker.process(work).await?;
            let done = matches!(step, Change::Finish { more: false, .. });
            store.apply(ctx, key, step).await?;
            if done {
                break;
            }
        }
        Ok(())
    }
}
