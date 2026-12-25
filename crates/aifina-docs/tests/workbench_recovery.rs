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

    // Combined F04-03: legacy checkpoint without intentDigest AND tampered amount (24050 -> 23550)
    // loads compatibly but MUST block replay until reconciled against the record owner.
    let mut legacy_tampered: serde_json::Value = serde_json::from_str(&disk)?;
    legacy_tampered[A]
        .as_object_mut()
        .ok_or("entry")?
        .remove("intentDigest");
    legacy_tampered[A]["edit"]["draft"]["lines"][1]["amount"]["minor"] = json!("23550");
    let mut resumed_tampered =
        PendingPosts::resume(&org, &serde_json::to_string(&legacy_tampered)?)?;
    assert!(resumed_tampered.needs_reconciliation(&a));
    let blocked = resumed_tampered
        .command(&a)
        .err()
        .ok_or("unreconciled legacy replay must fail")?;
    assert_eq!(
        (blocked.status, blocked.code.as_str()),
        (409, "aifina.idempotency.payload_mismatch")
    );
    let owner_draft = two_line_receipt_edit(ORG, A, old_cmd, "24050", 1)
        .draft()
        .clone();
    let mismatch = resumed_tampered
        .reconcile_legacy(&a, &owner_draft)
        .err()
        .ok_or("tampered legacy must fail owner reconciliation")?;
    assert_eq!(
        (mismatch.status, mismatch.code.as_str()),
        (409, "aifina.idempotency.payload_mismatch")
    );
    assert!(resumed_tampered.needs_reconciliation(&a));

    // Genuine legacy checkpoint without intentDigest unlocks only after exact owner reconciliation.
    let mut legacy_val: serde_json::Value = serde_json::from_str(&disk)?;
    legacy_val[A]
        .as_object_mut()
        .ok_or("entry")?
        .remove("intentDigest");
    let legacy_raw = serde_json::to_string(&legacy_val)?;
    let mut resumed = PendingPosts::resume(&org, &legacy_raw)?;
    assert!(resumed.needs_reconciliation(&a));
    assert_eq!(resumed.command(&a).err().ok_or("blocked")?.status, 409);
    resumed.reconcile_legacy(&a, &owner_draft)?;
    assert!(!resumed.needs_reconciliation(&a));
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
    let fresh_digest = fresh_val["pending"][A]["binding"]["requestDigest"]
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

    // F04-02: after acknowledge -> checkpoint -> resume, neither the rejected old key
    // nor the acknowledged key can be reused for a new sum.
    let post_ack_disk = restored.checkpoint()?;
    let mut post_ack_resumed = PendingPosts::resume(&org, &post_ack_disk)?;
    for retired in [old_cmd, new_cmd_id.as_str()] {
        let err = post_ack_resumed
            .submit(two_line_receipt_edit(ORG, A, retired, "23550", 1))
            .err()
            .ok_or("retired key reused after resume")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (409, "aifina.idempotency.payload_mismatch")
        );
    }
    Ok(())
}

fn two_line_create_payload(doc_id: &str, second_minor: i64) -> serde_json::Value {
    let first_minor: i64 = 10_000;
    let total = first_minor + second_minor;
    let money = |m: i64| json!({"minor": m.to_string(), "currency": "RUB"});
    let amounts = |m: i64| json!({"net": money(m), "vat": money(0), "gross": money(m)});
    let line = |id: &str, m: i64| {
        json!({
            "id": id,
            "qty_scaled_11": "100000000000",
            "price_scaled_11": (m * 1_000_000_000).to_string(),
            "accepted_qty_scaled_11": null,
            "vat_rate": {"num": 0, "den": 1},
            "rounding": "HALF_UP",
            "totals": amounts(m),
            "traces": []
        })
    };
    json!({
        "directionId": "dir_00000000000000000000000006",
        "document": {
            "header": {
                "id": doc_id,
                "kind": "UPD_503",
                "economic_date": "2026-04-15",
                "doc_signed_on": "2026-04-15",
                "edo_received_on": null,
                "accepted_on": null,
                "buyer_accept_code": null,
                "minor_exponent": 2,
                "totals": amounts(total)
            },
            "lines": [
                line("lin_00000000000000000000000001", first_minor),
                line("lin_00000000000000000000000002", second_minor)
            ],
            "advance_invoices": []
        },
        "renderData": {
            "sellerTitle": {"number": "UPD-340"},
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
        }
    })
}

