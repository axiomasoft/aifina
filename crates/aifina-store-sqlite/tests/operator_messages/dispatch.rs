use super::*;
use aifina_core::{
    ActorKind, DocumentId, OrgId, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_bytes,
};
use aifina_ports::{
    BoxFuture, CustodyBlobRef, EgressPort, EgressRequest, EgressResponse, FileCustodyPort,
    edo::{CounterpartyRoutingInfo, EdoBoxId, EdoEnvelopeRef, EdoProviderPort},
};
use aifina_store_sqlite::{
    engines::{
        edo_sync_worker::{EdoSyncWorker, MailboxConfig},
        universal_message_cutoff_policy::plan_envelopes,
    },
    local_vault_cas_adapter::LocalVaultCasAdapter,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::json;
use std::sync::Mutex;
use zeroize::Zeroizing;

#[derive(Default)]
struct Operator(Mutex<Vec<(String, Vec<u8>)>>);

impl EgressPort for Operator {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        req: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            let body = req
                .body_bytes
                .as_deref()
                .ok_or_else(|| ProblemDetails::from_code("aifina.edo.invalid", "missing patch"))?;
            self.0
                .lock()
                .map_err(|_| ProblemDetails::from_code("aifina.internal", "request log poisoned"))?
                .push((req.target_uri.to_owned(), body.to_vec()));
            Ok(EgressResponse {
                status_code: 200,
                headers: Default::default(),
                body_bytes: br#"{"Entities":[{"EntityId":"reply"}],"MessageId":"accepted"}"#
                    .to_vec(),
            })
        })
    }
}

