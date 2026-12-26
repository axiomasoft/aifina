//! Live PostgreSQL 19 `FORCE RLS` integration tests for `J11a`:
//! atomic `D1` late-document date decision + `cmd_receipt` persistence, concurrent two-device
//! replay producing exactly 1 decision and 0 posting groups before confirmation, separate
//! decision-bound posting (`net = -124_000`, `0` VAT), restart recovery by original keys,
//! `HARD_CLOSED`/`BFO_APPROVED_SEALED`/two-actor reopen/January redirect (`Z163`),
//! revoked-access refusal (`403`), and `LateDecisionIntakeGate::Closed` rollback (`Z166`).
#![forbid(unsafe_code)]

#[expect(
    dead_code,
    reason = "reused PG19 testcontainer helper exposes src_db for multi-db cloning tests"
)]
#[path = "support/pg_databases.rs"]
mod pg_databases;
pub mod support;

use std::time::Instant;

use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, DocumentId, Money, OrgId,
    PartyId, PrefixedUlid, SessionId, TenantCtx, TenantId, WireMoney, jcs_sha256_hex,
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
};
use aifina_ledger::domain::periods::statutory_policy::{
    PinnedStatutoryPolicy, StatutoryAccountRoles,
};
use aifina_store_pg::{
    TenantPrologueCtx,
    adapters::{
        coa::PgCoaRepository,
        month_close::{apply_month_close_history_migration, apply_month_close_migration},
        periods::{
            LATE_DOC_DECIDE_CMD, LATE_DOC_POST_CMD, LateDecisionIntakeGate,
            execute_post_late_document_with_decision_pg, execute_record_late_date_decision_pg,
            load_late_date_decision_by_intent_key, read_late_posting_by_intent_key,
            read_late_posting_link_by_external_part,
        },
    },
    begin_read_tx, begin_write_tx,
};
use aifina_testkit::month_close_fixtures::{
    seed_month_close_tax_pack_sql, seed_weekday_production_calendar_sql,
};
use pg_databases::TestDatabases;
use serde_json::json;
use sqlx::{AssertSqlSafe, PgPool, postgres::PgPoolOptions};
use support::metadata_database::{apply_dp_ddl, seed_pg_org_and_accounts};

type Res<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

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