#[test]
fn rejected_key_stays_retired_across_checkpoint_and_resume()
-> Result<(), Box<dyn std::error::Error>> {
    let org = OrgId::parse(ORG)?;
    let a = DocumentId::parse(A)?;
    let old_cmd = "cmd_00000000000000000000000021";
    let mut pending = PendingPosts::new(&org);
    assert!(pending.submit(two_line_receipt_edit(ORG, A, old_cmd, "24050", 1))?);
    let cp1: serde_json::Value = serde_json::from_str(&pending.checkpoint()?)?;
    let digest = cp1[A]["binding"]["requestDigest"]
        .as_str()
        .ok_or("digest")?;
    let problem = ProblemDetails::from_code("aifina.validation.invalid_payload", "Bad warehouse")
        .with_status(422)
        .with_retryable(false)
        .with_instance(format!("urn:sha256:{digest}"))
        .with_violations(vec![ProblemViolation {
            field: "/resources/lin_00000000000000000000000002".into(),
            code: "invalid_dimension".into(),
            message: "Bad warehouse".into(),
        }]);
    let released = pending.reject(&a, &problem).ok_or("reject must release")?;
    let rotated_key = released.draft()["idempotencyKey"]
        .as_str()
        .ok_or("rotated key")?
        .to_owned();
    assert_ne!(rotated_key, format!("post-{old_cmd}"));

    // Persist AFTER reject, restart queue, and attempt to submit 335.50 RUB with the old key.
    let disk = pending.checkpoint()?;
    drop(pending);
    let mut restarted = PendingPosts::resume(&org, &disk)?;
    let err = restarted
        .submit(two_line_receipt_edit(ORG, A, old_cmd, "23550", 1))
        .err()
        .ok_or("old key must remain retired after reject->checkpoint->resume")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (409, "aifina.idempotency.payload_mismatch")
    );
    assert_eq!(restarted.pending().count(), 0);
    // The rotated key for the corrected intent is accepted.
    assert!(restarted.submit(released)?);
    assert_eq!(restarted.command(&a)?.idempotency_key, rotated_key);
    Ok(())
}

