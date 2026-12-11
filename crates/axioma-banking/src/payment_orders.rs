//! Generic draft-only payment order lifecycle and Dual-DB SQL persistence (`bank_payment_draft`).

use aifina_core::{PaymentId, ProblemDetails, TenantCtx};
use aifina_ports::{DualDbSqlTx, SqlParam};

use crate::domain::{BankAccountRefExt, BankDraftReceipt, PaymentDraftState, UnsignedPaymentDraft};
use crate::draft_only_enforcer::DraftStatus;
use crate::payment_preflight::{PayeePreflightPort, evaluate_payee_preflight};
use crate::ports::{CountryPaymentRulesPort, PaymentShieldHook};
use crate::storage::{invalid_request, optional_row};
use crate::transport::verify_https_url;

/// Durable summary of a stored unsigned bank payment draft.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredPaymentDraft {
    /// Internal payment draft identifier.
    pub id: PaymentId,
    /// Owning bank connection identifier.
    pub connection_id: PaymentId,
    /// Current unsigned draft lifecycle state.
    pub state: PaymentDraftState,
    /// Canonical JCS representation of the draft payload.
    pub draft_jcs: String,
    /// Optional BEC quarantine reason when `state == BecHold`.
    pub bec_hold_reason: Option<String>,
    /// Optional bank-assigned draft identifier after upload.
    pub bank_draft_id: Option<String>,
    /// Optional HTTPS sign-off URL in the bank's web/mobile interface.
    pub bank_signoff_url: Option<String>,
}

/// Validates a bank receipt acknowledging an unsigned draft upload.
pub fn acknowledge_uploaded_draft(
    current: PaymentDraftState,
    receipt: &BankDraftReceipt,
) -> Result<PaymentDraftState, ProblemDetails> {
    if current != PaymentDraftState::Validated
        || receipt.bank_draft_id.trim().is_empty()
        || !DraftStatus::is_allowed_wire_status(&receipt.bank_status)
        || verify_https_url(&receipt.bank_signoff_url).is_err()
    {
        return Err(ProblemDetails::from_code(
            "axioma.bank.invalid_draft_receipt",
            "invalid unsigned bank draft acknowledgement",
        )
        .with_status(422));
    }
    Ok(PaymentDraftState::UploadedDraft)
}

/// Validation hooks supplied when staging a new unsigned payment draft.
pub struct PaymentDraftPolicies<'a> {
    /// Jurisdiction-specific destination and draft validation rules.
    pub rules: &'a dyn CountryPaymentRulesPort,
    /// BEC payee preflight verification port.
    pub preflight: &'a dyn PayeePreflightPort,
    /// Optional accounting/budget shield hook.
    pub shield: Option<&'a dyn PaymentShieldHook>,
}

/// Validates an [`UnsignedPaymentDraft`] through country rules, optional accounting shield, and
/// BEC preflight, then inserts it into `bank_payment_draft` inside the active [`DualDbSqlTx`].
pub async fn create_payment_draft(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    connection_id: &PaymentId,
    mut draft: UnsignedPaymentDraft,
    policies: &PaymentDraftPolicies<'_>,
    now_ms: i64,
) -> Result<PaymentDraftState, ProblemDetails> {
    ctx.verify_org_with(db).await?;
    policies
        .rules
        .validate_destination(&draft.payee_account, draft.payee_tax_id.as_deref())?;
    if let Some(hook) = policies.shield {
        hook.check_draft(&ctx.org_id, &draft.payee_party_id, &draft)?;
    }
    let validated = policies.rules.validate_and_enrich_draft(&mut draft)?;
    let (state, bec_reason) = match evaluate_payee_preflight(
        &ctx.org_id,
        &draft.payee_party_id,
        &validated,
        policies.preflight,
    ) {
        Ok(PaymentDraftState::Validated) => (PaymentDraftState::Validated, None),
        Ok(other) => (other, None),
        Err(err) if err.status == 409 => (PaymentDraftState::BecHold, Some(err.detail)),
        Err(err) => return Err(err),
    };

    let sql = "INSERT INTO bank_payment_draft (
        org_id, id, connection_id, payee_party_id, payer_scheme, payer_account,
        payee_scheme, payee_account, payee_routing_code, amount_minor, currency_code,
        state, bec_hold_reason, draft_jcs, created_at_ms, updated_at_ms
    ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16)
    ON CONFLICT (org_id, id) DO NOTHING";
    let affected = db
        .execute(
            sql,
            vec![
                ctx.org_id.as_str().into(),
                validated.draft.order_id.as_str().into(),
                connection_id.as_str().into(),
                validated.draft.payee_party_id.as_str().into(),
                validated.draft.payer_account.scheme_code().into(),
                validated.draft.payer_account.account_number().into(),
                validated.draft.payee_account.scheme_code().into(),
                validated.draft.payee_account.account_number().into(),
                SqlParam::OptText(
                    validated
                        .draft
                        .payee_account
                        .routing_code()
                        .map(ToOwned::to_owned),
                ),
                validated.draft.amount.minor.into(),
                validated.draft.amount.currency.as_str().into(),
                state.as_str().into(),
                SqlParam::OptText(bec_reason),
                validated.canonical_jcs.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        )
        .await?;
    if affected != 1 {
        return Err(ProblemDetails::from_code(
            "axioma.bank.payment_draft_conflict",
            "payment draft already exists",
        )
        .with_status(409));
    }
    Ok(state)
}

