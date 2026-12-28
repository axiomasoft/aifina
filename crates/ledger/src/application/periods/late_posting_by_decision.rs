//! Decision-bound late-document posting and read-by-external-part orchestration (`J10b`).
//!
//! Enforces:
//! - Separate human authorization (`ActorKind::Human` + `ledger.entry.post`) and org/actor match.
//! - Verification of soft-admission basis, `D1` digest, policy version, period epoch, and doc version.
//! - Exact application of the authorized [`LateDocumentRouter::primary_with_decision`] route,
//!   including revenue sign convention (`net < 0` => revenue Credit / receivable Debit).
//! - Idempotent replay by `posting_intent_key` (0 new entries on retry after dropped response).
//! - Duplicate rejection by `external_part_key` under a different key (`409`, 0 mutations).
//! - Refusal after period lock state/epoch change (`409` + methodologist handoff, 0 silent move).
//! - Permission-checked lookup of the posted group by `external_part_key` (`403` when revoked).

use super::{
    helpers::month_key,
    statutory_posting::{RoutedLateDocInput, commit_routed_late_document},
};
use crate::{
    domain::{
        coa::BookScope,
        dimensions::HotDimensionSlots,
        periods::{
            late_date_decision::{
                DateDecisionMethodologistHandoff, LATE_DATE_DECISION_SCHEMA_V2,
                LateDateDecisionPermissions, LateDateDecisionRefusal, LateDateResolution,
                LateDocumentPostByDecisionCommand, admit_posting_by_decision_ref,
            },
            late_document_router::LateDocumentRouter,
            late_posting_receipt::{LateDocumentPostingByDecisionReceipt, authorize_late_posting},
        },
        settlement::PeriodLockState,
    },
    ports::periods::LateDocumentDecisionRepository,
};
use aifina_core::{BusinessDate, Money, ProblemDetails, TenantCtx, WireMoney, jcs_sha256_hex};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Command to post a late primary document by explicit reference to a stored `D1` decision.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PostLateDocumentByDecisionCommand {
    /// Separated `J10a` posting-by-decision header (`postingIntentKey`, `decisionId`, versions).
    pub decision_cmd: LateDocumentPostByDecisionCommand,
    /// Original economic event date.
    pub economic_date: BusinessDate,
    /// Date on the signed primary document.
    pub doc_signed_on: BusinessDate,
    /// Date goods or services were accepted for accounting.
    pub accepted_on: BusinessDate,
    /// Electronic receipt date (required for buyer VAT deduction).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edo_received_on: Option<BusinessDate>,
    /// Target posting date in an open statutory period.
    pub first_open_date: BusinessDate,
    /// Optional non-negative VAT amount in the same currency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat_amount: Option<Money>,
    /// True for incoming buyer document, false for outgoing seller document.
    pub is_buyer: bool,
    /// Analytical hot slots bound to the posting lines.
    pub hot_slots: HotDimensionSlots,
}

impl PostLateDocumentByDecisionCommand {
    /// Canonical SHA-256 of the posting payload excluding `posting_intent_key`.
    pub fn body_digest(&self) -> Result<String, ProblemDetails> {
        let d = &self.decision_cmd;
        jcs_sha256_hex(&json!({
            "schemaVersion": d.schema_version,
            "orgId": d.org_id,
            "actorId": d.actor_id,
            "bookCode": d.book_code,
            "documentId": d.document_id,
            "externalPartKey": d.external_part_key,
            "decisionId": d.decision_id,
            "expectedDecisionDigest": d.expected_decision_digest,
            "expectedPolicyVersion": d.expected_policy_version,
            "expectedPeriodEpoch": d.expected_period_epoch,
            "expectedDocumentVersion": d.expected_document_version,
            "amount": d.amount,
            "reason": d.reason,
            "recheckToken": d.recheck_token,
            "economicDate": self.economic_date,
            "docSignedOn": self.doc_signed_on,
            "acceptedOn": self.accepted_on,
            "edoReceivedOn": self.edo_received_on,
            "firstOpenDate": self.first_open_date,
            "vatAmount": self.vat_amount.map(WireMoney::from),
            "isBuyer": self.is_buyer,
            "hotSlots": self.hot_slots,
        }))
        .map_err(|e| {
            ProblemDetails::from_code("aifina.ledger.late_posting_digest_failed", e.to_string())
                .with_status(500)
        })
    }
}

