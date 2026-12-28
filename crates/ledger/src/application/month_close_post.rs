//! Internal batch posting and prior-run superseding helpers for `MonthCloseDagOrchestrator`.

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{BusinessDate, JournalEntryId, Money, PrefixedUlid, ProblemDetails, QtyMicro};

use crate::application::fx_revaluation::FxRevaluationService;
use crate::application::posting_pipeline::PostingPipeline;
use crate::application::red_storno_service::{RedStornoService, ReverseCommand};
use crate::application::settlement_gl::{make_pair, resolve_code};
use crate::domain::coa::{AccountVersion, BookScope, LegInput, LegSide};
use crate::domain::dimensions::{DimCode, ExtraDimTypeCode, HotDimensionSlots};
use crate::domain::journal::sealed::JournalEntryKind;
use crate::domain::journal::storno::StornoMode;
use crate::domain::journal::{JournalEntry, JournalLine, PostingGroup, ReconBridgeCode};
use crate::domain::month_close::deferred_tax::DeferredTaxPlan;
use crate::domain::month_close::inputs::{
    CostAllocationSchedule, CostClosingInput, CostPoolLedgerBalances,
};
use crate::domain::month_close::{
    CloseStage, PlannedCloseEntry, month_close_err, quarter_for_period,
};
use crate::domain::periods::statutory_policy::PinnedMonthClosePolicy;
use crate::ports::month_close::{
    CloseRunOutcomeKind, MonthCloseReceipt, MonthCloseRepository, MonthCloseRunRecord,
};

pub(crate) fn noop_receipt(
    prev: &MonthCloseRunRecord,
    fp: String,
    cur: aifina_core::CurrencyCode,
) -> Result<MonthCloseReceipt, ProblemDetails> {
    let pre = serde_json::from_str(&prev.precheck_36_report_jcs).map_err(|e| {
        month_close_err("aifina.ledger.invalid_precheck_report", e.to_string(), 500)
    })?;
    let res_m = Money::new(prev.pbu18_identity_residual_minor, cur)
        .map_err(|e| month_close_err("aifina.ledger.overflow", e.to_string(), 500))?;
    Ok(MonthCloseReceipt {
        close_run_id: prev.id.clone(),
        outcome: CloseRunOutcomeKind::NoopAlreadyCurrent,
        input_fingerprint: fp,
        superseded_run_id: None,
        reversed_entry_count: 0,
        emitted_entry_ids: Vec::new(),
        pbu18_rounded_terms_count: prev.pbu18_rounded_terms_count,
        pbu18_identity_residual: res_m,
        precheck: pre,
    })
}

pub(crate) fn build_cost_closing_input(
    pools: CostPoolLedgerBalances,
    sched: &CostAllocationSchedule,
) -> CostClosingInput {
    CostClosingInput {
        service_29_bu_minor: pools.service_29.0,
        service_29_nu_minor: pools.service_29.1,
        auxiliary_23_bu_minor: pools.auxiliary_23.0,
        auxiliary_23_nu_minor: pools.auxiliary_23.1,
        overhead_25_bu_minor: pools.overhead_25.0,
        overhead_25_nu_minor: pools.overhead_25.1,
        direct_20_bu_minor: pools.direct_20.0,
        direct_20_nu_minor: pools.direct_20.1,
        admin_26_bu_minor: pools.admin_26.0,
        admin_26_nu_minor: pools.admin_26.1,
        admin_26_diff_buckets: pools.admin_26_diff_buckets,
        selling_44_bu_minor: pools.selling_44.0,
        selling_44_nu_minor: pools.selling_44.1,
        unsold_inventory_minor: sched.unsold_inventory_minor,
        total_merchandise_base_minor: sched.total_merchandise_base_minor,
        targets: sched.targets.clone(),
    }
}

