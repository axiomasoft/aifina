//! Receipt delivery order is independent of the optimistic navigation order.
#![forbid(unsafe_code)]
use aifina_core::{CommandReceiptId, DocumentId, OrgId, ProblemDetails, ProblemViolation};
use aifina_docs::workbench::{Edit, PendingPosts};
use aifina_ports::CommandReceipt;
use serde_json::json;

const ORG: &str = "org_00000000000000000000000001";
const A: &str = "doc_00000000000000000000000001";
const B: &str = "doc_00000000000000000000000002";
// Independently calculated SHA-256 vectors for canonical command tuples.
const FIRST: &str = "f95b64aab6f92d378411e5c309b5ddf9c073be459bd251860e4c619481abe374";
const SECOND: &str = "7ef499e6873d61b553253bf63c02e9c99e0930133655be5815fc3732e7a2805c";

fn edit(n: u8) -> Edit {
    Edit::capture(
        json!({"id":format!("doc_{n:026}"),"orgId":ORG,
        "cmdId":format!("cmd_{n:026}"),"idempotencyKey":format!("post-cmd_{n:026}"),
        "ocrBoxes":[{"field":"doc_number","bounds":[4,8,90,30]}],
        "number":format!("INV-{n}"),"revision":1,"resources":{}}),
        Some(0),
        [2, 4],
    )
}
fn receipt(id: &str, digest: &str) -> CommandReceipt {
    CommandReceipt {
        cmd_receipt_id: CommandReceiptId::generate(),
        status_code: 200,
        data: json!({"orgId":ORG,"aggregateId":id,"revision":1,"requestDigest":digest}),
        idempotency_replayed: false,
    }
}
#[test]
fn retry_and_reverse_delivery_preserve_only_the_rejected_edit()
-> Result<(), Box<dyn std::error::Error>> {
    let org = OrgId::parse(ORG)?;
    let (a, b) = (DocumentId::parse(A)?, DocumentId::parse(B)?);
    let mut pending = PendingPosts::new(&org);
    let mut advances = 0;
    for n in [1, 1, 2] {
        advances += usize::from(pending.submit(edit(n))?);
    }
    assert_eq!(advances, 2);
    let disk = pending.checkpoint()?;
    drop(pending);
    assert_eq!(
        PendingPosts::resume(&OrgId::generate(), &disk)
            .err()
            .ok_or("wrong scope")?
            .status,
        403
    );
    assert!(PendingPosts::resume(&org, &disk.replace(FIRST, SECOND)).is_err());
    let mut pending = PendingPosts::resume(&org, &disk)?;
    assert!(!pending.submit(edit(1))?);
    for _ in 0..2 {
        let c = pending.command(&a)?;
        assert_eq!(c.idempotency_key, "post-cmd_00000000000000000000000001");
        assert_eq!(
            c.payload,
            json!({"docId":A,"expectedDraftRevision":1,"resources":{}})
        );
    }
    assert!(
        pending
            .reject(
                &a,
                &ProblemDetails::from_code("aifina.runtime.shutting_down", "offline")
                    .with_status(503)
            )
            .is_none()
    );
    let mut accepted = receipt(A, FIRST);
    accepted.status_code = 202;
    assert!(!pending.acknowledge(&a, &accepted));
    let later = receipt(B, SECOND);
    assert!(!pending.acknowledge(&a, &later));
    assert!(!pending.acknowledge(&a, &receipt(B, FIRST)));
    assert!(!pending.acknowledge(&a, &receipt(A, SECOND)));
    for (field, value) in [("revision", json!(0)), ("orgId", json!(OrgId::generate()))] {
        let mut stale = receipt(A, FIRST);
        stale.data[field] = value;
        assert!(!pending.acknowledge(&a, &stale));
    }
    assert!(pending.acknowledge(&b, &later));
    assert!(!pending.acknowledge(&b, &later));
    assert_eq!(pending.posted(&b), Some(&later.cmd_receipt_id));
    assert!(!pending.submit(edit(2))?);
    assert_eq!(pending.posted(&a), None);
    let problem =
        ProblemDetails::from_code("aifina.validation.invalid_payload", "Missing dimension")
            .with_status(422)
            .with_retryable(false)
            .with_instance(format!("urn:sha256:{FIRST}"))
            .with_violations(vec![ProblemViolation {
                field: "/resources".into(),
                code: "invalid_dimension".into(),
                message: "Missing".into(),
            }]);
    let restored = pending.reject(&a, &problem).ok_or("rejected edit")?;
    assert_eq!(restored.selection, [2, 4]);
    assert_eq!(restored.ocr_index, Some(0));
    assert_eq!(
        restored.draft()["ocrBoxes"][0]["bounds"],
        json!([4, 8, 90, 30])
    );
    assert_eq!(restored.draft()["number"], "INV-1");
    assert_eq!(pending.pending().count(), 0);
    assert!(pending.submit(restored)?);
    assert_ne!(
        pending.command(&a)?.idempotency_key,
        "post-cmd_00000000000000000000000001"
    );
    assert!(pending.reject(&a, &problem).is_none());
    assert!(!pending.acknowledge(&a, &receipt(A, FIRST)));
    assert_eq!(
        pending
            .pending()
            .map(DocumentId::as_str)
            .collect::<Vec<_>>(),
        [A]
    );
    Ok(())
}

