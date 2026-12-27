//! Integration tests for F1 v1 deal invoice list (`C17a`, `Z261`–`Z263`)
//! and single deal-linked invoice read (`C17b`, `Z261`, `Z262`).
#[path = "../../aifina-bridges/tests/support/launch.rs"]
mod launch;
#[path = "support/sibling_host.rs"]
mod sibling_host;

use aifina_api::{ApiState, DelegatedReadGrant, build_canonical_openapi_jcs, build_router};
use aifina_authz::{PersonaId, SodGovernanceMode, UserRoleAssignment};
use aifina_bridges::sibling::{DELEGATED_READ_PROFILE_V1, Placement, body_sha256_hex, deal};
use aifina_core::{ActorId, OrgId, PrefixedUlid, TenantCtx};
use aifina_store_sqlite::{
    adapters::tax as sqlite_tax,
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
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
const DEAL_D2: &str = "01963a80-7c10-7000-8000-0000000000d2";
const DEAL_EMPTY: &str = "01963a80-7c10-7000-8000-0000000000e0";
const DEAL_UNLINKED: &str = "01963a80-7c10-7000-8000-0000000000f0";
const DEAL_FOREIGN: &str = "01963a80-7c10-7000-8000-0000000000db";

const INV_A: &str = "doc_00000000000000000000000183";
const INV_B: &str = "doc_00000000000000000000000184";
const INV_HIDDEN: &str = "doc_00000000000000000000000185";
const INV_OTHER_DEAL: &str = "doc_00000000000000000000000186";
const INV_FOREIGN_ORG_SAME_NO: &str = "doc_00000000000000000000000187";
const INV_MISSING: &str = "doc_00000000000000000000999999";

const ALLOWED_F1_DATA_KEYS: &[&str] = &[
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

fn list_path(deal: &str) -> String {
    format!("/api/v1/seams/sibling/deals/{deal}/invoices")
}

fn detail_path(deal: &str, inv: &str) -> String {
    format!("/api/v1/seams/sibling/deals/{deal}/invoices/{inv}")
}

fn assert_only_allowed_f1_keys(value: &Value) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                assert!(
                    ALLOWED_F1_DATA_KEYS.contains(&k.as_str()),
                    "unexpected F1 data key: {k}"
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

fn f1_get_token(jti: &str, operation: &str, target: &str, role: &str) -> Result<String, Error> {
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

fn legacy_token(jti: &str, role: &str) -> Result<String, Error> {
    let mut c = claims(jti, NOW);
    c["active_role_id"] = json!(role);
    c["sibling_policy_epoch"] = json!(4);
    c["aifina_policy_epoch"] = json!(7);
    sign("f1-k1", 7, &c)
}

fn grant_for(actor: &ActorId, role: &str) -> DelegatedReadGrant {
    DelegatedReadGrant {
        account_id: "01963a80-7c10-7000-8000-112233445566".into(),
        company_id: "01963a80-7c10-7000-8000-aabbccddeeff".into(),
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

async fn configure_replica(
    host: Arc<SqliteLifecycleHost>,
    dirs: Vec<&str>,
) -> Result<(Arc<ApiState>, Router), Error> {
    let mut state = ApiState::new(Default::default(), Default::default());
    let mut placements: Vec<Placement> =
        serde_json::from_str(include_str!("fixtures/sibling/placements.json"))?;
    let actor = ActorId::parse(USER)?;
    for (role, persona) in [("role_owner", "owner"), ("role_org_admin", "org_admin")] {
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
    state.set_policy_epoch(&OrgId::parse(ORG)?, 7);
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
            dirs.into_iter().map(str::to_owned).collect(),
        );
        Ok(())
    })?;
    let org_id = OrgId::parse(ORG)?;
    for (id, role_id) in [
        ("grant-acct", "builtin.chief_accountant"),
        ("grant-owner", "builtin.owner"),
        ("grant-admin", "builtin.org_admin"),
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
                grant_reason: "c17-test".into(),
            },
            SodGovernanceMode::SoloFasttrack,
        )?;
    }
    for role in ["role_chief_accountant", "role_owner", "role_org_admin"] {
        state.upsert_delegated_read_grant(grant_for(&actor, role));
    }
    let _ = PersonaId::OrgAdmin;
    state.set_f1_delegated_read_enabled(true);
    let state = Arc::new(state);
    let app = build_router(state.clone());
    Ok((state, app))
}

async fn send(app: &Router, target: &str, token: &str) -> Result<(u16, Value), Error> {
    let req = Request::builder()
        .method(Method::GET)
        .uri(target)
        .header("X-Axioma-Sibling-Token", token)
        .header("Accept", "application/json")
        .body(Body::empty())?;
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
            if status == "DRAFT" { None } else { Some(number) },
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
            params![party_id.as_str(), ORG, now_ms],
        )?;
        db.execute(
            "INSERT INTO cat_contract(id,org_id,created_at,party_id,contract_number,contract_date,currency,is_active,contract_kind,fx_clause_mode,fx_spread_bps)
             VALUES(?1,?2,?3,?4,'C-183','2026-12-01','RUB',1,'CUSTOMER','NONE',0)",
            params![contract_id.as_str(), ORG, now_ms, party_id.as_str()],
        )?;
        for (acc, ver, code) in [
            (acc_d.as_str(), av_d.as_str(), "62.01"),
            (acc_c.as_str(), av_c.as_str(), "62.02"),
        ] {
            db.execute(
                "INSERT INTO fin_account(id,org_id,created_at,code,kind,currency,opened_on,book_scope)
                 VALUES(?1,?2,?3,?4,'active_passive','RUB','2026-01-01','SHARED')",
                params![acc, ORG, now_ms, code],
            )?;
            db.execute(
                "INSERT INTO fin_account_version(id,org_id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at,is_pre_tax_profit)
                 VALUES(?1,?2,?3,?4,?5,'balance','active_passive',1,'{}','/','2026-01-01',?3,0)",
                params![ver, ORG, now_ms, acc, code],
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
            params![pg_id.as_str(), ORG, now_ms, entry_id.as_str(), date, snapshot_json],
        )?;
        db.execute(
            "INSERT INTO fin_journal_entry(id,org_id,created_at,seal_entry_id,posting_group_id,book_code,sequence,occurred_on,economic_date,doc_signed_on,posting_period,posted_at,description,entry_kind,is_red_storno,is_sensitive_entry,posted_by,functional_currency,recon_bridge_code,request_hash,group_count,exact_emissions)
             VALUES(?1,?2,?3,?1,?4,'RSBU',1,?5,?5,?5,'2026-12',?3,'seed clearing','regular',0,0,'usr_01','RUB','IDENTICAL',?6,1,'[\"RSBU\"]')",
            params![entry_id.as_str(), ORG, now_ms, pg_id.as_str(), date, &zero_slice],
        )?;
        for (no, lid, side, av) in [
            (1i64, line_1.as_str(), "debit", av_d.as_str()),
            (2i64, line_2.as_str(), "credit", av_c.as_str()),
        ] {
            db.execute(
                "INSERT INTO fin_journal_line(id,org_id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,is_red_storno,is_sensitive_entry,nu_amount_minor,recon_bridge_code,analytic_slice_blake3)
                 VALUES(?1,?2,?3,?4,'RSBU',?5,?6,?7,?8,'RUB',?8,0,0,0,0,'IDENTICAL',?9)",
                params![lid, ORG, now_ms, entry_id.as_str(), no, side, av, paid, &zero_slice],
            )?;
        }
        db.execute(
            "INSERT INTO fin_journal_corr_pair(id,org_id,entry_id,book_code,debit_line_no,credit_line_no,debit_account_ver_id,credit_account_ver_id,base_amount_minor,nu_amount_minor,is_sensitive_entry)
             VALUES(?1,?2,?3,'RSBU',1,2,?4,?5,?6,0,0)",
            params![pair_id.as_str(), ORG, entry_id.as_str(), av_d.as_str(), av_c.as_str(), paid],
        )?;
        db.execute(
            "INSERT INTO fin_entry_seal(org_id,entry_id,sealed_at,sealed_by) VALUES(?1,?2,?3,'usr_01')",
            params![ORG, entry_id.as_str(), now_ms],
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
                    ORG,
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
            params![batch_id.as_str(), ORG, entry_id.as_str(), now_ms],
        )?;
        for (no, lid, oid, role) in [
            (1, leg_1.as_str(), oit_inv.as_str(), "DEBIT_OBLIGATION"),
            (2, leg_2.as_str(), oit_adv.as_str(), "CREDIT_SETTLEMENT"),
        ] {
            db.execute(
                "INSERT INTO fin_settlement_leg(id,org_id,batch_id,leg_no,open_item_id,leg_role,delta_amount_minor,delta_bu_base_minor,delta_nu_base_minor,delta_vat_minor,created_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?7,?7,0,?8)",
                params![lid, ORG, batch_id.as_str(), no, oid, role, -paid, now_ms],
            )?;
        }
    }
    if with_pdf {
        let man_id = PrefixedUlid::generate("man")?;
        let art_id = PrefixedUlid::generate("art")?;
        db.execute(
            "INSERT INTO doc_archive_manifest(org_id,id,document_id,retention_rule,retain_until,manifest_jcs,manifest_blake3)
             VALUES(?1,?2,?3,'TAX_5Y',NULL,'{}',?4)",
            params![ORG, man_id.as_str(), doc_id, vec![0u8; 32]],
        )?;
        db.execute(
            "INSERT INTO doc_archive_artifact(org_id,id,manifest_id,blob_ref,filename,artifact_sha256)
             VALUES(?1,?2,?3,'vault://secret/must-not-leak','invoice_184.pdf',?4)",
            params![ORG, art_id.as_str(), man_id.as_str(), vec![1u8; 32]],
        )?;
    }
    Ok(())
}

async fn seed_deals(host: &SqliteLifecycleHost) -> Result<(), Error> {
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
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
    // Link DEAL_D2 and DEAL_EMPTY (DEAL_D is already linked by sibling_host::configure).
    let now_ms = NOW * 1000;
    for deal_uuid in [DEAL_D2, DEAL_EMPTY] {
        db.execute(
            "INSERT INTO ext_identity_link(id,org_id,external_system,entity_kind,external_id,internal_id,valid_from,created_at)
             VALUES(?1,?2,'EXT_DEALS','deal',?3,?4,?5,?5)",
            params![PrefixedUlid::generate("ext")?.to_string(), ORG, deal_uuid, DIR_VISIBLE, now_ms],
        )?;
    }
    // Z262 core invoices in D (org A).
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
        1,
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
        1,
        true,
    )?;
    // Hidden-direction invoice in D (org A).
    insert_invoice(
        db,
        ORG,
        DEAL_D,
        INV_HIDDEN,
        "185",
        "2026-12-17",
        DIR_HIDDEN,
        "POSTED",
        99_900,
        18_000,
        0,
        1,
        false,
    )?;
    // Another deal D2 in same org A (anti-oracle cross-deal test).
    insert_invoice(
        db,
        ORG,
        DEAL_D2,
        INV_OTHER_DEAL,
        "184-D2",
        "2026-12-18",
        DIR_VISIBLE,
        "POSTED",
        777_700,
        140_000,
        0,
        1,
        false,
    )?;
    // Exact same number #184 in firm B (ORG_B, DEAL_FOREIGN) per specs/read.md.
    insert_invoice(
        db,
        ORG_B,
        DEAL_FOREIGN,
        INV_FOREIGN_ORG_SAME_NO,
        "184",
        "2026-12-18",
        DIR_VISIBLE,
        "POSTED",
        555_500,
        100_000,
        0,
        1,
        false,
    )?;
    tx.commit()?;
    Ok(())
}

