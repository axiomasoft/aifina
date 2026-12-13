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
