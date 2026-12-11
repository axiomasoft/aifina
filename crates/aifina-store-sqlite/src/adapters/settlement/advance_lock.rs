//! Sibling payment projection on the same connection as the posted journal and receipt.
use super::{SqliteSettlementRepository, db_err};
use crate::adapters::sibling::identity;
use crate::adapters::tax::transaction::Transaction;
use aifina_bridges::sibling::{
    advance_lock::{AdvanceLock, PostedAdvance, TOPIC, project},
    deal::invalid,
    unavailable,
};
use aifina_core::{CurrencyCode, ProblemDetails, TenantCtx};
use aifina_ledger::{
    application::settlement_commands::{PostSettlementPaymentCommand, SettlementReceipt},
    domain::settlement::SettlementSide,
};
use aifina_tax::{
    adapters::dispatch::verify_org,
    ports::{DualDbSqlTx, TaxStorePort},
};
use ed25519_dalek::SigningKey;
use rusqlite::{Connection, OptionalExtension, params};
use zeroize::Zeroizing;

/// Keep linked contracts with missing invoice evidence so the payment fails validation.
const FACTS: &str = "WITH item AS (
 SELECT i.* FROM fin_open_item i JOIN cat_contract c ON c.org_id=i.org_id AND c.id=i.contract_id AND c.party_id=i.party_id
 WHERE i.org_id=$1 AND i.id=$2 AND i.source_entry_id=$3 AND i.item_kind='AR_ADVANCE'
 AND i.book_code='RSBU' AND i.fx_settlement_mode='ADVANCE_HISTORICAL_LOCKED' AND i.currency=c.currency AND i.currency<>'RUB'
), active AS (
 SELECT l.* FROM ext_identity_link l WHERE org_id=$1 AND entity_kind IN ('deal','contract','deal_document')
 AND COALESCE(valid_from,created_at)<=$4 AND (valid_to IS NULL OR valid_to>$4)
), contracts AS (
 SELECT l.external_system,l.external_id FROM active l JOIN item i ON i.contract_id=l.internal_id WHERE l.entity_kind IN ('deal','contract')
), invoices AS (
 SELECT l.external_system,l.external_id,d.id,d.party_id,d.contract_id,d.status FROM active l JOIN doc_header d
 ON d.org_id=l.org_id AND d.id=l.internal_id JOIN item i ON d.contract_id=i.contract_id
 OR (d.contract_id IS NULL AND EXISTS (SELECT 1 FROM contracts c WHERE l.external_system=c.external_system AND l.external_id=c.external_id || '/' || d.id))
 WHERE l.entity_kind='deal_document'
), linked AS (
 SELECT d.*,c.external_id AS binding FROM invoices d LEFT JOIN contracts c ON c.external_system=d.external_system
 UNION ALL SELECT c.external_system,NULL,NULL,NULL,NULL,NULL,c.external_id FROM contracts c WHERE NOT EXISTS (SELECT 1 FROM invoices d WHERE c.external_system=d.external_system)
)
SELECT d.external_system,i.source_entry_id AS entry_id,i.contract_id,i.economic_date AS payment_date,i.currency AS peg,
 CAST(i.orig_bu_base_minor AS TEXT) AS rub,CAST(i.orig_amount_minor AS TEXT) AS covered,d.id AS invoice_id,
 CASE WHEN d.status='POSTED' AND (d.party_id=i.party_id OR (d.binding IS NOT NULL AND d.party_id IS NULL))
 AND d.external_id=substr(d.external_id,1,36) || '/' || d.id AND (d.binding IS NULL OR d.binding=substr(d.external_id,1,36))
 THEN substr(d.external_id,1,36) END AS deal,v.number,CAST(v.vat_minor AS TEXT) AS vat
 FROM item i CROSS JOIN linked d LEFT JOIN tax_event t ON t.org_id=i.org_id AND t.source_doc_id=i.source_document_id
 AND t.tenant_id=$5 AND t.event_status='COMMITTED' AND EXISTS (SELECT 1 FROM ru_vat_invoice v
 WHERE v.org_id=t.org_id AND v.tax_event_id=t.id AND v.invoice_kind='ADVANCE_ASCHF'
 AND (i.advance_vat_invoice_id IS NULL OR v.id=i.advance_vat_invoice_id))
 LEFT JOIN ru_vat_invoice v ON v.org_id=t.org_id AND v.tax_event_id=t.id
 AND (i.advance_vat_invoice_id IS NULL OR v.id=i.advance_vat_invoice_id)
 AND v.invoice_kind='ADVANCE_ASCHF' AND v.direction='ISSUED' AND v.counterparty_id=i.party_id
 AND v.currency_code='RUB' AND v.gross_minor=i.orig_bu_base_minor AND EXISTS (SELECT 1 FROM fin_journal_line l
 WHERE l.org_id=i.org_id AND l.entry_id=i.vat_entry_id AND l.book_code='RSBU' AND l.side='debit'
 AND l.base_amount_minor=v.vat_minor AND l.contract_id=i.contract_id AND l.party_id=i.party_id)
 AND EXISTS (SELECT 1 FROM ru_vat_sales_book b WHERE b.org_id=i.org_id AND b.vat_invoice_id=v.id AND b.kvo_code='02')
 LIMIT 2";