async fn seed_50_more_in_deal_d(host: &SqliteLifecycleHost) -> Result<(), Error> {
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    // INV_HIDDEN is in DIR_HIDDEN and already excluded for DIR_VISIBLE callers,
    // so INV_A + INV_B + 50 added rows = 52 visible rows.
    for n in 190..240 {
        let doc_id = format!("doc_{n:026}");
        let status = if n == 239 { "DRAFT" } else { "POSTED" };
        insert_invoice(
            db,
            ORG,
            DEAL_D,
            &doc_id,
            &format!("{n}"),
            "2026-12-19",
            DIR_VISIBLE,
            status,
            10_000,
            1_803,
            0,
            0,
            false,
        )?;
    }
    tx.commit()?;
    Ok(())
}

fn open_replica_host(path: &std::path::Path) -> Result<Arc<SqliteLifecycleHost>, Error> {
    Ok(Arc::new(SqliteLifecycleHost::open(
        path,
        &Zeroizing::new([7; 32]),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?))
}

#[tokio::test]
async fn c17a_f1_list_pagination_versions_anti_oracle_and_legacy_parity() -> Result<(), Error> {
    let dir = tempfile::TempDir::new()?;
    let mut tmp_state = ApiState::new(Default::default(), Default::default());
    let (legacy_dir, host_a) = sibling_host::configure(&mut tmp_state).await?;
    // Copy path from configured host so Replica B shares the same persistent file.
    let db_path = host_a.db_path().to_path_buf();
    let _ = dir;
    drop(tmp_state);
    seed_deals(&host_a).await?;

    let (state_a, app_a) = configure_replica(host_a.clone(), vec![DIR_VISIBLE]).await?;

    // 1. Legacy profile preserves exact old format and rejects F1-only params.
    let lpath = list_path(DEAL_D);
    let (status, legacy) = send(
        &app_a,
        &lpath,
        &legacy_token("c17a-legacy-1", "role_chief_accountant")?,
    )
    .await?;
    assert_eq!(status, 200, "{legacy}");
    let legacy_row = &legacy["data"]["invoices"][0];
    assert!(legacy_row.get("vaulterRef").is_some());
    assert!(legacy_row.get("vat").is_some());
    assert!(legacy_row.get("balance").is_none());
    assert!(legacy_row.get("date").is_none());
    assert!(legacy["data"].get("snapshot").is_none());
    assert_eq!(
        send(
            &app_a,
            &format!("{lpath}?limit=10"),
            &legacy_token("c17a-legacy-lim", "role_chief_accountant")?
        )
        .await?
        .0,
        422
    );

    // 2. Z261: Owner without doc.primary.read gets 403 contact hint and ZERO sums.
    let (status, owner_err) = send(
        &app_a,
        &lpath,
        &f1_get_token(
            "c17a-owner-denied",
            "deals.invoices.list",
            &lpath,
            "role_owner",
        )?,
    )
    .await?;
    assert_eq!(status, 403, "{owner_err}");
    let owner_txt = owner_err.to_string();
    assert!(
        owner_err["hint"]
            .as_str()
            .is_some_and(|h| h.contains("doc.primary.read"))
    );
    for secret_sum in ["1000000", "700000", "300000", "250000", "184", "183"] {
        assert!(
            !owner_txt.contains(secret_sum),
            "leaked {secret_sum}: {owner_txt}"
        );
    }

    // 3. Z261 + Z262: Accountant sees ONLY DIR_VISIBLE rows (A and B, NOT hidden 185).
    let (status, list_resp) = send(
        &app_a,
        &lpath,
        &f1_get_token(
            "c17a-z262-list",
            "deals.invoices.list",
            &lpath,
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!(status, 200, "{list_resp}");
    assert_only_allowed_f1_keys(&list_resp["data"]);
    let rows = list_resp["data"]["invoices"].as_array().ok_or("invoices")?;
    assert_eq!(rows.len(), 2, "hidden row must be excluded: {list_resp}");
    assert_eq!(rows[0]["invoiceId"], INV_A);
    assert_eq!(rows[0]["number"], "183");
    assert_eq!(rows[0]["date"], "2026-12-15");
    assert_eq!(rows[0]["status"], "PARTIAL");
    assert_eq!(
        rows[0]["totalGross"],
        json!({"minor": "1000000", "currency": "RUB"})
    );
    assert_eq!(
        rows[0]["paid"],
        json!({"minor": "700000", "currency": "RUB"})
    );
    assert_eq!(
        rows[0]["balance"],
        json!({"minor": "300000", "currency": "RUB"})
    );
    assert_eq!(rows[1]["invoiceId"], INV_B);
    assert_eq!(rows[1]["number"], "184");
    assert_eq!(rows[1]["date"], "2026-12-16");
    assert_eq!(rows[1]["status"], "POSTED");
    assert_eq!(
        rows[1]["totalGross"],
        json!({"minor": "250000", "currency": "RUB"})
    );
    assert_eq!(rows[1]["paid"], json!({"minor": "0", "currency": "RUB"}));
    assert_eq!(
        rows[1]["balance"],
        json!({"minor": "250000", "currency": "RUB"})
    );
    assert!(rows[1].get("vaulterRef").is_none());
    assert!(rows[1].get("sbpQrPayload").is_none());
    assert!(!list_resp.to_string().contains("vault://"));

    // Standalone Aifina parity check against primary_print::query for INV_B.
    let tx = host_a.begin_immediate_write().await?;
    let standalone_ctx = TenantCtx {
        tenant_id: aifina_core::TenantId::parse(TENANT)?,
        org_id: OrgId::parse(ORG)?,
        actor_id: ActorId::parse(USER)?,
        actor_kind: aifina_core::ActorKind::Human,
        session_id: aifina_core::SessionId::generate(),
        active_role_id: "chief_accountant".into(),
        policy_epoch: 7,
        staff_epoch: 1,
        correlation_id: aifina_core::CommandReceiptId::generate(),
        visible_direction_ids: DIR_VISIBLE.into(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let standalone = sqlite_tax::query(
        tx.conn()?,
        &standalone_ctx,
        aifina_docs::storage::PRINT,
        &json!({"id": INV_B}),
        NOW * 1000,
    )?;
    tx.commit()?;
    assert_eq!(
        rows[1]["date"],
        standalone.data["document"]["header"]["economic_date"]
    );
    assert_eq!(
        rows[1]["totalGross"],
        standalone.data["document"]["header"]["totals"]["gross"]
    );
    assert_eq!(
        rows[1]["currency"],
        standalone.data["document"]["header"]["totals"]["gross"]["currency"]
    );

    // 4. Z263: Confirmed empty linked deal vs unlinked (regular vs admin).
    let empty_path = list_path(DEAL_EMPTY);
    let (status, empty_resp) = send(
        &app_a,
        &empty_path,
        &f1_get_token(
            "c17a-empty",
            "deals.invoices.list",
            &empty_path,
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!(status, 200, "{empty_resp}");
    assert_eq!(empty_resp["data"]["invoices"], json!([]));
    assert!(empty_resp["meta"]["nextCursor"].is_null());

    let unlinked_path = list_path(DEAL_UNLINKED);
    let foreign_path = list_path(DEAL_FOREIGN);
    let (s_unlinked, e_unlinked) = send(
        &app_a,
        &unlinked_path,
        &f1_get_token(
            "c17a-unlinked-reg",
            "deals.invoices.list",
            &unlinked_path,
            "role_chief_accountant",
        )?,
    )
    .await?;
    let (s_foreign, e_foreign) = send(
        &app_a,
        &foreign_path,
        &f1_get_token(
            "c17a-foreign-reg",
            "deals.invoices.list",
            &foreign_path,
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!((s_unlinked, s_foreign), (404, 404));
    assert_eq!(e_unlinked["code"], e_foreign["code"]);
    assert_eq!(e_unlinked["detail"], e_foreign["detail"]);
    assert_eq!(e_unlinked["code"], "aifina.resource.not_found");

    // Admitted org_admin (has seams.finbridge.manage, NO doc.primary.read):
    // - unlinked deal -> distinct 404 link_missing (no sums/documents)
    // - linked deal -> 403 forbidden (SoD preserved, never exposes invoices or sums)
    let (s_admin, e_admin) = send(
        &app_a,
        &unlinked_path,
        &f1_get_token(
            "c17a-unlinked-admin",
            "deals.invoices.list",
            &unlinked_path,
            "role_org_admin",
        )?,
    )
    .await?;
    assert_eq!(s_admin, 404, "{e_admin}");
    assert_eq!(e_admin["code"], deal::LINK_MISSING_CODE);
    let (s_admin_linked, e_admin_linked) = send(
        &app_a,
        &lpath,
        &f1_get_token(
            "c17a-linked-admin",
            "deals.invoices.list",
            &lpath,
            "role_org_admin",
        )?,
    )
    .await?;
    assert_eq!(s_admin_linked, 403, "{e_admin_linked}");
    assert!(!e_admin_linked.to_string().contains("250000"));

    // 5. Z263: 50 + 2 pagination across replica restart / failover (Replica A -> fresh Replica B on same DB file).
    seed_50_more_in_deal_d(&host_a).await?;
    let (status, page1) = send(
        &app_a,
        &lpath,
        &f1_get_token(
            "c17a-p1",
            "deals.invoices.list",
            &lpath,
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!(status, 200, "{page1}");
    let p1_rows = page1["data"]["invoices"].as_array().ok_or("p1 rows")?;
    assert_eq!(p1_rows.len(), 50);
    let snap1 = page1["data"]["snapshot"]
        .as_str()
        .ok_or("snapshot")?
        .to_owned();
    let cursor = page1["meta"]["nextCursor"]
        .as_str()
        .ok_or("nextCursor")?
        .to_owned();

    // Release Replica A's exclusive DB lock and start a completely fresh Replica B (0 in-memory cursor state).
    drop(app_a);
    drop(state_a);
    drop(host_a);
    let host_b = open_replica_host(&db_path)?;
    let (state_b, app_b) = configure_replica(host_b.clone(), vec![DIR_VISIBLE]).await?;

    let p2_target = format!("{lpath}?cursor={cursor}");
    let (status, page2) = send(
        &app_b,
        &p2_target,
        &f1_get_token(
            "c17a-p2",
            "deals.invoices.list",
            &p2_target,
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!(status, 200, "{page2}");
    let p2_rows = page2["data"]["invoices"].as_array().ok_or("p2 rows")?;
    assert_eq!(p2_rows.len(), 2);
    assert_eq!(page2["data"]["snapshot"], snap1);
    assert!(page2["meta"]["nextCursor"].is_null());

    let mut seen: BTreeSet<String> = BTreeSet::new();
    for row in p1_rows.iter().chain(p2_rows.iter()) {
        assert!(seen.insert(row["invoiceId"].as_str().ok_or("id")?.to_owned()));
    }
    assert_eq!(seen.len(), 52);

    // Repeat cursor with fresh jti returns same 2 rows deterministically.
    let (status, page2_rep) = send(
        &app_b,
        &p2_target,
        &f1_get_token(
            "c17a-p2-repeat",
            "deals.invoices.list",
            &p2_target,
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!(status, 200, "{page2_rep}");
    assert_eq!(page2_rep["data"]["invoices"], page2["data"]["invoices"]);

    // Tampered cursor -> 422.
    let bad_target = format!("{lpath}?cursor=tampered_not_valid");
    assert_eq!(
        send(
            &app_b,
            &bad_target,
            &f1_get_token(
                "c17a-bad-cur",
                "deals.invoices.list",
                &bad_target,
                "role_chief_accountant"
            )?
        )
        .await?
        .0,
        422
    );

    // Changed limit with same cursor -> 409 snapshot_stale.
    let lim_target = format!("{lpath}?cursor={cursor}&limit=10");
    let (s_lim, e_lim) = send(
        &app_b,
        &lim_target,
        &f1_get_token(
            "c17a-lim-cur",
            "deals.invoices.list",
            &lim_target,
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!(s_lim, 409, "{e_lim}");
    assert_eq!(e_lim["code"], deal::SNAPSHOT_STALE_CODE);

    // Cursor reused on another deal -> 409 snapshot_stale.
    let wrong_deal_target = format!("{empty_path}?cursor={cursor}");
    let (s_wd, e_wd) = send(
        &app_b,
        &wrong_deal_target,
        &f1_get_token(
            "c17a-wrong-deal-cur",
            "deals.invoices.list",
            &wrong_deal_target,
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!(s_wd, 409, "{e_wd}");
    assert_eq!(e_wd["code"], deal::SNAPSHOT_STALE_CODE);

    // Mid-snapshot draft revision change -> old cursor fails 409; fresh snapshot reads all 52 cleanly.
    let draft_doc = format!("doc_{:026}", 239);
    let tx = host_b.begin_immediate_write().await?;
    tx.conn()?.execute(
        "UPDATE doc_header SET draft_revision = draft_revision + 1 WHERE org_id=?1 AND id=?2",
        params![ORG, draft_doc],
    )?;
    tx.commit()?;
    let (s_stale, e_stale) = send(
        &app_b,
        &p2_target,
        &f1_get_token(
            "c17a-rev-stale",
            "deals.invoices.list",
            &p2_target,
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!(s_stale, 409, "{e_stale}");
    assert_eq!(e_stale["code"], deal::SNAPSHOT_STALE_CODE);

    let (status, fresh1) = send(
        &app_b,
        &lpath,
        &f1_get_token(
            "c17a-fresh-1",
            "deals.invoices.list",
            &lpath,
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!(status, 200, "{fresh1}");
    assert_ne!(fresh1["data"]["snapshot"], snap1);
    let fresh_cur = fresh1["meta"]["nextCursor"]
        .as_str()
        .ok_or("fresh cursor")?;
    let fresh2_target = format!("{lpath}?cursor={fresh_cur}");
    let (status, fresh2) = send(
        &app_b,
        &fresh2_target,
        &f1_get_token(
            "c17a-fresh-2",
            "deals.invoices.list",
            &fresh2_target,
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!(status, 200, "{fresh2}");
    let mut fresh_seen = BTreeSet::new();
    for row in fresh1["data"]["invoices"]
        .as_array()
        .ok_or("f1")?
        .iter()
        .chain(fresh2["data"]["invoices"].as_array().ok_or("f2")?.iter())
    {
        assert!(fresh_seen.insert(row["invoiceId"].as_str().ok_or("id")?.to_owned()));
    }
    assert_eq!(fresh_seen.len(), 52);

    // 6. Rollback: disabling F1 returns 503 while legacy keeps working with links preserved.
    state_b.set_f1_delegated_read_enabled(false);
    assert_eq!(
        send(
            &app_b,
            &lpath,
            &f1_get_token(
                "c17a-rollback-off",
                "deals.invoices.list",
                &lpath,
                "role_chief_accountant"
            )?
        )
        .await?
        .0,
        503
    );
    assert_eq!(
        send(
            &app_b,
            &lpath,
            &legacy_token("c17a-rollback-legacy", "role_chief_accountant")?
        )
        .await?
        .0,
        200
    );
    state_b.set_f1_delegated_read_enabled(true);
    assert_eq!(
        send(
            &app_b,
            &lpath,
            &f1_get_token(
                "c17a-rollback-on",
                "deals.invoices.list",
                &lpath,
                "role_chief_accountant"
            )?
        )
        .await?
        .0,
        200
    );

    // Zero accounting mutations across the entire run.
    let tx = host_b.begin_immediate_write().await?;
    let (receipts, outbox): (i64, i64) = tx.conn()?.query_row(
        "SELECT (SELECT COUNT(*) FROM cmd_receipt), (SELECT COUNT(*) FROM sys_outbox)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    tx.commit()?;
    assert_eq!((receipts, outbox), (0, 0));
    drop(legacy_dir);
    Ok(())
}

#[tokio::test]
async fn c17b_single_invoice_detail_anti_oracle_version_check_and_rollback() -> Result<(), Error> {
    // OpenAPI registers GET /deals/{dealUuid}/invoices/{invoiceId}.
    let spec: Value = serde_json::from_str(&build_canonical_openapi_jcs())?;
    let get_op =
        &spec["paths"]["/api/v1/seams/sibling/deals/{dealUuid}/invoices/{invoiceId}"]["get"];
    assert_eq!(get_op["operationId"], "sibling_get_deal_invoice");
    assert_eq!(get_op["security"], json!([{"siblingToken": []}]));

    let mut tmp_state = ApiState::new(Default::default(), Default::default());
    let (_dir, host) = sibling_host::configure(&mut tmp_state).await?;
    drop(tmp_state);
    seed_deals(&host).await?;
    let (state, app) = configure_replica(host.clone(), vec![DIR_VISIBLE]).await?;

    // 1. Legacy token rejected on F1-only detail seam.
    let b_path = detail_path(DEAL_D, INV_B);
    assert_eq!(
        send(
            &app,
            &b_path,
            &legacy_token("c17b-legacy-denied", "role_chief_accountant")?
        )
        .await?
        .0,
        403
    );

    // 2. Z261: Owner without doc.primary.read gets 403 with contact hint and NO sums.
    let (s_owner, e_owner) = send(
        &app,
        &b_path,
        &f1_get_token(
            "c17b-owner-denied",
            "deals.invoices.get",
            &b_path,
            "role_owner",
        )?,
    )
    .await?;
    assert_eq!(s_owner, 403, "{e_owner}");
    assert!(!e_owner.to_string().contains("250000"));
    assert!(
        e_owner["hint"]
            .as_str()
            .is_some_and(|h| h.contains("doc.primary.read"))
    );

    // 3. Z262: Allowed invoice B opens with exact balance 250000, date 2026-12-16, and read-only actions.
    let (status, b_resp) = send(
        &app,
        &b_path,
        &f1_get_token(
            "c17b-b-ok",
            "deals.invoices.get",
            &b_path,
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!(status, 200, "{b_resp}");
    assert_only_allowed_f1_keys(&b_resp["data"]);
    assert_eq!(b_resp["data"]["dealUuid"], DEAL_D);
    assert_eq!(b_resp["data"]["invoiceId"], INV_B);
    assert_eq!(b_resp["data"]["number"], "184");
    assert_eq!(b_resp["data"]["date"], "2026-12-16");
    assert_eq!(b_resp["data"]["status"], "POSTED");
    assert_eq!(b_resp["data"]["currency"], "RUB");
    assert_eq!(
        b_resp["data"]["totalGross"],
        json!({"minor": "250000", "currency": "RUB"})
    );
    assert_eq!(
        b_resp["data"]["paid"],
        json!({"minor": "0", "currency": "RUB"})
    );
    assert_eq!(
        b_resp["data"]["balance"],
        json!({"minor": "250000", "currency": "RUB"})
    );
    assert_eq!(b_resp["data"]["revision"], "1");
    assert_eq!(b_resp["data"]["version"], "v1");
    assert_eq!(
        b_resp["data"]["allowedActions"],
        json!(["view", "open", "pdf"])
    );
    assert!(!b_resp.to_string().contains("vault://"));
    let snap = b_resp["data"]["snapshot"].as_str().ok_or("snapshot")?;

    // Exact revision & snapshot match succeeds; stale revision or snapshot returns 409.
    let ok_ver = format!("{b_path}?revision=1&snapshot={snap}");
    assert_eq!(
        send(
            &app,
            &ok_ver,
            &f1_get_token(
                "c17b-ver-ok",
                "deals.invoices.get",
                &ok_ver,
                "role_chief_accountant"
            )?
        )
        .await?
        .0,
        200
    );
    let stale_rev = format!("{b_path}?revision=0");
    let (s_sr, e_sr) = send(
        &app,
        &stale_rev,
        &f1_get_token(
            "c17b-stale-rev",
            "deals.invoices.get",
            &stale_rev,
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!(s_sr, 409, "{e_sr}");
    assert_eq!(e_sr["code"], deal::SNAPSHOT_STALE_CODE);
    let stale_snap = format!("{b_path}?snapshot=v1:7:000000000000000000000000");
    let (s_ss, e_ss) = send(
        &app,
        &stale_snap,
        &f1_get_token(
            "c17b-stale-snap",
            "deals.invoices.get",
            &stale_snap,
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!(s_ss, 409, "{e_ss}");
    assert_eq!(e_ss["code"], deal::SNAPSHOT_STALE_CODE);

    // Unknown query param -> 422.
    let bad_q = format!("{b_path}?extra=1");
    assert_eq!(
        send(
            &app,
            &bad_q,
            &f1_get_token(
                "c17b-bad-q",
                "deals.invoices.get",
                &bad_q,
                "role_chief_accountant"
            )?
        )
        .await?
        .0,
        422
    );

    // Invoice A returns balance 300000, status PARTIAL, and no pdf action.
    let a_path = detail_path(DEAL_D, INV_A);
    let (status, a_resp) = send(
        &app,
        &a_path,
        &f1_get_token(
            "c17b-a-ok",
            "deals.invoices.get",
            &a_path,
            "role_chief_accountant",
        )?,
    )
    .await?;
    assert_eq!(status, 200, "{a_resp}");
    assert_eq!(
        a_resp["data"]["balance"],
        json!({"minor": "300000", "currency": "RUB"})
    );
    assert_eq!(
        a_resp["data"]["paid"],
        json!({"minor": "700000", "currency": "RUB"})
    );
    assert_eq!(a_resp["data"]["status"], "PARTIAL");
    assert_eq!(a_resp["data"]["allowedActions"], json!(["view", "open"]));

    // 4. Z261 anti-oracle: missing, wrong-deal (same org), same-#184 foreign org, hidden direction, foreign deal, malformed ID are identical 404.
    let cases = [
        ("c17b-missing", detail_path(DEAL_D, INV_MISSING)),
        ("c17b-wrong-deal", detail_path(DEAL_D, INV_OTHER_DEAL)),
        (
            "c17b-foreign-org-184",
            detail_path(DEAL_D, INV_FOREIGN_ORG_SAME_NO),
        ),
        ("c17b-hidden-dir", detail_path(DEAL_D, INV_HIDDEN)),
        ("c17b-foreign-deal", detail_path(DEAL_FOREIGN, INV_B)),
        ("c17b-malformed", detail_path(DEAL_D, "not-a-doc-id")),
    ];
    let mut baseline: Option<(String, String, String)> = None;
    for (jti, target) in cases {
        let (st, err) = send(
            &app,
            &target,
            &f1_get_token(jti, "deals.invoices.get", &target, "role_chief_accountant")?,
        )
        .await?;
        assert_eq!(st, 404, "{jti}: {err}");
        let sig = (
            err["code"].as_str().unwrap_or_default().to_owned(),
            err["title"].as_str().unwrap_or_default().to_owned(),
            err["detail"].as_str().unwrap_or_default().to_owned(),
        );
        if let Some(ref b) = baseline {
            assert_eq!(&sig, b, "oracle divergence on {jti}");
        } else {
            baseline = Some(sig);
        }
    }

    // 5. Restoring hidden direction allows fresh read of INV_HIDDEN.
    state.authz.with_lock(|s| {
        s.direction_scopes.insert(
            (ORG.into(), USER.into()),
            vec![DIR_VISIBLE.into(), DIR_HIDDEN.into()],
        );
        Ok(())
    })?;
    let h_path = detail_path(DEAL_D, INV_HIDDEN);
    assert_eq!(
        send(
            &app,
            &h_path,
            &f1_get_token(
                "c17b-hidden-restored",
                "deals.invoices.get",
                &h_path,
                "role_chief_accountant"
            )?
        )
        .await?
        .0,
        200
    );

    // 6. Rollback: disabling F1 returns 503 while legacy list stays 200 and links stay intact.
    state.set_f1_delegated_read_enabled(false);
    assert_eq!(
        send(
            &app,
            &b_path,
            &f1_get_token(
                "c17b-rollback-off",
                "deals.invoices.get",
                &b_path,
                "role_chief_accountant"
            )?
        )
        .await?
        .0,
        503
    );
    assert_eq!(
        send(
            &app,
            &list_path(DEAL_D),
            &legacy_token("c17b-rollback-legacy", "role_chief_accountant")?
        )
        .await?
        .0,
        200
    );
    state.set_f1_delegated_read_enabled(true);
    assert_eq!(
        send(
            &app,
            &b_path,
            &f1_get_token(
                "c17b-rollback-on",
                "deals.invoices.get",
                &b_path,
                "role_chief_accountant"
            )?
        )
        .await?
        .0,
        200
    );

    // Zero accounting commands/effects.
    let tx = host.begin_immediate_write().await?;
    let (receipts, outbox): (i64, i64) = tx.conn()?.query_row(
        "SELECT (SELECT COUNT(*) FROM cmd_receipt), (SELECT COUNT(*) FROM sys_outbox)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    tx.commit()?;
    assert_eq!((receipts, outbox), (0, 0));
    Ok(())
}
