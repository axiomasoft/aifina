//! Real SQLite storage verification for single-shot full red storno (K16/K17/K18 + rollback).
#![forbid(unsafe_code)]

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_string,
};
use aifina_ledger::adapters::queries::query as parse_query;
use aifina_store_sqlite::{
    adapters::{journal, metadata::query_metadata},
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use aifina_testkit::journal_fixture::{self, CASH_VERSION, JournalFixture, RECEIVABLE_VERSION};
use rusqlite::params;
use serde_json::{Value, json};
use zeroize::Zeroizing;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NOW_MS: i64 = 1_772_800_000_000;
const RECEIPT_TOTAL_MINOR: i64 = 34_050; // 340,50 RUB

fn make_ctx() -> TenantCtx {
    TenantCtx {
        org_id: OrgId::from_parts(1, 0, 11),
        tenant_id: TenantId::from_parts(1, 0, 12),
        actor_id: ActorId::from_parts(1, 0, 13),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1, 0, 14),
        active_role_id: "standalone_owner".into(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        correlation_id: CommandReceiptId::generate(),
        policy_epoch: 1,
        staff_epoch: 1,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

async fn open_seeded_db()
-> Result<(tempfile::TempDir, SqliteLifecycleHost, TenantCtx), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let host = SqliteLifecycleHost::open(
        dir.path().join("full_storno_once.db"),
        &Zeroizing::new([9; 32]),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?;
    let ctx = make_ctx();
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    for spec in aifina_schema_gen::baseline_table_specs() {
        db.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(&spec)?)?;
    }
    aifina_store_sqlite::adapters::coa::apply_coa_dimensions_migration(db)?;
    journal::apply_journal_migration(db)?;
    db.execute(
        "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) \
         VALUES(?1,?2,1,'Test Org','RU','RUB','LEGAL_ENTITY',1,'ACTIVE',?3)",
        params![
            ctx.org_id.as_str(),
            ctx.tenant_id.as_str(),
            canonicalize_jcs_string(&json!({}))?,
        ],
    )?;
    db.execute_batch(&journal_fixture::cash_and_receivable_accounts(
        ctx.org_id.as_str(),
        "RUB",
    ))?;
    tx.commit()?;
    Ok((dir, host, ctx))
}

fn storno_count(conn: &rusqlite::Connection, org_id: &str) -> Result<i64, rusqlite::Error> {
    conn.query_row(
        "SELECT COUNT(DISTINCT posting_group_id) FROM fin_journal_entry WHERE org_id=?1 AND entry_kind='storno'",
        [org_id],
        |r| r.get(0),
    )
}

#[tokio::test]
async fn sqlite_full_storno_once_drop_before_after_commit_closed_period_and_zero_osv() -> TestResult
{
    let (_dir, host, mut ctx) = open_seeded_db().await?;
    let org = ctx.org_id.as_str().to_owned();
    let org = org.as_str();

    // 1. Post the 340,50 RUB receipt across RSBU + MGMT via production journal::dispatch.
    let mut fx = JournalFixture::new(
        org,
        ctx.actor_id.as_str(),
        "jrn_01J00000000000000000000101",
        "2026-03-06",
        CASH_VERSION,
        RECEIVABLE_VERSION,
    );
    fx.amount = RECEIPT_TOTAL_MINOR;
    fx.currency = "RUB";
    fx.statutory = true;
    fx.description = "Receipt 340.50 RUB";
    let posting_payload = serde_json::to_value(fx.posting()?)?;

    let original_entry_id = {
        let tx = host.begin_immediate_write().await?;
        let raw = journal::dispatch(
            tx.conn()?,
            &ctx,
            "ledger.post_manual_memo",
            &posting_payload,
            "post-receipt-34050",
            NOW_MS,
        )?
        .ok_or("expected posting receipt")?;
        tx.commit()?;
        let v: Value = serde_json::from_str(&raw)?;
        v["entryId"].as_str().ok_or("missing entryId")?.to_owned()
    };

    let storno_payload = json!({
        "entryId": original_entry_id,
        "occurredOn": "2026-03-06",
        "reason": "Полное сторно поступления 340,50 RUB перед заменой на 335,50 RUB",
        "mode": "red_negative"
    });

    // 2. Drop BEFORE commit (rollback before write): 0 storno groups persisted.
    {
        ctx.correlation_id = CommandReceiptId::generate();
        let tx = host.begin_immediate_write().await?;
        let raw = journal::dispatch(
            tx.conn()?,
            &ctx,
            "ledger.red_storno",
            &storno_payload,
            "storno-34050-key-1",
            NOW_MS + 1,
        )?
        .ok_or("expected storno receipt before simulated drop")?;
        assert!(raw.contains("stornoEntryId"));
        // Drop transaction without commit -> automatic SQLite ROLLBACK.
        drop(tx);
    }
    {
        let tx = host.begin_immediate_write().await?;
        assert_eq!(storno_count(tx.conn()?, org)?, 0);
        // 3. Closed period blocks storno with 409 period_closed and 0 writes.
        tx.conn()?.execute(
            "UPDATE fin_period_lock SET lock_status='SOFT_CLOSED', lock_epoch=lock_epoch+1 \
             WHERE org_id=?1 AND book_code='RSBU' AND period_id='2026-03'",
            [org],
        )?;
        tx.conn()?.execute(
            "UPDATE fin_period_lock SET lock_status='HARD_CLOSED', lock_epoch=lock_epoch+1 \
             WHERE org_id=?1 AND book_code='RSBU' AND period_id='2026-03'",
            [org],
        )?;
        let closed_err = journal::dispatch(
            tx.conn()?,
            &ctx,
            "ledger.red_storno",
            &storno_payload,
            "storno-34050-closed-attempt",
            NOW_MS + 2,
        )
        .unwrap_err();
        assert_eq!(closed_err.code, "aifina.ledger.period_closed");
        assert_eq!(closed_err.status, 409);
        assert_eq!(storno_count(tx.conn()?, org)?, 0);
        drop(tx);
    }

    // 4. Commit full red storno once -> -34050 / -34050 and intermediate OSV == 0.
    let (storno_entry_id, storno_group_id) = {
        ctx.correlation_id = CommandReceiptId::generate();
        let tx = host.begin_immediate_write().await?;
        let raw = journal::dispatch(
            tx.conn()?,
            &ctx,
            "ledger.red_storno",
            &storno_payload,
            "storno-34050-key-1",
            NOW_MS + 3,
        )?
        .ok_or("expected committed storno receipt")?;
        tx.commit()?;
        let v: Value = serde_json::from_str(&raw)?;
        (
            v["stornoEntryId"]
                .as_str()
                .ok_or("missing stornoEntryId")?
                .to_owned(),
            v["postingGroupId"]
                .as_str()
                .ok_or("missing postingGroupId")?
                .to_owned(),
        )
    };
    assert!(!storno_group_id.is_empty());

    // 5. Verify DB state, intermediate OSV == 0, competing storno rejection, and post-commit read.
    {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        assert_eq!(storno_count(conn, org)?, 1);

        // Verify signed storno line totals are -34050 debit and -34050 credit on RSBU.
        let (storno_dr, storno_cr): (i64, i64) = conn.query_row(
            "SELECT \
               COALESCE(SUM(CASE WHEN side='debit' THEN base_amount_minor ELSE 0 END), 0), \
               COALESCE(SUM(CASE WHEN side='credit' THEN base_amount_minor ELSE 0 END), 0) \
             FROM fin_journal_line \
             WHERE org_id=?1 AND entry_id=?2",
            params![org, &storno_entry_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(storno_dr, -RECEIPT_TOTAL_MINOR);
        assert_eq!(storno_cr, -RECEIPT_TOTAL_MINOR);

        // Verify intermediate trial balance (OSV) across both books nets strictly to zero.
        let sel = parse_query("fin.trial_balance", r#"{"currency":"RUB"}"#)?
            .ok_or("missing trial_balance selector")?;
        let tb = query_metadata(conn, &ctx, false, sel)?.data;
        let rows = tb.as_array().ok_or("trial_balance must be array")?;
        for row in rows {
            assert_eq!(row["turnoverDr"]["minor"], json!("0"), "non-zero dr: {row}");
            assert_eq!(row["turnoverCr"]["minor"], json!("0"), "non-zero cr: {row}");
            assert_eq!(row["balance"]["minor"], json!("0"), "non-zero bal: {row}");
        }

        // Competing second author with a different idempotency key is rejected by fin_entry_full_storno_once_uq.
        ctx.correlation_id = CommandReceiptId::generate();
        let second_author_err = journal::dispatch(
            conn,
            &ctx,
            "ledger.red_storno",
            &storno_payload,
            "storno-34050-competing-author",
            NOW_MS + 4,
        )
        .unwrap_err();
        assert_eq!(second_author_err.code, "aifina.ledger.storno_overflow");
        assert_eq!(second_author_err.status, 409);
        assert_eq!(storno_count(conn, org)?, 1);

        // Compatible existing reader (rollback after write): both original and storno groups readable.
        let orig_sel = parse_query(
            "fin.journal_entry",
            &json!({"entryId": original_entry_id}).to_string(),
        )?
        .ok_or("missing journal_entry selector")?;
        let orig_view = query_metadata(conn, &ctx, false, orig_sel)?.data;
        assert!(!orig_view.is_null());

        let rev_sel = parse_query(
            "fin.journal_entry",
            &json!({"entryId": storno_entry_id}).to_string(),
        )?
        .ok_or("missing journal_entry selector")?;
        let rev_view = query_metadata(conn, &ctx, false, rev_sel)?.data;
        assert_eq!(
            rev_view["identities"][0]["reversal"]["entryId"],
            json!(original_entry_id)
        );
        drop(tx);
    }

    Ok(())
}