/// Outcome of executing [`post_late_document_with_decision`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LateDocumentPostingOutcome {
    /// Newly sealed posting group linked to the verified `D1` decision.
    Posted {
        /// Stored posting receipt (`replayed_without_new_posting == false`).
        receipt: Box<LateDocumentPostingByDecisionReceipt>,
    },
    /// Same `posting_intent_key` and identical body returned the existing posting group.
    ReplayedStored {
        /// Stored posting receipt (`replayed_without_new_posting == true`).
        receipt: Box<LateDocumentPostingByDecisionReceipt>,
    },
}

impl LateDocumentPostingOutcome {
    /// Borrows the resulting posting receipt.
    #[must_use]
    pub fn receipt(&self) -> &LateDocumentPostingByDecisionReceipt {
        match self {
            Self::Posted { receipt } | Self::ReplayedStored { receipt } => receipt,
        }
    }
}

fn refuse_handoff(
    cmd: &PostLateDocumentByDecisionCommand,
    code: &'static str,
    detail: impl Into<String>,
    status: u16,
    current_state: PeriodLockState,
) -> LateDateDecisionRefusal {
    let detail_str = detail.into();
    let d = &cmd.decision_cmd;
    LateDateDecisionRefusal {
        problem: ProblemDetails::from_code(code, detail_str.clone()).with_status(status),
        handoff: Some(DateDecisionMethodologistHandoff {
            org_id: d.org_id.clone(),
            document_id: d.document_id.clone(),
            external_part_key: d.external_part_key.clone(),
            economic_date: cmd.economic_date,
            policy_version: d.expected_policy_version.clone(),
            reason: format!("{}: {detail_str}", d.reason),
            blocking_code: code.to_owned(),
            period_state_unchanged: current_state,
        }),
    }
}

fn refuse_problem(problem: ProblemDetails) -> LateDateDecisionRefusal {
    LateDateDecisionRefusal {
        problem,
        handoff: None,
    }
}

