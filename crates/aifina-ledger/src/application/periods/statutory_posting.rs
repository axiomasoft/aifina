//! Pinned-policy statutory posting orchestration (PBU 22, Art. 54, primary VAT).
use super::helpers::{LineSpec, PriorYearNuInput, build_line, evaluate_prior_year_nu, month_key};
use crate::{
    application::posting_pipeline::PostingPipeline,
    domain::{
        coa::{BookScope, LegSide},
        dimensions::HotDimensionSlots,
        journal::{JournalEntry, JournalPair, PostingGroup, ReconBridgeCode, invalid},
        periods::{
            five_date_vector::quarter,
            late_document_router::{BookRoute, CorrectionOrigin, LateDocumentRouter},
            statutory_policy::PinnedStatutoryPolicy,
            vat_lineage_types::{VatAdjustmentKind, VatEntryRole, VatPartyRole, VatRegisterRecord},
            vat_registration::VatRouting,
        },
        settlement::PeriodLockState,
    },
    ports::periods::PeriodRoutingRepository,
};
use aifina_core::{BusinessDate, DocumentId, JournalEntryId, Money, PrefixedUlid, ProblemDetails};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Command to route and post a primary late document under PBU 22, Art. 54 and VAT rules.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PostLateDocumentCommand {
    /// Primary document identifier (must exist in `doc_header`).
    pub document_id: DocumentId,
    /// Original economic event date.
    pub economic_date: BusinessDate,
    /// Date on the signed primary document.
    pub doc_signed_on: BusinessDate,
    /// Date goods or services were accepted for accounting.
    pub accepted_on: BusinessDate,
    /// Electronic receipt date (required for buyer VAT deduction).
    pub edo_received_on: Option<BusinessDate>,
    /// Target posting date in an open statutory period.
    pub first_open_date: BusinessDate,
    /// Positive = expense, negative = forgotten prior-year income.
    pub net_amount: Money,
    /// Optional non-negative VAT amount in the same currency.
    pub vat_amount: Option<Money>,
    /// True for incoming buyer document, false for outgoing seller document.
    pub is_buyer: bool,
    /// Analytical hot slots bound to the posting lines.
    pub hot_slots: HotDimensionSlots,
    /// Non-empty audit reason.
    pub reason: String,
}

/// Structured receipt returned by `post_late_document`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LateDocumentReceipt {
    /// Sealed statutory journal entry identifier.
    pub entry_id: JournalEntryId,
    /// Sealed posting group identifier.
    pub posting_group_id: JournalEntryId,
    /// Persisted amendment delta identifier when Art. 54 bars current deduction.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub amended_delta_id: Option<PrefixedUlid>,
    /// Persisted VAT register entry identifier when VAT is present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vat_registration_id: Option<PrefixedUlid>,
    /// Resolved PBU 22 account origin.
    pub origin: CorrectionOrigin,
    /// Reconciliation bridge code persisted on the group.
    pub recon_bridge_code: ReconBridgeCode,
    /// Current-year tax-deductible NU amount posted on the statutory line.
    pub nu_amount: Money,
    /// Comparative BFO restatement year when routed through equity.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retro_bfo_restatement_year: Option<i16>,
    /// Verified package digest provenance.
    pub pack_sha256: String,
    /// Verified rule snapshot digest provenance.
    pub rule_snapshot_hash: String,
}

/// Orchestrate PBU 22 book routing, Art. 54 NU barrier, primary VAT, journal sealing and delta write.
pub async fn post_late_document<R: PeriodRoutingRepository>(
    repo: &mut R,
    cmd: PostLateDocumentCommand,
    now_ms: i64,
) -> Result<LateDocumentReceipt, ProblemDetails> {
    if cmd.net_amount.minor == 0 || cmd.reason.trim().is_empty() {
        return Err(invalid("non-zero net amount and audit reason required"));
    }
    let currency = cmd.net_amount.currency;
    let vat = match cmd.vat_amount {
        Some(v) if v.currency != currency || v.minor < 0 => {
            return Err(invalid("invalid VAT amount or currency"));
        }
        Some(v) if v.minor > 0 => Some(v),
        _ => None,
    };
    let policy = repo.load_statutory_policy(cmd.first_open_date).await?;
    policy.validate()?;
    let econ_month = month_key(cmd.economic_date);
    let (rsbu_state, _) = repo
        .read_book_period_state(BookScope::Rsbu, &econ_month)
        .await?;
    let (mgmt_state, _) = repo
        .read_book_period_state(BookScope::Mgmt, &econ_month)
        .await?;
    let route = LateDocumentRouter {
        materiality: policy.materiality,
        simplified: policy.simplified,
    }
    .primary(
        cmd.net_amount,
        cmd.economic_date,
        cmd.first_open_date,
        rsbu_state,
    )?;

    commit_routed_late_document(
        repo,
        &policy,
        route,
        mgmt_state,
        RoutedLateDocInput {
            document_id: cmd.document_id,
            economic_date: cmd.economic_date,
            doc_signed_on: cmd.doc_signed_on,
            accepted_on: cmd.accepted_on,
            edo_received_on: cmd.edo_received_on,
            first_open_date: cmd.first_open_date,
            net_amount: cmd.net_amount,
            vat_amount: vat,
            is_buyer: cmd.is_buyer,
            hot_slots: cmd.hot_slots,
        },
        now_ms,
    )
    .await
}