#[test]
fn scoped_create_intent_freezes_body_and_isolates_profile_db_actor()
-> Result<(), Box<dyn std::error::Error>> {
    use aifina_docs::workbench::{IntentScope, create_field_error};
    let org = OrgId::parse(ORG)?;
    let a = DocumentId::parse(A)?;
    let scope = IntentScope::new(
        "desktop-sqlite",
        "db-primary-01",
        org.clone(),
        "usr_chief_1",
    )?;
    let mut q = PendingPosts::new_scoped(scope.clone())?;

    let body_340 = two_line_create_payload(A, 24_050);
    assert!(q.submit_create("create-34050-k5", &body_340, Some(1), [0, 5])?);
    // Duplicate identical click is a no-op; changed amount on same key conflicts.
    assert!(!q.submit_create("create-34050-k5", &body_340, Some(1), [0, 5])?);
    let body_335 = two_line_create_payload(A, 23_550);
    let conflict = q
        .submit_create("create-34050-k5", &body_335, Some(1), [0, 5])
        .err()
        .ok_or("changed create payload on same key must conflict")?;
    assert_eq!(
        (conflict.status, conflict.code.as_str()),
        (409, "aifina.idempotency.payload_mismatch")
    );

    let disk = q.checkpoint()?;
    let saved_digest = q
        .create_intent(&a)
        .ok_or("create intent")?
        .request_digest()
        .to_owned();
    drop(q);

    // Unscoped resume refuses scoped checkpoints.
    let unscoped_err = PendingPosts::resume(&org, &disk)
        .err()
        .ok_or("unscoped resume must refuse scoped checkpoint")?;
    assert_eq!(unscoped_err.status, 403);

    // F04-04: v2 checkpoint missing scope fails closed for both scoped and unscoped resume.
    let mut no_scope: serde_json::Value = serde_json::from_str(&disk)?;
    no_scope.as_object_mut().ok_or("obj")?.remove("scope");
    let no_scope_raw = serde_json::to_string(&no_scope)?;
    assert_eq!(
        PendingPosts::resume_scoped(&scope, &no_scope_raw)
            .err()
            .ok_or("v2 without scope must fail resume_scoped")?
            .status,
        403
    );
    assert_eq!(
        PendingPosts::resume(&org, &no_scope_raw)
            .err()
            .ok_or("v2 without scope retaining scopeDigest must fail resume")?
            .status,
        403
    );

    // F04-04: stripping BOTH scope and scopeDigest still fails closed.
    no_scope.as_object_mut().ok_or("obj")?.remove("scopeDigest");
    let stripped_raw = serde_json::to_string(&no_scope)?;
    assert_eq!(
        PendingPosts::resume_scoped(&scope, &stripped_raw)
            .err()
            .ok_or("stripped v2 must fail resume_scoped")?
            .status,
        403
    );
    assert_eq!(
        PendingPosts::resume(&org, &stripped_raw)
            .err()
            .ok_or("stripped v2 must fail intentDigest check on unscoped resume")?
            .status,
        409
    );

    // F04-04: mutating scope.actorId inside JSON fails even if caller presents the mutated scope.
    let mut forged_actor_val: serde_json::Value = serde_json::from_str(&disk)?;
    forged_actor_val["scope"]["actorId"] = json!("usr_other");
    let forged_scope =
        IntentScope::new("desktop-sqlite", "db-primary-01", org.clone(), "usr_other")?;
    let forged_err =
        PendingPosts::resume_scoped(&forged_scope, &serde_json::to_string(&forged_actor_val)?)
            .err()
            .ok_or("mutated scope inside checkpoint must fail digest check")?;
    assert_eq!(
        (forged_err.status, forged_err.code.as_str()),
        (409, "aifina.idempotency.payload_mismatch")
    );

    // F04-04: legacy v1 checkpoint (no version/scope) cannot be auto-assigned a scope.
    let mut v1_q = PendingPosts::new(&org);
    assert!(v1_q.submit(two_line_receipt_edit(
        ORG,
        A,
        "cmd_00000000000000000000000031",
        "24050",
        1
    ))?);
    let v1_disk = v1_q.checkpoint()?;
    assert_eq!(
        PendingPosts::resume_scoped(&scope, &v1_disk)
            .err()
            .ok_or("legacy v1 checkpoint must not be auto-assigned scope")?
            .status,
        403
    );

    // Foreign actor, database, profile (within same org) and foreign org fail closed without leaking draft.
    for foreign in [
        IntentScope::new("desktop-sqlite", "db-primary-01", org.clone(), "usr_other")?,
        IntentScope::new("desktop-sqlite", "db-other-02", org.clone(), "usr_chief_1")?,
        IntentScope::new("cloud-pg", "db-primary-01", org.clone(), "usr_chief_1")?,
        IntentScope::new(
            "desktop-sqlite",
            "db-primary-01",
            OrgId::generate(),
            "usr_chief_1",
        )?,
    ] {
        let err = PendingPosts::resume_scoped(&foreign, &disk)
            .err()
            .ok_or("foreign scope must be denied")?;
        assert_eq!(err.status, 403);
        assert!(!err.detail.contains("UPD-340"));
        assert!(!err.detail.contains("24050"));
    }

    // Tampered create checkpoint is rejected on resume.
    let tampered = disk.replace("24050", "23550");
    assert_ne!(tampered, disk);
    let tamper_err = PendingPosts::resume_scoped(&scope, &tampered)
        .err()
        .ok_or("tampered create checkpoint must fail")?;
    assert_eq!(
        (tamper_err.status, tamper_err.code.as_str()),
        (409, "aifina.idempotency.payload_mismatch")
    );

    // Valid scoped resume restores exact create command and key.
    let mut resumed = PendingPosts::resume_scoped(&scope, &disk)?;
    assert_eq!(resumed.pending_creates().count(), 1);
    let cmd = resumed.create_command(&a)?;
    assert_eq!(cmd.command_key, "docs.create_primary");
    assert_eq!(cmd.idempotency_key, "create-34050-k5");
    assert_eq!(
        cmd.payload["document"]["header"]["totals"]["gross"]["minor"],
        "34050"
    );

    // F04-06: foreign, shortened, or same-doc different-operation receipts cannot acknowledge.
    assert!(!resumed.acknowledge_create(&a, &receipt(B, &saved_digest)));
    let shortened_only_id = CommandReceipt {
        cmd_receipt_id: CommandReceiptId::generate(),
        status_code: 200,
        data: json!({"aggregateId": A}),
        idempotency_replayed: false,
    };
    let shortened_no_digest = CommandReceipt {
        cmd_receipt_id: CommandReceiptId::generate(),
        status_code: 200,
        data: json!({"aggregateId": A, "orgId": ORG}),
        idempotency_replayed: false,
    };
    let same_doc_other_op = receipt(A, SECOND);
    for invalid_rcpt in [shortened_only_id, shortened_no_digest, same_doc_other_op] {
        assert!(!resumed.acknowledge_create(&a, &invalid_rcpt));
    }
    assert_eq!(resumed.pending_creates().count(), 1);

    // Definitive 422 retires the create key across checkpoint/resume.
    let rej = create_field_error(&saved_digest, "/resources/lin_02", "Missing warehouse");
    let returned = resumed.reject_create(&a, &rej).ok_or("reject create")?;
    assert_eq!(returned.selection(), [0, 5]);
    assert_eq!(returned.ocr_index(), Some(1));
    let post_rej = resumed.checkpoint()?;
    let mut restarted = PendingPosts::resume_scoped(&scope, &post_rej)?;
    let reuse_err = restarted
        .submit_create("create-34050-k5", &body_335, Some(1), [0, 5])
        .err()
        .ok_or("retired create key must fail after restart")?;
    assert_eq!(
        (reuse_err.status, reuse_err.code.as_str()),
        (409, "aifina.idempotency.payload_mismatch")
    );

    // Removing intentDigest from a scoped checkpoint is rejected by scopeDigest.
    let mut stripped_digest_scoped: serde_json::Value = serde_json::from_str(&disk)?;
    stripped_digest_scoped["createIntents"][A]
        .as_object_mut()
        .ok_or("ci")?
        .remove("intentDigest");
    let scoped_strip_err =
        PendingPosts::resume_scoped(&scope, &serde_json::to_string(&stripped_digest_scoped)?)
            .err()
            .ok_or("stripping intentDigest on scoped checkpoint must fail")?;
    assert_eq!(scoped_strip_err.status, 409);

    // Unscoped legacy create intent without intentDigest blocks replay until owner reconciliation.
    let mut unscoped_create = PendingPosts::new(&org);
    assert!(unscoped_create.submit_create("create-34050-legacy", &body_340, Some(1), [0, 5])?);
    let mut legacy_val: serde_json::Value = serde_json::from_str(&unscoped_create.checkpoint()?)?;
    legacy_val["createIntents"][A]
        .as_object_mut()
        .ok_or("ci")?
        .remove("intentDigest");
    let mut legacy_q = PendingPosts::resume(&org, &serde_json::to_string(&legacy_val)?)?;
    assert!(legacy_q.create_needs_reconciliation(&a));
    assert_eq!(
        legacy_q.create_command(&a).err().ok_or("blocked")?.status,
        409
    );
    assert_eq!(
        legacy_q
            .reconcile_legacy_create(&a, &body_335)
            .err()
            .ok_or("mismatch")?
            .status,
        409
    );
    legacy_q.reconcile_legacy_create(&a, &body_340)?;
    assert!(!legacy_q.create_needs_reconciliation(&a));
    assert_eq!(
        legacy_q.create_command(&a)?.idempotency_key,
        "create-34050-legacy"
    );
    Ok(())
}

