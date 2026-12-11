//! Unit tests for `axioma-archive`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, DocumentId, OrgId, PrefixedUlid,
    ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_ports::{
    BoxFuture, CadesLevel, CmsSignature, CustodyBlobRef, CustodyHoldMode, CustodyHoldReceipt,
    CustodyIntegrityVerdict, CustodyPutReceipt, DualDbSqlTx, FileCustodyPort, SignatureRestampPort,
    SignatureRestampRequest, SqlCell, SqlParam, SqlRow,
};
use sha2::{Digest, Sha256};

use crate::{
    RESTAMP_OUTBOX_TOPIC, RestampJobPayload, RetentionHorizonCalculator, RetentionRule,
    SealArtifactInput, WormSealRequest, drain_restamp_outbox, schedule_restamp_job,
    seal_worm_document,
};

#[derive(Default)]
struct MockDb {
    executed: Vec<(String, Vec<SqlParam>)>,
    rows_queue: Vec<Vec<SqlRow>>,
}

impl DualDbSqlTx for MockDb {
    async fn lock_entity(&mut self, _org_id: &str, _key: &str) -> Result<(), ProblemDetails> {
        Ok(())
    }

    async fn query_rows(
        &mut self,
        _sql: &str,
        _args: Vec<SqlParam>,
    ) -> Result<Vec<SqlRow>, ProblemDetails> {
        if self.rows_queue.is_empty() {
            Ok(Vec::new())
        } else {
            Ok(self.rows_queue.remove(0))
        }
    }

    async fn execute(&mut self, sql: &str, args: Vec<SqlParam>) -> Result<u64, ProblemDetails> {
        self.executed.push((sql.to_owned(), args));
        Ok(1)
    }

    async fn verify_org(&mut self, _ctx: &TenantCtx) -> Result<(), ProblemDetails> {
        Ok(())
    }
}

#[derive(Default)]
struct MockCustody {
    blobs: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    holds: Arc<Mutex<Vec<(String, CustodyHoldMode, i64)>>>,
}

impl FileCustodyPort for MockCustody {
    fn put_immutable_blob<'a>(
        &'a self,
        _org_id: &'a OrgId,
        bytes: &'a [u8],
        _content_type: &'a str,
        _idempotency_key: &'a str,
    ) -> BoxFuture<'a, Result<CustodyPutReceipt, ProblemDetails>> {
        Box::pin(async move {
            let sha = hex::encode(Sha256::digest(bytes));
            let key = format!("vault://sha256/{sha}");
            if let Ok(mut map) = self.blobs.lock() {
                map.insert(key.clone(), bytes.to_vec());
            }
            Ok(CustodyPutReceipt {
                blob_ref: CustodyBlobRef(key),
                sha256_hex: sha,
                size_bytes: bytes.len() as u64,
                deduplicated: false,
            })
        })
    }

    fn get_blob_stream<'a>(
        &'a self,
        _org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
        _range_start: Option<u64>,
        _range_end_inclusive: Option<u64>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ProblemDetails>> {
        Box::pin(async move {
            let map = self
                .blobs
                .lock()
                .map_err(|_| ProblemDetails::from_code("aifina.storage.error", "lock"))?;
            map.get(&blob_ref.0).cloned().ok_or_else(|| {
                ProblemDetails::from_code("aifina.resource.not_found", "blob missing")
            })
        })
    }

    fn apply_retention_hold<'a>(
        &'a self,
        _org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
        mode: CustodyHoldMode,
        retain_until_epoch_seconds: i64,
    ) -> BoxFuture<'a, Result<CustodyHoldReceipt, ProblemDetails>> {
        Box::pin(async move {
            if let Ok(mut holds) = self.holds.lock() {
                holds.push((blob_ref.0.clone(), mode, retain_until_epoch_seconds));
            }
            Ok(CustodyHoldReceipt {
                blob_ref: blob_ref.clone(),
                mode,
                retain_until_epoch_seconds,
                locked_http_423: true,
            })
        })
    }

    fn verify_custody_integrity<'a>(
        &'a self,
        _org_id: &'a OrgId,
        _blob_ref: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<CustodyIntegrityVerdict, ProblemDetails>> {
        Box::pin(async move { Err(ProblemDetails::from_code("aifina.not_used", "unused")) })
    }

    fn delete_blob<'a>(
        &'a self,
        _org_id: &'a OrgId,
        _blob_ref: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move { Ok(()) })
    }
}

struct MockRestamper;

impl SignatureRestampPort for MockRestamper {
    fn restamp_signature<'a>(
        &'a self,
        _request: &'a SignatureRestampRequest,
    ) -> BoxFuture<'a, Result<CmsSignature, ProblemDetails>> {
        Box::pin(async move {
            Ok(CmsSignature {
                detached: true,
                level: CadesLevel::CadesEA,
                der_bytes: vec![0x30, 0x82, 0x01, 0x00],
            })
        })
    }
}

