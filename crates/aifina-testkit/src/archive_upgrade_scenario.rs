//! Shared archive predecessor, concurrent writers and restart oracle.
use crate::{
    archive_evidence_scenario::{DEMAND, inbound, pending, timestamp},
    archive_retention_scenario::{CONTROL, DOC, LOCKED, LONG, Res, VIEW, XML, seal},
    document_scenario::Call,
    ocr_attachment_scenario::send,
};
use aifina_core::{
    BusinessDate, CommandReceiptId, OrgId, ProblemDetails, TenantCtx, canonicalize_jcs_string,
};
use aifina_ports::{
    CommandBus, CommandReceipt, CustodyBlobRef, CustodyHoldMode, FileCustodyPort, QueryRequest,
    SemanticQuery,
};
use futures_util::future::join;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Independently calculated from the canonical signed document, including its initial horizon.
pub const DIGEST: &str = "0017c03780b1ee8e274702046753132d9e8794aecf21c1a7e49509852c63c3c4";
const CMS: &str = "05648f6b9cac41210472912f69a9e2a4376f93a72b5a49e3c4cd34e3cd165761";
/// A stale extension is distinct from an attempted WORM replacement.
pub const CONFLICT: &str = "aifina.archive.hold_conflict";
const MISSING: &str = "aifina.resource.not_found";

/// All three organizations reuse the envelope, signature, document and byte identities.
/// Only the first has CONTROL, the other two have DOC instead.
pub fn predecessor(c: &TenantCtx, owner: bool, pg: bool) -> Res<String> {
    let mut sql = inbound(&c.org_id, DEMAND, BusinessDate::parse("2026-03-05")?, pg)?;
    if !owner {
        sql = sql.replace(CONTROL, DOC);
    }
    sql += &timestamp(c, pg);
    Ok(sql)
}

/// Before and after migration, check actual envelope links and signed content.
pub const ORIGINAL: &str = "SELECT h.id,e.id,s.id,CAST(h.ext AS TEXT)
 FROM doc_header h JOIN doc_primary_header p ON p.org_id=h.org_id AND p.id=h.id
 JOIN doc_edo_envelope e ON e.org_id=h.org_id AND e.document_id=h.id
 JOIN doc_ukep_signature s ON s.org_id=e.org_id AND s.envelope_id=e.id
 WHERE h.org_id=$1 AND h.id='doc_01J00000000000000000000012'";

/// Readable predecessor, independent of JSON storage encoding.
pub fn original((doc, env, sig, ext): (String, String, String, String)) -> Res {
    assert_eq!(doc, LONG);
    assert_eq!(env, "doc_01J00000000000000000000093");
    assert_eq!(sig, "doc_01J00000000000000000000090");
    assert_eq!(
        serde_json::from_str::<Value>(&ext)?,
        json!({
            "original":{"fileId":"record","xmlBase64":"PG9yaWdpbmFsLz4NCg=="},"signature":"ZGV0YWNoZWQA/w=="
        })
    );
    Ok(())
}

/// Count the whole organization, including orphaned rows outside any join.
pub const COUNTS: &str = "SELECT
 (SELECT count(*) FROM doc_archive_manifest WHERE org_id=$1),
 (SELECT count(*) FROM doc_archive_artifact WHERE org_id=$1),
 (SELECT count(*) FROM doc_archive_evidence WHERE org_id=$1),
 (SELECT count(*) FROM custody_blob WHERE org_id=$1),
 (SELECT count(*) FROM sys_outbox WHERE org_id=$1 AND topic='docs.archive.restamp')";

/// Inspect the effective retention, independently of the unmodified signed JSON.
pub const RECORDS: &str =
    "SELECT a.id,a.filename,a.blob_ref,c.sha256_hex,c.hold_mode,c.retain_until_epoch_secs,
 m.retain_until,m.manifest_jcs,v.effective_retain_until
 FROM doc_archive_manifest m JOIN doc_archive_artifact a ON a.org_id=m.org_id AND a.manifest_id=m.id
 JOIN custody_blob c ON c.org_id=a.org_id AND c.blob_ref=a.blob_ref
 JOIN doc_edo_envelope e ON e.org_id=m.org_id AND e.document_id=m.document_id
 JOIN doc_ukep_signature s ON s.org_id=e.org_id AND s.envelope_id=e.id
 JOIN hr_pii_vault h ON h.org_id=s.org_id AND h.id=s.signer_vault_id
 JOIN pii_vault_subject v ON v.org_id=h.org_id AND v.id=h.subject_id
 WHERE m.org_id=$1 AND m.id=m.document_id AND m.retention_rule='SIX_YEARS'
 ORDER BY a.filename";

