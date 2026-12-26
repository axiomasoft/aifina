//! Live encrypted SQLite 3.54+ STRICT (`sqlite3mc 2.8.0`) integration tests for `J11b`:
//! atomic `D1` late-document date decision + `cmd_receipt` persistence, concurrent two-device
//! replay producing exactly 1 decision and 0 posting groups before confirmation, separate
//! decision-bound posting (`net = -124_000` and second amount `-250_000`, `0` VAT), restart
//! recovery by original keys, `HARD_CLOSED`/`BFO_APPROVED_SEALED`/two-actor reopen/January
//! redirect (`Z163`), deferred edit comparison, revoked-access refusal (`403`), tampered-receipt
//! detection (`409`), and `LateDecisionIntakeGate::Closed` rollback (`Z166`).
#![forbid(unsafe_code)]

use std::path::Path;
use std::time::Instant;

use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, DocumentId, Money, OrgId,
    PartyId, PrefixedUlid, SessionId, TenantCtx, TenantId, WireMoney, canonicalize_jcs_string,
    jcs_sha256_hex,
};
use aifina_ledger::application::coa_profile_loader::{CoaLoaderConfig, CoaProfileLoader};
use aifina_ledger::application::periods::late_posting_by_decision::{
    LateDocumentPostingOutcome, PostLateDocumentByDecisionCommand,
};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::dimensions::HotDimensionSlots;
use aifina_ledger::domain::periods::late_date_decision::{
    LATE_DATE_DECISION_SCHEMA_V2, LateDateDecisionOutcome, LateDateDecisionPermissions,
    LateDateResolution, LateDocumentDateDecisionCommand, LateDocumentPostByDecisionCommand,
    lookup_decision_for_comparison,
};
use aifina_ledger::domain::periods::statutory_policy::{
    PinnedStatutoryPolicy, StatutoryAccountRoles,
};
use aifina_ledger::domain::settlement::PeriodLockState;
use aifina_schema_gen::{DualDbDdlCompiler, baseline_table_specs};
use aifina_store_sqlite::adapters::{
    apply_data_plane_migrations,
    coa::SqliteCoaRepository,
    metadata,
    month_close::apply_month_close_history_migration,
    periods::{
        LATE_DOC_DECIDE_CMD, LATE_DOC_POST_CMD, LateDecisionIntakeGate,
        execute_post_late_document_with_decision_sqlite, execute_record_late_date_decision_sqlite,
        load_late_date_decision_by_intent_key, read_late_posting_by_intent_key,
        read_late_posting_link_by_external_part,
    },
};
use aifina_store_sqlite::rusqlite::{Connection, params};
use aifina_store_sqlite::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use aifina_testkit::month_close_fixtures::{
    seed_month_close_tax_pack_sql, seed_weekday_production_calendar_sql,
};
use serde_json::json;
use tempfile::TempDir;

type Res<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const DB_KEY: [u8; 32] = [31; 32];
const TENANT_A: &str = "ten_01J000000000000000000000A1";
const TENANT_B: &str = "ten_01J000000000000000000000B2";
const RSBU_COA: &str = include_str!("../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
const MGMT_COA: &str = include_str!("../../aifina-ledger/assets/coa/mgmt_baseline.jcs.json");
const PERIOD_DEC: &str = "2026-12";
const PERIOD_JAN: &str = "2027-01";
const NOW_MS: i64 = 1_798_980_000_000;
const PACK_SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const RULE_SHA: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn ulid(prefix: &str, n: u64) -> Res<PrefixedUlid> {
    Ok(PrefixedUlid::from_parts(prefix, 26, 0, n)?)
}

fn org_id(n: u64) -> OrgId {
    OrgId::from_parts(26, 0, n)
}

fn rub_wire(minor: i64) -> WireMoney {
    WireMoney::new(minor, CurrencyCode::RUB)
}

fn actor_ctx(org: &OrgId, tenant: &str, role: &str, actor_n: u64) -> Res<TenantCtx> {
    Ok(TenantCtx {
        org_id: org.clone(),
        tenant_id: TenantId::parse(tenant)?,
        actor_id: ActorId::from_parts(1, 0, actor_n),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1, 0, 1),
        active_role_id: role.into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    })
}

fn all_perms() -> LateDateDecisionPermissions {
    LateDateDecisionPermissions {
        can_read_source: true,
        can_decide_date: true,
        can_post_late_document: true,
    }
}

fn revoked_source_perms() -> LateDateDecisionPermissions {
    LateDateDecisionPermissions {
        can_read_source: false,
        can_decide_date: true,
        can_post_late_document: true,
    }
}

fn sample_policy() -> Res<PinnedStatutoryPolicy> {
    Ok(PinnedStatutoryPolicy {
        materiality: Money::new(500_000, CurrencyCode::RUB)?,
        simplified: false,
        vat_receipt_cutoff_day: 25,
        vat_deduction_years: 3,
        art54_claim_years: 3,
        pack_sha256: PACK_SHA.to_owned(),
        rule_snapshot_hash: RULE_SHA.to_owned(),
        roles: StatutoryAccountRoles {
            operating_expense_code: "44.01".to_owned(),
            operating_income_code: "90.01.1".to_owned(),
            pnl_expense_code: "91.02".to_owned(),
            pnl_income_code: "91.01".to_owned(),
            equity_expense_code: "84.02".to_owned(),
            equity_income_code: "84.01".to_owned(),
            payable_code: "60.01".to_owned(),
            receivable_code: "62.01".to_owned(),
            vat_input_code: "19.04".to_owned(),
            vat_output_code: "68.02".to_owned(),
            mgmt_expense_code: "M.EXP".to_owned(),
            mgmt_income_code: "M.REV".to_owned(),
            mgmt_payable_code: "M.AP".to_owned(),
            mgmt_receivable_code: "M.AR".to_owned(),
            mgmt_vat_input_code: "M.VAT_REC".to_owned(),
            mgmt_vat_output_code: "M.VAT_PAY".to_owned(),
        },
    })
}

fn open_host(path: &Path) -> Res<SqliteLifecycleHost> {
    Ok(SqliteLifecycleHost::open(
        path.to_path_buf(),
        &DB_KEY.into(),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?)
}

async fn setup_db(path: &Path) -> Res<SqliteLifecycleHost> {
    let host = open_host(path)?;
    let tx = host.begin_immediate_write().await?;
    let conn = tx.conn()?;
    for spec in baseline_table_specs() {
        let ddl = DualDbDdlCompiler::compile_sqlite_strict(&spec)?;
        conn.execute_batch(&ddl)?;
    }
    apply_data_plane_migrations(conn)?;
    apply_month_close_history_migration(conn)?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS _aifina_authority_state \
         (id INTEGER PRIMARY KEY, active_lineage_id TEXT NOT NULL) STRICT; \
         INSERT OR IGNORE INTO _aifina_authority_state VALUES (1, 'NODE_A');",
    )?;
    let cal_sql =
        seed_weekday_production_calendar_sql("RU", 2026).map_err(|e| format!("cal sql: {e}"))?;
    let pack_sql = seed_month_close_tax_pack_sql();
    conn.execute_batch(&cal_sql)?;
    conn.execute_batch(&pack_sql)?;
    tx.commit()?;
    Ok(host)
}

