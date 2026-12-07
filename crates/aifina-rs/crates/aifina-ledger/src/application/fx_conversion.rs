//! Bank FX conversion posting (`ledger.fx.convert`) with spread & single-source KUDIR event.

use std::collections::BTreeMap;

use aifina_core::{Money, ProblemDetails, QtyMicro};

use crate::application::fx_posting::{money, quarter_period};
use crate::application::fx_revaluation::FxRevaluationService;
use crate::application::posting_pipeline::PostingPipeline;
use crate::application::settlement_gl::{make_pair, resolve_code, rsbu_entry_id};
use crate::domain::coa::{AccountVersion, BookScope, LegInput, LegSide};
use crate::domain::dimensions::HotDimensionSlots;
use crate::domain::fx::{ConversionSide, UsnFxSpreadCalculator, fx_error};
use crate::domain::journal::{JournalEntry, JournalLine, PostingGroup, ReconBridgeCode};
use crate::ports::fx::{
    ConvertCurrencyCommand, FxConversionReceipt, FxValuationRepository, KudirSpreadEvent,
};

impl<R: FxValuationRepository> FxRevaluationService<'_, R> {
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
        let mut r_lines = vec![
            mk(&s_fx, fx_side, cmd.foreign_amount, plan.cbr_base, zero),
            mk(&s_bank, rub_side, cmd.bank_amount, cmd.bank_amount, zero),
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
        let mut r_pairs = vec![make_pair(d_idx, c_idx, common, zero)];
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
            r_lines.push(mk(&s_sp, sp_side, abs_m, abs_m, nu_m));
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
            r_pairs.push(make_pair(pd, pc, abs_m, nu_m));
            m_pairs.push(make_pair(pd, pc, abs_m, zero));
        }
        let group = PostingGroup {
            document_id: Some(cmd.document_id.clone()),
            economic_date: cmd.deal_date,
            doc_signed_on: cmd.deal_date,
            edo_received_on: None,
            occurred_on: cmd.deal_date,
            tax_period_nu: nu_used.then(|| quarter_period(cmd.deal_date)),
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
        })
    }
}
