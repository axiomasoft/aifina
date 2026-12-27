//! Thin RU bank wrapper delegating to `aifina_treasury::adapters::sql::treasury_requests`.
use crate::engines::bank::{
    order_58n_loader::PaymentRules, payment_orders, statement::StatementStore,
};
use aifina_core::{PartyId, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::{DualDbSqlTx, SqlParam, SqlRow, ValidatedPaymentOrder58n};
pub use aifina_treasury::adapters::sql::treasury_requests::{
    APPROVAL_QUEUE, APPROVE, AUTHORIZATION, ApprovalContext, BATCH, BINDING, CALENDAR, CANCEL,
    CREATE, DEFERRAL_ATTEMPT_KEY_PREFIX, DEFERRAL_AUTHORIZATION, DEFERRAL_DECIDE,
    DEFERRAL_GRANT_KEY_PREFIX, DEFERRAL_HISTORY_KEY_PREFIX, DEFERRAL_LOOKUP,
    DEFERRAL_POLICY_KEY_PREFIX, DEFERRAL_REQUEST, DeferralAccessContext,
    ESCALATION_CANCEL_REPLACE, ESCALATION_REJECT, ESCALATION_REREVIEW, HISTORY, LIMITS, MANAGE,
    PLAN_FACT, PREFLIGHT_DIR, PUBLISH, READ, REPLACE, SETTLE, TreasurySqlHost, approval_queue,
    command_ability, query,
};
use aifina_treasury::dedup::StatementRow;
use serde_json::Value;
use std::path::Path;

pub(crate) fn invalid(detail: impl std::fmt::Display) -> ProblemDetails {
    crate::engines::bank::storage::invalid(detail)
}

struct Host<'a, S>(&'a mut S, Result<PaymentRules, ProblemDetails>);

impl<S: StatementStore> DualDbSqlTx for Host<'_, S> {
    fn lock_entity(
        &mut self,
        org_id: &str,
        key: &str,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
        self.0.lock_entity(org_id, key)
    }

    fn query_rows(
        &mut self,
        sql: &str,
        args: Vec<SqlParam>,
    ) -> impl Future<Output = Result<Vec<SqlRow>, ProblemDetails>> + Send {
        self.0.query_rows(sql, args)
    }

    fn execute(
        &mut self,
        sql: &str,
        args: Vec<SqlParam>,
    ) -> impl Future<Output = Result<u64, ProblemDetails>> + Send {
        self.0.execute(sql, args)
    }

    fn verify_org(
        &mut self,
        ctx: &TenantCtx,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
        self.0.verify_org(ctx)
    }
}

impl<S: StatementStore> TreasurySqlHost for Host<'_, S> {
    fn payer_identifier_scheme(&self) -> &'static str {
        "ru.inn"
    }

    fn bank_ledger_account_sql(&self) -> &'static str {
        S::BANK_LEDGER_ACCOUNT
    }

    fn lock_budget(
        &mut self,
        org: &str,
        id: &str,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
        self.0.lock_budget(org, id)
    }

    fn has_budget_counter_table(
        &mut self,
    ) -> impl Future<Output = Result<bool, ProblemDetails>> + Send {
        self.0.has_table("trs_budget_counter")
    }

    fn validate_payment_order(
        &self,
        form: &Value,
    ) -> Result<ValidatedPaymentOrder58n, ProblemDetails> {
        if form["kind"] == "COMMERCIAL" {
            return payment_orders::validated_form(form, &PaymentRules::bundled()?);
        }
        payment_orders::validated_form(form, self.1.as_ref().map_err(Clone::clone)?)
    }

    fn preflight_payee(
        &self,
        dir: &Path,
        ctx: &TenantCtx,
        payee_id: &PartyId,
        order: &ValidatedPaymentOrder58n,
        now: i64,
    ) -> Result<(), ProblemDetails> {
        crate::engines::bank::payment_preflight::check(dir, ctx, payee_id, order, now)
    }

    fn create_payment_order(
        &mut self,
        ctx: &TenantCtx,
        body: &str,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
        self.0.create_payment_order_tx(ctx, body)
    }

    fn load_statement_row(
        &mut self,
        ctx: &TenantCtx,
        id: &PrefixedUlid,
    ) -> impl Future<Output = Result<Option<StatementRow>, ProblemDetails>> + Send {
        self.0.load_statement_row_tx(ctx, id)
    }
}

pub(super) async fn command(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    key: &str,
    raw: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    let rules = if matches!(
        key,
        MANAGE | PUBLISH | CANCEL | DEFERRAL_REQUEST | DEFERRAL_DECIDE
    ) {
        PaymentRules::bundled()
    } else {
        PaymentRules::active(db, ctx).await
    };
    let result = aifina_treasury::adapters::sql::treasury_requests::command(
        &mut Host(db, rules),
        ctx,
        key,
        raw,
        now,
    )
    .await?;
    // The treasury service now holds the request and statement locks. Refuse
    // an unrelated debit before committing the allocation and budget changes.
    if key == SETTLE {
        use aifina_treasury::treasury_commands::TreasuryCommand;
        let TreasuryCommand::Settle {
            id: request,
            statement_id: id,
        } = serde_json::from_str(raw).map_err(invalid)?
        else {
            return Err(invalid("settlement"));
        };
        // A prior partial debit already allocated to this request is not a
        // competing match. Reject any other unsettled attribution as ambiguous.
        let rows = db.rows(
                "SELECT o.id FROM bnk_payment_order_58n o
                 JOIN trs_payment_request p ON p.org_id=o.org_id AND p.id=o.id
                 JOIN bnk_statement_tx t ON t.org_id=o.org_id AND t.id=$3 AND t.account_id=o.account_id
                 WHERE o.org_id=$1 AND o.id=$2 AND p.payer_account_id=o.account_id AND p.payee_id=o.payee_party_id
                   AND p.payee_account=o.payee_account AND p.currency_code=o.currency_code AND p.amount_minor=o.amount_minor
                   AND o.state='EXPORTED_FOR_HUMAN_SIGN_IN_BANK'
                     AND t.provider_tx_id IN (o.id,o.external_draft_id) AND NOT t.provider_tx_id_mutable
                     AND t.booking_date>=o.document_date AND NOT EXISTS (
                       SELECT 1 FROM bnk_payment_order_58n x WHERE x.org_id=o.org_id AND x.account_id=o.account_id
                       AND x.id<>o.id AND t.provider_tx_id IN (x.id,x.external_draft_id))
                     AND NOT EXISTS (
                       SELECT 1 FROM bnk_statement_tx d WHERE d.org_id=o.org_id AND d.account_id=o.account_id
                       AND d.id<>t.id AND d.provider_tx_id IN (o.id,o.external_draft_id)
                       AND NOT d.is_credit AND d.status='POSTED_SETTLED'
                       AND replace(p.settled_rows_jcs, '\"' || d.id || '\":', '')=p.settled_rows_jcs)",
                vec![ctx.org_id.as_str().into(),request.as_str().into(),id.as_str().into()],
            ).await?;
        if rows.len() != 1 {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "Unmatched payment statement",
            )
            .with_status(422));
        }
        super::treasury_shield::admitted(db, ctx, id.as_str()).await?;
    }
    Ok(result)
}

#[cfg(test)]
#[path = "treasury_requests_tests.rs"]
mod tests;