/// Archive row shape shared by both database drivers.
pub type Record = (
    String,
    String,
    String,
    String,
    String,
    i64,
    Option<String>,
    String,
    String,
);

fn expected() -> Value {
    json!({"documentId":LONG,"retentionRule":"SIX_YEARS","retainUntil":"2032-12-31","artifacts":[
        {"filename":"record.xml","blobRef":format!("vault://sha256/{XML}"),"sha256":XML},
        {"filename":"record.sig","blobRef":format!("vault://sha256/{CMS}"),"sha256":CMS}
    ]})
}

/// Verify each blob pointer, maximum hold, immutable manifest and artifact identity.
pub fn records(rows: &[Record], until: &str) -> Res {
    let seconds = match until {
        "2032-12-31" => 1_988_150_399,
        "2101-12-31" => 4_165_516_799,
        _ => return Err("unexpected retention".into()),
    };
    assert_eq!(rows.len(), 2);
    assert_ne!(rows[0].0, rows[1].0);
    for ((id, name, reference, sha, mode, expiry, end, raw, subject), (file, digest)) in
        rows.iter().zip([("record.sig", CMS), ("record.xml", XML)])
    {
        assert_eq!(aifina_core::PrefixedUlid::parse(id)?.prefix(), "art");
        assert_eq!(name, file);
        assert_eq!(reference, &format!("vault://sha256/{digest}"));
        assert_eq!(sha, digest);
        assert_eq!((mode.as_str(), *expiry), ("WORM_RETENTION", seconds));
        assert_eq!(end.as_deref(), Some(until));
        assert_eq!(subject, until);
        assert_eq!(raw, &canonicalize_jcs_string(&expected())?);
    }
    Ok(())
}

/// Content verification uses the production custody port, including the native encrypted mirror.
pub async fn content(cas: &dyn FileCustodyPort, org: &OrgId, extended: bool) -> Res {
    for hash in [XML, CMS] {
        let blob = CustodyBlobRef(format!("vault://sha256/{hash}"));
        let bytes = cas.get_blob_stream(org, &blob, None, None).await?;
        assert_eq!(hex::encode(Sha256::digest(bytes)), hash);
        // A shorter request must return the actual durable hold without lowering it.
        let hold = cas
            .apply_retention_hold(org, &blob, CustodyHoldMode::WormRetention, 1)
            .await?;
        assert_eq!(hold.mode, CustodyHoldMode::WormRetention);
        assert_eq!(
            hold.retain_until_epoch_seconds,
            if extended {
                4_165_516_799
            } else {
                1_988_150_399
            }
        );
    }
    Ok(())
}

/// Stable key across the precommit failure, two writers and cold replay.
pub fn initial() -> Call {
    Call::new(
        "docs.archive.seal",
        "archive-initial",
        json!({"docId":LONG,"retentionRule":"SIX_YEARS"}),
    )
}
fn extension(tag: &str, pin: &str, rule: &str) -> Call {
    Call::new(
        "docs.archive.seal",
        tag,
        json!({"docId":LONG,"expectedRetainUntil":pin,"retentionRule":rule}),
    )
}

async fn read(q: &dyn SemanticQuery, c: &TenantCtx, id: &str) -> Result<Value, ProblemDetails> {
    Ok(q.execute(
        c,
        QueryRequest {
            view_key: VIEW.into(),
            filters: json!({"id":id}),
            cursor: None,
            limit: 1,
        },
    )
    .await?
    .data)
}

/// Verify an exact admission or persistence failure.
pub fn denied<T>(outcome: Result<T, ProblemDetails>, status: u16, code: &str) -> Res {
    let e = outcome.err().ok_or("unexpected success")?;
    assert_eq!((e.status, e.code.as_str()), (status, code), "{e}");
    Ok(())
}

