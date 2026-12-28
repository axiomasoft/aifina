//! Real SQLite STRICT tests for `apply_confirmed_receipt_event` (`J25d`: Z176/Z177/Z178/Z182).

use super::{
    CursorAdvance, IncomingReceiptEvent, ReceiptApplyOutcome, ReceiptSource, ReceiptStage,
    apply_confirmed_receipt_event,
};
use crate::adapters::{apply_data_plane_migrations, tax::transaction::Transaction};
use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId};
use rusqlite::Connection;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const SHA_C: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
const SHA_D: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
const SHA_E: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

fn ctx_for(org_seq: u64, role: &str, actor_seq: u64) -> TenantCtx {
    TenantCtx {
        org_id: OrgId::from_parts(26, 0, org_seq),
        tenant_id: TenantId::from_parts(26, 0, org_seq),
        actor_id: ActorId::from_parts(26, 0, actor_seq),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1, 0, actor_seq),
        active_role_id: role.into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

fn setup_sqlite() -> TestResult<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys = ON; BEGIN IMMEDIATE;")?;
    apply_data_plane_migrations(&conn)?;
    let ddl_0020 = aifina_schema_gen::ru_tks_receipt_history_tables::upgrade_sql(false)?;
    conn.execute_batch(&ddl_0020)?;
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
    Ok(conn)
}

fn seed_org_and_submissions(conn: &Connection, ctx: &TenantCtx) -> TestResult {
    let org = ctx.org_id.as_str();
    let tenant = ctx.tenant_id.as_str();
    conn.execute(
        "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
         VALUES(?1,?2,0,'TestOrg','ZZ','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
        (org, tenant),
    )?;
    conn.execute(
        "INSERT INTO tax_pack_install (id, tenant_id, org_id, pack_code, jurisdiction_id, semver, content_sha256, signature_ed25519, plugin_abi_version, status, installed_at_ms, activated_at_ms, package_id, manifest_jcs, pack_data_jcs, module_bytes, pack_bytes, trust_state_jcs)
         VALUES ('tpi_01J00000000000000000000001',?1,?2,'TESTPACK','jur_01J00000000000000000000001','1.0.0',?3,'sig',NULL,'ACTIVE',1700000000000,1700000000000,'pkg_01J00000000000000000000001','{}','{}',NULL,X'01020304','{}')",
        (tenant, org, SHA_A),
    )?;
    conn.execute(
        "INSERT INTO tax_regime (id, created_at, code, name_i18n, payer_kinds, experiment_until, freeze_until, compatible_with, org_id, pack_install_id, jurisdiction_id, name, tax_family, accounting_basis, deduction_mode, filing_cadence, valid_from, valid_to, recorded_at_ms, superseded_at_ms, superseded_by_id, config_json)
         VALUES ('reg_01J00000000000000000000001',1700000000000,'TESTREG','{}','[]',NULL,NULL,'[]',?1,'tpi_01J00000000000000000000001','jur_01J00000000000000000000001','Test','TURNOVER_SIMPLIFIED','CASH','NONE','MONTHLY','2026-01-01',NULL,1700000000000,NULL,NULL,'{}')",
        [org],
    )?;
    conn.execute(
        "INSERT INTO tax_filing_unit (id, tenant_id, org_id, parent_filing_unit_id, jurisdiction_id, regime_id, tax_registration_no, reporting_currency, reporting_exponent, adapter_ref, effective_from, effective_to, recorded_at_ms, superseded_at_ms, superseded_by_id, coa_profile_ref)
         VALUES ('tfu_01J00000000000000000000001',?1,?2,NULL,'jur_01J00000000000000000000001','reg_01J00000000000000000000001','7701000000','RUB',2,NULL,'2026-01-01',NULL,1700000000000,NULL,NULL,'default')",
        (tenant, org),
    )?;
    for (snap, sha) in [
        ("tax_01J000000000000000000000R2", SHA_A),
        ("tax_01J000000000000000000000R3", SHA_B),
    ] {
        conn.execute(
            "INSERT INTO tax_return_snapshot (id, org_id, filing_unit_id, form_code, reporting_period, status, cel_critical_refusal_count, pack_id, pack_sha256, rule_snapshot_hash, regional_overlays_jcs, engine_version, xsd_sha256, cel_rules_sha256, knowledge_cutoff_at, input_snapshot_jcs, input_snapshot_sha256, base_snapshot_id, exported_stale_pack, pinned_pack_sha256, calc_wasm_sha256, rule_trace_sha256)
             VALUES (?1,?2,'tfu_01J00000000000000000000001','1151001','2026-12','READY_FOR_SIGN',0,'tpi_01J00000000000000000000001',?3,?3,'{}','2.0.0',?3,?3,1700000000000,'{}',?3,NULL,0,NULL,NULL,NULL)",
            (snap, org, sha),
        )?;
    }
    for (sub, snap, sha, flow, state) in [
        (
            "tax_01J000000000000000000000S2",
            "tax_01J000000000000000000000R2",
            SHA_A,
            "flow-s2",
            "SENT",
        ),
        (
            "tax_01J000000000000000000000S3",
            "tax_01J000000000000000000000R3",
            SHA_B,
            "flow-s3",
            "QUEUED",
        ),
    ] {
        conn.execute(
            "INSERT INTO ru_tax_submission_outbox (id, org_id, snapshot_id, fns_authority_code, form_knd, artifact_sha256, created_at_ms)
             VALUES (?1,?2,?3,'7701','1151001',?4,1700000000000)",
            (sub, org, snap, sha),
        )?;
        conn.execute(
            "INSERT INTO ru_tks_docflow (id, org_id, submission_id, operator_name, operator_docflow_id, state, updated_at_ms)
             VALUES (?1,?2,?1,'ASTRAL_PLATFORM',?3,?4,1700000000000)",
            (sub, org, flow, state),
        )?;
    }
    Ok(())
}

fn ev(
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
        org_id: org.to_owned(),
        submission_id: Some(sub.to_owned()),
        snapshot_id: Some(snap.to_owned()),
        fns_authority_code: Some("7701".to_owned()),
        operator_name: "ASTRAL_PLATFORM".to_owned(),
        operator_docflow_id: flow.to_owned(),
        message_id: msg.to_owned(),
        stage,
        source: ReceiptSource::OperatorPoll,
        evidence_sha256: sha.to_owned(),
        evidence_ref: format!("receipt://{flow}/{msg}"),
        reason_code: reason.map(str::to_owned),
        original_attempt_key: Some("Q2".to_owned()),
        occurred_at_ms: occurred,
        recorded_at_ms: occurred + 100,
    }
}

