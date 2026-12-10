//! Source-backed write-offs, bank discrepancies and advance reclassifications.
use super::{
    capture::statutory_entry,
    service::Service,
    settlement::{Advance, contract, unique},
    *,
};
use aifina_bridges::finbridge::{EvidenceDirection, FactType, PostingPlan, ValidatedFact};
use aifina_core::{DocumentId, Money, PartyId};

pub(super) fn authorize(ctx: &TenantCtx, kind: FactType) -> Result<()> {
    use FactType::*;
    if kind == CreditNoteIssued {
        for ability in [
            Some("ledger.entry.post"),
            Some("ledger.entry.reverse"),
            aifina_pack_ru_connector::vat::dispatch::command_ability("ru.vat.purchase_book.claim"),
        ] {
            aifina_tax::adapters::dispatch::authorize(ctx, ability, false)?;
        }
    }
    if matches!(
        kind,
        WriteOffRecorded | ExposureOverRefund | ExposureOverCapture | ExposureDiscrepancy
    ) {
        let authorize =
            |ability| aifina_tax::adapters::dispatch::authorize(ctx, Some(ability), false);
        authorize("ledger.entry.post")?;
        if kind == ExposureDiscrepancy {
            authorize("bank.statement.read")?;
        }
        // RLS can hide reserve postings or another cash line in a visible sealed entry.
        if matches!(kind, WriteOffRecorded | ExposureDiscrepancy)
            && (ctx.visible_direction_ids != "*" || !ctx.read_sensitive)
        {
            return Err(ProblemDetails::from_code(
                "aifina.authz.access_denied",
                if kind == WriteOffRecorded {
                    "write-off requires visibility of the complete invoice reserve history"
                } else {
                    "bank discrepancy requires visibility of the complete journal entry"
                },
            )
            .with_status(403));
        }
        if kind == ExposureOverCapture {
            authorize("ledger.entry.reverse")?;
            aifina_tax::adapters::dispatch::authorize(
                ctx,
                aifina_pack_ru_connector::vat::dispatch::command_ability(
                    "ru.vat.sales_book.record",
                ),
                false,
            )?;
        }
    }
    Ok(())
}

pub(super) enum Position {
    WriteOff { item: String, invoice: String },
    OverCapture(Advance),
}

impl<D: JournalTx> FinBridgeStore<D> {
    pub(super) async fn check_source_visibility(
        &mut self,
        ctx: &TenantCtx,
        entry: &str,
    ) -> Result<()> {
        if ctx.visible_direction_ids == "*" && ctx.read_sensitive {
            return Ok(());
        }
        let rows = self
            .rows(
                include_str!("../../../sql/finbridge/source_visibility.sql"),
                [entry.into()],
            )
            .await?;
        let visible = |dir: &str| {
            ctx.visible_direction_ids == "*"
                || ctx
                    .visible_direction_ids
                    .split(',')
                    .any(|allowed| allowed.trim() == dir)
        };
        if rows.is_empty()
            || rows.iter().any(|r| {
                (!ctx.read_sensitive && r["sensitive"] == "1")
                    || ["entry_direction", "line_direction", "document_direction"]
                        .iter()
                        .filter_map(|k| r.get(*k))
                        .any(|dir| !visible(dir))
            })
        {
            return Err(ProblemDetails::from_code(
                "aifina.authz.access_denied",
                "original accounting evidence outside authorized scope",
            )
            .with_status(403));
        }
        Ok(())
    }

