//! Signed settlement and statutory cash selection under the PG application role.
#![forbid(unsafe_code)]
#[path = "support/finbridge_host.rs"]
mod finbridge_host;
pub mod support;
use support::metadata_database;
use support::metadata_database as database;
const DB: &str = "settle";
#[expect(
    dead_code,
    reason = "Only placement and command are needed for the test entitlement"
)]
#[path = "../../aifina-api/tests/support/journal_host.rs"]
mod journal_host;
#[path = "../../aifina-api/tests/support/licensed_bus.rs"]
mod licensed_bus;
use aifina_core::*;
use aifina_store_sqlite::adapters::finbridge::{
    fixtures::{Case, facts::*, service},
    service::{INGEST, Service},
};
use aifina_testkit::finbridge::{AccountingSetup, SettlementSetup};
use ed25519_dalek::SigningKey;
use finbridge_host::{FixtureDb, Host};
use serde_json::{Value, json};
use std::sync::Arc;
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

// The shared setup spans chart management, publishing and provisioning.
// Dispatch under the appropriate PG persona for each real command.
struct SetupBus<'a>(&'a aifina_store_pg::PgCommandBus);
impl CommandBus for SetupBus<'_> {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> aifina_ports::BoxFuture<'a, Result<aifina_ports::CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            let mut actor = ctx.clone();
            if cmd.command_key == "tax.install_pack" {
                actor.active_role_id = "org_admin".into();
            }
            self.0.dispatch(&actor, cmd).await
        })
    }
}

fn licensed(mut host: Host) -> TestResult<Host> {
    let router = journal_host::placement(&host.runtime, &[&host.ctx]);
    host.bus = licensed_bus::licensed_bus(host.bus, router)?;
    Ok(host)
}

async fn setup(name: &'static str) -> TestResult<Host> {
    let mut host = licensed(Host::fresh(name).await?)?;
    licensed_bus::activate_license(&host.bus, &host.ctx, 1).await?;
    SettlementSetup
        .seed(
            &FixtureDb::new(&host.owner, &host.ctx),
            &SetupBus(&host.bus),
            &host.ctx,
            Case::Usn,
            jiff::Timestamp::now().as_second(),
        )
        .await?;
    host.ctx.actor_kind = ActorKind::Service;
    Ok(host)
}

fn payment(split: bool) -> Value {
    delivery(&SigningKey::from_bytes(&[13; 32]), 0, |f| {
        f["cursorSeq"] = json!("1");
        f["taxContext"]["vatRateCode"] = json!("VAT_22_122");
        if split {
            change_identity(f, "pay_01JEF901A2B3C4D5E6F7G8H9J9");
            f["money"]["amount"] = json!("9999999999999.99");
            f["externalLegalDocId"] = json!("9007199254741211");
        } else {
            change_identity(f, "pay_01JEF901A2B3C4D5E6F7G8H9JB");
            f["externalLegalDocId"] = json!("9007199254741214");
        }
    })
}

#[path = "selected_cash/evidence.rs"]
mod evidence;
#[path = "selected_cash/isolation.rs"]
mod isolation;
#[path = "selected_cash/rejections.rs"]
mod rejections;
// Exercise the private transaction implementation without widening the store API.
#[path = "../src/adapters/tax/transaction.rs"]
mod transaction;
use aifina_ledger::domain::periods::statutory_policy::PinnedTaxRate;
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{
    PgStoreError, TenantPrologueCtx, TenantTx, begin_write_tx, tenant_tx, with_pg_tx_hook,
};
use aifina_store_sqlite::engines::usn::{SelectedCash, commit_selected_cash};
use aifina_tax_host::CountryPackHost;
use evidence::{state, verify};

struct Expected {
    number: &'static str,
    gross: i64,
    vat: i64,
    net: i64,
    ytd: i64,
    status: &'static str,
}

