//! Internal batch posting and prior-run superseding helpers for `MonthCloseDagOrchestrator`.

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{BusinessDate, JournalEntryId, Money, PrefixedUlid, ProblemDetails, QtyMicro};

use crate::application::fx_revaluation::FxRevaluationService;
use crate::application::posting_pipeline::PostingPipeline;
use crate::application::red_storno_service::{RedStornoService, ReverseCommand};
use crate::application::settlement_gl::{make_pair, resolve_code};
use crate::domain::coa::{AccountVersion, BookScope, LegInput, LegSide};
use crate::domain::dimensions::HotDimensionSlots;
use crate::domain::journal::sealed::JournalEntryKind;
use crate::domain::journal::storno::StornoMode;
use crate::domain::journal::{JournalEntry, JournalLine, PostingGroup, ReconBridgeCode};
use crate::domain::month_close::{
    CloseStage, PlannedCloseEntry, month_close_err, quarter_for_period,
};
use crate::ports::month_close::MonthCloseRepository;

pub(crate) struct ClosePostCtx {
    pub(crate) run_id: PrefixedUlid,
    pub(crate) book: BookScope,
    pub(crate) period_end: BusinessDate,
    pub(crate) slots: HotDimensionSlots,
    pub(crate) now_ms: i64,
    pub(crate) emitted: Vec<JournalEntryId>,
}

impl ClosePostCtx {
    pub(crate) async fn post<R: MonthCloseRepository>(
        &mut self,
        repo: &mut R,
        planned: &[PlannedCloseEntry],
        is_reformation: bool,
    ) -> Result<Option<JournalEntryId>, ProblemDetails> {
        let mut last = None;
        let d = self.period_end.inner();
        let qtr = quarter_for_period(&format!("{:04}-{:02}", d.year(), d.month()))?;
        for p in planned {
            if p.base_minor == 0 && p.nu_minor == 0 {
                continue;
            }
            let dr = resolve_code(
                repo,
                self.book,
                &p.debit_account_code,
                self.period_end,
                self.now_ms,
            )
            .await?;
            let cr = resolve_code(
                repo,
                self.book,
                &p.credit_account_code,
                self.period_end,
                self.now_ms,
            )
            .await?;
            let bm = Money::new(p.base_minor, p.currency)
                .map_err(|e| month_close_err("aifina.ledger.overflow", e.to_string(), 422))?;
            let nv = if self.book == BookScope::Rsbu && dr.is_tax_tracked && cr.is_tax_tracked {
                p.nu_minor
            } else {
                0
            };
            let nm = Money::new(nv, p.currency)
                .map_err(|e| month_close_err("aifina.ledger.overflow", e.to_string(), 422))?;
            let mk = |av: &AccountVersion, side| JournalLine {
                leg: LegInput {
                    account_version_id: av.id.clone(),
                    side,
                    amount: bm,
                    base_amount: bm,
                    hot_slots: slots_for(av, &self.slots),
                    extra_dims: BTreeMap::new(),
                },
                nu_amount: nm,
                qty_micro: QtyMicro(0),
                dimension_set_id: None,
                pbu18_origin: p.pbu18_origin.clone(),
                tax_diff_code: p.tax_diff_code.clone(),
                tax_calculation_id: None,
            };
            let bridge = match p.stage {
                CloseStage::Stage8CurrentTax => ReconBridgeCode::CurrentProfitTax,
                CloseStage::Stage9DeferredTax => ReconBridgeCode::TaxTemporaryDiff,
                _ if self.book == BookScope::Mgmt => ReconBridgeCode::ScopeMgmtOnly,
                _ => ReconBridgeCode::ValuationPolicyDiff,
            };
            let group = PostingGroup {
                document_id: None,
                economic_date: self.period_end,
                doc_signed_on: self.period_end,
                edo_received_on: None,
                occurred_on: self.period_end,
                tax_period_nu: (nm.minor != 0).then(|| qtr.clone()),
                vat_period: None,
                vat_sheet_kind: None,
                functional_currency: p.currency,
                recon_bridge_code: bridge,
                entries: vec![JournalEntry {
                    book_code: self.book,
                    occurred_on: None,
                    lines: vec![mk(&dr, LegSide::Debit), mk(&cr, LegSide::Credit)],
                    pairs: vec![make_pair(1, 2, bm, nm)],
                }],
            };
            let desc = Some(p.description.clone());
            let sealed = if is_reformation {
                PostingPipeline::commit_year_reformation(
                    repo,
                    group,
                    self.run_id.clone(),
                    desc,
                    self.now_ms,
                )
                .await?
            } else {
                PostingPipeline::commit_month_close(
                    repo,
                    group,
                    self.run_id.clone(),
                    desc,
                    self.now_ms,
                )
                .await?
            };
            let eid = sealed.identities[0].id.clone();
            self.emitted.push(eid.clone());
            last = Some(eid);
        }
        Ok(last)
    }
}

pub(crate) async fn supersede_prior_run<R: MonthCloseRepository>(
    repo: &mut R,
    book: BookScope,
    period_end: BusinessDate,
    prev_id: &PrefixedUlid,
    new_run_id: &PrefixedUlid,
    now_ms: i64,
) -> Result<usize, ProblemDetails> {
    let fx_rev = FxRevaluationService::new(repo)
        .reverse_by_close_run(
            book,
            period_end,
            prev_id,
            Some(new_run_id.clone()),
            "month_close_reclose_fx_storno",
            now_ms,
        )
        .await?;
    let mut seen: BTreeSet<JournalEntryId> = fx_rev.iter().cloned().collect();
    let mut count = fx_rev.len();
    for eid in repo.load_close_run_entry_ids(prev_id).await? {
        if seen.contains(&eid) {
            continue;
        }
        let orig = repo.original_group(&eid).await?;
        let skip = orig
            .identities
            .iter()
            .any(|i| i.reversal.is_some() || i.entry_kind == Some(JournalEntryKind::FxRevaluation));
        if skip {
            continue;
        }
        for ident in &orig.identities {
            seen.insert(ident.id.clone());
        }
        let rev = ReverseCommand {
            entry_id: eid,
            occurred_on: period_end,
            reason: "month_close_reclose_storno".into(),
            mode: Some(StornoMode::RedNegative),
            partial: None,
            tax_period_nu: None,
            vat_period: None,
            vat_sheet_kind: None,
        };
        RedStornoService::reverse_with_close_run(repo, rev, Some(new_run_id.clone()), now_ms)
            .await?;
        count += 1;
    }
    repo.mark_close_run_superseded(prev_id).await?;
    Ok(count)
}

fn slots_for(av: &AccountVersion, d: &HotDimensionSlots) -> HotDimensionSlots {
    let has = |k: &str| {
        av.subkonto_schema
            .required_dims
            .iter()
            .any(|x| x.as_str() == k)
    };
    HotDimensionSlots {
        party_id: None,
        contract_id: None,
        direction_id: has("DIRECTION").then(|| d.direction_id.clone()).flatten(),
        article_id: has("ARTICLE").then(|| d.article_id.clone()).flatten(),
        open_item_id: None,
    }
}