fn receipt(r: &CommandReceipt, again: bool, until: Option<&str>) -> Res {
    CommandReceiptId::parse(r.cmd_receipt_id.as_str())?;
    assert_eq!(r.idempotency_replayed, again);
    let data = r.data.get("data").unwrap_or(&r.data);
    assert_eq!(data["aggregateId"], LONG);
    assert_eq!(data["manifestBlake3"], DIGEST);
    if let Some(day) = until {
        assert_eq!(data["effectiveRetainUntil"], day);
    }
    Ok(())
}

/// Receipt identities are generated by each host, then pinned across its restart.
pub struct Committed {
    seal: CommandReceiptId,
    extension: CommandReceiptId,
    request: Call,
}

/// Serial reference run against the same business keys in another organization.
pub async fn serial(bus: &dyn CommandBus, q: &dyn SemanticQuery, c: &TenantCtx) -> Res {
    let first = send(bus, c, &initial()).await?;
    receipt(&first, false, None)?;
    let fifty = send(bus, c, &extension("medium", "2032-12-31", "FIFTY_YEARS")).await?;
    receipt(&fifty, false, Some("2076-12-31"))?;
    let max = send(
        bus,
        c,
        &extension("max", "2076-12-31", "SEVENTY_FIVE_YEARS"),
    )
    .await?;
    receipt(&max, false, Some("2101-12-31"))?;
    assert_ne!(first.cmd_receipt_id, fifty.cmd_receipt_id);
    assert_ne!(fifty.cmd_receipt_id, max.cmd_receipt_id);
    assert_eq!(read(q, c, LONG).await?, expected());
    Ok(())
}

/// Rendezvous before each pair of sends. The backend controls the writer reservation.
pub async fn concurrent(
    bus: &dyn CommandBus,
    q: &dyn SemanticQuery,
    c: &TenantCtx,
    dispatch: impl AsyncFn(Call) -> Res<Result<CommandReceipt, ProblemDetails>>,
) -> Res<Committed> {
    denied(read(q, c, LONG).await, 404, MISSING)?;
    denied(
        send(bus, c, &extension("no-seal", "2032-12-31", "OPEN_HOLD")).await,
        404,
        MISSING,
    )?;
    let (a, b) = join(dispatch(initial()), dispatch(initial())).await;
    let (first, second) = match (a?, b?) {
        (Ok(a), Ok(b)) if a.idempotency_replayed => (b, a),
        (Ok(a), Ok(b)) => (a, b),
        (Ok(r), Err(e)) | (Err(e), Ok(r)) => {
            denied::<()>(Err(e), 409, "aifina.idempotency.command_in_progress")?;
            (r, send(bus, c, &initial()).await?)
        }
        (Err(e), Err(_)) => return Err(e.into()),
    };
    receipt(&first, false, None)?;
    receipt(&second, true, None)?;
    assert_eq!(first.cmd_receipt_id, second.cmd_receipt_id);
    assert_eq!(read(q, c, LONG).await?, expected());
    let max = || extension("max-first", "2032-12-31", "SEVENTY_FIVE_YEARS");
    let (medium, large) = join(
        dispatch(extension("medium", "2032-12-31", "FIFTY_YEARS")),
        dispatch(max()),
    )
    .await;
    let (request, last) = match medium? {
        Ok(r) => {
            receipt(&r, false, Some("2076-12-31"))?;
            denied(large?, 409, CONFLICT)?;
            assert_eq!(read(q, c, LONG).await?, expected());
            let retry = extension("max-retry", "2076-12-31", "SEVENTY_FIVE_YEARS");
            let r = send(bus, c, &retry).await?;
            (retry, r)
        }
        Err(e) => {
            denied::<()>(Err(e), 409, CONFLICT)?;
            (max(), large??)
        }
    };
    receipt(&last, false, Some("2101-12-31"))?;
    assert_ne!(last.cmd_receipt_id, first.cmd_receipt_id);
    Ok(Committed {
        seal: first.cmd_receipt_id,
        extension: last.cmd_receipt_id,
        request,
    })
}

