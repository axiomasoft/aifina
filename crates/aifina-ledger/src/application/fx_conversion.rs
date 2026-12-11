//! Bank FX conversion posting (`ledger.fx.convert`) and shared spot-account revaluation helper.

use std::collections::BTreeMap;

use aifina_core::{
    BusinessDate, CurrencyCode, JournalEntryId, Money, PrefixedUlid, ProblemDetails, QtyMicro,
    RoundingMode,
};

use crate::application::fx_posting::{EntryCtx, FactCtx, money};
use crate::application::fx_revaluation::FxRevaluationService;
use crate::application::posting_pipeline::PostingPipeline;
use crate::application::settlement_gl::{make_pair, resolve_code, rsbu_entry_id};
use crate::domain::coa::{AccountKind, AccountVersion, BookScope, FxRevalMode, LegInput, LegSide};
use crate::domain::dimensions::HotDimensionSlots;
use crate::domain::fx::{
    ConversionSide, FxPolicySnapshot, FxRevalTrigger, MultimodeFxValuation, PositionNature,
    UsnFxSpreadCalculator, fx_error,
};
use crate::domain::journal::{JournalEntry, JournalLine, PostingGroup, ReconBridgeCode};
use crate::domain::periods::five_date_vector::quarter;
use crate::ports::fx::{
    ConvertCurrencyCommand, FxConversionReceipt, FxValuationRepository, KudirSpreadEvent,
};

/// `abs()` for balances read back from storage: `i64::MIN` would overflow-panic, so it becomes
/// the same typed overflow error as any other out-of-range amount.
fn abs_minor(v: i64) -> Result<i64, ProblemDetails> {
    v.checked_abs().ok_or_else(|| {
        fx_error(
            "aifina.ledger.fx_overflow",
            "stored balance out of range",
            422,
        )
    })
}

pub(crate) struct SpotRevalInput<'a> {
    pub(crate) book: BookScope,
    pub(crate) trigger: FxRevalTrigger,
    pub(crate) eval_date: BusinessDate,
    pub(crate) close_run_id: Option<PrefixedUlid>,
    pub(crate) source_id: String,
    pub(crate) av: &'a AccountVersion,
    pub(crate) f_ccy: CurrencyCode,
    pub(crate) func_ccy: CurrencyCode,
    pub(crate) slots: HotDimensionSlots,
    pub(crate) policy: &'a FxPolicySnapshot,
    pub(crate) forced: bool,
    pub(crate) rounding: RoundingMode,
    pub(crate) now_ms: i64,
}

