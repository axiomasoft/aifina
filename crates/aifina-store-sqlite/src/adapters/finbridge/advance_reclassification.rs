use super::{
    capture::statutory_entry,
    settlement::{Advance, unique},
    *,
};
use aifina_bridges::finbridge::PostingPlan;
use aifina_core::{JournalEntryId, Money};
use aifina_ledger::{
    application::red_storno_service::{PartialEmission, ReverseCommand},
    domain::{
        coa::BookScope,
        journal::JournalPair,
        settlement::{AllocationMode, SettlementBatch, SettlementBatchKind},
    },
};

impl<D: JournalTx> FinBridgeStore<D> {
    pub(super) async fn reclassify(
        &mut self,
        ctx: &TenantCtx,
        p: &PostingPlan,
        a: &Advance,
        primary: &SealedGroup,
        additional: &mut Vec<SealedGroup>,
        now: i64,
    ) -> Result<()> {
        let delta = p
            .lot
            .as_ref()
            .ok_or_else(|| invalid("missing advance delta"))?;
        let balance = self
            .lot_balance(BalanceKind::Lot, &a.payment.source_fact_ref)
            .await?
            .ok_or_else(|| invalid("missing captured advance"))?;
        self.db
            .lock(self.scope.org_id.as_str(), a.unit.as_str())
            .await?;
        let period = unique(
            self.rows(
                include_str!("../../../sql/finbridge/reclassification_period.sql"),
                [a.unit.as_str().into(), p.posting_date.to_string().into()],
            )
            .await?,
            "advance reclassification tax period",
        )?;
        if period["lock_status"] == "FILED_LOCKED" {
            return Err(invalid("advance reclassification period filed"));
        }
        if delta.vat.minor < 0 {
            let row = unique(
                self.rows(
                    include_str!("../../../sql/finbridge/original_capture_vat.sql"),
                    [delta.payment_ref.as_str().into(), a.item.as_str().into()],
                )
                .await?,
                "original sealed advance VAT pair",
            )?;
            let cmd = partial_pair_reversal(p, &row, delta.vat, &row["vat_period"])?;
            additional.push(
                self.db
                    .reverse(ctx, cmd, &format!("{}:advance-vat", p.source_fact_ref), now)
                    .await?,
            );
        }
        let entry = statutory_entry(primary)?;
        let gross = a.payment.gross;
        let clearing = PrefixedUlid::generate("oit").map_err(invalid)?;
        // Clear the debit side of the transfer against the captured advance. Its credit
        // is an outstanding payable to the payer until a separate refund settles it.
        for (item, kind) in [
            (clearing.clone(), "AP_DEBIT_MEMO"),
            (PrefixedUlid::generate("oit").map_err(invalid)?, "AP_BILL"),
        ] {
            self.write(
                include_str!("../../../sql/finbridge/reclassify_advance.sql"),
                [
                    item.as_str().into(),
                    kind.into(),
                    a.item.as_str().into(),
                    entry.as_str().into(),
                    gross.minor.into(),
                    now.into(),
                    balance.gross.minor.into(),
                    balance.vat.minor.into(),
                ],
            )
            .await?;
        }
        let batch = SettlementBatch {
            id: PrefixedUlid::generate("sbt").map_err(invalid)?,
            org_id: ctx.org_id.clone(),
            book_code: BookScope::Rsbu,
            batch_kind: SettlementBatchKind::Clearing,
            allocation_mode: AllocationMode::RetroReclass,
            expected_legs: 2,
            reversal_of_batch_id: None,
            clearing_entry_id: entry.clone(),
            vat_deduction_entry_id: additional
                .first()
                .map(statutory_entry)
                .transpose()?
                .cloned(),
            fx_realized_entry_id: None,
            write_off_reason: None,
            created_at_ms: now,
        };
        self.write(
            include_str!("../../../sql/finbridge/settlement_batch.sql"),
            [
                batch.id.as_str().into(),
                "".into(),
                entry.as_str().into(),
                batch
                    .vat_deduction_entry_id
                    .as_ref()
                    .map_or("", JournalEntryId::as_str)
                    .into(),
                now.into(),
                "retro_reclass".into(),
            ],
        )
        .await?;
        self.clear_advance_legs(&batch.id, clearing.as_str(), a, delta, now)
            .await?;
        self.db
            .reclassify_vat(ctx, &batch, &p.source_fact_ref)
            .await?;
        unique(
            self.rows(
                include_str!("../../../sql/finbridge/reclassified_residual.sql"),
                [
                    a.unit.as_str().into(),
                    a.item.as_str().into(),
                    balance
                        .gross
                        .checked_add(delta.gross)
                        .map_err(invalid)?
                        .minor
                        .into(),
                    balance
                        .vat
                        .checked_add(delta.vat)
                        .map_err(invalid)?
                        .minor
                        .into(),
                ],
            )
            .await?,
            "reclassified advance residual",
        )?;
        Ok(())
    }
}
pub(super) fn partial_pair_reversal(
    p: &PostingPlan,
    row: &Row,
    amount: Money,
    vat_period: &str,
) -> Result<ReverseCommand> {
    let original: SealedGroup = serde_json::from_str(&row["payload"]).map_err(invalid)?;
    let debit = row["debit"].parse::<u16>().map_err(invalid)?;
    let credit = row["credit"].parse::<u16>().map_err(invalid)?;
    let mut parts = Vec::new();
    for mut entry in original.posting.entries {
        let pair = entry
            .pairs
            .iter()
            .find(|pair| pair.debit_line_no == debit && pair.credit_line_no == credit)
            .ok_or_else(|| invalid("missing original reversal correspondence"))?;
        let nu = if pair.nu_amount == pair.base_amount {
            amount
        } else if pair.nu_amount.minor == 0 {
            Money::zero(amount.currency)
        } else {
            return Err(invalid("unsupported partial tax valuation"));
        };
        let mut lines = Vec::new();
        for n in [debit, credit] {
            let mut line = n
                .checked_sub(1)
                .and_then(|i| entry.lines.get(usize::from(i)))
                .cloned()
                .ok_or_else(|| invalid("missing original reversal line"))?;
            line.leg.amount = amount;
            line.leg.base_amount = amount;
            line.nu_amount = nu;
            lines.push(line);
        }
        entry.lines = lines;
        entry.pairs = vec![JournalPair {
            debit_line_no: 1,
            credit_line_no: 2,
            base_amount: amount,
            nu_amount: nu,
        }];
        parts.push(PartialEmission {
            entry,
            original_lines: vec![debit, credit],
        });
    }
    Ok(ReverseCommand {
        entry_id: JournalEntryId::parse(&row["entry"]).map_err(invalid)?,
        occurred_on: p.posting_date,
        reason: p.source_fact_ref.clone(),
        mode: None,
        partial: Some(parts),
        tax_period_nu: None,
        vat_period: Some(vat_period.into()),
        vat_sheet_kind: Some("main".into()),
    })
}
