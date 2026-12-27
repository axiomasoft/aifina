//! SQLite STRICT upgrade, rollback/retry, trigger guards, cross-org isolation, and Z177/Z178
//! receipt-history verification for `0020_ru_tks_receipt_history.sql`.

use super::apply_ru_tks_receipt_history_migration;
use crate::{
    adapters::{apply_data_plane_migrations, tax::transaction::Transaction},
    engines::tks::receipt_events::{
        IncomingReceiptEvent, ReceiptApplyOutcome, ReceiptSource, ReceiptStage,
        apply_confirmed_receipt_event,
    },
};
use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId};
use rusqlite::{Connection, params};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SHA_R2: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const SHA_R3: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const SHA_EV1: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_EV2: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const SHA_EV3: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
const SHA_EV4: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
const SHA_EV5: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

fn ctx_for(org_seq: u64, actor_seq: u64) -> TenantCtx {
    TenantCtx {
        org_id: OrgId::from_parts(26, 0, org_seq),
        tenant_id: TenantId::from_parts(26, 0, org_seq),
        actor_id: ActorId::from_parts(26, 0, actor_seq),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1, 0, actor_seq),
        active_role_id: "chief_accountant".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

fn seed_base_pre_0020(conn: &Connection, org_a: &TenantCtx, org_b: &TenantCtx) -> TestResult {
    conn.execute_batch("PRAGMA foreign_keys = ON; BEGIN IMMEDIATE;")?;
    apply_data_plane_migrations(conn)?;
    // Drop 0020 tables/view to simulate an existing pre-0020 database before forward upgrade.
    conn.execute_batch(
        "DROP VIEW IF EXISTS ru_tks_docflow_effective_view;
         DROP TABLE IF EXISTS ru_tks_receipt_discrepancy;
         DROP TABLE IF EXISTS ru_tks_receipt_event;",
    )?;
    conn.execute(
        "INSERT INTO tax_jurisdiction (id, parent_id, iso_code, level, name, authority_code, currency_code, valid_from, valid_to)
         VALUES ('jur_01J00000000000000000000001', NULL, 'ZZ', 'COUNTRY', 'Test', '7701', 'RUB', '2026-01-01', NULL)",
        [],
    )?;
    conn.execute(
        "INSERT INTO regc_package (id, created_at, version, channel, scope, content_schema_version, signature_meta, manifest_hash, pack_kind)
         VALUES ('pkg_01J00000000000000000000001', 1700000000000, '1.0.0', 'stable', 'tax', 1, '{}', ?1, 'STATUTORY')",
        [SHA_R2],
    )?;
    for ctx in [org_a, org_b] {
        let org = ctx.org_id.as_str();
        let tenant = ctx.tenant_id.as_str();
        conn.execute(
            "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
             VALUES(?1,?2,0,'TestOrg','ZZ','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
            params![org, tenant],
        )?;
    }
    let org = org_a.org_id.as_str();
    let tenant = org_a.tenant_id.as_str();
    conn.execute(
        "INSERT INTO tax_pack_install (id, tenant_id, org_id, pack_code, jurisdiction_id, semver, content_sha256, signature_ed25519, plugin_abi_version, status, installed_at_ms, activated_at_ms, package_id, manifest_jcs, pack_data_jcs, module_bytes, pack_bytes, trust_state_jcs)
         VALUES ('tpi_01J00000000000000000000001',?1,?2,'TESTPACK','jur_01J00000000000000000000001','1.0.0',?3,'sig',NULL,'ACTIVE',1700000000000,1700000000000,'pkg_01J00000000000000000000001','{}','{}',NULL,X'01020304','{}')",
        params![tenant, org, SHA_R2],
    )?;
    conn.execute(
        "INSERT INTO tax_regime (id, created_at, code, name_i18n, payer_kinds, experiment_until, freeze_until, compatible_with, org_id, pack_install_id, jurisdiction_id, name, tax_family, accounting_basis, deduction_mode, filing_cadence, valid_from, valid_to, recorded_at_ms, superseded_at_ms, superseded_by_id, config_json)
         VALUES ('reg_01J00000000000000000000001',1700000000000,'TESTREG','{}','[]',NULL,NULL,'[]',?1,'tpi_01J00000000000000000000001','jur_01J00000000000000000000001','Test','TURNOVER_SIMPLIFIED','CASH','NONE','MONTHLY','2026-01-01',NULL,1700000000000,NULL,NULL,'{}')",
        [org],
    )?;
    conn.execute(
        "INSERT INTO tax_filing_unit (id, tenant_id, org_id, parent_filing_unit_id, jurisdiction_id, regime_id, tax_registration_no, reporting_currency, reporting_exponent, adapter_ref, effective_from, effective_to, recorded_at_ms, superseded_at_ms, superseded_by_id, coa_profile_ref)
         VALUES ('tfu_01J00000000000000000000001',?1,?2,NULL,'jur_01J00000000000000000000001','reg_01J00000000000000000000001','7701000000','RUB',2,NULL,'2026-01-01',NULL,1700000000000,NULL,NULL,'default')",
        params![tenant, org],
    )?;
    for (snap, sha) in [
        ("tax_01J000000000000000000000R2", SHA_R2),
        ("tax_01J000000000000000000000R3", SHA_R3),
    ] {
        conn.execute(
            "INSERT INTO tax_return_snapshot (id, org_id, filing_unit_id, form_code, reporting_period, status, cel_critical_refusal_count, pack_id, pack_sha256, rule_snapshot_hash, regional_overlays_jcs, engine_version, xsd_sha256, cel_rules_sha256, knowledge_cutoff_at, input_snapshot_jcs, input_snapshot_sha256, base_snapshot_id, exported_stale_pack, pinned_pack_sha256, calc_wasm_sha256, rule_trace_sha256)
             VALUES (?1,?2,'tfu_01J00000000000000000000001','1151001','2026-12','READY_FOR_SIGN',0,'tpi_01J00000000000000000000001',?3,?3,'{}','2.0.0',?3,?3,1700000000000,'{}',?3,NULL,0,NULL,NULL,NULL)",
            params![snap, org, sha],
        )?;
    }
    for (sub, snap, sha, flow, state) in [
        (
            "tax_01J000000000000000000000S1",
            "tax_01J000000000000000000000R2",
            SHA_R2,
            "flow-legacy-s1",
            "ACCEPTED",
        ),
        (
            "tax_01J000000000000000000000S2",
            "tax_01J000000000000000000000R2",
            SHA_EV1,
            "flow-s2",
            "DELIVERED_OPERATOR",
        ),
        (
            "tax_01J000000000000000000000S3",
            "tax_01J000000000000000000000R3",
            SHA_R3,
            "flow-s3",
            "SENT",
        ),
    ] {
        conn.execute(
            "INSERT INTO ru_tax_submission_outbox (id, org_id, snapshot_id, fns_authority_code, form_knd, artifact_sha256, created_at_ms)
             VALUES (?1,?2,?3,'7701','1151001',?4,1700000000000)",
            params![sub, org, snap, sha],
        )?;
        conn.execute(
            "INSERT INTO ru_tks_docflow (id, org_id, submission_id, operator_name, operator_docflow_id, state, updated_at_ms)
             VALUES (?1,?2,?1,'ASTRAL_PLATFORM',?3,?4,1700000000000)",
            params![sub, org, flow, state],
        )?;
    }
    conn.execute_batch("COMMIT;")?;
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "compact test fixture builder for receipt history scenarios"
)]
fn event(
    org: &str,
    sub: &str,
    snap: &str,
    flow: &str,
    msg: &str,
    stage: ReceiptStage,
    sha: &str,
    reason: Option<&str>,
    occurred: i64,
) -> IncomingReceiptEvent {
    IncomingReceiptEvent {
        org_id: org.into(),
        submission_id: Some(sub.into()),
        snapshot_id: Some(snap.into()),
        fns_authority_code: Some("7701".into()),
        operator_name: "ASTRAL_PLATFORM".into(),
        operator_docflow_id: flow.into(),
        message_id: msg.into(),
        stage,
        source: ReceiptSource::OperatorPoll,
        evidence_sha256: sha.into(),
        evidence_ref: format!("vault://sha256/{sha}"),
        reason_code: reason.map(str::to_owned),
        original_attempt_key: Some("Q2-sqlite-test".into()),
        occurred_at_ms: occurred,
        recorded_at_ms: occurred + 10,
    }
}

#[tokio::test]
async fn sqlite_receipt_history_upgrade_rollback_guards_and_z177_z178() -> TestResult {
    let org_a = ctx_for(1, 10);
    let org_b = ctx_for(2, 20);
    let conn = Connection::open_in_memory()?;
    seed_base_pre_0020(&conn, &org_a, &org_b)?;

    // 1. Autocommit call is refused.
    assert!(apply_ru_tks_receipt_history_migration(&conn).is_err());

    // 2. Simulated interrupted upgrade (ROLLBACK) leaves pre-0020 state intact.
    conn.execute_batch("BEGIN IMMEDIATE;")?;
    apply_ru_tks_receipt_history_migration(&conn)?;
    conn.execute_batch("ROLLBACK;")?;
    let has_table: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_schema WHERE type='table' AND name='ru_tks_receipt_event'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(has_table, 0);

    // 3. Forward upgrade + idempotent rerun via both explicit helper and full migrate path.
    for _ in 0..2 {
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        apply_ru_tks_receipt_history_migration(&conn)?;
        conn.execute_batch("COMMIT;")?;
    }
    conn.execute_batch("BEGIN IMMEDIATE;")?;
    apply_data_plane_migrations(&conn)?;
    conn.execute_batch("COMMIT;")?;

    // Backfill created exactly 3 UNVERIFIED_LEGACY rows with schema_version=1 and NULL evidence.
    let legacy_cnt: i64 = conn.query_row(
        "SELECT COUNT(*) FROM ru_tks_receipt_event WHERE org_id=?1 AND evidence_status='UNVERIFIED_LEGACY' AND schema_version=1 AND evidence_sha256 IS NULL AND evidence_ref IS NULL AND source_kind='LEGACY_BACKFILL'",
        [org_a.org_id.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(legacy_cnt, 3);

    // Legacy raw_state='ACCEPTED' never promotes to confirmed_terminal_stage without evidence.
    let (raw_s1, conf_s1, status_s1): (String, Option<String>, String) = conn.query_row(
        "SELECT raw_state, confirmed_terminal_stage, evidence_status FROM ru_tks_docflow_effective_view WHERE org_id=?1 AND docflow_id='tax_01J000000000000000000000S1'",
        [org_a.org_id.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    assert_eq!(raw_s1, "ACCEPTED");
    assert_eq!(conf_s1, None);
    assert_eq!(status_s1, "UNVERIFIED_LEGACY");

    // 4. Direct DB constraints refuse missing reason_code, duplicate message_id, wrong snapshot/recipient, cross-org link.
    let bad_rejected = conn.execute(
        "INSERT INTO ru_tks_receipt_event (id,org_id,docflow_id,submission_id,snapshot_id,fns_authority_code,operator_name,operator_docflow_id,message_id,stage,evidence_status,schema_version,evidence_sha256,evidence_ref,source_kind,reason_code,occurred_at_ms,recorded_at_ms)
         VALUES ('tkr_01J00000000000000000000BAD',?1,'tax_01J000000000000000000000S2','tax_01J000000000000000000000S2','tax_01J000000000000000000000R2','7701','ASTRAL_PLATFORM','flow-s2','msg-no-reason','REJECTED','CONFIRMED_EVIDENCE',2,?2,'vault://sha256/bad','OPERATOR_POLL',NULL,100,110)",
        params![org_a.org_id.as_str(), SHA_EV2],
    );
    assert!(bad_rejected.is_err());

    let dup_legacy = conn.execute(
        "INSERT INTO ru_tks_receipt_event (id,org_id,docflow_id,submission_id,snapshot_id,fns_authority_code,operator_name,operator_docflow_id,message_id,stage,evidence_status,schema_version,evidence_sha256,evidence_ref,source_kind,reason_code,occurred_at_ms,recorded_at_ms)
         VALUES ('tkr_01J00000000000000000000DUP',?1,'tax_01J000000000000000000000S1','tax_01J000000000000000000000S1','tax_01J000000000000000000000R2','7701','ASTRAL_PLATFORM','flow-legacy-s1','legacy:tax_01J000000000000000000000S1','ACCEPTED','UNVERIFIED_LEGACY',1,NULL,NULL,'LEGACY_BACKFILL',NULL,100,110)",
        [org_a.org_id.as_str()],
    );
    assert!(dup_legacy.is_err());

    let cross_org = conn.execute(
        "INSERT INTO ru_tks_receipt_event (id,org_id,docflow_id,submission_id,snapshot_id,fns_authority_code,operator_name,operator_docflow_id,message_id,stage,evidence_status,schema_version,evidence_sha256,evidence_ref,source_kind,reason_code,occurred_at_ms,recorded_at_ms)
         VALUES ('tkr_01J000000000000000000000X1',?1,'tax_01J000000000000000000000S2','tax_01J000000000000000000000S2','tax_01J000000000000000000000R2','7701','ASTRAL_PLATFORM','flow-s2','msg-cross','RECEIVED_FNS','CONFIRMED_EVIDENCE',2,?2,'vault://sha256/x','OPERATOR_POLL',NULL,100,110)",
        params![org_b.org_id.as_str(), SHA_EV2],
    );
    assert!(cross_org.is_err());

    let bad_snap = conn.execute(
        "INSERT INTO ru_tks_receipt_event (id,org_id,docflow_id,submission_id,snapshot_id,fns_authority_code,operator_name,operator_docflow_id,message_id,stage,evidence_status,schema_version,evidence_sha256,evidence_ref,source_kind,reason_code,occurred_at_ms,recorded_at_ms)
         VALUES ('tkr_01J000000000000000000000SN',?1,'tax_01J000000000000000000000S2','tax_01J000000000000000000000S2','tax_01J000000000000000000000R3','7701','ASTRAL_PLATFORM','flow-s2','msg-bad-snap','RECEIVED_FNS','CONFIRMED_EVIDENCE',2,?2,'vault://sha256/sn','OPERATOR_POLL',NULL,100,110)",
        params![org_a.org_id.as_str(), SHA_EV2],
    );
    assert!(
        bad_snap
            .unwrap_err()
            .to_string()
            .contains("ERR_TKS_SUBMISSION_SNAPSHOT_MISMATCH")
    );

    let bad_rec = conn.execute(
        "INSERT INTO ru_tks_receipt_event (id,org_id,docflow_id,submission_id,snapshot_id,fns_authority_code,operator_name,operator_docflow_id,message_id,stage,evidence_status,schema_version,evidence_sha256,evidence_ref,source_kind,reason_code,occurred_at_ms,recorded_at_ms)
         VALUES ('tkr_01J000000000000000000000RC',?1,'tax_01J000000000000000000000S2','tax_01J000000000000000000000S2','tax_01J000000000000000000000R2','9999','ASTRAL_PLATFORM','flow-s2','msg-bad-rec','RECEIVED_FNS','CONFIRMED_EVIDENCE',2,?2,'vault://sha256/rc','OPERATOR_POLL',NULL,100,110)",
        params![org_a.org_id.as_str(), SHA_EV2],
    );
    assert!(
        bad_rec
            .unwrap_err()
            .to_string()
            .contains("ERR_TKS_SUBMISSION_RECIPIENT_MISMATCH")
    );

    // 5. Z177 sequence on S2/R2.
    let org = org_a.org_id.as_str();
    let seq = [
        event(
            org,
            "tax_01J000000000000000000000S2",
            "tax_01J000000000000000000000R2",
            "flow-s2",
            "m-fns",
            ReceiptStage::ReceivedFns,
            SHA_EV2,
            None,
            1_700_000_001_000,
        ),
        event(
            org,
            "tax_01J000000000000000000000S2",
            "tax_01J000000000000000000000R2",
            "flow-s2",
            "m-clar",
            ReceiptStage::ClarificationRequested,
            SHA_EV3,
            None,
            1_700_000_002_000,
        ),
        event(
            org,
            "tax_01J000000000000000000000S2",
            "tax_01J000000000000000000000R2",
            "flow-s2",
            "m-rej",
            ReceiptStage::Rejected,
            SHA_EV4,
            Some("ERR_CONTROL_SUM"),
            1_700_000_003_000,
        ),
    ];
    for e in &seq {
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        let mut store = Transaction(&conn);
        let out = apply_confirmed_receipt_event(&mut store, &org_a, e, None).await?;
        conn.execute_batch("COMMIT;")?;
        assert!(matches!(out, ReceiptApplyOutcome::Applied { .. }));
    }

    // Duplicate REJECTED -> DuplicateReplay.
    {
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        let mut store = Transaction(&conn);
        let out = apply_confirmed_receipt_event(&mut store, &org_a, &seq[2], None).await?;
        conn.execute_batch("COMMIT;")?;
        assert!(matches!(out, ReceiptApplyOutcome::DuplicateReplay { .. }));
    }
    // Stale RECEIVED_FNS -> STALE_STAGE_AFTER_TERMINAL.
    {
        let stale = event(
            org,
            "tax_01J000000000000000000000S2",
            "tax_01J000000000000000000000R2",
            "flow-s2",
            "m-stale",
            ReceiptStage::ReceivedFns,
            SHA_EV2,
            None,
            1_700_000_004_000,
        );
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        let mut store = Transaction(&conn);
        let out = apply_confirmed_receipt_event(&mut store, &org_a, &stale, None).await?;
        conn.execute_batch("COMMIT;")?;
        assert!(
            matches!(out, ReceiptApplyOutcome::DiscrepancyRecorded { kind, preserved_terminal, .. }
                if kind == "STALE_STAGE_AFTER_TERMINAL" && preserved_terminal.as_deref() == Some("REJECTED"))
        );
    }
    // Foreign org receipt -> TENANT_MISMATCH.
    {
        let foreign = event(
            org_b.org_id.as_str(),
            "tax_01J000000000000000000000S2",
            "tax_01J000000000000000000000R2",
            "flow-s2",
            "m-foreign",
            ReceiptStage::Accepted,
            SHA_EV5,
            None,
            1_700_000_005_000,
        );
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        let mut store = Transaction(&conn);
        let out = apply_confirmed_receipt_event(&mut store, &org_a, &foreign, None).await?;
        conn.execute_batch("COMMIT;")?;
        assert!(
            matches!(out, ReceiptApplyOutcome::DiscrepancyRecorded { kind, .. } if kind == "TENANT_MISMATCH")
        );
    }
    // Conflicting ACCEPTED after REJECTED -> CONFLICTING_TERMINAL (single terminal preserved).
    {
        let conflict = event(
            org,
            "tax_01J000000000000000000000S2",
            "tax_01J000000000000000000000R2",
            "flow-s2",
            "m-conflict",
            ReceiptStage::Accepted,
            SHA_EV5,
            None,
            1_700_000_006_000,
        );
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        let mut store = Transaction(&conn);
        let out = apply_confirmed_receipt_event(&mut store, &org_a, &conflict, None).await?;
        conn.execute_batch("COMMIT;")?;
        assert!(
            matches!(out, ReceiptApplyOutcome::DiscrepancyRecorded { kind, preserved_terminal, .. }
                if kind == "CONFLICTING_TERMINAL" && preserved_terminal.as_deref() == Some("REJECTED"))
        );
    }

    // 6. Z178: separate S3/R3 ACCEPTED leaves S2/R2 REJECTED intact.
    {
        let s3_acc = event(
            org,
            "tax_01J000000000000000000000S3",
            "tax_01J000000000000000000000R3",
            "flow-s3",
            "m-s3-acc",
            ReceiptStage::Accepted,
            SHA_EV5,
            None,
            1_700_000_007_000,
        );
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        let mut store = Transaction(&conn);
        let out = apply_confirmed_receipt_event(&mut store, &org_a, &s3_acc, None).await?;
        conn.execute_batch("COMMIT;")?;
        assert!(matches!(out, ReceiptApplyOutcome::Applied { .. }));
    }

    let (s2_term, s2_conf, s2_disc): (Option<String>, i64, i64) = conn.query_row(
        "SELECT confirmed_terminal_stage, confirmed_event_count, discrepancy_count FROM ru_tks_docflow_effective_view WHERE org_id=?1 AND docflow_id='tax_01J000000000000000000000S2'",
        [org],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    assert_eq!(
        (s2_term.as_deref(), s2_conf, s2_disc),
        (Some("REJECTED"), 3, 2)
    );

    let (s3_term, s3_conf): (Option<String>, i64) = conn.query_row(
        "SELECT confirmed_terminal_stage, confirmed_event_count FROM ru_tks_docflow_effective_view WHERE org_id=?1 AND docflow_id='tax_01J000000000000000000000S3'",
        [org],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!((s3_term.as_deref(), s3_conf), (Some("ACCEPTED"), 1));

    // Neighbor org sees 0 rows in events, discrepancies, and effective view.
    for table in [
        "ru_tks_receipt_event",
        "ru_tks_receipt_discrepancy",
        "ru_tks_docflow_effective_view",
    ] {
        let cnt: i64 = conn.query_row(
            &format!("SELECT COUNT(*) FROM {table} WHERE org_id=?1"),
            [org_b.org_id.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(cnt, 0, "neighbor org leaked rows in {table}");
    }
    Ok(())
}
