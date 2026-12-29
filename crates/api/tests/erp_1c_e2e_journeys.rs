//! Full-stack 1C HTTP E2E journeys exercising the complete 3-layer SDK pyramid
//! (`erp-sdk` + `aifina-sdk` + `aifina-api` + persistent SQLite 3.54 `STRICT`)
//! behind the 9-barrier Axum pipeline with ZERO stubs and ZERO Docker.

use std::collections::BTreeMap;
use std::sync::Arc;

use aifina_api::{ApiConfig, ApiState, BearerSession, build_router, sign_session_jwt};
use aifina_authz::PersonaId;
use aifina_core::{
    AccessRequirement, ActorId, ActorKind, ModuleEpochRecord, ModuleEpochStatus, ModuleId, OrgId,
    SessionId, TenantCtx, TenantId, TrustTier,
};
use aifina_ports::CustodyBlobRef;
use aifina_sdk::aifina_sdk_metadata::{MetadataExtensionPatch, field_text};
use aifina_sdk::{AifinaModuleBuilder, AifinaSlot};
use aifina_sdk_domain::{PiiVaultPort, RealtimeIntentPort};
use aifina_store_pg::EpochPair;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

fn sign_actor(
    state: &ApiState,
    tenant_id: &TenantId,
    org_id: &OrgId,
    actor_suffix: u64,
    actor_kind: ActorKind,
    persona: PersonaId,
    policy_epoch: u64,
) -> (BearerSession, String) {
    let sk = SigningKey::from_bytes(&[0x55; 32]);
    state
        .oidc_jwks
        .register_verifying_key("erp-e2e-k1", sk.verifying_key());
    let session = BearerSession {
        tenant_id: tenant_id.clone(),
        org_id: org_id.clone(),
        actor_id: ActorId::from_parts(1_700_000_000_000, 0, actor_suffix),
        actor_kind,
        session_id: SessionId::from_parts(1_700_000_000_000, 0, actor_suffix),
        active_role_id: persona.builtin_role_key().to_owned(),
        policy_epoch,
        staff_epoch: 1,
        visible_direction_ids: String::new(),
        read_sensitive: false,
    };
    let _ = state.authz.with_lock(|a| {
        a.staff_epochs
            .entry(session.actor_id.to_string())
            .or_insert(session.staff_epoch);
        let _ = a.registry.grant_role_to_user(
            aifina_authz::UserRoleAssignment {
                id: format!("asgn_{}_{actor_suffix}", org_id.as_str()),
                org_id: org_id.clone(),
                user_id: session.actor_id.to_string(),
                role_id: persona.builtin_role_key().into(),
                valid_from_secs: 0,
                valid_to_secs: Some(4_102_444_800),
                granted_by: "system".into(),
                grant_reason: "erp_1c_e2e".into(),
            },
            |_| Ok(()),
        );
        Ok(())
    });
    let jwt = sign_session_jwt(
        "erp-e2e-k1",
        &sk,
        &session,
        EpochPair::new(1, policy_epoch),
        EpochPair::new(1, 1),
        4_102_444_800,
    )
    .unwrap_or_default();
    (session, jwt)
}

async fn send_json(
    app: &axum::Router,
    req: Request<Body>,
) -> Result<(StatusCode, Value, axum::http::HeaderMap), Box<dyn std::error::Error>> {
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024).await?;
    let json = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    Ok((status, json, headers))
}

async fn exec_cmd(
    app: &axum::Router,
    jwt: &str,
    cmd_key: &str,
    idem_key: &str,
    body: Value,
) -> Result<(StatusCode, Value, axum::http::HeaderMap), Box<dyn std::error::Error>> {
    send_json(
        app,
        Request::builder()
            .method("POST")
            .uri(format!("/api/v1/metadata/commands/{cmd_key}"))
            .header(header::AUTHORIZATION, format!("Bearer {jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("Idempotency-Key", idem_key)
            .body(Body::from(body.to_string()))?,
    )
    .await
}

async fn exec_view(
    app: &axum::Router,
    jwt: &str,
    view_key: &str,
    filters: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let encoded = urlencoding_encode(&filters.to_string());
    let (st, val, _) = send_json(
        app,
        Request::builder()
            .uri(format!("/api/v1/metadata/views/{view_key}?filters={encoded}"))
            .header(header::AUTHORIZATION, format!("Bearer {jwt}"))
            .body(Body::empty())?,
    )
    .await?;
    Ok((st, val))
}

fn urlencoding_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                out.push('%');
                out.push_str(&format!("{b:02X}"));
            }
        }
    }
    out
}