impl<R: FxValuationRepository> FxRevaluationService<'_, R> {
    /// Serializes, validates functional currency, evaluates, and posts spot-account FX revaluation.
    pub(crate) async fn revalue_spot_account(
        &mut self,
        inp: SpotRevalInput<'_>,
    ) -> Result<
        Option<(PrefixedUlid, Option<JournalEntryId>, Option<JournalEntryId>)>,
        ProblemDetails,
    > {
        if inp.av.fx_reval_mode == FxRevalMode::NonMonetaryHistorical {
            return if inp.forced {
                Err(fx_error(
                    "aifina.ledger.non_monetary_reval_forbidden",
                    "ERR_NON_MONETARY_REVAL_FORBIDDEN",
                    422,
                ))
            } else {
                Ok(None)
            };
        }
        self.repo
            .lock_spot_account(inp.book, &inp.av.code, inp.f_ccy)
            .await?;
        let bal = self
            .repo
            .load_spot_account_balance(inp.book, &inp.av.code, inp.f_ccy, inp.eval_date)
            .await?;
        bal.validate_functional_currency(inp.func_ccy, &inp.av.code)?;
        let quote = self
            .repo
            .load_exchange_quote(inp.f_ccy, inp.func_ccy, inp.eval_date)
            .await?;
        if bal.foreign_minor == 0 && bal.bu_base_minor == 0 && bal.nu_base_minor == 0 {
            return Ok(None);
        }
        let f_m = money(abs_minor(bal.foreign_minor)?, inp.f_ccy)?;
        let plan = MultimodeFxValuation::evaluate_period_end(
            inp.book,
            inp.av.fx_reval_mode,
            f_m,
            abs_minor(bal.bu_base_minor)?,
            abs_minor(bal.nu_base_minor)?,
            &quote,
            inp.eval_date,
            inp.policy,
            None,
            inp.forced,
            inp.rounding,
        )?;
        if plan.delta_bu_minor == 0 && plan.delta_nu_realized_minor == 0 {
            return Ok(None);
        }
        let nature = match inp.av.account_kind {
            AccountKind::Active => PositionNature::Asset,
            AccountKind::Passive => PositionNature::Liability,
            _ if bal.foreign_minor >= 0 => PositionNature::Asset,
            _ => PositionNature::Liability,
        };
        let res = self
            .commit_plan(
                &EntryCtx {
                    book: inp.book,
                    pos_av: inp.av,
                    nature,
                    f_ccy: inp.f_ccy,
                    func_ccy: inp.func_ccy,
                    eval_date: inp.eval_date,
                    slots: &inp.slots,
                    policy: inp.policy,
                    now_ms: inp.now_ms,
                },
                &FactCtx {
                    book: inp.book,
                    trigger: inp.trigger,
                    eval_date: inp.eval_date,
                    close_run_id: inp.close_run_id,
                    source_id: inp.source_id,
                    av_id: inp.av.id.clone(),
                    open_item_id: None,
                    rule_id: None,
                    quote: &quote,
                    foreign: f_m,
                    policy: inp.policy,
                    now_ms: inp.now_ms,
                },
                &plan,
            )
            .await?;
        Ok(Some(res))
    }
    /// Executes a bank FX conversion deal (`ledger.fx.convert`) with spread & KUDIR outbox event.
    pub async fn convert_currency(
        &mut self,
        cmd: ConvertCurrencyCommand,
        now_ms: i64,
    ) -> Result<FxConversionReceipt, ProblemDetails> {
        let cfg = self.require_fx_config().await?;
        let quote = self
            .repo
            .load_exchange_quote(
                cmd.foreign_amount.currency,
                cmd.bank_amount.currency,
                cmd.deal_date,
            )
            .await?;
        let plan = UsnFxSpreadCalculator::evaluate(
            cmd.side,
            cmd.foreign_amount,
            cmd.bank_amount,
            &quote,
            &cfg.policy,
            cmd.rounding,
        )?;
        let fc = cmd.bank_amount.currency;
        let accts = self
            .repo
            .load_settlement_account_map()
            .await?
            .ok_or_else(|| {
                fx_error(
                    "aifina.ledger.settlement_accounts_not_configured",
                    "missing settlement accounts",
                    422,
                )
            })?;
        let s_bank = resolve_code(
            self.repo,
            BookScope::Rsbu,
            &accts.statutory_cash_code,
            cmd.deal_date,
            now_ms,
        )
        .await?;
        let s_fx = resolve_code(
            self.repo,
            BookScope::Rsbu,
            &cfg.accounts.fx_cash_code,
            cmd.deal_date,
            now_ms,
        )
        .await?;
        let s_tr = resolve_code(
            self.repo,
            BookScope::Rsbu,
            &cfg.policy.fx_transit_account_code,
            cmd.deal_date,
            now_ms,
        )
        .await?;
        let m_cash = resolve_code(
            self.repo,
            BookScope::Mgmt,
            &accts.mgmt_cash_code,
            cmd.deal_date,
            now_ms,
        )
        .await?;
        let m_tr = resolve_code(
            self.repo,
            BookScope::Mgmt,
            &cfg.policy.mgmt_fx_transit_account_code,
            cmd.deal_date,
            now_ms,
        )
        .await?;
        let slots = HotDimensionSlots {
            party_id: None,
            contract_id: None,
            direction_id: Some(cmd.direction_id),
            article_id: Some(cmd.article_id),
            open_item_id: None,
        };
        let (spot_revaluation_id, spot_reval_entry_id) =
            if s_fx.fx_reval_mode == FxRevalMode::MonetarySpot && cmd.foreign_amount.currency != fc
            {
                match self
                    .revalue_spot_account(SpotRevalInput {
                        book: BookScope::Rsbu,
                        trigger: FxRevalTrigger::AccountOperation,
                        eval_date: cmd.deal_date,
                        close_run_id: None,
                        source_id: format!("convert:{}", cmd.document_id),
                        av: &s_fx,
                        f_ccy: cmd.foreign_amount.currency,
                        func_ccy: fc,
                        slots: slots.clone(),
                        policy: &cfg.policy,
                        forced: false,
                        rounding: cmd.rounding,
                        now_ms,
                    })
                    .await?
                {
                    Some((fid, bu, nu)) => (Some(fid), bu.or(nu)),
                    None => (None, None),
                }
            } else {
                (None, None)
            };
        let zero = Money::zero(fc);
        let mk = |av: &AccountVersion, side, amt, base, nu| JournalLine {
            leg: LegInput {
                account_version_id: av.id.clone(),
                side,
                amount: amt,
                base_amount: base,
                hot_slots: slots.clone(),
                extra_dims: BTreeMap::new(),
            },
            nu_amount: nu,
            qty_micro: QtyMicro(0),
            dimension_set_id: None,
            pbu18_origin: Some("pnl_99".into()),
            tax_diff_code: None,
            tax_calculation_id: None,
        };
        let (fx_side, rub_side) = match cmd.side {
            ConversionSide::BuyForeign => (LegSide::Debit, LegSide::Credit),
            ConversionSide::SellForeign => (LegSide::Credit, LegSide::Debit),
        };
        // Statutory RSBU conversion strictly routes bank and FX cash legs through `fx_transit_account_code`.
        let mut r_lines = match cmd.side {
            ConversionSide::BuyForeign => vec![
                mk(
                    &s_tr,
                    LegSide::Debit,
                    cmd.bank_amount,
                    cmd.bank_amount,
                    zero,
                ),
                mk(
                    &s_bank,
                    LegSide::Credit,
                    cmd.bank_amount,
                    cmd.bank_amount,
                    zero,
                ),
                mk(
                    &s_fx,
                    LegSide::Debit,
                    cmd.foreign_amount,
                    plan.cbr_base,
                    zero,
                ),
                mk(&s_tr, LegSide::Credit, plan.cbr_base, plan.cbr_base, zero),
            ],
            ConversionSide::SellForeign => vec![
                mk(
                    &s_bank,
                    LegSide::Debit,
                    cmd.bank_amount,
                    cmd.bank_amount,
                    zero,
                ),
                mk(
                    &s_tr,
                    LegSide::Credit,
                    cmd.bank_amount,
                    cmd.bank_amount,
                    zero,
                ),
                mk(&s_tr, LegSide::Debit, plan.cbr_base, plan.cbr_base, zero),
                mk(
                    &s_fx,
                    LegSide::Credit,
                    cmd.foreign_amount,
                    plan.cbr_base,
                    zero,
                ),
            ],
        };
        let mut r_pairs = vec![
            make_pair(1, 2, cmd.bank_amount, zero),
            make_pair(3, 4, plan.cbr_base, zero),
        ];
        let mut m_lines = vec![
            mk(&m_tr, fx_side, cmd.foreign_amount, plan.cbr_base, zero),
            mk(&m_cash, rub_side, cmd.bank_amount, cmd.bank_amount, zero),
        ];
        let common = money(plan.cbr_base.minor.min(cmd.bank_amount.minor), fc)?;
        let (d_idx, c_idx) = if fx_side == LegSide::Debit {
            (1, 2)
        } else {
            (2, 1)
        };
        let mut m_pairs = vec![make_pair(d_idx, c_idx, common, zero)];
        let mut nu_used = false;
        if plan.signed_spread_minor != 0 {
            let is_gain = plan.signed_spread_minor > 0;
            let abs_m = money(plan.signed_spread_minor.abs(), fc)?;
            let nu_m = money(
                if is_gain {
                    plan.nu_income_minor
                } else {
                    plan.nu_expense_minor
                },
                fc,
            )?;
            nu_used = nu_m.minor > 0;
            let (sc, mc, sp_side) = if is_gain {
                (
                    &cfg.policy.fx_gain_account_code,
                    &cfg.policy.mgmt_fx_gain_account_code,
                    LegSide::Credit,
                )
            } else {
                (
                    &cfg.policy.fx_loss_account_code,
                    &cfg.policy.mgmt_fx_loss_account_code,
                    LegSide::Debit,
                )
            };
            let s_sp = resolve_code(self.repo, BookScope::Rsbu, sc, cmd.deal_date, now_ms).await?;
            let m_sp = resolve_code(self.repo, BookScope::Mgmt, mc, cmd.deal_date, now_ms).await?;
            if is_gain {
                r_lines.push(mk(&s_tr, LegSide::Debit, abs_m, abs_m, zero));
                r_lines.push(mk(&s_sp, LegSide::Credit, abs_m, abs_m, nu_m));
            } else {
                r_lines.push(mk(&s_sp, LegSide::Debit, abs_m, abs_m, nu_m));
                r_lines.push(mk(&s_tr, LegSide::Credit, abs_m, abs_m, zero));
            }
            r_pairs.push(make_pair(5, 6, abs_m, nu_m));
            m_lines.push(mk(&m_sp, sp_side, abs_m, abs_m, zero));
            let tgt = if (fx_side == LegSide::Debit) != is_gain {
                2
            } else {
                1
            };
            let (pd, pc) = if sp_side == LegSide::Debit {
                (3, tgt)
            } else {
                (tgt, 3)
            };
            m_pairs.push(make_pair(pd, pc, abs_m, zero));
        }
        let group = PostingGroup {
            document_id: Some(cmd.document_id.clone()),
            economic_date: cmd.deal_date,
            doc_signed_on: cmd.deal_date,
            edo_received_on: None,
            occurred_on: cmd.deal_date,
            tax_period_nu: nu_used.then(|| quarter(cmd.deal_date)),
            vat_period: None,
            vat_sheet_kind: None,
            functional_currency: fc,
            recon_bridge_code: ReconBridgeCode::Identical,
            entries: vec![
                JournalEntry {
                    book_code: BookScope::Rsbu,
                    occurred_on: None,
                    lines: r_lines,
                    pairs: r_pairs,
                },
                JournalEntry {
                    book_code: BookScope::Mgmt,
                    occurred_on: None,
                    lines: m_lines,
                    pairs: m_pairs,
                },
            ],
        };
        let entry_id =
            rsbu_entry_id(&PostingPipeline::commit_posting_group(self.repo, group, now_ms).await?)?;
        let (k_inc, k_exp) = (
            money(plan.kudir_income_minor, fc)?,
            money(plan.kudir_expense_minor, fc)?,
        );
        let emitted = k_inc.minor > 0 || k_exp.minor > 0;
        if emitted {
            self.repo
                .record_kudir_spread_event(
                    &KudirSpreadEvent {
                        source_id: cmd.document_id.to_string(),
                        entry_id: entry_id.clone(),
                        deal_date: cmd.deal_date,
                        kudir_income: k_inc,
                        kudir_expense: k_exp,
                        expense_category: plan.expense_category,
                        pack_sha256: cfg.policy.pack_sha256,
                        rule_snapshot_hash: cfg.policy.rule_snapshot_hash,
                    },
                    now_ms,
                )
                .await?;
        }
        Ok(FxConversionReceipt {
            entry_id,
            cbr_amount: plan.cbr_base,
            signed_spread: money(plan.signed_spread_minor, fc)?,
            kudir_income: k_inc,
            kudir_expense: k_exp,
            kudir_event_emitted: emitted,
            spot_revaluation_id,
            spot_reval_entry_id,
        })
    }
}