const COMBINED: Expected = Expected {
    number: "FB-ORD",
    gross: 7_320_000,
    vat: 1_320_000,
    net: 6_000_000,
    ytd: 28_406_020_000,
    status: "BELOW",
};
const SPLIT: Expected = Expected {
    number: "FB-MAX",
    gross: 999_999_999_999_999,
    vat: 180_327_868_852_459,
    net: 819_672_131_147_540,
    ytd: 819_700_531_167_540,
    status: "BREACHED",
};

async fn write(host: &Host) -> TestResult<TenantTx<'_>> {
    Ok(begin_write_tx(
        &host.runtime,
        &TenantPrologueCtx::from_verified_tenant_ctx(&host.ctx, 1, false)?,
    )
    .await?)
}

async fn book(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
    cash: &SelectedCash,
    reference: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    commit_selected_cash(
        &mut transaction::Transaction(tx.conn()),
        &CountryPackHost,
        ctx,
        cash,
        &format!("{reference}:tax"),
        now,
        false,
    )
    .await
}

async fn selection(host: &Host, expected: &Expected) -> TestResult<SelectedCash> {
    // Resolve the cash pair independently of the income register and receipt.
    let rows: Vec<(String,String,String,String,String,String,String)>=sqlx::query_as(
        "SELECT d.id,j.id,j.posting_group_id,p.filing_unit_id,r.id,p.pack_sha256,p.rule_snapshot_hash
        FROM doc_header d JOIN fin_journal_entry j ON j.org_id=d.org_id AND j.document_id=d.id AND j.book_code='RSBU'
        JOIN fin_entry_seal s ON s.org_id=j.org_id AND s.entry_id=j.id
        JOIN fin_journal_corr_pair c ON c.org_id=j.org_id AND c.entry_id=j.id
        JOIN fin_account_version a ON a.org_id=c.org_id AND a.id=c.debit_account_ver_id AND a.code='51'
        JOIN tax_period_lock p ON p.org_id=j.org_id AND p.reporting_period='2026-Q2'
        JOIN tax_rule r ON r.org_id=p.org_id AND r.rule_code='ru.vat.22_122.advance'
        WHERE d.org_id=$1 AND d.number=$2 AND d.total_minor=$3 AND d.total_tax_minor=$4")
        .bind(host.ctx.org_id.as_str()).bind(expected.number).bind(expected.gross).bind(expected.vat).fetch_all(&host.owner).await?;
    let [(doc, entry, group, unit, rule, digest, hash)] = rows.as_slice() else {
        return Err("missing or ambiguous sealed cash".into());
    };
    Ok(SelectedCash {
        document: DocumentId::parse(doc)?,
        entry: JournalEntryId::parse(entry)?,
        group: JournalEntryId::parse(group)?,
        filing_unit: TaxId::parse(unit)?,
        settlement_channel: "bank_wire".into(),
        bank_date: BusinessDate::parse("2026-04-02")?,
        income: Money::new(expected.net, CurrencyCode::RUB)?,
        policy: PinnedTaxRate {
            rule_version_id: PrefixedUlid::parse(rule)?,
            rate: RationalRate::new(22, 122)?,
            rounding: RoundingMode::HalfUp,
            pack_sha256: digest.to_owned(),
            rule_snapshot_hash: hash.to_owned(),
        },
    })
}
fn subscription(host: &Host) -> TestResult<Arc<Service>> {
    let mut svc = service(&host.ctx, &SigningKey::from_bytes(&[13; 32]));
    Arc::get_mut(&mut svc)
        .ok_or("already shared subscription")?
        .simplified_tax = true;
    Ok(svc)
}

async fn signed(name: &'static str, split: bool, expected: &Expected) -> TestResult {
    let host = setup(name).await?;
    if !split {
        isolation::locks(&host).await?;
    }
    let reference = source(&payment(split));
    let r = subscription(&host)?
        .dispatch(&host.bus, &host.ctx, INGEST, payment(split))
        .await?;
    assert_eq!(r.data["outcome"], "POSTED", "{:?}", r.data);
    let cash = selection(&host, expected).await?;
    let (primary, groups, vat_is_cash): (String, i64, bool) = sqlx::query_as(
        "SELECT f.posting_group_id,count(*),i.vat_entry_id=i.source_entry_id
         FROM finbridge_inbox_fact f JOIN finbridge_fact_posting_group m
         ON m.org_id=f.org_id AND m.source_fact_ref=f.source_fact_ref
         JOIN fin_open_item i ON i.org_id=f.org_id AND i.source_entry_id=$1
         JOIN ru_vat_advance_ledger a ON a.org_id=i.org_id AND a.open_item_id=i.id
         JOIN ru_vat_invoice v ON v.org_id=a.org_id AND v.id=a.vat_invoice_id
         JOIN ru_usn_kudir_entry k ON k.org_id=v.org_id AND k.tax_event_id=v.tax_event_id
         WHERE f.source_fact_ref=$2 AND k.source_entry_id=i.source_entry_id
         AND i.source_document_id=$3 AND i.book_code='RSBU' AND i.currency='RUB'
         AND i.economic_date='2026-04-02' AND i.orig_amount_minor=$4 AND i.orig_vat_minor=$5
         AND i.vat_rate_num=22 AND i.vat_rate_den=122 AND i.orig_amount_minor-i.orig_vat_minor=k.income_gr4_minor
         GROUP BY f.posting_group_id,i.vat_entry_id,i.source_entry_id",
    )
    .bind(cash.entry.as_str())
    .bind(&reference)
    .bind(cash.document.as_str())
    .bind(expected.gross)
    .bind(expected.vat)
    .fetch_one(&host.owner)
    .await?;
    assert_eq!(primary, cash.group.as_str());
    assert_eq!(
        (groups, vat_is_cash),
        if split { (2, false) } else { (1, true) }
    );
    let event = verify(&host, &cash, expected, &reference).await?;
    if !split {
        isolation::exercise(&host, &cash).await?;
    }
    let before = state(&host).await?;
    let host = licensed(host.reopen().await?)?;
    let replay = subscription(&host)?
        .dispatch(&host.bus, &host.ctx, INGEST, payment(split))
        .await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(replay.cmd_receipt_id, r.cmd_receipt_id);
    replay_selection(&host, &cash, &event).await?;
    rejections::after_replay(&host, &cash).await?;
    assert_eq!(verify(&host, &cash, expected, &reference).await?, event);
    assert_eq!(state(&host).await?, before);
    Ok(())
}

async fn replay_selection(host: &Host, cash: &SelectedCash, event: &str) -> TestResult {
    let mut tx = write(host).await?;
    let raw = book(
        &mut tx,
        &host.ctx,
        cash,
        "replay",
        jiff::Timestamp::now().as_millisecond(),
    )
    .await?;
    assert_eq!(serde_json::from_str::<Value>(&raw)?["aggregateId"], event);
    tx.commit().await?;
    Ok(())
}

#[tokio::test]
async fn signed_combined_capture() -> TestResult {
    signed("combined", false, &COMBINED).await
}
#[tokio::test]
async fn signed_split_capture() -> TestResult {
    signed("split", true, &SPLIT).await
}

// Capture the actual posting payloads from the signed writer after both registers
// have been updated, then force a failure before it can complete the receipt.
async fn interrupted(host: &Host) -> TestResult<Vec<String>> {
    let before = state(host).await?;
    let payloads = Arc::new(std::sync::OnceLock::new());
    let saved = Arc::clone(&payloads);
    const STAGED: &str="SELECT g.payload::jsonb->>'posting' FROM fin_posting_group g
                JOIN finbridge_fact_posting_group m ON m.org_id=g.org_id AND m.posting_group_id=g.id
                JOIN finbridge_inbox_fact f ON f.org_id=m.org_id AND f.source_fact_ref=m.source_fact_ref
                JOIN tax_event e ON e.org_id=f.org_id AND e.idempotency_key=f.source_fact_ref||':tax'
                JOIN tax_ledger_entry l ON l.org_id=e.org_id AND l.event_id=e.id AND l.tax_amount_minor=180327868852459
                JOIN ru_usn_kudir_entry k ON k.org_id=e.org_id AND k.tax_event_id=e.id AND k.income_gr4_minor=819672131147540
                JOIN tax_threshold_state t ON t.org_id=k.org_id AND t.filing_unit_id=k.filing_unit_id
                WHERE t.tx_count=1 AND t.status='BREACHED' AND t.gross_amount_minor=819700531167540
                ORDER BY g.sequence DESC";
    let svc = subscription(host)?;
    let result = with_pg_tx_hook(
        Arc::new(move |tx| {
            let saved = Arc::clone(&saved);
            Box::pin(async move {
                let groups: Vec<String> = sqlx::query_scalar(STAGED)
                    .fetch_all(tx.conn())
                    .await
                    .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                assert_eq!(groups.len(), 2);
                assert!(saved.set(groups).is_ok());
                Err(PgStoreError::Metadata(
                    ProblemDetails::from_code(
                        "aifina.tax.storage_error",
                        "stop after tax registers",
                    )
                    .with_status(500),
                ))
            })
        }),
        svc.dispatch(&host.bus, &host.ctx, INGEST, payment(true)),
    )
    .await;
    let err = result.err().ok_or("unexpected commit")?;
    assert_eq!(
        (err.status, err.code.as_str(), err.detail.as_str()),
        (500, "aifina.tax.storage_error", "stop after tax registers")
    );
    assert_eq!(state(host).await?, before);
    Ok(Arc::into_inner(payloads)
        .and_then(|v| v.into_inner())
        .ok_or("missing signed postings")?)
}

// Ingest always emits the cash group first. Re-submit the two real groups
// through the journal writer in the opposite order, before selecting either.
#[tokio::test]
async fn vat_sealed_first_and_invalid_selectors() -> TestResult {
    let host = setup("vat_first").await?;
    let groups = interrupted(&host).await?;
    let reference = source(&payment(true));
    let host = licensed(host.reopen().await?)?;
    for (index, posting) in groups.iter().enumerate() {
        host.bus
            .dispatch(
                &host.ctx,
                CommandEnvelope {
                    command_key: "ledger.post_manual_memo".into(),
                    payload: serde_json::from_str(posting)?,
                    idempotency_key: format!("vat-first-post-{index}"),
                },
            )
            .await?;
    }
    let cash = selection(&host, &SPLIT).await?;
    let order:Vec<String>=sqlx::query_scalar(
        "SELECT a.code FROM fin_journal_entry j JOIN fin_entry_seal s ON s.org_id=j.org_id AND s.entry_id=j.id
         JOIN fin_journal_corr_pair p ON p.org_id=j.org_id AND p.entry_id=j.id
         JOIN fin_account_version a ON a.org_id=j.org_id AND a.id=p.debit_account_ver_id
         WHERE j.document_id=$1 AND j.book_code='RSBU' ORDER BY j.sequence")
        .bind(cash.document.as_str()).fetch_all(&host.owner).await?;
    assert_eq!(order, ["76.АВ", "51"]);
    rejections::exercise(&host, &cash).await?;
    let mut tx = write(&host).await?;
    let raw = book(
        &mut tx,
        &host.ctx,
        &cash,
        &reference,
        jiff::Timestamp::now().as_millisecond(),
    )
    .await?;
    tx.commit().await?;
    let event = verify(&host, &cash, &SPLIT, &reference).await?;
    assert_eq!(serde_json::from_str::<Value>(&raw)?["aggregateId"], event);
    let before = state(&host).await?;
    let host = licensed(host.reopen().await?)?;
    replay_selection(&host, &cash, &event).await?;
    rejections::after_replay(&host, &cash).await?;
    assert_eq!(state(&host).await?, before);
    Ok(())
}
