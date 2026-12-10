//! Resolve revaluation targets, lock them in canonical order and validate their base currency.

use aifina_core::ProblemDetails;

use super::FxRevaluationService;
use crate::application::settlement_gl::resolve_code;
use crate::domain::coa::{AccountVersion, FxRevalMode};
use crate::domain::fx::fx_error;
use crate::domain::settlement::{ContractAdvisoryLock, ContractLockKey};
use crate::ports::fx::{FxOpenItemBasis, FxValuationRepository, RunFxRevaluationCommand};

/// Indices of `(account code, currency)` lock keys in canonical byte order, duplicates dropped.
/// Every transaction that takes several spot-account locks must use this order.
fn spot_lock_order(keys: &[(&str, &str)]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..keys.len()).collect();
    order.sort_by(|&a, &b| {
        (keys[a].0.as_bytes(), keys[a].1.as_bytes())
            .cmp(&(keys[b].0.as_bytes(), keys[b].1.as_bytes()))
    });
    order.dedup_by(|a, b| keys[*a] == keys[*b]);
    order
}

impl<R: FxValuationRepository> FxRevaluationService<'_, R> {
    pub(super) async fn lock_spot_targets(
        &mut self,
        cmd: &RunFxRevaluationCommand,
        now_ms: i64,
    ) -> Result<Vec<AccountVersion>, ProblemDetails> {
        let mut spot_avs = Vec::with_capacity(cmd.spot_targets.len());
        for t in &cmd.spot_targets {
            let av = resolve_code(
                self.repo,
                cmd.book_code,
                &t.account_code,
                cmd.eval_date,
                now_ms,
            )
            .await?;
            if av.fx_reval_mode == FxRevalMode::NonMonetaryHistorical {
                return Err(fx_error(
                    "aifina.ledger.non_monetary_reval_forbidden",
                    "ERR_NON_MONETARY_REVAL_FORBIDDEN",
                    422,
                ));
            }
            spot_avs.push(av);
        }
        // Lock all spot accounts in one canonical order before touching any balance. Two runs
        // naming the same accounts in different orders would otherwise take the locks crosswise
        // and deadlock.
        let lock_keys: Vec<(&str, &str)> = cmd
            .spot_targets
            .iter()
            .zip(&spot_avs)
            .map(|(t, av)| (av.code.as_str(), t.currency.as_str()))
            .collect();
        for idx in spot_lock_order(&lock_keys) {
            let (t, av) = (&cmd.spot_targets[idx], &spot_avs[idx]);
            self.repo
                .lock_spot_account(cmd.book_code, &av.code, t.currency)
                .await?;
        }
        for (t, av) in cmd.spot_targets.iter().zip(&spot_avs) {
            self.repo
                .load_spot_account_balance(cmd.book_code, &av.code, t.currency, cmd.eval_date)
                .await?
                .validate_functional_currency(cmd.functional_currency, &av.code)?;
        }
        Ok(spot_avs)
    }

    pub(super) async fn lock_open_items(
        &mut self,
        cmd: &RunFxRevaluationCommand,
    ) -> Result<Vec<FxOpenItemBasis>, ProblemDetails> {
        if !cmd.include_open_items {
            return Ok(Vec::new());
        }
        let pre = self
            .repo
            .load_open_items_for_reval(cmd.book_code, cmd.eval_date)
            .await?;
        let keys: Vec<_> = pre
            .iter()
            .map(|b| ContractLockKey {
                org_id: b.item.org_id.clone(),
                party_id: b.item.party_id.clone(),
                contract_id: b.item.contract_id.clone(),
            })
            .collect();
        if !keys.is_empty() {
            self.repo
                .lock_contracts(&ContractAdvisoryLock::ordered_keys(&keys))
                .await?;
        }
        let locked_items = self
            .repo
            .load_open_items_for_reval(cmd.book_code, cmd.eval_date)
            .await?;
        for b in &locked_items {
            if b.item.item_kind.is_advance()
                || matches!(
                    b.account_version.fx_reval_mode,
                    FxRevalMode::None | FxRevalMode::NonMonetaryHistorical
                )
            {
                continue;
            }
            if b.item.open_bu_base.currency != cmd.functional_currency
                || b.item.open_nu_base.currency != cmd.functional_currency
            {
                return Err(fx_error(
                    "aifina.ledger.functional_currency_mismatch",
                    format!(
                        "open item `{}` carried in `{}`/`{}`, cannot revalue into `{}`",
                        b.item.id,
                        b.item.open_bu_base.currency,
                        b.item.open_nu_base.currency,
                        cmd.functional_currency
                    ),
                    422,
                ));
            }
        }
        Ok(locked_items)
    }
}

#[cfg(test)]
mod lock_order_tests {
    use super::spot_lock_order;

    #[test]
    fn spot_locks_are_taken_in_one_order_whatever_the_request_order() {
        let a = [("60.01", "USD"), ("52", "EUR"), ("60.01", "EUR")];
        let b = [("60.01", "EUR"), ("60.01", "USD"), ("52", "EUR")];
        let sorted = |keys: &[(&str, &str)]| -> Vec<(String, String)> {
            spot_lock_order(keys)
                .into_iter()
                .map(|i| (keys[i].0.to_owned(), keys[i].1.to_owned()))
                .collect()
        };
        assert_eq!(sorted(&a), sorted(&b));
        assert_eq!(sorted(&a)[0].0, "52");
    }

    #[test]
    fn a_repeated_account_is_locked_once() {
        let keys = [("52", "USD"), ("52", "USD"), ("51", "USD")];
        assert_eq!(spot_lock_order(&keys).len(), 2);
    }
}
