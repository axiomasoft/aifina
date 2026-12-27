//! Integration tests for F1 delegated-read invoice schema (`C18a`), deal-scoped grid window
//! (`C18b`), and read-only form preview (`C18c`) covering `Z260`, `Z263`, and `Z264`.
#[path = "support/jwt_harness.rs"]
mod jwt_harness;
#[path = "../../aifina-bridges/tests/support/launch.rs"]
mod launch;
#[path = "support/sibling_host.rs"]
mod sibling_host;

use aifina_api::{ApiState, BearerSession, DelegatedReadGrant, build_canonical_openapi_jcs};
use aifina_authz::{PersonaId, SodGovernanceMode, UserRoleAssignment};
use aifina_bridges::sibling::{DELEGATED_READ_PROFILE_V1, Placement, body_sha256_hex, deal};
use aifina_core::{
    ActorId, ActorKind, OrgId, PrefixedUlid, SessionId, TenantId, canonicalize_jcs_bytes,
};
use aifina_store_sqlite::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request},
};
use ed25519_dalek::SigningKey;
use launch::{claims, sign};
use rusqlite::params;
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};
use tower::ServiceExt;
use zeroize::Zeroizing;

type Error = Box<dyn std::error::Error>;

const NOW: i64 = 1_800_000_000;
const ORG: &str = "org_01J00000000000000000000001";
const ORG_B: &str = "org_01J0000000000000000000000B";
const TENANT: &str = "ten_01J00000000000000000000001";
const USER: &str = "usr_01J00000000000000000000001";
const DIR_VISIBLE: &str = "dir_00000000000000000000000006";
const DIR_HIDDEN: &str = "dir_00000000000000000000000007";
const DEAL_D: &str = "01963a80-7c10-7000-8000-0000000000da";
const DEAL_EMPTY: &str = "01963a80-7c10-7000-8000-0000000000e0";
const DEAL_UNLINKED: &str = "01963a80-7c10-7000-8000-0000000000f0";
const DEAL_FOREIGN: &str = "01963a80-7c10-7000-8000-0000000000db";

const INV_A: &str = "doc_00000000000000000000000183";
const INV_B: &str = "doc_00000000000000000000000184";
const INV_HIDDEN: &str = "doc_00000000000000000000000185";
const INV_FOREIGN_ORG_SAME_NO: &str = "doc_00000000000000000000000187";

const SCREEN_PATH: &str = "/api/v1/seams/sibling/screens/invoice";
const GRID_PATH: &str = "/api/v1/seams/sibling/invoice/grid-window";
const PREVIEW_PATH: &str = "/api/v1/seams/sibling/invoice/form-preview";

const ALLOWED_F1_KEYS: &[&str] = &[
    "dealUuid",
    "orgId",
    "role",
    "invoices",
    "rows",
    "nextCursor",
    "snapshot",
    "version",
    "revision",
    "schema",
    "catalogVersion",
    "fields",
    "invoiceId",
    "number",
    "date",
    "status",
    "totalGross",
    "paid",
    "balance",
    "currency",
    "allowedActions",
    "minor",
];

fn assert_only_allowed_f1_keys(value: &Value) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                assert!(
                    ALLOWED_F1_KEYS.contains(&k.as_str()),
                    "unexpected F1 key: {k}"
                );
                assert_only_allowed_f1_keys(v);
            }
        }
        Value::Array(items) => {
            for item in items {
                assert_only_allowed_f1_keys(item);
            }
        }
        _ => {}
    }
}

fn grant_for(actor: &ActorId, role: &str) -> DelegatedReadGrant {
    DelegatedReadGrant {
        account_id: "01963a80-7c10-7000-8000-112233445566".to_owned(),
        company_id: "01963a80-7c10-7000-8000-aabbccddeeff".to_owned(),
        actor_id: actor.clone(),
        active_role_id: role.to_owned(),
        mapping_version: 3,
        assignment_epoch: 7,
        seat_allocation_id: "seat_01J0000000000000000000006".to_owned(),
        seat_epoch: 6,
        sibling_policy_epoch: 4,
        expires_at_secs: NOW + 900,
        revoked: false,
    }
}

fn f1_token(
    jti: &str,
    method: &str,
    operation: &str,
    target: &str,
    body: &[u8],
    role: &str,
) -> Result<String, Error> {
    let mut c = claims(jti, NOW);
    c["sibling_policy_epoch"] = json!(4);
    c["aifina_policy_epoch"] = json!(7);
    c["active_role_id"] = json!(role);
    c["request_binding"] = json!({
        "profile": DELEGATED_READ_PROFILE_V1,
        "method": method,
        "operation": operation,
        "target": target,
        "body_sha256": body_sha256_hex(body),
        "mapping_version": 3,
        "assignment_epoch": 7,
        "seat_allocation_id": "seat_01J0000000000000000000006",
        "seat_epoch": 6
    });
    sign("f1-k1", 7, &c)
}

fn legacy_token(jti: &str) -> Result<String, Error> {
    let mut c = claims(jti, NOW);
    c["sibling_policy_epoch"] = json!(4);
    c["aifina_policy_epoch"] = json!(7);
    c["active_role_id"] = json!("role_chief_accountant");
    sign("f1-k1", 7, &c)
}

async fn build_app(
    host: Arc<SqliteLifecycleHost>,
    dirs: &[&str],
) -> Result<(Arc<ApiState>, Router), Error> {
    let mut state = ApiState::new(Default::default(), Default::default());
    let mut placements: Vec<Placement> =
        serde_json::from_str(include_str!("fixtures/sibling/placements.json"))?;
    let actor = ActorId::parse(USER)?;
    for (role, persona) in [
        ("role_owner", "owner"),
        ("role_accountant", "primary_accountant"),
    ] {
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
    state.configure_sibling_sqlite(host, placements).await?;
    state.set_clock_override_epoch_secs(Some(NOW));
    let org_id = OrgId::parse(ORG)?;
    state.set_policy_epoch(&org_id, 7);
    state.sibling_verifying_keys.insert(
        "f1-k1".into(),
        SigningKey::from_bytes(&[7; 32]).verifying_key(),
    );
    state.set_sibling_policy_epoch(
        "01963a80-7c10-7000-8000-112233445566",
        "01963a80-7c10-7000-8000-aabbccddeeff",
        4,
    );
    state.authz.with_lock(|s| {
        s.direction_scopes.insert(
            (ORG.into(), USER.into()),
            dirs.iter().copied().map(str::to_owned).collect(),
        );
        Ok(())
    })?;
    for (id, role_id) in [
        ("grant-acct", "builtin.chief_accountant"),
        ("grant-owner", "builtin.owner"),
        ("grant-second-acct", "builtin.accountant"),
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
                grant_reason: "invoice-read-test".into(),
            },
            SodGovernanceMode::SoloFasttrack,
        )?;
    }
    for role in ["role_chief_accountant", "role_owner", "role_accountant"] {
        state.upsert_delegated_read_grant(grant_for(&actor, role));
    }
    jwt_harness::on(&state).reg(
        "standalone-tab",
        BearerSession {
            org_id,
            tenant_id: TenantId::parse(TENANT)?,
            actor_id: actor,
            actor_kind: ActorKind::Human,
            session_id: SessionId::generate(),
            active_role_id: PersonaId::ChiefAccountant.as_str().into(),
            policy_epoch: 7,
            staff_epoch: 1,
            visible_direction_ids: "*".into(),
            read_sensitive: true,
        },
    );
    state.set_f1_delegated_read_enabled(true);
    let state = Arc::new(state);
    let app = jwt_harness::router(state.clone());
    Ok((state, app))
}

