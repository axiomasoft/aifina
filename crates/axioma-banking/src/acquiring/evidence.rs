//! Shift-to-registry receipt matcher and Dual-DB `bank_acquiring_match` persistence over
//! [`DualDbSqlTx`].

use std::collections::BTreeMap;

use aifina_core::{BusinessDate, Money, PaymentId, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::{DualDbSqlTx, SqlParam};

use crate::dedup::StatementScope;
use crate::domain::AcquiringSlipBatch;
use crate::storage::{encode_jcs, invalid_request, verify_org_bank_scope};

use super::reconciliation_engine::{
    AcquiringReconciliationEngine, FiscalReceipt, MatchReferences, RegistryEvidence,
    SettlementMatch,
};

/// Durable acquiring reconciliation match record persisted in `bank_acquiring_match`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcquiringMatchRecord {
    /// Unique acquiring match identifier.
    pub id: PaymentId,
    /// Receiving bank account identifier.
    pub account_id: PrefixedUlid,
    /// Linked bank statement entry identifier.
    pub statement_entry_id: PrefixedUlid,
    /// Settlement booking date.
    pub settlement_date: BusinessDate,
    /// Gross sales minor units.
    pub gross_minor: i64,
    /// Net settlement credit minor units.
    pub net_minor: i64,
    /// Acquirer fee minor units.
    pub fee_minor: i64,
    /// ISO 4217 currency code.
    pub currency_code: String,
    /// Disposition (`RECONCILED` | `SUBSET_SUM_PROVISIONAL` | `DISCREPANCY_HOLD`).
    pub status: String,
    /// Canonical JCS array of matched receipt/shift links.
    pub matched_links_jcs: String,
}

/// Matches a slice of operational/POS [`FiscalReceipt`]s across multiple imported
/// [`AcquiringSlipBatch`] registries, rejecting any receipt matched ambiguously across batches.
pub fn match_shift_receipts_across_batches(
    scope: &StatementScope,
    receipts: &[FiscalReceipt],
    batches: &[(&AcquiringSlipBatch, &BTreeMap<String, MatchReferences>)],
) -> Result<Vec<(PrefixedUlid, String)>, ProblemDetails> {
    let mut links = BTreeMap::<PrefixedUlid, String>::new();
    for (registry, references) in batches {
        let evidence = RegistryEvidence {
            scope,
            registry,
            references,
        };
        let matched = AcquiringReconciliationEngine::match_receipts(&evidence, receipts)
            .map_err(invalid_request)?;
        for link in matched.into_iter().flatten() {
            if links.insert(link.receipt_id, link.slip_id).is_some() {
                return Err(ProblemDetails::from_code(
                    "axioma.bank.ambiguous_acquiring_link",
                    "receipt matched across multiple acquiring registries",
                )
                .with_status(409));
            }
        }
    }
    Ok(links.into_iter().collect())
}

/// Parameters for persisting a reconciliation outcome into `bank_acquiring_match`.
pub struct SaveAcquiringMatch<'a> {
    /// Unique acquiring match identifier.
    pub match_id: &'a PaymentId,
    /// Receiving bank account identifier.
    pub account_id: &'a PrefixedUlid,
    /// Linked bank statement entry identifier.
    pub statement_entry_id: &'a PrefixedUlid,
    /// Settlement booking date.
    pub settlement_date: BusinessDate,
    /// Gross sales amount.
    pub gross: Money,
    /// Net settlement credit amount.
    pub net: Money,
    /// Acquirer commission fee amount.
    pub fee: Money,
    /// Reconciliation outcome.
    pub outcome: &'a SettlementMatch,
    /// Current timestamp in Unix epoch milliseconds.
    pub now_ms: i64,
}

/// Persists a reconciliation disposition into `bank_acquiring_match` inside the active
/// [`DualDbSqlTx`].
pub async fn save_acquiring_match(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    input: &SaveAcquiringMatch<'_>,
) -> Result<(), ProblemDetails> {
    verify_org_bank_scope(db, ctx).await?;
    if input.gross.currency != input.net.currency || input.gross.currency != input.fee.currency {
        return Err(invalid_request("acquiring match currency mismatch"));
    }
    let (status, links_jcs) = match input.outcome {
        SettlementMatch::Reconciled { links, .. } => {
            let pairs: Vec<(&str, &str)> = links
                .iter()
                .map(|l| (l.slip_id.as_str(), l.receipt_id.as_str()))
                .collect();
            ("RECONCILED", encode_jcs(&pairs)?)
        }
        SettlementMatch::SubsetSumProvisional(shift_ids) => {
            let ids: Vec<&str> = shift_ids.iter().map(PrefixedUlid::as_str).collect();
            ("SUBSET_SUM_PROVISIONAL", encode_jcs(&ids)?)
        }
        SettlementMatch::DiscrepancyHold => ("DISCREPANCY_HOLD", "[]".to_owned()),
    };

    let sql = "INSERT INTO bank_acquiring_match (
        org_id, id, account_id, statement_entry_id, settlement_date,
        currency_code, gross_minor, net_minor, fee_minor, status,
        matched_links_jcs, created_at_ms, updated_at_ms
    ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)
    ON CONFLICT (org_id, statement_entry_id) DO UPDATE SET
        gross_minor = excluded.gross_minor,
        net_minor = excluded.net_minor,
        fee_minor = excluded.fee_minor,
        status = excluded.status,
        matched_links_jcs = excluded.matched_links_jcs,
        updated_at_ms = excluded.updated_at_ms";
    let args: Vec<SqlParam> = vec![
        ctx.org_id.as_str().into(),
        input.match_id.as_str().into(),
        input.account_id.as_str().into(),
        input.statement_entry_id.as_str().into(),
        input.settlement_date.to_string().into(),
        input.gross.currency.as_str().into(),
        input.gross.minor.into(),
        input.net.minor.into(),
        input.fee.minor.into(),
        status.into(),
        links_jcs.into(),
        input.now_ms.into(),
        input.now_ms.into(),
    ];
    db.execute(sql, args).await?;
    Ok(())
}