    pub(super) async fn discrepancy_source(
        &mut self,
        f: &ValidatedFact,
        buyer: &PartyId,
        contract: Option<&PrefixedUlid>,
        ctx: &TenantCtx,
    ) -> Result<(EvidenceDirection, String, DocumentId)> {
        let d = f.details();
        let lock = if D::SHARE_ROW_LOCK.is_empty() {
            ""
        } else {
            " FOR SHARE OF l,b"
        };
        let sql = format!(
            "{}{lock}",
            include_str!("../../../sql/finbridge/discrepancy_source.sql")
                .replace("/* mapped ledger account */", D::BANK_LEDGER_ACCOUNT)
        );
        let row = unique(
            self.rows(
                &sql,
                [
                    d.aggregate_ref.as_str().into(),
                    d.economic_date.to_string().into(),
                    d.money.currency.as_str().into(),
                    d.original_fact_ref.as_deref().unwrap_or("").into(),
                    buyer.as_str().into(),
                    contract
                        .ok_or_else(|| invalid("missing bank discrepancy contract"))?
                        .as_str()
                        .into(),
                ],
            )
            .await?,
            "independent bank discrepancy",
        )?;
        self.check_source_visibility(ctx, &row["entry"]).await?;
        let minor = |key: &str| row[key].parse::<i64>().map_err(invalid);
        let delta = minor("bank_minor")?
            .checked_sub(minor("posted_minor")?)
            .ok_or_else(|| invalid("bank discrepancy overflow"))?;
        let variance = minor("variance")?;
        let amount = d.ledger_money().map_err(invalid)?.minor;
        if delta == 0
            || delta.checked_abs() != Some(amount)
            || delta.signum() != variance.signum()
            || delta.unsigned_abs() > variance.unsigned_abs()
        {
            return Err(invalid(
                "unsubstantiated bank discrepancy amount or direction",
            ));
        }
        let direction = if delta > 0 {
            EvidenceDirection::Excess
        } else {
            EvidenceDirection::Shortage
        };
        let basis = format!("finbridge:discrepancy:{}:", row["balance_id"]);
        self.db.lock(self.scope.org_id.as_str(), &basis).await?;
        let used = self
            .rows(
                include_str!("../../../sql/finbridge/used_discrepancy.sql"),
                [basis.as_str().into()],
            )
            .await?;
        if !used.is_empty() {
            return Err(invalid("bank discrepancy already posted"));
        }
        Ok((
            direction,
            format!(
                "{basis}{}:{}:{}",
                row["statement_id"], row["entry"], row["cash_line"]
            ),
            DocumentId::parse(&row["document"]).map_err(invalid)?,
        ))
    }