#[expect(
    clippy::too_many_arguments,
    reason = "test fixture seeds org, dimensions, party, contract, documents, locks, policy, and CoA"
)]
async fn seed_org(
    host: &SqliteLifecycleHost,
    org: &OrgId,
    tenant: &str,
    ctx: &TenantCtx,
    dir_id: &PrefixedUlid,
    art_id: &PrefixedUlid,
    party_id: &PartyId,
    doc_ids: &[DocumentId],
    dec_status: &str,
    dec_epoch: i64,
) -> Res {
    let tx = host.begin_immediate_write().await?;
    let conn = tx.conn()?;
    let jur: String = conn.query_row(
        "SELECT id FROM ref_jurisdiction WHERE code = 'RU' LIMIT 1",
        [],
        |r| r.get(0),
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO core_organization \
         (id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings,tenant_account_id) \
         VALUES (?1,1000,'Test Org',?2,'RUB','LEGAL_ENTITY',1,'ACTIVE','{}',?3)",
        params![org.as_str(), &jur, tenant],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO ref_direction \
         (id, org_id, created_at, name, name_sort_key, is_active, hierarchy_path) \
         VALUES (?1, ?2, 1000, 'Main', 'main', 1, '/')",
        params![dir_id.as_str(), org.as_str()],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO ref_article \
         (org_id, id, name, name_sort_key, is_sensitive, article_kind, nu_deductible_mode, \
          created_at, is_active, parent_path) \
         VALUES (?1, ?2, 'Revenue', 'revenue', 0, 'PNL_REV', 'DEDUCTIBLE_100', 1000, 1, '/')",
        params![org.as_str(), art_id.as_str()],
    )?;
    conn.execute(
        "INSERT INTO party_party \
         (org_id, id, created_at, kind, name, name_sort_key, ext, is_active, is_folder, hierarchy_path) \
         VALUES (?1, ?2, 1000, 'org', 'Buyer LLC', 'buyer llc', '{}', 1, 0, '/')",
        params![org.as_str(), party_id.as_str()],
    )?;
    let contract_id = ulid("ctr", 99)?;
    conn.execute(
        "INSERT INTO cat_contract \
         (org_id, id, created_at, party_id, contract_number, contract_date, currency, is_active) \
         VALUES (?1, ?2, 1000, ?3, 'C-1', '2026-01-01', 'RUB', 1)",
        params![org.as_str(), contract_id.as_str(), party_id.as_str()],
    )?;
    for doc_id in doc_ids {
        conn.execute(
            "INSERT OR IGNORE INTO doc_header \
             (id, org_id, created_at, doc_type, number, doc_date, economic_date, status, currency, \
              total_minor, total_tax_minor, origin, ext, posted_at, posted_by, draft_revision, party_id) \
             VALUES (?1, ?2, 1000, 'SALES_INVOICE', ?3, 1000, '2026-12-30', 'POSTED', 'RUB', 124000, 0, 'manual', '{}', 1000, ?5, 1, ?4)",
            params![doc_id.as_str(), org.as_str(), doc_id.as_str(), party_id.as_str(), ctx.actor_id.as_str()],
        )?;
    }
    conn.execute(
        "INSERT OR IGNORE INTO fin_period_lock \
         (org_id, book_code, period_id, lock_status, lock_epoch, updated_by, updated_at) \
         VALUES (?1, 'RSBU', ?2, ?3, ?4, ?5, 1000)",
        params![
            org.as_str(),
            PERIOD_DEC,
            dec_status,
            dec_epoch,
            ctx.actor_id.as_str()
        ],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO fin_period_lock \
         (org_id, book_code, period_id, lock_status, lock_epoch, updated_by, updated_at) \
         VALUES (?1, 'RSBU', ?2, 'OPEN', 1, ?3, 1000)",
        params![org.as_str(), PERIOD_JAN, ctx.actor_id.as_str()],
    )?;
    let pol_id = PrefixedUlid::generate("cfg")?;
    let pol_jcs = canonicalize_jcs_string(&sample_policy()?)?;
    conn.execute(
        include_str!("../sql/periods/queries/insert_policy.sql"),
        params![
            org.as_str(),
            pol_id.as_str(),
            "2026-01-01",
            1000_i64,
            pol_jcs
        ],
    )?;

    let mut coa = SqliteCoaRepository::new(conn);
    let cfg = CoaLoaderConfig::new(500).map_err(|e| format!("coa cfg: {e:?}"))?;
    CoaProfileLoader::new(&mut coa, &cfg)
        .bootstrap_organization_coa(
            ctx,
            RSBU_COA,
            CurrencyCode::RUB,
            BusinessDate::parse("2024-01-01")?,
            1000,
        )
        .await
        .map_err(|e| format!("bootstrap RSBU: {e:?}"))?;
    CoaProfileLoader::new(&mut coa, &cfg)
        .bootstrap_organization_coa(
            ctx,
            MGMT_COA,
            CurrencyCode::RUB,
            BusinessDate::parse("2024-01-01")?,
            1000,
        )
        .await
        .map_err(|e| format!("bootstrap MGMT: {e:?}"))?;
    tx.commit()?;
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "helper constructs D1 command for late-document SQLite persistence tests"
)]
fn d1_cmd(
    ctx: &TenantCtx,
    doc_id: &DocumentId,
    part_key: &str,
    intent_key: &str,
    econ: &str,
    recv: &str,
    selected: &str,
    epoch: i64,
    doc_ver: &str,
    amount_minor: i64,
    resolution: LateDateResolution,
    policy_version: &str,
    reopen_approval_id: Option<PrefixedUlid>,
) -> Res<LateDocumentDateDecisionCommand> {
    Ok(LateDocumentDateDecisionCommand {
        schema_version: LATE_DATE_DECISION_SCHEMA_V2.into(),
        intent_key: intent_key.into(),
        org_id: ctx.org_id.to_string(),
        actor_id: ctx.actor_id.to_string(),
        book_code: BookScope::Rsbu,
        document_id: doc_id.clone(),
        external_part_key: part_key.into(),
        economic_date: BusinessDate::parse(econ)?,
        received_on: BusinessDate::parse(recv)?,
        selected_date: BusinessDate::parse(selected)?,
        policy_version: policy_version.into(),
        reason: "late shift S confirmed against acquiring".into(),
        expected_period_epoch: epoch,
        expected_document_version: doc_ver.into(),
        amount: rub_wire(amount_minor),
        resolution,
        reopen_approval_id,
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "helper constructs decision-bound posting command for late-document SQLite tests"
)]
fn post_cmd(
    ctx: &TenantCtx,
    doc_id: &DocumentId,
    part_key: &str,
    posting_intent_key: &str,
    decision_id: &PrefixedUlid,
    decision_digest: &str,
    epoch: i64,
    doc_ver: &str,
    amount_minor: i64,
    econ: &str,
    open_date: &str,
    dir_id: &PrefixedUlid,
    art_id: &PrefixedUlid,
    party_id: &PartyId,
    policy_version: &str,
) -> Res<PostLateDocumentByDecisionCommand> {
    Ok(PostLateDocumentByDecisionCommand {
        decision_cmd: LateDocumentPostByDecisionCommand {
            schema_version: LATE_DATE_DECISION_SCHEMA_V2.into(),
            posting_intent_key: posting_intent_key.into(),
            org_id: ctx.org_id.to_string(),
            actor_id: ctx.actor_id.to_string(),
            book_code: BookScope::Rsbu,
            document_id: doc_id.clone(),
            external_part_key: part_key.into(),
            decision_id: decision_id.clone(),
            expected_decision_digest: decision_digest.into(),
            expected_policy_version: policy_version.into(),
            expected_period_epoch: epoch,
            expected_document_version: doc_ver.into(),
            amount: rub_wire(amount_minor),
            reason: "post shift S after separate confirmation".into(),
            recheck_token: "recheck-ok-1".into(),
        },
        economic_date: BusinessDate::parse(econ)?,
        doc_signed_on: BusinessDate::parse(econ)?,
        accepted_on: BusinessDate::parse(econ)?,
        edo_received_on: None,
        first_open_date: BusinessDate::parse(open_date)?,
        vat_amount: None,
        is_buyer: false,
        hot_slots: HotDimensionSlots {
            direction_id: Some(dir_id.clone()),
            article_id: Some(art_id.clone()),
            party_id: Some(party_id.clone()),
            contract_id: Some(ulid("ctr", 99)?),
            ..Default::default()
        },
    })
}

fn count_rows(conn: &Connection, table: &str, org: &OrgId, extra_where: &str) -> Res<i64> {
    let sql = format!("SELECT COUNT(*) FROM {table} WHERE org_id = ?1 {extra_where}");
    Ok(conn.query_row(&sql, params![org.as_str()], |r| r.get(0))?)
}

fn period_lock_state(conn: &Connection, org: &OrgId, period: &str) -> Res<(String, i64)> {
    Ok(conn.query_row(
        "SELECT lock_status, lock_epoch FROM fin_period_lock \
         WHERE org_id = ?1 AND book_code = 'RSBU' AND period_id = ?2",
        params![org.as_str(), period],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

fn revenue_90_credit_minor(conn: &Connection, org: &OrgId, period: &str) -> Res<i64> {
    Ok(conn.query_row(
        "SELECT COALESCE(SUM(CASE WHEN l.side = 'credit' THEN l.amount_minor ELSE -l.amount_minor END), 0) \
         FROM fin_journal_line l \
         JOIN fin_journal_entry e ON e.org_id = l.org_id AND e.id = l.entry_id \
         JOIN fin_account_version v ON v.org_id = l.org_id AND v.id = l.account_version_id \
         WHERE l.org_id = ?1 AND e.book_code = 'RSBU' \
           AND substr(e.occurred_on, 1, 7) = ?2 AND v.code = '90.01.1'",
        params![org.as_str(), period],
        |r| r.get(0),
    )?)
}

async fn run_z162_for_amount(file_name: &str, shift_minor: i64, part_key: &str) -> Res {
    let dir = TempDir::new()?;
    let path = dir.path().join(file_name);
    let org_a = org_id(10);
    let org_b = org_id(20);
    let chief_a = actor_ctx(&org_a, TENANT_A, "builtin.chief_accountant", 1)?;
    let chief_b = actor_ctx(&org_b, TENANT_B, "builtin.chief_accountant", 2)?;
    let dir_id = ulid("dir", 1)?;
    let art_id = ulid("art", 2)?;
    let party_id = PartyId::from_parts(1, 0, 3);
    let doc_id = DocumentId::from_parts(1, 0, 4);
    let doc_b = DocumentId::from_parts(1, 0, 5);

    let host = setup_db(&path).await?;
    seed_org(
        &host,
        &org_a,
        TENANT_A,
        &chief_a,
        &dir_id,
        &art_id,
        &party_id,
        std::slice::from_ref(&doc_id),
        "SOFT_CLOSED",
        2,
    )
    .await?;
    seed_org(
        &host,
        &org_b,
        TENANT_B,
        &chief_b,
        &ulid("dir", 11)?,
        &ulid("art", 12)?,
        &PartyId::from_parts(1, 0, 13),
        std::slice::from_ref(&doc_b),
        "SOFT_CLOSED",
        2,
    )
    .await?;

    // Baseline: prior revenue M1 = 900_000 (posted in December before shift S arrives).
    let base_doc = DocumentId::from_parts(1, 0, 90);
    let base_d1_cmd = d1_cmd(
        &chief_a,
        &base_doc,
        "base-rev-m1",
        "d1-base-m1",
        "2026-12-28",
        "2026-12-28",
        "2026-12-28",
        2,
        "v1",
        -900_000,
        LateDateResolution::AdmitOriginalPeriod,
        "p7",
        None,
    )?;
    let base_d1 = {
        let tx = host.begin_immediate_write().await?;
        let r = execute_record_late_date_decision_sqlite(
            tx.conn()?,
            &chief_a,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            BusinessDate::parse("2027-01-01")?,
            base_d1_cmd,
            NOW_MS - 10_000,
        )
        .map_err(|e| format!("base d1: {:?}", e.problem))?;
        tx.commit()?;
        r.receipt().clone()
    };
    let base_post = post_cmd(
        &chief_a,
        &base_doc,
        "base-rev-m1",
        "post-base-m1",
        &base_d1.decision_id,
        &base_d1.decision_digest,
        2,
        "v1",
        -900_000,
        "2026-12-28",
        "2027-01-01",
        &dir_id,
        &art_id,
        &party_id,
        "p7",
    )?;
    {
        let tx = host.begin_immediate_write().await?;
        execute_post_late_document_with_decision_sqlite(
            tx.conn()?,
            &chief_a,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            base_post,
            NOW_MS - 9_000,
        )
        .map_err(|e| format!("base post: {:?}", e.problem))?;
        tx.commit()?;
    }

    // Autocommit (outside BEGIN IMMEDIATE) must fail closed.
    let raw_conn = Connection::open_in_memory()?;
    let autocommit_err = execute_record_late_date_decision_sqlite(
        &raw_conn,
        &chief_a,
        LateDecisionIntakeGate::Open,
        all_perms(),
        "p7",
        BusinessDate::parse("2027-01-01")?,
        d1_cmd(
            &chief_a,
            &doc_id,
            part_key,
            "d1-autocommit",
            "2026-12-30",
            "2027-01-03",
            "2026-12-30",
            2,
            "v1",
            -shift_minor,
            LateDateResolution::AdmitOriginalPeriod,
            "p7",
            None,
        )?,
        NOW_MS,
    )
    .err()
    .ok_or("autocommit write must fail")?;
    assert_eq!(autocommit_err.problem.status, 500);

    // Two concurrent device sessions submit identical D1 against the single-writer SQLite host.
    // (Opening a second SqliteLifecycleHost on the same path is blocked by `.axlock`, so we verify
    // both: exclusive host file lock AND concurrent BEGIN IMMEDIATE writer serialization.)
    let lock_err = open_host(&path)
        .err()
        .ok_or("second host on same encrypted SQLite path must fail .axlock")?;
    assert!(
        lock_err.to_string().contains("lock contention"),
        "expected .axlock contention, got: {lock_err}"
    );
    let host_arc = std::sync::Arc::new(host);
    let cmd_dev1 = d1_cmd(
        &chief_a,
        &doc_id,
        part_key,
        &format!("d1-{part_key}"),
        "2026-12-30",
        "2027-01-03",
        "2026-12-30",
        2,
        "v1",
        -shift_minor,
        LateDateResolution::AdmitOriginalPeriod,
        "p7",
        None,
    )?;
    let cmd_dev2 = cmd_dev1.clone();
    let open_date = BusinessDate::parse("2027-01-01")?;
    let c1 = chief_a.clone();
    let c2 = chief_a.clone();
    let h1 = std::sync::Arc::clone(&host_arc);
    let h2 = std::sync::Arc::clone(&host_arc);
    let (res1, res2) = tokio::join!(
        async {
            let tx = h1.begin_immediate_write().await?;
            let out = execute_record_late_date_decision_sqlite(
                tx.conn()?,
                &c1,
                LateDecisionIntakeGate::Open,
                all_perms(),
                "p7",
                open_date,
                cmd_dev1,
                NOW_MS,
            )
            .map_err(|e| format!("dev1 d1: {:?}", e.problem))?;
            tx.commit()?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(out)
        },
        async {
            let tx = h2.begin_immediate_write().await?;
            let out = execute_record_late_date_decision_sqlite(
                tx.conn()?,
                &c2,
                LateDecisionIntakeGate::Open,
                all_perms(),
                "p7",
                open_date,
                cmd_dev2,
                NOW_MS + 1,
            )
            .map_err(|e| format!("dev2 d1: {:?}", e.problem))?;
            tx.commit()?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(out)
        }
    );
    let out1 = res1?;
    let out2 = res2?;
    assert_eq!(out1.receipt().decision_id, out2.receipt().decision_id);
    assert_eq!(
        out1.receipt().decision_digest,
        out2.receipt().decision_digest
    );
    assert!(
        matches!(
            (&out1, &out2),
            (
                LateDateDecisionOutcome::Recorded { .. },
                LateDateDecisionOutcome::ReplayedStored { .. }
            ) | (
                LateDateDecisionOutcome::ReplayedStored { .. },
                LateDateDecisionOutcome::Recorded { .. }
            )
        ),
        "exactly one Recorded and one ReplayedStored expected"
    );
    let d1 = out1.receipt().clone();
    assert!(!d1.group_confirmed);
    assert!(d1.posting_group_id.is_none());

    // Different intent_key for same external_part_key -> 409 date_decision_already_exists.
    let dup_part_err = {
        let tx = host_arc.begin_immediate_write().await?;
        let err = execute_record_late_date_decision_sqlite(
            tx.conn()?,
            &chief_a,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            open_date,
            d1_cmd(
                &chief_a,
                &doc_id,
                part_key,
                &format!("d1-{part_key}-other-key"),
                "2026-12-30",
                "2027-01-03",
                "2026-12-30",
                2,
                "v1",
                -shift_minor,
                LateDateResolution::AdmitOriginalPeriod,
                "p7",
                None,
            )?,
            NOW_MS + 2,
        )
        .err()
        .ok_or("second active decision for same external part must fail")?;
        drop(tx);
        err
    };
    assert_eq!(dup_part_err.problem.status, 409);
    assert_eq!(
        dup_part_err.problem.code.as_str(),
        "aifina.ledger.date_decision_already_exists"
    );

    // Same intent_key with tampered payload -> 409 payload_mismatch.
    let tamper_err = {
        let tx = host_arc.begin_immediate_write().await?;
        let err = execute_record_late_date_decision_sqlite(
            tx.conn()?,
            &chief_a,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            open_date,
            d1_cmd(
                &chief_a,
                &doc_id,
                part_key,
                &format!("d1-{part_key}"),
                "2026-12-30",
                "2027-01-03",
                "2026-12-30",
                2,
                "v1",
                -(shift_minor + 1),
                LateDateResolution::AdmitOriginalPeriod,
                "p7",
                None,
            )?,
            NOW_MS + 3,
        )
        .err()
        .ok_or("tampered D1 payload must fail")?;
        drop(tx);
        err
    };
    assert_eq!(tamper_err.problem.status, 409);
    assert_eq!(
        tamper_err.problem.code.as_str(),
        "aifina.idempotency.payload_mismatch"
    );

    // Before separate posting confirmation: 1 D1 for shift S, 0 posting links for shift S,
    // revenue still M1 = 900_000.
    {
        let tx = host_arc.begin_immediate_write().await?;
        let conn = tx.conn()?;
        assert_eq!(
            count_rows(
                conn,
                "fin_late_doc_date_decision",
                &org_a,
                &format!("AND external_part_key = '{part_key}'")
            )?,
            1
        );
        assert_eq!(
            count_rows(
                conn,
                "cmd_receipt",
                &org_a,
                &format!(
                    "AND command_type = '{LATE_DOC_DECIDE_CMD}' AND idempotency_key = 'd1-{part_key}'"
                )
            )?,
            1
        );
        assert_eq!(
            count_rows(
                conn,
                "fin_late_doc_posting_link",
                &org_a,
                &format!("AND external_part_key = '{part_key}'")
            )?,
            0
        );
        assert_eq!(revenue_90_credit_minor(conn, &org_a, PERIOD_DEC)?, 900_000);
        drop(tx);
    }

    // Drop reply + full restart (reopen encrypted SQLite file) and recover D1 receipt.
    drop(h1);
    drop(h2);
    drop(host_arc);
    let restart_start = Instant::now();
    let host_reopened = open_host(&path)?;
    let recovered_d1 = {
        let tx = host_reopened.begin_immediate_write().await?;
        let found = load_late_date_decision_by_intent_key(
            tx.conn()?,
            &chief_a,
            all_perms(),
            &format!("d1-{part_key}"),
        )?
        .ok_or("D1 receipt missing after reopen")?;
        let cross_org = load_late_date_decision_by_intent_key(
            tx.conn()?,
            &chief_b,
            all_perms(),
            &format!("d1-{part_key}"),
        )?;
        assert!(cross_org.is_none());
        drop(tx);
        found
    };
    let d1_recovery_secs = restart_start.elapsed().as_secs_f64();
    assert_eq!(recovered_d1.decision_id, d1.decision_id);
    assert_eq!(recovered_d1.decision_digest, d1.decision_digest);
    assert!(!recovered_d1.group_confirmed);
    assert!(recovered_d1.posting_group_id.is_none());
    eprintln!("Z162({part_key}, shift={shift_minor}) D1 restart recovery: {d1_recovery_secs:.6}s");

    // Reusing D1 intent_key as posting_intent_key must fail.
    let reuse_err = {
        let tx = host_reopened.begin_immediate_write().await?;
        let err = execute_post_late_document_with_decision_sqlite(
            tx.conn()?,
            &chief_a,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            post_cmd(
                &chief_a,
                &doc_id,
                part_key,
                &format!("d1-{part_key}"),
                &recovered_d1.decision_id,
                &recovered_d1.decision_digest,
                2,
                "v1",
                -shift_minor,
                "2026-12-30",
                "2027-01-01",
                &dir_id,
                &art_id,
                &party_id,
                "p7",
            )?,
            NOW_MS + 10,
        )
        .err()
        .ok_or("posting must not reuse D1 intent_key")?;
        drop(tx);
        err
    };
    assert_eq!(reuse_err.problem.status, 409);

    // Separate posting confirmation (net = -shift_minor, 0 VAT -> revenue credit +shift_minor).
    let posting_req = post_cmd(
        &chief_a,
        &doc_id,
        part_key,
        &format!("post-{part_key}"),
        &recovered_d1.decision_id,
        &recovered_d1.decision_digest,
        2,
        "v1",
        -shift_minor,
        "2026-12-30",
        "2027-01-01",
        &dir_id,
        &art_id,
        &party_id,
        "p7",
    )?;
    let posted = {
        let tx = host_reopened.begin_immediate_write().await?;
        let out = execute_post_late_document_with_decision_sqlite(
            tx.conn()?,
            &chief_a,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            posting_req.clone(),
            NOW_MS + 20,
        )
        .map_err(|e| format!("post shift S: {:?}", e.problem))?;
        tx.commit()?;
        out
    };
    assert!(matches!(posted, LateDocumentPostingOutcome::Posted { .. }));
    let post_rcpt = posted.receipt().clone();
    assert_eq!(post_rcpt.net_amount, rub_wire(-shift_minor));
    assert_eq!(post_rcpt.target_period, PERIOD_DEC);

    // Drop posting reply + restart: replay returns same group with 0 new entries.
    drop(host_reopened);
    let post_restart = Instant::now();
    let host_after_post = open_host(&path)?;
    let replayed_post = {
        let tx = host_after_post.begin_immediate_write().await?;
        let out = execute_post_late_document_with_decision_sqlite(
            tx.conn()?,
            &chief_a,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            posting_req,
            NOW_MS + 30,
        )
        .map_err(|e| format!("replay post: {:?}", e.problem))?;
        tx.commit()?;
        out
    };
    let post_recovery_secs = post_restart.elapsed().as_secs_f64();
    assert!(matches!(
        replayed_post,
        LateDocumentPostingOutcome::ReplayedStored { .. }
    ));
    assert_eq!(
        replayed_post.receipt().posting_group_id,
        post_rcpt.posting_group_id
    );
    assert!(replayed_post.receipt().replayed_without_new_posting);
    eprintln!(
        "Z162({part_key}, shift={shift_minor}) posting restart replay: {post_recovery_secs:.6}s"
    );

    // Distinct posting_intent_key for the same external_part_key -> 409, no second group.
    let dup_post_err = {
        let tx = host_after_post.begin_immediate_write().await?;
        let err = execute_post_late_document_with_decision_sqlite(
            tx.conn()?,
            &chief_a,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            post_cmd(
                &chief_a,
                &doc_id,
                part_key,
                &format!("post-{part_key}-second"),
                &recovered_d1.decision_id,
                &recovered_d1.decision_digest,
                2,
                "v1",
                -shift_minor,
                "2026-12-30",
                "2027-01-01",
                &dir_id,
                &art_id,
                &party_id,
                "p7",
            )?,
            NOW_MS + 40,
        )
        .err()
        .ok_or("duplicate external_part posting under new key must fail")?;
        drop(tx);
        err
    };
    assert_eq!(dup_post_err.problem.status, 409);

    // Final invariant verification: 1 link, 1 cmd_receipt, exact delta = shift_minor, tenant isolation.
    {
        let tx = host_after_post.begin_immediate_write().await?;
        let conn = tx.conn()?;
        assert_eq!(
            count_rows(
                conn,
                "fin_late_doc_posting_link",
                &org_a,
                &format!("AND external_part_key = '{part_key}'")
            )?,
            1
        );
        assert_eq!(
            count_rows(
                conn,
                "cmd_receipt",
                &org_a,
                &format!(
                    "AND command_type = '{LATE_DOC_POST_CMD}' AND idempotency_key = 'post-{part_key}'"
                )
            )?,
            1
        );
        assert_eq!(
            revenue_90_credit_minor(conn, &org_a, PERIOD_DEC)?,
            900_000 + shift_minor
        );
        let by_intent = read_late_posting_by_intent_key(
            conn,
            &chief_a,
            all_perms(),
            &format!("post-{part_key}"),
        )?
        .ok_or("missing posting by intent")?;
        let by_part = read_late_posting_link_by_external_part(
            conn,
            &chief_a,
            all_perms(),
            BookScope::Rsbu,
            part_key,
        )?
        .ok_or("missing posting by external part")?;
        assert_eq!(by_intent.posting_group_id, post_rcpt.posting_group_id);
        assert_eq!(by_part.posting_group_id, post_rcpt.posting_group_id);
        assert!(
            read_late_posting_link_by_external_part(
                conn,
                &chief_b,
                all_perms(),
                BookScope::Rsbu,
                part_key,
            )?
            .is_none()
        );
        drop(tx);
    }
    Ok(())
}

#[tokio::test]
async fn z162_concurrent_d1_replay_zero_groups_and_single_posting_after_restart() -> Res {
    run_z162_for_amount("z162_124000.db", 124_000, "shift-S").await?;
    run_z162_for_amount("z162_250000.db", 250_000, "shift-S-alt").await?;
    Ok(())
}

fn period_lock_state_for_book(
    conn: &Connection,
    org: &OrgId,
    book_code: BookScope,
    period: &str,
) -> Res<(String, i64)> {
    Ok(conn.query_row(
        "SELECT lock_status, lock_epoch FROM fin_period_lock \
         WHERE org_id = ?1 AND book_code = ?2 AND period_id = ?3",
        params![org.as_str(), book_code.as_str(), period],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

fn parse_lock_state(raw: &str) -> Res<PeriodLockState> {
    match raw {
        "OPEN" => Ok(PeriodLockState::Open),
        "SOFT_CLOSED" => Ok(PeriodLockState::SoftClosed),
        "HARD_CLOSED" => Ok(PeriodLockState::HardClosed),
        "BFO_APPROVED_SEALED" => Ok(PeriodLockState::BfoApprovedSealed),
        other => Err(format!("unexpected period lock state: {other}").into()),
    }
}

async fn run_z163_for_amount(prefix: &str, shift_minor: i64, org_base: u64) -> Res {
    let dir = TempDir::new()?;
    let org_hard = org_id(org_base);
    let org_bfo = org_id(org_base + 1);
    let org_jan = org_id(org_base + 2);
    let chief_hard = actor_ctx(&org_hard, TENANT_A, "builtin.chief_accountant", 1)?;
    let owner_hard = actor_ctx(&org_hard, TENANT_A, "builtin.owner", 2)?;
    let chief_bfo = actor_ctx(&org_bfo, TENANT_A, "builtin.chief_accountant", 1)?;
    let chief_jan = actor_ctx(&org_jan, TENANT_A, "builtin.chief_accountant", 1)?;
    let dir_id = ulid("dir", 1)?;
    let art_id = ulid("art", 2)?;
    let party_id = PartyId::from_parts(1, 0, 3);
    let doc_id = DocumentId::from_parts(1, 0, 4);
    let open_jan = BusinessDate::parse("2027-01-01")?;

    // Copy 1: HARD_CLOSED -> D1 blocked, same-actor reopen blocked, stale-epoch blocked,
    // two-actor valid reopen -> SOFT_CLOSED -> D1 succeeds with 0 groups.
    let host_hard = setup_db(&dir.path().join(format!("{prefix}_hard.db"))).await?;
    seed_org(
        &host_hard,
        &org_hard,
        TENANT_A,
        &chief_hard,
        &dir_id,
        &art_id,
        &party_id,
        std::slice::from_ref(&doc_id),
        "HARD_CLOSED",
        3,
    )
    .await?;
    {
        let tx = host_hard.begin_immediate_write().await?;
        let conn = tx.conn()?;
        let err = execute_record_late_date_decision_sqlite(
            conn,
            &chief_hard,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            open_jan,
            d1_cmd(
                &chief_hard,
                &doc_id,
                &format!("shift-hard-{prefix}"),
                &format!("d1-hard-{prefix}"),
                "2026-12-30",
                "2027-01-03",
                "2026-12-30",
                3,
                "v1",
                -shift_minor,
                LateDateResolution::AdmitOriginalPeriod,
                "p7",
                None,
            )?,
            NOW_MS,
        )
        .err()
        .ok_or("HARD_CLOSED must refuse AdmitOriginalPeriod")?;
        assert_eq!(err.problem.status, 409);
        assert!(err.handoff.is_some());
        assert_eq!(
            count_rows(conn, "fin_late_doc_date_decision", &org_hard, "")?,
            0
        );
        assert_eq!(
            period_lock_state(conn, &org_hard, PERIOD_DEC)?,
            ("HARD_CLOSED".into(), 3)
        );

        // Same-actor reopen approval must be refused.
        let same_actor_err = metadata::dispatch(
            conn,
            &chief_hard,
            "ledger.period.approve_reopen",
            &json!({
                "bookCode": "RSBU",
                "periodDate": "2026-12-31",
                "expectedEpoch": 3,
                "reason": "self-approval attempt",
                "requesterId": chief_hard.actor_id.to_string(),
            }),
            "reopen-self",
            NOW_MS + 1,
            false,
        )
        .err()
        .ok_or("same-actor reopen approval must fail")?;
        assert_eq!(same_actor_err.status, 403, "{same_actor_err:?}");

        // Second-actor approval with stale epoch must fail.
        let stale_err = metadata::dispatch(
            conn,
            &chief_hard,
            "ledger.period.approve_reopen",
            &json!({
                "bookCode": "RSBU",
                "periodDate": "2026-12-31",
                "expectedEpoch": 2,
                "reason": "stale epoch",
                "requesterId": owner_hard.actor_id.to_string(),
            }),
            "reopen-stale",
            NOW_MS + 2,
            false,
        )
        .err()
        .ok_or("stale epoch reopen approval must fail")?;
        assert_eq!(stale_err.status, 409);

        // Valid two-actor reopen: chief_accountant approves for owner at epoch 3.
        let approval_id = chief_hard.correlation_id.to_string();
        metadata::dispatch(
            conn,
            &chief_hard,
            "ledger.period.approve_reopen",
            &json!({
                "bookCode": "RSBU",
                "periodDate": "2026-12-31",
                "expectedEpoch": 3,
                "reason": "approved correction of shift S",
                "requesterId": owner_hard.actor_id.to_string(),
            }),
            "reopen-ok-approve",
            NOW_MS + 3,
            false,
        )
        .map_err(|e| format!("approve_reopen: {e:?}"))?;
        metadata::dispatch(
            conn,
            &owner_hard,
            "ledger.period.reopen",
            &json!({
                "bookCode": "RSBU",
                "periodDate": "2026-12-31",
                "expectedEpoch": 3,
                "reason": "execute two-actor reopen",
                "approvalId": approval_id,
            }),
            "reopen-ok-exec",
            NOW_MS + 4,
            false,
        )
        .map_err(|e| format!("reopen: {e:?}"))?;
        assert_eq!(
            period_lock_state(conn, &org_hard, PERIOD_DEC)?,
            ("SOFT_CLOSED".into(), 4)
        );
        let d1_after = execute_record_late_date_decision_sqlite(
            conn,
            &chief_hard,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            open_jan,
            d1_cmd(
                &chief_hard,
                &doc_id,
                &format!("shift-hard-{prefix}"),
                &format!("d1-hard-after-reopen-{prefix}"),
                "2026-12-30",
                "2027-01-03",
                "2026-12-30",
                4,
                "v1",
                -shift_minor,
                LateDateResolution::AdmitOriginalPeriod,
                "p7",
                Some(PrefixedUlid::parse(&approval_id)?),
            )?,
            NOW_MS + 5,
        )
        .map_err(|e| format!("d1 after reopen: {:?}", e.problem))?;
        assert!(!d1_after.receipt().group_confirmed);
        assert_eq!(d1_after.receipt().amount.minor, -shift_minor);
        assert_eq!(
            count_rows(conn, "fin_late_doc_posting_link", &org_hard, "")?,
            0
        );
        tx.commit()?;
    }

    // Copy 2: BFO_APPROVED_SEALED excludes D1 admit and reopen completely.
    let host_bfo = setup_db(&dir.path().join(format!("{prefix}_bfo.db"))).await?;
    seed_org(
        &host_bfo,
        &org_bfo,
        TENANT_A,
        &chief_bfo,
        &dir_id,
        &art_id,
        &party_id,
        std::slice::from_ref(&doc_id),
        "BFO_APPROVED_SEALED",
        4,
    )
    .await?;
    {
        let tx = host_bfo.begin_immediate_write().await?;
        let conn = tx.conn()?;
        for res in [
            LateDateResolution::AdmitOriginalPeriod,
            LateDateResolution::RequireReopen,
        ] {
            let err = execute_record_late_date_decision_sqlite(
                conn,
                &chief_bfo,
                LateDecisionIntakeGate::Open,
                all_perms(),
                "p7",
                open_jan,
                d1_cmd(
                    &chief_bfo,
                    &doc_id,
                    &format!("shift-bfo-{prefix}"),
                    &format!("d1-bfo-{prefix}-{res:?}"),
                    "2026-12-30",
                    "2027-01-03",
                    "2026-12-30",
                    4,
                    "v1",
                    -shift_minor,
                    res,
                    "p7",
                    None,
                )?,
                NOW_MS,
            )
            .err()
            .ok_or("BFO_APPROVED_SEALED must refuse admit/reopen")?;
            assert_eq!(err.problem.status, 409);
            assert_eq!(
                err.problem.code.as_str(),
                "aifina.ledger.sealed_bfo_immutable"
            );
        }
        assert_eq!(
            count_rows(conn, "fin_late_doc_date_decision", &org_bfo, "")?,
            0
        );
        assert_eq!(
            period_lock_state(conn, &org_bfo, PERIOD_DEC)?,
            ("BFO_APPROVED_SEALED".into(), 4)
        );
        drop(tx);
    }

    // Copy 3: Cross-year RedirectOpenPeriod on HARD_CLOSED December is refused without touching
    // December; on SOFT_CLOSED December it posts explicitly in 2027-01 while leaving 2026-12 untouched.
    let host_jan = setup_db(&dir.path().join(format!("{prefix}_jan.db"))).await?;
    seed_org(
        &host_jan,
        &org_jan,
        TENANT_A,
        &chief_jan,
        &dir_id,
        &art_id,
        &party_id,
        std::slice::from_ref(&doc_id),
        "HARD_CLOSED",
        3,
    )
    .await?;
    let org_jan_soft = org_id(org_base + 3);
    let chief_jan_soft = actor_ctx(&org_jan_soft, TENANT_A, "builtin.chief_accountant", 1)?;
    seed_org(
        &host_jan,
        &org_jan_soft,
        TENANT_A,
        &chief_jan_soft,
        &dir_id,
        &art_id,
        &party_id,
        std::slice::from_ref(&doc_id),
        "SOFT_CLOSED",
        2,
    )
    .await?;
    {
        let tx = host_jan.begin_immediate_write().await?;
        let conn = tx.conn()?;
        // Silent date mismatch (selected != first_open_date) must fail.
        let silent_err = execute_record_late_date_decision_sqlite(
            conn,
            &chief_jan,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            open_jan,
            d1_cmd(
                &chief_jan,
                &doc_id,
                &format!("shift-jan-{prefix}"),
                &format!("d1-jan-silent-{prefix}"),
                "2026-12-30",
                "2027-01-03",
                "2027-01-05",
                3,
                "v1",
                -shift_minor,
                LateDateResolution::RedirectOpenPeriod,
                "p7",
                None,
            )?,
            NOW_MS,
        )
        .err()
        .ok_or("silent date move must fail")?;
        assert_eq!(silent_err.problem.status, 422);

        // HARD_CLOSED across fiscal year boundary refuses D1 redirect without mutating Dec.
        let cross_year_err = execute_record_late_date_decision_sqlite(
            conn,
            &chief_jan,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            open_jan,
            d1_cmd(
                &chief_jan,
                &doc_id,
                &format!("shift-jan-hard-{prefix}"),
                &format!("d1-jan-hard-{prefix}"),
                "2026-12-30",
                "2027-01-03",
                "2027-01-01",
                3,
                "v1",
                -shift_minor,
                LateDateResolution::RedirectOpenPeriod,
                "p7",
                None,
            )?,
            NOW_MS + 1,
        )
        .err()
        .ok_or("HARD_CLOSED cross-year redirect must be refused at D1")?;
        assert_eq!(cross_year_err.problem.status, 409);
        assert_eq!(
            cross_year_err.problem.code.as_str(),
            "aifina.ledger.invalid_date_decision"
        );
        assert_eq!(
            count_rows(conn, "fin_late_doc_date_decision", &org_jan, "")?,
            0
        );
        assert_eq!(revenue_90_credit_minor(conn, &org_jan, PERIOD_DEC)?, 0);
        assert_eq!(revenue_90_credit_minor(conn, &org_jan, PERIOD_JAN)?, 0);
        assert_eq!(
            period_lock_state(conn, &org_jan, PERIOD_DEC)?,
            ("HARD_CLOSED".into(), 3)
        );

        // SOFT_CLOSED explicit redirect to open January posts into 2027-01 leaving 2026-12 unchanged.
        for (idx, yr, as_of) in [(77, 2026_i64, "2026-12-31"), (78, 2027_i64, "2027-01-01")] {
            conn.execute(
                include_str!("../sql/periods/queries/insert_fiscal_state.sql"),
                params![
                    ulid("tax", idx)?.as_str(),
                    org_jan_soft.as_str(),
                    1000_i64,
                    "PROFIT_TAX_BASE",
                    yr,
                    as_of,
                    900_000_i64,
                    "RUB"
                ],
            )?;
        }
        let d1_soft = execute_record_late_date_decision_sqlite(
            conn,
            &chief_jan_soft,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            open_jan,
            d1_cmd(
                &chief_jan_soft,
                &doc_id,
                &format!("shift-jan-soft-{prefix}"),
                &format!("d1-jan-soft-{prefix}"),
                "2026-12-30",
                "2027-01-03",
                "2027-01-01",
                2,
                "v1",
                -shift_minor,
                LateDateResolution::RedirectOpenPeriod,
                "p7",
                None,
            )?,
            NOW_MS + 3,
        )
        .map_err(|e| format!("d1 redirect soft jan: {:?}", e.problem))?
        .receipt()
        .clone();
        assert_eq!(d1_soft.target_period, PERIOD_JAN);
        let post_soft = execute_post_late_document_with_decision_sqlite(
            conn,
            &chief_jan_soft,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            post_cmd(
                &chief_jan_soft,
                &doc_id,
                &format!("shift-jan-soft-{prefix}"),
                &format!("post-jan-soft-{prefix}"),
                &d1_soft.decision_id,
                &d1_soft.decision_digest,
                2,
                "v1",
                -shift_minor,
                "2026-12-30",
                "2027-01-01",
                &dir_id,
                &art_id,
                &party_id,
                "p7",
            )?,
            NOW_MS + 4,
        )
        .map_err(|e| format!("post redirect soft jan: {:?}", e.problem))?;
        assert_eq!(post_soft.receipt().target_period, PERIOD_JAN);
        assert_eq!(revenue_90_credit_minor(conn, &org_jan_soft, PERIOD_DEC)?, 0);
        assert_eq!(
            revenue_90_credit_minor(conn, &org_jan_soft, PERIOD_JAN)?,
            shift_minor
        );
        assert_eq!(
            period_lock_state(conn, &org_jan_soft, PERIOD_DEC)?,
            ("SOFT_CLOSED".into(), 2)
        );
        tx.commit()?;
    }
    println!("Z163_OK amount_minor={shift_minor} prefix={prefix}");
    Ok(())
}

#[tokio::test]
async fn z163_hard_closed_bfo_sealed_two_actor_reopen_and_january_redirect() -> Res {
    run_z163_for_amount("z163_124", 124_000, 31).await?;
    run_z163_for_amount("z163_250", 250_000, 51).await?;
    Ok(())
}

async fn run_z166_for_amount(prefix: &str, shift_minor: i64, org_n: u64) -> Res {
    let dir = TempDir::new()?;
    let path = dir.path().join(format!("{prefix}.db"));
    let org = org_id(org_n);
    let chief = actor_ctx(&org, TENANT_A, "builtin.chief_accountant", 1)?;
    let dir_id = ulid("dir", 1)?;
    let art_id = ulid("art", 2)?;
    let party_id = PartyId::from_parts(1, 0, 3);
    let doc_id = DocumentId::from_parts(1, 0, 4);
    let doc_gate = DocumentId::from_parts(1, 0, 5);
    let open_jan = BusinessDate::parse("2027-01-01")?;
    let part_key = format!("shift-{prefix}");
    let d1_key = format!("d1-{prefix}-ok");
    let post_key = format!("post-{prefix}-ok");

    let host = setup_db(&path).await?;
    seed_org(
        &host,
        &org,
        TENANT_A,
        &chief,
        &dir_id,
        &art_id,
        &party_id,
        &[doc_id.clone(), doc_gate.clone()],
        "SOFT_CLOSED",
        2,
    )
    .await?;

    // Second device submits deferred edit with stale epoch 1 after close bumped epoch to 2.
    let stale = {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        let err = execute_record_late_date_decision_sqlite(
            conn,
            &chief,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            open_jan,
            d1_cmd(
                &chief,
                &doc_id,
                &part_key,
                &format!("d1-{prefix}-stale"),
                "2026-12-30",
                "2027-01-03",
                "2026-12-30",
                1,
                "v1",
                -shift_minor,
                LateDateResolution::AdmitOriginalPeriod,
                "p7",
                None,
            )?,
            NOW_MS,
        )
        .err()
        .ok_or("stale epoch from second device must fail")?;
        assert_eq!(count_rows(conn, "fin_journal_entry", &org, "")?, 0);
        drop(tx);
        err
    };
    assert_eq!(stale.problem.status, 409);
    assert!(stale.handoff.is_some());

    // Record valid D1 decision, then build comparison view from real SQLite reads (not literal).
    let d1 = {
        let tx = host.begin_immediate_write().await?;
        let out = execute_record_late_date_decision_sqlite(
            tx.conn()?,
            &chief,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            open_jan,
            d1_cmd(
                &chief,
                &doc_id,
                &part_key,
                &d1_key,
                "2026-12-30",
                "2027-01-03",
                "2026-12-30",
                2,
                "v2",
                -shift_minor,
                LateDateResolution::AdmitOriginalPeriod,
                "p7",
                None,
            )?,
            NOW_MS + 1,
        )
        .map_err(|e| format!("d1 z166: {:?}", e.problem))?;
        tx.commit()?;
        out.receipt().clone()
    };
    {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        let stored_d1 = load_late_date_decision_by_intent_key(conn, &chief, all_perms(), &d1_key)?
            .ok_or("stored D1 must be read back from SQLite for comparison")?;
        let (state_raw, _) = period_lock_state(conn, &org, PERIOD_DEC)?;
        let cmp = lookup_decision_for_comparison(
            chief.org_id.as_str(),
            all_perms(),
            &stored_d1.org_id,
            &stored_d1.document_id,
            &stored_d1.external_part_key,
            "v1",
            &stored_d1.expected_document_version,
            Some(&stored_d1),
            parse_lock_state(&state_raw)?,
        )?;
        assert_eq!(cmp.local_version, "v1");
        assert_eq!(cmp.confirmed_version, "v2");
        assert_eq!(cmp.decision_id.as_ref(), Some(&d1.decision_id));
        assert_eq!(
            cmp.resolution,
            Some(LateDateResolution::AdmitOriginalPeriod)
        );
        assert_eq!(cmp.period_state, PeriodLockState::SoftClosed);
        assert_eq!(cmp.allowed_next_action, "post_with_decision_ref");

        let cmp_revoked = lookup_decision_for_comparison(
            chief.org_id.as_str(),
            revoked_source_perms(),
            &stored_d1.org_id,
            &stored_d1.document_id,
            &stored_d1.external_part_key,
            "v1",
            &stored_d1.expected_document_version,
            Some(&stored_d1),
            parse_lock_state(&state_raw)?,
        )
        .err()
        .ok_or("revoked access must close comparison view")?;
        assert_eq!(cmp_revoked.status, 403);
        assert_eq!(
            cmp_revoked.code.as_str(),
            "aifina.ledger.source_access_revoked"
        );
        drop(tx);
    }

    let z166_post_cmd = post_cmd(
        &chief,
        &doc_id,
        &part_key,
        &post_key,
        &d1.decision_id,
        &d1.decision_digest,
        2,
        "v2",
        -shift_minor,
        "2026-12-30",
        "2027-01-01",
        &dir_id,
        &art_id,
        &party_id,
        "p7",
    )?;

    // Revoked source access closes details (403) without leaking receipt contents.
    let first_post = {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        let r1 =
            load_late_date_decision_by_intent_key(conn, &chief, revoked_source_perms(), &d1_key)
                .err()
                .ok_or("revoked access must close D1 read")?;
        assert_eq!(r1.status, 403);
        assert_eq!(r1.code.as_str(), "aifina.ledger.source_access_revoked");
        let r2 = read_late_posting_by_intent_key(conn, &chief, revoked_source_perms(), &post_key)
            .err()
            .ok_or("revoked access must close posting read")?;
        assert_eq!(r2.status, 403);
        let r3 = read_late_posting_link_by_external_part(
            conn,
            &chief,
            revoked_source_perms(),
            BookScope::Rsbu,
            &part_key,
        )
        .err()
        .ok_or("revoked access must close link read")?;
        assert_eq!(r3.status, 403);

        // Post once while gate is Open.
        let posted = execute_post_late_document_with_decision_sqlite(
            conn,
            &chief,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            z166_post_cmd.clone(),
            NOW_MS + 2,
        )
        .map_err(|e| format!("post z166: {:?}", e.problem))?;
        tx.commit()?;
        posted.receipt().clone()
    };

    // Reopen DB file: replay with revoked access must return 403 (J10B-03), then replay with
    // restored rights returns ReplayedStored without a new posting group.
    drop(host);
    let host_rb = open_host(&path)?;
    {
        let tx = host_rb.begin_immediate_write().await?;
        let conn = tx.conn()?;
        let t_replay = Instant::now();
        let revoked_replay_err = execute_post_late_document_with_decision_sqlite(
            conn,
            &chief,
            LateDecisionIntakeGate::Open,
            revoked_source_perms(),
            "p7",
            z166_post_cmd.clone(),
            NOW_MS + 3,
        )
        .err()
        .ok_or("revoked access must refuse replay of posting intent key")?;
        assert_eq!(revoked_replay_err.problem.status, 403);
        assert_eq!(
            revoked_replay_err.problem.code.as_str(),
            "aifina.ledger.source_access_revoked"
        );

        let replayed = execute_post_late_document_with_decision_sqlite(
            conn,
            &chief,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            z166_post_cmd,
            NOW_MS + 4,
        )
        .map_err(|e| format!("replay post z166: {:?}", e.problem))?;
        let replay_secs = t_replay.elapsed().as_secs_f64();
        match replayed {
            LateDocumentPostingOutcome::ReplayedStored { receipt } => {
                assert!(receipt.replayed_without_new_posting);
                assert_eq!(receipt.posting_group_id, first_post.posting_group_id);
                assert_eq!(receipt.net_amount.minor, -shift_minor);
            }
            LateDocumentPostingOutcome::Posted { .. } => {
                return Err("restart replay must not create a second posting".into());
            }
        }
        assert_eq!(count_rows(conn, "fin_late_doc_posting_link", &org, "")?, 1);
        assert_eq!(
            revenue_90_credit_minor(conn, &org, PERIOD_DEC)?,
            shift_minor
        );
        println!("Z166_REPLAY_OK amount_minor={shift_minor} replay_secs={replay_secs:.6}");

        // Rollback gate Closed: new D1 and new postings return 503 with 0 mutations,
        // while compatible reads remain available.
        let gate_d1_err = execute_record_late_date_decision_sqlite(
            conn,
            &chief,
            LateDecisionIntakeGate::Closed,
            all_perms(),
            "p7",
            open_jan,
            d1_cmd(
                &chief,
                &doc_gate,
                &format!("shift-gate-{prefix}"),
                &format!("d1-gate-closed-{prefix}"),
                "2026-12-30",
                "2027-01-03",
                "2026-12-30",
                2,
                "v1",
                -shift_minor,
                LateDateResolution::AdmitOriginalPeriod,
                "p7",
                None,
            )?,
            NOW_MS + 5,
        )
        .err()
        .ok_or("Closed gate must refuse new D1")?;
        assert_eq!(gate_d1_err.problem.status, 503);
        assert_eq!(
            gate_d1_err.problem.code.as_str(),
            "aifina.ledger.late_decisions_disabled"
        );

        let gate_post_err = execute_post_late_document_with_decision_sqlite(
            conn,
            &chief,
            LateDecisionIntakeGate::Closed,
            all_perms(),
            "p7",
            post_cmd(
                &chief,
                &doc_id,
                &part_key,
                &format!("post-gate-closed-{prefix}"),
                &d1.decision_id,
                &d1.decision_digest,
                2,
                "v2",
                -shift_minor,
                "2026-12-30",
                "2027-01-01",
                &dir_id,
                &art_id,
                &party_id,
                "p7",
            )?,
            NOW_MS + 6,
        )
        .err()
        .ok_or("Closed gate must refuse new postings")?;
        assert_eq!(gate_post_err.problem.status, 503);

        // Compatible reads remain intact under Closed gate.
        let rd1 = load_late_date_decision_by_intent_key(conn, &chief, all_perms(), &d1_key)?
            .ok_or("D1 must stay readable during rollback")?;
        let rp = read_late_posting_by_intent_key(conn, &chief, all_perms(), &post_key)?
            .ok_or("posting must stay readable during rollback")?;
        let rlink = read_late_posting_link_by_external_part(
            conn,
            &chief,
            all_perms(),
            BookScope::Rsbu,
            &part_key,
        )?
        .ok_or("link must stay readable during rollback")?;
        assert_eq!(rd1.decision_id, d1.decision_id);
        assert_eq!(rd1.amount.minor, -shift_minor);
        assert_eq!(rp.posting_group_id, rlink.posting_group_id);
        assert_eq!(rp.net_amount.minor, -shift_minor);
        assert_eq!(count_rows(conn, "fin_late_doc_date_decision", &org, "")?, 1);
        assert_eq!(count_rows(conn, "fin_late_doc_posting_link", &org, "")?, 1);

        // Tampered cmd_receipt digest detection fails closed with 409.
        let bad_hash = jcs_sha256_hex(&json!({"tampered": true}))?;
        let tampered_json = rd1.to_jcs()?.replace(&d1.decision_digest, &bad_hash);
        conn.execute(
            "UPDATE cmd_receipt SET result_json = ?1 WHERE org_id = ?2 AND idempotency_key = ?3",
            params![tampered_json, org.as_str(), d1_key],
        )?;
        let digest_err = load_late_date_decision_by_intent_key(conn, &chief, all_perms(), &d1_key)
            .err()
            .ok_or("tampered cmd_receipt must fail digest check")?;
        assert_eq!(digest_err.status, 409);
        assert_eq!(
            digest_err.code.as_str(),
            "aifina.ledger.date_decision_digest_mismatch"
        );
        drop(tx);
    }
    Ok(())
}

#[tokio::test]
async fn z166_deferred_edit_revoked_access_tamper_and_intake_gate_rollback() -> Res {
    run_z166_for_amount("z166_124", 124_000, 41).await?;
    run_z166_for_amount("z166_250", 250_000, 61).await?;
    Ok(())
}

#[tokio::test]
async fn d1_rejects_deferred_tx_rolls_back_savepoint_and_checks_target_book_code() -> Res {
    let dir = TempDir::new()?;
    let org = org_id(71);
    let chief = actor_ctx(&org, TENANT_A, "builtin.chief_accountant", 1)?;
    let dir_id = ulid("dir", 1)?;
    let art_id = ulid("art", 2)?;
    let party_id = PartyId::from_parts(1, 0, 3);
    let doc_id = DocumentId::from_parts(1, 0, 4);
    let open_jan = BusinessDate::parse("2027-01-01")?;

    // 1. BEGIN DEFERRED must be rejected by both D1 write entry points (not just autocommit).
    {
        let raw_conn = Connection::open_in_memory()?;
        raw_conn.execute_batch("BEGIN DEFERRED;")?;
        assert!(
            !raw_conn.is_autocommit(),
            "sanity: BEGIN DEFERRED disables autocommit"
        );
        let d1_deferred_err = execute_record_late_date_decision_sqlite(
            &raw_conn,
            &chief,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            open_jan,
            d1_cmd(
                &chief,
                &doc_id,
                "shift-deferred",
                "d1-deferred",
                "2026-12-30",
                "2027-01-03",
                "2026-12-30",
                2,
                "v1",
                -124_000,
                LateDateResolution::AdmitOriginalPeriod,
                "p7",
                None,
            )?,
            NOW_MS,
        )
        .err()
        .ok_or("BEGIN DEFERRED must be refused by execute_record_late_date_decision_sqlite")?;
        assert_eq!(d1_deferred_err.problem.status, 500);
        assert!(
            d1_deferred_err.problem.detail.contains("BEGIN IMMEDIATE"),
            "unexpected detail: {}",
            d1_deferred_err.problem.detail
        );

        let dummy_dec = ulid("cfg", 701)?;
        let post_deferred_err = execute_post_late_document_with_decision_sqlite(
            &raw_conn,
            &chief,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            post_cmd(
                &chief,
                &doc_id,
                "shift-deferred",
                "post-deferred",
                &dummy_dec,
                RULE_SHA,
                2,
                "v1",
                -124_000,
                "2026-12-30",
                "2027-01-01",
                &dir_id,
                &art_id,
                &party_id,
                "p7",
            )?,
            NOW_MS,
        )
        .err()
        .ok_or(
            "BEGIN DEFERRED must be refused by execute_post_late_document_with_decision_sqlite",
        )?;
        assert_eq!(post_deferred_err.problem.status, 500);
        assert!(
            post_deferred_err.problem.detail.contains("BEGIN IMMEDIATE"),
            "unexpected detail: {}",
            post_deferred_err.problem.detail
        );
        raw_conn.execute_batch("ROLLBACK;")?;
    }

    // 2. SAVEPOINT rollback inside an open BEGIN IMMEDIATE transaction leaves 0 orphan rows
    //    when cmd_receipt insertion fails after decision insert or after journal seal_group.
    let host = setup_db(&dir.path().join("j11b_guards.db")).await?;
    seed_org(
        &host,
        &org,
        TENANT_A,
        &chief,
        &dir_id,
        &art_id,
        &party_id,
        std::slice::from_ref(&doc_id),
        "SOFT_CLOSED",
        2,
    )
    .await?;
    {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        // Pre-seed conflicting cmd_receipt for D1 so insert_cmd_receipt fails AFTER decision insert.
        conn.execute(
            "INSERT INTO cmd_receipt \
             (id, org_id, command_type, idempotency_key, payload_sha256, status, status_code, \
              result_json, created_at, updated_at) \
             VALUES (?1, ?2, ?3, 'd1-sp-fail', ?4, 'COMPLETED', 200, '{}', ?5, ?5)",
            params![
                ulid("rcp", 901)?.as_str(),
                org.as_str(),
                LATE_DOC_DECIDE_CMD,
                PACK_SHA,
                NOW_MS
            ],
        )?;
        let sp_d1_err = execute_record_late_date_decision_sqlite(
            conn,
            &chief,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            open_jan,
            d1_cmd(
                &chief,
                &doc_id,
                "shift-sp-d1",
                "d1-sp-fail",
                "2026-12-30",
                "2027-01-03",
                "2026-12-30",
                2,
                "v1",
                -124_000,
                LateDateResolution::AdmitOriginalPeriod,
                "p7",
                None,
            )?,
            NOW_MS + 1,
        )
        .err()
        .ok_or("conflicting cmd_receipt must fail D1 persistence")?;
        assert_eq!(sp_d1_err.problem.status, 500);
        // Same open transaction: decision row MUST have been rolled back by sp_late_doc_decide.
        assert_eq!(count_rows(conn, "fin_late_doc_date_decision", &org, "")?, 0);

        // Record a valid D1 decision, then pre-seed conflicting cmd_receipt for posting so
        // insert_cmd_receipt fails AFTER seal_group and record_late_doc_posting_link.
        let valid_d1 = execute_record_late_date_decision_sqlite(
            conn,
            &chief,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            open_jan,
            d1_cmd(
                &chief,
                &doc_id,
                "shift-sp-post",
                "d1-sp-valid",
                "2026-12-30",
                "2027-01-03",
                "2026-12-30",
                2,
                "v1",
                -124_000,
                LateDateResolution::AdmitOriginalPeriod,
                "p7",
                None,
            )?,
            NOW_MS + 2,
        )
        .map_err(|e| format!("valid d1 for savepoint test: {:?}", e.problem))?
        .receipt()
        .clone();
        conn.execute(
            "INSERT INTO cmd_receipt \
             (id, org_id, command_type, idempotency_key, payload_sha256, status, status_code, \
              result_json, created_at, updated_at) \
             VALUES (?1, ?2, ?3, 'post-sp-fail', ?4, 'COMPLETED', 200, '{}', ?5, ?5)",
            params![
                ulid("rcp", 902)?.as_str(),
                org.as_str(),
                LATE_DOC_POST_CMD,
                PACK_SHA,
                NOW_MS + 3
            ],
        )?;
        let sp_post_err = execute_post_late_document_with_decision_sqlite(
            conn,
            &chief,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            post_cmd(
                &chief,
                &doc_id,
                "shift-sp-post",
                "post-sp-fail",
                &valid_d1.decision_id,
                &valid_d1.decision_digest,
                2,
                "v1",
                -124_000,
                "2026-12-30",
                "2027-01-01",
                &dir_id,
                &art_id,
                &party_id,
                "p7",
            )?,
            NOW_MS + 4,
        )
        .err()
        .ok_or("conflicting cmd_receipt must fail posting persistence")?;
        assert_eq!(sp_post_err.problem.status, 500);
        // Same open transaction: BOTH journal group and posting link MUST be rolled back.
        assert_eq!(count_rows(conn, "fin_journal_entry", &org, "")?, 0);
        assert_eq!(count_rows(conn, "fin_late_doc_posting_link", &org, "")?, 0);

        // 3. Target book_code check (J11B-02 / J11A-01): MGMT book_code rejected 422,
        //    and HARD_CLOSED MGMT blocks RSBU AdmitOriginalPeriod with 409 (no silent shift).
        conn.execute(
            "INSERT OR REPLACE INTO fin_period_lock \
             (org_id, book_code, period_id, lock_status, lock_epoch, updated_by, updated_at) \
             VALUES (?1, 'MGMT', ?2, 'HARD_CLOSED', 5, ?3, 1000)",
            params![org.as_str(), PERIOD_DEC, chief.actor_id.as_str()],
        )?;
        assert_eq!(
            period_lock_state_for_book(conn, &org, BookScope::Mgmt, PERIOD_DEC)?,
            ("HARD_CLOSED".into(), 5)
        );
        let mut mgmt_cmd = post_cmd(
            &chief,
            &doc_id,
            "shift-sp-post",
            "post-mgmt-blocked",
            &valid_d1.decision_id,
            &valid_d1.decision_digest,
            2,
            "v1",
            -124_000,
            "2026-12-30",
            "2027-01-01",
            &dir_id,
            &art_id,
            &party_id,
            "p7",
        )?;
        mgmt_cmd.decision_cmd.book_code = BookScope::Mgmt;
        let mgmt_err = execute_post_late_document_with_decision_sqlite(
            conn,
            &chief,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            mgmt_cmd,
            NOW_MS + 5,
        )
        .err()
        .ok_or("MGMT book_code must be rejected without RSBU soft override")?;
        assert_eq!(mgmt_err.problem.status, 422);
        assert_eq!(mgmt_err.problem.code, "aifina.validation.invalid_payload");

        let rsbu_mgmt_hard_err = execute_post_late_document_with_decision_sqlite(
            conn,
            &chief,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            post_cmd(
                &chief,
                &doc_id,
                "shift-sp-post",
                "post-rsbu-mgmt-hard",
                &valid_d1.decision_id,
                &valid_d1.decision_digest,
                2,
                "v1",
                -124_000,
                "2026-12-30",
                "2027-01-01",
                &dir_id,
                &art_id,
                &party_id,
                "p7",
            )?,
            NOW_MS + 6,
        )
        .err()
        .ok_or("HARD_CLOSED MGMT must refuse RSBU AdmitOriginalPeriod")?;
        assert_eq!(rsbu_mgmt_hard_err.problem.status, 409);
        assert_eq!(
            rsbu_mgmt_hard_err.problem.code,
            "aifina.ledger.period_closed"
        );
        assert_eq!(count_rows(conn, "fin_journal_entry", &org, "")?, 0);
        assert_eq!(count_rows(conn, "fin_late_doc_posting_link", &org, "")?, 0);
        drop(tx);
    }
    Ok(())
}