#[test]
fn legacy_c6da9e8d_v2_checkpoints_block_auto_replay_and_reconcile_for_owner()
-> Result<(), Box<dyn std::error::Error>> {
    use aifina_core::{canonicalize_jcs_string, jcs_sha256_hex};
    use aifina_docs::workbench::IntentScope;
    let org = OrgId::parse(ORG)?;
    let a = DocumentId::parse(A)?;
    let scope = IntentScope::new(
        "desktop-sqlite",
        "db-primary-01",
        org.clone(),
        "usr_chief_1",
    )?;
    let foreign_scope = IntentScope::new(
        "desktop-sqlite",
        "db-primary-01",
        org.clone(),
        "usr_chief_2",
    )?;
    let post_cmd_id = "cmd_00000000000000000000000041";
    let post_key = format!("post-{post_cmd_id}");
    let post_edit = two_line_receipt_edit(ORG, A, post_cmd_id, "24050", 1);
    let post_payload = json!({
        "docId": A,
        "expectedDraftRevision": 1,
        "resources": post_edit.draft()["resources"],
    });
    let post_body = canonicalize_jcs_string(&post_payload)?;
    let post_req_digest = jcs_sha256_hex(&("docs.post_primary", ORG, &post_key, &post_body))?;
    // Exact c6da9e8d formula: NO scope in intentDigest and NO scopeDigest on envelope.
    let legacy_post_digest =
        jcs_sha256_hex(&("docs.post_primary", ORG, &post_req_digest, &post_edit))?;

    let create_key = "create-34050-c6da9e8d";
    let create_body = two_line_create_payload(A, 24_050);
    let create_body_jcs = canonicalize_jcs_string(&create_body)?;
    let create_req_digest =
        jcs_sha256_hex(&("docs.create_primary", ORG, create_key, &create_body_jcs))?;
    // Exact c6da9e8d formula: NO scope in intentDigest and NO scopeDigest on envelope.
    let legacy_create_digest = jcs_sha256_hex(&(
        "docs.create_primary",
        ORG,
        &a,
        create_key,
        &create_req_digest,
        &create_body_jcs,
        Some(1_u32),
        [0_u32, 5_u32],
    ))?;

    let c6da9e8d_env = json!({
        "version": 2,
        "scope": scope,
        "pending": {
            (A): {
                "binding": {
                    "aggregateId": A,
                    "orgId": ORG,
                    "revision": 1,
                    "requestDigest": post_req_digest,
                },
                "edit": post_edit,
                "intentDigest": legacy_post_digest,
            }
        },
        "createIntents": {
            (A): {
                "aggregateId": A,
                "orgId": ORG,
                "idempotencyKey": create_key,
                "requestDigest": create_req_digest,
                "bodyJcs": create_body_jcs,
                "ocrIndex": 1,
                "selection": [0, 5],
                "intentDigest": legacy_create_digest,
            }
        }
    });
    let intact_raw = serde_json::to_string(&c6da9e8d_env)?;

    // 1. Intact c6da9e8d scoped snapshot refuses unscoped resume and foreign scope.
    assert_eq!(
        PendingPosts::resume(&org, &intact_raw)
            .err()
            .ok_or("unscoped resume must refuse intact c6da9e8d scoped checkpoint")?
            .status,
        403
    );
    assert_eq!(
        PendingPosts::resume_scoped(&foreign_scope, &intact_raw)
            .err()
            .ok_or("foreign scope must be denied")?
            .status,
        403
    );

    // 2. Stripping `scope` from c6da9e8d snapshot fails resume_scoped (403) and blocks
    //    automatic replay in resume() (409 until owner reconciliation).
    let mut stripped_val = c6da9e8d_env.clone();
    stripped_val.as_object_mut().ok_or("obj")?.remove("scope");
    let stripped_raw = serde_json::to_string(&stripped_val)?;
    assert_eq!(
        PendingPosts::resume_scoped(&scope, &stripped_raw)
            .err()
            .ok_or("stripped c6da9e8d must fail resume_scoped")?
            .status,
        403
    );
    let stripped_q = PendingPosts::resume(&org, &stripped_raw)?;
    assert!(stripped_q.needs_reconciliation(&a));
    assert!(stripped_q.create_needs_reconciliation(&a));
    assert_eq!(
        stripped_q
            .command(&a)
            .err()
            .ok_or("stripped POST must not auto-replay")?
            .status,
        409
    );
    assert_eq!(
        stripped_q
            .create_command(&a)
            .err()
            .ok_or("stripped CREATE must not auto-replay")?
            .status,
        409
    );

    // 3. Tampered c6da9e8d payload (24050 -> 23550) is rejected with 409 in both paths.
    let tampered_raw = intact_raw.replace("24050", "23550");
    assert_eq!(
        PendingPosts::resume_scoped(&scope, &tampered_raw)
            .err()
            .ok_or("tampered c6da9e8d scoped snapshot must fail")?
            .status,
        409
    );
    let tampered_stripped_raw = stripped_raw.replace("24050", "23550");
    assert_eq!(
        PendingPosts::resume(&org, &tampered_stripped_raw)
            .err()
            .ok_or("tampered stripped c6da9e8d snapshot must fail")?
            .status,
        409
    );

    // 4. Forged scope.actorId inside c6da9e8d snapshot cannot auto-replay.
    let mut forged_val = c6da9e8d_env.clone();
    forged_val["scope"]["actorId"] = json!("usr_chief_2");
    let forged_q =
        PendingPosts::resume_scoped(&foreign_scope, &serde_json::to_string(&forged_val)?)?;
    assert!(forged_q.needs_reconciliation(&a));
    assert!(forged_q.create_needs_reconciliation(&a));
    assert_eq!(forged_q.command(&a).err().ok_or("forged POST")?.status, 409);
    assert_eq!(
        forged_q
            .create_command(&a)
            .err()
            .ok_or("forged CREATE")?
            .status,
        409
    );

    // 5. Legitimate owner loads intact c6da9e8d scoped snapshot, reconciles both POST and
    //    CREATE against authoritative owner records, and upgrades to v2 with scopeDigest.
    let mut owner_q = PendingPosts::resume_scoped(&scope, &intact_raw)?;
    assert!(owner_q.needs_reconciliation(&a));
    assert!(owner_q.create_needs_reconciliation(&a));
    assert_eq!(owner_q.command(&a).err().ok_or("blocked POST")?.status, 409);
    assert_eq!(
        owner_q
            .create_command(&a)
            .err()
            .ok_or("blocked CREATE")?
            .status,
        409
    );
    let wrong_owner_draft = two_line_receipt_edit(ORG, A, post_cmd_id, "23550", 1)
        .draft()
        .clone();
    assert_eq!(
        owner_q
            .reconcile_legacy(&a, &wrong_owner_draft)
            .err()
            .ok_or("wrong owner POST draft must fail")?
            .status,
        409
    );
    assert_eq!(
        owner_q
            .reconcile_legacy_create(&a, &two_line_create_payload(A, 23_550))
            .err()
            .ok_or("wrong owner CREATE payload must fail")?
            .status,
        409
    );
    owner_q.reconcile_legacy(&a, post_edit.draft())?;
    owner_q.reconcile_legacy_create(&a, &create_body)?;
    assert!(!owner_q.needs_reconciliation(&a));
    assert!(!owner_q.create_needs_reconciliation(&a));
    assert_eq!(owner_q.command(&a)?.idempotency_key, post_key);
    assert_eq!(owner_q.create_command(&a)?.idempotency_key, create_key);

    // Re-saved checkpoint now carries scopeDigest and scope-bound intentDigests.
    let upgraded_raw = owner_q.checkpoint()?;
    let upgraded_val: serde_json::Value = serde_json::from_str(&upgraded_raw)?;
    assert!(upgraded_val.get("scopeDigest").is_some());
    let upgraded_q = PendingPosts::resume_scoped(&scope, &upgraded_raw)?;
    assert!(!upgraded_q.needs_reconciliation(&a));
    assert!(!upgraded_q.create_needs_reconciliation(&a));
    assert_eq!(upgraded_q.command(&a)?.idempotency_key, post_key);
    assert_eq!(upgraded_q.create_command(&a)?.idempotency_key, create_key);
    // Stripping scope + scopeDigest from upgraded checkpoint now fails immediately with 409.
    let mut upgraded_stripped = upgraded_val;
    let obj = upgraded_stripped.as_object_mut().ok_or("obj")?;
    obj.remove("scope");
    obj.remove("scopeDigest");
    assert_eq!(
        PendingPosts::resume(&org, &serde_json::to_string(&upgraded_stripped)?)
            .err()
            .ok_or("stripped upgraded snapshot must fail digest check")?
            .status,
        409
    );
    Ok(())
}
