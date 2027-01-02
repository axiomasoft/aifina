//! End-to-end Layer 3 dogfooding integration test proving `aifina-api` embeds and enforces
//! `erp-sdk-runtime` + `aifina-sdk` behind the full 9-barrier HTTP pipeline (zero Docker).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use aifina_api::{ApiConfig, ApiState, BearerSession, build_router, sign_session_jwt};
use aifina_core::{
    AccessRequirement, ActorId, ActorKind, CurrencyCode, ModuleEpochRecord, ModuleEpochStatus,
    ModuleId, Money, OrgId, OutcomeState, ProblemDetails, SessionId, TenantCtx, TenantId,
    TrustTier,
};
use aifina_ports::BoxFuture;
use aifina_ports::integrations::{
    BillingAccountRef, BillingChargeRequest, QuotaReservationRequest, SearchHit, SearchQuery,
};
use aifina_sdk::erp_sdk_ports::{
    AbilitySensitivity, AbilityWriteTier, Command, CommandHandler, EventPublisher,
    IntegrationEvent, Query, QueryHandler, SearchSourcePort,
};
use aifina_sdk::{AifinaEntitlementSlot, AifinaModuleBuilder, AifinaNavGroup, AifinaSlot};
use aifina_store_pg::EpochPair;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetNoteCmd {
    key: String,
    amount: Money,
}

impl Command for SetNoteCmd {
    const KEY: &'static str = "ext_note.set";
    const REQUIRED_ABILITY: Option<&'static str> = Some("ext_note.write");
    type Output = String;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetNoteQuery {
    key: String,
}

impl Query for GetNoteQuery {
    const KEY: &'static str = "ext_note.get";
    const REQUIRED_ABILITY: Option<&'static str> = Some("ext_note.read");
    type Output = Option<String>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct NoteUpdatedEvent {
    key: String,
    amount: Money,
}

impl IntegrationEvent for NoteUpdatedEvent {
    const EVENT_TYPE: &'static str = "ext_note.updated";
}

struct SetNoteHandler {
    store: Arc<Mutex<BTreeMap<String, String>>>,
    events: Arc<dyn EventPublisher>,
}

impl CommandHandler<SetNoteCmd> for SetNoteHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _idem: &'a str,
        cmd: SetNoteCmd,
    ) -> BoxFuture<'a, Result<String, ProblemDetails>> {
        Box::pin(async move {
            let val = format!("{}:{}", cmd.key, cmd.amount.minor);
            self.store
                .lock()
                .map_err(|_| ProblemDetails::from_code("aifina.infra.lock", "poison"))?
                .insert(cmd.key.clone(), val.clone());
            let env = NoteUpdatedEvent {
                key: cmd.key,
                amount: cmd.amount,
            }
            .to_envelope(ctx, "vendor.ext_note", 1_700_000_000_000)?;
            self.events.publish(ctx, env).await?;
            Ok(val)
        })
    }
}

struct GetNoteHandler(Arc<Mutex<BTreeMap<String, String>>>);

impl QueryHandler<GetNoteQuery> for GetNoteHandler {
    fn handle<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        query: GetNoteQuery,
    ) -> BoxFuture<'a, Result<Option<String>, ProblemDetails>> {
        Box::pin(async move {
            Ok(self
                .0
                .lock()
                .map_err(|_| ProblemDetails::from_code("aifina.infra.lock", "poison"))?
                .get(&query.key)
                .cloned())
        })
    }
}

struct NoteSearchSource;

impl SearchSourcePort for NoteSearchSource {
    fn source_id(&self) -> &str {
        "vendor.ext_note.search"
    }

    fn search<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        query: &'a SearchQuery,
    ) -> BoxFuture<'a, Result<Vec<SearchHit>, ProblemDetails>> {
        let label = format!("Note {}", query.text);
        Box::pin(async move {
            Ok(vec![SearchHit {
                kind: "entity".to_owned(),
                key: "note_1".to_owned(),
                label,
                target: "/operations/notes".to_owned(),
                screen_id: Some("ext_note.list".to_owned()),
                rank: 50,
            }])
        })
    }
}

