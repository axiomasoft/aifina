use super::{BTreeMap, FinBridgeStore, StreamBinding, TaxStorePort, TestResult};
use crate::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use aifina_bridges::finbridge::{FactValidator, TrustedSource, ValidatedFact};
use aifina_core::*;
use aifina_ledger::domain::periods::statutory_policy::PinnedTaxRate;
use aifina_testkit::journal_fixture::{CASH_VERSION, JournalFixture, RECEIVABLE_VERSION};
use rusqlite::{Connection, params};
use zeroize::Zeroizing;
pub(super) fn ctx() -> TenantCtx {
    TenantCtx {
        org_id: OrgId::generate(),
        tenant_id: TenantId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Service,
        session_id: SessionId::generate(),
        active_role_id: "owner".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}
pub(super) fn organization(db: &Connection, c: &TenantCtx) -> rusqlite::Result<usize> {
    db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
        VALUES(?1,?2,0,'Books','EU','EUR','LEGAL_ENTITY',1,'ACTIVE','{}')",params![c.org_id.as_str(),c.tenant_id.as_str()])
}
pub(super) fn signed_fact(
    c: &TenantCtx,
    index: usize,
) -> TestResult<(ValidatedFact, &'static str, &'static str)> {
    let mut lines = aifina_bridges::finbridge::fixtures::facts::SUBLEDGER_FACTS
        .lines()
        .skip(2 * index);
    let sig = lines.next().unwrap();
    let raw = lines.next().unwrap();
    Ok((
        FactValidator::new()?.validate(&donor(c), raw.as_bytes(), sig)?,
        sig,
        raw,
    ))
}
pub(super) fn donor(c: &TenantCtx) -> TrustedSource {
    TrustedSource {
        org_id: c.org_id.clone(),
        installation_ref: "inst_cloud_ru1".into(),
        environment: "prod".into(),
        seller_ref: "seller_example_ooo".into(),
        keys: BTreeMap::from([(
            "billing".into(),
            ed25519_dalek::SigningKey::from_bytes(&[13; 32]).verifying_key(),
        )]),
    }
}
pub(super) fn money(n: i64) -> Money {
    Money::new(n, CurrencyCode::RUB).unwrap()
}
pub(super) async fn reject_line_claims(
    store: &mut FinBridgeStore<impl TaxStorePort>,
    cursor: i64,
    claims: &[(&str, &str, Option<&str>)],
) -> TestResult {
    for &(fact, line, fx) in claims {
        assert!(
            store.record_line(fact, line, fx, cursor, 3).await.is_err(),
            "accepted claim for {fact} on {line} with FX {fx:?}"
        );
        assert!(store.provenance(fact, cursor, 3).await?.is_empty());
    }
    Ok(())
}
pub(super) fn binding() -> StreamBinding<'static> {
    StreamBinding {
        tenant_ref: "tenant",
        installation: "inst_cloud_ru1",
        environment: "prod",
        seller: "seller_example_ooo",
        subscriber: "registered-subscriber",
    }
}

pub(super) fn sealed_posting(
    conn: &Connection,
    owner: &TenantCtx,
) -> TestResult<(JournalEntryId, String, String)> {
    let entry = JournalEntryId::generate();
    conn.execute_batch(
        &JournalFixture::new(
            owner.org_id.as_str(),
            owner.actor_id.as_str(),
            entry.as_str(),
            "2026-04-01",
            CASH_VERSION,
            RECEIVABLE_VERSION,
        )
        .sql()?
        .complete(),
    )?;
    let (group, line) = conn.query_row(
        "SELECT e.posting_group_id, l.id FROM fin_journal_entry e
         JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id
         WHERE e.org_id=?1 AND e.id=?2 AND l.line_no=1",
        params![owner.org_id.as_str(), entry.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok((entry, group, line))
}

pub(super) fn revaluation(
    conn: &Connection,
    owner: &TenantCtx,
    party: &PartyId,
    contract: &PrefixedUlid,
    origin: &JournalEntryId,
    fx_entry: &JournalEntryId,
) -> TestResult<String> {
    let org = owner.org_id.as_str();
    let item = PrefixedUlid::generate("itm")?;
    conn.execute(
        "INSERT INTO fin_open_item(id,org_id,book_code,item_kind,party_id,contract_id,source_document_id,
         source_entry_id,economic_date,currency,fx_settlement_mode,orig_amount_minor,open_amount_minor,
         orig_bu_base_minor,open_bu_base_minor,orig_nu_base_minor,open_nu_base_minor,status,created_at,updated_at)
         VALUES (?1,?2,'MGMT','AR_INVOICE',?3,?4,?5,?6,'2026-04-01','EUR','MONETARY_SPOT',1,1,1,1,1,1,'OPEN',0,0)",
        params![item.as_str(),org,party.as_str(),contract.as_str(),DocumentId::generate().as_str(),origin.as_str()],
    )?;
    let fx = PrefixedUlid::generate("fxr")?;
    conn.execute(
        "INSERT INTO fin_fx_revaluation(id,org_id,book_code,reval_trigger,eval_date,source_id,account_version_id,
         open_item_id,rate_ref,rate_date,currency,functional_currency,foreign_amount_minor,prev_rate_nano,
         new_rate_nano,unit_scale,prev_bu_base_minor,new_bu_base_minor,delta_bu_minor,prev_nu_base_minor,
         new_nu_base_minor,delta_nu_base_minor,settled_nu_hist_minor,delta_nu_realized_minor,bu_entry_id,
         pack_sha256,rule_snapshot_hash,created_at_ms)
         VALUES (?1,?2,'MGMT','MONTH_END_STAGE2','2026-04-01',?1,?3,?4,'spot','2026-04-01','EUR','RUB',1,
         1000000000,2000000000,1,1,2,1,1,1,0,0,0,?5,?6,?6,1)",
        params![fx.as_str(),org,RECEIVABLE_VERSION,item.as_str(),fx_entry.as_str(),"a".repeat(64)],
    )?;
    Ok(fx.to_string())
}

pub(super) fn open_books(path: &std::path::Path) -> TestResult<SqliteLifecycleHost> {
    Ok(SqliteLifecycleHost::open(
        path,
        &Zeroizing::new([61; 32]),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?)
}

pub(super) fn pinned_rate() -> TestResult<PinnedTaxRate> {
    Ok(PinnedTaxRate {
        rule_version_id: PrefixedUlid::generate("tax")?,
        rate: RationalRate::new(1, 4)?,
        rounding: RoundingMode::HalfEven,
        pack_sha256: "a".repeat(64),
        rule_snapshot_hash: "b".repeat(64),
    })
}

// JournalFixture persists the same SealedGroup snapshot returned by PostingPipeline.
pub(super) fn posting_result(
    db: &Connection,
    owner: &TenantCtx,
    group: &str,
) -> TestResult<aifina_ledger::domain::journal::sealed::SealedGroup> {
    let payload: String = db.query_row(
        "SELECT payload FROM fin_posting_group WHERE org_id=?1 AND id=?2",
        params![owner.org_id.as_str(), group],
        |r| r.get(0),
    )?;
    Ok(serde_json::from_str(&payload)?)
}