async fn send(
    app: &Router,
    method: Method,
    target: &str,
    token: &str,
    body: Vec<u8>,
) -> Result<(u16, Value), Error> {
    let mut builder = Request::builder()
        .method(method.clone())
        .uri(target)
        .header("X-Axioma-Sibling-Token", token)
        .header("Accept", "application/json");
    if method == Method::POST {
        builder = builder.header("Content-Type", "application/json");
    }
    let req = builder.body(Body::from(body))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status().as_u16();
    let bytes = to_bytes(resp.into_body(), 256 * 1024).await?;
    if bytes.is_empty() {
        return Ok((status, Value::Null));
    }
    Ok((status, serde_json::from_slice(&bytes)?))
}

async fn send_bearer(app: &Router, target: &str, body: Value) -> Result<(u16, Value), Error> {
    let req = Request::builder()
        .method(Method::POST)
        .uri(target)
        .header("Authorization", "Bearer standalone-tab")
        .header("Content-Type", "application/json")
        .body(Body::from(canonicalize_jcs_bytes(&body)?))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status().as_u16();
    let bytes = to_bytes(resp.into_body(), 256 * 1024).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

#[allow(clippy::too_many_arguments)]
fn insert_invoice(
    db: &rusqlite::Connection,
    org_id: &str,
    deal_uuid: &str,
    doc_id: &str,
    number: &str,
    date: &str,
    dir: &str,
    status: &str,
    gross: i64,
    vat: i64,
    paid: i64,
    rev: i64,
    with_pdf: bool,
) -> Result<(), Error> {
    let net = gross - vat;
    let now_ms = NOW * 1000;
    db.execute(
        "INSERT INTO doc_header(org_id,id,created_at,doc_type,number,doc_date,economic_date,direction_id,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision)
         VALUES(?1,?2,?3,'UPD_503',?4,?3,?5,?6,?7,'RUB',?8,?9,'NATIVE','{}',?10,?11,?12)",
        params![
            org_id,
            doc_id,
            now_ms,
            if status == "DRAFT" {
                None
            } else {
                Some(number)
            },
            date,
            dir,
            status,
            gross,
            vat,
            if status == "DRAFT" { None } else { Some(now_ms) },
            if status == "DRAFT" { None } else { Some("usr_01") },
            rev
        ],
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
    if paid > 0 {
        let party_id = PrefixedUlid::generate("pty")?;
        let contract_id = PrefixedUlid::generate("cnt")?;
        let acc_d = PrefixedUlid::generate("acc")?;
        let acc_c = PrefixedUlid::generate("acc")?;
        let av_d = PrefixedUlid::generate("acc")?;
        let av_c = PrefixedUlid::generate("acc")?;
        let pg_id = PrefixedUlid::generate("jrn")?;
        let entry_id = PrefixedUlid::generate("jrn")?;
        let line_1 = PrefixedUlid::generate("jrn")?;
        let line_2 = PrefixedUlid::generate("jrn")?;
        let pair_id = PrefixedUlid::generate("jrn")?;
        let oit_inv = PrefixedUlid::generate("oit")?;
        let oit_adv = PrefixedUlid::generate("oit")?;
        let batch_id = PrefixedUlid::generate("sbt")?;
        let leg_1 = PrefixedUlid::generate("slg")?;
        let leg_2 = PrefixedUlid::generate("slg")?;
        let zero_slice = "0".repeat(64);
        let amt_s = paid.to_string();
        db.execute(
            "INSERT INTO party_party(id,org_id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path)
             VALUES(?1,?2,?3,'org','Buyer','buyer','{}',1,0,'/')",
            params![party_id.as_str(), org_id, now_ms],
        )?;
        db.execute(
            "INSERT INTO cat_contract(id,org_id,created_at,party_id,contract_number,contract_date,currency,is_active,contract_kind,fx_clause_mode,fx_spread_bps)
             VALUES(?1,?2,?3,?4,'C-183','2026-12-01','RUB',1,'CUSTOMER','NONE',0)",
            params![contract_id.as_str(), org_id, now_ms, party_id.as_str()],
        )?;
        for (acc, ver, code) in [
            (acc_d.as_str(), av_d.as_str(), "62.01"),
            (acc_c.as_str(), av_c.as_str(), "62.02"),
        ] {
            db.execute(
                "INSERT INTO fin_account(id,org_id,created_at,code,kind,currency,opened_on,book_scope)
                 VALUES(?1,?2,?3,?4,'active_passive','RUB','2026-01-01','SHARED')",
                params![acc, org_id, now_ms, code],
            )?;
            db.execute(
                "INSERT INTO fin_account_version(id,org_id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at,is_pre_tax_profit)
                 VALUES(?1,?2,?3,?4,?5,'balance','active_passive',1,'{}','/','2026-01-01',?3,0)",
                params![ver, org_id, now_ms, acc, code],
            )?;
        }
        let snapshot_json = json!({
            "id": pg_id.as_str(),
            "identities": [{
                "id": entry_id.as_str(),
                "lineIds": [line_1.as_str(), line_2.as_str()],
                "pairIds": [pair_id.as_str()],
                "analyticSlices": [&zero_slice, &zero_slice],
                "reversal": null
            }],
            "posting": {
                "documentId": null,
                "functionalCurrency": "RUB",
                "reconBridgeCode": "IDENTICAL",
                "economicDate": date,
                "docSignedOn": date,
                "edoReceivedOn": null,
                "taxPeriodNu": null,
                "vatPeriod": null,
                "vatSheetKind": null,
                "entries": [{
                    "bookCode": "RSBU",
                    "occurredOn": date,
                    "lines": [
                        {"leg":{"accountVersionId":av_d.as_str(),"side":"debit","amount":{"currency":"RUB","minor":&amt_s},"baseAmount":{"currency":"RUB","minor":&amt_s},"hotSlots":{}},"nuAmount":{"currency":"RUB","minor":"0"},"qtyMicro":"0"},
                        {"leg":{"accountVersionId":av_c.as_str(),"side":"credit","amount":{"currency":"RUB","minor":&amt_s},"baseAmount":{"currency":"RUB","minor":&amt_s},"hotSlots":{}},"nuAmount":{"currency":"RUB","minor":"0"},"qtyMicro":"0"}
                    ],
                    "pairs": [{"debitLineNo":1,"creditLineNo":2,"baseAmount":{"currency":"RUB","minor":&amt_s},"nuAmount":{"currency":"RUB","minor":"0"}}]
                }]
            }
        })
        .to_string();
        db.execute(
            "INSERT INTO fin_posting_group(id,org_id,created_at,entry_id,sequence,effective_date,payload,recon_bridge_code,is_sensitive_entry)
             VALUES(?1,?2,?3,?4,1,?5,?6,'IDENTICAL',0)",
            params![pg_id.as_str(), org_id, now_ms, entry_id.as_str(), date, snapshot_json],
        )?;
        db.execute(
            "INSERT INTO fin_journal_entry(id,org_id,created_at,seal_entry_id,posting_group_id,book_code,sequence,occurred_on,economic_date,doc_signed_on,posting_period,posted_at,description,entry_kind,is_red_storno,is_sensitive_entry,posted_by,functional_currency,recon_bridge_code,request_hash,group_count,exact_emissions)
             VALUES(?1,?2,?3,?1,?4,'RSBU',1,?5,?5,?5,'2026-12',?3,'seed clearing','regular',0,0,'usr_01','RUB','IDENTICAL',?6,1,'[\"RSBU\"]')",
            params![entry_id.as_str(), org_id, now_ms, pg_id.as_str(), date, &zero_slice],
        )?;
        for (no, lid, side, av) in [
            (1i64, line_1.as_str(), "debit", av_d.as_str()),
            (2i64, line_2.as_str(), "credit", av_c.as_str()),
        ] {
            db.execute(
                "INSERT INTO fin_journal_line(id,org_id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,is_red_storno,is_sensitive_entry,nu_amount_minor,recon_bridge_code,analytic_slice_blake3)
                 VALUES(?1,?2,?3,?4,'RSBU',?5,?6,?7,?8,'RUB',?8,0,0,0,0,'IDENTICAL',?9)",
                params![lid, org_id, now_ms, entry_id.as_str(), no, side, av, paid, &zero_slice],
            )?;
        }
        db.execute(
            "INSERT INTO fin_journal_corr_pair(id,org_id,entry_id,book_code,debit_line_no,credit_line_no,debit_account_ver_id,credit_account_ver_id,base_amount_minor,nu_amount_minor,is_sensitive_entry)
             VALUES(?1,?2,?3,'RSBU',1,2,?4,?5,?6,0,0)",
            params![pair_id.as_str(), org_id, entry_id.as_str(), av_d.as_str(), av_c.as_str(), paid],
        )?;
        db.execute(
            "INSERT INTO fin_entry_seal(org_id,entry_id,sealed_at,sealed_by) VALUES(?1,?2,?3,'usr_01')",
            params![org_id, entry_id.as_str(), now_ms],
        )?;
        for (oid, kind, orig, open) in [
            (oit_inv.as_str(), "AR_INVOICE", gross, gross - paid),
            (oit_adv.as_str(), "AR_ADVANCE", paid, 0),
        ] {
            db.execute(
                "INSERT INTO fin_open_item(id,org_id,book_code,item_kind,party_id,contract_id,source_document_id,source_entry_id,economic_date,currency,fx_settlement_mode,orig_amount_minor,open_amount_minor,orig_bu_base_minor,open_bu_base_minor,orig_nu_base_minor,open_nu_base_minor,orig_vat_minor,open_vat_minor,status,created_at,updated_at)
                 VALUES(?1,?2,'RSBU',?3,?4,?5,?6,?7,?8,'RUB','NONE',?9,?10,?9,?10,?9,?10,0,0,?11,?12,?12)",
                params![
                    oid,
                    org_id,
                    kind,
                    party_id.as_str(),
                    contract_id.as_str(),
                    doc_id,
                    entry_id.as_str(),
                    date,
                    orig,
                    open,
                    if open == 0 { "CLEARED" } else { "OPEN" },
                    now_ms
                ],
            )?;
        }
        db.execute(
            "INSERT INTO fin_settlement_batch(id,org_id,book_code,batch_kind,allocation_mode,expected_legs,clearing_entry_id,created_at)
             VALUES(?1,?2,'RSBU','CLEARING','clearing_entry',2,?3,?4)",
            params![batch_id.as_str(), org_id, entry_id.as_str(), now_ms],
        )?;
        for (no, lid, oid, role) in [
            (1, leg_1.as_str(), oit_inv.as_str(), "DEBIT_OBLIGATION"),
            (2, leg_2.as_str(), oit_adv.as_str(), "CREDIT_SETTLEMENT"),
        ] {
            db.execute(
                "INSERT INTO fin_settlement_leg(id,org_id,batch_id,leg_no,open_item_id,leg_role,delta_amount_minor,delta_bu_base_minor,delta_nu_base_minor,delta_vat_minor,created_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?7,?7,0,?8)",
                params![lid, org_id, batch_id.as_str(), no, oid, role, -paid, now_ms],
            )?;
        }
    }
    if with_pdf {
        let man_id = PrefixedUlid::generate("man")?;
        let art_id = PrefixedUlid::generate("art")?;
        db.execute(
            "INSERT INTO doc_archive_manifest(org_id,id,document_id,retention_rule,retain_until,manifest_jcs,manifest_blake3)
             VALUES(?1,?2,?3,'TAX_5Y',NULL,'{}',?4)",
            params![org_id, man_id.as_str(), doc_id, vec![0u8; 32]],
        )?;
        db.execute(
            "INSERT INTO doc_archive_artifact(org_id,id,manifest_id,blob_ref,filename,artifact_sha256)
             VALUES(?1,?2,?3,'vault://secret/must-not-leak','invoice_184.pdf',?4)",
            params![org_id, art_id.as_str(), man_id.as_str(), vec![1u8; 32]],
        )?;
    }
    Ok(())
}

async fn seed_world(host: &SqliteLifecycleHost) -> Result<(), Error> {
    let now_ms = NOW * 1000;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute(
        "INSERT OR IGNORE INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
         VALUES(?1,?2,?3,'Company B','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
        params![ORG_B, TENANT, now_ms],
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
    db.execute(
        "INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
         VALUES(?1,?2,0,'MainB','mainb',TRUE,'/')",
        params![ORG_B, DIR_VISIBLE],
    )?;
    // DEAL_D and DEAL_FOREIGN are already seeded by fixtures/sibling/identities.sql.
    db.execute(
        "INSERT INTO ext_identity_link(id,org_id,external_system,entity_kind,external_id,internal_id,valid_from,created_at)
         VALUES(?1,?2,'EXT_DEALS','deal',?3,?4,?5,?5)",
        params![PrefixedUlid::generate("ext")?.to_string(), ORG, DEAL_EMPTY, DIR_VISIBLE, now_ms],
    )?;
    insert_invoice(
        db,
        ORG,
        DEAL_D,
        INV_A,
        "183",
        "2026-12-15",
        DIR_VISIBLE,
        "POSTED",
        1_000_000,
        180_328,
        700_000,
        2,
        false,
    )?;
    insert_invoice(
        db,
        ORG,
        DEAL_D,
        INV_B,
        "184",
        "2026-12-16",
        DIR_VISIBLE,
        "POSTED",
        250_000,
        45_082,
        0,
        5,
        true,
    )?;
    insert_invoice(
        db,
        ORG,
        DEAL_D,
        INV_HIDDEN,
        "185",
        "2026-12-17",
        DIR_HIDDEN,
        "POSTED",
        500_000,
        90_164,
        0,
        1,
        false,
    )?;
    insert_invoice(
        db,
        ORG_B,
        DEAL_FOREIGN,
        INV_FOREIGN_ORG_SAME_NO,
        "184",
        "2026-12-16",
        DIR_VISIBLE,
        "POSTED",
        999_999,
        100_000,
        0,
        1,
        false,
    )?;
    for i in 0..50u32 {
        let doc_id = format!("doc_{:026}", 200 + i);
        let num = format!("D-{:03}", i + 1);
        let day = format!("2026-11-{:02}", (i % 28) + 1);
        insert_invoice(
            db,
            ORG,
            DEAL_D,
            &doc_id,
            &num,
            &day,
            DIR_VISIBLE,
            "DRAFT",
            10_000 + i64::from(i) * 100,
            0,
            0,
            1,
            false,
        )?;
    }
    tx.commit()?;
    Ok(())
}

async fn receipt_and_outbox_counts(host: &SqliteLifecycleHost) -> Result<(i64, i64), Error> {
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let receipts: i64 = db.query_row("SELECT COUNT(*) FROM cmd_receipt", [], |r| r.get(0))?;
    let outbox: i64 = db.query_row("SELECT COUNT(*) FROM sys_outbox", [], |r| r.get(0))?;
    Ok((receipts, outbox))
}

#[tokio::test]
async fn invoice_read_screen_schema_validates_catalog_and_rejects_unsupported_versions()
-> Result<(), Error> {
    let mut dummy = ApiState::new(Default::default(), Default::default());
    let (_dir, host) = sibling_host::configure(&mut dummy).await?;
    let (state, app) = build_app(host.clone(), &[DIR_VISIBLE]).await?;

    // OpenAPI registers all three C18 F1 read seams.
    let spec: Value = serde_json::from_str(&build_canonical_openapi_jcs())?;
    assert_eq!(
        spec["paths"][SCREEN_PATH]["get"]["operationId"],
        "sibling_f1_screen_invoice"
    );
    assert_eq!(
        spec["paths"][GRID_PATH]["post"]["operationId"],
        "sibling_f1_invoice_grid_window"
    );
    assert_eq!(
        spec["paths"][PREVIEW_PATH]["post"]["operationId"],
        "sibling_f1_invoice_form_preview"
    );

    // 1. Default and explicit aifina.ui/v2 return one read-only screen with zero write actions.
    for (idx, target) in [
        SCREEN_PATH,
        "/api/v1/seams/sibling/screens/invoice?version=aifina.ui%2Fv2",
    ]
    .into_iter()
    .enumerate()
    {
        let tok = f1_token(
            &format!("c18a-ok-{idx}"),
            "GET",
            "screens.invoice",
            target,
            b"",
            "role_chief_accountant",
        )?;
        let (st, resp) = send(&app, Method::GET, target, &tok, vec![]).await?;
        assert_eq!(st, 200, "{resp}");
        assert_only_allowed_f1_keys(&resp);
        let serialized = serde_json::to_string(&resp)?;
        assert!(!serialized.contains("ledger.manual_memo"), "{serialized}");
        assert!(!serialized.contains("vaulterRef"), "{serialized}");
        assert!(!serialized.contains("sbpQrPayload"), "{serialized}");
        assert_eq!(resp["schema"], "aifina.ui/v2");
        assert_eq!(resp["catalogVersion"], "aifina.ui/v2");
        assert_eq!(resp["version"], "v1");
        assert_eq!(resp["orgId"], ORG);
        assert_eq!(resp["role"], "chief_accountant");
        assert!(
            resp["revision"]
                .as_str()
                .is_some_and(|r| r.starts_with("rev_"))
        );
        assert_eq!(resp["allowedActions"], json!(["view", "open", "pdf"]));
        let fields = resp["fields"].as_array().ok_or("missing fields")?;
        assert_eq!(fields.len(), deal::ALLOWED_INVOICE_FIELDS.len());
        for f in fields {
            assert!(deal::ALLOWED_INVOICE_FIELDS.contains(&f.as_str().unwrap_or_default()));
        }
    }

    // 2. Older/unsupported versions fail closed with zero fallback schema.
    for (idx, bad_ver) in ["aifina.ui%2Fv1", "v1", "ledger.manual_memo", "legacy"]
        .into_iter()
        .enumerate()
    {
        let target = format!("{SCREEN_PATH}?version={bad_ver}");
        let tok = f1_token(
            &format!("c18a-old-{idx}"),
            "GET",
            "screens.invoice",
            &target,
            b"",
            "role_chief_accountant",
        )?;
        let (st, err) = send(&app, Method::GET, &target, &tok, vec![]).await?;
        assert_eq!(st, 422, "{bad_ver}: {err}");
        assert_eq!(err["code"], deal::UNSUPPORTED_SCHEMA_VERSION_CODE);
        assert!(err.get("schema").is_none());
        assert!(err.get("fields").is_none());
        assert!(err.get("allowedActions").is_none());
    }

    // 3. Unknown query param rejected; role without doc.primary.read denied; legacy token denied; POST closed.
    let unknown_target = format!("{SCREEN_PATH}?extra=1");
    let tok = f1_token(
        "c18a-q",
        "GET",
        "screens.invoice",
        &unknown_target,
        b"",
        "role_chief_accountant",
    )?;
    assert_eq!(
        send(&app, Method::GET, &unknown_target, &tok, vec![])
            .await?
            .0,
        422
    );

    let owner_tok = f1_token(
        "c18a-owner",
        "GET",
        "screens.invoice",
        SCREEN_PATH,
        b"",
        "role_owner",
    )?;
    let (st, err) = send(&app, Method::GET, SCREEN_PATH, &owner_tok, vec![]).await?;
    assert_eq!(st, 403, "{err}");
    assert!(err.get("fields").is_none());
    assert!(err.get("schema").is_none());

    let (st, _) = send(
        &app,
        Method::GET,
        SCREEN_PATH,
        &legacy_token("c18a-legacy")?,
        vec![],
    )
    .await?;
    assert_eq!(st, 403);

    let (st, _) = send(
        &app,
        Method::POST,
        SCREEN_PATH,
        &f1_token(
            "c18a-post",
            "POST",
            "screens.invoice",
            SCREEN_PATH,
            b"{}",
            "role_chief_accountant",
        )?,
        b"{}".to_vec(),
    )
    .await?;
    assert!(st == 403 || st == 405, "unexpected status {st}");

    // 4. Rollback (disable F1 -> 503) and recovery (re-enable -> 200).
    state.set_f1_delegated_read_enabled(false);
    let (st, _) = send(
        &app,
        Method::GET,
        SCREEN_PATH,
        &f1_token(
            "c18a-off",
            "GET",
            "screens.invoice",
            SCREEN_PATH,
            b"",
            "role_chief_accountant",
        )?,
        vec![],
    )
    .await?;
    assert_eq!(st, 503);

    state.set_f1_delegated_read_enabled(true);
    let (st, back) = send(
        &app,
        Method::GET,
        SCREEN_PATH,
        &f1_token(
            "c18a-on",
            "GET",
            "screens.invoice",
            SCREEN_PATH,
            b"",
            "role_chief_accountant",
        )?,
        vec![],
    )
    .await?;
    assert_eq!(st, 200);
    assert_eq!(back["schema"], "aifina.ui/v2");
    assert_eq!(receipt_and_outbox_counts(&host).await?, (0, 0));
    Ok(())
}

#[tokio::test]
async fn invoice_grid_window_scopes_deal_limits_filters_and_survives_replica_and_session()
-> Result<(), Error> {
    let mut dummy = ApiState::new(Default::default(), Default::default());
    let (dir, host_a) = sibling_host::configure(&mut dummy).await?;
    drop(dummy);
    seed_world(&host_a).await?;
    let db_path = dir.path().join("local.db");
    let (state_a, app_a) = build_app(host_a.clone(), &[DIR_VISIBLE]).await?;

    // Empty vs unlinked vs foreign anti-oracle.
    let empty_body = canonicalize_jcs_bytes(&json!({"dealUuid": DEAL_EMPTY, "limit": 50}))?;
    let (st, empty_resp) = send(
        &app_a,
        Method::POST,
        GRID_PATH,
        &f1_token(
            "c18b-empty",
            "POST",
            "invoice.grid_window",
            GRID_PATH,
            &empty_body,
            "role_chief_accountant",
        )?,
        empty_body,
    )
    .await?;
    assert_eq!(st, 200, "{empty_resp}");
    assert_eq!(empty_resp["data"]["rows"], json!([]));
    assert!(empty_resp["meta"]["nextCursor"].is_null());

    let unlinked_body = canonicalize_jcs_bytes(&json!({"dealUuid": DEAL_UNLINKED, "limit": 50}))?;
    let (st_u, err_u) = send(
        &app_a,
        Method::POST,
        GRID_PATH,
        &f1_token(
            "c18b-unlinked",
            "POST",
            "invoice.grid_window",
            GRID_PATH,
            &unlinked_body,
            "role_chief_accountant",
        )?,
        unlinked_body,
    )
    .await?;
    let foreign_body = canonicalize_jcs_bytes(&json!({"dealUuid": DEAL_FOREIGN, "limit": 50}))?;
    let (st_f, err_f) = send(
        &app_a,
        Method::POST,
        GRID_PATH,
        &f1_token(
            "c18b-foreign",
            "POST",
            "invoice.grid_window",
            GRID_PATH,
            &foreign_body,
            "role_chief_accountant",
        )?,
        foreign_body,
    )
    .await?;
    assert_eq!((st_u, st_f), (404, 404));
    assert_eq!(err_u["code"], err_f["code"]);
    assert_eq!(err_u["detail"], err_f["detail"]);

    // Limit 51 and 0 rejected; foreign columns, filter, sort, and commands blocked.
    for (idx, payload, expected) in [
        (0, json!({"dealUuid": DEAL_D, "limit": 51}), 422u16),
        (1, json!({"dealUuid": DEAL_D, "limit": 0}), 422u16),
        (2, json!({"dealUuid": DEAL_D, "extraCol": "secret"}), 422u16),
        (
            3,
            json!({"dealUuid": DEAL_D, "filter": {"secret": "x"}}),
            422u16,
        ),
        (
            4,
            json!({"dealUuid": DEAL_D, "sort": {"field": "vaulterRef", "dir": "asc"}}),
            422u16,
        ),
        (
            5,
            json!({"dealUuid": DEAL_D, "command": "ledger.post"}),
            403u16,
        ),
        (
            6,
            json!({"dealUuid": DEAL_D, "edit": {"number": "999"}}),
            403u16,
        ),
        (
            7,
            json!({"dealUuid": DEAL_D, "schemaId": "ledger.manual_memo"}),
            403u16,
        ),
    ] {
        let raw = canonicalize_jcs_bytes(&payload)?;
        let tok = f1_token(
            &format!("c18b-bad-{idx}"),
            "POST",
            "invoice.grid_window",
            GRID_PATH,
            &raw,
            "role_chief_accountant",
        )?;
        let (st, err) = send(&app_a, Method::POST, GRID_PATH, &tok, raw).await?;
        assert_eq!(st, expected, "case {idx}: {err}");
    }

    // Page 1 (limit=50) on host_a, then switch to fresh replica host_b + new jti (new session_id).
    let p1_body = canonicalize_jcs_bytes(&json!({"dealUuid": DEAL_D, "limit": 50}))?;
    let (st, p1) = send(
        &app_a,
        Method::POST,
        GRID_PATH,
        &f1_token(
            "c18b-p1",
            "POST",
            "invoice.grid_window",
            GRID_PATH,
            &p1_body,
            "role_chief_accountant",
        )?,
        p1_body,
    )
    .await?;
    assert_eq!(st, 200, "{p1}");
    assert_only_allowed_f1_keys(&p1["data"]);
    let snap1 = p1["data"]["snapshot"]
        .as_str()
        .ok_or("missing snapshot")?
        .to_owned();
    let cursor1 = p1["meta"]["nextCursor"]
        .as_str()
        .ok_or("missing cursor")?
        .to_owned();
    let mut seen: BTreeSet<String> = p1["data"]["rows"]
        .as_array()
        .ok_or("missing rows")?
        .iter()
        .map(|r| r["invoiceId"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(seen.len(), 50);
    assert!(!seen.contains(INV_HIDDEN));
    assert!(!seen.contains(INV_FOREIGN_ORG_SAME_NO));

    drop(app_a);
    drop(state_a);
    drop(host_a);

    let host_b = Arc::new(SqliteLifecycleHost::open(
        db_path,
        &Zeroizing::new([7; 32]),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?);
    let (state_b, app_b) = build_app(host_b.clone(), &[DIR_VISIBLE]).await?;

    let p2_body = canonicalize_jcs_bytes(&json!({
        "dealUuid": DEAL_D,
        "snapshot": snap1,
        "cursor": cursor1,
        "limit": 50
    }))?;
    let (st, p2) = send(
        &app_b,
        Method::POST,
        GRID_PATH,
        &f1_token(
            "c18b-p2",
            "POST",
            "invoice.grid_window",
            GRID_PATH,
            &p2_body,
            "role_chief_accountant",
        )?,
        p2_body.clone(),
    )
    .await?;
    assert_eq!(st, 200, "{p2}");
    assert_only_allowed_f1_keys(&p2["data"]);
    assert_eq!(p2["data"]["snapshot"], snap1);
    assert!(p2["meta"]["nextCursor"].is_null());
    for r in p2["data"]["rows"].as_array().ok_or("missing rows p2")? {
        assert!(seen.insert(r["invoiceId"].as_str().unwrap_or_default().to_owned()));
    }
    assert_eq!(seen.len(), 52);

    // Repeat same cursor on fresh jti returns identical tail.
    let (st, p2_rep) = send(
        &app_b,
        Method::POST,
        GRID_PATH,
        &f1_token(
            "c18b-p2-rep",
            "POST",
            "invoice.grid_window",
            GRID_PATH,
            &p2_body,
            "role_chief_accountant",
        )?,
        p2_body.clone(),
    )
    .await?;
    assert_eq!(st, 200);
    assert_eq!(p2_rep["data"]["rows"], p2["data"]["rows"]);

    // Cross-role continuation, mismatched sort/filter, tampered cursor, and owner denial.
    let (st, err) = send(
        &app_b,
        Method::POST,
        GRID_PATH,
        &f1_token(
            "c18b-xrole",
            "POST",
            "invoice.grid_window",
            GRID_PATH,
            &p2_body,
            "role_accountant",
        )?,
        p2_body.clone(),
    )
    .await?;
    assert_eq!(st, 409, "{err}");
    assert_eq!(err["code"], deal::SNAPSHOT_STALE_CODE);

    let wrong_sort = canonicalize_jcs_bytes(&json!({
        "dealUuid": DEAL_D,
        "snapshot": snap1,
        "cursor": cursor1,
        "sort": {"field": "date", "dir": "desc"},
        "limit": 50
    }))?;
    let (st, err) = send(
        &app_b,
        Method::POST,
        GRID_PATH,
        &f1_token(
            "c18b-xsort",
            "POST",
            "invoice.grid_window",
            GRID_PATH,
            &wrong_sort,
            "role_chief_accountant",
        )?,
        wrong_sort,
    )
    .await?;
    assert_eq!(st, 409, "{err}");

    let tampered = canonicalize_jcs_bytes(
        &json!({"dealUuid": DEAL_D, "cursor": "tampered_cursor", "limit": 50}),
    )?;
    assert_eq!(
        send(
            &app_b,
            Method::POST,
            GRID_PATH,
            &f1_token(
                "c18b-tamper",
                "POST",
                "invoice.grid_window",
                GRID_PATH,
                &tampered,
                "role_chief_accountant"
            )?,
            tampered
        )
        .await?
        .0,
        422
    );

    let owner_body = canonicalize_jcs_bytes(&json!({"dealUuid": DEAL_D, "limit": 50}))?;
    let (st, owner_err) = send(
        &app_b,
        Method::POST,
        GRID_PATH,
        &f1_token(
            "c18b-owner",
            "POST",
            "invoice.grid_window",
            GRID_PATH,
            &owner_body,
            "role_owner",
        )?,
        owner_body,
    )
    .await?;
    assert_eq!(st, 403, "{owner_err}");
    let owner_str = serde_json::to_string(&owner_err)?;
    assert!(!owner_str.contains("250000") && !owner_str.contains("184"));

    // Filter strictly scopes within deal D (ORG_B #184 excluded).
    let filter_184 = canonicalize_jcs_bytes(
        &json!({"dealUuid": DEAL_D, "filter": {"number": "184"}, "limit": 50}),
    )?;
    let (st, f184) = send(
        &app_b,
        Method::POST,
        GRID_PATH,
        &f1_token(
            "c18b-f184",
            "POST",
            "invoice.grid_window",
            GRID_PATH,
            &filter_184,
            "role_chief_accountant",
        )?,
        filter_184,
    )
    .await?;
    assert_eq!(st, 200, "{f184}");
    let rows_184 = f184["data"]["rows"].as_array().ok_or("rows")?;
    assert_eq!(rows_184.len(), 1);
    assert_eq!(rows_184[0]["invoiceId"], INV_B);
    assert_eq!(
        rows_184[0]["balance"],
        json!({"minor": "250000", "currency": "RUB"})
    );

    // Snapshot change invalidates old cursor; reloading yields all 52 unique rows.
    let tx = host_b.begin_immediate_write().await?;
    tx.conn()?.execute(
        "UPDATE doc_header SET draft_revision = draft_revision + 1 WHERE id = ?1",
        [INV_B],
    )?;
    tx.commit()?;
    let (st, stale) = send(
        &app_b,
        Method::POST,
        GRID_PATH,
        &f1_token(
            "c18b-stale",
            "POST",
            "invoice.grid_window",
            GRID_PATH,
            &p2_body,
            "role_chief_accountant",
        )?,
        p2_body,
    )
    .await?;
    assert_eq!(st, 409, "{stale}");
    assert_eq!(stale["code"], deal::SNAPSHOT_STALE_CODE);

    let fresh_p1_body = canonicalize_jcs_bytes(&json!({"dealUuid": DEAL_D, "limit": 50}))?;
    let (st, fp1) = send(
        &app_b,
        Method::POST,
        GRID_PATH,
        &f1_token(
            "c18b-fp1",
            "POST",
            "invoice.grid_window",
            GRID_PATH,
            &fresh_p1_body,
            "role_chief_accountant",
        )?,
        fresh_p1_body,
    )
    .await?;
    assert_eq!(st, 200);
    let snap2 = fp1["data"]["snapshot"].as_str().ok_or("snap2")?.to_owned();
    assert_ne!(snap2, snap1);
    let cursor2 = fp1["meta"]["nextCursor"]
        .as_str()
        .ok_or("cursor2")?
        .to_owned();
    let fresh_p2_body = canonicalize_jcs_bytes(
        &json!({"dealUuid": DEAL_D, "snapshot": snap2, "cursor": cursor2, "limit": 50}),
    )?;
    let (st, fp2) = send(
        &app_b,
        Method::POST,
        GRID_PATH,
        &f1_token(
            "c18b-fp2",
            "POST",
            "invoice.grid_window",
            GRID_PATH,
            &fresh_p2_body,
            "role_chief_accountant",
        )?,
        fresh_p2_body,
    )
    .await?;
    assert_eq!(st, 200);
    let mut seen2: BTreeSet<String> = fp1["data"]["rows"]
        .as_array()
        .ok_or("fp1")?
        .iter()
        .chain(fp2["data"]["rows"].as_array().ok_or("fp2")?.iter())
        .map(|r| r["invoiceId"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(seen2.len(), 52);
    seen2.clear();

    // Rollback & zero writes check.
    state_b.set_f1_delegated_read_enabled(false);
    let off_body = canonicalize_jcs_bytes(&json!({"dealUuid": DEAL_D, "limit": 50}))?;
    assert_eq!(
        send(
            &app_b,
            Method::POST,
            GRID_PATH,
            &f1_token(
                "c18b-off",
                "POST",
                "invoice.grid_window",
                GRID_PATH,
                &off_body,
                "role_chief_accountant"
            )?,
            off_body.clone()
        )
        .await?
        .0,
        503
    );
    state_b.set_f1_delegated_read_enabled(true);
    assert_eq!(
        send(
            &app_b,
            Method::POST,
            GRID_PATH,
            &f1_token(
                "c18b-on",
                "POST",
                "invoice.grid_window",
                GRID_PATH,
                &off_body,
                "role_chief_accountant"
            )?,
            off_body
        )
        .await?
        .0,
        200
    );
    assert_eq!(receipt_and_outbox_counts(&host_b).await?, (0, 0));
    Ok(())
}

#[tokio::test]
async fn invoice_form_preview_is_read_only_and_preserves_form_session_and_document_revision()
-> Result<(), Error> {
    let mut dummy = ApiState::new(Default::default(), Default::default());
    let (dir, host_a) = sibling_host::configure(&mut dummy).await?;
    drop(dummy);
    seed_world(&host_a).await?;
    let db_path = dir.path().join("local.db");
    let (state_a, app_a) = build_app(host_a.clone(), &[DIR_VISIBLE]).await?;

    // Seed a live transient draft in standalone FormSessions (separate tab / session).
    let draft_doc = "doc_01J0000000000000000000000A";
    let draft_row = "row_01J000000000000000000000A1";
    let (reg_st, reg_ack) = send_bearer(
        &app_a,
        "/api/v1/ui/form-preview",
        json!({
            "kind": "RegisterDocument",
            "documentId": draft_doc,
            "instanceId": "tab-a",
            "schemaId": "docs.goods_receipt",
            "currency": "RUB",
            "rows": [draft_row]
        }),
    )
    .await?;
    assert_eq!(reg_st, 200, "{reg_ack}");
    let (st, draft_ack) = send_bearer(
        &app_a,
        "/api/v1/ui/form-preview",
        json!({
            "documentId": draft_doc,
            "instanceId": "tab-a",
            "schemaId": "docs.goods_receipt",
            "rowId": draft_row,
            "field": "amount",
            "clientOpId": "cmd_00000000000000000000000001",
            "value": {"minor": "34050", "currency": "RUB"}
        }),
    )
    .await?;
    assert_eq!(st, 200, "{draft_ack}");

    // Read-only preview of invoice B returns exact version and zero leaked fields.
    let preview_body =
        canonicalize_jcs_bytes(&json!({"dealUuid": DEAL_D, "invoiceId": INV_B, "revision": "5"}))?;
    let (st, preview) = send(
        &app_a,
        Method::POST,
        PREVIEW_PATH,
        &f1_token(
            "c18c-ok",
            "POST",
            "invoice.form_preview",
            PREVIEW_PATH,
            &preview_body,
            "role_chief_accountant",
        )?,
        preview_body,
    )
    .await?;
    assert_eq!(st, 200, "{preview}");
    assert_only_allowed_f1_keys(&preview["data"]);
    assert_eq!(preview["data"]["invoiceId"], INV_B);
    assert_eq!(preview["data"]["number"], "184");
    assert_eq!(preview["data"]["date"], "2026-12-16");
    assert_eq!(
        preview["data"]["totalGross"],
        json!({"minor": "250000", "currency": "RUB"})
    );
    assert_eq!(
        preview["data"]["paid"],
        json!({"minor": "0", "currency": "RUB"})
    );
    assert_eq!(
        preview["data"]["balance"],
        json!({"minor": "250000", "currency": "RUB"})
    );
    assert_eq!(preview["data"]["revision"], "5");
    assert_eq!(
        preview["data"]["allowedActions"],
        json!(["view", "open", "pdf"])
    );
    let snap = preview["data"]["snapshot"]
        .as_str()
        .ok_or("missing snapshot")?
        .to_owned();

    // Explicit field projection returns only requested fields + scope/version metadata.
    let proj_body = canonicalize_jcs_bytes(&json!({
        "dealUuid": DEAL_D,
        "invoiceId": INV_B,
        "snapshot": snap,
        "revision": "5",
        "fields": ["number", "balance"]
    }))?;
    let (st, proj) = send(
        &app_a,
        Method::POST,
        PREVIEW_PATH,
        &f1_token(
            "c18c-proj",
            "POST",
            "invoice.form_preview",
            PREVIEW_PATH,
            &proj_body,
            "role_chief_accountant",
        )?,
        proj_body,
    )
    .await?;
    assert_eq!(st, 200, "{proj}");
    assert_eq!(proj["data"]["number"], "184");
    assert_eq!(
        proj["data"]["balance"],
        json!({"minor": "250000", "currency": "RUB"})
    );
    assert!(proj["data"].get("totalGross").is_none());
    assert!(proj["data"].get("paid").is_none());

    // Reject edit/command/session injection, forbidden fields, stale revision/snapshot, and hidden targets.
    for (idx, payload, expected) in [
        (
            0,
            json!({"dealUuid": DEAL_D, "invoiceId": INV_B, "edit": {"balance": "0"}}),
            403u16,
        ),
        (
            1,
            json!({"dealUuid": DEAL_D, "invoiceId": INV_B, "command": "ledger.post"}),
            403u16,
        ),
        (
            2,
            json!({"dealUuid": DEAL_D, "invoiceId": INV_B, "formSessionId": "tab-a"}),
            403u16,
        ),
        (
            3,
            json!({"dealUuid": DEAL_D, "invoiceId": INV_B, "schemaId": "ledger.manual_memo"}),
            403u16,
        ),
        (
            4,
            json!({"dealUuid": DEAL_D, "invoiceId": INV_B, "fields": ["vaulterRef"]}),
            422u16,
        ),
        (
            5,
            json!({"dealUuid": DEAL_D, "invoiceId": INV_B, "extraCol": "x"}),
            422u16,
        ),
        (
            6,
            json!({"dealUuid": DEAL_D, "invoiceId": INV_B, "revision": "4"}),
            409u16,
        ),
        (
            7,
            json!({"dealUuid": DEAL_D, "invoiceId": INV_B, "snapshot": "v1:7:000000000000000000000000"}),
            409u16,
        ),
        (
            8,
            json!({"dealUuid": DEAL_D, "invoiceId": INV_HIDDEN}),
            404u16,
        ),
        (
            9,
            json!({"dealUuid": DEAL_D, "invoiceId": INV_FOREIGN_ORG_SAME_NO}),
            404u16,
        ),
    ] {
        let raw = canonicalize_jcs_bytes(&payload)?;
        let tok = f1_token(
            &format!("c18c-bad-{idx}"),
            "POST",
            "invoice.form_preview",
            PREVIEW_PATH,
            &raw,
            "role_chief_accountant",
        )?;
        let (st, err) = send(&app_a, Method::POST, PREVIEW_PATH, &tok, raw).await?;
        assert_eq!(st, expected, "case {idx}: {err}");
    }

    // Separate FormSession draft in tab-a is 100% untouched.
    let (st, draft_after) = send_bearer(
        &app_a,
        "/api/v1/ui/form-preview",
        json!({"kind": "ReadInstance", "documentId": draft_doc, "instanceId": "tab-a"}),
    )
    .await?;
    assert_eq!(st, 200, "{draft_after}");
    assert_eq!(draft_after["sequence"], 1);
    assert_eq!(draft_after["revision"], 0);
    assert_eq!(
        draft_after["total"],
        json!({"minor": "34050", "currency": "RUB"})
    );

    // Repeat preview on a fresh replica host_b with a new jti/session_id.
    drop(app_a);
    drop(state_a);
    drop(host_a);
    let host_b = Arc::new(SqliteLifecycleHost::open(
        db_path,
        &Zeroizing::new([7; 32]),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?);
    let (state_b, app_b) = build_app(host_b.clone(), &[DIR_VISIBLE]).await?;
    let rep_body = canonicalize_jcs_bytes(
        &json!({"dealUuid": DEAL_D, "invoiceId": INV_B, "snapshot": snap, "revision": "5"}),
    )?;
    let (st, rep) = send(
        &app_b,
        Method::POST,
        PREVIEW_PATH,
        &f1_token(
            "c18c-rep",
            "POST",
            "invoice.form_preview",
            PREVIEW_PATH,
            &rep_body,
            "role_chief_accountant",
        )?,
        rep_body.clone(),
    )
    .await?;
    assert_eq!(st, 200, "{rep}");
    assert_eq!(rep["data"], preview["data"]);

    // Verify DB draft_revision unchanged and zero command/outbox entries.
    let tx = host_b.begin_immediate_write().await?;
    let rev_db: i64 = tx.conn()?.query_row(
        "SELECT draft_revision FROM doc_header WHERE org_id=?1 AND id=?2",
        params![ORG, INV_B],
        |r| r.get(0),
    )?;
    assert_eq!(rev_db, 5);
    drop(tx);
    assert_eq!(receipt_and_outbox_counts(&host_b).await?, (0, 0));

    // Rollback (disable F1 -> 503) and recovery (re-enable -> 200).
    state_b.set_f1_delegated_read_enabled(false);
    assert_eq!(
        send(
            &app_b,
            Method::POST,
            PREVIEW_PATH,
            &f1_token(
                "c18c-off",
                "POST",
                "invoice.form_preview",
                PREVIEW_PATH,
                &rep_body,
                "role_chief_accountant"
            )?,
            rep_body.clone()
        )
        .await?
        .0,
        503
    );
    state_b.set_f1_delegated_read_enabled(true);
    let (st, recovered) = send(
        &app_b,
        Method::POST,
        PREVIEW_PATH,
        &f1_token(
            "c18c-on",
            "POST",
            "invoice.form_preview",
            PREVIEW_PATH,
            &rep_body,
            "role_chief_accountant",
        )?,
        rep_body,
    )
    .await?;
    assert_eq!(st, 200);
    assert_eq!(recovered["data"], preview["data"]);
    Ok(())
}
