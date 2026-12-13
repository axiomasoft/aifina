//! Shared acquisition reconciliation in the receipt transaction on both stores.
mod evidence;
mod settlement;
use crate::engines::bank::{
    statement::StatementStore,
    storage::{encode_value, invalid, optional_row, scope},
};
use aifina_core::{BusinessDate, Money, PaymentId, ProblemDetails, TenantCtx, jcs_sha256_hex};
use aifina_parser_sandbox::{SandboxedParserHost, resolve_parser_worker_binary};
use aifina_ports::tabular::{
    AcquiringFormat, AcquiringRegistryParserPort, Channel, ParsedAcquiringRegistry, SlipOperation,
};
use aifina_tax::ports::{TaxStorePort, contracts::TaxContext};
use aifina_treasury::acquiring::{
    posting_service::Posting,
    reconciliation_engine::{
        AcquiringReconciliationEngine, ReceiptEvidence, ReceiptLink, SettlementMatch, payout,
    },
};
pub use aifina_treasury::adapters::sql::acquiring_journal::{
    AcquiringJournal, JournalMapping, group,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Command key shared by HTTP and the native bridge.
pub const RECONCILE: &str = "treasury.reconcile_acquiring_settlement";
/// Read back a batch in its owning organization.
pub const VIEW: &str = "bank.acquiring.batch";

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Operation {
    ReconcileSettlement,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Command {
    #[serde(rename = "operation")]
    _operation: Option<Operation>,
    account_id: PaymentId,
    settlement_tx_id: Option<PaymentId>,
    carry_from_id: Option<PaymentId>,
    #[serde(default)]
    receipts: Vec<evidence::Receipt>,
    file: Option<File>,
    #[serde(default)]
    adjustments: settlement::Adjustments,
    #[serde(default)]
    fee_documents: BTreeMap<String, TaxContext>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct File {
    format: AcquiringFormat,
    file_base64: String,
}
impl File {
    fn parse(&self) -> Result<ParsedAcquiringRegistry, ProblemDetails> {
        if self.file_base64.len() > aifina_parser_sandbox::ipc::MAX_IPC_FRAME_BYTES.div_ceil(3) * 4
        {
            return Err(invalid("register exceeds parser limit"));
        }
        let worker = resolve_parser_worker_binary().ok_or_else(|| {
            ProblemDetails::from_code("aifina.parser.unavailable", "parser worker unavailable")
                .with_status(503)
        })?;
        SandboxedParserHost::new(worker, None).parse_acquiring(
            self.format,
            &STANDARD.decode(&self.file_base64).map_err(invalid)?,
        )
    }
}

pub(crate) async fn reconcile(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    raw: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    let cmd: Command = serde_json::from_str(raw).map_err(invalid)?;
    let org = ctx.org_id.as_str();
    let account = cmd.account_id.as_str();
    let tx = cmd
        .settlement_tx_id
        .as_ref()
        .map(PaymentId::as_str)
        .unwrap_or_default();
    db.lock(org, account).await?;
    let file = cmd.file.as_ref().map(File::parse).transpose()?;
    let mut credit = if tx.is_empty() {
        None
    } else {
        Some(
            crate::engines::bank::statement::rows::load(
                db,
                ctx,
                "AND account_id=$2 AND id=$3",
                vec![org.into(), account.into(), tx.into()],
            )
            .await?
            .pop()
            .ok_or_else(|| invalid("missing settlement"))?,
        )
    };
    let currency = aifina_core::CurrencyCode::RUB;
    let (original, date) = if let Some(c) = &credit {
        if c.entry.amount.currency != currency
            || c.entry.amount.minor <= 0
            || !c.entry.is_credit
            || c.expired
        {
            return Err(invalid("expected a positive ruble credit"));
        }
        (c.entry.amount, c.entry.booking_date)
    } else {
        (
            Money::zero(currency),
            file.as_ref()
                .ok_or_else(|| invalid("missing register"))?
                .registry
                .settlement_date,
        )
    };
    let statement_scope = aifina_treasury::dedup::StatementScope {
        org: ctx.org_id.clone(),
        account: account.parse().map_err(invalid)?,
    };
    let existing=optional_row(db,"SELECT id,status,journal_entry_id,registry_hash FROM bnk_acquiring_batch WHERE org_id=$1 AND account_id=$2 AND settlement_tx_id=$3",vec![org.into(),account.into(),tx.into()]).await?;
    let batch: PaymentId = match &existing {
        Some(b) => b["id"].parse().map_err(invalid)?,
        None => PaymentId::generate(),
    };
    let prior = existing.as_ref().and_then(|b| b.get("journal_entry_id"));
    if let Some(c) = &mut credit {
        if prior.map(String::as_str) != c.journal_entry_id.as_ref().map(|id| id.as_str()) {
            return Err(invalid("statement already posted elsewhere"));
        }
        c.journal_entry_id = None;
        if !c.needs_posting() {
            return Err(invalid("unsettled statement"));
        }
    }
    let mut a = cmd.adjustments.amounts(currency)?;
    let source = cmd
        .carry_from_id
        .as_ref()
        .map(PaymentId::as_str)
        .unwrap_or_default();
    if a[5] < 0 || !source.is_empty() {
        let r=optional_row(db,"SELECT CAST(carry_out_minor AS TEXT) AS balance FROM bnk_acquiring_batch WHERE org_id=$1 AND account_id=$2 AND id=$3 AND settlement_date<=$4 AND currency_code=$5 AND carry_out_minor<>0 AND status IN ('REGISTERED','RECONCILED')",vec![org.into(),account.into(),source.into(),date.to_string().into(),currency.as_str().into()]).await?.ok_or_else(||invalid("missing carry source"))?;
        if a[5].to_string() != r["balance"] {
            return Err(invalid("carry mismatch"));
        }
    }
    let digest = file
        .as_ref()
        .map(|f| {
            if source.is_empty() {
                jcs_sha256_hex(&(f, &cmd.adjustments, &cmd.fee_documents))
            } else {
                jcs_sha256_hex(&(f, &cmd.adjustments, &cmd.fee_documents, source))
            }
            .map_err(invalid)
        })
        .transpose()?;
    if let Some(b) = &existing
        && b["status"] == "RECONCILED"
    {
        if digest.is_some() && digest.as_ref() != b.get("registry_hash") {
            return Err(invalid("final batch evidence changed"));
        }
        return result(db, ctx, &batch).await;
    }
    if file.is_none() && (a != [0; 7] || !cmd.fee_documents.is_empty()) {
        return Err(invalid("adjustments require register"));
    }
    if prior.is_some() && file.is_none() && cmd.receipts.is_empty() {
        return result(db, ctx, &batch).await;
    }
    evidence::save(db, &statement_scope, &cmd.receipts, currency).await?;
    let (receipts, shifts, facts) =
        evidence::open(db, &statement_scope, &batch, date, currency).await?;
    let mut gross = original.minor;
    let mut fee = 0;
    let mut channel = String::new();
    enum Allocation {
        Hold,
        Provisional(Vec<aifina_core::PrefixedUlid>),
        Final(Vec<ReceiptLink>),
    }
    let matched = if let Some(f) = &file {
        let net;
        (gross, fee, net) = settlement::amounts(f, &mut a)?;
        if date != f.registry.settlement_date || original.minor != net {
            Allocation::Hold
        } else {
            AcquiringReconciliationEngine::allocate(&statement_scope, f, &receipts, &facts)
                .map_err(invalid)?
                .map_or(Allocation::Hold, Allocation::Final)
        }
    } else {
        match AcquiringReconciliationEngine::reconcile(
            credit.as_ref().ok_or_else(|| invalid("missing credit"))?,
            None,
            &receipts,
            &shifts,
        )
        .map_err(invalid)?
        {
            SettlementMatch::SubsetSumProvisional(ids) => Allocation::Provisional(ids),
            _ => Allocation::Hold,
        }
    };
    if tx.is_empty() && matches!(matched, Allocation::Hold) {
        return Err(invalid("unmatched noncredit register"));
    }
    if existing.is_none() {
        db.execute("INSERT INTO bnk_acquiring_batch(org_id,id,account_id,settlement_tx_id,settlement_date,currency_code,status,gross_minor,net_minor,fee_gross_minor,fee_net_minor,fee_vat_minor) VALUES($1,$2,$3,NULLIF($4,''),$5,$6,'DISCREPANCY_HOLD',$7,$7,0,0,0)",vec![org.into(),batch.as_str().into(),account.into(),tx.into(),date.to_string().into(),original.currency.as_str().into(),original.minor.into()]).await?;
    }
    let mut legs = Vec::new();
    let mut vat = 0;
    let status = match matched {
        Allocation::Hold => {
            if prior.is_some() {
                return Err(invalid(
                    "evidence conflicts with posted provisional settlement",
                ));
            }
            return result(db, ctx, &batch).await;
        }
        Allocation::Provisional(ids) => {
            // The solver returns at most 24 shifts.
            let mut args = vec![
                batch.as_str().into(),
                org.into(),
                account.into(),
                date.checked_add_days(-4)
                    .map_err(invalid)?
                    .to_string()
                    .into(),
                date.to_string().into(),
                original.currency.as_str().into(),
            ];
            let shifts = crate::engines::bank::storage::bind_ids(
                &mut args,
                ids.iter().map(|id| id.as_str()),
            );
            db.execute(&format!("UPDATE bnk_acquiring_receipt SET batch_id=$1 WHERE org_id=$2 AND account_id=$3
                AND closed_on BETWEEN $4 AND $5 AND currency_code=$6 AND batch_id IS NULL AND shift_id IN ({shifts})"), args).await?;
            "SUBSET_SUM_PROVISIONAL"
        }
        Allocation::Final(links) => {
            let file = file.as_ref().ok_or_else(|| invalid("missing registry"))?;
            let totals =
                settlement::slips(db, ctx, &batch, file, &links, &cmd.fee_documents, now).await?;
            (channel, vat, legs) = (totals.channel, totals.vat, totals.legs);
            settlement::adjustment_legs(&mut legs, a, original.currency)?;
            db.execute("UPDATE bnk_acquiring_receipt SET batch_id=NULL WHERE org_id=$1 AND account_id=$2 AND batch_id=$3",vec![org.into(),account.into(),batch.as_str().into()]).await?;
            for chunk in links.chunks(crate::engines::bank::storage::ID_CHUNK) {
                let mut args = vec![batch.as_str().into(), org.into(), account.into()];
                let ids = crate::engines::bank::storage::bind_ids(
                    &mut args,
                    chunk.iter().map(|link| link.receipt_id.as_str()),
                );
                let n = db.execute(&format!("UPDATE bnk_acquiring_receipt SET batch_id=$1 WHERE org_id=$2 AND account_id=$3
                    AND batch_id IS NULL AND id IN ({ids})"), args).await?;
                if n != chunk.len() as u64 {
                    return Err(invalid("receipt already claimed"));
                }
            }
            if tx.is_empty() {
                "REGISTERED"
            } else {
                "RECONCILED"
            }
        }
    };
    if prior.is_none() && !tx.is_empty() {
        legs.insert(
            0,
            Posting {
                debit: "51",
                credit: "57.03",
                amount: original,
            },
        );
    }
    let journal = if legs.is_empty() {
        None
    } else {
        let mapping = JournalMapping::load(db, ctx, &cmd.account_id).await?;
        Some(
            db.post(
                ctx,
                date,
                &mapping,
                &legs,
                &format!("{batch}/{status}"),
                now,
            )
            .await?,
        )
    };
    let entry = prior
        .map(String::as_str)
        .or_else(|| journal.as_ref().map(|id| id.as_str()))
        .unwrap_or_default();
    if prior.is_none() && !tx.is_empty() {
        let n=db.execute("UPDATE bnk_statement_tx SET journal_entry_id=$1 WHERE org_id=$2 AND account_id=$3 AND id=$4 AND journal_entry_id IS NULL",vec![entry.into(),org.into(),account.into(),tx.into()]).await?;
        if n != 1 {
            return Err(invalid("statement credit already claimed"));
        }
    }
    db.execute("UPDATE bnk_acquiring_batch SET status=$1,journal_entry_id=NULLIF($2,''),fee_entry_id=NULLIF($3,''),registry_hash=NULLIF($4,''),gross_minor=$5,fee_gross_minor=$6,fee_net_minor=$7,fee_vat_minor=$8,
        refunds_minor=$9,chargebacks_minor=$10,representments_minor=$11,reserve_hold_minor=$12,reserve_release_minor=$13,carry_in_minor=$14,carry_out_minor=$15,channel_kind=NULLIF($19,''),carry_from_id=NULLIF($20,'')
        WHERE org_id=$16 AND account_id=$17 AND id=$18",vec![status.into(),entry.into(),journal.as_ref().filter(|_|prior.is_some()).map(|id|id.as_str()).unwrap_or_default().into(),digest.as_deref().unwrap_or_default().into(),gross.into(),fee.into(),(fee-vat).into(),vat.into(),a[0].into(),a[1].into(),a[2].into(),a[3].into(),a[4].into(),a[5].into(),a[6].into(),org.into(),account.into(),batch.as_str().into(),channel.into(),source.into()]).await?;
    result(db, ctx, &batch).await
}

pub(crate) async fn view(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &str,
) -> Result<String, ProblemDetails> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Filter {
        batch_id: PaymentId,
    }
    scope(db, ctx).await?;
    result(
        db,
        ctx,
        &serde_json::from_str::<Filter>(filters)
            .map_err(invalid)?
            .batch_id,
    )
    .await
}
async fn result(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    batch: &PaymentId,
) -> Result<String, ProblemDetails> {
    let r=optional_row(db,"SELECT status,settlement_tx_id,journal_entry_id,currency_code,CAST(net_minor AS TEXT) AS net,CAST(fee_gross_minor AS TEXT) AS fee,CAST(fee_vat_minor AS TEXT) AS vat,CAST(carry_out_minor AS TEXT) AS carry,CAST(gross_minor-refunds_minor AS TEXT) AS income,CAST(refunds_minor AS TEXT) AS refunds FROM bnk_acquiring_batch WHERE org_id=$1 AND id=$2",vec![ctx.org_id.as_str().into(),batch.as_str().into()]).await?.ok_or_else(||ProblemDetails::from_code("aifina.resource.not_found","unknown batch").with_status(404))?;
    let currency = r["currency_code"].parse().map_err(invalid)?;
    let money = |k: &str| Money::new(r[k].parse().map_err(invalid)?, currency).map_err(invalid);
    encode_value(
        &serde_json::json!({"aggregateId":batch,"status":r["status"],"settlementTxId":r.get("settlement_tx_id"),"carryOut":money("carry")?,"refunds":money("refunds")?,"grossIncome":if r["status"]=="RECONCILED" {money("income")?}else{Money::zero(currency)},"journalEntryId":r.get("journal_entry_id"),"payout":money("net")?,"fee":money("fee")?,"feeVat":money("vat")?}),
    )
}
