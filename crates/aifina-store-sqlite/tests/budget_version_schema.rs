//! Real SQLite 3.54 STRICT execution proof for versioned budget DDL (forward migration 0018).
use aifina_schema_gen::budget_version_tables;
use rusqlite::{Connection, ffi::ErrorCode};

const ORG_A: &str = "org_01J00000000000000000000001";
const ORG_B: &str = "org_01J00000000000000000000002";
const LIM_CLEAN: &str = "lim_01J00000000000000000000001";
const LIM_LEGACY: &str = "lim_01J00000000000000000000002";
const LIM_ORG_B: &str = "lim_01J00000000000000000000003";
const BRV_1: &str = "brv_01J00000000000000000000001";
const BRV_2: &str = "brv_01J00000000000000000000002";
const BRV_DUP: &str = "brv_01J00000000000000000000003";
const BRV_USD: &str = "brv_01J00000000000000000000004";
const BRV_LEG: &str = "brv_01J00000000000000000000005";
const BRV_XB: &str = "brv_01J00000000000000000000006";
const BOP_1: &str = "bop_01J00000000000000000000001";
const BOP_2: &str = "bop_01J00000000000000000000002";
const BOP_3: &str = "bop_01J00000000000000000000003";
const PAY_1: &str = "pay_01J00000000000000000000001";
const ACC_1: &str = "acc_01J00000000000000000000001";
const CON_1: &str = "con_01J00000000000000000000001";
const PTY_1: &str = "pty_01J00000000000000000000001";
const USR_1: &str = "usr_01J00000000000000000000001";
const DIGEST: &str = "sha256:0000000000000000000000000000000000000000000000000000000000000001";
const DIGEST_2: &str = "sha256:0000000000000000000000000000000000000000000000000000000000000002";

fn open_with_base_schema() -> Result<Connection, Box<dyn std::error::Error>> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         CREATE TABLE core_organization (id TEXT PRIMARY KEY) STRICT;
         CREATE TABLE party_party (id TEXT NOT NULL, org_id TEXT NOT NULL, PRIMARY KEY (org_id, id)) STRICT;",
    )?;
    conn.execute_batch(include_str!("../sql/treasury/bank.sql"))?;
    conn.execute(
        "INSERT INTO core_organization VALUES (?1), (?2)",
        [ORG_A, ORG_B],
    )?;
    conn.execute("INSERT INTO party_party VALUES (?1, ?2)", [PTY_1, ORG_A])?;
    conn.execute(
        "INSERT INTO bnk_connection (id, org_id, provider_code, proxyma_secret_ref) VALUES (?1, ?2, 'mock', 'ref')",
        [CON_1, ORG_A],
    )?;
    conn.execute(
        "INSERT INTO bnk_account VALUES (?1, ?2, ?3, '12345678901234567890', '123456789', 'RUB')",
        [ACC_1, ORG_A, CON_1],
    )?;
    Ok(conn)
}

#[derive(Debug, Eq, PartialEq)]
struct CounterRow {
    split_status: String,
    active_revision_id: Option<String>,
    request_reserved_minor: Option<i64>,
    execution_reserved_minor: Option<i64>,
    executed_minor: Option<i64>,
    legacy_unsplit_reserved_minor: Option<i64>,
}

fn read_counter(conn: &Connection, org_id: &str, limit_id: &str) -> rusqlite::Result<CounterRow> {
    conn.query_row(
        "SELECT split_status, active_revision_id, request_reserved_minor, execution_reserved_minor, executed_minor, legacy_unsplit_reserved_minor FROM trs_budget_counter WHERE org_id=?1 AND id=?2",
        [org_id, limit_id],
        |r| {
            Ok(CounterRow {
                split_status: r.get(0)?,
                active_revision_id: r.get(1)?,
                request_reserved_minor: r.get(2)?,
                execution_reserved_minor: r.get(3)?,
                executed_minor: r.get(4)?,
                legacy_unsplit_reserved_minor: r.get(5)?,
            })
        },
    )
}

