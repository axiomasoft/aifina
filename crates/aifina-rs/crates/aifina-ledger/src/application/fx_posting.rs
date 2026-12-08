//! FX journal posting, WORM fact recording, and red-storno reversal helpers.

use std::collections::BTreeMap;

use aifina_core::{
    BusinessDate, CurrencyCode, JournalEntryId, Money, PrefixedUlid, ProblemDetails, QtyMicro,
};

use crate::application::fx_revaluation::FxRevaluationService;
use crate::application::posting_pipeline::PostingPipeline;
use crate::application::red_storno_service::{RedStornoService, ReverseCommand};
use crate::application::settlement_gl::{make_pair, resolve_code};
use crate::domain::coa::{AccountVersion, BookScope, LegInput, LegSide};
use crate::domain::dimensions::HotDimensionSlots;
use crate::domain::fx::{
    ExchangeQuote, FxPolicySnapshot, FxRevalTrigger, PositionNature, RevalPlan, fx_error, gen_fx_id,
};
use crate::domain::journal::storno::StornoMode;
use crate::domain::journal::{JournalEntry, JournalLine, PostingGroup, ReconBridgeCode};
use crate::ports::fx::{FxRevaluationRecord, FxValuationRepository};

pub(crate) struct FactCtx<'a> {
    pub(crate) book: BookScope,
    pub(crate) trigger: FxRevalTrigger,
    pub(crate) eval_date: BusinessDate,
    pub(crate) close_run_id: Option<PrefixedUlid>,
    pub(crate) source_id: String,
    pub(crate) av_id: PrefixedUlid,
    pub(crate) open_item_id: Option<PrefixedUlid>,
    pub(crate) rule_id: Option<PrefixedUlid>,
    pub(crate) quote: &'a ExchangeQuote,
    pub(crate) foreign: Money,
    pub(crate) policy: &'a FxPolicySnapshot,
    pub(crate) now_ms: i64,
}

pub(crate) struct EntryCtx<'a> {
    pub(crate) book: BookScope,
    pub(crate) pos_av: &'a AccountVersion,
    pub(crate) nature: PositionNature,
    pub(crate) f_ccy: CurrencyCode,
    pub(crate) func_ccy: CurrencyCode,
    pub(crate) eval_date: BusinessDate,
    pub(crate) slots: &'a HotDimensionSlots,
    pub(crate) policy: &'a FxPolicySnapshot,
    pub(crate) now_ms: i64,
}

