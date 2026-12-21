//! Numeric provenance, scoped payroll access and bounded model context.
use aifina_app_mcp::{
    catalog::SCHEMA,
    policy::{SafePageBuilder, Taint, ZeroRawNumberValidator, filters, guard},
};
use aifina_core::WireMoney;
use serde_json::json;
use std::collections::BTreeMap;

#[test]
fn model_boundaries() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(SCHEMA.len(), 16);
    assert_eq!(SCHEMA[15], "copilot.check_counterparty_risk");
    assert_eq!(
        SCHEMA
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        16
    );
    let ledger: BTreeMap<String, WireMoney> =
        serde_json::from_value(json!({"net1":{"minor":"12500","currency":"USD"}}))?;
    for text in [
        "１２５００",
        "١٢٥٠٠",
        "12\u{200b}500",
        "\u{2060}３",
        "{{metric_ref:fake}}",
        "{{metric_ref:net1}}1",
    ] {
        let e = ZeroRawNumberValidator::validate(text, &ledger).unwrap_err();
        assert_eq!(
            (e.status, e.code.as_str()),
            (422, "aifina.ai.raw_number_forbidden")
        );
    }
    assert_eq!(
        ZeroRawNumberValidator::validate("Net\u{200b} {{metric_ref:net1}}", &ledger)?,
        "Net {{metric_ref:net1}}"
    );
    for role in ["owner", "accountant", "admin"] {
        let e = filters(&json!({"rows":[{"category":"payroll_compensation"}]}), role).unwrap_err();
        assert_eq!(
            (e.status, e.code.as_str()),
            (403, "aifina.auth.ai_execution_forbidden")
        );
    }
    for role in ["hr_payroll", "chief_accountant"] {
        guard("payroll_compensation", role)?;
    }
    for value in [
        json!({"nested":[12]}),
        json!({"minor":12500,"currency":"USD"}),
    ] {
        assert_eq!(filters(&value, "owner").unwrap_err().status, 422);
    }
    let mut taint = Taint::default();
    assert!(!taint.requires_server_diff());
    for _ in 0..3 {
        taint.external();
        assert!(taint.requires_server_diff())
    }
    let mut rows = vec![json!({"amount":{"minor":"10","currency":"USD"}}); 45000];
    assert!(SafePageBuilder::build(&rows, None::<String>).is_err());
    let page = serde_json::to_value(SafePageBuilder::build(
        &rows,
        Some("mcp://aifina/exports/example"),
    )?)?;
    assert_eq!(page["rows"].as_array().ok_or("rows")?.len(), 15);
    assert_eq!(page["claimCheck"], "mcp://aifina/exports/example");
    assert_eq!(page["total"], json!({"minor":"450000","currency":"USD"}));
    rows[1]["amount"]["currency"] = json!("EUR");
    assert!(SafePageBuilder::build(&rows[..2], None::<String>).is_err());
    Ok(())
}

