//! Shared HTTP identity, metadata and posting fixture for the goods claim lifecycle.
#![forbid(unsafe_code)]

use aifina_api::{ApiState, BearerSession, sign_session_jwt};
use aifina_core::{AccessRequirement, ActorId, ActorKind, OrgId, SessionId, TenantId, TrustTier};
use aifina_core::{
    BusinessDate, CurrencyCode, Money, PrefixedUlid, ProblemDetails, QtyMicro, TenantCtx,
};
use aifina_ports::BoxFuture;
use aifina_sdk::AifinaModuleBuilder;
use aifina_sdk::aifina_sdk_domain::AccumulationBalanceQuery;
use aifina_sdk::aifina_sdk_forms::{
    PrintOutputFormat, PrintTemplateBuilder, ReportAggregate, ReportDefinitionBuilder,
};
use aifina_sdk::aifina_sdk_metadata::{
    AccumulationRegisterBuilder, CatalogBuilder, DocumentBuilder, MetadataExtensionPatch,
    TabularSectionBuilder, field_money, field_qty, field_text,
};
use aifina_sdk::erp_sdk_ports::{AbilitySensitivity, AbilityWriteTier};
use aifina_store_pg::EpochPair;
use std::collections::BTreeMap;
use std::sync::Arc;

use aifina_sdk::aifina_sdk_workflow::{
    AccumulationDelta, DocumentPostingHook, LedgerLeg, PostingCommitPlan, PostingContext,
    PostingSide, RegisterSign,
};
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};
use tower::ServiceExt;
type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

pub(super) fn make_jwt(state: &ApiState, session: &BearerSession) -> String {
    let sk = SigningKey::from_bytes(&[0x5A; 32]);
    state
        .oidc_jwks
        .register_verifying_key("sdk-m5-k1", sk.verifying_key());
    let _ = state.authz.with_lock(|a| {
        a.staff_epochs
            .entry(session.actor_id.to_string())
            .or_insert(session.staff_epoch);
        let _ = a.registry.grant_role_to_user(
            aifina_authz::UserRoleAssignment {
                id: format!("asgn_{}_{}", session.org_id, session.actor_id),
                org_id: session.org_id.clone(),
                user_id: session.actor_id.to_string(),
                role_id: aifina_authz::PersonaId::Owner.builtin_role_key().into(),
                valid_from_secs: 0,
                valid_to_secs: Some(4_102_444_800),
                granted_by: "system".into(),
                grant_reason: "sdk_metadata_crud_e2e".into(),
            },
            |_| Ok(()),
        );
        Ok(())
    });
    sign_session_jwt(
        "sdk-m5-k1",
        &sk,
        session,
        EpochPair::new(1, session.policy_epoch),
        EpochPair::new(1, session.staff_epoch),
        4_102_444_800,
    )
    .unwrap_or_default()
}

