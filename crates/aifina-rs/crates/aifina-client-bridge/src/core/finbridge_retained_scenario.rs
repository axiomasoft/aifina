//! Signed selections run through the same command/query entry points on both engines.
use super::{Service, SigningKey, Value, delivery, jcs_sha256_hex, json, signed_payload};
use aifina_core::TenantCtx;
use aifina_ports::{CommandBus, SemanticQuery};
use aifina_store_sqlite::adapters::finbridge::service::{INGEST, SignedCollection};
use std::sync::Arc;
pub(super) fn range(svc: &Service, after: i64, facts: &[Value]) -> Value {
    let mut page = json!(svc.source.envelope("billium.accounting.page.v1"));
    page["limit"] = json!(3);
    page["count"] = json!(facts.len());
    page["afterCursor"] = json!(after.to_string());
    page["throughCursor"] = facts
        .last()
        .map_or_else(|| json!(after.to_string()), |f| f["cursorSeq"].clone());
    page
}
pub(super) fn member(key: &SigningKey, cursor: i64, outside: bool) -> Value {
    let proof = delivery(key, 0, |f| {
        f["cursorSeq"] = json!(cursor.to_string());
        if outside {
            f["money"]["amount"] = json!("10000000000000.00");
        } else {
            f["specRevision"] = json!("2027-02");
        }
    });
    serde_json::from_str(proof["body"].as_str().unwrap()).unwrap()
}
pub(super) fn page(
    svc: &Service,
    key: &SigningKey,
    after: i64,
    facts: &[Value],
) -> SignedCollection {
    let mut wire = range(svc, after, facts);
    wire["facts"] = json!(facts);
    let signed = signed_payload(key, after, &wire);
    SignedCollection {
        after,
        limit: 3,
        body: signed["body"].as_str().unwrap().into(),
        signature: signed["signature"].as_str().unwrap().into(),
        manifest: None,
    }
}

pub(super) async fn exercise(
    svc: &Arc<Service>,
    key: &SigningKey,
    ctx: &TenantCtx,
    bus: &dyn CommandBus,
    query: &dyn SemanticQuery,
) -> Result<(), Box<dyn std::error::Error>> {
    let facts = [
        member(key, 2, false),
        member(key, 8, true),
        member(key, 19, false),
    ];
    let selection = page(svc, key, 0, &facts);
    let legacy_page = json!({"kind":"page","after":0,"body":selection.body,"signature":selection.signature,"index":0});
    assert!(svc.dispatch(bus, ctx, INGEST, legacy_page).await.is_err());
    assert_eq!(
        svc.ingest_collection(bus, ctx, &selection)
            .await
            .unwrap_err()
            .detail,
        "REFUSED_GL_RANGE"
    );
    let retained = svc
        .inspect(query, ctx, json!({"retained":true}))
        .await?
        .data;
    assert_eq!(retained["collection"], json!(selection));
    assert_eq!(retained["index"], 1);
    let changed = page(svc, key, 2, &facts[2..]);
    assert_eq!(
        svc.ingest_collection(bus, ctx, &changed)
            .await
            .unwrap_err()
            .status,
        409
    );
    assert_eq!(
        svc.dispatch(bus, ctx, INGEST, signed_payload(key, 2, &facts[2]))
            .await
            .unwrap_err()
            .status,
        409
    );
    let retry = svc.resume(bus, query, ctx).await.unwrap_err();
    assert_eq!(retry.detail, "REFUSED_GL_RANGE");
    let progress = svc.prefix(query, ctx).await?;
    assert_eq!(
        (progress.processed, progress.pending, progress.confirmed),
        (2, 2, 0)
    );
    Ok(())
}
pub(super) fn old_key(
    ctx: &TenantCtx,
    svc: &Service,
    identity: &Value,
) -> Result<String, aifina_core::JcsError> {
    let source = &svc.source;
    jcs_sha256_hex(&(
        INGEST,
        ctx.tenant_id.as_str(),
        ctx.org_id.as_str(),
        &source.tenant_ref,
        &source.source.installation_ref,
        &source.source.environment,
        &source.source.seller_ref,
        &source.subscriber_ref,
        identity,
    ))
}