pub(crate) async fn verify_role_accounts<R: MonthCloseRepository>(
    repo: &mut R,
    book: BookScope,
    pol: &PinnedMonthClosePolicy,
    as_of: BusinessDate,
    now_ms: i64,
) -> Result<(), ProblemDetails> {
    pol.validate()?;
    for code in pol.roles.all_codes() {
        let av = resolve_code(repo, book, code, as_of, now_ms).await?;
        if !av.is_postable {
            let m = format!("role `{code}` not postable");
            return Err(month_close_err("aifina.ledger.missing_close_role", m, 422));
        }
    }
    Ok(())
}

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
        for movement in planned {
            if let Some(id) = self
                .post_entry(repo, std::slice::from_ref(movement), is_reformation)
                .await?
            {
                last = Some(id);
            }
        }
        Ok(last)
    }

    async fn post_entry<R: MonthCloseRepository>(
        &mut self,
        repo: &mut R,
        planned: &[PlannedCloseEntry],
        is_reformation: bool,
    ) -> Result<Option<JournalEntryId>, ProblemDetails> {
        let Some(first) = planned.first() else {
            return Ok(None);
        };
        let mut entry = JournalEntry {
            book_code: self.book,
            occurred_on: None,
            lines: Vec::with_capacity(planned.len() * 2),
            pairs: Vec::with_capacity(planned.len()),
        };
        let mut has_nu = false;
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
            let dr_nv = if self.book == BookScope::Rsbu && dr.is_tax_tracked {
                p.nu_minor
            } else {
                0
            };
            let cr_nv = if self.book == BookScope::Rsbu && cr.is_tax_tracked {
                p.nu_minor
            } else {
                0
            };
            if bm.minor == 0 && (dr_nv == 0 || cr_nv == 0) {
                continue;
            }
            let dr_nm = Money::new(dr_nv, p.currency)
                .map_err(|e| month_close_err("aifina.ledger.overflow", e.to_string(), 422))?;
            let cr_nm = Money::new(cr_nv, p.currency)
                .map_err(|e| month_close_err("aifina.ledger.overflow", e.to_string(), 422))?;
            let pair_nm = Money::new(if dr_nv != 0 { dr_nv } else { cr_nv }, p.currency)
                .map_err(|e| month_close_err("aifina.ledger.overflow", e.to_string(), 422))?;
            let dr_extra = extra_dims_for(&dr, p.analytic_key.as_deref());
            let cr_extra = extra_dims_for(&cr, p.analytic_key.as_deref());
            let dr_dim_id = repo.intern_close_extra_dims(&dr_extra, self.now_ms).await?;
            let cr_dim_id = repo.intern_close_extra_dims(&cr_extra, self.now_ms).await?;
            let mk = |av: &AccountVersion,
                      side,
                      nm: Money,
                      extra_dims: BTreeMap<ExtraDimTypeCode, PrefixedUlid>,
                      dimension_set_id: Option<PrefixedUlid>| JournalLine {
                leg: LegInput {
                    account_version_id: av.id.clone(),
                    side,
                    amount: bm,
                    base_amount: bm,
                    hot_slots: slots_for(av, &self.slots),
                    extra_dims,
                },
                nu_amount: nm,
                qty_micro: QtyMicro(0),
                dimension_set_id,
                pbu18_origin: p.pbu18_origin.clone(),
                tax_diff_code: p.tax_diff_code.clone(),
                tax_calculation_id: None,
            };
            let debit_no = u16::try_from(entry.lines.len() + 1)
                .map_err(|e| month_close_err("aifina.ledger.overflow", e.to_string(), 422))?;
            let credit_no = debit_no.checked_add(1).ok_or_else(|| {
                month_close_err("aifina.ledger.overflow", "journal line counter", 422)
            })?;
            entry
                .lines
                .push(mk(&dr, LegSide::Debit, dr_nm, dr_extra, dr_dim_id));
            entry
                .lines
                .push(mk(&cr, LegSide::Credit, cr_nm, cr_extra, cr_dim_id));
            entry
                .pairs
                .push(make_pair(debit_no, credit_no, bm, pair_nm));
            has_nu |= dr_nv != 0 || cr_nv != 0;
        }
        if entry.pairs.is_empty() {
            return Ok(None);
        }
        let bridge = match first.stage {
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
            tax_period_nu: has_nu.then_some(qtr),
            vat_period: None,
            vat_sheet_kind: None,
            functional_currency: first.currency,
            recon_bridge_code: bridge,
            entries: vec![entry],
        };
        let desc = Some(match &first.analytic_key {
            Some(k) if !first.description.contains(k.as_str()) => {
                format!("{} [target={k}]", first.description)
            }
            _ => first.description.clone(),
        });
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
            PostingPipeline::commit_month_close(repo, group, self.run_id.clone(), desc, self.now_ms)
                .await?
        };
        let eid = sealed.identities[0].id.clone();
        self.emitted.push(eid.clone());
        Ok(Some(eid))
    }
}

pub(crate) async fn persist_deferred_snapshots<R: MonthCloseRepository>(
    repo: &mut R,
    ctx: &mut ClosePostCtx,
    period: &str,
    dt: &DeferredTaxPlan,
) -> Result<(), ProblemDetails> {
    for it in &dt.items {
        repo.persist_deferred_item_snap(&ctx.run_id, it, ctx.now_ms)
            .await?;
    }
    for bal in &dt.balances {
        let entry_id = ctx.post_entry(repo, &bal.movements, false).await?;
        repo.persist_deferred_balance_snap(
            &ctx.run_id,
            period,
            &bal.snapshot,
            entry_id.as_ref(),
            ctx.now_ms,
        )
        .await?;
    }
    Ok(())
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

fn extra_dims_for(
    av: &AccountVersion,
    analytic_key: Option<&str>,
) -> BTreeMap<ExtraDimTypeCode, PrefixedUlid> {
    let mut out = BTreeMap::new();
    let Some(id) = analytic_key.and_then(|raw| PrefixedUlid::parse(raw).ok()) else {
        return out;
    };
    for req in &av.subkonto_schema.required_dims {
        if let DimCode::Extra(code) = req
            && matches!(
                code,
                ExtraDimTypeCode::FaAsset | ExtraDimTypeCode::LeaseContract
            )
        {
            out.insert(*code, id.clone());
        }
    }
    out
}
