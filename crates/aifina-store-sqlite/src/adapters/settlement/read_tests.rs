//! Query counts and persisted accounting values through the transaction-bound settlement adapter.
use super::{SqliteSettlementRepository, query};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, DocumentId, JournalEntryId, OrgId, PartyId, PrefixedUlid,
    SessionId, TenantCtx, TenantId,
};
use aifina_ledger::{
    adapters::settlement_queries::parse_query,
    application::{
        intern_dimension_set::{Blake3DimensionSetService, DimensionSetConfig},
        posting_pipeline::PostingPipeline,
    },
    domain::{
        coa::BookScope, dimensions::ExtraDimTypeCode, journal::PostingGroup,
        settlement::SettlementBatchWithLegs,
    },
    ports::{
        journal::JournalRepository,
        settlement::{SettlementRepository, SettlementScopeFilter},
    },
};
use aifina_testkit::journal_fixture::{
    CASH_VERSION, JournalFixture, RECEIVABLE_VERSION, cash_and_receivable_accounts,
};
use rusqlite::{Connection, StatementStatus, params};
use serde_json::{Value, json};
use std::collections::BTreeMap;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const PARTY: &str = "pty_00000000000000000000000001";
const CONTRACT: &str = "cnt_00000000000000000000000001";
const LEGS: &str = include_str!("../../../sql/settlement/queries/select_legs_for_batches.sql");
const DIM_ENTRIES: &str =
    include_str!("../../../sql/coa_dimensions/queries/select_dim_entries.sql");