pub(super) fn session_for(org_id: OrgId, actor_suffix: u64, policy_epoch: u64) -> BearerSession {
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

pub(super) fn build_ext_module()
-> Result<Arc<aifina_sdk::BuiltAifinaModule>, aifina_core::ProblemDetails> {
    let vendor_group = CatalogBuilder::new("ext.vendor_group", "Vendor Groups")
        .hierarchical()
        .field(field_text("title", "Title", 120, true))
        .field(field_text("tax_secret", "Tax Secret Note", 120, false))
        .build()?;

    let claim_reg = AccumulationRegisterBuilder::new("ext.claim_balance", "Claim Balance")
        .balances()
        .forbid_negative()
        .dimension(field_text("vendor", "Vendor", 64, true))
        .qty_resource("qty", "Quantity")
        .money_resource("amount", "Amount")
        .build()?;

    let goods_claim = DocumentBuilder::new("ext.goods_claim", "Goods Claim")
        .header_field(field_text("vendor", "Vendor", 64, true))
        .header_field(field_money("total", "Total", false))
        .tabular_section(
            TabularSectionBuilder::new("lines", "Claim Lines")
                .field(field_text("sku", "SKU", 64, true))
                .field(field_qty("qty", "Qty", true))
                .field(field_money("amount", "Amount", true))
                .min_rows(1)
                .build(),
        )
        .target_register("ext.claim_balance")
        .print_template("ext.claim_pdf")
        .build()?;

    let report =
        ReportDefinitionBuilder::new("ext.claim_summary", "Claim Summary", "ext.claim_balance")
            .dimension("vendor")
            .measure("amount", "Amount", ReportAggregate::Sum)
            .formats(&["json"])
            .access(AccessRequirement::authenticated())
            .build()?;

    let print_tpl = PrintTemplateBuilder::new("ext.claim_pdf", "Claim PDF", "typst:ext_claim_v1")
        .for_doc_kind("ext.goods_claim")
        .formats(&[PrintOutputFormat::PdfA2u])
        .build()?;

    let patch = MetadataExtensionPatch {
        patch_id: "ext.sales_order_zone".to_owned(),
        owner_module: "ext".to_owned(),
        target_entity: "enterprise.sales_order".to_owned(),
        priority: 10,
        add_fields: vec![field_text("delivery_zone", "Delivery Zone", 40, false)],
        add_tabular_sections: Vec::new(),
        add_dimensions: Vec::new(),
        add_commands: Vec::new(),
        add_validation_rules: Vec::new(),
    };

    let built = AifinaModuleBuilder::new("vendor.ext_meta", "1.0.0")
        .name("External Metadata Extension")
        .trust_tier(TrustTier::Verified)
        .ability(
            "ext.vendor_group.read",
            AbilityWriteTier::Read,
            AbilitySensitivity::Internal,
            false,
            false,
            "Read vendor groups",
        )
        .ability(
            "ext.vendor_group.write",
            AbilityWriteTier::CommitWrite,
            AbilitySensitivity::Internal,
            false,
            false,
            "Write vendor groups",
        )
        .ability(
            "ext.vendor_group.delete",
            AbilityWriteTier::CommitWrite,
            AbilitySensitivity::Internal,
            false,
            false,
            "Delete vendor groups",
        )
        .ability(
            "ext.vendor_group.read_secret",
            AbilityWriteTier::Read,
            AbilitySensitivity::Restricted,
            false,
            false,
            "Read sensitive tax note",
        )
        .catalog(vendor_group)
        .accumulation_register(claim_reg)
        .document(goods_claim)
        .posting_hook(Arc::new(ClaimPosting(["ext.goods_claim".to_owned()])))
        .report(report)
        .print_template(print_tpl)
        .patch_metadata(patch)
        .build()?;
    Ok(Arc::new(built))
}

pub(super) async fn send_json(
    app: &axum::Router,
    req: Request<Body>,
) -> Result<(StatusCode, Value, axum::http::HeaderMap), Box<dyn std::error::Error>> {
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await?;
    let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    Ok((status, val, headers))
}

struct ClaimPosting([String; 1]);

impl DocumentPostingHook for ClaimPosting {
    fn hook_id(&self) -> &str {
        "ext.claim_posting"
    }

    fn doc_kinds(&self) -> &[String] {
        &self.0
    }

    fn before_validate<'a>(
        &'a self,
        ctx: &'a PostingContext,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            if ctx.payload["header"]["vendor"].as_str().is_none() {
                return Err(ProblemDetails::from_code(
                    "ext.claim.vendor_required",
                    "vendor required",
                )
                .with_status(422));
            }
            Ok(())
        })
    }

    fn build_posting_plan<'a>(
        &'a self,
        ctx: &'a PostingContext,
    ) -> BoxFuture<'a, Result<PostingCommitPlan, ProblemDetails>> {
        Box::pin(async move {
            let line = &ctx.payload["lines"][0];
            let invalid = |e: serde_json::Error| {
                ProblemDetails::from_code("ext.claim.invalid_line", e.to_string()).with_status(422)
            };
            let amount: Money = serde_json::from_value(line["amount"].clone()).map_err(invalid)?;
            let qty: QtyMicro = serde_json::from_value(line["qty"].clone()).map_err(invalid)?;
            let vendor: String =
                serde_json::from_value(ctx.payload["header"]["vendor"].clone()).map_err(invalid)?;
            let delta = AccumulationDelta {
                register_key: "ext.claim_balance".to_owned(),
                sign: RegisterSign::Receipt,
                dimensions: BTreeMap::from([("vendor".to_owned(), vendor)]),
                money_deltas: BTreeMap::from([("amount".to_owned(), amount)]),
                qty_deltas: BTreeMap::from([("qty".to_owned(), qty)]),
            };
            let mut ledger_legs = Vec::new();
            for (account, side) in [
                ("claims", PostingSide::Debit),
                ("vendors", PostingSide::Credit),
            ] {
                ledger_legs.push(LedgerLeg {
                    line_id: PrefixedUlid::generate("jln").map_err(|e| {
                        ProblemDetails::from_code("ext.claim.line_id", e.to_string())
                    })?,
                    account_code: account.to_owned(),
                    side,
                    amount,
                    memo: ctx.doc_kind.clone(),
                    dimensions: BTreeMap::new(),
                });
            }
            Ok(PostingCommitPlan {
                document_id: ctx.document_id.clone(),
                doc_kind: ctx.doc_kind.clone(),
                economic_date: ctx.economic_date,
                ledger_legs,
                accumulation_deltas: vec![delta],
                info_writes: vec![],
                document_links: vec![],
            })
        })
    }
}

pub(super) async fn check_balances(
    state: &ApiState,
    ctx: &TenantCtx,
    as_of: BusinessDate,
    minor: i64,
    qty: i64,
) -> TestResult<()> {
    let host = &state.sdk_runtime.host;
    let ledger = host.ledger().ok_or("missing ledger")?;
    let balance = ledger
        .get_account_balance(ctx, "claims", CurrencyCode::RUB, as_of)
        .await?;
    let expected = Money::new(minor, CurrencyCode::RUB)?;
    assert_eq!(balance, expected);
    let balances = host
        .accumulation_registers()
        .ok_or("missing registers")?
        .query_balances(
            ctx,
            AccumulationBalanceQuery {
                register_key: "ext.claim_balance".to_owned(),
                as_of,
                dimension_filter: BTreeMap::from([("vendor".to_owned(), "ACME".to_owned())]),
            },
        )
        .await?;
    let row = balances.first().ok_or("claim balance missing")?;
    assert_eq!(row.money_balances.get("amount"), Some(&expected));
    assert_eq!(row.qty_balances.get("qty"), Some(&QtyMicro(qty)));
    Ok(())
}

pub(super) fn tenant(owner: &BearerSession) -> TenantCtx {
    TenantCtx {
        tenant_id: owner.tenant_id.clone(),
        org_id: owner.org_id.clone(),
        actor_id: owner.actor_id.clone(),
        actor_kind: owner.actor_kind,
        session_id: owner.session_id.clone(),
        active_role_id: owner.active_role_id.clone(),
        policy_epoch: owner.policy_epoch,
        staff_epoch: owner.staff_epoch,
        correlation_id: aifina_core::CommandReceiptId::generate(),
        visible_direction_ids: String::new(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: BTreeMap::new(),
    }
}