fn rub_money(minor: i64) -> Res<Money> {
    Ok(Money::new(minor, CurrencyCode::RUB)?)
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

fn prologue(ctx: &TenantCtx) -> TenantPrologueCtx {
    TenantPrologueCtx {
        org_id: ctx.org_id.to_string(),
        tenant_id: ctx.tenant_id.to_string(),
        actor_id: ctx.actor_id.to_string(),
        active_persona: ctx.active_role_id.clone(),
        visible_direction_ids: ctx.visible_direction_ids.clone(),
        read_sensitive: ctx.read_sensitive,
        sandbox: false,
        placement_epoch: 1,
    }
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

async fn setup_db(db_name: &'static str) -> Res<(TestDatabases, PgPool, PgPool)> {
    let dbs = TestDatabases::create("aifina_j11a_pg", db_name, None, async |pool| {
        apply_dp_ddl(pool).await?;
        apply_month_close_migration(pool)
            .await
            .map_err(|e| e.to_string())?;
        apply_month_close_history_migration(pool)
            .await
            .map_err(|e| e.to_string())?;
        let cal_sql = seed_weekday_production_calendar_sql("RU", 2026)
            .map_err(|e| format!("cal sql: {e}"))?;
        let pack_sql = seed_month_close_tax_pack_sql();
        let mut atx = pool.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *atx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::raw_sql(AssertSqlSafe(cal_sql))
            .execute(&mut *atx)
            .await
            .map_err(|e| format!("cal seed: {e}"))?;
        sqlx::raw_sql(AssertSqlSafe(pack_sql))
            .execute(&mut *atx)
            .await
            .map_err(|e| format!("pack seed: {e}"))?;
        atx.commit().await.map_err(|e| e.to_string())?;
        Ok(())
    })
    .await
    .map_err(|e| format!("create test pg19 db: {e}"))?;
    let admin = dbs.superuser(db_name).await?;
    let runtime = PgPoolOptions::new()
        .max_connections(6)
        .connect(&dbs.dsn(db_name, "aifina_runtime", "aifina_rt_pw"))
        .await?;
    Ok((dbs, admin, runtime))
}

#[expect(
    clippy::too_many_arguments,
    reason = "test fixture seeds org, reference rows, documents, period locks, and statutory policy"
)]
async fn seed_org(
    admin: &PgPool,
    runtime: &PgPool,
    org: &OrgId,
    tenant: &str,
    ctx: &TenantCtx,
    dir_id: &PrefixedUlid,
    art_id: &PrefixedUlid,
    party_id: &PrefixedUlid,
    doc_ids: &[PrefixedUlid],
    dec_status: &str,
    dec_epoch: i64,
) -> Res {
    seed_pg_org_and_accounts(admin, tenant, org.as_str(), 1, "ACTIVE", false)
        .await
        .map_err(|e| format!("seed org: {e}"))?;
    let mut atx = admin.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *atx)
        .await?;
    sqlx::query("UPDATE public.core_organization SET functional_currency = 'RUB' WHERE id = $1")
        .bind(org.as_str())
        .execute(&mut *atx)
        .await?;
    sqlx::query(
        "INSERT INTO public.ref_direction \
         (id, org_id, created_at, name, name_sort_key, is_active, hierarchy_path) \
         VALUES ($1, $2, 1000, 'Main', 'main', TRUE, '/') ON CONFLICT DO NOTHING",
    )
    .bind(dir_id.as_str())
    .bind(org.as_str())
    .execute(&mut *atx)
    .await?;
    sqlx::query(
        "INSERT INTO public.ref_article \
         (org_id, id, name, name_sort_key, is_sensitive, article_kind, nu_deductible_mode, \
          created_at, is_active, parent_path) \
         VALUES ($1, $2, 'Revenue', 'revenue', FALSE, 'PNL_REV', 'DEDUCTIBLE_100', 1000, TRUE, '/') \
         ON CONFLICT DO NOTHING",
    )
    .bind(org.as_str())
    .bind(art_id.as_str())
    .execute(&mut *atx)
    .await?;
    sqlx::query(
        "INSERT INTO public.party_party \
         (org_id, id, created_at, kind, name, name_sort_key, ext, is_active, is_folder, hierarchy_path) \
         VALUES ($2, $1, 1000, 'org', 'Shift Buyer', 'shift buyer', '{}', TRUE, FALSE, '/') \
         ON CONFLICT DO NOTHING",
    )
    .bind(party_id.as_str())
    .bind(org.as_str())
    .execute(&mut *atx)
    .await?;
    let contract_id = ulid("ctr", 1114)?;
    sqlx::query(
        "INSERT INTO public.cat_contract \
         (org_id, id, created_at, party_id, contract_number, contract_date, currency, is_active) \
         VALUES ($1, $2, 1000, $3, 'C-1', '2026-01-01', 'RUB', TRUE) \
         ON CONFLICT DO NOTHING",
    )
    .bind(org.as_str())
    .bind(contract_id.as_str())
    .bind(party_id.as_str())
    .execute(&mut *atx)
    .await?;
    for doc_id in doc_ids {
        sqlx::query(
            "INSERT INTO public.doc_header \
             (id, org_id, created_at, doc_type, number, doc_date, economic_date, status, currency, \
              total_minor, total_tax_minor, origin, ext, posted_at, posted_by, draft_revision, party_id) \
             VALUES ($1, $2, 1000, 'SALES_INVOICE', $3, 1000, '2026-12-30', 'POSTED', 'RUB', 124000, 0, 'manual', '{}', 1000, $5, 1, $4) \
             ON CONFLICT DO NOTHING",
        )
        .bind(doc_id.as_str())
        .bind(org.as_str())
        .bind(doc_id.as_str())
        .bind(party_id.as_str())
        .bind(ctx.actor_id.as_str())
        .execute(&mut *atx)
        .await?;
    }
    sqlx::query(
        "INSERT INTO public.fin_period_lock \
         (org_id, book_code, period_id, lock_status, lock_epoch, updated_by, updated_at) \
         VALUES ($1, 'RSBU', $2, $3, $4, $5, 1000) ON CONFLICT DO NOTHING",
    )
    .bind(org.as_str())
    .bind(PERIOD_DEC)
    .bind(dec_status)
    .bind(dec_epoch)
    .bind(ctx.actor_id.as_str())
    .execute(&mut *atx)
    .await?;
    sqlx::query(
        "INSERT INTO public.fin_period_lock \
         (org_id, book_code, period_id, lock_status, lock_epoch, updated_by, updated_at) \
         VALUES ($1, 'RSBU', $2, 'OPEN', 1, $3, 1000) ON CONFLICT DO NOTHING",
    )
    .bind(org.as_str())
    .bind(PERIOD_JAN)
    .bind(ctx.actor_id.as_str())
    .execute(&mut *atx)
    .await?;
    let pol_id = PrefixedUlid::generate("cfg")?;
    let pol_jcs = aifina_core::canonicalize_jcs_string(&sample_policy()?)?;
    sqlx::query(include_str!("../sql/periods/queries/insert_policy.sql"))
        .bind(org.as_str())
        .bind(pol_id.as_str())
        .bind("2026-01-01")
        .bind(1000_i64)
        .bind(pol_jcs)
        .execute(&mut *atx)
        .await?;
    atx.commit().await?;

    let mut tx = begin_write_tx(runtime, &prologue(ctx)).await?;
    let mut coa = PgCoaRepository::new(tx.conn());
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
    tx.commit().await?;
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "helper constructs D1 command for late-document persistence tests"
)]
fn d1_cmd(
    ctx: &TenantCtx,
    doc_id: &DocumentId,
    part_key: &str,
    intent_key: &str,
    policy_version: &str,
    epoch: i64,
    amount_minor: i64,
    selected_date: &str,
    resolution: LateDateResolution,
) -> Res<LateDocumentDateDecisionCommand> {
    Ok(LateDocumentDateDecisionCommand {
        schema_version: LATE_DATE_DECISION_SCHEMA_V2.to_owned(),
        intent_key: intent_key.to_owned(),
        org_id: ctx.org_id.to_string(),
        actor_id: ctx.actor_id.to_string(),
        book_code: BookScope::Rsbu,
        document_id: doc_id.clone(),
        external_part_key: part_key.to_owned(),
        economic_date: BusinessDate::parse("2026-12-30")?,
        received_on: BusinessDate::parse("2027-01-03")?,
        selected_date: BusinessDate::parse(selected_date)?,
        policy_version: policy_version.to_owned(),
        reason: "late shift S authorized decision".to_owned(),
        expected_period_epoch: epoch,
        expected_document_version: "shift-v1".to_owned(),
        amount: rub_wire(amount_minor),
        resolution,
        reopen_approval_id: None,
    })
}