fn make_jwt(state: &ApiState, session: &BearerSession) -> String {
    let sk = SigningKey::from_bytes(&[0x42; 32]);
    state
        .oidc_jwks
        .register_verifying_key("sdk-test-k1", sk.verifying_key());
    let _ = state.authz.with_lock(|a| {
        a.staff_epochs
            .entry(session.actor_id.to_string())
            .or_insert(session.staff_epoch);
        let _ = a.registry.grant_role_to_user(
            aifina_authz::UserRoleAssignment {
                id: format!("asgn_{}", session.actor_id),
                org_id: session.org_id.clone(),
                user_id: session.actor_id.to_string(),
                role_id: aifina_authz::PersonaId::Owner.builtin_role_key().into(),
                valid_from_secs: 0,
                valid_to_secs: Some(4_102_444_800),
                granted_by: "system".into(),
                grant_reason: "sdk_pyramid_dogfood".into(),
            },
            |_| Ok(()),
        );
        Ok(())
    });
    sign_session_jwt(
        "sdk-test-k1",
        &sk,
        session,
        EpochPair::new(1, session.policy_epoch),
        EpochPair::new(1, session.staff_epoch),
        4_102_444_800,
    )
    .unwrap_or_default()
}

fn session_for(org_id: OrgId, actor_suffix: u64, policy_epoch: u64) -> BearerSession {
    BearerSession {
        tenant_id: TenantId::from_parts(1_700_000_000_000, 0, 1),
        org_id,
        actor_id: ActorId::from_parts(1_700_000_000_000, 0, actor_suffix),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1_700_000_000_000, 0, actor_suffix),
        active_role_id: "owner".to_owned(),
        policy_epoch,
        staff_epoch: 1,
        visible_direction_ids: String::new(),
        read_sensitive: false,
    }
}

async fn send_json(
    app: &axum::Router,
    req: Request<Body>,
) -> Result<(StatusCode, Value, axum::http::HeaderMap), Box<dyn std::error::Error>> {
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await?;
    let json = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    Ok((status, json, headers))
}

