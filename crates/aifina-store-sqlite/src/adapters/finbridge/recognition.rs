use super::service::outcome;
use super::*;
use aifina_bridges::finbridge::{Movement, PostingDimensions};
use aifina_core::{BusinessDate, CurrencyCode, DocumentId, Money, PartyId};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Installment {
    pub invoice: String,
    pub date: BusinessDate,
    #[serde(rename = "attempt")]
    _attempt: Option<aifina_core::CommandReceiptId>,
}

impl<D: JournalTx> FinBridgeStore<D> {
    pub(super) async fn recognize(
        &mut self,
        ctx: &TenantCtx,
        stream: &str,
        request: Installment,
        now: i64,
    ) -> Result<String> {
        let Installment { invoice, date, .. } = request;
        self.claim([invoice.as_str()]).await?;
        if date > BusinessDate::from_utc_ms(now).map_err(invalid)? {
            return Err(invalid("installment is not due"));
        }
        let rows = self
            .rows(
                include_str!("../../../sql/finbridge/recognition_schedule.sql"),
                [stream.into(), invoice.as_str().into()],
            )
            .await?;
        let r = rows
            .first()
            .ok_or_else(|| invalid("invoice schedule outside subscription"))?;
        self.check_source_visibility(ctx, &r["entry_id"]).await?;
        let pending = self
            .pending_schedule(&invoice)
            .await?
            .ok_or_else(|| invalid("missing schedule"))?;
        let Some(&amount) = pending.get(&date) else {
            return outcome(stream, "NO_PENDING_INSTALLMENT");
        };
        let dims = PostingDimensions {
            buyer: PartyId::parse(&r["buyer_party_id"]).map_err(invalid)?,
            contract: Some(
                PrefixedUlid::parse_with_prefix("cnt", &r["contract_id"]).map_err(invalid)?,
            ),
            legal_document: r
                .get("source_document_id")
                .map(|s| DocumentId::parse(s))
                .transpose()
                .map_err(invalid)?,
        };
        let m = Movement {
            debit: "98.01",
            credit: "90.01.1",
            amount,
            is_red_storno: false,
        };
        if self.period(date).await?.state
            != aifina_ledger::domain::settlement::PeriodLockState::Open
        {
            return Err(aifina_core::problem_from_code(
                "aifina.ledger.period_closed",
                "recognition period closed",
            )
            .with_status(409));
        }
        let (management_accounts, direction, article) = self.journal_dimensions(&dims).await?;
        let event = JournalEvent {
            date,
            economic: date,
            dims: &dims,
            movements: &[m],
            management_accounts: &management_accounts,
            direction,
            article,
            valuation: journal::RevenueValuation::Recognition,
            currency: CurrencyCode::parse(&r["functional_currency"]).map_err(invalid)?,
        };
        let p = self
            .progress(stream)
            .await?
            .ok_or_else(|| invalid("missing stream"))?;
        let version = p
            .version
            .checked_add(1)
            .ok_or_else(|| invalid("effects version exhausted"))?;
        let g = self
            .db
            .post(ctx, &event, &format!("{invoice}:recognition:{date}"), now)
            .await?;
        for book in ["RSBU", "NU", "MGMT"] {
            self.record_recognition(&invoice, date, book, g.id.as_str(), amount)
                .await?;
        }
        self.link_group(&invoice, &g, p.processed, version).await?;
        self.finish_installment(&invoice, date, amount).await?;
        let recognized = Money::new(r["recognized"].parse().map_err(invalid)?, amount.currency)
            .map_err(invalid)?
            .checked_add(amount)
            .map_err(invalid)?;
        self.update_schedule(
            &invoice,
            recognized,
            if pending.len() == 1 {
                "COMPLETED"
            } else {
                "ACTIVE"
            },
        )
        .await?;
        self.set_progress(stream, &p, p.processed, p.pending, version)
            .await?;
        outcome(g.id.as_str(), "RECOGNIZED")
    }
}