/// Retry the actual committed payloads after a lost response and reject stale/shorter holds.
pub async fn replay(
    bus: &dyn CommandBus,
    q: &dyn SemanticQuery,
    c: &TenantCtx,
    r: &Committed,
) -> Res {
    let first = send(bus, c, &initial()).await?;
    receipt(&first, true, None)?;
    assert_eq!(first.cmd_receipt_id, r.seal);
    let max = send(bus, c, &r.request).await?;
    receipt(&max, true, Some("2101-12-31"))?;
    assert_eq!(max.cmd_receipt_id, r.extension);
    for (call, status, code) in [
        (extension("stale", "2032-12-31", "OPEN_HOLD"), 409, CONFLICT),
        (extension("short", "2101-12-31", "SIX_YEARS"), 423, LOCKED),
        (seal(LONG, "replace"), 423, LOCKED),
    ] {
        denied(send(bus, c, &call).await, status, code)?;
        assert_eq!(read(q, c, LONG).await?, expected());
    }
    Ok(())
}

/// Reuse LONG in a third org. Its finite horizon must remain independent.
pub async fn independent(bus: &dyn CommandBus, q: &dyn SemanticQuery, c: &TenantCtx) -> Res {
    receipt(&send(bus, c, &initial()).await?, false, None)?;
    assert_eq!(read(q, c, LONG).await?, expected());
    denied(
        send(bus, c, &extension("foreign-pin", "2101-12-31", "OPEN_HOLD")).await,
        409,
        CONFLICT,
    )
}

/// Reuse document numbers, idempotency keys and byte streams across both tenant boundaries.
pub async fn isolation(
    bus: &dyn CommandBus,
    q: &dyn SemanticQuery,
    owner: &TenantCtx,
    others: [&TenantCtx; 2],
) -> Res {
    let scopes = [
        (owner, CONTROL, DOC),
        (others[0], DOC, CONTROL),
        (others[1], DOC, CONTROL),
    ];
    for (c, own, _) in scopes {
        let sent = send(bus, c, &seal(own, "own")).await?;
        assert_eq!(sent.data["aggregateId"], own);
        assert!(!sent.idempotency_replayed);
        let page = read(q, c, own).await?;
        assert_eq!(page["documentId"], own);
        assert_eq!(
            page["artifacts"][0]["sha256"],
            "d1a9e0140bd52e391937da7335c49312b223f1e1378c0f44f5f8b94062e84fe1"
        );
    }
    for (c, own, other) in scopes {
        assert_eq!(read(q, c, own).await?["documentId"], own);
        denied(read(q, c, other).await, 404, MISSING)?;
        let own_replay = send(bus, c, &seal(own, "own")).await?;
        assert!(own_replay.idempotency_replayed);
        denied(send(bus, c, &seal(other, "foreign")).await, 404, MISSING)?;
        let pin = Call::new(
            "docs.archive.seal",
            "foreign-extend",
            json!({
                "docId":other,"expectedRetainUntil":"2032-12-31","retentionRule":"OPEN_HOLD"
            }),
        );
        denied(send(bus, c, &pin).await, 404, MISSING)?;
        assert_eq!(read(q, c, LONG).await?, expected());
    }
    Ok(())
}

/// After foreign attempts each org still has exactly two intact seals and the private
/// document retains its initial finite hold.
pub const FINAL:&str="SELECT
 (SELECT count(*) FROM doc_archive_manifest WHERE org_id=$1),
 (SELECT count(*) FROM doc_archive_artifact WHERE org_id=$1),
 (SELECT count(*) FROM doc_archive_evidence WHERE org_id=$1),
 (SELECT count(*) FROM custody_blob WHERE org_id=$1),
 (SELECT count(*) FROM doc_archive_manifest WHERE org_id=$1 AND id<>'doc_01J00000000000000000000012' AND retain_until='2032-12-31')";

/// Every scheduled job must point to the surviving XML artifact and signature.
pub fn schedule(jobs: Vec<(i64, i64, String, String, i64)>, artifact: &str) -> Res {
    let job: Value = serde_json::from_str(&jobs.first().ok_or("missing job")?.3)?;
    assert_eq!(job["artifactId"], artifact);
    assert_eq!(job["signatureId"], "doc_01J00000000000000000000090");
    pending(jobs)
}