#[test]
fn catalog_schema_and_forbidden_keys() -> Result<(), Box<dyn std::error::Error>> {
    use aifina_app_mcp::catalog::{ACTIVE, COMMIT, accepts, discovery, has_schema};
    use std::collections::BTreeSet;

    assert_eq!(ACTIVE.len(), 8);
    assert_eq!(ACTIVE.iter().collect::<BTreeSet<_>>().len(), 8);
    assert!(!SCHEMA.contains(&COMMIT));
    assert!(!ACTIVE.contains(&COMMIT));

    let in_schema = ACTIVE.iter().filter(|n| SCHEMA.contains(n)).count();
    assert_eq!(in_schema, 7);
    assert!(ACTIVE.contains(&"ui.render_inline_table"));

    let discovered = serde_json::to_value(
        discovery(|n| Ok::<_, std::convert::Infallible>(n.replace('.', "__")))
            .map_err(|e| match e {})?,
    )?;
    let tools = discovered["tools"].as_array().ok_or("tools")?;
    assert_eq!(tools.len(), ACTIVE.len());
    for name in ACTIVE {
        assert!(has_schema(name), "missing schema for {name}");
    }

    // Unknown tool names are rejected even when payload resembles a UI directive.
    assert!(!has_schema("unknown.tool"));
    assert!(!accepts(
        "unknown.tool",
        &json!({"target":"studio.journal","screenEpoch":"1"})
    ));
    assert!(!has_schema("app.describe_schema"));
    assert!(!accepts(
        "app.describe_schema",
        &json!({"target":"studio.journal","screenEpoch":"1"})
    ));
    assert!(accepts(
        "ui.navigate",
        &json!({"target":"studio.journal","screenEpoch":"1"})
    ));
    assert!(!accepts(
        "ui.navigate",
        &json!({"target":"studio.journal","screenEpoch":"1","extra":"x"})
    ));
    assert!(accepts("app.discover_capabilities", &json!({})));
    assert!(!accepts("app.discover_capabilities", &json!({"x":"1"})));

    // All nine locked AI-forbidden keys are denied regardless of role.
    assert_eq!(aifina_authz::AI_FORBIDDEN_KEYS.len(), 9);
    for key in aifina_authz::AI_FORBIDDEN_KEYS {
        for role in ["owner", "admin", "chief_accountant", "hr_payroll"] {
            let err = guard(key, role).unwrap_err();
            assert_eq!(
                (err.status, err.code.as_str()),
                (403, "aifina.auth.ai_execution_forbidden"),
                "key {key} not denied for role {role}"
            );
        }
    }
    Ok(())
}

#[test]
fn approval_binding_rejects_tampered_draft_and_expiry() -> Result<(), Box<dyn std::error::Error>> {
    use aifina_app_mcp::approval::Binding;
    use aifina_authz::TrustedMfaEvidence;
    use aifina_core::{
        ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId,
    };
    use aifina_ports::HumanActorProof;
    use rmcp::model::RequestStateCodec;

    let actor_id = ActorId::generate();
    let session_id = SessionId::generate();
    let ctx = TenantCtx {
        tenant_id: TenantId::generate(),
        org_id: OrgId::generate(),
        actor_id: actor_id.clone(),
        actor_kind: ActorKind::Human,
        session_id: session_id.clone(),
        active_role_id: "chief_accountant".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let binding = Binding {
        ctx: &ctx,
        principal: actor_id.as_str(),
    };
    let codec = RequestStateCodec::try_new(vec![7u8; 32])?;
    let approved = json!({"docId":"doc_1","status":"DRAFT","draftRevision":1});
    let tampered = json!({"docId":"doc_1","status":"DRAFT","draftRevision":2});
    let challenge = binding.challenge(&approved)?;
    let now = 1_700_000_000i64;
    let proof = HumanActorProof {
        actor_user_id: actor_id.clone(),
        session_id: session_id.clone(),
        proof_token: "mfa_tok_1".into(),
        issued_at_epoch_seconds: now,
        max_age_seconds: 60,
    };
    let ev = TrustedMfaEvidence {
        actor_user_id: actor_id.clone(),
        session_id,
        factor_kind: "webauthn_passkey".into(),
        verified: true,
        issued_at_epoch_seconds: now,
        bound_operation: Some(challenge),
        payment_scope: None,
        bound_amount_minor: None,
        bound_account: None,
    };
    let token = binding.issue(&codec, &approved, &proof, &ev, now)?;
    let nonce_first = binding.verify(&codec, &approved, &token, now + 1)?;
    let nonce_second = binding.verify(&codec, &approved, &token, now + 2)?;
    assert_eq!(
        nonce_first, nonce_second,
        "same proof yields same replay nonce"
    );

    // Tampered draft variant must be rejected.
    let err = binding
        .verify(&codec, &tampered, &token, now + 1)
        .unwrap_err();
    assert_eq!(
        (err.status, err.code.as_str()),
        (403, "APPROVAL_TOKEN_INVALID")
    );

    // Expired token must be rejected.
    let err = binding
        .verify(&codec, &approved, &token, now + 60)
        .unwrap_err();
    assert_eq!(
        (err.status, err.code.as_str()),
        (403, "APPROVAL_TOKEN_INVALID")
    );
    Ok(())
}