async fn count_org_rows(admin: &PgPool, table: &str, org: &OrgId, extra_where: &str) -> Res<i64> {
    let sql =
        format!("SELECT COUNT(*)::bigint FROM public.{table} WHERE org_id = $1 {extra_where}");
    Ok(sqlx::query_scalar(AssertSqlSafe(sql))
        .bind(org.as_str())
        .fetch_one(admin)
        .await?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn z162_concurrent_d1_replay_zero_groups_and_single_posting_after_restart() -> Res {
    let db_name = "j11a_z162";
    let (dbs, admin, runtime) = setup_db(db_name).await?;
    let org_a = org_id(1101);
    let org_b = org_id(1102);
    let ctx_a = actor_ctx(&org_a, TENANT_A, "builtin.chief_accountant", 11)?;
    let ctx_b = actor_ctx(&org_b, TENANT_B, "builtin.chief_accountant", 22)?;
    let dir_a = ulid("dir", 1110)?;
    let art_a = ulid("art", 1111)?;
    let party_a = ulid("pty", 1112)?;
    let doc_a = ulid("doc", 1113)?;
    let dir_b = ulid("dir", 1120)?;
    let art_b = ulid("art", 1121)?;
    let party_b = ulid("pty", 1122)?;
    let doc_b = ulid("doc", 1123)?;

    seed_org(
        &admin,
        &runtime,
        &org_a,
        TENANT_A,
        &ctx_a,
        &dir_a,
        &art_a,
        &party_a,
        std::slice::from_ref(&doc_a),
        "SOFT_CLOSED",
        2,
    )
    .await?;
    seed_org(
        &admin,
        &runtime,
        &org_b,
        TENANT_B,
        &ctx_b,
        &dir_b,
        &art_b,
        &party_b,
        std::slice::from_ref(&doc_b),
        "SOFT_CLOSED",
        2,
    )
    .await?;

    let doc_a_id = DocumentId::parse(doc_a.as_str())?;
    let doc_b_id = DocumentId::parse(doc_b.as_str())?;
    let cmd_d1 = d1_cmd(
        &ctx_a,
        &doc_a_id,
        "shift-S",
        "d1-shift-s",
        "p7",
        2,
        -124_000,
        "2026-12-30",
        LateDateResolution::AdmitOriginalPeriod,
    )?;

    // Concurrent D1 delivery from two devices sharing the same intent_key.
    let (r1, r2) = tokio::join!(
        async {
            let mut tx = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
            let out = execute_record_late_date_decision_pg(
                tx.conn(),
                &ctx_a,
                LateDecisionIntakeGate::Open,
                all_perms(),
                "p7",
                BusinessDate::parse("2027-01-01")?,
                cmd_d1.clone(),
                NOW_MS,
            )
            .await
            .map_err(|e| format!("dev1 D1: {e:?}"))?;
            tx.commit().await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(out)
        },
        async {
            let mut tx = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
            let out = execute_record_late_date_decision_pg(
                tx.conn(),
                &ctx_a,
                LateDecisionIntakeGate::Open,
                all_perms(),
                "p7",
                BusinessDate::parse("2027-01-01")?,
                cmd_d1.clone(),
                NOW_MS + 1,
            )
            .await
            .map_err(|e| format!("dev2 D1: {e:?}"))?;
            tx.commit().await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(out)
        }
    );
    let o1 = r1?;
    let o2 = r2?;
    let (recorded_cnt, replayed_cnt) = [&o1, &o2].iter().fold((0, 0), |(rec, rep), o| match o {
        LateDateDecisionOutcome::Recorded { .. } => (rec + 1, rep),
        LateDateDecisionOutcome::ReplayedStored { .. } => (rec, rep + 1),
    });
    assert_eq!((recorded_cnt, replayed_cnt), (1, 1));
    let dec = o1.receipt().clone();
    assert_eq!(dec.decision_id, o2.receipt().decision_id);
    assert!(!dec.group_confirmed);
    assert!(dec.posting_group_id.is_none());

    // Before separate confirmation: 1 D1 decision, 1 cmd_receipt, 0 journal entries, 0 links!
    assert_eq!(
        count_org_rows(&admin, "fin_late_doc_date_decision", &org_a, "").await?,
        1
    );
    assert_eq!(
        count_org_rows(
            &admin,
            "cmd_receipt",
            &org_a,
            &format!("AND command_type = '{LATE_DOC_DECIDE_CMD}'")
        )
        .await?,
        1
    );
    assert_eq!(
        count_org_rows(&admin, "fin_journal_entry", &org_a, "").await?,
        0
    );
    assert_eq!(
        count_org_rows(&admin, "fin_late_doc_posting_link", &org_a, "").await?,
        0
    );

    // Tampered body on same intent_key -> 409; different intent_key on same external part -> 409.
    {
        let mut tampered = cmd_d1.clone();
        tampered.amount = rub_wire(-125_000);
        let mut tx = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
        let err = execute_record_late_date_decision_pg(
            tx.conn(),
            &ctx_a,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            BusinessDate::parse("2027-01-01")?,
            tampered,
            NOW_MS + 2,
        )
        .await
        .expect_err("tampered D1");
        assert_eq!(err.problem.status, 409);
        assert_eq!(err.problem.code, "aifina.idempotency.payload_mismatch");

        let mut dup_key = cmd_d1.clone();
        dup_key.intent_key = "d1-shift-s-second-key".to_owned();
        let err2 = execute_record_late_date_decision_pg(
            tx.conn(),
            &ctx_a,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            BusinessDate::parse("2027-01-01")?,
            dup_key,
            NOW_MS + 3,
        )
        .await
        .expect_err("second D1 key for same part");
        assert_eq!(err2.problem.status, 409);
        assert_eq!(
            err2.problem.code,
            "aifina.ledger.date_decision_already_exists"
        );
        tx.rollback().await?;
    }

    // Separate posting command reusing D1 intent_key must be rejected (409).
    let mut post_cmd = PostLateDocumentByDecisionCommand {
        decision_cmd: LateDocumentPostByDecisionCommand {
            schema_version: LATE_DATE_DECISION_SCHEMA_V2.to_owned(),
            posting_intent_key: "d1-shift-s".to_owned(),
            org_id: ctx_a.org_id.to_string(),
            actor_id: ctx_a.actor_id.to_string(),
            book_code: BookScope::Rsbu,
            document_id: doc_a_id.clone(),
            external_part_key: "shift-S".to_owned(),
            decision_id: dec.decision_id.clone(),
            expected_decision_digest: dec.decision_digest.clone(),
            expected_policy_version: "p7".to_owned(),
            expected_period_epoch: 2,
            expected_document_version: "shift-v1".to_owned(),
            amount: rub_wire(-124_000),
            reason: "post late shift S".to_owned(),
            recheck_token: "recheck-1".to_owned(),
        },
        economic_date: BusinessDate::parse("2026-12-30")?,
        doc_signed_on: BusinessDate::parse("2026-12-30")?,
        accepted_on: BusinessDate::parse("2026-12-30")?,
        edo_received_on: None,
        first_open_date: BusinessDate::parse("2027-01-03")?,
        vat_amount: None,
        is_buyer: false,
        hot_slots: HotDimensionSlots {
            direction_id: Some(dir_a.clone()),
            article_id: Some(art_a.clone()),
            party_id: Some(PartyId::parse(party_a.as_str())?),
            contract_id: Some(ulid("ctr", 1114)?),
            ..Default::default()
        },
    };
    {
        let mut tx = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
        let err = execute_post_late_document_with_decision_pg(
            tx.conn(),
            &ctx_a,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            post_cmd.clone(),
            NOW_MS + 10,
        )
        .await
        .expect_err("reusing D1 intent_key");
        assert_eq!(err.problem.status, 409);
        assert_eq!(
            err.problem.code,
            "aifina.ledger.separate_posting_key_required"
        );
        tx.rollback().await?;
    }

    // Valid separate posting key seals exactly 1 group (RSBU + MGMT) and 1 link + 1 cmd_receipt.
    post_cmd.decision_cmd.posting_intent_key = "post-shift-s".to_owned();
    let posted_receipt = {
        let mut tx = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
        let out = execute_post_late_document_with_decision_pg(
            tx.conn(),
            &ctx_a,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            post_cmd.clone(),
            NOW_MS + 20,
        )
        .await
        .map_err(|e| format!("post shift S: {e:?}"))?;
        tx.commit().await?;
        match out {
            LateDocumentPostingOutcome::Posted { receipt } => *receipt,
            other => return Err(format!("expected Posted, got {other:?}").into()),
        }
    };
    assert_eq!(posted_receipt.target_period, PERIOD_DEC);
    assert_eq!(posted_receipt.net_amount, rub_wire(-124_000));
    assert_eq!(
        count_org_rows(&admin, "fin_late_doc_posting_link", &org_a, "").await?,
        1
    );
    assert_eq!(
        count_org_rows(
            &admin,
            "cmd_receipt",
            &org_a,
            &format!("AND command_type = '{LATE_DOC_POST_CMD}'")
        )
        .await?,
        1
    );
    // Duplicate delivery of shift-S under another posting_intent_key -> 409, no second sale!
    {
        let mut dup = post_cmd.clone();
        dup.decision_cmd.posting_intent_key = "post-shift-s-second-key".to_owned();
        let mut tx = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
        let err = execute_post_late_document_with_decision_pg(
            tx.conn(),
            &ctx_a,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            dup,
            NOW_MS + 25,
        )
        .await
        .expect_err("dup external part");
        assert_eq!(err.problem.status, 409);
        assert_eq!(
            err.problem.code,
            "aifina.ledger.external_part_already_posted"
        );
        tx.rollback().await?;
    }

    // Second amount in Org B (-215_000) isolated by FORCE RLS.
    let cmd_d1_b = d1_cmd(
        &ctx_b,
        &doc_b_id,
        "shift-B",
        "d1-shift-b",
        "p7",
        2,
        -215_000,
        "2026-12-30",
        LateDateResolution::AdmitOriginalPeriod,
    )?;
    {
        let mut tx = begin_write_tx(&runtime, &prologue(&ctx_b)).await?;
        let out = execute_record_late_date_decision_pg(
            tx.conn(),
            &ctx_b,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            BusinessDate::parse("2027-01-01")?,
            cmd_d1_b,
            NOW_MS + 30,
        )
        .await
        .map_err(|e| format!("Org B D1: {e:?}"))?;
        tx.commit().await?;
        assert_eq!(out.receipt().amount, rub_wire(-215_000));
    }

    // Restart simulation: close pool and open a brand-new pool, then replay and read back.
    let t_restart = Instant::now();
    runtime.close().await;
    let restarted = PgPoolOptions::new()
        .max_connections(4)
        .connect(&dbs.dsn(db_name, "aifina_runtime", "aifina_rt_pw"))
        .await?;
    {
        let mut tx = begin_write_tx(&restarted, &prologue(&ctx_a)).await?;
        let replay = execute_post_late_document_with_decision_pg(
            tx.conn(),
            &ctx_a,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            post_cmd,
            NOW_MS + 40,
        )
        .await
        .map_err(|e| format!("replay after restart: {e:?}"))?;
        match replay {
            LateDocumentPostingOutcome::ReplayedStored { receipt } => {
                assert!(receipt.replayed_without_new_posting);
                assert_eq!(receipt.posting_group_id, posted_receipt.posting_group_id);
                assert_eq!(receipt.entry_id, posted_receipt.entry_id);
            }
            other => return Err(format!("expected ReplayedStored, got {other:?}").into()),
        }
        let by_key =
            read_late_posting_by_intent_key(tx.conn(), &ctx_a, all_perms(), "post-shift-s")
                .await?
                .ok_or("missing posting by intent key")?;
        assert_eq!(by_key.posting_group_id, posted_receipt.posting_group_id);
        let by_part = read_late_posting_link_by_external_part(
            tx.conn(),
            &ctx_a,
            all_perms(),
            BookScope::Rsbu,
            "shift-S",
        )
        .await?
        .ok_or("missing posting by part")?;
        assert_eq!(by_part.posting_group_id, posted_receipt.posting_group_id);
        // Cross-org isolation: Org A cannot see Org B's D1 key.
        assert!(
            load_late_date_decision_by_intent_key(tx.conn(), &ctx_a, all_perms(), "d1-shift-b",)
                .await?
                .is_none()
        );
        tx.commit().await?;
    }
    let _restart_secs = t_restart.elapsed().as_secs_f64();
    assert_eq!(
        count_org_rows(&admin, "fin_late_doc_posting_link", &org_a, "").await?,
        1
    );
    restarted.close().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn z163_hard_closed_bfo_sealed_two_actor_reopen_and_january_redirect() -> Res {
    let (_dbs, admin, runtime) = setup_db("j11a_z163").await?;
    let org = org_id(1150);
    let owner = actor_ctx(&org, TENANT_A, "builtin.owner", 51)?;
    let chief = actor_ctx(&org, TENANT_A, "builtin.chief_accountant", 52)?;
    let dir = ulid("dir", 1151)?;
    let art = ulid("art", 1152)?;
    let party = ulid("pty", 1153)?;
    let doc = ulid("doc", 1154)?;
    let doc_id = DocumentId::parse(doc.as_str())?;

    seed_org(
        &admin,
        &runtime,
        &org,
        TENANT_A,
        &chief,
        &dir,
        &art,
        &party,
        std::slice::from_ref(&doc),
        "HARD_CLOSED",
        3,
    )
    .await?;

    // 1. HARD_CLOSED blocks D1 AdmitOriginalPeriod (0 decisions, 0 groups).
    {
        let mut tx = begin_write_tx(&runtime, &prologue(&chief)).await?;
        let err = execute_record_late_date_decision_pg(
            tx.conn(),
            &chief,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            BusinessDate::parse("2027-01-05")?,
            d1_cmd(
                &chief,
                &doc_id,
                "shift-H",
                "d1-hard-blocked",
                "p7",
                3,
                -124_000,
                "2026-12-30",
                LateDateResolution::AdmitOriginalPeriod,
            )?,
            NOW_MS,
        )
        .await
        .expect_err("HARD_CLOSED must refuse AdmitOriginalPeriod");
        assert_eq!(err.problem.status, 409);
        assert_eq!(err.problem.code, "aifina.ledger.period_closed");
        tx.rollback().await?;
    }

    // 2. Cross-year redirect on HARD_CLOSED December is refused without touching December.
    {
        let mut tx = begin_write_tx(&runtime, &prologue(&chief)).await?;
        let err = execute_record_late_date_decision_pg(
            tx.conn(),
            &chief,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            BusinessDate::parse("2027-01-05")?,
            d1_cmd(
                &chief,
                &doc_id,
                "shift-jan-redirect-hard",
                "d1-jan-redirect-hard",
                "p7",
                3,
                -124_000,
                "2027-01-05",
                LateDateResolution::RedirectOpenPeriod,
            )?,
            NOW_MS + 1,
        )
        .await
        .expect_err("HARD_CLOSED cross-year redirect must be refused");
        assert_eq!(err.problem.status, 409);
        assert_eq!(err.problem.code, "aifina.ledger.invalid_date_decision");
        tx.rollback().await?;
    }

    // 3. Same-actor reopen is forbidden by fin_period_reopen_approval CHECK (requester_id <> approver_id).
    let approval_same = ulid("apr", 1160)?;
    {
        let mut tx = begin_write_tx(&runtime, &prologue(&owner)).await?;
        let err = sqlx::query(
            "SELECT axioma.transition_book_period('ledger.period.approve_reopen','RSBU',$1,3,'self reopen',$2,NULL,$3,$4)",
        )
        .bind(PERIOD_DEC)
        .bind(owner.actor_id.as_str())
        .bind(approval_same.as_str())
        .bind(NOW_MS + 2)
        .execute(tx.conn())
        .await
        .expect_err("self-approval must fail");
        assert!(
            err.to_string().contains("check constraint") || err.to_string().contains("requester")
        );
        tx.rollback().await?;
    }

    // 4. Two-actor reopen succeeds only with matching epoch (3) and distinct requester/approver.
    let approval_ok = ulid("apr", 1161)?;
    {
        let mut tx = begin_write_tx(&runtime, &prologue(&owner)).await?;
        sqlx::query(
            "SELECT axioma.transition_book_period('ledger.period.approve_reopen','RSBU',$1,3,'two-actor reopen',$2,NULL,$3,$4)",
        )
        .bind(PERIOD_DEC)
        .bind(chief.actor_id.as_str())
        .bind(approval_ok.as_str())
        .bind(NOW_MS + 3)
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
    }
    // Stale epoch rejected.
    {
        let mut tx = begin_write_tx(&runtime, &prologue(&chief)).await?;
        let err = sqlx::query(
            "SELECT axioma.transition_book_period('ledger.period.reopen','RSBU',$1,2,'stale',$2,$3,NULL,$4)",
        )
        .bind(PERIOD_DEC)
        .bind(chief.actor_id.as_str())
        .bind(approval_ok.as_str())
        .bind(NOW_MS + 4)
        .execute(tx.conn())
        .await
        .expect_err("stale epoch reopen");
        assert!(err.to_string().contains("ERR_PERIOD_EPOCH"));
        tx.rollback().await?;
    }
    // Valid reopen returns HARD_CLOSED -> SOFT_CLOSED (epoch 4).
    {
        let mut tx = begin_write_tx(&runtime, &prologue(&chief)).await?;
        sqlx::query(
            "SELECT axioma.transition_book_period('ledger.period.reopen','RSBU',$1,3,'valid reopen',$2,$3,NULL,$4)",
        )
        .bind(PERIOD_DEC)
        .bind(chief.actor_id.as_str())
        .bind(approval_ok.as_str())
        .bind(NOW_MS + 5)
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
    }
    let (status, epoch): (String, i64) = sqlx::query_as(
        "SELECT lock_status, lock_epoch FROM public.fin_period_lock \
         WHERE org_id = $1 AND book_code = 'RSBU' AND period_id = $2",
    )
    .bind(org.as_str())
    .bind(PERIOD_DEC)
    .fetch_one(&admin)
    .await?;
    assert_eq!((status.as_str(), epoch), ("SOFT_CLOSED", 4));

    // After valid reopen to SOFT_CLOSED (epoch 4), explicit redirect to open January records
    // target_period=2027-01 without confirming a group or touching December.
    {
        let mut tx = begin_write_tx(&runtime, &prologue(&chief)).await?;
        let out = execute_record_late_date_decision_pg(
            tx.conn(),
            &chief,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            BusinessDate::parse("2027-01-05")?,
            d1_cmd(
                &chief,
                &doc_id,
                "shift-jan-redirect",
                "d1-jan-redirect",
                "p7",
                4,
                -124_000,
                "2027-01-05",
                LateDateResolution::RedirectOpenPeriod,
            )?,
            NOW_MS + 6,
        )
        .await
        .map_err(|e| format!("jan redirect after reopen: {e:?}"))?;
        tx.commit().await?;
        assert_eq!(out.receipt().target_period, PERIOD_JAN);
        assert!(!out.receipt().group_confirmed);
    }

    // 5. Re-close and seal BFO_APPROVED_SEALED -> reopen and D1 AdmitOriginalPeriod both blocked.
    for (act, ep) in [
        ("ledger.period.hard_close", 4_i64),
        ("ledger.period.seal_bfo", 5_i64),
    ] {
        let mut tx = begin_write_tx(&runtime, &prologue(&chief)).await?;
        sqlx::query(
            "SELECT axioma.transition_book_period($1,'RSBU',$2,$3,'seal',NULL,NULL,NULL,$4)",
        )
        .bind(act)
        .bind(PERIOD_DEC)
        .bind(ep)
        .bind(NOW_MS + 6 + ep)
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
    }
    {
        let mut tx = begin_write_tx(&runtime, &prologue(&chief)).await?;
        let err = execute_record_late_date_decision_pg(
            tx.conn(),
            &chief,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            BusinessDate::parse("2027-01-05")?,
            d1_cmd(
                &chief,
                &doc_id,
                "shift-sealed",
                "d1-sealed",
                "p7",
                6,
                -124_000,
                "2026-12-30",
                LateDateResolution::AdmitOriginalPeriod,
            )?,
            NOW_MS + 20,
        )
        .await
        .expect_err("BFO_APPROVED_SEALED must reject D1 AdmitOriginalPeriod");
        assert_eq!(err.problem.status, 409);
        assert_eq!(err.problem.code, "aifina.ledger.sealed_bfo_immutable");

        let reopen_err = sqlx::query(
            "SELECT axioma.transition_book_period('ledger.period.approve_reopen','RSBU',$1,6,'illegal',$2,NULL,$3,$4)",
        )
        .bind(PERIOD_DEC)
        .bind(chief.actor_id.as_str())
        .bind(ulid("apr", 1162)?.as_str())
        .bind(NOW_MS + 21)
        .execute(tx.conn())
        .await
        .expect_err("BFO_APPROVED_SEALED must reject reopen");
        assert!(reopen_err.to_string().contains("ERR_SEALED_BFO_IMMUTABLE"));
        tx.rollback().await?;
    }
    assert_eq!(
        count_org_rows(&admin, "fin_journal_entry", &org, "").await?,
        0
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn z166_revoked_access_stale_epoch_and_intake_gate_rollback() -> Res {
    let (_dbs, admin, runtime) = setup_db("j11a_z166").await?;
    let org = org_id(1180);
    let chief = actor_ctx(&org, TENANT_A, "builtin.chief_accountant", 81)?;
    let dir = ulid("dir", 1181)?;
    let art = ulid("art", 1182)?;
    let party = ulid("pty", 1183)?;
    let doc = ulid("doc", 1184)?;
    let doc_id = DocumentId::parse(doc.as_str())?;

    seed_org(
        &admin,
        &runtime,
        &org,
        TENANT_A,
        &chief,
        &dir,
        &art,
        &party,
        std::slice::from_ref(&doc),
        "SOFT_CLOSED",
        2,
    )
    .await?;

    // 1. Stale epoch from second device (observed epoch 1 before first device closed) -> 409, 0 mutations.
    {
        let mut tx = begin_write_tx(&runtime, &prologue(&chief)).await?;
        let err = execute_record_late_date_decision_pg(
            tx.conn(),
            &chief,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            BusinessDate::parse("2027-01-03")?,
            d1_cmd(
                &chief,
                &doc_id,
                "shift-stale",
                "d1-stale-epoch",
                "p7",
                1,
                -124_000,
                "2026-12-30",
                LateDateResolution::AdmitOriginalPeriod,
            )?,
            NOW_MS,
        )
        .await
        .expect_err("stale epoch rejected");
        assert_eq!(err.problem.status, 409);
        assert_eq!(err.problem.code, "aifina.ledger.invalid_period_transition");
        tx.rollback().await?;
    }

    // 2. Record valid D1 decision, then test revoked read access (403) and restoration.
    let d1_ok = {
        let mut tx = begin_write_tx(&runtime, &prologue(&chief)).await?;
        let out = execute_record_late_date_decision_pg(
            tx.conn(),
            &chief,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            BusinessDate::parse("2027-01-03")?,
            d1_cmd(
                &chief,
                &doc_id,
                "shift-ok",
                "d1-ok",
                "p7",
                2,
                -124_000,
                "2026-12-30",
                LateDateResolution::AdmitOriginalPeriod,
            )?,
            NOW_MS + 1,
        )
        .await
        .map_err(|e| format!("record valid D1: {e:?}"))?;
        tx.commit().await?;
        assert!(!out.receipt().group_confirmed);
        out.receipt().clone()
    };
    {
        let mut tx = begin_read_tx(&runtime, &prologue(&chief)).await?;
        assert_eq!(
            load_late_date_decision_by_intent_key(
                tx.conn(),
                &chief,
                revoked_source_perms(),
                "d1-ok"
            )
            .await
            .expect_err("revoked decision read")
            .status,
            403
        );
        assert_eq!(
            read_late_posting_by_intent_key(tx.conn(), &chief, revoked_source_perms(), "p-none")
                .await
                .expect_err("revoked posting read")
                .status,
            403
        );
        assert_eq!(
            read_late_posting_link_by_external_part(
                tx.conn(),
                &chief,
                revoked_source_perms(),
                BookScope::Rsbu,
                "shift-ok",
            )
            .await
            .expect_err("revoked part read")
            .status,
            403
        );
        // Restored access reads receipt cleanly without re-running.
        let restored =
            load_late_date_decision_by_intent_key(tx.conn(), &chief, all_perms(), "d1-ok")
                .await?
                .ok_or("missing restored D1")?;
        assert_eq!(restored.intent_key, "d1-ok");
        tx.commit().await?;
    }

    // 2b. J11A-01 / J10B-02: book_code check uses target book period state (not hardcoded RSBU).
    // With RSBU=SOFT_CLOSED and MGMT=HARD_CLOSED:
    //   - posting with book_code=MGMT is rejected (422) with 0 effects;
    //   - posting with book_code=RSBU is rejected (409 period_closed) without silent date shift.
    {
        let mut atx = admin.begin().await?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *atx)
            .await?;
        sqlx::query(
            "INSERT INTO public.fin_period_lock \
             (org_id, book_code, period_id, lock_status, lock_epoch, updated_by, updated_at) \
             VALUES ($1, 'MGMT', $2, 'HARD_CLOSED', 3, $3, 1000) \
             ON CONFLICT (org_id, book_code, period_id) \
             DO UPDATE SET lock_status = 'HARD_CLOSED', lock_epoch = 3",
        )
        .bind(org.as_str())
        .bind(PERIOD_DEC)
        .bind(chief.actor_id.as_str())
        .execute(&mut *atx)
        .await?;
        atx.commit().await?;
    }

    let post_ok_cmd = PostLateDocumentByDecisionCommand {
        decision_cmd: LateDocumentPostByDecisionCommand {
            schema_version: LATE_DATE_DECISION_SCHEMA_V2.to_owned(),
            posting_intent_key: "post-ok".to_owned(),
            org_id: chief.org_id.to_string(),
            actor_id: chief.actor_id.to_string(),
            book_code: BookScope::Rsbu,
            document_id: doc_id.clone(),
            external_part_key: "shift-ok".to_owned(),
            decision_id: d1_ok.decision_id.clone(),
            expected_decision_digest: d1_ok.decision_digest.clone(),
            expected_policy_version: "p7".to_owned(),
            expected_period_epoch: 2,
            expected_document_version: "shift-v1".to_owned(),
            amount: rub_wire(-124_000),
            reason: "post late shift ok".to_owned(),
            recheck_token: "recheck-ok".to_owned(),
        },
        economic_date: BusinessDate::parse("2026-12-30")?,
        doc_signed_on: BusinessDate::parse("2026-12-30")?,
        accepted_on: BusinessDate::parse("2026-12-30")?,
        edo_received_on: None,
        first_open_date: BusinessDate::parse("2027-01-03")?,
        vat_amount: None,
        is_buyer: false,
        hot_slots: HotDimensionSlots {
            direction_id: Some(dir.clone()),
            article_id: Some(art.clone()),
            party_id: Some(PartyId::parse(party.as_str())?),
            contract_id: Some(ulid("ctr", 1114)?),
            ..Default::default()
        },
    };
    {
        let mut mgmt_cmd = post_ok_cmd.clone();
        mgmt_cmd.decision_cmd.book_code = BookScope::Mgmt;
        mgmt_cmd.decision_cmd.posting_intent_key = "post-mgmt-blocked".to_owned();
        let mut tx = begin_write_tx(&runtime, &prologue(&chief)).await?;
        let err = execute_post_late_document_with_decision_pg(
            tx.conn(),
            &chief,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            mgmt_cmd,
            NOW_MS + 2,
        )
        .await
        .expect_err("non-RSBU book_code must be rejected without RSBU soft override");
        assert_eq!(err.problem.status, 422);
        assert_eq!(err.problem.code, "aifina.validation.invalid_payload");
        tx.rollback().await?;
    }
    {
        let mut tx = begin_write_tx(&runtime, &prologue(&chief)).await?;
        let err = execute_post_late_document_with_decision_pg(
            tx.conn(),
            &chief,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            post_ok_cmd.clone(),
            NOW_MS + 3,
        )
        .await
        .expect_err("HARD_CLOSED MGMT must refuse RSBU AdmitOriginalPeriod without silent shift");
        assert_eq!(err.problem.status, 409);
        assert_eq!(err.problem.code, "aifina.ledger.period_closed");
        tx.rollback().await?;
    }
    assert_eq!(
        count_org_rows(&admin, "fin_journal_entry", &org, "").await?,
        0
    );
    assert_eq!(
        count_org_rows(&admin, "fin_late_doc_posting_link", &org, "").await?,
        0
    );

    // Reopen MGMT lock to OPEN (epoch 4) so the posting group can be committed before rollback gate.
    {
        let mut atx = admin.begin().await?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *atx)
            .await?;
        sqlx::query(
            "UPDATE public.fin_period_lock \
             SET lock_status = 'OPEN', lock_epoch = 4 \
             WHERE org_id = $1 AND book_code = 'MGMT' AND period_id = $2",
        )
        .bind(org.as_str())
        .bind(PERIOD_DEC)
        .execute(&mut *atx)
        .await?;
        atx.commit().await?;
    }

    let posted_ok = {
        let mut tx = begin_write_tx(&runtime, &prologue(&chief)).await?;
        let out = execute_post_late_document_with_decision_pg(
            tx.conn(),
            &chief,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            post_ok_cmd.clone(),
            NOW_MS + 4,
        )
        .await
        .map_err(|e| format!("post valid shift-ok: {e:?}"))?;
        tx.commit().await?;
        match out {
            LateDocumentPostingOutcome::Posted { receipt } => *receipt,
            other => return Err(format!("expected Posted, got {other:?}").into()),
        }
    };
    assert_eq!(posted_ok.net_amount, rub_wire(-124_000));

    // Second amount in Z166 (-215_000) to confirm non-hardcoded totals alongside -124_000.
    let d1_second = {
        let mut tx = begin_write_tx(&runtime, &prologue(&chief)).await?;
        let out = execute_record_late_date_decision_pg(
            tx.conn(),
            &chief,
            LateDecisionIntakeGate::Open,
            all_perms(),
            "p7",
            BusinessDate::parse("2027-01-03")?,
            d1_cmd(
                &chief,
                &doc_id,
                "shift-ok-2",
                "d1-ok-2",
                "p7",
                2,
                -215_000,
                "2026-12-30",
                LateDateResolution::AdmitOriginalPeriod,
            )?,
            NOW_MS + 5,
        )
        .await
        .map_err(|e| format!("record second D1: {e:?}"))?;
        tx.commit().await?;
        out.receipt().clone()
    };
    assert_eq!(d1_second.amount, rub_wire(-215_000));

    // Revoked source access must also block reading the persisted posting (403).
    {
        let mut tx = begin_read_tx(&runtime, &prologue(&chief)).await?;
        assert_eq!(
            read_late_posting_by_intent_key(tx.conn(), &chief, revoked_source_perms(), "post-ok")
                .await
                .expect_err("revoked existing posting read")
                .status,
            403
        );
        assert_eq!(
            read_late_posting_link_by_external_part(
                tx.conn(),
                &chief,
                revoked_source_perms(),
                BookScope::Rsbu,
                "shift-ok",
            )
            .await
            .expect_err("revoked existing part read")
            .status,
            403
        );
        tx.commit().await?;
    }

    let entries_before_rollback = count_org_rows(&admin, "fin_journal_entry", &org, "").await?;
    let links_before_rollback =
        count_org_rows(&admin, "fin_late_doc_posting_link", &org, "").await?;
    assert!(entries_before_rollback > 0);
    assert_eq!(links_before_rollback, 1);

    // 3. J11A-02 rollback: gate Closed disables BOTH write entry points (503) while compatible
    // readers still read existing D1 decisions, posting links, and journal entries without loss.
    {
        let mut tx = begin_write_tx(&runtime, &prologue(&chief)).await?;
        let d1_err = execute_record_late_date_decision_pg(
            tx.conn(),
            &chief,
            LateDecisionIntakeGate::Closed,
            all_perms(),
            "p7",
            BusinessDate::parse("2027-01-03")?,
            d1_cmd(
                &chief,
                &doc_id,
                "shift-new",
                "d1-while-closed",
                "p7",
                2,
                -124_000,
                "2026-12-30",
                LateDateResolution::AdmitOriginalPeriod,
            )?,
            NOW_MS + 10,
        )
        .await
        .expect_err("intake gate closed for D1");
        assert_eq!(d1_err.problem.status, 503);
        assert_eq!(d1_err.problem.code, "aifina.ledger.late_decisions_disabled");

        let mut post_second = post_ok_cmd.clone();
        post_second.decision_cmd.posting_intent_key = "post-ok-2-while-closed".to_owned();
        post_second.decision_cmd.external_part_key = "shift-ok-2".to_owned();
        post_second.decision_cmd.decision_id = d1_second.decision_id.clone();
        post_second.decision_cmd.expected_decision_digest = d1_second.decision_digest.clone();
        post_second.decision_cmd.amount = rub_wire(-215_000);
        let post_err = execute_post_late_document_with_decision_pg(
            tx.conn(),
            &chief,
            LateDecisionIntakeGate::Closed,
            all_perms(),
            "p7",
            post_second,
            NOW_MS + 11,
        )
        .await
        .expect_err("intake gate closed for posting");
        assert_eq!(post_err.problem.status, 503);
        assert_eq!(
            post_err.problem.code,
            "aifina.ledger.late_decisions_disabled"
        );

        let existing =
            load_late_date_decision_by_intent_key(tx.conn(), &chief, all_perms(), "d1-ok")
                .await?
                .ok_or("existing D1 readable during rollback")?;
        assert_eq!(existing.intent_key, "d1-ok");
        assert_eq!(existing.amount, rub_wire(-124_000));

        let by_intent = read_late_posting_by_intent_key(tx.conn(), &chief, all_perms(), "post-ok")
            .await?
            .ok_or("existing posting readable by intent key during rollback")?;
        assert_eq!(by_intent.posting_group_id, posted_ok.posting_group_id);
        assert_eq!(by_intent.entry_id, posted_ok.entry_id);

        let by_part = read_late_posting_link_by_external_part(
            tx.conn(),
            &chief,
            all_perms(),
            BookScope::Rsbu,
            "shift-ok",
        )
        .await?
        .ok_or("existing posting link readable by external part during rollback")?;
        assert_eq!(by_part.posting_group_id, posted_ok.posting_group_id);
        assert_eq!(by_part.entry_id, posted_ok.entry_id);

        let journal_rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT id, posting_group_id FROM public.fin_journal_entry \
             WHERE org_id = $1 AND posting_group_id = $2 ORDER BY id",
        )
        .bind(org.as_str())
        .bind(posted_ok.posting_group_id.as_str())
        .fetch_all(tx.conn())
        .await?;
        assert!(
            journal_rows
                .iter()
                .any(|(id, grp)| id == posted_ok.entry_id.as_str()
                    && grp == posted_ok.posting_group_id.as_str())
        );
        tx.rollback().await?;
    }

    assert_eq!(
        count_org_rows(&admin, "fin_late_doc_date_decision", &org, "").await?,
        2
    );
    assert_eq!(
        count_org_rows(&admin, "fin_late_doc_posting_link", &org, "").await?,
        links_before_rollback
    );
    assert_eq!(
        count_org_rows(&admin, "fin_journal_entry", &org, "").await?,
        entries_before_rollback
    );
    // Keep unused import check happy.
    let _ = (rub_money(1)?, json!({}), jcs_sha256_hex(&"ok")?);
    Ok(())
}