fn test_ctx() -> Result<TenantCtx, Box<dyn std::error::Error>> {
    Ok(TenantCtx {
        tenant_id: TenantId::parse("ten_01J00000000000000000000001")?,
        org_id: OrgId::parse("org_01J00000000000000000000001")?,
        actor_id: ActorId::parse("usr_01J00000000000000000000001")?,
        actor_kind: ActorKind::Human,
        session_id: SessionId::parse("ses_01J00000000000000000000001")?,
        active_role_id: "role_accountant".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::parse("cmd_01J00000000000000000000001")?,
        visible_direction_ids: "*".to_owned(),
        read_sensitive: false,
    })
}

#[test]
fn retention_horizon_calculator_computes_five_years_and_open_hold()
-> Result<(), Box<dyn std::error::Error>> {
    let end = BusinessDate::new(2026, 12, 31)?;
    let five = RetentionHorizonCalculator::calculate_horizon(RetentionRule::FiveYears, end, None)?;
    assert_eq!(five, Some(BusinessDate::new(2031, 12, 31)?));
    let open = RetentionHorizonCalculator::calculate_horizon(RetentionRule::OpenHold, end, None)?;
    assert_eq!(open, None);
    assert_eq!(
        RetentionHorizonCalculator::retain_until_epoch_seconds(None)?,
        i64::MAX
    );
    Ok(())
}

#[tokio::test]
async fn seal_worm_document_stores_manifest_and_applies_hold()
-> Result<(), Box<dyn std::error::Error>> {
    let ctx = test_ctx()?;
    let mut db = MockDb::default();
    let custody = MockCustody::default();
    let doc_id = DocumentId::generate();
    let res = seal_worm_document(
        &mut db,
        &custody,
        &ctx,
        WormSealRequest {
            document_id: doc_id.clone(),
            retention_rule: RetentionRule::FiveYears,
            period_end: BusinessDate::new(2026, 3, 31)?,
            event_date: None,
            artifacts: vec![SealArtifactInput {
                filename: "invoice.xml".to_owned(),
                bytes: b"<doc/>".to_vec(),
                content_type: "application/xml".to_owned(),
            }],
        },
        BusinessDate::new(2026, 4, 1)?,
        1_775_000_000_000,
    )
    .await?;

    assert_eq!(res.document_id, doc_id);
    assert_eq!(res.retain_until, Some(BusinessDate::new(2031, 12, 31)?));
    assert_eq!(res.artifacts.len(), 1);
    assert_eq!(db.executed.len(), 2);
    Ok(())
}

#[tokio::test]
async fn restamp_outbox_schedules_and_drains_due_job() -> Result<(), Box<dyn std::error::Error>> {
    let ctx = test_ctx()?;
    let custody = MockCustody::default();
    let blob_ref = CustodyBlobRef("vault://sha256/abc".to_owned());
    if let Ok(mut map) = custody.blobs.lock() {
        map.insert(blob_ref.0.clone(), b"original-doc".to_vec());
    }
    let payload = RestampJobPayload {
        document_id: PrefixedUlid::parse("doc_01J00000000000000000000001")?,
        artifact_id: "art_01J00000000000000000000001".to_owned(),
        signature_id: "sig_01J00000000000000000000001".to_owned(),
        blob_ref,
        tsa_url: None,
    };

    let mut db = MockDb::default();
    let event_id = schedule_restamp_job(&mut db, &ctx, &payload, 1000, 900).await?;
    assert!(event_id.starts_with("evt_"));
    assert_eq!(db.executed.len(), 2);

    let payload_jcs = aifina_core::canonicalize_jcs_string(&payload)?;
    let outbox_row = SqlRow(BTreeMap::from([
        ("event_id".to_owned(), SqlCell::Text(event_id)),
        ("payload_jcs".to_owned(), SqlCell::Text(payload_jcs)),
    ]));
    let sig_row = SqlRow(BTreeMap::from([
        ("cms_der".to_owned(), SqlCell::Blob(vec![0x30, 0x03])),
        ("evidence_seq".to_owned(), SqlCell::Int(0)),
    ]));
    db.rows_queue = vec![vec![outbox_row], vec![sig_row]];

    let outcome = drain_restamp_outbox(&mut db, &custody, &MockRestamper, &ctx, 1000, true).await?;
    assert_eq!(outcome.processed, 1);
    assert_eq!(outcome.evidence_seq, Some(1));
    assert_eq!(RESTAMP_OUTBOX_TOPIC, "docs.archive.restamp");
    Ok(())
}
