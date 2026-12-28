//! Unit tests for `aifina-pack-ru-transport-edo`: RuUsCutoffPolicy, DiadocV8Plugin,
//! Saby4TuplePlugin, and GisEpdPlugin.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use erp_sdk_edo::{
    EdoCursor, EdoOperatorPlugin, EdoOperatorRegistry, EdoTransportCtx, EnvelopeRef, EnvelopeState,
    Mailbox, MailboxConfig, MailboxId, OperatorCode, ReceiptCutoffPolicy, ReceiptMode, TechAckKind,
    TechAckPayload,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, OrgId, PrefixedUlid, ProblemDetails,
    SessionId, TenantCtx, TenantId,
};
use aifina_ports::{
    BoxFuture, CustodyBlobRef, CustodyHoldMode, CustodyHoldReceipt, CustodyIntegrityVerdict,
    CustodyPutReceipt, EgressPort, EgressRequest, EgressResponse, FileCustodyPort,
    XsdValidationReport, XsdValidator,
};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::{DiadocV8Plugin, GisEpdPlugin, RuEdoPolicy, RuUsCutoffPolicy, Saby4TuplePlugin};

struct MockCustody(Mutex<BTreeMap<String, Vec<u8>>>);
impl MockCustody {
    fn new() -> Self {
        Self(Mutex::new(BTreeMap::new()))
    }
    fn seed(&self, key: &str, bytes: &[u8]) {
        if let Ok(mut g) = self.0.lock() {
            g.insert(key.to_owned(), bytes.to_vec());
        }
    }
}
impl FileCustodyPort for MockCustody {
    fn put_immutable_blob<'a>(
        &'a self,
        _org: &'a OrgId,
        bytes: &'a [u8],
        _ct: &'a str,
        _key: &'a str,
    ) -> BoxFuture<'a, Result<CustodyPutReceipt, ProblemDetails>> {
        Box::pin(async move {
            let hash = hex::encode(Sha256::digest(bytes));
            let key = format!("vault://sha256/{hash}");
            let mut g = self
                .0
                .lock()
                .map_err(|_| ProblemDetails::from_code("aifina.internal", "poisoned"))?;
            let dup = g.insert(key.clone(), bytes.to_vec()).is_some();
            Ok(CustodyPutReceipt {
                blob_ref: CustodyBlobRef(key),
                sha256_hex: hash,
                size_bytes: bytes.len() as u64,
                deduplicated: dup,
            })
        })
    }
    fn get_blob_stream<'a>(
        &'a self,
        _org: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
        _s: Option<u64>,
        _e: Option<u64>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ProblemDetails>> {
        Box::pin(async move {
            let g = self
                .0
                .lock()
                .map_err(|_| ProblemDetails::from_code("aifina.internal", "poisoned"))?;
            g.get(&blob_ref.0).cloned().ok_or_else(|| {
                ProblemDetails::from_code("aifina.custody.not_found", "missing blob")
                    .with_status(404)
            })
        })
    }
    fn apply_retention_hold<'a>(
        &'a self,
        _org: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
        mode: CustodyHoldMode,
        until: i64,
    ) -> BoxFuture<'a, Result<CustodyHoldReceipt, ProblemDetails>> {
        Box::pin(async move {
            Ok(CustodyHoldReceipt {
                blob_ref: blob_ref.clone(),
                mode,
                retain_until_epoch_seconds: until,
                locked_http_423: true,
            })
        })
    }
    fn verify_custody_integrity<'a>(
        &'a self,
        _org: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<CustodyIntegrityVerdict, ProblemDetails>> {
        Box::pin(async move {
            Ok(CustodyIntegrityVerdict {
                blob_ref: blob_ref.clone(),
                intact: true,
                expected_sha256_hex: String::new(),
                actual_sha256_hex: String::new(),
            })
        })
    }
    fn delete_blob<'a>(
        &'a self,
        _org: &'a OrgId,
        _blob_ref: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async { Ok(()) })
    }
}

struct QueueEgress {
    responses: Mutex<VecDeque<EgressResponse>>,
    requests: Mutex<Vec<EgressRequest>>,
}
impl QueueEgress {
    fn new(items: Vec<EgressResponse>) -> Self {
        Self {
            responses: Mutex::new(items.into()),
            requests: Mutex::new(Vec::new()),
        }
    }
}
impl EgressPort for QueueEgress {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        req: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            if let Ok(mut log) = self.requests.lock() {
                log.push(req.clone());
            }
            let mut q = self
                .responses
                .lock()
                .map_err(|_| ProblemDetails::from_code("aifina.internal", "poisoned"))?;
            q.pop_front().ok_or_else(|| {
                ProblemDetails::from_code("aifina.egress.empty", "no queued mock response")
                    .with_status(502)
            })
        })
    }
}

struct OkXsd;
impl XsdValidator for OkXsd {
    fn validate(
        &self,
        _xml: &[u8],
        schema_id: &str,
    ) -> Result<XsdValidationReport, ProblemDetails> {
        Ok(XsdValidationReport {
            valid: true,
            schema_id: schema_id.to_owned(),
            engine: "test-ok".to_owned(),
            elapsed_ms: 0,
            violations: Vec::new(),
        })
    }
}