#[tokio::test]
async fn sqlite_tks_receipt_events_z176_z177_z178_z182_and_rollback() -> TestResult {
    let conn = setup_sqlite()?;
    let owner = ctx_for(1, "standalone_owner", 10);
    let org_b = ctx_for(2, "standalone_owner", 20);
    let denied = ctx_for(1, "operator_warehouse", 30);
    let auditor = ctx_for(1, "external_auditor", 31);
    let mut ai_agent = ctx_for(1, "chief_accountant", 32);
    ai_agent.actor_kind = ActorKind::Ai;
    seed_org_and_submissions(&conn, &owner)?;
    let org = owner.org_id.as_str();
    let s2 = "tax_01J000000000000000000000S2";
    let r2 = "tax_01J000000000000000000000R2";
    let s3 = "tax_01J000000000000000000000S3";
    let r3 = "tax_01J000000000000000000000R3";

    // Z182: unauthorized, read-only auditor, and AI agent actors cannot apply receipt evidence.
    for blocked in [&denied, &auditor, &ai_agent] {
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        let err = apply_confirmed_receipt_event(
            &mut Transaction(&conn),
            blocked,
            &ev(
                org,
                s2,
                r2,
                "flow-s2",
                "m-unauth",
                ReceiptStage::DeliveredOperator,
                SHA_A,
                None,
                1_700_000_001_000,
            ),
            None,
        )
        .await
        .expect_err("unauthorized persona must be denied");
        assert_eq!(err.status, 403);
        conn.execute_batch("ROLLBACK;")?;
    }

    // Interrupted transaction leaves 0 events, 0 cursor rows, and state = SENT (Z176).
    conn.execute_batch("BEGIN IMMEDIATE;")?;
    let cur = CursorAdvance {
        topic: "ru.tks.cursor.ASTRAL_PLATFORM".into(),
        next_cursor_token: "cur-1".into(),
        occurred_at_ms: 1_700_000_001_000,
    };
    let out = apply_confirmed_receipt_event(
        &mut Transaction(&conn),
        &owner,
        &ev(
            org,
            s2,
            r2,
            "flow-s2",
            "m-deliv",
            ReceiptStage::DeliveredOperator,
            SHA_A,
            None,
            1_700_000_001_000,
        ),
        Some(&cur),
    )
    .await?;
    assert!(matches!(
        out,
        ReceiptApplyOutcome::Applied {
            advanced_docflow: true,
            ..
        }
    ));
    conn.execute_batch("ROLLBACK;")?;
    let cnt: i64 = conn.query_row("SELECT COUNT(*) FROM ru_tks_receipt_event", [], |r| {
        r.get(0)
    })?;
    assert_eq!(cnt, 0);
    let st: String = conn.query_row(
        "SELECT state FROM ru_tks_docflow WHERE org_id=?1 AND id=?2",
        (org, s2),
        |r| r.get(0),
    )?;
    assert_eq!(st, "SENT");

    // Z176 + Z177: commit DELIVERED_OPERATOR (terminal still NULL), RECEIVED_FNS, CLARIFICATION, REJECTED.
    conn.execute_batch("BEGIN IMMEDIATE;")?;
    let steps = [
        (
            "m-deliv",
            ReceiptStage::DeliveredOperator,
            SHA_A,
            None,
            1_700_000_001_000,
            "cur-1",
        ),
        (
            "m-fns",
            ReceiptStage::ReceivedFns,
            SHA_B,
            None,
            1_700_000_002_000,
            "cur-2",
        ),
        (
            "m-clar",
            ReceiptStage::ClarificationRequested,
            SHA_C,
            Some("CLAR_01"),
            1_700_000_003_000,
            "cur-3",
        ),
        (
            "m-rej",
            ReceiptStage::Rejected,
            SHA_D,
            Some("ERR_FORMAT_42"),
            1_700_000_004_000,
            "cur-4",
        ),
    ];
    for (i, (msg, stage, sha, reason, ts, tok)) in steps.iter().enumerate() {
        let out = apply_confirmed_receipt_event(
            &mut Transaction(&conn),
            &owner,
            &ev(org, s2, r2, "flow-s2", msg, *stage, sha, *reason, *ts),
            Some(&CursorAdvance {
                topic: "ru.tks.cursor.ASTRAL_PLATFORM".into(),
                next_cursor_token: (*tok).into(),
                occurred_at_ms: *ts,
            }),
        )
        .await?;
        assert!(matches!(
            out,
            ReceiptApplyOutcome::Applied {
                advanced_docflow: true,
                ..
            }
        ));
        if i == 0 {
            let term: Option<String> = conn.query_row(
                "SELECT confirmed_terminal_stage FROM ru_tks_docflow_effective_view WHERE org_id=?1 AND docflow_id=?2",
                (org, s2),
                |r| r.get(0),
            )?;
            assert_eq!(
                term, None,
                "intermediary receipt leaves terminal outcome open"
            );
        }
    }

    // Duplicate REJECTED delivery is an idempotent no-op.
    assert!(matches!(
        apply_confirmed_receipt_event(
            &mut Transaction(&conn),
            &owner,
            &ev(
                org,
                s2,
                r2,
                "flow-s2",
                "m-rej",
                ReceiptStage::Rejected,
                SHA_D,
                Some("ERR_FORMAT_42"),
                1_700_000_004_000,
            ),
            None,
        )
        .await?,
        ReceiptApplyOutcome::DuplicateReplay { .. }
    ));

    // Tampered duplicate message_id -> DUPLICATE_PAYLOAD_DIFF discrepancy.
    assert!(matches!(
        apply_confirmed_receipt_event(
            &mut Transaction(&conn),
            &owner,
            &ev(
                org,
                s2,
                r2,
                "flow-s2",
                "m-rej",
                ReceiptStage::Accepted,
                SHA_E,
                None,
                1_700_000_004_000,
            ),
            None,
        )
        .await?,
        ReceiptApplyOutcome::DiscrepancyRecorded { ref kind, .. } if kind == "DUPLICATE_PAYLOAD_DIFF"
    ));

    // Stale earlier notification after terminal -> STALE_STAGE_AFTER_TERMINAL.
    assert!(matches!(
        apply_confirmed_receipt_event(
            &mut Transaction(&conn),
            &owner,
            &ev(
                org,
                s2,
                r2,
                "flow-s2",
                "m-late-fns",
                ReceiptStage::ReceivedFns,
                SHA_E,
                None,
                1_700_000_005_000,
            ),
            None,
        )
        .await?,
        ReceiptApplyOutcome::DiscrepancyRecorded { ref kind, ref preserved_terminal, .. }
            if kind == "STALE_STAGE_AFTER_TERMINAL" && preserved_terminal.as_deref() == Some("REJECTED")
    ));

    // Cross-organization receipt -> TENANT_MISMATCH (never attaches across firms).
    assert!(matches!(
        apply_confirmed_receipt_event(
            &mut Transaction(&conn),
            &owner,
            &ev(
                org_b.org_id.as_str(),
                s2,
                r2,
                "flow-s2",
                "m-foreign",
                ReceiptStage::Accepted,
                SHA_E,
                None,
                1_700_000_006_000,
            ),
            None,
        )
        .await?,
        ReceiptApplyOutcome::DiscrepancyRecorded { ref kind, ref docflow_id, .. }
            if kind == "TENANT_MISMATCH" && docflow_id.is_none()
    ));

    // Contradictory terminal ACCEPTED -> CONFLICTING_TERMINAL (preserves REJECTED).
    assert!(matches!(
        apply_confirmed_receipt_event(
            &mut Transaction(&conn),
            &owner,
            &ev(
                org,
                s2,
                r2,
                "flow-s2",
                "m-conflict-acc",
                ReceiptStage::Accepted,
                SHA_E,
                None,
                1_700_000_007_000,
            ),
            None,
        )
        .await?,
        ReceiptApplyOutcome::DiscrepancyRecorded { ref kind, ref preserved_terminal, .. }
            if kind == "CONFLICTING_TERMINAL" && preserved_terminal.as_deref() == Some("REJECTED")
    ));

    // Z178: snapshot mismatch on S2->R3 is logged without modifying R2; R3/S3 accepts independently.
    assert!(matches!(
        apply_confirmed_receipt_event(
            &mut Transaction(&conn),
            &owner,
            &ev(
                org,
                s2,
                r3,
                "flow-s2",
                "m-wrong-snap",
                ReceiptStage::Accepted,
                SHA_E,
                None,
                1_700_000_008_000,
            ),
            None,
        )
        .await?,
        ReceiptApplyOutcome::DiscrepancyRecorded { ref kind, .. } if kind == "SNAPSHOT_MISMATCH"
    ));
    assert!(matches!(
        apply_confirmed_receipt_event(
            &mut Transaction(&conn),
            &owner,
            &ev(
                org,
                s3,
                r3,
                "flow-s3",
                "m-s3-acc",
                ReceiptStage::Accepted,
                SHA_B,
                None,
                1_700_000_009_000,
            ),
            None,
        )
        .await?,
        ReceiptApplyOutcome::Applied {
            advanced_docflow: true,
            ..
        }
    ));
    conn.execute_batch("COMMIT;")?;

    // Verify durable counts, single terminal outcome for S2, independent S3, and latest cursor.
    let (s2_term, s2_confirmed, s2_disc): (String, i64, i64) = conn.query_row(
        "SELECT confirmed_terminal_stage, confirmed_event_count, discrepancy_count \
         FROM ru_tks_docflow_effective_view WHERE org_id=?1 AND docflow_id=?2",
        (org, s2),
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    assert_eq!(s2_term, "REJECTED");
    assert_eq!(s2_confirmed, 4);
    assert_eq!(s2_disc, 4); // diff + stale + conflict + snapshot_mismatch (tenant mismatch has NULL docflow_id)
    let tenant_disc: i64 = conn.query_row(
        "SELECT COUNT(*) FROM ru_tks_receipt_discrepancy WHERE org_id=?1 AND discrepancy_kind='TENANT_MISMATCH'",
        [org],
        |r| r.get(0),
    )?;
    assert_eq!(tenant_disc, 1);

    let s3_term: String = conn.query_row(
        "SELECT confirmed_terminal_stage FROM ru_tks_docflow_effective_view WHERE org_id=?1 AND docflow_id=?2",
        (org, s3),
        |r| r.get(0),
    )?;
    assert_eq!(s3_term, "ACCEPTED");

    let last_cur: String = conn.query_row(
        "SELECT payload_jcs FROM sys_outbox WHERE org_id=?1 AND topic='ru.tks.cursor.ASTRAL_PLATFORM' ORDER BY created_at_ms DESC LIMIT 1",
        [org],
        |r| r.get(0),
    )?;
    assert_eq!(last_cur, "\"cur-4\"");
    Ok(())
}