#[tokio::test]
async fn roaming_receipt_patches_obey_mailbox_business_day()
-> Result<(), Box<dyn std::error::Error>> {
    let ctx = TenantCtx {
        tenant_id: aifina_core::TenantId::from_parts(0, 0, 1),
        org_id: OrgId::from_parts(0, 0, 1),
        actor_id: aifina_core::ActorId::from_parts(0, 0, 1),
        actor_kind: ActorKind::Human,
        session_id: aifina_core::SessionId::from_parts(0, 0, 1),
        active_role_id: "role_chief_accountant".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: aifina_core::CommandReceiptId::from_parts(0, 0, 1),
        visible_direction_ids: "*".into(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let dir = tempfile::tempdir()?;
    let custody = LocalVaultCasAdapter::new(dir.path(), Zeroizing::new([2; 32]))?;
    let pair = [
        custody
            .put_immutable_blob(&ctx.org_id, b"<Legacy/>", "application/xml", "receipt")
            .await?
            .blob_ref,
        custody
            .put_immutable_blob(
                &ctx.org_id,
                b"detached",
                "application/pkcs7-signature",
                "signature",
            )
            .await?
            .blob_ref,
    ];
    let unavailable = ["missing-xml", "missing-signature"].map(|v| CustodyBlobRef(v.into()));
    let route = CounterpartyRoutingInfo {
        counterparty_participant_id: "recipient".into(),
        operator_code: "remote".into(),
        is_roaming: true,
        roaming_requires_single_document_per_envelope: false,
    };
    let docs = [1, 2, 3].map(|i| DocumentId::from_parts(0, 0, i));
    let validator = validator();
    for (date, start, code, literal, legacy) in [
        (
            "2027-01-10T23:59:59.999Z",
            None,
            Us1999Receipt,
            "1999",
            Some("Receipts"),
        ),
        ("2027-01-11T00:00:00Z", None, Us1999Receipt, "1999", None),
        (
            "2026-09-30T23:59:59.999Z",
            Some("2026-10-01"),
            Us1999Receipt,
            "1999",
            Some("Receipts"),
        ),
        (
            "2026-10-01T00:00:00Z",
            Some("2026-10-01"),
            Us1999Receipt,
            "1999",
            None,
        ),
        (
            "2027-01-11T00:00:00Z",
            Some("2028-01-01"),
            Us1999Receipt,
            "1999",
            None,
        ),
        (
            "2026-09-30T12:00:00Z",
            Some("2026-10-01"),
            Us2999Clarify,
            "2999",
            Some("InvoiceCorrectionRequests"),
        ),
        (
            "2026-10-01T00:00:00Z",
            Some("2026-10-01"),
            Us2999Clarify,
            "2999",
            None,
        ),
        ("2026-09-30T12:00:00Z", None, Us3999Reject, "3999", None),
    ] {
        let mut settings = json!({"orgId":ctx.org_id,"mailbox":{"boxId":"box","operatorCode":"DIADOC"},"endpoint":"https://operator.test","pin":"11".repeat(32),"initialCursor":"{}"});
        if let Some(day) = start {
            settings["universalMessagesStartDate"] = json!(day);
        }
        let config: MailboxConfig = serde_json::from_value(settings)?;
        let operator = Operator::default();
        let mut worker = EdoSyncWorker {
            ctx: &ctx,
            egress: &operator,
            custody: &custody,
            validator: &validator,
            config: &config,
            now: date.parse()?,
            legacy_receipt: None,
            evidence: None,
        };
        let mut serial = 0;
        let envelopes = plan_envelopes(&route, &docs, || {
            serial += 1;
            PrefixedUlid::from_parts("cmd", 0, 0, serial)
        })?;
        assert_eq!(envelopes.len(), 3);
        for (i, envelope) in envelopes.iter().enumerate() {
            assert_eq!(envelope.documents, &docs[i..=i]);
            let target = EdoEnvelopeRef {
                box_id: EdoBoxId("box".into()),
                message_id: "source".into(),
                entity_id: envelope.documents[0].as_str().into(),
            };
            let send = async |w: &EdoSyncWorker<'_>, org: &OrgId| {
                w.send_universal_message(
                    org,
                    &envelope.id,
                    &target,
                    code,
                    Some("Сумма < 5 & уточнение"),
                )
                .await
            };
            if i == 0 {
                let err = send(&worker, &OrgId::from_parts(0, 0, 2))
                    .await
                    .expect_err("foreign org");
                assert_eq!(
                    (err.code.as_str(), err.status),
                    ("aifina.authz.access_denied", 403)
                );
                if legacy.is_some() {
                    let err = send(&worker, &ctx.org_id)
                        .await
                        .expect_err("missing legacy");
                    assert_eq!((err.code.as_str(), err.status), ("aifina.edo.invalid", 422));
                }
                assert!(operator.0.lock().expect("calls").is_empty());
            }
            // Unreadable refs prove that standard-only dispatch does not touch legacy custody.
            worker.legacy_receipt = match (legacy, i) {
                (Some(_), _) => Some(&pair),
                (None, 0) => None,
                _ => Some(&unavailable),
            };
            let receipt = send(&worker, &ctx.org_id).await?;
            assert_eq!(receipt.dual_receipt_policy_applied, legacy.is_some());
            assert_eq!(receipt.entity_id, "reply");
        }
        let calls = operator.0.into_inner().expect("requests");
        assert_eq!(calls.len(), 3);
        for ((uri, body), suffix) in calls.iter().zip(["01", "02", "03"]) {
            assert_eq!(
                uri,
                &format!(
                    "https://operator.test/V4/PostMessagePatch?operationId=cmd_000000000000000000000000{suffix}"
                )
            );
            let entity = format!("doc_000000000000000000000000{suffix}");
            let mut expected = json!({"BoxId":"box","MessageId":"source","UniversalMessages":[{"ParentEntityId":entity,"UniversalMessageContent":STANDARD.encode(outbound(literal))}]});
            if let Some(key) = legacy {
                expected[key] = json!([{"ParentEntityId":entity,"SignedContent":{"Content":"PExlZ2FjeS8+","Signature":"ZGV0YWNoZWQ="}}]);
            }
            assert_eq!(body, &canonicalize_jcs_bytes(&expected)?, "{date}");
        }
    }
    Ok(())
}