/// Loads a stored unsigned payment draft scoped to `ctx.org_id`.
pub async fn load_payment_draft(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    draft_id: &PaymentId,
) -> Result<Option<StoredPaymentDraft>, ProblemDetails> {
    let sql = "SELECT id, connection_id, state, draft_jcs, bec_hold_reason,
                      bank_draft_id, bank_signoff_url
               FROM bank_payment_draft
               WHERE org_id = $1 AND id = $2";
    let Some(row) = optional_row(
        db,
        sql,
        vec![ctx.org_id.as_str().into(), draft_id.as_str().into()],
    )
    .await?
    else {
        return Ok(None);
    };
    let state = match row.text("state")? {
        "DRAFT" => PaymentDraftState::Draft,
        "BEC_HOLD" => PaymentDraftState::BecHold,
        "VALIDATED" => PaymentDraftState::Validated,
        "UPLOADED_DRAFT" => PaymentDraftState::UploadedDraft,
        _ => return Err(invalid_request("unknown payment draft state")),
    };
    Ok(Some(StoredPaymentDraft {
        id: row.text("id")?.parse().map_err(invalid_request)?,
        connection_id: row
            .text("connection_id")?
            .parse()
            .map_err(invalid_request)?,
        state,
        draft_jcs: row.s("draft_jcs")?,
        bec_hold_reason: row.os("bec_hold_reason")?,
        bank_draft_id: row.os("bank_draft_id")?,
        bank_signoff_url: row.os("bank_signoff_url")?,
    }))
}

/// Persists a verified bank acknowledgement transitioning `VALIDATED -> UPLOADED_DRAFT`.
pub async fn record_uploaded_draft(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    draft_id: &PaymentId,
    receipt: &BankDraftReceipt,
    now_ms: i64,
) -> Result<(), ProblemDetails> {
    acknowledge_uploaded_draft(PaymentDraftState::Validated, receipt)?;
    let sql = "UPDATE bank_payment_draft
               SET state = 'UPLOADED_DRAFT',
                   bank_draft_id = $3,
                   bank_signoff_url = $4,
                   bank_status = $5,
                   updated_at_ms = $6
               WHERE org_id = $1 AND id = $2 AND state = 'VALIDATED'";
    let updated = db
        .execute(
            sql,
            vec![
                ctx.org_id.as_str().into(),
                draft_id.as_str().into(),
                receipt.bank_draft_id.as_str().into(),
                receipt.bank_signoff_url.as_str().into(),
                receipt.bank_status.as_str().into(),
                now_ms.into(),
            ],
        )
        .await?;
    if updated != 1 {
        return Err(ProblemDetails::from_code(
            "axioma.bank.payment_draft_conflict",
            "payment draft is not in VALIDATED state",
        )
        .with_status(409));
    }
    Ok(())
}

trait TenantCtxVerifyExt {
    async fn verify_org_with(&self, db: &mut impl DualDbSqlTx) -> Result<(), ProblemDetails>;
}

impl TenantCtxVerifyExt for TenantCtx {
    async fn verify_org_with(&self, db: &mut impl DualDbSqlTx) -> Result<(), ProblemDetails> {
        db.verify_org(self).await
    }
}