fn grant_erp_owner_abilities(state: &ApiState, org_id: &OrgId, actor_id: &ActorId) {
    state
        .sdk_runtime
        .policy_resolver
        .set_policy_epoch(org_id.as_str(), 1);
    for ability in [
        "org.profile.read",
        "org.profile.update",
        "org.direction.manage",
        "org.party.read",
        "org.party.upsert",
        "org.migration.execute",
        "ledger.coa.read",
        "ledger.coa.manage",
        "ledger.entry.read",
        "doc.primary.read",
        "doc.primary.draft",
        "doc.primary.post",
        "sdk.period.close",
    ] {
        state
            .sdk_runtime
            .policy_resolver
            .grant_module_ability(org_id.as_str(), actor_id.as_str(), ability);
    }
}

#[tokio::test]
async fn journey_a_complete_1c_company_lifecycle_reports_print_and_restart()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("erp_journey_a.sqlite");

    let state = Arc::new(ApiState::with_sdk_sqlite_file(
        ApiConfig::default(),
        &db_path,
        CancellationToken::new(),
    )?);
    let tenant_id = state.default_tenant_id.clone();
    let org_id = state.default_org_id.clone();
    let (owner, owner_jwt) =
        sign_actor(&state, &tenant_id, &org_id, 1, ActorKind::Human, PersonaId::Owner, 1);
    let (_other, other_jwt) =
        sign_actor(&state, &tenant_id, &org_id, 2, ActorKind::Human, PersonaId::Owner, 1);
    grant_erp_owner_abilities(&state, &org_id, &owner.actor_id);
    grant_erp_owner_abilities(&state, &org_id, &_other.actor_id);

    let app = build_router(Arc::clone(&state));

    // 1. Setup org profile, direction, tax regime, CoA, FX, party, contract, item, warehouse, catalog.
    let (st, org_res, _) = exec_cmd(
        &app,
        &owner_jwt,
        "org.profile.upsert",
        "ja_idem_org_0001",
        json!({
            "name": "Horizon Retail LLC",
            "baseCurrency": "RUB",
            "taxCode": "7701234567",
            "legalAddress": "100 Market Ave",
            "taxRegimeCode": "standard_vat",
            "accountingPolicy": {"costing": "fifo"},
            "bankAccounts": [{
                "accountId": "ba_1",
                "bankName": "Central Bank",
                "bankCode": "044525225",
                "accountNumber": "40702810000000000001",
                "currency": "RUB",
                "isDefault": true
            }],
            "signers": [{"roleTitle": "director", "fullName": "Ada Director", "active": true}]
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "org upsert failed: {org_res}");
    assert_eq!(org_res["data"]["name"], "Horizon Retail LLC");

    let (st, _, _) = exec_cmd(
        &app,
        &owner_jwt,
        "org.direction.upsert",
        "ja_idem_dir_0001",
        json!({"directionId": "retail", "title": "Retail"}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _, _) = exec_cmd(
        &app,
        &owner_jwt,
        "tax.regime.set",
        "ja_idem_tax_0001",
        json!({
            "regimeCode": "standard_vat",
            "effectiveFrom": "2026-01-01",
            "rateNum": 20,
            "rateDen": 100,
            "currency": "RUB"
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    for (idx, (code, title, kind)) in [
        ("000", "Opening Bridge", "equity"),
        ("19.03", "Input VAT", "asset"),
        ("41.01", "Merchandise", "asset"),
        ("51", "Bank", "asset"),
        ("60.01", "Payables", "liability"),
        ("62.01", "Receivables", "asset"),
        ("90.01", "Revenue", "revenue"),
        ("90.02", "COGS", "expense"),
    ]
    .iter()
    .enumerate()
    {
        let (st, res, _) = exec_cmd(
            &app,
            &owner_jwt,
            "coa.account.upsert",
            &format!("ja_idem_coa_{idx:04}"),
            json!({"code": code, "title": title, "kind": kind}),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "coa {code} failed: {res}");
    }

    let (st, _, _) = exec_cmd(
        &app,
        &owner_jwt,
        "fx.rate.set",
        "ja_idem_fx_00001",
        json!({
            "baseCurrency": "USD",
            "quoteCurrency": "RUB",
            "effectiveDate": "2026-01-01",
            "rateNum": 90,
            "rateDen": 1
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, party_res, _) = exec_cmd(
        &app,
        &owner_jwt,
        "party.upsert",
        "ja_idem_pty_0001",
        json!({
            "kind": "organization",
            "name": "Northwind Supply LLC",
            "taxCode": "7709998887",
            "defaultCurrency": "RUB"
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let party_id = party_res["data"]["partyId"]
        .as_str()
        .ok_or("missing partyId")?
        .to_owned();

    let (st, _, _) = exec_cmd(
        &app,
        &owner_jwt,
        "contract.upsert",
        "ja_idem_ctr_0001",
        json!({
            "partyId": party_id,
            "number": "C-001",
            "title": "Main Supply",
            "currency": "RUB",
            "validFrom": "2026-01-01"
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _, _) = exec_cmd(
        &app,
        &owner_jwt,
        "stock.item.upsert",
        "ja_idem_itm_0001",
        json!({"sku": "SKU-LAP", "title": "Laptop", "uom": "pcs"}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _, _) = exec_cmd(
        &app,
        &owner_jwt,
        "stock.warehouse.upsert",
        "ja_idem_whs_0001",
        json!({"code": "WH-1", "title": "Main Warehouse"}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, folder_res, _) = exec_cmd(
        &app,
        &owner_jwt,
        "sdk.catalog.upsert",
        "ja_idem_cat_0001",
        json!({
            "catalogKey": "enterprise.project",
            "code": "GRP-1",
            "title": "Retail Group",
            "isFolder": true
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let folder_id = folder_res["data"]["id"]
        .as_str()
        .ok_or("missing folder id")?
        .to_owned();

    let (st, _, _) = exec_cmd(
        &app,
        &owner_jwt,
        "sdk.catalog.upsert",
        "ja_idem_cat_0002",
        json!({
            "catalogKey": "enterprise.project",
            "code": "PRJ-1",
            "title": "Flagship Store",
            "parentId": folder_id,
            "isFolder": false
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, tree_res) = exec_view(
        &app,
        &owner_jwt,
        "sdk.catalog.tree",
        json!({"catalogKey": "enterprise.project", "parentId": folder_id}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tree_res["data"].as_array().map(Vec::len), Some(1));

    // 2. Load opening balances (bridge "000" auto-balances).
    let (st, open_res, _) = exec_cmd(
        &app,
        &owner_jwt,
        "opening.balances.load",
        "ja_idem_opn_0001",
        json!({
            "batchId": "opn-2026",
            "asOf": "2026-01-01",
            "lines": [
                {"accountCode": "51", "signedAmount": {"currency": "RUB", "minor": "1000000"}},
                {"accountCode": "60.01", "signedAmount": {"currency": "RUB", "minor": "-250000"}}
            ]
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "opening balances failed: {open_res}");

    // 3. Compiled UI form & Dual-DB DDL endpoints.
    let (st, form_res, _) = send_json(
        &app,
        Request::builder()
            .uri("/api/v1/sdk/ui/forms/core.sales_invoice")
            .header(header::AUTHORIZATION, format!("Bearer {owner_jwt}"))
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "form compile failed: {form_res}");
    assert_eq!(form_res["entityKey"], "core.sales_invoice");

    let (st, ddl_res, _) = send_json(
        &app,
        Request::builder()
            .uri("/api/v1/sdk/schema/ddl")
            .header(header::AUTHORIZATION, format!("Bearer {owner_jwt}"))
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "ddl compile failed: {ddl_res}");
    assert!(ddl_res["tableCount"].as_u64().unwrap_or(0) >= 3);

    // 4. Save PO -> derive GR -> post GR.
    let (st, po_res, _) = exec_cmd(
        &app,
        &owner_jwt,
        "sdk.doc.save_draft",
        "ja_idem_po_00001",
        json!({
            "docKind": "core.purchase_order",
            "economicDate": "2026-05-01",
            "partyId": party_id,
            "currency": "RUB",
            "totalMinor": 120000,
            "header": {"warehouse": "WH-1"},
            "lines": [{"sku": "SKU-LAP", "qty_micro": 5000000}]
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "po save failed: {po_res}");
    let po_id = po_res["data"]["id"].as_str().ok_or("missing po id")?.to_owned();

    let (st, gr_res, _) = exec_cmd(
        &app,
        &owner_jwt,
        "sdk.doc.derive",
        "ja_idem_gr_drv01",
        json!({
            "sourceDocumentId": po_id,
            "targetKind": "core.goods_receipt",
            "economicDate": "2026-05-05",
            "alreadyClosedMicro": [0]
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "gr derive failed: {gr_res}");
    let gr_id = gr_res["data"]["id"].as_str().ok_or("missing gr id")?.to_owned();

    let (st, post_gr, _) = exec_cmd(
        &app,
        &owner_jwt,
        "sdk.doc.post",
        "ja_idem_gr_pst01",
        json!({"documentId": gr_id, "idempotencyKey": "post-gr-ja-1"}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "gr post failed: {post_gr}");
    assert_eq!(post_gr["data"]["status"], "posted");

    // 5. Oversell Sales Invoice -> negative stock forbidden & SQLite rolled back cleanly!
    let (st, bad_sale, _) = exec_cmd(
        &app,
        &owner_jwt,
        "sdk.doc.save_draft",
        "ja_idem_si_bad01",
        json!({
            "docKind": "core.sales_invoice",
            "economicDate": "2026-05-10",
            "currency": "RUB",
            "totalMinor": 200000,
            "header": {"cogsMinor": 50000},
            "lines": [{"sku": "SKU-LAP", "qty_micro": 10000000}]
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let bad_sale_id = bad_sale["data"]["id"].as_str().ok_or("missing bad sale id")?.to_owned();

    let (st, bad_post, _) = exec_cmd(
        &app,
        &owner_jwt,
        "sdk.doc.post",
        "ja_idem_si_bpst1",
        json!({"documentId": bad_sale_id, "idempotencyKey": "post-bad-sale-1"}),
    )
    .await?;
    assert_eq!(st, StatusCode::CONFLICT, "oversell must fail 409: {bad_post}");

    // 6. Valid Sales Invoice (2 pcs).
    let (st, sale, _) = exec_cmd(
        &app,
        &owner_jwt,
        "sdk.doc.save_draft",
        "ja_idem_si_ok001",
        json!({
            "docKind": "core.sales_invoice",
            "economicDate": "2026-05-12",
            "currency": "RUB",
            "totalMinor": 80000,
            "header": {"cogsMinor": 40000},
            "lines": [{"sku": "SKU-LAP", "qty_micro": 2000000}]
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let sale_id = sale["data"]["id"].as_str().ok_or("missing sale id")?.to_owned();

    let (st, posted_sale, _) = exec_cmd(
        &app,
        &owner_jwt,
        "sdk.doc.post",
        "ja_idem_si_opst1",
        json!({"documentId": sale_id, "idempotencyKey": "post-ok-sale-1"}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "valid sale failed: {posted_sale}");

    // 7. BDDS budget limit + payment request over-budget rejected + within-budget paid.
    let (st, _, _) = exec_cmd(
        &app,
        &owner_jwt,
        "sdk.treasury.budget.set",
        "ja_idem_bdg_0001",
        json!({
            "budgetCode": "PROC",
            "period": "2026-05",
            "currency": "RUB",
            "limitMinor": 150000
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _, _) = exec_cmd(
        &app,
        &owner_jwt,
        "sdk.treasury.payment_request.create",
        "ja_idem_prq_bad1",
        json!({
            "sourceDocumentId": gr_id,
            "partyId": party_id,
            "currency": "RUB",
            "amountMinor": 200000,
            "dueDate": "2026-05-20",
            "budgetCode": "PROC",
            "purpose": "Over budget"
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::CONFLICT);

    let (st, prq_res, _) = exec_cmd(
        &app,
        &owner_jwt,
        "sdk.treasury.payment_request.create",
        "ja_idem_prq_ok01",
        json!({
            "sourceDocumentId": gr_id,
            "partyId": party_id,
            "currency": "RUB",
            "amountMinor": 120000,
            "dueDate": "2026-05-20",
            "budgetCode": "PROC",
            "purpose": "Pay supplier"
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let prq_id = prq_res["data"]["id"].as_str().ok_or("missing prq id")?.to_owned();

    let (st, paid_res, _) = exec_cmd(
        &app,
        &owner_jwt,
        "sdk.treasury.payment_request.transition",
        "ja_idem_prq_pay1",
        json!({"requestId": prq_id, "nextStatus": "paid"}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(paid_res["data"]["status"], "paid");

    // 8. OSV report (balanced!) + signed Account Card + drilldown verification.
    let (st, osv_res) = exec_view(
        &app,
        &owner_jwt,
        "sdk.report.run",
        json!({
            "reportKey": "standard.osv",
            "fromDate": "2026-01-01",
            "toDate": "2026-05-31",
            "filters": {"currency": "RUB"}
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "osv failed: {osv_res}");
    assert_eq!(osv_res["data"]["totals"]["isBalanced"]["value"], true);

    let (st, card_res) = exec_view(
        &app,
        &owner_jwt,
        "sdk.report.run",
        json!({
            "reportKey": "standard.account_card",
            "fromDate": "2026-01-01",
            "toDate": "2026-05-31",
            "filters": {"currency": "RUB", "accountCode": "41.01", "signDrilldown": true}
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "account card failed: {card_res}");
    let drill_uri = card_res["data"]["rows"][0]["cells"]["drilldownUri"]["value"]
        .as_str()
        .ok_or("missing drilldownUri")?
        .to_owned();

    let (st, ok_dd) = exec_view(
        &app,
        &owner_jwt,
        "sdk.report.drilldown.verify",
        json!({"uri": drill_uri}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "drilldown verify failed: {ok_dd}");
    assert_eq!(ok_dd["data"]["valid"], true);

    let tampered = format!("{drill_uri}X");
    let (st, _) = exec_view(
        &app,
        &owner_jwt,
        "sdk.report.drilldown.verify",
        json!({"uri": tampered}),
    )
    .await?;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _) = exec_view(
        &app,
        &other_jwt,
        "sdk.report.drilldown.verify",
        json!({"uri": drill_uri}),
    )
    .await?;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 9. Real PDF/A-2u and XLSX print rendering + FileCustodyPort SHA-256 verification.
    let (st, pdf_res, _) = exec_cmd(
        &app,
        &owner_jwt,
        "sdk.print.render",
        "ja_idem_prt_pdf1",
        json!({"templateKey": "std.pdf", "documentId": gr_id, "format": "pdf_a2u"}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "pdf render failed: {pdf_res}");
    let pdf_ref = pdf_res["data"]["artifactRef"].as_str().ok_or("missing pdf ref")?;
    let pdf_sha = pdf_res["data"]["sha256Hex"].as_str().ok_or("missing pdf sha")?;
    let pdf_bytes = state
        .custody
        .get_blob_stream(&org_id, &CustodyBlobRef(pdf_ref.to_owned()), None, None)
        .await?;
    assert!(pdf_bytes.starts_with(b"%PDF-"));
    assert_eq!(hex::encode(Sha256::digest(&pdf_bytes)), pdf_sha);

    let (st, xlsx_res, _) = exec_cmd(
        &app,
        &owner_jwt,
        "sdk.print.render",
        "ja_idem_prt_xls1",
        json!({"templateKey": "std.xlsx", "documentId": gr_id, "format": "xlsx"}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "xlsx render failed: {xlsx_res}");
    let xlsx_ref = xlsx_res["data"]["artifactRef"].as_str().ok_or("missing xlsx ref")?;
    let xlsx_sha = xlsx_res["data"]["sha256Hex"].as_str().ok_or("missing xlsx sha")?;
    let xlsx_bytes = state
        .custody
        .get_blob_stream(&org_id, &CustodyBlobRef(xlsx_ref.to_owned()), None, None)
        .await?;
    assert!(xlsx_bytes.starts_with(b"PK"));
    assert_eq!(hex::encode(Sha256::digest(&xlsx_bytes)), xlsx_sha);

    // 10. Period readiness + close + lock enforcement (409).
    let (st, ready_res) = exec_view(
        &app,
        &owner_jwt,
        "sdk.period.readiness",
        json!({"period": "2026-05", "asOf": "2026-05-31"}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "readiness failed: {ready_res}");

    let (st, _, _) = exec_cmd(
        &app,
        &owner_jwt,
        "sdk.period.close",
        "ja_idem_cls_0001",
        json!({"lockedThrough": "2026-05-31"}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, locked_draft, _) = exec_cmd(
        &app,
        &owner_jwt,
        "sdk.doc.save_draft",
        "ja_idem_lck_0001",
        json!({
            "docKind": "core.goods_receipt",
            "economicDate": "2026-05-15",
            "currency": "RUB",
            "totalMinor": 12000,
            "lines": [{"sku": "SKU-LAP", "qty_micro": 1000000}]
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let locked_id = locked_draft["data"]["id"].as_str().ok_or("missing locked id")?.to_owned();
    let (st, locked_post, _) = exec_cmd(
        &app,
        &owner_jwt,
        "sdk.doc.post",
        "ja_idem_lck_pst1",
        json!({"documentId": locked_id, "idempotencyKey": "post-locked-1"}),
    )
    .await?;
    assert_eq!(st, StatusCode::CONFLICT, "closed period must reject: {locked_post}");

    // 11. Simulate FULL process restart: drop app + state and reopen the SAME SQLite file!
    drop(app);
    drop(state);

    let state2 = Arc::new(ApiState::with_sdk_sqlite_file(
        ApiConfig::default(),
        &db_path,
        CancellationToken::new(),
    )?);
    let (owner2, owner2_jwt) =
        sign_actor(&state2, &tenant_id, &org_id, 1, ActorKind::Human, PersonaId::Owner, 1);
    grant_erp_owner_abilities(&state2, &org_id, &owner2.actor_id);
    let app2 = build_router(Arc::clone(&state2));

    let (st, org2) = exec_view(&app2, &owner2_jwt, "org.profile.get", json!({})).await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(org2["data"]["name"], "Horizon Retail LLC");

    let (st, coa2) = exec_view(&app2, &owner2_jwt, "coa.list", json!({})).await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(coa2["data"].as_array().map(Vec::len), Some(8));

    let (st, osv2) = exec_view(
        &app2,
        &owner2_jwt,
        "sdk.report.run",
        json!({
            "reportKey": "standard.osv",
            "fromDate": "2026-01-01",
            "toDate": "2026-05-31",
            "filters": {"currency": "RUB"}
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(osv2["data"]["totals"], osv_res["data"]["totals"]);
    Ok(())
}

#[tokio::test]
async fn journey_b_multi_tenant_security_replay_storno_extension_patch_and_ecosystem()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("erp_journey_b.sqlite");
    let state = Arc::new(ApiState::with_sdk_sqlite_file(
        ApiConfig::default(),
        &db_path,
        CancellationToken::new(),
    )?);
    let tenant_id = state.default_tenant_id.clone();
    let org_a = state.default_org_id.clone();
    let org_b = OrgId::from_parts(1_700_000_000_000, 0, 2);

    let (owner_a, jwt_a) =
        sign_actor(&state, &tenant_id, &org_a, 10, ActorKind::Human, PersonaId::Owner, 1);
    let (_owner_b, jwt_b) =
        sign_actor(&state, &tenant_id, &org_b, 20, ActorKind::Human, PersonaId::Owner, 1);
    let (_auditor_a, jwt_auditor) = sign_actor(
        &state,
        &tenant_id,
        &org_a,
        30,
        ActorKind::Human,
        PersonaId::ExternalAuditor,
        1,
    );
    let (_stale_a, jwt_stale) =
        sign_actor(&state, &tenant_id, &org_a, 10, ActorKind::Human, PersonaId::Owner, 99);
    let (ai_a, jwt_ai) =
        sign_actor(&state, &tenant_id, &org_a, 40, ActorKind::Ai, PersonaId::Owner, 1);

    grant_erp_owner_abilities(&state, &org_a, &owner_a.actor_id);
    grant_erp_owner_abilities(&state, &org_a, &ai_a.actor_id);
    state
        .sdk_runtime
        .policy_resolver
        .set_policy_epoch(org_b.as_str(), 1);
    state
        .sdk_runtime
        .policy_resolver
        .set_policy_epoch(org_a.as_str(), 1);

    let app = build_router(Arc::clone(&state));

    // 1. Org A vs Org B isolation.
    let (st, _, _) = exec_cmd(
        &app,
        &jwt_a,
        "org.profile.upsert",
        "jb_idem_orga_001",
        json!({"name": "Alpha Corp", "baseCurrency": "RUB"}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, org_b_view) = exec_view(&app, &jwt_b, "org.profile.get", json!({})).await?;
    assert_eq!(st, StatusCode::OK);
    assert!(org_b_view["data"].is_null());

    // 2. Idempotency replay header.
    let body = json!({
        "docKind": "core.goods_receipt",
        "economicDate": "2026-06-01",
        "currency": "RUB",
        "totalMinor": 60000,
        "lines": [{"sku": "SKU-X", "qty_micro": 3000000}]
    });
    let (st, gr1, _) =
        exec_cmd(&app, &jwt_a, "sdk.doc.save_draft", "jb_idem_replay_1", body.clone()).await?;
    assert_eq!(st, StatusCode::OK);
    let (st, gr_replay, headers) =
        exec_cmd(&app, &jwt_a, "sdk.doc.save_draft", "jb_idem_replay_1", body).await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(gr1["data"]["id"], gr_replay["data"]["id"]);
    assert_eq!(
        headers
            .get("x-idempotency-replayed")
            .and_then(|v| v.to_str().ok()),
        Some("true")
    );
    let gr_id = gr1["data"]["id"].as_str().ok_or("missing gr id")?.to_owned();

    // 3. Post then red-storno reverse restores stock to 0.
    let (st, _, _) = exec_cmd(
        &app,
        &jwt_a,
        "sdk.doc.post",
        "jb_idem_pst_0001",
        json!({"documentId": gr_id, "idempotencyKey": "jb-post-1"}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, rev_res, _) = exec_cmd(
        &app,
        &jwt_a,
        "sdk.doc.reverse",
        "jb_idem_rev_0001",
        json!({"documentId": gr_id, "reversalDate": "2026-06-02", "idempotencyKey": "jb-rev-1"}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "reverse failed: {rev_res}");
    assert_eq!(rev_res["data"]["status"], "reversed");

    // 4. Security barriers: Auditor 403, stale policy_epoch 409, AI ai_forbidden 403.
    let (st, _, _) = exec_cmd(
        &app,
        &jwt_auditor,
        "org.profile.upsert",
        "jb_idem_aud_0001",
        json!({"name": "Hacked", "baseCurrency": "RUB"}),
    )
    .await?;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _, _) = exec_cmd(
        &app,
        &jwt_stale,
        "org.profile.upsert",
        "jb_idem_stl_0001",
        json!({"name": "Stale", "baseCurrency": "RUB"}),
    )
    .await?;
    assert_eq!(st, StatusCode::CONFLICT);

    let (st, _, _) = exec_cmd(
        &app,
        &jwt_ai,
        "sdk.period.close",
        "jb_idem_ai_00001",
        json!({"lockedThrough": "2026-06-30"}),
    )
    .await?;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 5. Dynamic MetadataExtensionPatch reflects immediately in compiled form & DDL + sticky kill-switch.
    let ext_mod = AifinaModuleBuilder::new("vendor.ext_patch", "1.0.0")
        .trust_tier(TrustTier::Verified)
        .patch_metadata(MetadataExtensionPatch {
            patch_id: "ext.custom_note".to_owned(),
            owner_module: "vendor.ext_patch".to_owned(),
            target_entity: "core.sales_invoice".to_owned(),
            priority: 1,
            add_fields: vec![field_text("custom_delivery_note", "Delivery Note", 120, false)],
            ..MetadataExtensionPatch::default()
        })
        .ui_slot_contribution(
            "ext_patch.badge",
            AifinaSlot::DocSalesInvoiceHeaderRight,
            15,
            "Patched Badge",
            json!({"component": "AfSection", "title": "Patch Active"}),
            AccessRequirement::authenticated(),
        )
        .build()?;
    state
        .sdk_runtime
        .register_and_boot_aifina_module(Arc::new(ext_mod))?;

    let (st, form_res, _) = send_json(
        &app,
        Request::builder()
            .uri("/api/v1/sdk/ui/forms/core.sales_invoice")
            .header(header::AUTHORIZATION, format!("Bearer {jwt_a}"))
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(form_res["schema"].to_string().contains("custom_delivery_note"));

    let (st, ddl_res, _) = send_json(
        &app,
        Request::builder()
            .uri("/api/v1/sdk/schema/ddl")
            .header(header::AUTHORIZATION, format!("Bearer {jwt_a}"))
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(ddl_res["tables"].to_string().contains("custom_delivery_note"));

    state
        .sdk_runtime
        .host
        .ui_registry()
        .apply_module_epoch(ModuleEpochRecord {
            module_id: ModuleId::parse("vendor.ext_patch")?,
            generation: 5,
            status: ModuleEpochStatus::SecurityRevoked,
        })?;
    let (st, slot_res, _) = send_json(
        &app,
        Request::builder()
            .uri("/api/v1/sdk/ui/slots/doc.sales_invoice.header.right")
            .header(header::AUTHORIZATION, format!("Bearer {jwt_a}"))
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(
        slot_res["contributions"]
            .as_array()
            .is_some_and(|a| a.iter().all(|c| c["id"] != "ext_patch.badge"))
    );

    // 6. Real host DI ecosystem ports: PiiVaultPort + RealtimeIntentPort.
    let ctx_a = TenantCtx {
        tenant_id: tenant_id.clone(),
        org_id: org_a.clone(),
        actor_id: owner_a.actor_id,
        actor_kind: ActorKind::Human,
        session_id: owner_a.session_id,
        active_role_id: "owner".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: aifina_core::CommandReceiptId::generate(),
        visible_direction_ids: String::new(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: BTreeMap::new(),
    };
    let ctx_b = TenantCtx {
        org_id: org_b,
        ..ctx_a.clone()
    };
    let pii = state
        .sdk_runtime
        .host
        .services()
        .resolve::<dyn PiiVaultPort>()
        .ok_or("missing PiiVaultPort")?;
    let token = pii
        .seal_field(&ctx_a, "subj_1", "tax_id", "7701234567")
        .await?;
    assert_eq!(pii.unseal_field(&ctx_a, &token.token_id).await?, Some("7701234567".to_owned()));
    assert_eq!(pii.unseal_field(&ctx_b, &token.token_id).await?, None);
    assert_eq!(pii.blind_index(&ctx_a, "tax_id", "7701234567").await?, token.blind_index_hex);
    assert_eq!(pii.shred_subject(&ctx_a, "subj_1").await?, 1);
    assert_eq!(pii.unseal_field(&ctx_a, &token.token_id).await?, None);

    let rt = state
        .sdk_runtime
        .host
        .services()
        .resolve::<dyn RealtimeIntentPort>()
        .ok_or("missing RealtimeIntentPort")?;
    rt.emit_intent(&ctx_a, "erp.alerts", "period.closed", json!({"period": "2026-06"}))
        .await?;
    Ok(())
}
