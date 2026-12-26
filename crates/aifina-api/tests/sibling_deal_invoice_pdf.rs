//! Integration tests for F1 deal-invoice PDF binding, archive authorization,
//! zero-cache streaming, `vault://` suppression, and post-read live re-verification (`C20a`, `Z265`).
#[path = "../../aifina-bridges/tests/support/launch.rs"]
mod launch;
#[path = "support/sibling_host.rs"]
mod sibling_host;

use aifina_api::{ApiState, DelegatedReadGrant, build_canonical_openapi_jcs, build_router};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_bridges::sibling::{DELEGATED_READ_PROFILE_V1, Placement, body_sha256_hex, deal};
use aifina_core::{ActorId, OrgId, PrefixedUlid, ProblemDetails};
use aifina_ports::{
    BoxFuture, CustodyBlobRef, CustodyHoldMode, CustodyHoldReceipt, CustodyIntegrityVerdict,
    CustodyPutReceipt, FileCustodyPort,
};
use aifina_store_sqlite::standalone_db_opener::SqliteLifecycleHost;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, header},
};
use ed25519_dalek::SigningKey;
use launch::{claims, sign};
use rusqlite::params;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

type Error = Box<dyn std::error::Error>;

const NOW: i64 = 1_800_000_000;
const ORG: &str = "org_01J00000000000000000000001";
const ORG_B: &str = "org_01J0000000000000000000000B";
const TENANT: &str = "ten_01J00000000000000000000001";
const ACCOUNT_EXT: &str = "01963a80-7c10-7000-8000-112233445566";
const COMPANY_EXT: &str = "01963a80-7c10-7000-8000-aabbccddeeff";
const USER: &str = "usr_01J00000000000000000000001";
const DIR_VISIBLE: &str = "dir_00000000000000000000000006";
const DIR_HIDDEN: &str = "dir_00000000000000000000000007";
const DEAL_D: &str = "01963a80-7c10-7000-8000-0000000000da";
const DEAL_D2: &str = "01963a80-7c10-7000-8000-0000000000d2";
const INV_A: &str = "doc_00000000000000000000000183";
const INV_B: &str = "doc_00000000000000000000000184";
const INV_NO_PDF: &str = "doc_00000000000000000000000185";
const INV_VAULT_BAD: &str = "doc_00000000000000000000000186";
const INV_HIDDEN_DIR: &str = "doc_00000000000000000000000187";
const INV_OTHER_DEAL: &str = "doc_00000000000000000000000188";
const INV_MULTI_PDF: &str = "doc_00000000000000000000000189";
const INV_MISSING: &str = "doc_00000000000000000000999999";

const PDF_A: &[u8] = b"%PDF-1.4\n1 0 obj << /Type /Catalog >> endobj\n% Invoice A 183\ntrailer << /Root 1 0 R >>\n%%EOF\n";
const PDF_B: &[u8] = b"%PDF-1.4\n1 0 obj << /Type /Catalog >> endobj\n% Invoice B 184 verified\ntrailer << /Root 1 0 R >>\n%%EOF\n";
const PDF_B_OTHER: &[u8] = b"%PDF-1.7\n1 0 obj << /Type /Catalog >> endobj\n% Duplicate PDF\ntrailer << /Root 1 0 R >>\n%%EOF\n";

fn sha256_bytes(data: &[u8]) -> Vec<u8> {
    Sha256::digest(data).to_vec()
}

fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

fn vault_ref(data: &[u8]) -> String {
    format!("vault://sha256/{}", sha256_hex(data))
}

fn pdf_path(deal_uuid: &str, invoice_id: &str) -> String {
    format!("/api/v1/seams/sibling/deals/{deal_uuid}/invoices/{invoice_id}/pdf")
}

fn f1_token(jti: &str, operation: &str, target: &str, role: &str) -> Result<String, Error> {
    let mut c = claims(jti, NOW);
    c["active_role_id"] = json!(role);
    c["sibling_policy_epoch"] = json!(4);
    c["aifina_policy_epoch"] = json!(7);
    c["request_binding"] = json!({
        "profile": DELEGATED_READ_PROFILE_V1,
        "method": "GET",
        "operation": operation,
        "target": target,
        "body_sha256": body_sha256_hex(b""),
        "mapping_version": 3,
        "assignment_epoch": 7,
        "seat_allocation_id": "seat_s6",
        "seat_epoch": 6
    });
    sign("f1-k1", 7, &c)
}

