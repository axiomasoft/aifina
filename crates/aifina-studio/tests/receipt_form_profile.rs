//! Contract tests for the versioned receipt form profile and legacy account-card compatibility.
#![forbid(unsafe_code)]
#![cfg(test)]

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, CurrencyCode, Money, OrgId, PrefixedUlid, QtyScaled11,
    SessionId, TenantCtx, TenantId,
};
use aifina_studio::adapters::{
    OrderedEditAck, OrderedEditChange, OrderedEditQueue, SubmitStatus,
    receipt_profile::{
        FormProfileKind, ProfileRegistry, RECEIPT_FORM_PROFILE_JSON, RECEIPT_POST_COMMAND,
        RECEIPT_POST_PERMISSION, RECEIPT_POST_RECIPIENT, RECEIPT_READ_PERMISSION, resolve_profile,
        validate_edit_field,
    },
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

fn known_handler(key: &str) -> bool {
    matches!(key, RECEIPT_POST_COMMAND | RECEIPT_POST_RECIPIENT)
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

    // Primary goods receipt declares capabilities and real registered action recipient.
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
    assert_eq!(target.command, RECEIPT_POST_COMMAND);
    assert_eq!(target.recipient, RECEIPT_POST_RECIPIENT);
    assert_eq!(target.required_permission, RECEIPT_POST_PERMISSION);
    assert_eq!(target.read_permission, RECEIPT_READ_PERMISSION);

    // Shared field validation contract distinguishes allowed columns from arbitrary keys.
    assert_eq!(
        validate_edit_field("docs.goods_receipt", "amount")?,
        "money"
    );
    assert_eq!(validate_edit_field("docs.goods_receipt", "price")?, "money");
    assert_eq!(
        validate_edit_field("docs.goods_receipt", "qty")?,
        "qty_scaled_11"
    );
    assert_eq!(
        validate_edit_field("docs.goods_receipt", "warehouse")?,
        "ref"
    );
    assert_eq!(
        validate_edit_field("ledger.manual_memo", "amount")?,
        "money"
    );
    assert!(validate_edit_field("docs.goods_receipt", "invented_field").is_err());
    assert!(validate_edit_field("ledger.manual_memo", "price").is_err());
    assert!(validate_edit_field("docs.unknown", "amount").is_err());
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
            &known_handler,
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
        .stage_contract(
            &user,
            "docs.goods_receipt",
            &bad_field,
            &known_handler,
            &|_| true,
        )
        .await
        .expect_err("unknown fieldKind must fail");
    assert_eq!(err.status, 422);
    assert_eq!(err.code, "aifina.studio.upgrade_required");

    // 1c. Removing lines_grid from BOTH root AND requiredNodes must still fail (T01-02).
    let mut truncated_grid = base.clone();
    truncated_grid["requiredNodes"] = json!(["page_root", "posting_toolbar", "header_form"]);
    if let Some(children) = truncated_grid["root"]["children"][1]["children"].as_array_mut() {
        children.retain(|node| node["id"] != "lines_grid");
    }
    let err = registry
        .stage_contract(
            &user,
            "docs.goods_receipt",
            &truncated_grid,
            &known_handler,
            &|_| true,
        )
        .await
        .expect_err("removing lines_grid together with its declaration must fail");
    assert_eq!(err.status, 422);
    assert_eq!(err.code, "aifina.studio.upgrade_required");

    // 1d. Downgrading primary receipt capabilities to preview-only must fail (T01-02).
    let mut downgraded = base.clone();
    downgraded["capabilities"]["draftPreviewOnly"] = json!(true);
    let err = registry
        .stage_contract(
            &user,
            "docs.goods_receipt",
            &downgraded,
            &known_handler,
            &|_| true,
        )
        .await
        .expect_err("downgraded capabilities must fail");
    assert_eq!(err.status, 422);
    assert_eq!(err.code, "aifina.studio.upgrade_required");

    // 1e. Weakening actionTarget.requiredPermission or recipient must fail (T01-01/T01-02).
    let mut spoofed_target = base.clone();
    spoofed_target["actionTarget"]["recipient"] = json!("command_bus.docs.primary");
    let err = registry
        .stage_contract(
            &user,
            "docs.goods_receipt",
            &spoofed_target,
            &|_| true,
            &|_| true,
        )
        .await
        .expect_err("unregistered recipient must fail");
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

    // 3a. Denied read permission -> 403 permission_denied with safe support ref and no data leak.
    let mut with_sensitive = base.clone();
    with_sensitive["title"] = json!("SECRET_SUPPLIER_999999");
    let err = registry
        .stage_contract(
            &user,
            "docs.goods_receipt",
            &with_sensitive,
            &known_handler,
            &|_| false,
        )
        .await
        .expect_err("denied read permission must fail");
    assert_eq!(err.status, 403);
    assert_eq!(err.code, "aifina.auth.permission_denied");
    assert_eq!(
        err.decision_ref.as_deref(),
        Some(user.correlation_id.as_str())
    );
    let serialized = serde_json::to_string(&err)?;
    assert!(!serialized.contains("SECRET_SUPPLIER_999999"));
    assert!(!serialized.contains(RECEIPT_POST_COMMAND));
    assert!(!serialized.contains(RECEIPT_POST_RECIPIENT));

    // 3b. Granted read permission + denied doc.primary.post -> 403 with zero data leak (T01-01).
    let err = registry
        .stage_contract(
            &user,
            "docs.goods_receipt",
            &with_sensitive,
            &known_handler,
            &|perm| perm == RECEIPT_READ_PERMISSION,
        )
        .await
        .expect_err("granted read without doc.primary.post must deny posting profile");
    assert_eq!(err.status, 403);
    assert_eq!(err.code, "aifina.auth.permission_denied");
    assert_eq!(
        err.decision_ref.as_deref(),
        Some(user.correlation_id.as_str())
    );
    let serialized = serde_json::to_string(&err)?;
    assert!(!serialized.contains("SECRET_SUPPLIER_999999"));
    assert!(!serialized.contains(RECEIPT_POST_COMMAND));
    assert!(!serialized.contains(RECEIPT_POST_RECIPIENT));

    // Working version stayed untouched and all 8 rejected candidates are preserved for rollback audit.
    assert_eq!(
        registry
            .active("docs.goods_receipt")
            .expect("working version")
            .document
            .schema_sha256,
        initial_sha
    );
    assert_eq!(registry.rejected().len(), 8);

    // Retry with valid version, connected real handler, and both permissions succeeds.
    let retried = registry
        .stage_contract(
            &user,
            "docs.goods_receipt",
            &base,
            &known_handler,
            &|perm| matches!(perm, RECEIPT_READ_PERMISSION | RECEIPT_POST_PERMISSION),
        )
        .await?;
    assert_eq!(retried.document.schema_sha256, initial_sha);
    assert_eq!(
        retried.action_target.as_ref().expect("target").recipient,
        RECEIPT_POST_RECIPIENT
    );
    Ok(())
}

#[tokio::test]
async fn control_pair_through_consumer_retains_working_version_on_refusal_and_rollback()
-> Result<(), Box<dyn std::error::Error>> {
    let user = ctx("chief_accountant");
    let mut registry = ProfileRegistry::with_builtins(&user).await?;
    let active_profile = registry
        .active("docs.goods_receipt")
        .expect("active receipt profile")
        .clone();
    assert_eq!(
        active_profile.form_kind,
        FormProfileKind::PrimaryReceiptDocument
    );
    let initial_sha = active_profile.document.schema_sha256.clone();

    // Consumer binds two distinct document instances to the resolved profile.
    let doc_a = PrefixedUlid::from_parts("doc", 1, 0, 1)?;
    let doc_b = PrefixedUlid::from_parts("doc", 1, 0, 2)?;
    let a2 = PrefixedUlid::from_parts("row", 1, 0, 102)?;
    let b2 = PrefixedUlid::from_parts("row", 1, 0, 202)?;
    let rub = |minor: i64| Money::new(minor, CurrencyCode::RUB);

    let mut consumer_a = OrderedEditQueue::new(
        doc_a.clone(),
        a2.clone(),
        1,
        1,
        QtyScaled11(100_000_000_000),
        rub(24_000)?,
    )
    .map_err(|e| e.detail)?;
    let consumer_b = OrderedEditQueue::new(
        doc_b.clone(),
        b2.clone(),
        1,
        1,
        QtyScaled11(100_000_000_000),
        rub(800)?,
    )
    .map_err(|e| e.detail)?;

    // Edit doc A row a2 -> 240.50 RUB through the consumer while validating field via contract.
    assert_eq!(
        validate_edit_field(&active_profile.form_key, "price")?,
        "money"
    );
    let op1 = PrefixedUlid::from_parts("cmd", 1, 0, 1)?;
    let dispatch = match consumer_a
        .submit(op1.clone(), OrderedEditChange::Price(rub(24_050)?))
        .map_err(|e| e.detail)?
    {
        SubmitStatus::Dispatched(d) => d,
        other => panic!("expected Dispatched, got {other:?}"),
    };
    consumer_a
        .confirm_in_flight(OrderedEditAck {
            attempt_key: op1,
            base_revision: dispatch.expected_revision,
            applied_revision: dispatch.expected_revision + 1,
            recalc_gen: dispatch.recalc_gen,
            change: dispatch.change,
        })
        .map_err(|e| e.detail)?;

    // Attempt incompatible upgrades, missing handler, and denied posting on the active consumer.
    let base: Value = serde_json::from_str(RECEIPT_FORM_PROFILE_JSON)?;
    let mut bad = base.clone();
    bad["root"]["children"][1]["children"][0]["fieldKind"] = json!("future_kind_v9");
    assert_eq!(
        registry
            .stage_contract(&user, "docs.goods_receipt", &bad, &known_handler, &|_| true)
            .await
            .expect_err("unknown component")
            .status,
        422
    );
    assert_eq!(
        registry
            .stage_contract(&user, "docs.goods_receipt", &base, &|_| false, &|_| true)
            .await
            .expect_err("missing handler")
            .status,
        501
    );
    assert_eq!(
        registry
            .stage_contract(
                &user,
                "docs.goods_receipt",
                &base,
                &known_handler,
                &|perm| perm == RECEIPT_READ_PERMISSION,
            )
            .await
            .expect_err("denied post")
            .status,
        403
    );

    // Consumer retains working version SHA and re-reads both documents cleanly by identifiers.
    let retained = registry
        .active("docs.goods_receipt")
        .expect("retained profile");
    assert_eq!(retained.document.schema_sha256, initial_sha);
    let snap_a = consumer_a.snapshot();
    let snap_b = consumer_b.snapshot();
    assert_eq!((snap_a.document_id, snap_a.row_id), (doc_a, a2));
    assert_eq!(snap_a.price, rub(24_050)?);
    assert_eq!(snap_a.line_total, rub(24_050)?);
    assert_eq!((snap_b.document_id, snap_b.row_id), (doc_b, b2));
    assert_eq!(snap_b.price, rub(800)?);
    assert_eq!(snap_b.line_total, rub(800)?);

    // Reject an unknown schema key with 404.
    let unknown = resolve_profile(&user, "docs.missing", None, &known_handler, &|_| true)
        .await
        .expect_err("unknown schema");
    assert_eq!(unknown.status, 404);
    assert_eq!(unknown.code, "aifina.studio.unknown_schema");
    Ok(())
}
