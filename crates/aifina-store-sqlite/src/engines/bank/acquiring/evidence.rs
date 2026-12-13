//! Fiscal receipts grouped into open shifts, isolated by receiving bank account.
use super::*;
use aifina_core::{DocumentId, PrefixedUlid, WireMoney};
use aifina_treasury::{
    acquiring::{
        reconciliation_engine::{FiscalReceipt, MatchReferences},
        subset_sum_solver::ShiftCandidate,
    },
    dedup::StatementScope,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Receipt {
    id: DocumentId,
    shift_id: PrefixedUlid,
    closed_on: BusinessDate,
    gross: WireMoney,
    expected_net: WireMoney,
    #[serde(default)]
    network_id: String,
    evidence_v2: Option<aifina_ports::tabular::SlipEvidence>,
}

pub(super) async fn save(
    db: &mut impl TaxStorePort,
    scope: &StatementScope,
    receipts: &[Receipt],
    currency: aifina_core::CurrencyCode,
) -> Result<(), ProblemDetails> {
    for r in receipts {
        let gross = r.gross.minor_in(currency).map_err(invalid)?;
        let net = r.expected_net.minor_in(currency).map_err(invalid)?;
        if gross <= 0
            || !(0..=gross).contains(&net)
            || match &r.evidence_v2 {
                Some(e) => !e.valid(&r.network_id) || e.operation_date > r.closed_on,
                None => r.network_id.trim().is_empty(),
            }
        {
            return Err(invalid("invalid fiscal evidence"));
        }
        let args = vec![
            scope.org.as_str().into(),
            r.id.as_str().into(),
            scope.account.as_str().into(),
            r.shift_id.as_str().into(),
            r.closed_on.to_string().into(),
            currency.as_str().into(),
            gross.into(),
            net.into(),
            r.network_id.as_str().into(),
            r.evidence_v2
                .as_ref()
                .map(crate::engines::bank::storage::encode)
                .transpose()?
                .unwrap_or_default()
                .into(),
        ];
        let changed=db.execute("INSERT INTO bnk_acquiring_receipt(org_id,id,account_id,shift_id,closed_on,currency_code,gross_minor,expected_minor,network_id,evidence_jcs)
          VALUES($1,$2,$3,$4,$5,$6,$7,$8,NULLIF($9,''),NULLIF($10,'')) ON CONFLICT(org_id,id) DO NOTHING",args.clone()).await?;
        if changed==0 && db.rows("SELECT id FROM bnk_acquiring_receipt WHERE org_id=$1 AND id=$2 AND account_id=$3 AND shift_id=$4 AND closed_on=$5 AND currency_code=$6 AND gross_minor=$7 AND expected_minor=$8 AND coalesce(network_id,'')=$9 AND coalesce(evidence_jcs,'')=$10",args).await?.is_empty(){
            return Err(invalid("conflicting receipt identity"));
        }
    }
    Ok(())
}

pub(super) async fn open(
    db: &mut impl TaxStorePort,
    scope: &StatementScope,
    batch: &PaymentId,
    day: BusinessDate,
    currency: aifina_core::CurrencyCode,
) -> Result<(Vec<FiscalReceipt>, Vec<ShiftCandidate>, ReceiptEvidence), ProblemDetails> {
    let rows=db.rows("SELECT id,shift_id,closed_on,CAST(gross_minor AS TEXT) AS gross,CAST(expected_minor AS TEXT) AS net,network_id,evidence_jcs FROM bnk_acquiring_receipt
        WHERE org_id=$1 AND account_id=$2 AND currency_code=$3 AND closed_on BETWEEN $4 AND $5 AND (batch_id IS NULL OR batch_id=$6) ORDER BY closed_on,id",
        vec![scope.org.as_str().into(),scope.account.as_str().into(),currency.as_str().into(),day.checked_add_days(-4).map_err(invalid)?.to_string().into(),day.to_string().into(),batch.as_str().into()]).await?;
    let mut facts = ReceiptEvidence::new();
    let mut receipts = Vec::new();
    let mut groups = BTreeMap::<PrefixedUlid, ShiftCandidate>::new();
    for r in rows {
        let date = r["closed_on"].parse().map_err(invalid)?;
        let id: PrefixedUlid = r["shift_id"].parse().map_err(invalid)?;
        let mut net: i64 = r["net"].parse().map_err(invalid)?;
        if let Some(raw) = r.get("evidence_jcs") {
            let item: aifina_ports::tabular::SlipEvidence =
                serde_json::from_str(raw).map_err(invalid)?;
            if matches!(
                item.operation,
                SlipOperation::Refund | SlipOperation::Chargeback
            ) {
                net = -net;
            }
            facts.insert(r["id"].clone(), item);
        }
        let shift = groups.entry(id.clone()).or_insert_with(|| ShiftCandidate {
            scope: scope.clone(),
            shift_id: id,
            closed_on: date,
            net: Money::zero(currency).into(),
        });
        if shift.closed_on != date {
            return Err(invalid("inconsistent shift date"));
        }
        shift.net.minor = shift
            .net
            .minor
            .checked_add(net)
            .ok_or_else(|| invalid("shift overflow"))?;
        receipts.push(FiscalReceipt {
            scope: scope.clone(),
            id: r["id"].parse().map_err(invalid)?,
            date,
            gross: Money::new(r["gross"].parse().map_err(invalid)?, currency).map_err(invalid)?,
            references: MatchReferences {
                network_id: r.get("network_id").cloned(),
                ..Default::default()
            },
        });
    }
    Ok((
        receipts,
        groups.into_values().filter(|s| s.net.minor > 0).collect(),
        facts,
    ))
}