/// Read the advance tail of an incoming RUB payment and its required source documents.
pub async fn posted(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
    result: &str,
) -> Result<Option<PostedAdvance>, ProblemDetails> {
    let payment: PostSettlementPaymentCommand = serde_json::from_str(raw).map_err(invalid)?;
    let receipt: SettlementReceipt = serde_json::from_str(result).map_err(invalid)?;
    let Some(item) = receipt.advance_open_item_id else {
        return Ok(None);
    };
    if payment.side != SettlementSide::Ar
        || payment.amount.currency != CurrencyCode::RUB
        || payment.functional_currency != CurrencyCode::RUB
    {
        return Ok(None);
    }
    verify_org(db, ctx).await?;
    let at = payment
        .economic_date
        .to_utc_midnight_ms()
        .map_err(invalid)?;
    let args = vec![
        ctx.org_id.as_str().into(),
        item.as_str().into(),
        receipt.entry_id.as_str().into(),
        at.into(),
        ctx.tenant_id.as_str().into(),
    ];
    let rows = db.rows(FACTS, args).await?;
    match rows.as_slice() {
        [] => Ok(None),
        [row] => serde_json::from_value(serde_json::json!(row))
            .map(Some)
            .map_err(invalid),
        _ => Err(invalid("ambiguous Sibling payment or VAT invoice")),
    }
}

/// Verify the temporal deal binding, including aliases, and publish its canonical UUID.
pub fn bind_deal(
    ctx: &TenantCtx,
    advance: &mut PostedAdvance,
    rows: Vec<identity::LinkRow>,
    at: i64,
) -> Result<(), ProblemDetails> {
    let [link] = rows.as_slice() else {
        return Err(invalid("missing or ambiguous Sibling deal identity"));
    };
    let canonical = link.1.clone();
    // The shared resolver consumes only the verified organization from placement.
    let scope = aifina_bridges::sibling::Placement {
        external_system: advance.external_system.clone(),
        org_id: ctx.org_id.clone(),
        tenant_id: ctx.tenant_id.clone(),
        account_id: String::new(),
        company_id: String::new(),
        principals: Vec::new(),
    };
    identity::resolve(&scope, rows, "deal", &advance.deal, at)?;
    advance.deal = canonical;
    Ok(())
}

/// Load the server's 32-byte Ed25519 seed only when a linked payment needs signing.
pub fn signing_key() -> Result<SigningKey, ProblemDetails> {
    let missing = || unavailable("Sibling outbox signing key unavailable");
    let path = std::env::var_os("AIFINA_SIBLING_SIGNING_KEY_PATH").ok_or_else(missing)?;
    let bytes = Zeroizing::new(std::fs::read(path).map_err(|_| missing())?);
    Ok(SigningKey::from_bytes(
        bytes.as_slice().try_into().map_err(|_| missing())?,
    ))
}