/// Post a late document strictly along the route authorized by a stored `D1` decision.
///
/// Never mutates the period lock state on refusal, never silently shifts the posting month,
/// and never creates a second posting group for an already-posted `external_part_key`.
pub async fn post_late_document_with_decision<R: LateDocumentDecisionRepository>(
    repo: &mut R,
    ctx: &TenantCtx,
    permissions: LateDateDecisionPermissions,
    current_policy_version: &str,
    cmd: PostLateDocumentByDecisionCommand,
    now_ms: i64,
) -> Result<LateDocumentPostingOutcome, LateDateDecisionRefusal> {
    let econ_month = month_key(cmd.economic_date);
    let (rsbu_state, rsbu_epoch) = repo
        .read_book_period_state(BookScope::Rsbu, &econ_month)
        .await
        .map_err(refuse_problem)?;

    if let Err(problem) = authorize_late_posting(ctx, permissions.can_post_late_document) {
        return Err(refuse_handoff(
            &cmd,
            "aifina.auth.permission_denied",
            problem.detail,
            403,
            rsbu_state,
        ));
    }
    if cmd.decision_cmd.org_id != ctx.org_id.as_str()
        || cmd.decision_cmd.actor_id != ctx.actor_id.as_str()
    {
        return Err(refuse_handoff(
            &cmd,
            "aifina.auth.permission_denied",
            "posting org/actor must match authenticated caller",
            403,
            rsbu_state,
        ));
    }

    if cmd.decision_cmd.book_code != BookScope::Rsbu {
        return Err(refuse_problem(
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "decision-bound statutory posting only supports BookScope::Rsbu",
            )
            .with_status(422),
        ));
    }

    let net_money = Money::new(
        cmd.decision_cmd.amount.minor,
        cmd.decision_cmd.amount.currency,
    )
    .map_err(|e| {
        refuse_problem(
            ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                .with_status(422),
        )
    })?;
    if net_money.minor == 0 {
        return Err(refuse_problem(
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "non-zero net amount required",
            )
            .with_status(422),
        ));
    }
    let vat = match cmd.vat_amount {
        Some(v) if v.currency != net_money.currency || v.minor < 0 => {
            return Err(refuse_problem(
                ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    "invalid VAT amount or currency",
                )
                .with_status(422),
            ));
        }
        Some(v) if v.minor > 0 => Some(v),
        _ => None,
    };

    let body_digest = cmd.body_digest().map_err(refuse_problem)?;

    if let Some(existing) = repo
        .find_late_posting_by_intent_key(
            &cmd.decision_cmd.org_id,
            &cmd.decision_cmd.posting_intent_key,
        )
        .await
        .map_err(refuse_problem)?
    {
        if existing.org_id != ctx.org_id.as_str() {
            return Err(refuse_problem(
                ProblemDetails::from_code(
                    "aifina.auth.permission_denied",
                    "stored posting receipt belongs to a different organization",
                )
                .with_status(403),
            ));
        }
        if !permissions.can_read_source {
            return Err(refuse_problem(
                ProblemDetails::from_code(
                    "aifina.ledger.source_access_revoked",
                    "source access revoked; stored posting receipt details are closed",
                )
                .with_status(403),
            ));
        }
        if existing.body_digest != body_digest {
            return Err(refuse_handoff(
                &cmd,
                "aifina.idempotency.payload_mismatch",
                "reused postingIntentKey carries a different payload",
                409,
                rsbu_state,
            ));
        }
        let mut replayed = existing;
        replayed.replayed_without_new_posting = true;
        return Ok(LateDocumentPostingOutcome::ReplayedStored {
            receipt: Box::new(replayed),
        });
    }

    if let Some(existing_part) = repo
        .find_late_posting_by_external_part(
            &cmd.decision_cmd.org_id,
            cmd.decision_cmd.book_code,
            &cmd.decision_cmd.external_part_key,
        )
        .await
        .map_err(refuse_problem)?
    {
        return Err(refuse_handoff(
            &cmd,
            "aifina.ledger.external_part_already_posted",
            format!(
                "external part `{}` already posted under group `{}`; duplicate delivery rejected",
                existing_part.external_part_key, existing_part.posting_group_id
            ),
            409,
            rsbu_state,
        ));
    }

    let Some(decision) = repo
        .load_date_decision(&cmd.decision_cmd.decision_id)
        .await
        .map_err(refuse_problem)?
    else {
        return Err(refuse_handoff(
            &cmd,
            "aifina.ledger.date_decision_not_found",
            "referenced D1 date decision does not exist; escalate to methodologist",
            409,
            rsbu_state,
        ));
    };

    if decision.economic_date != cmd.economic_date {
        return Err(refuse_handoff(
            &cmd,
            "aifina.ledger.date_decision_mismatch",
            "command economicDate does not match stored D1 receipt",
            409,
            rsbu_state,
        ));
    }

    admit_posting_by_decision_ref(
        &cmd.decision_cmd,
        &decision,
        ctx.org_id.as_str(),
        ctx.actor_id.as_str(),
        permissions,
        current_policy_version,
        rsbu_state,
        rsbu_epoch,
    )?;

    if decision.resolution == LateDateResolution::RedirectOpenPeriod {
        let target_month = month_key(decision.selected_date);
        let (target_state, _) = repo
            .read_book_period_state(BookScope::Rsbu, &target_month)
            .await
            .map_err(refuse_problem)?;
        if target_state != PeriodLockState::Open {
            return Err(refuse_handoff(
                &cmd,
                "aifina.ledger.period_closed",
                "redirect target period is no longer open; refresh and obtain a new decision",
                409,
                rsbu_state,
            ));
        }
    }

    let policy = repo
        .load_statutory_policy(cmd.first_open_date)
        .await
        .map_err(refuse_problem)?;
    policy.validate().map_err(refuse_problem)?;

    let route = LateDocumentRouter {
        materiality: policy.materiality,
        simplified: policy.simplified,
    }
    .primary_with_decision(
        net_money,
        cmd.economic_date,
        cmd.first_open_date,
        rsbu_state,
        rsbu_epoch,
        current_policy_version,
        Some(&decision),
    )
    .map_err(|p| LateDateDecisionRefusal {
        handoff: Some(DateDecisionMethodologistHandoff {
            org_id: cmd.decision_cmd.org_id.clone(),
            document_id: cmd.decision_cmd.document_id.clone(),
            external_part_key: cmd.decision_cmd.external_part_key.clone(),
            economic_date: cmd.economic_date,
            policy_version: cmd.decision_cmd.expected_policy_version.clone(),
            reason: format!("{}: {}", cmd.decision_cmd.reason, p.detail),
            blocking_code: p.code.clone(),
            period_state_unchanged: rsbu_state,
        }),
        problem: p,
    })?;

    let (mgmt_state, _) = repo
        .read_book_period_state(BookScope::Mgmt, &econ_month)
        .await
        .map_err(refuse_problem)?;

    let mgmt_date = match decision.resolution {
        LateDateResolution::AdmitOriginalPeriod => match mgmt_state {
            PeriodLockState::Open | PeriodLockState::SoftClosed => route.occurred_on,
            PeriodLockState::HardClosed | PeriodLockState::BfoApprovedSealed => {
                return Err(refuse_handoff(
                    &cmd,
                    "aifina.ledger.period_closed",
                    "MGMT period is hard-closed or sealed; cannot admit original period without silent date shift",
                    409,
                    rsbu_state,
                ));
            }
        },
        LateDateResolution::RedirectOpenPeriod => {
            if mgmt_state == PeriodLockState::Open {
                cmd.economic_date
            } else {
                route.occurred_on
            }
        }
        LateDateResolution::RequireReopen | LateDateResolution::RejectToMethodologist => {
            return Err(refuse_handoff(
                &cmd,
                "aifina.ledger.invalid_date_decision",
                "non-posting decision resolution cannot be posted",
                409,
                rsbu_state,
            ));
        }
    };

    let sealed = commit_routed_late_document(
        repo,
        &policy,
        route,
        mgmt_date,
        RoutedLateDocInput {
            document_id: cmd.decision_cmd.document_id.clone(),
            economic_date: cmd.economic_date,
            doc_signed_on: cmd.doc_signed_on,
            accepted_on: cmd.accepted_on,
            edo_received_on: cmd.edo_received_on,
            net_amount: net_money,
            vat_amount: vat,
            is_buyer: cmd.is_buyer,
            hot_slots: cmd.hot_slots,
        },
        now_ms,
    )
    .await
    .map_err(refuse_problem)?;

    let receipt = LateDocumentPostingByDecisionReceipt {
        schema_version: LATE_DATE_DECISION_SCHEMA_V2.to_owned(),
        posting_intent_key: cmd.decision_cmd.posting_intent_key,
        org_id: cmd.decision_cmd.org_id,
        actor_id: cmd.decision_cmd.actor_id,
        book_code: cmd.decision_cmd.book_code,
        document_id: cmd.decision_cmd.document_id,
        external_part_key: cmd.decision_cmd.external_part_key,
        decision_id: decision.decision_id,
        decision_digest: decision.decision_digest,
        resolution: decision.resolution,
        occurred_on: route.occurred_on,
        target_period: month_key(route.occurred_on),
        entry_id: sealed.entry_id,
        posting_group_id: sealed.posting_group_id,
        amended_delta_id: sealed.amended_delta_id,
        vat_registration_id: sealed.vat_registration_id,
        origin: sealed.origin,
        recon_bridge_code: sealed.recon_bridge_code,
        net_amount: cmd.decision_cmd.amount,
        nu_amount: WireMoney::from(sealed.nu_amount),
        retro_bfo_restatement_year: sealed.retro_bfo_restatement_year,
        pack_sha256: sealed.pack_sha256,
        rule_snapshot_hash: sealed.rule_snapshot_hash,
        body_digest,
        replayed_without_new_posting: false,
        posted_at_ms: now_ms,
    };

    repo.record_late_posting_receipt(&receipt)
        .await
        .map_err(refuse_problem)?;

    Ok(LateDocumentPostingOutcome::Posted {
        receipt: Box::new(receipt),
    })
}

/// Read a posted late-document group by `external_part_key` strictly within caller rights.
///
/// Returns `403` without exposing posting details if `can_read_source` is revoked or org differs.
pub async fn read_late_posting_by_external_part<R: LateDocumentDecisionRepository>(
    repo: &mut R,
    ctx: &TenantCtx,
    permissions: LateDateDecisionPermissions,
    org_id: &str,
    book_code: BookScope,
    external_part_key: &str,
) -> Result<Option<LateDocumentPostingByDecisionReceipt>, ProblemDetails> {
    if ctx.org_id.as_str() != org_id || !permissions.can_read_source {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.source_access_revoked",
            "source access revoked; posting group details are closed",
        )
        .with_status(403));
    }
    let found = repo
        .find_late_posting_by_external_part(org_id, book_code, external_part_key)
        .await?;
    if let Some(ref receipt) = found
        && receipt.org_id != ctx.org_id.as_str()
    {
        return Err(ProblemDetails::from_code(
            "aifina.auth.permission_denied",
            "posting group belongs to a different organization",
        )
        .with_status(403));
    }
    Ok(found)
}
