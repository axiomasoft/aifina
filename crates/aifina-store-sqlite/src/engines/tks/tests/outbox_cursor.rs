//! Keyset pagination, mid-scan mutation stability, and point-lookup tests for
//! `ru.tks.outbox` / `ru.tks.outbox.page` (`J23a`: Z175, Z180).

use super::query;
use crate::adapters::{apply_data_plane_migrations, tax::transaction::Transaction};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, PrefixedUlid, SessionId, TenantCtx, TenantId,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::BTreeSet;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn owner_ctx(org_seq: u64) -> TenantCtx {
    TenantCtx {
        org_id: OrgId::from_parts(26, 0, org_seq),
        tenant_id: TenantId::from_parts(26, 0, org_seq),
        actor_id: ActorId::from_parts(26, 0, 1),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1, 0, 1),
        active_role_id: "standalone_owner".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

fn setup() -> TestResult<(Connection, TenantCtx, TenantCtx)> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys = ON; BEGIN IMMEDIATE;")?;
    apply_data_plane_migrations(&conn)?;
    conn.execute_batch("COMMIT;")?;
    conn.execute(
        "INSERT INTO tax_jurisdiction (id, parent_id, iso_code, level, name, authority_code, currency_code, valid_from, valid_to)
         VALUES ('jur_01J00000000000000000000001', NULL, 'ZZ', 'COUNTRY', 'Test', '7701', 'RUB', '2026-01-01', NULL)",
        [],
    )?;
    conn.execute(
        "INSERT INTO regc_package (id, created_at, version, channel, scope, content_schema_version, signature_meta, manifest_hash, pack_kind)
         VALUES ('pkg_01J00000000000000000000001', 1700000000000, '1.0.0', 'stable', 'tax', 1, '{}', ?1, 'STATUTORY')",
        [SHA_A],
    )?;
    let org_a = owner_ctx(1);
    let org_b = owner_ctx(2);
    for (idx, ctx) in [&org_a, &org_b].into_iter().enumerate() {
        let org = ctx.org_id.as_str();
        let tenant = ctx.tenant_id.as_str();
        let pack = format!("tpi_01J0000000000000000000000{}", idx + 1);
        let reg = format!("reg_01J0000000000000000000000{}", idx + 1);
        let unit = format!("tfu_01J0000000000000000000000{}", idx + 1);
        let snap = format!("tax_01J0000000000000000000000{}", idx + 1);
        conn.execute(
            "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
             VALUES(?1,?2,0,'Org','ZZ','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
            (org, tenant),
        )?;
        conn.execute(
            "INSERT INTO tax_pack_install (id, tenant_id, org_id, pack_code, jurisdiction_id, semver, content_sha256, signature_ed25519, plugin_abi_version, status, installed_at_ms, activated_at_ms, package_id, manifest_jcs, pack_data_jcs, module_bytes, pack_bytes, trust_state_jcs)
             VALUES (?1,?2,?3,'TESTPACK','jur_01J00000000000000000000001','1.0.0',?4,'sig',NULL,'ACTIVE',1700000000000,1700000000000,'pkg_01J00000000000000000000001','{}','{}',NULL,X'01020304','{}')",
            (&pack, tenant, org, SHA_A),
        )?;
        conn.execute(
            "INSERT INTO tax_regime (id, created_at, code, name_i18n, payer_kinds, experiment_until, freeze_until, compatible_with, org_id, pack_install_id, jurisdiction_id, name, tax_family, accounting_basis, deduction_mode, filing_cadence, valid_from, valid_to, recorded_at_ms, superseded_at_ms, superseded_by_id, config_json)
             VALUES (?1,1700000000000,'TESTREG','{}','[]',NULL,NULL,'[]',?2,?3,'jur_01J00000000000000000000001','Test','TURNOVER_SIMPLIFIED','CASH','NONE','MONTHLY','2026-01-01',NULL,1700000000000,NULL,NULL,'{}')",
            (&reg, org, &pack),
        )?;
        conn.execute(
            "INSERT INTO tax_filing_unit (id, tenant_id, org_id, parent_filing_unit_id, jurisdiction_id, regime_id, tax_registration_no, reporting_currency, reporting_exponent, adapter_ref, effective_from, effective_to, recorded_at_ms, superseded_at_ms, superseded_by_id, coa_profile_ref)
             VALUES (?1,?2,?3,NULL,'jur_01J00000000000000000000001',?4,'7701000000','RUB',2,NULL,'2026-01-01',NULL,1700000000000,NULL,NULL,'default')",
            (&unit, tenant, org, &reg),
        )?;
        conn.execute(
            "INSERT INTO tax_return_snapshot (id, org_id, filing_unit_id, form_code, reporting_period, status, cel_critical_refusal_count, pack_id, pack_sha256, rule_snapshot_hash, regional_overlays_jcs, engine_version, xsd_sha256, cel_rules_sha256, knowledge_cutoff_at, input_snapshot_jcs, input_snapshot_sha256, base_snapshot_id, exported_stale_pack, pinned_pack_sha256, calc_wasm_sha256, rule_trace_sha256)
             VALUES (?1,?2,?3,'1151001','2026-12','READY_FOR_SIGN',0,?4,?5,?5,'{}','2.0.0',?5,?5,1700000000000,'{}',?5,NULL,0,NULL,NULL,NULL)",
            (&snap, org, &unit, &pack, SHA_A),
        )?;
    }
    Ok((conn, org_a, org_b))
}

#[tokio::test]
async fn outbox_page_keyset_101_items_mutation_stability_and_errors() -> TestResult {
    let (conn, org_a, org_b) = setup()?;

    // Empty queue explicitly distinguishes empty list from error.
    let empty: Value = serde_json::from_str(
        &query(
            &mut Transaction(&conn),
            &org_a,
            "ru.tks.outbox.page",
            "{}",
            0,
            "",
        )
        .await?,
    )?;
    assert_eq!(empty["items"], json!([]));
    assert_eq!(empty["hasMore"], json!(false));
    assert_eq!(empty["complete"], json!(true));
    assert_eq!(empty["nextCursor"], Value::Null);

    // Invalid limit and cursor fail loudly with 422 instead of returning an empty page.
    let bad_limit = query(
        &mut Transaction(&conn),
        &org_a,
        "ru.tks.outbox.page",
        r#"{"limit":0}"#,
        0,
        "",
    )
    .await
    .expect_err("limit 0 must fail");
    assert_eq!(bad_limit.status, 422);
    let bad_cur = query(
        &mut Transaction(&conn),
        &org_a,
        "ru.tks.outbox.page",
        r#"{"afterId":"not-a-ulid"}"#,
        0,
        "",
    )
    .await
    .expect_err("invalid cursor must fail");
    assert_eq!(bad_cur.status, 422);

    // Seed 101 submissions in Org A + 1 in Org B (Z180).
    let mut seeded_ids = Vec::with_capacity(101);
    for i in 1..=101u64 {
        let id = PrefixedUlid::from_parts("tax", 26, 1, i)?.to_string();
        let sha = format!("{i:064x}");
        conn.execute(
            "INSERT INTO ru_tax_submission_outbox (id, org_id, snapshot_id, fns_authority_code, form_knd, artifact_sha256, created_at_ms)
             VALUES (?1,?2,'tax_01J00000000000000000000001','7701','1151001',?3,?4)",
            (&id, org_a.org_id.as_str(), &sha, 1_700_000_000_000i64 + i as i64),
        )?;
        conn.execute(
            "INSERT INTO ru_tks_docflow (id, org_id, submission_id, operator_name, operator_docflow_id, state, updated_at_ms)
             VALUES (?1,?2,?1,'ASTRAL_PLATFORM',?1,'QUEUED',?3)",
            (&id, org_a.org_id.as_str(), 1_700_000_000_000i64 + i as i64),
        )?;
        seeded_ids.push(id);
    }
    let foreign_id = PrefixedUlid::from_parts("tax", 26, 9, 999)?.to_string();
    conn.execute(
        "INSERT INTO ru_tax_submission_outbox (id, org_id, snapshot_id, fns_authority_code, form_knd, artifact_sha256, created_at_ms)
         VALUES (?1,?2,'tax_01J00000000000000000000002','7702','1151001',?3,1700000000999)",
        (&foreign_id, org_b.org_id.as_str(), format!("{:064x}", 999u64)),
    )?;
    conn.execute(
        "INSERT INTO ru_tks_docflow (id, org_id, submission_id, operator_name, operator_docflow_id, state, updated_at_ms)
         VALUES (?1,?2,?1,'ASTRAL_PLATFORM',?1,'QUEUED',1700000000999)",
        (&foreign_id, org_b.org_id.as_str()),
    )?;

    // Backward-compatible legacy array matches all 101 org A items.
    let legacy: Vec<Value> = serde_json::from_str(
        &query(
            &mut Transaction(&conn),
            &org_a,
            "ru.tks.outbox",
            "{}",
            0,
            "",
        )
        .await?,
    )?;
    assert_eq!(legacy.len(), 101);

    // Page 1 returns 100 items with hasMore = true and nextCursor = item 100.
    let p1: Value = serde_json::from_str(
        &query(
            &mut Transaction(&conn),
            &org_a,
            "ru.tks.outbox.page",
            r#"{"limit":100}"#,
            0,
            "",
        )
        .await?,
    )?;
    let p1_items = p1["items"].as_array().ok_or("items array")?;
    assert_eq!(p1_items.len(), 100);
    assert_eq!(p1["hasMore"], json!(true));
    assert_eq!(p1["complete"], json!(false));
    let cursor = p1["nextCursor"].as_str().ok_or("nextCursor")?;
    assert_eq!(cursor, seeded_ids[99]);

    // Mutate item #1 between pages — keyset cursor must STILL return item #101 with zero loss.
    conn.execute(
        "UPDATE ru_tks_docflow SET state='SENT' WHERE org_id=?1 AND id=?2",
        (org_a.org_id.as_str(), &seeded_ids[0]),
    )?;
    let p2: Value = serde_json::from_str(
        &query(
            &mut Transaction(&conn),
            &org_a,
            "ru.tks.outbox.page",
            &json!({"limit": 100, "afterId": cursor}).to_string(),
            0,
            "",
        )
        .await?,
    )?;
    let p2_items = p2["items"].as_array().ok_or("items array")?;
    assert_eq!(p2_items.len(), 1);
    assert_eq!(p2["hasMore"], json!(false));
    assert_eq!(p2["complete"], json!(true));
    assert_eq!(p2["nextCursor"], Value::Null);
    assert_eq!(p2_items[0]["id"], json!(seeded_ids[100]));

    // 101 unique IDs across page 1 + page 2.
    let mut seen = BTreeSet::new();
    for item in p1_items.iter().chain(p2_items.iter()) {
        assert!(seen.insert(item["id"].as_str().ok_or("id")?.to_owned()));
    }
    assert_eq!(seen.len(), 101);
    assert!(!seen.contains(&foreign_id));

    // Direct point lookup of #101 (Z175/Z180) works without scanning; foreign ID is invisible.
    let point: Value = serde_json::from_str(
        &query(
            &mut Transaction(&conn),
            &org_a,
            "ru.tks.outbox.page",
            &json!({"submissionId": seeded_ids[100]}).to_string(),
            0,
            "",
        )
        .await?,
    )?;
    assert_eq!(point["items"].as_array().map(Vec::len), Some(1));
    assert_eq!(point["items"][0]["id"], json!(seeded_ids[100]));
    assert_eq!(point["complete"], json!(true));

    let foreign_lookup: Value = serde_json::from_str(
        &query(
            &mut Transaction(&conn),
            &org_a,
            "ru.tks.outbox.page",
            &json!({"submissionId": foreign_id}).to_string(),
            0,
            "",
        )
        .await?,
    )?;
    assert_eq!(foreign_lookup["items"], json!([]));
    Ok(())
}