fn grant_for(actor: &ActorId, role: &str) -> DelegatedReadGrant {
    DelegatedReadGrant {
        account_id: ACCOUNT_EXT.into(),
        company_id: COMPANY_EXT.into(),
        actor_id: actor.clone(),
        active_role_id: role.into(),
        mapping_version: 3,
        assignment_epoch: 7,
        seat_allocation_id: "seat_s6".into(),
        seat_epoch: 6,
        sibling_policy_epoch: 4,
        expires_at_secs: NOW + 3600,
        revoked: false,
    }
}

type Hook = Box<dyn FnOnce() + Send>;

struct HookedCustody {
    inner: Arc<dyn FileCustodyPort>,
    fail_next: Mutex<Option<ProblemDetails>>,
    override_next: Mutex<Option<Vec<u8>>>,
    on_read: Mutex<Option<Hook>>,
}

impl HookedCustody {
    fn new(inner: Arc<dyn FileCustodyPort>) -> Self {
        Self {
            inner,
            fail_next: Mutex::new(None),
            override_next: Mutex::new(None),
            on_read: Mutex::new(None),
        }
    }
}

impl FileCustodyPort for HookedCustody {
    fn put_immutable_blob<'a>(
        &'a self,
        org_id: &'a OrgId,
        bytes: &'a [u8],
        content_type: &'a str,
        idempotency_key: &'a str,
    ) -> BoxFuture<'a, Result<CustodyPutReceipt, ProblemDetails>> {
        self.inner
            .put_immutable_blob(org_id, bytes, content_type, idempotency_key)
    }

    fn get_blob_stream<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
        range_start: Option<u64>,
        range_end_inclusive: Option<u64>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ProblemDetails>> {
        let hook = self.on_read.lock().ok().and_then(|mut g| g.take());
        let fail = self.fail_next.lock().ok().and_then(|mut g| g.take());
        let over = self.override_next.lock().ok().and_then(|mut g| g.take());
        let inner = self.inner.clone();
        Box::pin(async move {
            if let Some(err) = fail {
                return Err(err);
            }
            let data = if let Some(bytes) = over {
                bytes
            } else {
                inner
                    .get_blob_stream(org_id, blob_ref, range_start, range_end_inclusive)
                    .await?
            };
            if let Some(f) = hook {
                f();
            }
            Ok(data)
        })
    }

    fn apply_retention_hold<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
        mode: CustodyHoldMode,
        retain_until_epoch_seconds: i64,
    ) -> BoxFuture<'a, Result<CustodyHoldReceipt, ProblemDetails>> {
        self.inner
            .apply_retention_hold(org_id, blob_ref, mode, retain_until_epoch_seconds)
    }

    fn verify_custody_integrity<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<CustodyIntegrityVerdict, ProblemDetails>> {
        self.inner.verify_custody_integrity(org_id, blob_ref)
    }

    fn delete_blob<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        self.inner.delete_blob(org_id, blob_ref)
    }
}

#[allow(clippy::too_many_arguments)]
fn insert_invoice_with_artifacts(
    db: &rusqlite::Connection,
    org_id: &str,
    deal_uuid: &str,
    doc_id: &str,
    number: &str,
    date: &str,
    dir: &str,
    gross: i64,
    vat: i64,
    rev: i64,
    artifacts: &[(&str, &str, Vec<u8>)],
) -> Result<(), Error> {
    let net = gross - vat;
    let now_ms = NOW * 1000;
    db.execute(
        "INSERT INTO doc_header(org_id,id,created_at,doc_type,number,doc_date,economic_date,direction_id,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision)
         VALUES(?1,?2,?3,'UPD_503',?4,?3,?5,?6,'POSTED','RUB',?7,?8,'NATIVE','{}',?3,'usr_01',?9)",
        params![org_id, doc_id, now_ms, number, date, dir, gross, vat, rev],
    )?;
    db.execute(
        "INSERT INTO doc_primary_header(org_id,id,primary_kind,economic_date,doc_signed_on,currency_code,minor_exponent,net_minor,vat_minor,gross_minor)
         VALUES(?1,?2,'UPD_503',?3,?3,'RUB',2,?4,?5,?6)",
        params![org_id, doc_id, date, net, vat, gross],
    )?;
    db.execute(
        "INSERT INTO ext_identity_link(id,org_id,external_system,entity_kind,external_id,internal_id,valid_from,created_at)
         VALUES(?1,?2,'EXT_DEALS','deal_document',?3,?4,?5,?5)",
        params![
            PrefixedUlid::generate("ext")?.to_string(),
            org_id,
            format!("{deal_uuid}/{doc_id}"),
            doc_id,
            now_ms
        ],
    )?;
    if !artifacts.is_empty() {
        let man_id = PrefixedUlid::generate("man")?;
        db.execute(
            "INSERT INTO doc_archive_manifest(org_id,id,document_id,retention_rule,retain_until,manifest_jcs,manifest_blake3)
             VALUES(?1,?2,?3,'TAX_5Y',NULL,'{}',?4)",
            params![org_id, man_id.as_str(), doc_id, vec![0u8; 32]],
        )?;
        for (bref, filename, digest) in artifacts {
            let art_id = PrefixedUlid::generate("art")?;
            db.execute(
                "INSERT INTO doc_archive_artifact(org_id,id,manifest_id,blob_ref,filename,artifact_sha256)
                 VALUES(?1,?2,?3,?4,?5,?6)",
                params![org_id, art_id.as_str(), man_id.as_str(), bref, filename, digest],
            )?;
        }
    }
    Ok(())
}