pub(super) struct RoutedLateDocInput {
    pub document_id: DocumentId,
    pub economic_date: BusinessDate,
    pub doc_signed_on: BusinessDate,
    pub accepted_on: BusinessDate,
    pub edo_received_on: Option<BusinessDate>,
    pub first_open_date: BusinessDate,
    pub net_amount: Money,
    pub vat_amount: Option<Money>,
    pub is_buyer: bool,
    pub hot_slots: HotDimensionSlots,
}

pub(super) async fn commit_routed_late_document<R: PeriodRoutingRepository>(
    repo: &mut R,
    policy: &PinnedStatutoryPolicy,
    route: BookRoute,
    mgmt_state: PeriodLockState,
    cmd: RoutedLateDocInput,
    now_ms: i64,
) -> Result<LateDocumentReceipt, ProblemDetails> {
    let currency = cmd.net_amount.currency;
    let vat = cmd.vat_amount;
    let is_expense = cmd.net_amount.minor > 0;
    let abs_net = Money::new(
        cmd.net_amount
            .minor
            .checked_abs()
            .ok_or_else(|| invalid("amount overflow"))?,
        currency,
    )
    .map_err(invalid)?;
    let gross = match vat {
        Some(v) => abs_net.checked_add(v).map_err(invalid)?,
        None => abs_net,
    };

    let (mut nu_minor, tax_diff_code, mut pending_delta, pack_sha256, rule_snapshot_hash) =
        if cmd.economic_date.inner().year() < route.occurred_on.inner().year() {
            let d = evaluate_prior_year_nu(
                repo,
                PriorYearNuInput {
                    policy,
                    doc_id: &cmd.document_id,
                    source_line_no: 1,
                    signed_net: cmd.net_amount,
                    economic_date: cmd.economic_date,
                    detected_date: route.occurred_on,
                    origin: route.origin,
                    restatement_year: route.restatement_year,
                    now_ms,
                },
            )
            .await?;
            (
                d.nu_minor,
                d.tax_diff_code,
                d.pending_delta,
                d.pack_sha256,
                d.rule_snapshot_hash,
            )
        } else {
            (
                abs_net.minor,
                None,
                None,
                policy.pack_sha256.clone(),
                policy.rule_snapshot_hash.clone(),
            )
        };

    let vat_plan = if let Some(vat_money) = vat {
        let orig_q = quarter(cmd.economic_date);
        let vat_lock = repo.read_tax_period_state("VAT", &orig_q).await?;
        let vat_rate = repo.resolve_tax_rate("VAT", cmd.economic_date).await?;
        let reg = VatRouting {
            shipment: cmd.economic_date,
            accepted: cmd.accepted_on,
            received: cmd.edo_received_on,
            registration: route.occurred_on,
            original_state: vat_lock.state,
            receipt_cutoff_day: policy.vat_receipt_cutoff_day,
            deduction_years: policy.vat_deduction_years,
        }
        .primary(vat_money, cmd.is_buyer)?;
        let target_lock = if reg.period == orig_q {
            vat_lock
        } else {
            repo.read_tax_period_state("VAT", &reg.period).await?
        };
        Some((reg, vat_rate, target_lock))
    } else {
        None
    };

    let main_code = match (route.origin, is_expense) {
        (CorrectionOrigin::Operating, true) => &policy.roles.operating_expense_code,
        (CorrectionOrigin::Operating, false) => &policy.roles.operating_income_code,
        (CorrectionOrigin::ProfitAndLoss, true) => &policy.roles.pnl_expense_code,
        (CorrectionOrigin::ProfitAndLoss, false) => &policy.roles.pnl_income_code,
        (CorrectionOrigin::Equity, true) => &policy.roles.equity_expense_code,
        (CorrectionOrigin::Equity, false) => &policy.roles.equity_income_code,
    };
    let rsbu_date = route.occurred_on;
    let mgmt_date = if mgmt_state == PeriodLockState::Open {
        cmd.economic_date
    } else {
        cmd.first_open_date
    };
    let rsbu_main_av = repo
        .resolve_account_version(BookScope::Rsbu, main_code, rsbu_date, now_ms)
        .await?;
    if !rsbu_main_av.is_tax_tracked {
        nu_minor = 0;
    }
    let (rsbu_cp_code, mgmt_main_code, mgmt_cp_code) = if is_expense {
        (
            &policy.roles.payable_code,
            &policy.roles.mgmt_expense_code,
            &policy.roles.mgmt_payable_code,
        )
    } else {
        (
            &policy.roles.receivable_code,
            &policy.roles.mgmt_income_code,
            &policy.roles.mgmt_receivable_code,
        )
    };
    let rsbu_cp_av = repo
        .resolve_account_version(BookScope::Rsbu, rsbu_cp_code, rsbu_date, now_ms)
        .await?;
    let mgmt_main_av = repo
        .resolve_account_version(BookScope::Mgmt, mgmt_main_code, mgmt_date, now_ms)
        .await?;
    let mgmt_cp_av = repo
        .resolve_account_version(BookScope::Mgmt, mgmt_cp_code, mgmt_date, now_ms)
        .await?;

    let origin_tag = if route.origin == CorrectionOrigin::Equity {
        "equity_84"
    } else {
        "pnl_99"
    };
    let zero = Money::zero(currency);
    let nu_money = Money::new(nu_minor, currency).map_err(invalid)?;
    let (main_side, cp_side) = if is_expense {
        (LegSide::Debit, LegSide::Credit)
    } else {
        (LegSide::Credit, LegSide::Debit)
    };
    let mut rsbu_lines = vec![
        build_line(LineSpec {
            account_version_id: rsbu_main_av.id,
            side: main_side,
            amount: abs_net,
            nu_amount: nu_money,
            hot_slots: cmd.hot_slots.clone(),
            dimension_set_id: None,
            extra_dims: BTreeMap::new(),
            pbu18_origin: origin_tag,
            tax_diff_code,
        }),
        build_line(LineSpec {
            account_version_id: rsbu_cp_av.id,
            side: cp_side,
            amount: gross,
            nu_amount: zero,
            hot_slots: cmd.hot_slots.clone(),
            dimension_set_id: None,
            extra_dims: BTreeMap::new(),
            pbu18_origin: origin_tag,
            tax_diff_code: None,
        }),
    ];
    let mut mgmt_lines = vec![
        build_line(LineSpec {
            account_version_id: mgmt_main_av.id,
            side: main_side,
            amount: abs_net,
            nu_amount: zero,
            hot_slots: cmd.hot_slots.clone(),
            dimension_set_id: None,
            extra_dims: BTreeMap::new(),
            pbu18_origin: "pnl_99",
            tax_diff_code: None,
        }),
        build_line(LineSpec {
            account_version_id: mgmt_cp_av.id,
            side: cp_side,
            amount: gross,
            nu_amount: zero,
            hot_slots: cmd.hot_slots.clone(),
            dimension_set_id: None,
            extra_dims: BTreeMap::new(),
            pbu18_origin: "pnl_99",
            tax_diff_code: None,
        }),
    ];
    let pair = |a, b, base, nu| {
        let (debit_line_no, credit_line_no) = if is_expense { (a, b) } else { (b, a) };
        JournalPair {
            debit_line_no,
            credit_line_no,
            base_amount: base,
            nu_amount: nu,
        }
    };
    let mut rsbu_pairs = vec![pair(1, 2, abs_net, nu_money)];
    let mut mgmt_pairs = vec![pair(1, 2, abs_net, zero)];

    if let Some(vat_money) = vat {
        let (r_vat, m_vat) = if is_expense {
            (
                &policy.roles.vat_input_code,
                &policy.roles.mgmt_vat_input_code,
            )
        } else {
            (
                &policy.roles.vat_output_code,
                &policy.roles.mgmt_vat_output_code,
            )
        };
        let rsbu_vat_av = repo
            .resolve_account_version(BookScope::Rsbu, r_vat, rsbu_date, now_ms)
            .await?;
        let mgmt_vat_av = repo
            .resolve_account_version(BookScope::Mgmt, m_vat, mgmt_date, now_ms)
            .await?;
        rsbu_lines.push(build_line(LineSpec {
            account_version_id: rsbu_vat_av.id,
            side: main_side,
            amount: vat_money,
            nu_amount: zero,
            hot_slots: cmd.hot_slots.clone(),
            dimension_set_id: None,
            extra_dims: BTreeMap::new(),
            pbu18_origin: origin_tag,
            tax_diff_code: None,
        }));
        mgmt_lines.push(build_line(LineSpec {
            account_version_id: mgmt_vat_av.id,
            side: main_side,
            amount: vat_money,
            nu_amount: zero,
            hot_slots: cmd.hot_slots.clone(),
            dimension_set_id: None,
            extra_dims: BTreeMap::new(),
            pbu18_origin: "pnl_99",
            tax_diff_code: None,
        }));
        rsbu_pairs.push(pair(3, 2, vat_money, zero));
        mgmt_pairs.push(pair(3, 2, vat_money, zero));
    }

    let posting = PostingGroup {
        document_id: Some(cmd.document_id.clone()),
        economic_date: cmd.economic_date,
        doc_signed_on: cmd.doc_signed_on,
        edo_received_on: cmd.edo_received_on,
        occurred_on: rsbu_date,
        tax_period_nu: (nu_minor > 0).then(|| quarter(rsbu_date)),
        vat_period: vat_plan.as_ref().map(|(r, _, _)| r.period.clone()),
        vat_sheet_kind: vat_plan
            .as_ref()
            .map(|(r, _, _)| r.sheet.as_str().to_owned()),
        functional_currency: currency,
        recon_bridge_code: route.bridge,
        entries: vec![
            JournalEntry {
                book_code: BookScope::Rsbu,
                occurred_on: Some(rsbu_date),
                lines: rsbu_lines,
                pairs: rsbu_pairs,
            },
            JournalEntry {
                book_code: BookScope::Mgmt,
                occurred_on: (mgmt_date != rsbu_date).then_some(mgmt_date),
                lines: mgmt_lines,
                pairs: mgmt_pairs,
            },
        ],
    };

    let sealed = PostingPipeline::commit_posting_group(repo, posting, now_ms).await?;
    let rsbu_entry_id = sealed
        .identities
        .first()
        .ok_or_else(|| invalid("missing statutory emission"))?
        .id
        .clone();

    let amended_delta_id = if let Some(ref mut delta) = pending_delta {
        delta.source_entry_id = rsbu_entry_id.clone();
        repo.record_tax_amended_delta(delta).await?;
        Some(delta.id.clone())
    } else {
        None
    };

    let vat_registration_id = if let Some((reg, rate, target_lock)) = vat_plan {
        let reg_id = PrefixedUlid::generate("tax").map_err(invalid)?;
        repo.record_vat_registration(&VatRegisterRecord {
            id: reg_id.clone(),
            source_document_id: cmd.document_id,
            original_entry_id: None,
            source_entry_id: Some(rsbu_entry_id.clone()),
            adjustment_kind: VatAdjustmentKind::Primary,
            entry_role: VatEntryRole::Primary,
            party_role: if cmd.is_buyer {
                VatPartyRole::Buyer
            } else {
                VatPartyRole::Seller
            },
            vat_period: reg.period,
            vat_sheet_kind: reg.sheet,
            vat_amount: reg.amount,
            tax_point_date_override: reg.tax_point_date_override,
            applied_rate: rate.rate,
            applied_rule_version_id: rate.rule_version_id,
            buyer_consent_id: None,
            cancels_register_entry_id: None,
            snapshot_filing_unit_id: target_lock.filing_unit_id,
            pack_sha256: rate.pack_sha256,
            rule_snapshot_hash: rate.rule_snapshot_hash,
            created_at_ms: now_ms,
        })
        .await?;
        Some(reg_id)
    } else {
        None
    };

    Ok(LateDocumentReceipt {
        entry_id: rsbu_entry_id,
        posting_group_id: sealed.id,
        amended_delta_id,
        vat_registration_id,
        origin: route.origin,
        recon_bridge_code: route.bridge,
        nu_amount: nu_money,
        retro_bfo_restatement_year: route.restatement_year,
        pack_sha256,
        rule_snapshot_hash,
    })
}
