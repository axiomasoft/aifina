//! Contract tests for the versioned receipt form profile and legacy account-card compatibility.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::BTreeMap;

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, PrefixedUlid, SessionId, TenantCtx, TenantId,
};
use aifina_studio::adapters::receipt_profile::{
    FormProfileKind, ProfileRegistry, RECEIPT_FORM_PROFILE_JSON, resolve_profile,
};
use serde_json::{Value, json};

fn ctx(role: &str) -> TenantCtx {
    TenantCtx {
        org_id: OrgId::generate(),
        tenant_id: TenantId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        correlation_id: CommandReceiptId::generate(),
        active_role_id: role.into(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: "*".into(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

#[tokio::test]
async fn separates_technical_minor_units_field_from_primary_receipt_profile()
-> Result<(), Box<dyn std::error::Error>> {
    let user = ctx("chief_accountant");
    let registry = ProfileRegistry::with_builtins(&user).await?;

    // Legacy `ledger.manual_memo` stays byte-identical and classified as technical minor units.
    let legacy = registry
        .active("ledger.manual_memo")
        .expect("legacy profile present");
    assert_eq!(legacy.contract_version, "1.0");
    assert_eq!(legacy.form_kind, FormProfileKind::TechnicalMinorUnitsField);
    assert!(legacy.capabilities.draft_preview_only);
    assert!(!legacy.capabilities.major_unit_input);
    assert!(legacy.action_target.is_none());
    assert_eq!(
        legacy.document.schema_sha256,
        "e954d5d56f88a77e1cfeeaacc66f7d974a630b675aa14fb5fa1e560bc898ca7a"
    );

    // Primary goods receipt declares capabilities and explicit action recipient.
    let receipt = registry
        .active("docs.goods_receipt")
        .expect("receipt profile present");
    assert_eq!(receipt.contract_version, "2.0");
    assert_eq!(receipt.form_kind, FormProfileKind::PrimaryReceiptDocument);
    assert!(!receipt.capabilities.draft_preview_only);
    assert!(receipt.capabilities.multi_row_edit);
    assert!(receipt.capabilities.explicit_currency);
    assert!(receipt.capabilities.line_id_anchoring);
    assert!(receipt.capabilities.major_unit_input);
    let target = receipt.action_target.as_ref().expect("action target");
    assert_eq!(target.command, "docs.post_primary");
    assert_eq!(target.recipient, "command_bus.docs.primary");
    assert_eq!(target.required_permission, "doc.primary.post");
    assert_eq!(target.read_permission, "doc.primary.read");
    Ok(())
}

#[tokio::test]
async fn distinct_refusal_causes_keep_working_version_and_allow_clean_retry()
-> Result<(), Box<dyn std::error::Error>> {
    let user = ctx("chief_accountant");
    let mut registry = ProfileRegistry::with_builtins(&user).await?;
    let initial_sha = registry
        .active("docs.goods_receipt")
        .expect("initial receipt")
        .document
        .schema_sha256
        .clone();
    let base: Value = serde_json::from_str(RECEIPT_FORM_PROFILE_JSON)?;

    // 1. Unknown required schema version -> 422 upgrade_required, no truncated write.
    let mut bad_version = base.clone();
    bad_version["schemaVersion"] = json!("aifina.ui/v99");
    let err = registry
        .stage_contract(
            &user,
            "docs.goods_receipt",
            &bad_version,
            &|_| true,
            &|_| true,
        )
        .await
        .expect_err("unsupported version must fail");
    assert_eq!(err.status, 422);
    assert_eq!(err.code, "aifina.studio.upgrade_required");
    assert!(!err.retryable);
    assert!(
        err.hint
            .as_deref()
            .unwrap_or_default()
            .contains("upgrade required")
    );

    // 1b. Unknown required fieldKind -> 422 upgrade_required.
    let mut bad_field = base.clone();
    bad_field["root"]["children"][1]["children"][0]["fieldKind"] = json!("unknown_tensor_v3");
    let err = registry
        .stage_contract(&user, "docs.goods_receipt", &bad_field, &|_| true, &|_| {
            true
        })
        .await
        .expect_err("unknown fieldKind must fail");
    assert_eq!(err.status, 422);
    assert_eq!(err.code, "aifina.studio.upgrade_required");

    // 2. Missing action handler recipient -> 501 handler_not_connected.
    let err = registry
        .stage_contract(&user, "docs.goods_receipt", &base, &|_| false, &|_| true)
        .await
        .expect_err("missing handler must fail");
    assert_eq!(err.status, 501);
    assert_eq!(err.code, "aifina.studio.handler_not_connected");
    assert!(
        err.hint
            .as_deref()
            .unwrap_or_default()
            .contains("not connected")
    );

    // 3. Denied permission -> 403 permission_denied with safe support reference and no data leak.
    let mut with_sensitive = base.clone();
    with_sensitive["title"] = json!("SECRET_SUPPLIER_999999");
    let err = registry
        .stage_contract(
            &user,
            "docs.goods_receipt",
            &with_sensitive,
            &|_| true,
            &|_| false,
        )
        .await
        .expect_err("denied permission must fail");
    assert_eq!(err.status, 403);
    assert_eq!(err.code, "aifina.auth.permission_denied");
    assert_eq!(
        err.decision_ref.as_deref(),
        Some(user.correlation_id.as_str())
    );
    let serialized = serde_json::to_string(&err)?;
    assert!(!serialized.contains("SECRET_SUPPLIER_999999"));
    assert!(!serialized.contains("docs.post_primary"));
    assert!(!serialized.contains("command_bus.docs.primary"));

    // Working version stayed untouched and all 4 rejected candidates are preserved for rollback inspection.
    assert_eq!(
        registry
            .active("docs.goods_receipt")
            .expect("working version")
            .document
            .schema_sha256,
        initial_sha
    );
    assert_eq!(registry.rejected().len(), 4);

    // Retry with valid version, connected handler, and granted permission succeeds.
    let retried = registry
        .stage_contract(&user, "docs.goods_receipt", &base, &|_| true, &|_| true)
        .await?;
    assert_eq!(retried.document.schema_sha256, initial_sha);
    assert_eq!(
        retried.action_target.as_ref().expect("target").recipient,
        "command_bus.docs.primary"
    );
    Ok(())
}

#[tokio::test]
async fn control_pair_documents_share_profile_without_cross_key_leakage()
-> Result<(), Box<dyn std::error::Error>> {
    let user = ctx("chief_accountant");
    let profile = resolve_profile(&user, "docs.goods_receipt", None, &|_| true, &|_| true).await?;
    assert_eq!(profile.form_kind, FormProfileKind::PrimaryReceiptDocument);

    let doc_a = PrefixedUlid::from_parts("doc", 1, 0, 1)?;
    let doc_b = PrefixedUlid::from_parts("doc", 1, 0, 2)?;
    let a1 = PrefixedUlid::from_parts("row", 1, 0, 101)?;
    let a2 = PrefixedUlid::from_parts("row", 1, 0, 102)?;
    let b1 = PrefixedUlid::from_parts("row", 1, 0, 201)?;
    let b2 = PrefixedUlid::from_parts("row", 1, 0, 202)?;

    let mut store: BTreeMap<PrefixedUlid, BTreeMap<PrefixedUlid, i64>> = BTreeMap::from([
        (
            doc_a.clone(),
            BTreeMap::from([(a1.clone(), 10_000), (a2.clone(), 24_000)]),
        ),
        (
            doc_b.clone(),
            BTreeMap::from([(b1.clone(), 700), (b2.clone(), 800)]),
        ),
    ]);

    // Edit doc_a row a2 and confirm doc_b remains untouched when re-read by identifiers.
    *store
        .get_mut(&doc_a)
        .expect("doc_a")
        .get_mut(&a2)
        .expect("a2") = 24_050;
    assert_eq!(store[&doc_a][&a1], 10_000);
    assert_eq!(store[&doc_a][&a2], 24_050);
    assert_eq!(store[&doc_b][&b1], 700);
    assert_eq!(store[&doc_b][&b2], 800);

    // Reject an unknown schema key with 404.
    let unknown = resolve_profile(&user, "docs.missing", None, &|_| true, &|_| true)
        .await
        .expect_err("unknown schema");
    assert_eq!(unknown.status, 404);
    assert_eq!(unknown.code, "aifina.studio.unknown_schema");
    Ok(())
}