    pub(super) async fn prepare_exposure(
        &mut self,
        ctx: &TenantCtx,
        f: &ValidatedFact,
        p: &mut PostingPlan,
        source: &Service,
    ) -> Result<Option<Position>> {
        let d = f.details();
        let gross = d.ledger_money().map_err(invalid)?;
        match d.fact_type {
            FactType::WriteOffRecorded => {
                let row = unique(
                    self.rows(
                        include_str!("../../../sql/finbridge/write_off_position.sql"),
                        [
                            d.original_fact_ref.as_deref().unwrap_or("").into(),
                            p.dimensions
                                .legal_document
                                .as_ref()
                                .map_or("", DocumentId::as_str)
                                .into(),
                            p.dimensions.buyer.as_str().into(),
                            contract(p)?.as_str().into(),
                            gross.currency.as_str().into(),
                            gross.minor.into(),
                            p.posting_date.to_string().into(),
                        ],
                    )
                    .await?,
                    "original open invoice for write-off",
                )?;
                self.check_source_visibility(ctx, &row["entry"]).await?;
                let doc = DocumentId::parse(&row["document"]).map_err(invalid)?;
                let lines = self
                    .rows(
                        include_str!("../../../sql/finbridge/invoice_reserve.sql"),
                        [
                            doc.as_str().into(),
                            p.dimensions.buyer.as_str().into(),
                            contract(p)?.as_str().into(),
                            gross.currency.as_str().into(),
                        ],
                    )
                    .await?;
                // A backdated write-off may spend only reserve that stays available
                // through every later booked date for this invoice.
                let mut net_by_day = BTreeMap::<&str, i128>::new();
                for line in &lines {
                    *net_by_day.entry(&line["day"]).or_default() +=
                        i128::from(line["reserve"].parse::<i64>().map_err(invalid)?);
                }
                let day = p.posting_date.to_string();
                let mut reserve = 0i128;
                let mut available = i128::from(gross.minor);
                for (dated, delta) in net_by_day {
                    if dated > day.as_str() {
                        available = available.min(reserve);
                    }
                    reserve += delta;
                }
                let available = i64::try_from(available.min(reserve).max(0)).map_err(invalid)?;
                if available > 0 {
                    let expense = p
                        .movements
                        .first_mut()
                        .ok_or_else(|| invalid("missing write-off movement"))?;
                    let mut reserved = expense.clone();
                    // The shipped chart posts reserve movements to the leaf of synthetic account 63.
                    reserved.debit = "63.01";
                    reserved.amount = Money::new(available, gross.currency).map_err(invalid)?;
                    expense.amount = gross.checked_sub(reserved.amount).map_err(invalid)?;
                    if expense.amount.minor == 0 {
                        *expense = reserved;
                    } else {
                        p.movements.push(reserved);
                    }
                }
                p.dimensions.legal_document = Some(doc);
                Ok(Some(Position::WriteOff {
                    item: row["item"].clone(),
                    invoice: row["source_fact_ref"].clone(),
                }))
            }
            FactType::ExposureOverCapture | FactType::ExposureOverRefund => {
                let reference = d
                    .original_fact_ref
                    .as_deref()
                    .or_else(|| d.advance_payment_refs.first().map(String::as_str))
                    .ok_or_else(|| invalid("exposure requires original capture"))?;
                if d.advance_payment_refs.iter().any(|r| r != reference)
                    || d.advance_payment_refs.len() > 1
                {
                    return Err(invalid("conflicting exposure payment references"));
                }
                let advance = self
                    .advance(p, Some(reference), None, gross, source)
                    .await?;
                self.check_source_visibility(ctx, advance.source_entry.as_str())
                    .await?;
                if p.dimensions
                    .legal_document
                    .as_ref()
                    .is_some_and(|doc| doc != &advance.payment.document_id)
                {
                    return Err(invalid("exposure source differs from original capture"));
                }
                p.dimensions.legal_document = Some(advance.payment.document_id.clone());
                Ok((d.fact_type == FactType::ExposureOverCapture)
                    .then_some(Position::OverCapture(advance)))
            }
            _ => Ok(None),
        }
    }

    pub(super) async fn apply_exposure(
        &mut self,
        ctx: &TenantCtx,
        p: &PostingPlan,
        position: Option<Position>,
        primary: &SealedGroup,
        additional: &mut Vec<SealedGroup>,
        now: i64,
    ) -> Result<()> {
        match position {
            Some(Position::WriteOff { item, invoice }) => {
                let obs = p
                    .observation
                    .as_ref()
                    .ok_or_else(|| invalid("missing write-off observation"))?;
                let until = p
                    .posting_date
                    .inner()
                    .checked_add(jiff::Span::new().years(i64::from(obs.years)))
                    .map_err(invalid)?;
                let [group] = additional.as_slice() else {
                    return Err(invalid("missing isolated observation group"));
                };
                let reason = aifina_core::canonicalize_jcs_string(&serde_json::json!({
                    "sourceFactRef": p.source_fact_ref,
                    "invoiceFactRef": invoice,
                    "observationGroupId": group.id,
                    "observeFrom": p.posting_date,
                    "observeUntil": until.to_string(),
                }))
                .map_err(invalid)?;
                let batch = PrefixedUlid::generate("sbt").map_err(invalid)?;
                self.write(
                    include_str!("../../../sql/finbridge/write_off_batch.sql"),
                    [
                        batch.as_str().into(),
                        statutory_entry(primary)?.as_str().into(),
                        reason.into(),
                        now.into(),
                    ],
                )
                .await?;
                self.write_settlement_leg(
                    &batch,
                    &item,
                    aifina_ledger::domain::settlement::SettlementLegRole::DebitObligation,
                    (-obs.movement.amount.minor, 0),
                    now,
                )
                .await?;
                Ok(())
            }
            Some(Position::OverCapture(a)) => {
                self.reclassify(ctx, p, &a, primary, additional, now).await
            }
            None => Ok(()),
        }
    }
}
