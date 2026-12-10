//! Signed selections run through the same command/query entry points on both engines.
use super::{
    Database, Service,
    facts::{delivery, signed_payload},
};
use crate::adapters::finbridge::service::{INGEST, SignedCollection};
use aifina_core::TenantCtx;
use aifina_core::jcs_sha256_hex;
use aifina_ports::{CommandBus, SemanticQuery};
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};
use std::sync::Arc;
/// Build the cursor bounds for the supplied collection.
pub fn range(svc: &Service, after: i64, facts: &[Value]) -> Value {
    let mut page = json!(svc.source.envelope("finbridge.accounting.page.v1"));
    page["limit"] = json!(3);
    page["count"] = json!(facts.len());
    page["afterCursor"] = json!(after.to_string());
    page["throughCursor"] = facts
        .last()
        .map_or_else(|| json!(after.to_string()), |f| f["cursorSeq"].clone());
    page
}
/// Build an opaque or out-of-range signed member.
#[expect(
    clippy::expect_used,
    reason = "the signed fixture builder returns a JSON fact body"
)]
pub fn member(key: &SigningKey, cursor: i64, outside: bool) -> Value {
    let proof = delivery(key, 0, |f| {
        f["cursorSeq"] = json!(cursor.to_string());
        if outside {
            f["money"]["amount"] = json!("10000000000000.00");
        } else {
            f["specRevision"] = json!("2027-02");
        }
    });
    serde_json::from_str(proof["body"].as_str().expect("signed fact body"))
        .expect("retained fixture fact")
}
/// Build a signed collection with its original selection.
#[expect(
    clippy::expect_used,
    reason = "the collection builder signs both envelope fields immediately above"
)]
pub fn page(svc: &Service, key: &SigningKey, after: i64, facts: &[Value]) -> SignedCollection {
    let mut wire = range(svc, after, facts);
    wire["facts"] = json!(facts);
    let signed = signed_payload(key, after, &wire);
    SignedCollection {
        after,
        limit: 3,
        body: signed["body"]
            .as_str()
            .expect("signed collection body")
            .into(),
        signature: signed["signature"]
            .as_str()
            .expect("collection signature")
            .into(),
        manifest: None,
    }
}

/// Verify collection progress, retention, refusals and retry on the supplied bus.
pub async fn exercise(
    db: &impl Database,
    svc: &Arc<Service>,
    key: &SigningKey,
    ctx: &TenantCtx,
    bus: &dyn CommandBus,
    query: &dyn SemanticQuery,
) -> Result<(), Box<dyn std::error::Error>> {
    let org = &ctx.org_id;
    let mut previous = Vec::new();
    for (after, cursor) in [(0, 1), (1, 2)] {
        let c = page(svc, key, after, &[member(key, cursor, false)]);
        assert_eq!(svc.ingest_collection(bus, ctx, &c).await?, cursor);
        let slots = format!(
            "SELECT status || payload || idempotency_key FROM sync_inbox WHERE org_id='{org}'"
        );
        db.expect(&slots, &["inactive{}"]).await?;
        let proof = db.rows(&format!("SELECT signature_evidence_jcs FROM finbridge_delivery WHERE org_id='{org}' ORDER BY cursor_seq")).await?;
        assert_eq!(proof.len(), cursor as usize);
        assert_eq!(&proof[..proof.len() - 1], previous);
        let p = svc.prefix(query, ctx).await?;
        assert_eq!((p.processed, p.pending, p.confirmed), (cursor, cursor, 0));
        assert_eq!(
            serde_json::from_str::<Value>(proof.last().ok_or("missing stored collection proof")?)?
                ["collection"],
            json!(c)
        );
        previous = proof;
    }
    let facts = [
        member(key, 4, false),
        member(key, 8, true),
        member(key, 19, false),
    ];
    let selection = page(svc, key, 2, &facts);
    let legacy_page = json!(selection.page_member(0));
    assert!(svc.dispatch(bus, ctx, INGEST, legacy_page).await.is_err());
    let ingest = svc.ingest_collection(bus, ctx, &selection);
    assert_eq!(
        ingest
            .await
            .err()
            .ok_or("expected the signed operation to be refused")?
            .detail,
        "REFUSED_GL_RANGE"
    );
    let filter = json!({"retained":true});
    let retained = svc.inspect(query, ctx, filter).await?.data;
    assert_eq!(retained["collection"], json!(selection));
    assert_eq!(retained["index"], 1);
    let changed = page(svc, key, 4, &facts[2..]);
    let conflict = svc
        .ingest_collection(bus, ctx, &changed)
        .await
        .err()
        .ok_or("expected the signed operation to be refused")?;
    assert_eq!(conflict.status, 409);
    let single = signed_payload(key, 4, &facts[2]);
    let conflict = svc
        .dispatch(bus, ctx, INGEST, single)
        .await
        .err()
        .ok_or("expected the signed operation to be refused")?;
    assert_eq!(conflict.status, 409);
    let retry = svc
        .resume(bus, query, ctx)
        .await
        .err()
        .ok_or("expected the signed operation to be refused")?;
    assert_eq!(retry.detail, "REFUSED_GL_RANGE");
    let progress = svc.prefix(query, ctx).await?;
    assert_eq!(
        (progress.processed, progress.pending, progress.confirmed),
        (4, 4, 0)
    );
    Ok(())
}
/// Reconstruct the historical receipt key for the authenticated collection.
pub fn old_key(
    ctx: &TenantCtx,
    svc: &Service,
    identity: &Value,
) -> Result<String, aifina_core::JcsError> {
    let source = &svc.source;
    let key = jcs_sha256_hex(&(
        INGEST,
        ctx.tenant_id.as_str(),
        ctx.org_id.as_str(),
        &source.tenant_ref,
        &source.source.installation_ref,
        &source.source.environment,
        &source.source.seller_ref,
        &source.subscriber_ref,
        identity,
    ))?;
    if identity.get("previous").is_none()
        && (!ctx.read_sensitive || ctx.visible_direction_ids != "*")
    {
        jcs_sha256_hex(&(
            key,
            &ctx.actor_id,
            &ctx.active_role_id,
            &ctx.visible_direction_ids,
            ctx.read_sensitive,
        ))
    } else {
        Ok(key)
    }
}
