use super::{
    capture::statutory_entry,
    settlement::{Advance, Settlement, contract, document, unique},
    settlement_books::BookOperation,
    *,
};
use aifina_bridges::finbridge::{PostingPlan, ValidatedFact};
use aifina_core::{JournalEntryId, Money};
use aifina_ledger::domain::settlement::SettlementLegRole;
use serde_json::json;
impl<D: JournalTx> FinBridgeStore<D> {
    pub(super) async fn write_settlement_leg(
        &mut self,
        batch: &PrefixedUlid,
        item: &str,
        role: SettlementLegRole,
        amounts: (i64, i64),
        now: i64,
    ) -> Result<PrefixedUlid> {
        let id = PrefixedUlid::generate("slg").map_err(invalid)?;
        let number = match role {
            SettlementLegRole::DebitObligation => 1i64,
            SettlementLegRole::CreditSettlement => 2,
        };
        self.write(
            include_str!("../../../sql/finbridge/settlement_leg.sql"),
            [
                id.as_str().into(),
                batch.as_str().into(),
                number.into(),
                item.into(),
                role.as_str().into(),
                amounts.0.into(),
                amounts.1.into(),
                now.into(),
            ],
        )
        .await?;
        Ok(id)
    }

    pub(super) async fn clear_advance_legs(
        &mut self,
        batch: &PrefixedUlid,
        debt: &str,
        advance: &Advance,
        delta: &aifina_bridges::finbridge::LotChange,
        now: i64,
    ) -> Result<PrefixedUlid> {
        self.write_settlement_leg(
            batch,
            debt,
            SettlementLegRole::DebitObligation,
            (delta.gross.minor, 0),
            now,
        )
        .await?;
        self.write_settlement_leg(
            batch,
            advance.item.as_str(),
            SettlementLegRole::CreditSettlement,
            (delta.gross.minor, delta.vat.minor),
            now,
        )
        .await
    }