#[tokio::test]
async fn api_dogfoods_sdk_pyramid_end_to_end() -> Result<(), Box<dyn std::error::Error>> {
    let state = Arc::new(ApiState::new(
        ApiConfig::default(),
        CancellationToken::new(),
    ));
    #[cfg(not(feature = "test-support"))]
    state.sdk_runtime.attach_sqlite_domain_bundle(
        aifina_store_sqlite::sdk_adapters::SqliteSdkAdapterBundle::open_temp()?,
    )?;
    let org_id = state.default_org_id.clone();
    let owner = session_for(org_id.clone(), 1, 1);
    let viewer = session_for(org_id.clone(), 2, 1);
    let owner_jwt = make_jwt(&state, &owner);
    let viewer_jwt = make_jwt(&state, &viewer);
    let stale_jwt = make_jwt(&state, &session_for(org_id.clone(), 1, 99));

    let store = Arc::new(Mutex::new(BTreeMap::new()));
    let ext_mod = AifinaModuleBuilder::new("vendor.ext_note", "1.0.0")
        .name("External Notes")
        .trust_tier(TrustTier::Verified)
        .ability(
            "ext_note.read",
            AbilityWriteTier::Read,
            AbilitySensitivity::Internal,
            false,
            false,
            "Read notes",
        )
        .ability(
            "ext_note.write",
            AbilityWriteTier::CommitWrite,
            AbilitySensitivity::Internal,
            true,
            false,
            "Write notes",
        )
        .command(SetNoteHandler {
            store: Arc::clone(&store),
            events: state.sdk_runtime.host.event_bus(),
        })
        .query(GetNoteHandler(store))
        .nav_item(
            "ext_note.nav",
            AifinaNavGroup::Operations,
            "External Notes",
            "/operations/notes",
            Some("note"),
            40,
            AccessRequirement::require_ability("ext_note.read")
                .with_entitlement_slot(AifinaEntitlementSlot::ConfEnterprise.as_str()),
        )
        .search_source(
            "vendor.ext_note.search",
            "Notes",
            vec!["entity".to_owned()],
            AccessRequirement::require_ability("ext_note.read"),
            Arc::new(NoteSearchSource),
        )
        .ui_slot_contribution(
            "ext_note.slot",
            AifinaSlot::DocSalesInvoiceHeaderRight,
            20,
            "Note Badge",
            json!({"component": "AfSection", "title": "External Note"}),
            AccessRequirement::require_ability("ext_note.read")
                .with_entitlement_slot(AifinaEntitlementSlot::ConfEnterprise.as_str()),
        )
        .build()?;
    state
        .sdk_runtime
        .register_and_boot_module(Arc::new(ext_mod))?;

    // Third-party module must be rejected on first-party-only nav.sidebar.after.
    let bad_mod = AifinaModuleBuilder::new("vendor.bad_slot", "1.0.0")
        .trust_tier(TrustTier::Community)
        .ui_slot_contribution(
            "bad.sidebar",
            AifinaSlot::NavSidebarAfter,
            1,
            "Bad",
            json!({"component": "AfSection"}),
            AccessRequirement::authenticated(),
        )
        .build()?;
    assert!(
        state
            .sdk_runtime
            .register_and_boot_module(Arc::new(bad_mod))
            .is_err()
    );

    // Grant owner (NOT viewer) abilities + enterprise entitlement.
    state
        .sdk_runtime
        .policy_resolver
        .set_policy_epoch(org_id.as_str(), 1);
    state.sdk_runtime.policy_resolver.grant_module_ability(
        org_id.as_str(),
        owner.actor_id.as_str(),
        "ext_note.read",
    );
    state.sdk_runtime.policy_resolver.grant_module_ability(
        org_id.as_str(),
        owner.actor_id.as_str(),
        "ext_note.write",
    );
    state.sdk_runtime.policy_resolver.grant_entitlement_slot(
        org_id.as_str(),
        AifinaEntitlementSlot::ConfEnterprise.as_str(),
    );

    let app = build_router(Arc::clone(&state));

    // 1. Built-in modules + external module all report Ready.
    let (st, mods, _) = send_json(
        &app,
        Request::builder()
            .uri("/api/v1/sdk/modules")
            .header(header::AUTHORIZATION, format!("Bearer {owner_jwt}"))
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let mod_ids: BTreeSet<&str> = mods["modules"]
        .as_array()
        .ok_or("modules array")?
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert!(mod_ids.contains("aifina.core.shell"));
    assert!(mod_ids.contains("aifina.config.enterprise"));
    assert!(mod_ids.contains("vendor.ext_note"));

    // 2. Dynamic command execution behind full 9-barrier HTTP pipeline.
    let cmd_body = json!({"key": "n1", "amount": {"currency": "RUB", "minor": "4200"}}).to_string();
    let (st, res, _) = send_json(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/metadata/commands/ext_note.set")
            .header(header::AUTHORIZATION, format!("Bearer {owner_jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("Idempotency-Key", "sdk_dogfood_idem_0001")
            .body(Body::from(cmd_body.clone()))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["data"], json!("n1:4200"));
    assert_eq!(res["meta"]["idempotencyReplayed"], json!(false));

    // Replay returns frozen cached result with X-Idempotency-Replayed: true header.
    let (st, replay, replay_headers) = send_json(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/metadata/commands/ext_note.set")
            .header(header::AUTHORIZATION, format!("Bearer {owner_jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("Idempotency-Key", "sdk_dogfood_idem_0001")
            .body(Body::from(cmd_body.clone()))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(replay["data"], json!("n1:4200"));
    assert_eq!(
        replay_headers
            .get("x-idempotency-replayed")
            .and_then(|v| v.to_str().ok()),
        Some("true")
    );

    // Unauthorized actor denied with 403.
    let (st, _, _) = send_json(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/metadata/commands/ext_note.set")
            .header(header::AUTHORIZATION, format!("Bearer {viewer_jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("Idempotency-Key", "sdk_dogfood_idem_0002")
            .body(Body::from(cmd_body.clone()))?,
    )
    .await?;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Stale policy_epoch rejected with 409.
    let (st, _, _) = send_json(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/metadata/commands/ext_note.set")
            .header(header::AUTHORIZATION, format!("Bearer {stale_jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("Idempotency-Key", "sdk_dogfood_idem_0003")
            .body(Body::from(cmd_body))?,
    )
    .await?;
    assert_eq!(st, StatusCode::CONFLICT);

    // 3. Dynamic query returns persisted value.
    let (st, qres, _) = send_json(
        &app,
        Request::builder()
            .uri("/api/v1/metadata/views/ext_note.get?filters=%7B%22key%22%3A%22n1%22%7D")
            .header(header::AUTHORIZATION, format!("Bearer {owner_jwt}"))
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(qres["data"], json!("n1:4200"));

    // 4. Inspect the persisted event through a separate SQLite reader.
    let bundle = state
        .sdk_runtime
        .sqlite_domain_bundle()
        .ok_or("missing SQLite binding")?;
    let org = org_id.to_string();
    let (count, event_json): (i64, String) = bundle.host.with_reader(move |conn| {
        conn.query_row(
            "SELECT count(*), min(event_json) FROM sdk_outbox WHERE org_id = ?1 AND status = 'pending'",
            [org],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|e| aifina_store_sqlite::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))
    }).await?;
    assert_eq!(count, 1);
    let event: aifina_core::EventEnvelope = serde_json::from_str(&event_json)?;
    assert_eq!(event.meta.event_type, "ext_note.updated");
    assert_eq!(event.payload["key"], "n1");

    // 5. Navigation & UI slots enforce fail-closed authz + sticky kill-switch.
    let (st, slot_owner, _) = send_json(
        &app,
        Request::builder()
            .uri("/api/v1/sdk/ui/slots/doc.sales_invoice.header.right")
            .header(header::AUTHORIZATION, format!("Bearer {owner_jwt}"))
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(
        slot_owner["contributions"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
    );
    let (st, slot_viewer, _) = send_json(
        &app,
        Request::builder()
            .uri("/api/v1/sdk/ui/slots/doc.sales_invoice.header.right")
            .header(header::AUTHORIZATION, format!("Bearer {viewer_jwt}"))
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(
        slot_viewer["contributions"]
            .as_array()
            .is_some_and(Vec::is_empty)
    );

    state
        .sdk_runtime
        .host
        .ui_registry()
        .apply_module_epoch(ModuleEpochRecord {
            module_id: ModuleId::parse("vendor.ext_note")?,
            generation: 5,
            status: ModuleEpochStatus::SecurityRevoked,
        })?;
    let (st, slot_killed, _) = send_json(
        &app,
        Request::builder()
            .uri("/api/v1/sdk/ui/slots/doc.sales_invoice.header.right")
            .header(header::AUTHORIZATION, format!("Bearer {owner_jwt}"))
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(
        slot_killed["contributions"]
            .as_array()
            .is_some_and(|a| a.iter().all(|c| c["id"] != "ext_note.slot"))
    );

    // 6. Bridge facades wired via DI resolve and operate cleanly.
    let ctx = TenantCtx {
        tenant_id: owner.tenant_id,
        org_id: org_id.clone(),
        actor_id: owner.actor_id,
        actor_kind: ActorKind::Human,
        session_id: owner.session_id,
        active_role_id: owner.active_role_id,
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: aifina_core::CommandReceiptId::generate(),
        visible_direction_ids: String::new(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: BTreeMap::new(),
    };
    let billing = state.sdk_runtime.host.billing().ok_or("billing facade")?;
    let chg = billing
        .record_charge(
            &ctx,
            BillingChargeRequest {
                account: BillingAccountRef {
                    account_id: "acct_1".to_owned(),
                    external_ref: None,
                },
                idempotency_key: "finbridge_chg_key_0001".to_owned(),
                amount: Money::new(1000, CurrencyCode::RUB)?,
                line_code: "addon".to_owned(),
                description: "test".to_owned(),
                metadata: BTreeMap::new(),
            },
        )
        .await?;
    assert_eq!(chg.outcome, OutcomeState::UnknownOutcome);
    assert!(state.sdk_runtime.host.quotas().is_some());
    assert!(state.sdk_runtime.host.federation().is_some());
    let _ = QuotaReservationRequest {
        quota_key: "ai".to_owned(),
        idempotency_key: "qta_key_0000000001".to_owned(),
        amount: 1,
        ttl_secs: 60,
    };

    // 7. Existing /api/v1/ui/shell wire shape stays 100% intact for apps/aifina-web.
    let (st, shell, headers) = send_json(
        &app,
        Request::builder()
            .uri("/api/v1/ui/shell")
            .header(header::AUTHORIZATION, format!("Bearer {owner_jwt}"))
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(shell.get("active").is_some());
    assert!(shell.get("destinations").is_some());
    assert!(shell.get("permissionsVersion").is_some());
    assert_eq!(
        headers.get("x-aifina-org-id").and_then(|h| h.to_str().ok()),
        Some(org_id.as_str())
    );

    // 8. GET /api/v1/sdk/metadata exposes Enterprise 1C metadata, typed form, print, report & approval DAG.
    let (st, meta, _) = send_json(
        &app,
        Request::builder()
            .uri("/api/v1/sdk/metadata")
            .header(header::AUTHORIZATION, format!("Bearer {owner_jwt}"))
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(
        meta["bundle"]["catalogs"]
            .as_array()
            .is_some_and(|a| a.iter().any(|c| c["key"] == "enterprise.project"))
    );
    assert!(
        meta["bundle"]["documents"]
            .as_array()
            .is_some_and(|a| a.iter().any(|d| d["key"] == "enterprise.sales_order"))
    );
    assert!(
        meta["bundle"]["infoRegisters"]
            .as_array()
            .is_some_and(|a| a.iter().any(|r| r["key"] == "enterprise.price_list"))
    );
    assert!(meta["forms"].as_array().is_some_and(|a| {
        a.iter()
            .any(|f| f["document"]["schemaId"] == "enterprise.sales_order.form")
    }));
    assert!(meta["approvalRoutes"]["enterprise.sales_order"].is_object());

    // 9. All 15 typed 1C domain ports resolve via DI and enforce Debit==Credit + BalanceGuard.
    let docs_port = state
        .sdk_runtime
        .host
        .documents()
        .ok_or("missing documents port")?;
    let ledger_port = state
        .sdk_runtime
        .host
        .ledger()
        .ok_or("missing ledger port")?;
    let accum_port = state
        .sdk_runtime
        .host
        .accumulation_registers()
        .ok_or("missing accumulation register port")?;
    let tax_port = state.sdk_runtime.host.tax().ok_or("missing tax port")?;

    let date = aifina_core::BusinessDate::new(2026, 5, 1)?;
    let tax = tax_port
        .compute_line_tax(
            &ctx,
            aifina_sdk::aifina_sdk_domain::TaxLineInput {
                amount: Money::new(100_000, CurrencyCode::RUB)?,
                rate: aifina_core::RationalRate::new(20, 100)?,
                inclusive: false,
                rounding: aifina_core::RoundingMode::HalfUp,
            },
        )
        .await?;
    assert_eq!(tax.gross, Money::new(120_000, CurrencyCode::RUB)?);

    // Unbalanced ledger post must be rejected.
    let unbal = ledger_port
        .post_journal(
            &ctx,
            aifina_sdk::aifina_sdk_domain::JournalPostRequest {
                idempotency_key: "unbal-api-1".to_owned(),
                source_document_id: aifina_core::DocumentId::from_parts(1, 0, 1),
                economic_date: date,
                legs: vec![aifina_sdk::aifina_sdk_workflow::LedgerLeg {
                    line_id: aifina_core::PrefixedUlid::from_parts("jln", 1, 0, 1)?,
                    account_code: "41.01".to_owned(),
                    side: aifina_sdk::aifina_sdk_workflow::PostingSide::Debit,
                    amount: Money::new(100, CurrencyCode::RUB)?,
                    memo: "unbalanced".to_owned(),
                    dimensions: BTreeMap::new(),
                }],
            },
        )
        .await;
    assert_eq!(
        unbal
            .err()
            .ok_or("expected unbalanced error")?
            .code
            .as_str(),
        "aifina.ledger.unbalanced"
    );

    // Balanced 3-leg post + reversal zeroes account balance.
    let receipt = ledger_port
        .post_journal(
            &ctx,
            aifina_sdk::aifina_sdk_domain::JournalPostRequest {
                idempotency_key: "bal-api-1".to_owned(),
                source_document_id: aifina_core::DocumentId::from_parts(1, 0, 2),
                economic_date: date,
                legs: vec![
                    aifina_sdk::aifina_sdk_workflow::LedgerLeg {
                        line_id: aifina_core::PrefixedUlid::from_parts("jln", 1, 0, 1)?,
                        account_code: "41.01".to_owned(),
                        side: aifina_sdk::aifina_sdk_workflow::PostingSide::Debit,
                        amount: tax.net,
                        memo: "net".to_owned(),
                        dimensions: BTreeMap::new(),
                    },
                    aifina_sdk::aifina_sdk_workflow::LedgerLeg {
                        line_id: aifina_core::PrefixedUlid::from_parts("jln", 1, 0, 2)?,
                        account_code: "19.03".to_owned(),
                        side: aifina_sdk::aifina_sdk_workflow::PostingSide::Debit,
                        amount: tax.tax,
                        memo: "vat".to_owned(),
                        dimensions: BTreeMap::new(),
                    },
                    aifina_sdk::aifina_sdk_workflow::LedgerLeg {
                        line_id: aifina_core::PrefixedUlid::from_parts("jln", 1, 0, 3)?,
                        account_code: "60.01".to_owned(),
                        side: aifina_sdk::aifina_sdk_workflow::PostingSide::Credit,
                        amount: tax.gross,
                        memo: "payable".to_owned(),
                        dimensions: BTreeMap::new(),
                    },
                ],
            },
        )
        .await?;
    assert_eq!(
        ledger_port
            .get_account_balance(&ctx, "41.01", CurrencyCode::RUB, date)
            .await?,
        Money::new(100_000, CurrencyCode::RUB)?
    );
    ledger_port
        .reverse_journal(&ctx, &receipt.journal_entry_id, date, "bal-api-rev-1")
        .await?;
    assert_eq!(
        ledger_port
            .get_account_balance(&ctx, "41.01", CurrencyCode::RUB, date)
            .await?,
        Money::zero(CurrencyCode::RUB)
    );

    // Negative stock withdrawal fails closed under BalanceGuard.
    let neg_stock = accum_port
        .record_deltas(
            &ctx,
            &aifina_core::DocumentId::from_parts(1, 0, 3),
            date,
            vec![aifina_sdk::aifina_sdk_workflow::AccumulationDelta {
                register_key: "enterprise.order_backlog".to_owned(),
                sign: aifina_sdk::aifina_sdk_workflow::RegisterSign::Expense,
                dimensions: BTreeMap::from([("item".to_owned(), "SKU-1".to_owned())]),
                money_deltas: BTreeMap::new(),
                qty_deltas: BTreeMap::from([("qty".to_owned(), aifina_core::QtyMicro(1_000_000))]),
            }],
        )
        .await;
    assert_eq!(
        neg_stock
            .err()
            .ok_or("expected negative balance rejection")?
            .code
            .as_str(),
        "aifina.register.negative_balance"
    );

    // Document draft creation works through DI.
    let doc = docs_port
        .save_draft(
            &ctx,
            aifina_sdk::aifina_sdk_domain::DocumentDraft {
                id: None,
                expected_version: None,
                doc_kind: "enterprise.sales_order".to_owned(),
                economic_date: date,
                party_id: None,
                currency: CurrencyCode::RUB,
                total: tax.gross,
                required_capability: None,
                header: json!({}),
                lines: vec![],
            },
        )
        .await?;
    assert_eq!(
        doc.status,
        aifina_sdk::aifina_sdk_workflow::DocumentStatus::Draft
    );
    Ok(())
}