fn fixture() -> Result<(Connection, TenantCtx, PostingGroup)> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(include_str!(
        "../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
    ))?;
    db.execute_batch("BEGIN IMMEDIATE")?;
    crate::adapters::coa::apply_coa_dimensions_migration(&db)?;
    let ctx = TenantCtx {
        org_id: OrgId::generate(),
        tenant_id: TenantId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        correlation_id: CommandReceiptId::generate(),
        active_role_id: "owner".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let org = ctx.org_id.as_str();
    db.execute_batch(&cash_and_receivable_accounts(org, "RUB"))?;
    db.execute("INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path)
        VALUES(?1,?2,1,'COMPANY','Buyer','buyer','{}',1,0,'/')", (org, PARTY))?;
    db.execute("INSERT INTO cat_contract(org_id,id,created_at,party_id,contract_number,contract_date,currency,is_active)
        VALUES(?1,?2,1,?3,'1','2026-03-01','RUB',1)", (org, CONTRACT, PARTY))?;
    let entry = JournalEntryId::generate();
    let posting = JournalFixture::new(
        org,
        ctx.actor_id.as_str(),
        entry.as_str(),
        "2026-03-06",
        CASH_VERSION,
        RECEIVABLE_VERSION,
    )
    .posting()?;
    Ok((db, ctx, posting))
}

fn count_reads(db: &Connection, sql: &str) -> rusqlite::Result<i32> {
    Ok(db.prepare_cached(sql)?.reset_status(StatementStatus::Run))
}

#[tokio::test]
async fn pages_and_rewind_attach_ordered_legs_in_one_read() -> Result<()> {
    let (db, ctx, posting) = fixture()?;
    let mut repo = SqliteSettlementRepository::new(&db, &ctx, 2000, "0".repeat(64), "settle");
    let group = PostingPipeline::commit_settlement_clearing(&mut repo, posting, 2000).await?;
    let org = ctx.org_id.as_str();
    let entry = group.identities[0].id.as_str();
    let items = [
        PrefixedUlid::generate("oit")?,
        PrefixedUlid::generate("oit")?,
    ];
    for (item, kind) in items.iter().zip(["AR_INVOICE", "AR_ADVANCE"]) {
        db.execute("INSERT INTO fin_open_item(id,org_id,book_code,item_kind,party_id,contract_id,source_document_id,source_entry_id,economic_date,currency,
            orig_amount_minor,open_amount_minor,orig_bu_base_minor,open_bu_base_minor,orig_nu_base_minor,open_nu_base_minor,created_at,updated_at)
            VALUES(?1,?2,'MGMT',?3,?4,?5,?6,?7,'2026-03-06','USD',200,200,300,300,0,0,1,1)",
            params![item.as_str(),org,kind,PARTY,CONTRACT,DocumentId::generate().as_str(),entry])?;
    }
    let mut ids = [
        PrefixedUlid::generate("sbt")?,
        PrefixedUlid::generate("sbt")?,
        PrefixedUlid::generate("sbt")?,
    ];
    // The parent page is ordered by creation time, even when IDs sort in reverse.
    ids.sort_by(|a, b| b.cmp(a));
    for (timestamp, batch) in (1..).zip(&ids) {
        db.execute("INSERT INTO fin_settlement_batch(id,org_id,book_code,allocation_mode,expected_legs,clearing_entry_id,created_at)
            VALUES(?1,?2,'MGMT','direct_on_pay',2,?3,?4)", (batch.as_str(),org,entry,timestamp))?;
        // The last header is visible in the writer transaction before its legs are inserted.
        if timestamp == 3 {
            break;
        }
        for ((item, leg), role) in items
            .iter()
            .zip(1..)
            .zip(["DEBIT_OBLIGATION", "CREDIT_SETTLEMENT"])
        {
            db.execute(
                include_str!("../../../sql/settlement/queries/insert_leg.sql"),
                params![
                    PrefixedUlid::generate("slg")?.as_str(),
                    org,
                    batch.as_str(),
                    leg,
                    item.as_str(),
                    role,
                    -10 * timestamp,
                    -15 * timestamp,
                    0,
                    0,
                    timestamp
                ],
            )?;
        }
    }
    let page = |filters: Value| -> Result<_> {
        let selector = parse_query("fin.settlement_batches", &filters.to_string())?
            .ok_or("settlement selector")?;
        Ok(query(&db, &ctx, selector)?)
    };
    let first = page(json!({"pageSize":2}))?;
    let rows: Vec<SettlementBatchWithLegs> = serde_json::from_value(first.data)?;
    assert_eq!(count_reads(&db, LEGS)?, 1);
    assert_eq!(rows.len(), 2);
    for ((row, id), ts) in rows.iter().zip(&ids).zip(1..) {
        assert_eq!(&row.batch.id, id);
        assert_eq!(row.legs.len(), 2);
        for (leg, no) in row.legs.iter().zip(1_u16..) {
            assert_eq!(leg.leg_no, no);
            assert_eq!(leg.open_item_id, items[usize::from(no - 1)]);
            assert_eq!(
                (leg.delta_amount.minor, leg.delta_amount.currency.as_str()),
                (-10 * ts, "USD")
            );
            assert_eq!(
                (leg.delta_bu_base.minor, leg.delta_bu_base.currency.as_str()),
                (-15 * ts, "RUB")
            );
        }
    }
    let last = page(json!({"pageSize":2,"cursor":first.next_cursor.ok_or("next cursor")?}))?;
    assert_eq!(last.next_cursor, None);
    assert_eq!(last.data[0]["batch"]["id"], json!(ids[2]));
    assert_eq!(last.data[0]["legs"], json!([]));
    assert_eq!(count_reads(&db, LEGS)?, 1);
    assert_eq!(
        page(json!({"batchId":PrefixedUlid::generate("sbt")?}))?.data,
        json!([])
    );
    assert_eq!(count_reads(&db, LEGS)?, 0);
    let scope = SettlementScopeFilter {
        book_code: BookScope::Mgmt,
        party_id: PartyId::parse(PARTY)?,
        contract_id: PrefixedUlid::parse(CONTRACT)?,
        currency: None,
        agency_principal_party_id: None,
    };
    assert_eq!(repo.load_active_batches_for_scope(&scope).await?, rows);
    assert_eq!(count_reads(&db, LEGS)?, 1);
    Ok(())
}

#[tokio::test]
async fn seal_reuses_dimension_set_and_still_checks_every_line_in_order() -> Result<()> {
    let (db, ctx, mut posting) = fixture()?;
    let mut repo = SqliteSettlementRepository::new(&db, &ctx, 2000, "0".repeat(64), "settle");
    let dims = BTreeMap::from([(
        ExtraDimTypeCode::LeaseContract,
        PrefixedUlid::parse(CONTRACT)?,
    )]);
    let stored = Blake3DimensionSetService::new(&mut repo, DimensionSetConfig::new(1)?)
        .intern_dimension_set(&ctx, &dims, 2000)
        .await?
        .ok_or("expected nonempty set")?;
    for line in &mut posting.entries[0].lines {
        line.dimension_set_id = Some(stored.dimension_set_id.clone());
        line.leg.extra_dims.clone_from(&dims);
    }
    let mut group = PostingPipeline::commit_settlement_clearing(&mut repo, posting, 2000).await?;
    assert_eq!(count_reads(&db, DIM_ENTRIES)?, 1);
    group.posting.entries[0].lines[1].leg.extra_dims.clear();
    let mismatch = repo.seal_group(&group).await.unwrap_err();
    assert_eq!(
        (mismatch.status, mismatch.detail.as_str()),
        (500, "dimension set does not match line")
    );
    assert_eq!(count_reads(&db, DIM_ENTRIES)?, 1);
    let mut other = ctx.clone();
    other.org_id = OrgId::generate();
    let mut other_repo =
        SqliteSettlementRepository::new(&db, &other, 2000, "0".repeat(64), "settle");
    assert_eq!(
        other_repo.seal_group(&group).await.unwrap_err().detail,
        mismatch.detail
    );
    assert_eq!(count_reads(&db, DIM_ENTRIES)?, 0);
    group.posting.entries[0].lines[0].dimension_set_id = None;
    assert_eq!(
        repo.seal_group(&group).await.unwrap_err().detail,
        "missing dimension set"
    );
    assert_eq!(count_reads(&db, DIM_ENTRIES)?, 0);
    Ok(())
}