#[test]
fn budget_version_upgrade_and_invariants_sqlite_strict() -> Result<(), Box<dyn std::error::Error>> {
    let mut conn = open_with_base_schema()?;
    // Seed one clean line (0 reserved, 0 consumed) and one legacy line with an open reserve.
    conn.execute(
        "INSERT INTO trs_bdds_limit VALUES (?1, ?2, 'RUB', 10000000, 0, 0, 'SIGNAL')",
        [LIM_CLEAN, ORG_A],
    )?;
    conn.execute(
        "INSERT INTO trs_bdds_limit VALUES (?1, ?2, 'RUB', 10000000, 9000000, 0, 'BLOCKING_ESCALATE')",
        [LIM_LEGACY, ORG_A],
    )?;
    conn.execute(
        "INSERT INTO trs_bdds_limit VALUES (?1, ?2, 'RUB', 5000000, 0, 0, 'SIGNAL')",
        [LIM_ORG_B, ORG_B],
    )?;
    conn.execute(
        "INSERT INTO trs_payment_request (id, org_id, limit_id, payer_account_id, payee_id, initiator_principal_id, payee_account, currency_code, planned_day, statutory_priority_21, priority_bucket, amount_minor, paid_minor, state, bec_quarantine_hold)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, '40702810000000000001', 'RUB', '2026-12-15', 5, 1, 1000000, 0, 'DRAFT', 0)",
        [PAY_1, ORG_A, LIM_CLEAN, ACC_1, PTY_1, USR_1],
    )?;

    // Apply forward migration twice (idempotency check).
    let ddl = budget_version_tables::upgrade_sql(false)?;
    conn.execute_batch(&ddl)?;
    conn.execute_batch(&ddl)?;

    // Backfill check: clean line is VERIFIED with explicit zeros and NULL active_revision (no plan yet).
    assert_eq!(
        read_counter(&conn, ORG_A, LIM_CLEAN)?,
        CounterRow {
            split_status: "VERIFIED".into(),
            active_revision_id: None,
            request_reserved_minor: Some(0),
            execution_reserved_minor: Some(0),
            executed_minor: Some(0),
            legacy_unsplit_reserved_minor: None,
        }
    );

    // Legacy line with open reserve is UNSPLIT_LEGACY_HOLD, counters are NULL (unknown != 0), no fake revision.
    assert_eq!(
        read_counter(&conn, ORG_A, LIM_LEGACY)?,
        CounterRow {
            split_status: "UNSPLIT_LEGACY_HOLD".into(),
            active_revision_id: None,
            request_reserved_minor: None,
            execution_reserved_minor: None,
            executed_minor: None,
            legacy_unsplit_reserved_minor: Some(9_000_000),
        }
    );
    let rev_count: i64 =
        conn.query_row("SELECT count(*) FROM trs_budget_revision", [], |r| r.get(0))?;
    assert_eq!(
        rev_count, 0,
        "migration must not invent fake past publications"
    );

    // Unsplit hold blocks new revision insert and non-null counter write.
    let err_hold = conn
        .execute(
            "INSERT INTO trs_budget_revision (id, org_id, limit_id, revision_no, schema_version, period_month, period_start_day, period_end_day, currency_code, plan_limit_minor, policy, author_principal_id, basis_ref, policy_epoch, attempt_key, intent_digest, published_at_ms)
             VALUES (?1, ?2, ?3, 1, 1, '2026-12', '2026-12-01', '2027-01-01', 'RUB', 10000000, 'BLOCKING_ESCALATE', ?4, 'board-1', 7, 'att_leg_1', ?5, 1764547200000)",
            [BRV_LEG, ORG_A, LIM_LEGACY, USR_1, DIGEST],
        )
        .expect_err("unsplit legacy hold must reject new revision");
    assert!(
        err_hold
            .to_string()
            .contains("ERR_BUDGET_UNSPLIT_LEGACY_HOLD")
    );

    let err_ctr = conn
        .execute(
            "UPDATE trs_budget_counter SET request_reserved_minor = 0 WHERE org_id=?1 AND id=?2",
            [ORG_A, LIM_LEGACY],
        )
        .expect_err("unsplit hold must reject non-null counter write");
    assert_eq!(
        err_ctr.sqlite_error().map(|e| e.code),
        Some(ErrorCode::ConstraintViolation)
    );

    // Z133: publish December v1 (10_000_000) and January v2 (12_000_000); both persist immutably.
    conn.execute(
        "INSERT INTO trs_budget_revision (id, org_id, limit_id, revision_no, schema_version, period_month, period_start_day, period_end_day, currency_code, plan_limit_minor, execution_limit_minor, policy, execution_policy, author_principal_id, basis_ref, policy_epoch, attempt_key, intent_digest, published_at_ms)
         VALUES (?1, ?2, ?3, 1, 1, '2026-12', '2026-12-01', '2027-01-01', 'RUB', 10000000, NULL, 'SIGNAL', NULL, ?4, 'dec-plan-v1', 7, 'att_dec_v1', ?5, 1764547200000)",
        [BRV_1, ORG_A, LIM_CLEAN, USR_1, DIGEST],
    )?;
    conn.execute(
        "INSERT INTO trs_budget_revision (id, org_id, limit_id, revision_no, schema_version, period_month, period_start_day, period_end_day, currency_code, plan_limit_minor, execution_limit_minor, policy, execution_policy, author_principal_id, basis_ref, policy_epoch, attempt_key, intent_digest, published_at_ms)
         VALUES (?1, ?2, ?3, 2, 1, '2027-01', '2027-01-01', '2027-02-01', 'RUB', 12000000, 8000000, 'BLOCKING_ESCALATE', 'BLOCKING_ESCALATE', ?4, 'jan-plan-v2', 7, 'att_jan_v2', ?5, 1767225600000)",
        [BRV_2, ORG_A, LIM_CLEAN, USR_1, DIGEST_2],
    )?;
    // Concurrent duplicate revision_no or attempt_key rejected.
    let err_dup_no = conn
        .execute(
            "INSERT INTO trs_budget_revision (id, org_id, limit_id, revision_no, schema_version, period_month, period_start_day, period_end_day, currency_code, plan_limit_minor, policy, author_principal_id, basis_ref, policy_epoch, attempt_key, intent_digest, published_at_ms)
             VALUES (?1, ?2, ?3, 2, 1, '2027-01', '2027-01-01', '2027-02-01', 'RUB', 12000000, 'BLOCKING_ESCALATE', ?4, 'dup', 7, 'att_jan_dup', ?5, 1767225600001)",
            [BRV_DUP, ORG_A, LIM_CLEAN, USR_1, DIGEST_2],
        )
        .expect_err("duplicate revision_no must fail");
    assert_eq!(
        err_dup_no.sqlite_error().map(|e| e.code),
        Some(ErrorCode::ConstraintViolation)
    );
    // WORM trigger prevents UPDATE/DELETE on revision history.
    let err_worm = conn
        .execute(
            "UPDATE trs_budget_revision SET plan_limit_minor = 1 WHERE org_id=?1 AND id=?2",
            [ORG_A, BRV_1],
        )
        .expect_err("WORM must block update");
    assert!(err_worm.to_string().contains("ERR_WORM_IMMUTABLE"));

    // Plan vs fact calculation: Dec plan 10_000_000, fact 6_000_000 -> -4_000_000.
    let dec_plan: i64 = conn.query_row(
        "SELECT plan_limit_minor FROM trs_budget_revision WHERE org_id=?1 AND limit_id=?2 AND period_month='2026-12'",
        [ORG_A, LIM_CLEAN],
        |r| r.get(0),
    )?;
    assert_eq!(6_000_000 - dec_plan, -4_000_000);

    // Z135: Currency mismatch rejected; rollback leaves zero partial rows.
    let err_fx = conn
        .execute(
            "INSERT INTO trs_budget_revision (id, org_id, limit_id, revision_no, schema_version, period_month, period_start_day, period_end_day, currency_code, plan_limit_minor, policy, author_principal_id, basis_ref, policy_epoch, attempt_key, intent_digest, published_at_ms)
             VALUES (?1, ?2, ?3, 3, 1, '2027-02', '2027-02-01', '2027-03-01', 'USD', 1000000, 'SIGNAL', ?4, 'bad-fx', 7, 'att_fx', ?5, 1769904000000)",
            [BRV_USD, ORG_A, LIM_CLEAN, USR_1, DIGEST],
        )
        .expect_err("currency mismatch must fail");
    assert!(err_fx.to_string().contains("ERR_BUDGET_CURRENCY_MISMATCH"));

    {
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE trs_budget_counter SET active_revision_id=?3, active_revision_no=2, request_reserved_minor=1000000, updated_at_ms=1767225600000 WHERE org_id=?1 AND id=?2",
            [ORG_A, LIM_CLEAN, BRV_2],
        )?;
        tx.execute(
            "INSERT INTO trs_budget_operation_log (id, org_id, limit_id, schema_version, attempt_key, intent_digest, operation_kind, revision_id, expected_revision_no, confirmed_revision_no, outcome, request_id, actor_principal_id, policy_epoch, result_jcs, recorded_at_ms)
             VALUES (?1, ?2, ?3, 1, 'att_res_rollback', ?4, 'RESERVE_REQUEST', ?5, 2, 2, 'APPLIED', ?6, ?7, 7, '{\"result\":\"reserved\"}', 1767225600000)",
            [BOP_1, ORG_A, LIM_CLEAN, DIGEST, BRV_2, PAY_1, USR_1],
        )?;
        tx.rollback()?;
    }
    let post_rollback_req: i64 = conn.query_row(
        "SELECT request_reserved_minor FROM trs_budget_counter WHERE org_id=?1 AND id=?2",
        [ORG_A, LIM_CLEAN],
        |r| r.get(0),
    )?;
    assert_eq!(
        post_rollback_req, 0,
        "rollback must leave zero partial reserve"
    );
    let ops_after_rb: i64 =
        conn.query_row("SELECT count(*) FROM trs_budget_operation_log", [], |r| {
            r.get(0)
        })?;
    assert_eq!(ops_after_rb, 0);

    // Operation log uniqueness per (org_id, attempt_key) and binding to request revision.
    conn.execute(
        "INSERT INTO trs_budget_operation_log (id, org_id, limit_id, schema_version, attempt_key, intent_digest, operation_kind, revision_id, expected_revision_no, confirmed_revision_no, outcome, request_id, actor_principal_id, policy_epoch, result_jcs, recorded_at_ms)
         VALUES (?1, ?2, ?3, 1, 'att_res_1', ?4, 'RESERVE_REQUEST', ?5, 2, 2, 'APPLIED', ?6, ?7, 7, '{\"result\":\"reserved\"}', 1767225600001)",
        [BOP_2, ORG_A, LIM_CLEAN, DIGEST, BRV_2, PAY_1, USR_1],
    )?;
    let err_dup_op = conn
        .execute(
            "INSERT INTO trs_budget_operation_log (id, org_id, limit_id, schema_version, attempt_key, intent_digest, operation_kind, revision_id, expected_revision_no, confirmed_revision_no, outcome, request_id, actor_principal_id, policy_epoch, result_jcs, recorded_at_ms)
             VALUES (?1, ?2, ?3, 1, 'att_res_1', ?4, 'RESERVE_REQUEST', ?5, 2, 2, 'CONFLICT', ?6, ?7, 7, '{\"result\":\"conflict\"}', 1767225600002)",
            [BOP_3, ORG_A, LIM_CLEAN, DIGEST, BRV_2, PAY_1, USR_1],
        )
        .expect_err("duplicate (org_id, attempt_key) must fail");
    assert_eq!(
        err_dup_op.sqlite_error().map(|e| e.code),
        Some(ErrorCode::ConstraintViolation)
    );
    conn.execute(
        "INSERT INTO trs_payment_request_revision (id, org_id, limit_id, revision_id, attempt_key, bound_at_ms)
         VALUES (?1, ?2, ?3, ?4, 'att_bind_1', 1767225600001)",
        [PAY_1, ORG_A, LIM_CLEAN, BRV_1],
    )?;

    // Z155: Cross-org isolation and schema_version guard.
    let err_xorg = conn
        .execute(
            "INSERT INTO trs_budget_revision (id, org_id, limit_id, revision_no, schema_version, period_month, period_start_day, period_end_day, currency_code, plan_limit_minor, policy, author_principal_id, basis_ref, policy_epoch, attempt_key, intent_digest, published_at_ms)
             VALUES (?1, ?2, ?3, 1, 1, '2026-12', '2026-12-01', '2027-01-01', 'RUB', 5000000, 'SIGNAL', ?4, 'xorg', 7, 'att_xorg', ?5, 1764547200000)",
            [BRV_XB, ORG_B, LIM_CLEAN, USR_1, DIGEST],
        )
        .expect_err("org B must not reference org A limit");
    assert_eq!(
        err_xorg.sqlite_error().map(|e| e.code),
        Some(ErrorCode::ConstraintViolation)
    );
    let err_ver = conn
        .execute(
            "INSERT INTO trs_budget_revision (id, org_id, limit_id, revision_no, schema_version, period_month, period_start_day, period_end_day, currency_code, plan_limit_minor, policy, author_principal_id, basis_ref, policy_epoch, attempt_key, intent_digest, published_at_ms)
             VALUES (?1, ?2, ?3, 1, 0, '2026-12', '2026-12-01', '2027-01-01', 'RUB', 5000000, 'SIGNAL', ?4, 'bad-ver', 7, 'att_bad_ver', ?5, 1764547200000)",
            [BRV_XB, ORG_B, LIM_ORG_B, USR_1, DIGEST],
        )
        .expect_err("schema_version < 1 must fail");
    assert_eq!(
        err_ver.sqlite_error().map(|e| e.code),
        Some(ErrorCode::ConstraintViolation)
    );

    // Explicit verified split unblocks legacy line; counters are now non-null and explicit.
    conn.execute(
        "UPDATE trs_budget_counter SET split_status='VERIFIED', request_reserved_minor=9000000, execution_reserved_minor=0, executed_minor=0, legacy_unsplit_reserved_minor=NULL, updated_at_ms=1767225600003 WHERE org_id=?1 AND id=?2",
        [ORG_A, LIM_LEGACY],
    )?;
    conn.execute(
        "INSERT INTO trs_budget_revision (id, org_id, limit_id, revision_no, schema_version, period_month, period_start_day, period_end_day, currency_code, plan_limit_minor, policy, author_principal_id, basis_ref, policy_epoch, attempt_key, intent_digest, published_at_ms)
         VALUES (?1, ?2, ?3, 1, 1, '2026-12', '2026-12-01', '2027-01-01', 'RUB', 10000000, 'BLOCKING_ESCALATE', ?4, 'split-verified', 7, 'att_leg_1', ?5, 1767225600003)",
        [BRV_LEG, ORG_A, LIM_LEGACY, USR_1, DIGEST],
    )?;
    Ok(())
}