#[test]
fn native_replay_cannot_project_an_unrelated_receipt() -> Result<(), Box<dyn std::error::Error>> {
    use aifina_docs::workbench::verify_post_replay;
    let org = OrgId::parse(ORG)?;
    let payload =
        r#"{"docId":"doc_00000000000000000000000001","expectedDraftRevision":1,"resources":{}}"#;
    let key = "post-cmd_00000000000000000000000001";
    let mut legacy = receipt(A, FIRST);
    legacy.data = json!({"aggregateId":A});
    verify_post_replay(&org, "legacy-primary-post", payload, &legacy)?;
    for invalid in [legacy, receipt(B, FIRST), receipt(A, SECOND)] {
        let error = verify_post_replay(&org, key, payload, &invalid)
            .err()
            .ok_or("unbound receipt")?;
        assert_eq!(
            (error.status, error.code.as_str()),
            (409, "aifina.idempotency.payload_mismatch")
        );
    }
    Ok(())
}

fn two_line_receipt_edit(
    org: &str,
    doc_id: &str,
    cmd_id: &str,
    second_minor: &str,
    revision: i64,
) -> Edit {
    Edit::capture(
        json!({
            "id": doc_id,
            "orgId": org,
            "cmdId": cmd_id,
            "idempotencyKey": format!("post-{cmd_id}"),
            "ocrBoxes": [{"field": "doc_number", "bounds": [4, 8, 90, 30]}],
            "number": "UPD-340",
            "revision": revision,
            "lines": [
                {"id": "lin_00000000000000000000000001", "amount": {"minor": "10000", "currency": "RUB"}},
                {"id": "lin_00000000000000000000000002", "amount": {"minor": second_minor, "currency": "RUB"}}
            ],
            "resources": {
                "lin_00000000000000000000000001": {
                    "scopeKind": "STOCK_SKU",
                    "warehouseId": "whs_00000000000000000000000001",
                    "itemVariantId": "sku_00000000000000000000000001"
                },
                "lin_00000000000000000000000002": {
                    "scopeKind": "STOCK_SKU",
                    "warehouseId": "whs_00000000000000000000000002",
                    "itemVariantId": "sku_00000000000000000000000002"
                }
            }
        }),
        Some(0),
        [0, 3],
    )
}