impl<R: FxValuationRepository> FxRevaluationService<'_, R> {
    pub(crate) async fn commit_plan(
        &mut self,
        ec: &EntryCtx<'_>,
        fc: &FactCtx<'_>,
        p: &RevalPlan,
    ) -> Result<(PrefixedUlid, Option<JournalEntryId>, Option<JournalEntryId>), ProblemDetails>
    {
        let cid = &fc.close_run_id;
        let (bu, nu) = if !p.separate_bu_nu_entries
            && p.delta_bu_minor != 0
            && p.delta_bu_minor == p.delta_nu_realized_minor
        {
            let eid = self
                .post_fx_entry(
                    ec,
                    cid.clone(),
                    p.delta_bu_minor,
                    p.delta_bu_minor.abs(),
                    p.delta_nu_realized_minor.abs(),
                    p.bu_tax_diff_code,
                    p.bu_pbu18_origin,
                    p.use_oci_equity,
                )
                .await?;
            (Some(eid.clone()), Some(eid))
        } else {
            let bu = if p.delta_bu_minor != 0 {
                Some(
                    self.post_fx_entry(
                        ec,
                        cid.clone(),
                        p.delta_bu_minor,
                        p.delta_bu_minor.abs(),
                        0,
                        p.bu_tax_diff_code,
                        p.bu_pbu18_origin,
                        p.use_oci_equity,
                    )
                    .await?,
                )
            } else {
                None
            };
            let nu = if p.delta_nu_realized_minor != 0 {
                let nu_ec = EntryCtx {
                    book: BookScope::Rsbu,
                    ..*ec
                };
                Some(
                    self.post_fx_entry(
                        &nu_ec,
                        cid.clone(),
                        p.delta_nu_realized_minor,
                        0,
                        p.delta_nu_realized_minor.abs(),
                        Some("TEMP_CARRYING_DIFF"),
                        "pnl_99",
                        false,
                    )
                    .await?,
                )
            } else {
                None
            };
            (bu, nu)
        };
        let cur = fc.quote.currency_to;
        let id = gen_fx_id("fxr")?;
        let rec = FxRevaluationRecord {
            id: id.clone(),
            org_id: self.repo.org_id(),
            book_code: fc.book,
            reval_trigger: fc.trigger,
            eval_date: fc.eval_date,
            close_run_id: fc.close_run_id.clone(),
            source_id: fc.source_id.clone(),
            reversal_of_id: None,
            account_version_id: fc.av_id.clone(),
            open_item_id: fc.open_item_id.clone(),
            contract_fx_rule_id: fc.rule_id.clone(),
            rate_ref: fc.quote.rate_ref.clone(),
            rate_date: fc.quote.rate_date,
            currency: fc.quote.currency_from,
            functional_currency: cur,
            foreign_amount: fc.foreign,
            prev_rate_nano: 0,
            new_rate_nano: p.effective_rate_nano,
            unit_scale: fc.quote.unit_scale,
            prev_bu_base: money(p.prev_bu_base_minor, cur)?,
            new_bu_base: money(p.new_bu_base_minor, cur)?,
            delta_bu: money(p.delta_bu_minor, cur)?,
            prev_nu_base: money(p.prev_nu_base_minor, cur)?,
            new_nu_base: money(p.new_nu_base_minor, cur)?,
            delta_nu_base: money(p.delta_nu_base_minor, cur)?,
            settled_nu_hist: money(p.settled_nu_hist_minor, cur)?,
            delta_nu_realized: money(p.delta_nu_realized_minor, cur)?,
            bu_entry_id: bu.clone(),
            nu_entry_id: nu.clone(),
            pack_sha256: fc.policy.pack_sha256.clone(),
            rule_snapshot_hash: fc.policy.rule_snapshot_hash.clone(),
            created_at_ms: fc.now_ms,
        };
        self.repo.insert_fx_revaluation(&rec).await?;
        Ok((id, bu, nu))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "internal FX journal entry emitter"
    )]
    async fn post_fx_entry(
        &mut self,
        ec: &EntryCtx<'_>,
        close_run_id: Option<PrefixedUlid>,
        signed: i64,
        base_abs: i64,
        nu_abs: i64,
        td: Option<&'static str>,
        origin: &'static str,
        oci: bool,
    ) -> Result<JournalEntryId, ProblemDetails> {
        let (pos_side, is_gain) = ec.nature.posting_sides(signed);
        let cp_side = if pos_side == LegSide::Debit {
            LegSide::Credit
        } else {
            LegSide::Debit
        };
        let cp_code = if ec.book == BookScope::Mgmt {
            if is_gain {
                &ec.policy.mgmt_fx_gain_account_code
            } else {
                &ec.policy.mgmt_fx_loss_account_code
            }
        } else if oci {
            &ec.policy.oci_equity_account_code
        } else if is_gain {
            &ec.policy.fx_gain_account_code
        } else {
            &ec.policy.fx_loss_account_code
        };
        let cp_av = resolve_code(self.repo, ec.book, cp_code, ec.eval_date, ec.now_ms).await?;
        let zero_f = Money::zero(ec.f_ccy);
        let base_m = money(base_abs, ec.func_ccy)?;
        let nu_m = money(
            if ec.book == BookScope::Rsbu {
                nu_abs
            } else {
                0
            },
            ec.func_ccy,
        )?;
        let mk = |av_id, side, hot_slots| JournalLine {
            leg: LegInput {
                account_version_id: av_id,
                side,
                amount: zero_f,
                base_amount: base_m,
                hot_slots,
                extra_dims: BTreeMap::new(),
            },
            nu_amount: nu_m,
            qty_micro: QtyMicro(0),
            dimension_set_id: None,
            pbu18_origin: Some(origin.into()),
            tax_diff_code: td.map(str::to_owned),
            tax_calculation_id: None,
        };
        let cp_slots = HotDimensionSlots {
            party_id: None,
            contract_id: None,
            direction_id: ec.slots.direction_id.clone(),
            article_id: ec.slots.article_id.clone(),
            open_item_id: None,
        };
        let (dr, cr) = if pos_side == LegSide::Debit {
            (1, 2)
        } else {
            (2, 1)
        };
        let bridge = if ec.book == BookScope::Mgmt {
            ReconBridgeCode::ScopeMgmtOnly
        } else {
            ReconBridgeCode::TaxTemporaryDiff
        };
        let group = PostingGroup {
            document_id: None,
            economic_date: ec.eval_date,
            doc_signed_on: ec.eval_date,
            edo_received_on: None,
            occurred_on: ec.eval_date,
            tax_period_nu: (nu_m.minor > 0).then(|| quarter_period(ec.eval_date)),
            vat_period: None,
            vat_sheet_kind: None,
            functional_currency: ec.func_ccy,
            recon_bridge_code: bridge,
            entries: vec![JournalEntry {
                book_code: ec.book,
                occurred_on: None,
                lines: vec![
                    mk(ec.pos_av.id.clone(), pos_side, ec.slots.clone()),
                    mk(cp_av.id, cp_side, cp_slots),
                ],
                pairs: vec![make_pair(dr, cr, base_m, nu_m)],
            }],
        };
        let sealed = PostingPipeline::commit_fx_revaluation_for_close(
            self.repo,
            group,
            Some("fx_revaluation".into()),
            close_run_id,
            ec.now_ms,
        )
        .await?;
        Ok(sealed.identities[0].id.clone())
    }

    pub(crate) async fn reverse_by_source(
        &mut self,
        source_id: &str,
        occurred_on: BusinessDate,
        reason: &str,
        now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        for f in self
            .repo
            .load_active_revaluations_by_source(source_id)
            .await?
        {
            self.reverse_fact(&f, occurred_on, reason, now_ms).await?;
        }
        Ok(())
    }

    /// Reverses all active Stage 2 FX revaluation facts emitted by `prior_close_run_id`.
    pub async fn reverse_by_close_run(
        &mut self,
        book: BookScope,
        eval_date: BusinessDate,
        prior_close_run_id: &PrefixedUlid,
        new_close_run_id: Option<PrefixedUlid>,
        reason: &str,
        now_ms: i64,
    ) -> Result<Vec<JournalEntryId>, ProblemDetails> {
        let mut out = Vec::new();
        for f in self
            .repo
            .load_active_stage2_revaluations(book, eval_date, Some(prior_close_run_id))
            .await?
        {
            let (bu, nu) = self
                .reverse_fact_with_close_run(
                    &f,
                    eval_date,
                    reason,
                    new_close_run_id.clone(),
                    now_ms,
                )
                .await?;
            push_unique(&mut out, bu, nu);
        }
        Ok(out)
    }

    pub(crate) async fn reverse_fact(
        &mut self,
        f: &FxRevaluationRecord,
        occurred_on: BusinessDate,
        reason: &str,
        now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        self.reverse_fact_with_close_run(f, occurred_on, reason, None, now_ms)
            .await?;
        Ok(())
    }

    pub(crate) async fn reverse_fact_with_close_run(
        &mut self,
        f: &FxRevaluationRecord,
        occurred_on: BusinessDate,
        reason: &str,
        close_run_id: Option<PrefixedUlid>,
        now_ms: i64,
    ) -> Result<(Option<JournalEntryId>, Option<JournalEntryId>), ProblemDetails> {
        let mk = |eid| ReverseCommand {
            entry_id: eid,
            occurred_on,
            reason: reason.to_owned(),
            mode: Some(StornoMode::RedNegative),
            partial: None,
            tax_period_nu: None,
            vat_period: None,
            vat_sheet_kind: None,
        };
        let rev_bu = if let Some(eid) = &f.bu_entry_id {
            let s = RedStornoService::reverse_with_close_run(
                self.repo,
                mk(eid.clone()),
                close_run_id.clone(),
                now_ms,
            )
            .await?;
            Some(s.identities[0].id.clone())
        } else {
            None
        };
        let rev_nu = match &f.nu_entry_id {
            Some(eid) if f.bu_entry_id.as_ref() == Some(eid) => rev_bu.clone(),
            Some(eid) => {
                let s = RedStornoService::reverse_with_close_run(
                    self.repo,
                    mk(eid.clone()),
                    close_run_id.clone(),
                    now_ms,
                )
                .await?;
                Some(s.identities[0].id.clone())
            }
            None => None,
        };
        let fc = f.functional_currency;
        let inv = FxRevaluationRecord {
            id: gen_fx_id("fxr")?,
            eval_date: occurred_on,
            close_run_id,
            source_id: format!("rev:{}", f.id),
            reversal_of_id: Some(f.id.clone()),
            prev_rate_nano: f.new_rate_nano,
            prev_bu_base: f.new_bu_base,
            new_bu_base: f.prev_bu_base,
            delta_bu: money(-f.delta_bu.minor, fc)?,
            prev_nu_base: f.new_nu_base,
            new_nu_base: f.prev_nu_base,
            delta_nu_base: money(-f.delta_nu_base.minor, fc)?,
            settled_nu_hist: Money::zero(fc),
            delta_nu_realized: money(-f.delta_nu_realized.minor, fc)?,
            bu_entry_id: rev_bu.clone(),
            nu_entry_id: rev_nu.clone(),
            created_at_ms: now_ms,
            ..f.clone()
        };
        self.repo.insert_fx_revaluation(&inv).await?;
        Ok((rev_bu, rev_nu))
    }
}

pub(crate) fn money(m: i64, c: CurrencyCode) -> Result<Money, ProblemDetails> {
    Money::new(m, c).map_err(|e| fx_error("aifina.ledger.fx_overflow", e.to_string(), 422))
}

pub(crate) fn quarter_period(d: BusinessDate) -> String {
    let m = u8::try_from(d.inner().month()).unwrap_or(1);
    format!("{:04}-Q{}", d.inner().year(), (m - 1) / 3 + 1)
}

pub(crate) fn push_unique(
    out: &mut Vec<JournalEntryId>,
    a: Option<JournalEntryId>,
    b: Option<JournalEntryId>,
) {
    if let Some(id) = a {
        out.push(id);
    }
    if let Some(id) = b
        && !out.contains(&id)
    {
        out.push(id);
    }
}