/// Parameterized append under the deal's transaction lock (the local writer serializes all deals).
pub const APPEND: &str =
    "INSERT INTO sync_outbox(org_id,id,created_at,idempotency_key,item_type,aggregate_id,
 logical_version,payload,policy,status,attempt_count)
 SELECT o.id,$3,$4,$3,$5,$6,1+COALESCE((SELECT MAX(logical_version) FROM sync_outbox
 WHERE org_id=o.id AND item_type=$5 AND aggregate_id=$6),0),$7,'LOCAL_PROJECTION','PENDING',0
 FROM core_organization o WHERE o.id=$1 AND o.tenant_account_id=$2 AND o.deleted_at IS NULL";

/// Committed stream shared by pending push delivery and cursor catch-up, with journal visibility.
pub const PAGE:&str="SELECT s.logical_version,s.payload FROM sync_outbox s
 JOIN core_organization o ON o.id=s.org_id AND o.tenant_account_id=$2 AND o.deleted_at IS NULL
 WHERE s.org_id=$1 AND s.aggregate_id=$3 AND s.item_type=$4 AND s.logical_version>$5
 AND (NOT $8 OR s.status='PENDING') AND EXISTS (SELECT 1 FROM fin_journal_entry j JOIN fin_journal_line l
 ON l.org_id=j.org_id AND l.entry_id=j.id WHERE j.org_id=s.org_id AND j.id='jrn_' || substr(s.id,5)
 AND (NOT j.is_sensitive_entry OR $7) AND ($6='*' OR replace(',' || $6 || ',', ',' || l.direction_id || ',', '') <> ',' || $6 || ','))
 ORDER BY s.logical_version LIMIT 50";

/// Read pending push deliveries or the full cursor history for an admitted deal subscriber.
pub fn page(
    tx: &crate::standalone_db_opener::LocalImmediateTx,
    ctx: &TenantCtx,
    deal: &str,
    after: i64,
    pending_only: bool,
) -> Result<Vec<(i64, String)>, ProblemDetails> {
    aifina_bridges::sibling::uuid_v7(deal)?;
    let args = rusqlite::named_params! {
        "$1":ctx.org_id.as_str(), "$2":ctx.tenant_id.as_str(), "$3":deal, "$4":TOPIC,
        "$5":after, "$6":ctx.visible_direction_ids, "$7":ctx.read_sensitive, "$8":pending_only
    };
    select(tx.conn().map_err(db_err)?, PAGE, args).map_err(db_err)
}

fn select<T, P: rusqlite::Params>(conn: &Connection, sql: &str, args: P) -> rusqlite::Result<Vec<T>>
where
    T: for<'a> TryFrom<&'a rusqlite::Row<'a>, Error = rusqlite::Error>,
{
    conn.prepare_cached(sql)?
        .query_map(args, |r| r.try_into())?
        .collect()
}