    async fn open_position(
        &mut self,
        p: &PostingPlan,
        kind: &str,
        entry: &JournalEntryId,
        gross: Money,
        now: i64,
    ) -> Result<String> {
        let item = PrefixedUlid::generate("oit").map_err(invalid)?.to_string();
        self.write(
            include_str!("../../../sql/finbridge/refunded_or_invoiced_item.sql"),
            [
                item.as_str().into(),
                kind.into(),
                document(p)?.as_str().into(),
                entry.as_str().into(),
                p.posting_date.to_string().into(),
                gross.minor.into(),
                now.into(),
                p.dimensions.buyer.as_str().into(),
                contract(p)?.as_str().into(),
                gross.currency.as_str().into(),
                p.vat_entry
                    .as_ref()
                    .ok_or_else(|| invalid("missing document tax"))?
                    .amount
                    .minor
                    .into(),
            ],
        )
        .await?;
        Ok(item)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "journal results and verified sources belong to one fact transaction"
    )]
    pub(super) async fn settle(
        &mut self,
        ctx: &TenantCtx,
        f: &ValidatedFact,
        p: &PostingPlan,
        settlement: &Settlement,
        primary: &SealedGroup,
        additional: &[SealedGroup],
        now: i64,
    ) -> Result<()> {
        if let Settlement::Credit(source) = settlement {
            return self
                .credit_register(ctx, p, source, primary, additional, now)
                .await;
        }
        if matches!(settlement, Settlement::Other) {
            return Ok(());
        }
        let gross = f.details().ledger_money().map_err(invalid)?;
        let entry = statutory_entry(primary)?;
        let book = p
            .vat_entry
            .as_ref()
            .ok_or_else(|| invalid("missing settlement book plan"))?;
        let vat_entry = (book.amount.minor > 0)
            .then(|| statutory_entry(additional.first().unwrap_or(primary)))
            .transpose()?;
        let batch = PrefixedUlid::generate("sbt").map_err(invalid)?;
        let credit;
        let mut shipment_event = None;
        let op = match settlement {
            Settlement::Invoice {
                unit,
                number,
                payments,
            } => {
                self.open_position(p, "AR_INVOICE", entry, gross, now)
                    .await?;
                let body = aifina_core::canonicalize_jcs_string(
                    &json!({"sourceDocId":document(p)?,"filingUnitId":unit}),
                )
                .map_err(invalid)?;
                let raw = aifina_pack_ru_connector::usn::command(
                    &mut self.db,
                    &aifina_tax_host::CountryPackHost,
                    ctx,
                    "tax.commit",
                    &body,
                    &format!("{}:tax", p.source_fact_ref),
                    now,
                )
                .await?;
                shipment_event = Some(
                    serde_json::from_str::<aifina_tax::ports::contracts::EventReceipt>(&raw)
                        .map_err(invalid)?
                        .aggregate_id,
                );
                BookOperation::Shipment {
                    unit,
                    number,
                    payments,
                    obligation: entry,
                }
            }
            Settlement::Other => return Ok(()),
            _ => {
                let (advance, debt, original, shipment) = match settlement {
                    Settlement::Allocation {
                        advance,
                        debt,
                        shipment,
                    } => (advance, debt.clone(), None, Some(shipment)),
                    Settlement::Refund { advance } => {
                        self.verify_refund(ctx, f, p, advance, entry, now).await?;
                        (
                            advance,
                            self.open_position(p, "AP_OVERPAYMENT", entry, gross, now)
                                .await?,
                            None,
                            None,
                        )
                    }
                    Settlement::Reversal {
                        advance,
                        debt,
                        batch,
                        ..
                    } => (advance, debt.clone(), Some(batch), None),
                    _ => return Err(invalid("missing settlement source")),
                };
                let delta = p
                    .lot
                    .as_ref()
                    .ok_or_else(|| invalid("missing settlement delta"))?;
                self.write(
                    include_str!("../../../sql/finbridge/settlement_batch.sql"),
                    [
                        batch.as_str().into(),
                        original.map_or("", String::as_str).into(),
                        entry.as_str().into(),
                        vat_entry.map_or("", JournalEntryId::as_str).into(),
                        now.into(),
                        "clearing_entry".into(),
                    ],
                )
                .await?;
                credit = self
                    .clear_advance_legs(&batch, &debt, advance, delta, now)
                    .await?;
                BookOperation::Change {
                    advance,
                    shipment,
                    batch: &batch,
                    leg: &credit,
                    restore: original.is_some(),
                }
            }
        };
        self.db
            .settlement_books(
                ctx,
                &SettlementRegister {
                    op,
                    shipment_event,
                    plan: p,
                    gross,
                    entry: vat_entry.unwrap_or(entry),
                },
                now,
            )
            .await
    }

    async fn verify_refund(
        &mut self,
        ctx: &TenantCtx,
        f: &ValidatedFact,
        p: &PostingPlan,
        a: &Advance,
        entry: &JournalEntryId,
        now: i64,
    ) -> Result<()> {
        let doc = document(p)?;
        let gross = f.details().ledger_money().map_err(invalid)?;
        let vat = p
            .vat_entry
            .as_ref()
            .ok_or_else(|| invalid("missing refund VAT"))?
            .amount;
        let row = unique(
            self.rows(
                include_str!("../../../sql/finbridge/refund_document.sql"),
                [
                    doc.as_str().into(),
                    a.unit.as_str().into(),
                    p.posting_date.to_string().into(),
                    gross.currency.as_str().into(),
                    gross.minor.into(),
                    vat.minor.into(),
                    now.into(),
                ],
            )
            .await?,
            "refund document",
        )?;
        if row["regime"].starts_with("ru_usn_") != p.income.is_some() {
            return Err(invalid("refund regime differs from plan"));
        }
        if let Some(income) = &p.income {
            let bank = unique(
                self.rows(
                    include_str!("../../../sql/finbridge/settled_bank_entry.sql"),
                    [
                        f.details().aggregate_ref.as_str().into(),
                        gross.currency.as_str().into(),
                        gross.minor.into(),
                    ],
                )
                .await?,
                "refund bank transaction",
            )?;
            if bank["side"] != "debit" || bank["day"] != income.date.to_string() {
                return Err(invalid("refund bank date or direction differs"));
            }
            self.refund_cash(ctx, p, a, entry, income, now).await?;
        }
        Ok(())
    }
}
