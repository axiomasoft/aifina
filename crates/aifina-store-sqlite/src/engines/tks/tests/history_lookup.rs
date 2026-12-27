//! Real SQLite STRICT tests for `ru.tks.history` (`J26a`: Z175, Z176, Z177, Z178, Z180, Z182).

use super::{VIEW, query};
use crate::{
    adapters::{apply_data_plane_migrations, tax::transaction::Transaction},
    engines::tks::receipt_events::{
        IncomingReceiptEvent, ReceiptSource, ReceiptStage, apply_confirmed_receipt_event,
    },
};
use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SHA_R1: &str = "0000000000000000000000000000000000000000000000000000000000000001";
const SHA_R2: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const SHA_R3: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const SHA_E1: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_E2: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const SHA_E3: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
const SHA_E4: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";

fn ctx_for(org_seq: u64, actor_seq: u64, role: &str) -> TenantCtx {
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
        [SHA_R2],
    )?;
    let org_a = ctx_for(1, 10, "chief_accountant");
    let org_b = ctx_for(2, 20, "chief_accountant");
    for (idx, ctx) in [&org_a, &org_b].into_iter().enumerate() {
        let org = ctx.org_id.as_str();
        let tenant = ctx.tenant_id.as_str();
        let pack = format!("tpi_01J0000000000000000000000{}", idx + 1);
        let reg = format!("reg_01J0000000000000000000000{}", idx + 1);
        let unit = format!("tfu_01J0000000000000000000000{}", idx + 1);
        conn.execute(
            "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
             VALUES(?1,?2,0,'Org','ZZ','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
            params![org, tenant],
        )?;
        conn.execute(
            "INSERT INTO tax_pack_install (id, tenant_id, org_id, pack_code, jurisdiction_id, semver, content_sha256, signature_ed25519, plugin_abi_version, status, installed_at_ms, activated_at_ms, package_id, manifest_jcs, pack_data_jcs, module_bytes, pack_bytes, trust_state_jcs)
             VALUES (?1,?2,?3,'TESTPACK','jur_01J00000000000000000000001','1.0.0',?4,'sig',NULL,'ACTIVE',1700000000000,1700000000000,'pkg_01J00000000000000000000001','{}','{}',NULL,X'01020304','{}')",
            params![pack, tenant, org, SHA_R2],
        )?;
        conn.execute(
            "INSERT INTO tax_regime (id, created_at, code, name_i18n, payer_kinds, experiment_until, freeze_until, compatible_with, org_id, pack_install_id, jurisdiction_id, name, tax_family, accounting_basis, deduction_mode, filing_cadence, valid_from, valid_to, recorded_at_ms, superseded_at_ms, superseded_by_id, config_json)
             VALUES (?1,1700000000000,'TESTREG','{}','[]',NULL,NULL,'[]',?2,?3,'jur_01J00000000000000000000001','Test','TURNOVER_SIMPLIFIED','CASH','NONE','MONTHLY','2026-01-01',NULL,1700000000000,NULL,NULL,'{}')",
            params![reg, org, pack],
        )?;
        conn.execute(
            "INSERT INTO tax_filing_unit (id, tenant_id, org_id, parent_filing_unit_id, jurisdiction_id, regime_id, tax_registration_no, reporting_currency, reporting_exponent, adapter_ref, effective_from, effective_to, recorded_at_ms, superseded_at_ms, superseded_by_id, coa_profile_ref)
             VALUES (?1,?2,?3,NULL,'jur_01J00000000000000000000001',?4,'7701000000','RUB',2,NULL,'2026-01-01',NULL,1700000000000,NULL,NULL,'default')",
            params![unit, tenant, org, reg],
        )?;
    }
    let org = org_a.org_id.as_str();
    for (snap, sha) in [
        ("tax_01J000000000000000000000R1", SHA_R2),
        ("tax_01J000000000000000000000R2", SHA_R2),
        ("tax_01J000000000000000000000R3", SHA_R3),
    ] {
        conn.execute(
            "INSERT INTO tax_return_snapshot (id, org_id, filing_unit_id, form_code, reporting_period, status, cel_critical_refusal_count, pack_id, pack_sha256, rule_snapshot_hash, regional_overlays_jcs, engine_version, xsd_sha256, cel_rules_sha256, knowledge_cutoff_at, input_snapshot_jcs, input_snapshot_sha256, base_snapshot_id, exported_stale_pack, pinned_pack_sha256, calc_wasm_sha256, rule_trace_sha256)
             VALUES (?1,?2,'tfu_01J00000000000000000000001','1151001','2026-12','READY_FOR_SIGN',0,'tpi_01J00000000000000000000001',?3,?3,'{}','2.0.0',?3,?3,1700000000000,'{}',?3,NULL,0,NULL,NULL,NULL)",
            params![snap, org, sha],
        )?;
    }
    // Seed: legacy S1 (no receipt events), queued S0, sent S2 (Z176/Z177), accepted S3 (Z178).
    for (sub, snap, sha, flow, state, outbox_status, attempt_key) in [
        (
            "tax_01J000000000000000000000S0",
            "tax_01J000000000000000000000R1",
            SHA_R1,
            "flow-s0",
            "QUEUED",
            "PENDING",
            Some("Q0-queued"),
        ),
        (
            "tax_01J000000000000000000000S1",
            "tax_01J000000000000000000000R1",
            SHA_R2,
            "flow-s1-legacy",
            "ACCEPTED",
            "SENT",
            None,
        ),
        (
            "tax_01J000000000000000000000S2",
            "tax_01J000000000000000000000R2",
            SHA_E1,
            "flow-s2",
            "SENT",
            "PENDING",
            Some("Q2-key"),
        ),
        (
            "tax_01J000000000000000000000S3",
            "tax_01J000000000000000000000R3",
            SHA_R3,
            "flow-s3",
            "DELIVERED_OPERATOR",
            "SENT",
            Some("Q3-key"),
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
        if let Some(q) = attempt_key {
            let payload =
                json!({"attemptKey": q, "submissionId": sub, "returnId": snap}).to_string();
            conn.execute(
                "INSERT INTO sys_outbox (event_id, org_id, topic, payload_jcs, status, occurred_at_ms, created_at_ms)
                 VALUES (?1,?2,'ru.tks.signed_container',?3,?4,1700000000000,1700000000000)",
                params![sub, org, payload, outbox_status],
            )?;
        }
    }
    Ok((conn, org_a, org_b))
}

async fn run_query(
    conn: &Connection,
    ctx: &TenantCtx,
    filters: Value,
) -> Result<Value, aifina_core::ProblemDetails> {
    let raw = query(
        &mut Transaction(conn),
        ctx,
        &filters.to_string(),
        1_700_000_099_000,
    )
    .await?;
    Ok(serde_json::from_str(&raw).expect("valid jcs"))
}

#[tokio::test]
async fn history_resolves_q_s_docflow_stages_r_and_enforces_bindings() -> TestResult {
    assert_eq!(VIEW, "ru.tks.history");
    let (conn, org_a, org_b) = setup()?;

    // 1. Empty / blank selector rejected with 422.
    assert_eq!(
        run_query(&conn, &org_a, json!({}))
            .await
            .err()
            .unwrap()
            .status,
        422
    );
    assert_eq!(
        run_query(&conn, &org_a, json!({"attemptKey": "  "}))
            .await
            .err()
            .unwrap()
            .status,
        422
    );

    // 2. Z175: QUEUED S0 resolved by attemptKey Q0-queued from a new session without re-signing.
    let successor = ctx_for(1, 77, "external_auditor");
    let q0 = run_query(&conn, &successor, json!({"attemptKey": "Q0-queued"})).await?;
    assert_eq!(q0["outboundTriggered"], json!(false));
    assert_eq!(q0["signingRequired"], json!(false));
    assert_eq!(
        q0["items"][0]["submissionId"],
        "tax_01J000000000000000000000S0"
    );
    assert_eq!(q0["items"][0]["rawState"], "QUEUED");
    assert_eq!(q0["items"][0]["needsReconciliation"], json!(false));
    assert_eq!(q0["items"][0]["outboxStatus"], "PENDING");

    // 3. Legacy S1 without receipt events -> UNVERIFIED_LEGACY, confirmedTerminalStage=null.
    let s1 = run_query(
        &conn,
        &org_a,
        json!({"submissionId": "tax_01J000000000000000000000S1"}),
    )
    .await?;
    assert_eq!(s1["items"][0]["rawState"], "ACCEPTED");
    assert_eq!(s1["items"][0]["confirmedTerminalStage"], Value::Null);
    assert_eq!(s1["items"][0]["evidenceStatus"], "UNVERIFIED_LEGACY");
    assert_eq!(s1["items"][0]["attemptKey"], Value::Null);

    // 4. Z176: SENT S2 flags needsReconciliation=true; foreign org gets 404 (no leak).
    let s2_sent = run_query(&conn, &org_a, json!({"attemptKey": "Q2-key"})).await?;
    assert_eq!(s2_sent["items"][0]["rawState"], "SENT");
    assert_eq!(s2_sent["items"][0]["needsReconciliation"], json!(true));
    assert_eq!(
        s2_sent["items"][0]["returnId"],
        "tax_01J000000000000000000000R2"
    );
    assert_eq!(
        run_query(
            &conn,
            &org_b,
            json!({"submissionId": "tax_01J000000000000000000000S2"})
        )
        .await
        .err()
        .unwrap()
        .status,
        404
    );

    // 5. Selector mismatch (S2 + R3 or S2 + Q3 or Q2 + R3) -> 409 binding_mismatch.
    for bad in [
        json!({"submissionId": "tax_01J000000000000000000000S2", "returnId": "tax_01J000000000000000000000R3"}),
        json!({"submissionId": "tax_01J000000000000000000000S2", "attemptKey": "Q3-key"}),
        json!({"attemptKey": "Q2-key", "returnId": "tax_01J000000000000000000000R3"}),
    ] {
        let err = run_query(&conn, &org_a, bad).await.err().unwrap();
        assert_eq!(
            (err.status, err.code.as_str()),
            (409, "aifina.tks.binding_mismatch")
        );
    }

    // 6. Z177 + Z178: apply stages + discrepancy on S2/R2 and acceptance on S3/R3.
    let org = org_a.org_id.as_str();
    let events = [
        (
            "tax_01J000000000000000000000S2",
            "tax_01J000000000000000000000R2",
            "flow-s2",
            "m1",
            ReceiptStage::ReceivedFns,
            SHA_E2,
            None,
            1_700_000_001_000i64,
        ),
        (
            "tax_01J000000000000000000000S2",
            "tax_01J000000000000000000000R2",
            "flow-s2",
            "m2",
            ReceiptStage::Rejected,
            SHA_E3,
            Some("ERR_SUM"),
            1_700_000_002_000,
        ),
        (
            "tax_01J000000000000000000000S2",
            "tax_01J000000000000000000000R2",
            "flow-s2",
            "m3",
            ReceiptStage::Accepted,
            SHA_E4,
            None,
            1_700_000_003_000,
        ),
        (
            "tax_01J000000000000000000000S3",
            "tax_01J000000000000000000000R3",
            "flow-s3",
            "m4",
            ReceiptStage::Accepted,
            SHA_E4,
            None,
            1_700_000_004_000,
        ),
    ];
    for (sub, snap, flow, msg, stage, sha, reason, ts) in events {
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        let mut store = Transaction(&conn);
        let ev = IncomingReceiptEvent {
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
            original_attempt_key: Some("Q2-key".into()),
            occurred_at_ms: ts,
            recorded_at_ms: ts + 5,
        };
        let _ = apply_confirmed_receipt_event(&mut store, &org_a, &ev, None).await?;
        conn.execute_batch("COMMIT;")?;
    }

    let s2 = run_query(
        &conn,
        &successor,
        json!({"returnId": "tax_01J000000000000000000000R2"}),
    )
    .await?;
    assert_eq!(s2["items"].as_array().unwrap().len(), 1);
    let item2 = &s2["items"][0];
    assert_eq!(item2["attemptKey"], "Q2-key");
    assert_eq!(item2["confirmedTerminalStage"], "REJECTED");
    assert_eq!(item2["evidenceStatus"], "CONFIRMED_EVIDENCE");
    assert_eq!(item2["needsReconciliation"], json!(false));
    assert_eq!(item2["events"].as_array().unwrap().len(), 2);
    assert_eq!(item2["events"][1]["reasonCode"], "ERR_SUM");
    assert_eq!(item2["discrepancies"].as_array().unwrap().len(), 1);
    assert_eq!(
        item2["discrepancies"][0]["discrepancyKind"],
        "CONFLICTING_TERMINAL"
    );

    let s3 = run_query(&conn, &successor, json!({"attemptKey": "Q3-key"})).await?;
    assert_eq!(
        s3["items"][0]["submissionId"],
        "tax_01J000000000000000000000S3"
    );
    assert_eq!(s3["items"][0]["returnId"], "tax_01J000000000000000000000R3");
    assert_eq!(s3["items"][0]["confirmedTerminalStage"], "ACCEPTED");
    assert_eq!(s3["items"][0]["discrepancyCount"], 0);
    Ok(())
}