pub(super) fn replay(
    conn: &Connection,
    ctx: &TenantCtx,
    key: &str,
    hash: &str,
) -> Result<Option<String>, ProblemDetails> {
    let saved=conn.query_row("SELECT r.payload_sha256,r.result_json FROM cmd_receipt r JOIN core_organization o
        ON o.id=r.org_id AND o.tenant_account_id=?2 AND o.deleted_at IS NULL WHERE r.org_id=?1 AND r.idempotency_key=?3
        AND r.command_type='settlement.payment.post' AND r.status='COMPLETED'",
        params![ctx.org_id.as_str(),ctx.tenant_id.as_str(),key],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional().map_err(db_err)?;
    match saved {
        Some((old, _)) if old != hash => {
            Err(invalid("payment idempotency fingerprint mismatch").with_status(409))
        }
        Some((_, raw)) => Ok(Some(raw)),
        None => Ok(None),
    }
}

pub(super) async fn write(
    repo: &mut SqliteSettlementRepository<'_>,
    raw: &str,
    result: &str,
    signer: impl FnOnce() -> Result<SigningKey, ProblemDetails>,
) -> Result<(), ProblemDetails> {
    let mut db = Transaction(repo.conn);
    let Some(mut advance) = posted(&mut db, repo.ctx, raw, result).await? else {
        return Ok(());
    };
    let at = advance.payment_date.to_utc_midnight_ms().map_err(invalid)?;
    let ctx = repo.ctx;
    let (org, tenant) = (ctx.org_id.as_str(), ctx.tenant_id.as_str());
    let args = params![
        org,
        "deal",
        &advance.deal,
        at,
        advance.external_system.as_str(),
        tenant
    ];
    let rows = select(repo.conn, identity::LINK_SQL, args).map_err(db_err)?;
    bind_deal(ctx, &mut advance, rows, at)?;
    let event = project(repo, advance, repo.now_ms).await?;
    record(repo, result, &event, signer).await
}

async fn record(
    repo: &SqliteSettlementRepository<'_>,
    result: &str,
    event: &AdvanceLock,
    signer: impl FnOnce() -> Result<SigningKey, ProblemDetails>,
) -> Result<(), ProblemDetails> {
    let ctx = repo.ctx;
    let mut db = Transaction(repo.conn);
    db.execute("INSERT INTO cmd_receipt(org_id,id,created_at,updated_at,command_type,idempotency_key,payload_sha256,status,status_code,result_json)
        VALUES($1,$2,$3,$3,'settlement.payment.post',$4,$5,'COMPLETED',200,$6)",vec![ctx.org_id.as_str().into(),
        ctx.correlation_id.as_str().into(),repo.now_ms.into(),repo.idempotency_key.into(),repo.request_hash.clone().into(),result.into()]).await?;
    let envelope = event.signed(&signer()?)?;
    let args = rusqlite::named_params! {
                    "$1":ctx.org_id.as_str(),"$2":ctx.tenant_id.as_str(),"$3":event.event_id.as_str(),
                    "$4":repo.now_ms,"$5":TOPIC,"$6":event.deal_uuid.to_string(),"$7":envelope
    };
    let count = repo.conn.execute(APPEND, args).map_err(db_err)?;
    if count != 1 {
        return Err(invalid("payment outbox scope mismatch"));
    }
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn advance_lock_outbox_atomic() -> Result<(), Box<dyn std::error::Error>> {
    use crate::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
    use aifina_core::*;
    use aifina_testkit::journal_fixture::*;
    use aifina_testkit::settlement_scenario::fx::seed_fx_reference_sql;
    let root = tempfile::tempdir()?;
    let path = root.path().join("accounting.db");
    let dek = Zeroizing::new([53u8; 32]);
    let ctx: TenantCtx = serde_json::from_value(
        serde_json::json!({"tenantId":TenantId::generate(),"orgId":OrgId::generate(),
        "actorId":ActorId::generate(),"actorKind":"human","sessionId":SessionId::generate(),"activeRoleId":"standalone_owner",
        "policyEpoch":1,"staffEpoch":1,"correlationId":CommandReceiptId::generate(),"visibleDirectionIds":"*","readSensitive":true}),
    )?;
    let (org, tenant) = (ctx.org_id.as_str(), ctx.tenant_id.as_str());
    let contract = PrefixedUlid::generate("cnt")?;
    let (party, invoice) = (PartyId::generate(), DocumentId::generate());
    let deal = "01963a80-7c10-7000-8000-556677889900";
    let db = Connection::open(format!(
        "file:{}?cipher=chacha20&key=raw:hex:{}",
        path.display(),
        hex::encode(*dek)
    ))?;
    db.execute_batch("PRAGMA foreign_keys=ON; BEGIN IMMEDIATE")?;
    db.execute_batch(include_str!(
        "../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
    ))?;
    crate::adapters::journal::apply_journal_migration(&db)?;
    db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
        VALUES(?1,?2,0,'Books','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",params![org,tenant])?;
    db.execute("INSERT INTO party_party(id,org_id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path)
        VALUES(?1,?2,0,'legal_entity','Buyer','buyer','{}',1,0,'/')",params![party.as_str(),org])?;
    db.execute("INSERT INTO cat_contract(id,org_id,created_at,party_id,contract_number,contract_date,currency,is_active)
        VALUES(?1,?2,0,?3,'1','2026-03-10','USD',1)",params![contract.as_str(),org,party.as_str()])?;
    db.execute_batch(&seed_fx_reference_sql(false, &ctx.org_id)?)?;
    db.execute_batch(&cash_and_receivable_accounts(org, "RUB").replace("'62'", "'62.32'"))?;
    db.execute_batch("COMMIT")?;
    drop(db);
    let host =
        SqliteLifecycleHost::open(path, &dek, SyncProfile::Normal, DeviceProfile::Desktop, 0)?;
    let hash = jcs_sha256_hex(&(org, contract.as_str(), 45_000_000))?;
    let entry = JournalEntryId::generate();
    let result =
        canonicalize_jcs_string(&serde_json::json!({"entryId":entry,"postingGroupId":entry}))?;
    let attempt = async |available: bool| -> Result<String, ProblemDetails> {
        let tx = host.begin_immediate_write().await.map_err(db_err)?;
        let db = tx.conn().map_err(db_err)?;
        if let Some(raw) = replay(db, &ctx, "payment", &hash)? {
            return Ok(raw);
        }
        let mut payment = JournalFixture::new(
            org,
            ctx.actor_id.as_str(),
            entry.as_str(),
            "2026-03-10",
            CASH_VERSION,
            RECEIVABLE_VERSION,
        );
        payment.amount = 45_000_000;
        payment.statutory = true;
        db.execute_batch(&payment.sql().map_err(db_err)?.complete())
            .map_err(db_err)?;
        let mut repo = SqliteSettlementRepository::new(db, &ctx, 1, hash.clone(), "payment");
        let facts=serde_json::from_value(serde_json::json!({"external_system":"SIBLING","entry_id":entry,"contract_id":contract,"invoice_id":invoice,
            "deal":deal,"payment_date":"2026-03-10","rub":"45000000","vat":"8114754","covered":"500000","peg":"USD","number":"АВ-418"})).map_err(invalid)?;
        let event = project(&mut repo, facts, 1).await?;
        record(&repo, &result, &event, || {
            available
                .then(aifina_testkit::license::test_signing_key)
                .ok_or_else(|| unavailable("signer unavailable"))
        })
        .await?;
        tx.commit().map_err(db_err)?;
        Ok(result.clone())
    };
    assert_eq!(attempt(false).await.unwrap_err().status, 503);
    let counts = async || -> Result<(i64, i64, i64), Box<dyn std::error::Error>> {
        let tx = host.begin_immediate_write().await?;
        Ok(tx.conn()?.query_row("SELECT (SELECT count(*) FROM fin_journal_entry),(SELECT count(*) FROM cmd_receipt),(SELECT count(*) FROM sync_outbox)",[],|r|r.try_into())?)
    };
    assert_eq!(counts().await?, (0, 0, 0));
    assert_eq!(attempt(true).await?, result);
    assert_eq!(attempt(false).await?, result);
    assert_eq!(counts().await?, (2, 1, 1));
    let tx = host.begin_immediate_write().await?;
    let pending = page(&tx, &ctx, deal, 0, true)?;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].0, 1);
    let envelope: serde_json::Value = serde_json::from_str(&pending[0].1)?;
    assert_eq!(envelope["event"]["snapshotKind"], "ADVANCE_LOCK");
    assert_eq!(page(&tx, &ctx, deal, 0, false)?, pending);
    assert!(page(&tx, &ctx, deal, 1, false)?.is_empty());
    Ok(())
}