async fn setup() -> Result<
    (
        tempfile::TempDir,
        Arc<SqliteLifecycleHost>,
        Arc<ApiState>,
        Arc<HookedCustody>,
        Router,
    ),
    Error,
> {
    let mut state = ApiState::new(Default::default(), Default::default());
    let (dir, host) = sibling_host::configure(&mut state).await?;
    let mut placements: Vec<Placement> =
        serde_json::from_str(include_str!("fixtures/sibling/placements.json"))?;
    let actor = ActorId::parse(USER)?;
    for (role, persona) in [("role_cfo", "cfo"), ("role_owner", "owner")] {
        placements[0]
            .principals
            .push(aifina_bridges::sibling::Principal {
                actor_id: actor.clone(),
                actor_kind: aifina_core::ActorKind::Human,
                role: role.into(),
                persona: persona.into(),
                staff_epoch: 1,
            });
    }
    state
        .configure_sibling_sqlite(host.clone(), placements)
        .await?;
    state.set_clock_override_epoch_secs(Some(NOW));
    let org_id = OrgId::parse(ORG)?;
    state.set_policy_epoch(&org_id, 7);
    state.sibling_verifying_keys.insert(
        "f1-k1".into(),
        SigningKey::from_bytes(&[7; 32]).verifying_key(),
    );
    state.set_sibling_policy_epoch(ACCOUNT_EXT, COMPANY_EXT, 4);
    state.authz.with_lock(|s| {
        s.direction_scopes
            .insert((ORG.into(), USER.into()), vec![DIR_VISIBLE.into()]);
        Ok(())
    })?;
    for (id, role_id) in [
        ("grant-cfo", "builtin.cfo"),
        ("grant-owner", "builtin.owner"),
    ] {
        state.authz.grant_role(
            UserRoleAssignment {
                id: id.into(),
                org_id: org_id.clone(),
                user_id: USER.into(),
                role_id: role_id.into(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "owner".into(),
                grant_reason: "c20a-test".into(),
            },
            SodGovernanceMode::SoloFasttrack,
        )?;
    }
    for role in ["role_chief_accountant", "role_cfo", "role_owner"] {
        state.upsert_delegated_read_grant(grant_for(&actor, role));
    }
    state.set_f1_delegated_read_enabled(true);
    let hooked = Arc::new(HookedCustody::new(state.custody.clone()));
    state.custody = hooked.clone();

    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute(
        "INSERT OR IGNORE INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
         VALUES(?1,?2,?3,'Company B','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
        params![ORG_B, TENANT, NOW * 1000],
    )?;
    db.execute_batch(
        &include_str!("../../aifina-testkit/fixtures/primary_document/seed.sql")
            .replace("{org}", ORG),
    )?;
    db.execute(
        "INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
         VALUES(?1,?2,0,'Hidden','hidden',TRUE,'/')",
        params![ORG, DIR_HIDDEN],
    )?;
    insert_invoice_with_artifacts(
        db,
        ORG,
        DEAL_D,
        INV_A,
        "183",
        "2026-12-15",
        DIR_VISIBLE,
        1_000_000,
        166_667,
        1,
        &[(&vault_ref(PDF_A), "invoice_183.pdf", sha256_bytes(PDF_A))],
    )?;
    insert_invoice_with_artifacts(
        db,
        ORG,
        DEAL_D,
        INV_B,
        "184",
        "2026-12-16",
        DIR_VISIBLE,
        250_000,
        41_667,
        2,
        &[(&vault_ref(PDF_B), "invoice_184.pdf", sha256_bytes(PDF_B))],
    )?;
    insert_invoice_with_artifacts(
        db,
        ORG,
        DEAL_D,
        INV_NO_PDF,
        "185",
        "2026-12-16",
        DIR_VISIBLE,
        10_000,
        1_667,
        1,
        &[],
    )?;
    insert_invoice_with_artifacts(
        db,
        ORG,
        DEAL_D,
        INV_VAULT_BAD,
        "186",
        "2026-12-16",
        DIR_VISIBLE,
        10_000,
        1_667,
        1,
        &[(
            "vault://secret/must-not-leak",
            "invoice_186.pdf",
            vec![1u8; 32],
        )],
    )?;
    insert_invoice_with_artifacts(
        db,
        ORG,
        DEAL_D,
        INV_HIDDEN_DIR,
        "187",
        "2026-12-16",
        DIR_HIDDEN,
        10_000,
        1_667,
        1,
        &[(&vault_ref(PDF_A), "invoice_187.pdf", sha256_bytes(PDF_A))],
    )?;
    insert_invoice_with_artifacts(
        db,
        ORG,
        DEAL_D2,
        INV_OTHER_DEAL,
        "188",
        "2026-12-16",
        DIR_VISIBLE,
        10_000,
        1_667,
        1,
        &[(&vault_ref(PDF_A), "invoice_188.pdf", sha256_bytes(PDF_A))],
    )?;
    insert_invoice_with_artifacts(
        db,
        ORG,
        DEAL_D,
        INV_MULTI_PDF,
        "189",
        "2026-12-16",
        DIR_VISIBLE,
        10_000,
        1_667,
        1,
        &[
            (&vault_ref(PDF_B), "invoice_189_1.pdf", sha256_bytes(PDF_B)),
            (
                &vault_ref(PDF_B_OTHER),
                "invoice_189_2.pdf",
                sha256_bytes(PDF_B_OTHER),
            ),
        ],
    )?;
    tx.commit()?;

    hooked
        .put_immutable_blob(&org_id, PDF_A, "application/pdf", "seed-pdf-a")
        .await?;
    hooked
        .put_immutable_blob(&org_id, PDF_B, "application/pdf", "seed-pdf-b")
        .await?;
    hooked
        .put_immutable_blob(&org_id, PDF_B_OTHER, "application/pdf", "seed-pdf-b2")
        .await?;

    let state = Arc::new(state);
    let app = build_router(state.clone());
    Ok((dir, host, state, hooked, app))
}

async fn send_pdf(
    app: &Router,
    target: &str,
    token: &str,
) -> Result<(u16, axum::http::HeaderMap, Vec<u8>), Error> {
    let req = Request::builder()
        .method(Method::GET)
        .uri(target)
        .header("X-Axioma-Sibling-Token", token)
        .header("Accept", "application/pdf")
        .body(Body::empty())?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status().as_u16();
    let headers = resp.headers().clone();
    let bytes = to_bytes(resp.into_body(), 256 * 1024).await?.to_vec();
    Ok((status, headers, bytes))
}

fn assert_no_vault_leak(headers: &axum::http::HeaderMap, body: &[u8]) {
    let body_text = String::from_utf8_lossy(body);
    assert!(
        !body_text.contains("vault://"),
        "vault:// leaked in body: {body_text}"
    );
    assert!(
        !body_text.contains("sbpQrPayload"),
        "QR leaked in body: {body_text}"
    );
    for (k, v) in headers {
        let val = v.to_str().unwrap_or_default();
        assert!(
            !val.contains("vault://"),
            "vault:// leaked in header {k}: {val}"
        );
    }
}

async fn count_write_effects(host: &SqliteLifecycleHost) -> Result<(i64, i64), Error> {
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let receipts: i64 = db.query_row("SELECT count(*) FROM cmd_receipt", [], |r| r.get(0))?;
    let outbox: i64 = db.query_row("SELECT count(*) FROM sys_outbox", [], |r| r.get(0))?;
    Ok((receipts, outbox))
}

#[tokio::test]
async fn c20a_z265_verified_pdf_binding_size_limit_archive_authz_and_revocation()
-> Result<(), Error> {
    let (_dir, host, state, hooked, app) = setup().await?;
    let target_b = pdf_path(DEAL_D, INV_B);
    let openapi: Value = serde_json::from_str(&build_canonical_openapi_jcs())?;
    assert!(
        openapi["paths"]["/api/v1/seams/sibling/deals/{dealUuid}/invoices/{invoiceId}/pdf"]["get"]
            ["operationId"]
            == "sibling_get_deal_invoice_pdf"
    );

    // 1. Unknown installation PDF size limit fails closed (503, no bytes, no vault://).
    let (st, hdr, body) = send_pdf(
        &app,
        &target_b,
        &f1_token(
            "c20a-no-lim",
            "deals.invoices.pdf",
            &target_b,
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!(st, 503);
    assert_no_vault_leak(&hdr, &body);
    assert!(!body.starts_with(b"%PDF-"));
    assert_eq!(
        hdr.get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()),
        Some("no-store, no-cache, must-revalidate, private")
    );

    // Configure installation limit and verify happy path for invoice B.
    state.set_f1_max_pdf_bytes(Some(16 * 1024));
    let (st, hdr, body) = send_pdf(
        &app,
        &format!("{target_b}?revision=2"),
        &f1_token(
            "c20a-ok-b",
            "deals.invoices.pdf",
            &format!("{target_b}?revision=2"),
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!(st, 200, "{}", String::from_utf8_lossy(&body));
    assert_eq!(
        hdr.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
        Some("application/pdf")
    );
    assert_eq!(
        hdr.get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()),
        Some("no-store, no-cache, must-revalidate, private")
    );
    assert_eq!(
        hdr.get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        hdr.get("x-artifact-sha256").and_then(|v| v.to_str().ok()),
        Some(sha256_hex(PDF_B).as_str())
    );
    assert_eq!(
        hdr.get("x-aifina-document-revision")
            .and_then(|v| v.to_str().ok()),
        Some("2")
    );
    let snap_b = hdr
        .get("x-aifina-snapshot")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    assert!(!snap_b.is_empty());
    assert_eq!(body, PDF_B);
    assert_no_vault_leak(&hdr, &body);

    // 2. Z265: raw vault:// reference is rejected without disclosing the link or returning bytes.
    let target_bad_vault = pdf_path(DEAL_D, INV_VAULT_BAD);
    let (st, hdr, body) = send_pdf(
        &app,
        &target_bad_vault,
        &f1_token(
            "c20a-raw-vault",
            "deals.invoices.pdf",
            &target_bad_vault,
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!(st, 503);
    assert_no_vault_leak(&hdr, &body);
    assert!(!body.starts_with(b"%PDF-"));

    // 3. Separate archive permission check: CFO has doc.primary.read but NOT doc.archive.export_93nk.
    let (st, hdr, body) = send_pdf(
        &app,
        &target_b,
        &f1_token(
            "c20a-cfo-denied",
            "deals.invoices.pdf",
            &target_b,
            "role_cfo",
        )?,
    )
    .await?;
    assert_eq!(st, 403);
    assert_no_vault_leak(&hdr, &body);
    assert!(!body.starts_with(b"%PDF-"));
    let prob: Value = serde_json::from_slice(&body)?;
    assert!(
        prob["hint"]
            .as_str()
            .unwrap_or_default()
            .contains("doc.archive.export_93nk")
    );

    // Owner without doc.primary.read or archive permission -> 403 without bytes.
    let (st, hdr, body) = send_pdf(
        &app,
        &target_b,
        &f1_token(
            "c20a-owner-denied",
            "deals.invoices.pdf",
            &target_b,
            "role_owner",
        )?,
    )
    .await?;
    assert_eq!(st, 403);
    assert_no_vault_leak(&hdr, &body);

    // 4. Client URL / blobRef / redirect query parameters rejected (422).
    for q in [
        "url=https://evil.example/a.pdf",
        "blobRef=vault://sha256/00",
        "redirect=https://evil.example",
    ] {
        let target = format!("{target_b}?{q}");
        let (st, hdr, body) = send_pdf(
            &app,
            &target,
            &f1_token(
                &format!("c20a-q-{}", q.len()),
                "deals.invoices.pdf",
                &target,
                "role_chief_accountant",
            )?,
        )
        .await?;
        assert_eq!(st, 422, "query {q}");
        assert_no_vault_leak(&hdr, &body);
    }

    // 5. Stale revision and stale snapshot rejected (409).
    for (jti, q) in [
        ("c20a-stale-rev", "revision=1"),
        ("c20a-stale-snap", "snapshot=v1:7:000000000000000000000000"),
    ] {
        let target = format!("{target_b}?{q}");
        let (st, hdr, body) = send_pdf(
            &app,
            &target,
            &f1_token(jti, "deals.invoices.pdf", &target, "role_chief_accountant")?,
        )
        .await?;
        assert_eq!(st, 409, "query {q}");
        assert_no_vault_leak(&hdr, &body);
    }

    // 6. Anti-oracle 404 across missing PDF, missing invoice, hidden direction, and other deal.
    for (jti, inv) in [
        ("c20a-404-nopdf", INV_NO_PDF),
        ("c20a-404-miss", INV_MISSING),
        ("c20a-404-dir", INV_HIDDEN_DIR),
        ("c20a-404-deal", INV_OTHER_DEAL),
    ] {
        let target = pdf_path(DEAL_D, inv);
        let (st, hdr, body) = send_pdf(
            &app,
            &target,
            &f1_token(jti, "deals.invoices.pdf", &target, "role_chief_accountant")?,
        )
        .await?;
        assert_eq!(st, 404, "inv {inv}");
        assert_no_vault_leak(&hdr, &body);
        assert!(!body.starts_with(b"%PDF-"));
    }

    // 7. Ambiguous multiple PDF artifacts -> 409 fail closed.
    let target_multi = pdf_path(DEAL_D, INV_MULTI_PDF);
    let (st, hdr, body) = send_pdf(
        &app,
        &target_multi,
        &f1_token(
            "c20a-multi",
            "deals.invoices.pdf",
            &target_multi,
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!(st, 409);
    assert_no_vault_leak(&hdr, &body);

    // 8. Oversized PDF (> configured max bytes) -> 413 fail closed.
    state.set_f1_max_pdf_bytes(Some(10));
    let (st, hdr, body) = send_pdf(
        &app,
        &target_b,
        &f1_token(
            "c20a-too-big",
            "deals.invoices.pdf",
            &target_b,
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!(st, 413);
    assert_no_vault_leak(&hdr, &body);
    state.set_f1_max_pdf_bytes(Some(16 * 1024));

    // 9. Interrupted storage read -> 503 without partial bytes.
    *hooked.fail_next.lock().unwrap() = Some(ProblemDetails::from_code(
        "aifina.infra.upstream_unavailable",
        "vault://secret/internal-error",
    ));
    let (st, hdr, body) = send_pdf(
        &app,
        &target_b,
        &f1_token(
            "c20a-cut",
            "deals.invoices.pdf",
            &target_b,
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!(st, 503);
    assert_no_vault_leak(&hdr, &body);
    assert!(!body.starts_with(b"%PDF-"));

    // 10. Replaced file in custody (invoice A bytes returned for invoice B ref) -> 409, zero bytes.
    *hooked.override_next.lock().unwrap() = Some(PDF_A.to_vec());
    let (st, hdr, body) = send_pdf(
        &app,
        &target_b,
        &f1_token(
            "c20a-swap-bytes",
            "deals.invoices.pdf",
            &target_b,
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!(st, 409);
    assert_no_vault_leak(&hdr, &body);
    assert!(!body.starts_with(b"%PDF-"));

    // 11. Invalid format (HTML masquerading as PDF even with matching digest) -> 502, zero bytes.
    let fake_html = b"<html><body>not a pdf</body></html>";
    let org_id = OrgId::parse(ORG)?;
    hooked
        .put_immutable_blob(&org_id, fake_html, "application/pdf", "fake-html")
        .await?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let orig_b_art: (String, String, Vec<u8>) = db.query_row(
        "SELECT a.id, a.blob_ref, a.artifact_sha256 FROM doc_archive_artifact a
         JOIN doc_archive_manifest m ON m.id=a.manifest_id AND m.org_id=a.org_id
         WHERE m.org_id=?1 AND m.document_id=?2",
        params![ORG, INV_B],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    // Note: doc_archive_artifact is WORM; insert a separate doc for invalid-format verification.
    let inv_bad_fmt = "doc_00000000000000000000000190";
    insert_invoice_with_artifacts(
        db,
        ORG,
        DEAL_D,
        inv_bad_fmt,
        "190",
        "2026-12-16",
        DIR_VISIBLE,
        10_000,
        1_667,
        1,
        &[(&vault_ref(fake_html), "fake.pdf", sha256_bytes(fake_html))],
    )?;
    tx.commit()?;
    let target_bad_fmt = pdf_path(DEAL_D, inv_bad_fmt);
    let (st, hdr, body) = send_pdf(
        &app,
        &target_bad_fmt,
        &f1_token(
            "c20a-bad-fmt",
            "deals.invoices.pdf",
            &target_bad_fmt,
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!(st, 502);
    assert_no_vault_leak(&hdr, &body);
    let _ = orig_b_art;

    // 12. Mid-flight revocation right before response -> 403, zero PDF bytes.
    let state_for_hook = state.clone();
    let actor = ActorId::parse(USER)?;
    *hooked.on_read.lock().unwrap() = Some(Box::new(move || {
        state_for_hook.revoke_delegated_read_grant(
            ACCOUNT_EXT,
            COMPANY_EXT,
            &actor,
            "role_chief_accountant",
        );
    }));
    let (st, hdr, body) = send_pdf(
        &app,
        &target_b,
        &f1_token(
            "c20a-mid-revoke",
            "deals.invoices.pdf",
            &target_b,
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!(st, 403);
    assert_no_vault_leak(&hdr, &body);
    assert!(!body.starts_with(b"%PDF-"));

    // Restore grant for subsequent checks.
    state.upsert_delegated_read_grant(grant_for(&ActorId::parse(USER)?, "role_chief_accountant"));

    // 13. Cross-document attachment tamper (DB points B's manifest to A's blob_ref) -> 503, zero bytes of A.
    let inv_cross = "doc_00000000000000000000000191";
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    insert_invoice_with_artifacts(
        db,
        ORG,
        DEAL_D,
        inv_cross,
        "191",
        "2026-12-16",
        DIR_VISIBLE,
        10_000,
        1_667,
        1,
        &[(&vault_ref(PDF_A), "wrong_a.pdf", sha256_bytes(PDF_B))],
    )?;
    tx.commit()?;
    let target_cross = pdf_path(DEAL_D, inv_cross);
    let (st, hdr, body) = send_pdf(
        &app,
        &target_cross,
        &f1_token(
            "c20a-cross-a",
            "deals.invoices.pdf",
            &target_cross,
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!(st, 503);
    assert_no_vault_leak(&hdr, &body);
    assert!(!body.starts_with(b"%PDF-"));

    // 14. Surgical rollback disables PDF only while list/detail remain 200 OK.
    state.set_f1_pdf_enabled(false);
    let (st, hdr, body) = send_pdf(
        &app,
        &target_b,
        &f1_token(
            "c20a-rollback",
            "deals.invoices.pdf",
            &target_b,
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!(st, 503);
    assert_no_vault_leak(&hdr, &body);
    let detail_target = format!("/api/v1/seams/sibling/deals/{DEAL_D}/invoices/{INV_B}");
    let req = Request::builder()
        .method(Method::GET)
        .uri(&detail_target)
        .header(
            "X-Axioma-Sibling-Token",
            f1_token(
                "c20a-detail-ok",
                "deals.invoices.get",
                &detail_target,
                "role_chief_accountant",
            )?,
        )
        .header("Accept", "application/json")
        .body(Body::empty())?;
    let detail_resp = app.clone().oneshot(req).await?;
    assert_eq!(detail_resp.status().as_u16(), 200);

    // 15. Re-enable PDF and confirm fresh read returns verified invoice B with exact version and 0 write effects.
    state.set_f1_pdf_enabled(true);
    let (st, hdr, body) = send_pdf(
        &app,
        &format!("{target_b}?revision=2"),
        &f1_token(
            "c20a-restored",
            "deals.invoices.pdf",
            &format!("{target_b}?revision=2"),
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!(st, 200);
    assert_eq!(body, PDF_B);
    assert_eq!(
        hdr.get("x-aifina-document-revision")
            .and_then(|v| v.to_str().ok()),
        Some("2")
    );
    assert_no_vault_leak(&hdr, &body);

    let (receipts, outbox) = count_write_effects(&host).await?;
    assert_eq!(receipts, 0, "F1 PDF read must write 0 cmd_receipt rows");
    assert_eq!(outbox, 0, "F1 PDF read must write 0 sys_outbox rows");
    let _ = deal::PDF;
    Ok(())
}