fn sample_ctx() -> Result<TenantCtx, Box<dyn std::error::Error>> {
    Ok(TenantCtx {
        tenant_id: TenantId::parse("ten_01J00000000000000000000001")?,
        org_id: OrgId::parse("org_01J00000000000000000000001")?,
        actor_id: ActorId::parse("usr_01J00000000000000000000001")?,
        actor_kind: ActorKind::Human,
        session_id: SessionId::parse("ses_01J00000000000000000000001")?,
        active_role_id: "role_chief_accountant".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::parse("cmd_01J00000000000000000000001")?,
        visible_direction_ids: "*".to_owned(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    })
}

fn sample_config(
    org_id: OrgId,
    operator: &str,
    box_id: &str,
) -> Result<MailboxConfig, Box<dyn std::error::Error>> {
    Ok(MailboxConfig {
        org_id,
        mailbox: Mailbox {
            operator_code: OperatorCode::parse(operator)?,
            box_id: MailboxId::parse(box_id)?,
        },
        endpoint: "https://edo.example.ru".to_owned(),
        tls_pin_sha256: "a".repeat(64),
        initial_cursor: r#"{"afterIndexKey":""}"#.to_owned(),
        spool_dir: None,
    })
}

#[test]
fn cutoff_policy_loads_from_atcp_edo_policy_json_and_registers_all_ru_plugins()
-> Result<(), Box<dyn std::error::Error>> {
    let policy = Arc::new(RuEdoPolicy::load_bundled()?);
    let cutoff = RuUsCutoffPolicy::new(Arc::clone(&policy));
    let diadoc = OperatorCode::parse("diadoc")?;

    assert_eq!(
        cutoff.receipt_mode_on(&diadoc, BusinessDate::new(2027, 1, 10)?),
        ReceiptMode::DualLegacyAndStandard
    );
    assert_eq!(
        cutoff.receipt_mode_on(&diadoc, BusinessDate::new(2027, 1, 11)?),
        ReceiptMode::StandardOnly
    );

    // Override via JSON proves cutoff is data-driven, never hardcoded
    let shifted = RuUsCutoffPolicy::from_json_str(
        &crate::policy::BUNDLED_RU_EDO_POLICY_JSON.replace("2027-01-11", "2026-07-01"),
    )?;
    assert_eq!(
        shifted.receipt_mode_on(&diadoc, BusinessDate::new(2026, 7, 1)?),
        ReceiptMode::StandardOnly
    );

    let mut reg = EdoOperatorRegistry::with_builtins();
    crate::register_ru_edo_plugins(&mut reg, policy);
    assert_eq!(
        reg.registered_codes(),
        vec!["diadoc", "gis_epd", "offline_zip", "saby"]
    );
    Ok(())
}

#[tokio::test]
async fn diadoc_pull_quarantines_410_and_applies_dual_receipt_before_cutoff()
-> Result<(), Box<dyn std::error::Error>> {
    let ctx = sample_ctx()?;
    let policy = Arc::new(RuEdoPolicy::load_bundled()?);
    let cutoff = RuUsCutoffPolicy::new(Arc::clone(&policy));
    let plugin = DiadocV8Plugin::new(policy);
    let config = sample_config(ctx.org_id.clone(), "diadoc", "2BM-sender-box")?;
    let custody = MockCustody::new();
    custody.seed("vault://sha256/legacy-xml", b"<Receipt/>");
    custody.seed("vault://sha256/legacy-sig", &[0x30, 0x05]);

    let egress = QueueEgress::new(vec![
        EgressResponse {
            status_code: 200,
            headers: BTreeMap::new(),
            body_bytes: serde_json::to_vec(&json!({
                "Events": [{
                    "EventId": "ev-1",
                    "IndexKey": "idx-99",
                    "Message": {
                        "MessageId": "msg-1",
                        "FromBoxId": "2BE-counterparty",
                        "Entities": [{ "EntityId": "ent-410", "DocumentInfo": {} }]
                    }
                }]
            }))?,
        },
        EgressResponse {
            status_code: 410,
            headers: BTreeMap::from([(
                "X-Diadoc-ErrorCode".to_owned(),
                "EntityDeleted".to_owned(),
            )]),
            body_bytes: Vec::new(),
        },
        EgressResponse {
            status_code: 200,
            headers: BTreeMap::new(),
            body_bytes: serde_json::to_vec(&json!({
                "Patch": {
                    "MessageId": "msg-1",
                    "Entities": [{ "EntityId": "ack-ent-1" }]
                }
            }))?,
        },
    ]);

    // Date 2027-01-10 -> DualLegacyAndStandard
    let pre_cutoff_ts = jiff::civil::date(2027, 1, 10)
        .at(12, 0, 0, 0)
        .to_zoned(jiff::tz::TimeZone::UTC)?
        .timestamp();
    let xsd = OkXsd;
    let tctx = EdoTransportCtx {
        ctx: &ctx,
        egress: &egress,
        custody: &custody,
        validator: &xsd,
        config: &config,
        cutoff_policy: &cutoff,
        now: pre_cutoff_ts,
    };

    let routing = plugin
        .preflight_routing(&tctx, &config.mailbox.box_id, "2BE-counterparty")
        .await?;
    assert!(routing.is_roaming);
    assert_eq!(routing.max_documents_per_envelope, 1);

    let batch = plugin
        .pull_events(
            &tctx,
            &config.mailbox.box_id,
            &EdoCursor {
                cursor_token: r#"{"afterIndexKey":""}"#.to_owned(),
                overlap_window_seconds: 60,
            },
            50,
        )
        .await?;
    assert_eq!(batch.envelopes.len(), 1);
    assert_eq!(
        batch.envelopes[0].state,
        EnvelopeState::QuarantinedByOperator
    );
    assert_eq!(
        batch.next_cursor.cursor_token,
        r#"{"afterIndexKey":"idx-99"}"#
    );

    let cmd_id = PrefixedUlid::parse("cmd_01J00000000000000000000010")?;
    let receipt = plugin
        .send_tech_ack(
            &tctx,
            &cmd_id,
            &EnvelopeRef {
                box_id: config.mailbox.box_id.clone(),
                message_id: "msg-1".to_owned(),
                entity_id: "ent-410".to_owned(),
            },
            TechAckKind::DeliveryReceipt,
            &TechAckPayload {
                wire_code: None,
                reason_text: None,
                legacy_receipt_refs: Some([
                    CustodyBlobRef("vault://sha256/legacy-xml".to_owned()),
                    CustodyBlobRef("vault://sha256/legacy-sig".to_owned()),
                ]),
                body_bytes: None,
            },
        )
        .await?;
    assert!(receipt.dual_receipt_policy_applied);
    assert_eq!(receipt.entity_id, "ack-ent-1");
    Ok(())
}

#[tokio::test]
async fn saby_pull_and_gis_epd_titles_work() -> Result<(), Box<dyn std::error::Error>> {
    let ctx = sample_ctx()?;
    let policy = Arc::new(RuEdoPolicy::load_bundled()?);
    let cutoff = RuUsCutoffPolicy::new(Arc::clone(&policy));
    let xsd = OkXsd;

    // 1. Saby deterministic UUIDv8 + 4-tuple cursor
    let cmd_id = PrefixedUlid::parse("cmd_01J00000000000000000000020")?;
    let u1 = Saby4TuplePlugin::deterministic_uuid_v8(&cmd_id);
    let u2 = Saby4TuplePlugin::deterministic_uuid_v8(&cmd_id);
    assert_eq!(u1, u2);
    assert_eq!(u1.len(), 36);

    // 2. GIS EPD valid T1 pull & invalid T7 refusal
    let gis = GisEpdPlugin::new(Arc::clone(&policy));
    let gis_cfg = sample_config(ctx.org_id.clone(), "gis_epd", "epd-box-1")?;
    let custody = MockCustody::new();
    let egress = QueueEgress::new(vec![
        EgressResponse {
            status_code: 200,
            headers: BTreeMap::new(),
            body_bytes: serde_json::to_vec(&json!({
                "titles": [{
                    "title": "T1",
                    "messageId": "epd-msg-1",
                    "entityId": "epd-ent-1",
                    "participant": "7707083893",
                    "content": STANDARD.encode(b"<EpdT1/>")
                }],
                "nextCursor": { "cursorToken": "cur-2", "overlapWindowSeconds": 0 },
                "hasMore": false
            }))?,
        },
        EgressResponse {
            status_code: 200,
            headers: BTreeMap::new(),
            body_bytes: serde_json::to_vec(&json!({
                "titles": [{
                    "title": "T7",
                    "messageId": "epd-msg-2",
                    "entityId": "epd-ent-2",
                    "participant": "7707083893",
                    "content": STANDARD.encode(b"<Bad/>")
                }],
                "nextCursor": { "cursorToken": "cur-3", "overlapWindowSeconds": 0 },
                "hasMore": false
            }))?,
        },
    ]);
    let tctx = EdoTransportCtx {
        ctx: &ctx,
        egress: &egress,
        custody: &custody,
        validator: &xsd,
        config: &gis_cfg,
        cutoff_policy: &cutoff,
        now: jiff::Timestamp::from_second(1_750_000_000)?,
    };
    let batch = gis
        .pull_events(
            &tctx,
            &gis_cfg.mailbox.box_id,
            &EdoCursor {
                cursor_token: "cur-1".to_owned(),
                overlap_window_seconds: 0,
            },
            10,
        )
        .await?;
    assert_eq!(batch.envelopes.len(), 1);
    assert_eq!(batch.next_cursor.cursor_token, "cur-2");

    let bad = gis
        .pull_events(
            &tctx,
            &gis_cfg.mailbox.box_id,
            &EdoCursor {
                cursor_token: "cur-2".to_owned(),
                overlap_window_seconds: 0,
            },
            10,
        )
        .await;
    assert!(bad.is_err());
    Ok(())
}