#[test]
fn frozen_intent_blocks_tampering_and_old_key_reuse_for_new_sum()
-> Result<(), Box<dyn std::error::Error>> {
    let org = OrgId::parse(ORG)?;
    let a = DocumentId::parse(A)?;
    let old_cmd = "cmd_00000000000000000000000011";
    let old_key = format!("post-{old_cmd}");
    let mut pending = PendingPosts::new(&org);

    // Negative draft revision is rejected before freezing.
    let neg = two_line_receipt_edit(ORG, A, old_cmd, "24050", -1);
    let neg_err = pending.submit(neg).err().ok_or("negative rev")?;
    assert_eq!(
        (neg_err.status, neg_err.code.as_str()),
        (400, "aifina.validation.invalid_payload")
    );

    // Freeze two lines (100.00 + 240.50 = 340.50 RUB) with two distinct warehouses.
    let original = two_line_receipt_edit(ORG, A, old_cmd, "24050", 1);
    assert!(pending.submit(original)?);
    let disk = pending.checkpoint()?;
    let frozen_cmd = pending.command(&a)?;
    assert_eq!(frozen_cmd.idempotency_key, old_key);
    assert_eq!(
        frozen_cmd.payload["resources"]["lin_00000000000000000000000001"]["warehouseId"],
        "whs_00000000000000000000000001"
    );
    assert_eq!(
        frozen_cmd.payload["resources"]["lin_00000000000000000000000002"]["warehouseId"],
        "whs_00000000000000000000000002"
    );

    // Tampered draft amount (240.50 -> 235.50 = 335.50 RUB) inside checkpoint is rejected.
    let tampered = disk.replace("\"24050\"", "\"23550\"");
    assert_ne!(tampered, disk);
    let err = PendingPosts::resume(&org, &tampered)
        .err()
        .ok_or("tampered amount")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (409, "aifina.idempotency.payload_mismatch")
    );

    // Legacy checkpoint without intentDigest remains readable.
    let mut legacy_val: serde_json::Value = serde_json::from_str(&disk)?;
    legacy_val[A]
        .as_object_mut()
        .ok_or("entry")?
        .remove("intentDigest");
    let legacy_raw = serde_json::to_string(&legacy_val)?;
    let mut resumed = PendingPosts::resume(&org, &legacy_raw)?;
    assert_eq!(resumed.command(&a)?.idempotency_key, old_key);

    // While pending, a changed sum (335.50) cannot replace or steal the frozen attempt.
    assert!(!resumed.submit(two_line_receipt_edit(ORG, A, old_cmd, "23550", 1))?);
    assert_eq!(resumed.command(&a)?.idempotency_key, old_key);

    // Another document cannot reuse an active pending key.
    let reused_err = resumed
        .submit(two_line_receipt_edit(ORG, B, old_cmd, "23550", 1))
        .err()
        .ok_or("reused pending key")?;
    assert_eq!(
        (reused_err.status, reused_err.code.as_str()),
        (409, "aifina.idempotency.payload_mismatch")
    );

    // Duplicate idempotency keys across two validly-bound checkpoint entries fail closed.
    let mut dup_val: serde_json::Value = serde_json::from_str(&disk)?;
    let mut second_entry = dup_val[A].clone();
    let payload_b = json!({
        "docId": B,
        "expectedDraftRevision": 1,
        "resources": second_entry["edit"]["draft"]["resources"]
    });
    let body_b = aifina_core::canonicalize_jcs_string(&payload_b)?;
    let digest_b = aifina_core::jcs_sha256_hex(&("docs.post_primary", ORG, &old_key, &body_b))?;
    second_entry["binding"]["aggregateId"] = json!(B);
    second_entry["binding"]["requestDigest"] = json!(digest_b);
    second_entry["edit"]["draft"]["id"] = json!(B);
    second_entry
        .as_object_mut()
        .ok_or("dup")?
        .remove("intentDigest");
    dup_val[B] = second_entry;
    let dup_err = PendingPosts::resume(&org, &serde_json::to_string(&dup_val)?)
        .err()
        .ok_or("dup key")?;
    assert_eq!(
        (dup_err.status, dup_err.code.as_str()),
        (409, "aifina.idempotency.payload_mismatch")
    );

    // Reconstruct the binding digest to emit a matching definitive 422 rejection.
    let mut restored = PendingPosts::resume(&org, &disk)?;
    let digest = legacy_val[A]["binding"]["requestDigest"]
        .as_str()
        .ok_or("digest")?;
    let problem =
        ProblemDetails::from_code("aifina.validation.invalid_payload", "Missing warehouse")
            .with_status(422)
            .with_retryable(false)
            .with_instance(format!("urn:sha256:{digest}"))
            .with_violations(vec![ProblemViolation {
                field: "/resources/lin_00000000000000000000000002".into(),
                code: "invalid_dimension".into(),
                message: "Warehouse required".into(),
            }]);
    let after_reject = restored
        .reject(&a, &problem)
        .ok_or("reject should release")?;
    let new_key = after_reject.draft()["idempotencyKey"]
        .as_str()
        .ok_or("new key")?
        .to_owned();
    assert_ne!(new_key, old_key);

    // New sum (335.50) attempting to reuse the retired key is blocked with 409.
    let retired_err = restored
        .submit(two_line_receipt_edit(ORG, A, old_cmd, "23550", 1))
        .err()
        .ok_or("retired key reused")?;
    assert_eq!(
        (retired_err.status, retired_err.code.as_str()),
        (409, "aifina.idempotency.payload_mismatch")
    );

    // Freshly rotated key succeeds and blocks reuse by another document after acknowledge.
    assert!(restored.submit(after_reject)?);
    let new_cmd = restored.command(&a)?;
    let new_cmd_id = new_cmd
        .idempotency_key
        .strip_prefix("post-")
        .ok_or("prefix")?
        .to_owned();
    let fresh_disk = restored.checkpoint()?;
    let fresh_val: serde_json::Value = serde_json::from_str(&fresh_disk)?;
    let fresh_digest = fresh_val[A]["binding"]["requestDigest"]
        .as_str()
        .ok_or("fresh digest")?;
    let ack = receipt(A, fresh_digest);
    // Foreign receipt (wrong doc B) cannot acknowledge A.
    assert!(!restored.acknowledge(&a, &receipt(B, fresh_digest)));
    assert!(restored.acknowledge(&a, &ack));
    assert_eq!(restored.posted(&a), Some(&ack.cmd_receipt_id));
    let posted_reuse = restored
        .submit(two_line_receipt_edit(ORG, B, &new_cmd_id, "23550", 1))
        .err()
        .ok_or("posted key reused")?;
    assert_eq!(
        (posted_reuse.status, posted_reuse.code.as_str()),
        (409, "aifina.idempotency.payload_mismatch")
    );
    Ok(())
}
