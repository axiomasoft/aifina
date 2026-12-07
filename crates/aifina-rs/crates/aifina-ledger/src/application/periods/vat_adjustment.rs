//! Persisted buyer consent, historical rate lookup, UKD partial reversal, and atomic ISF replacement.
use crate::{
    application::{
        posting_pipeline::PostingPipeline,
        red_storno_service::{PartialEmission, RedStornoService, ReverseCommand},
    },
    domain::{
        journal::{PostingGroup, invalid, storno::StornoMode},
        periods::{
            five_date_vector::quarter,
            vat_lineage_types::{
                BuyerConsentRecord, VatAdjustmentKind, VatEntryRole, VatPartyRole,
                VatRegisterRecord,
            },
            vat_registration::VatRouting,
        },
        settlement::VatSheetKind,
    },
    ports::periods::PeriodRoutingRepository,
};
use aifina_core::{
    BusinessDate, DocumentId, JournalEntryId, Money, PartyId, PrefixedUlid, ProblemDetails,
    RationalRate,
};
use serde::{Deserialize, Serialize};

/// Persist signed buyer consent required before an agreed UKD change.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecordBuyerConsentCommand {
    /// Original shipment document.
    pub original_document_id: DocumentId,
    /// UKD adjustment document.
    pub adjustment_document_id: DocumentId,
    /// Counterparty providing consent.
    pub party_id: PartyId,
    /// Calendar date buyer agreed to the change.
    pub consent_date: BusinessDate,
    /// Non-empty reference to the signed agreement / EDO confirmation.
    pub evidence_ref: String,
}

/// Receipt for `record_buyer_consent`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuyerConsentReceipt {
    /// Persisted consent identifier.
    pub consent_id: PrefixedUlid,
    /// Persisted consent date.
    pub consent_date: BusinessDate,
}

/// Agreed change (UKD 5.02 / KSF) with historical rate lookup and optional 4-measure partial storno.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PostUkdAdjustmentCommand {
    /// Original shipment document.
    pub original_document_id: DocumentId,
    /// UKD adjustment document.
    pub adjustment_document_id: DocumentId,
    /// Sealed journal entry of the original shipment.
    pub original_entry_id: JournalEntryId,
    /// Date the UKD was signed by the parties.
    pub signed_on: BusinessDate,
    /// Signed VAT adjustment amount (negative on price/quantity reduction, positive on increase).
    pub vat_delta: Money,
    /// Seller or buyer register side.
    pub party_role: VatPartyRole,
    /// Non-empty audit reason.
    pub reason: String,
    /// Partial red-storno slices (4 measures: amount, base, nu, qty_micro) on UKD reduction.
    pub partial_reversal: Option<Vec<PartialEmission>>,
    /// Incremental balanced posting group on UKD increase.
    pub incremental_posting: Option<PostingGroup>,
}

/// Receipt for `post_ukd_adjustment`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UkdReceipt {
    /// Newly sealed journal entry identifier.
    pub entry_id: JournalEntryId,
    /// Newly sealed posting group identifier.
    pub posting_group_id: JournalEntryId,
    /// Persisted VAT register entry identifier.
    pub vat_registration_id: PrefixedUlid,
    /// Persisted buyer consent identifier verified inside the transaction.
    pub buyer_consent_id: PrefixedUlid,
    /// Target VAT quarter (`YYYY-Q1..Q4`, always current signing quarter).
    pub vat_period: String,
    /// Register sheet (always `main` for UKD).
    pub vat_sheet_kind: VatSheetKind,
    /// Historical tax point date of the original shipment.
    pub tax_point_date_override: BusinessDate,
    /// Historical rational rate loaded from the pinned pack at `tax_point_date_override`.
    pub applied_rate: RationalRate,
    /// Rule version identifier loaded from `tax_rule`.
    pub applied_rule_version_id: PrefixedUlid,
    /// Verified package digest provenance.
    pub pack_sha256: String,
    /// Verified rule snapshot digest provenance.
    pub rule_snapshot_hash: String,
}

/// Atomic error correction (ISF): cancels original invoice and registers replacement in one TX.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PostIsfCorrectionCommand {
    /// Correction invoice document identifier.
    pub source_document_id: DocumentId,
    /// Optional original sealed journal entry linked to the invoice.
    pub original_entry_id: Option<JournalEntryId>,
    /// Original supply date.
    pub shipment_date: BusinessDate,
    /// Date accepted for accounting.
    pub accepted_on: BusinessDate,
    /// Actual electronic receipt date of the corrected invoice.
    pub edo_received_on: Option<BusinessDate>,
    /// Intended registration date.
    pub registration_date: BusinessDate,
    /// Original invoice VAT amount (non-negative).
    pub old_vat: Money,
    /// Corrected replacement VAT amount (non-negative).
    pub new_vat: Money,
    /// Seller or buyer register side.
    pub party_role: VatPartyRole,
    /// Optional balanced GL correction group sealed atomically with the VAT rows.
    pub posting: Option<PostingGroup>,
}

/// Receipt for `post_isf_correction`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IsfReceipt {
    /// Newly sealed journal entry identifier if GL posting was supplied.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_id: Option<JournalEntryId>,
    /// Cancellation VAT register row identifier.
    pub cancellation_id: PrefixedUlid,
    /// Replacement VAT register row identifier linked to `cancellation_id`.
    pub replacement_id: PrefixedUlid,
    /// Quarter of the cancellation row.
    pub cancel_period: String,
    /// Sheet of the cancellation row.
    pub cancel_sheet: VatSheetKind,
    /// Quarter of the replacement row.
    pub replace_period: String,
    /// Sheet of the replacement row.
    pub replace_sheet: VatSheetKind,
    /// Historical rational rate loaded at `shipment_date`.
    pub applied_rate: RationalRate,
    /// Snapshot filing unit preserved for the original filed quarter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_filing_unit_id: Option<PrefixedUlid>,
    /// Verified package digest provenance.
    pub pack_sha256: String,
    /// Verified rule snapshot digest provenance.
    pub rule_snapshot_hash: String,
}

/// Persist verified buyer agreement in `fin_vat_buyer_consent`.
pub async fn record_buyer_consent<R: PeriodRoutingRepository>(
    repo: &mut R,
    cmd: RecordBuyerConsentCommand,
    now_ms: i64,
) -> Result<BuyerConsentReceipt, ProblemDetails> {
    if cmd.evidence_ref.trim().is_empty() {
        return Err(invalid("buyer consent evidence reference is required"));
    }
    let id = PrefixedUlid::generate("cst").map_err(invalid)?;
    let record = BuyerConsentRecord {
        id: id.clone(),
        original_document_id: cmd.original_document_id,
        adjustment_document_id: cmd.adjustment_document_id,
        party_id: cmd.party_id,
        consent_date: cmd.consent_date,
        evidence_ref: cmd.evidence_ref,
        created_at_ms: now_ms,
    };
    repo.record_buyer_consent(&record).await?;
    Ok(BuyerConsentReceipt {
        consent_id: id,
        consent_date: cmd.consent_date,
    })
}

/// Execute UKD adjustment with persisted buyer consent, historical rate lookup and 4-measure partial storno.
pub async fn post_ukd_adjustment<R: PeriodRoutingRepository>(
    repo: &mut R,
    cmd: PostUkdAdjustmentCommand,
    now_ms: i64,
) -> Result<UkdReceipt, ProblemDetails> {
    if cmd.reason.trim().is_empty() {
        return Err(invalid("audit reason required for UKD adjustment"));
    }
    if cmd.partial_reversal.is_some() == cmd.incremental_posting.is_some() {
        return Err(invalid(
            "provide either partialReversal or incrementalPosting",
        ));
    }
    let (consent_id, consent_date) = repo
        .load_buyer_consent(&cmd.original_document_id, &cmd.adjustment_document_id)
        .await?
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.ledger.buyer_consent_required",
                "agreed change requires persisted buyer agreement",
            )
            .with_status(422)
        })?;
    let original = repo.original_group(&cmd.original_entry_id).await?;
    let orig_shipment = original.posting.economic_date;
    let policy = repo.load_statutory_policy(cmd.signed_on).await?;
    policy.validate()?;
    let orig_q = quarter(orig_shipment);
    let orig_lock = repo.read_tax_period_state("VAT", &orig_q).await?;
    let hist_rate = repo.resolve_tax_rate("VAT", orig_shipment).await?;
    let vat_reg = VatRouting {
        shipment: orig_shipment,
        accepted: orig_shipment,
        received: Some(cmd.signed_on),
        registration: cmd.signed_on,
        original_state: orig_lock.state,
        receipt_cutoff_day: policy.vat_receipt_cutoff_day,
        deduction_years: policy.vat_deduction_years,
    }
    .agreed_change(cmd.vat_delta, cmd.signed_on, Some(consent_date))?;
    let tax_point = vat_reg
        .tax_point_date_override
        .ok_or_else(|| invalid("missing historical tax point override"))?;

    let sealed = if let Some(partial) = cmd.partial_reversal {
        let rev_cmd = ReverseCommand {
            entry_id: cmd.original_entry_id.clone(),
            occurred_on: cmd.signed_on,
            reason: cmd.reason,
            mode: Some(StornoMode::RedNegative),
            partial: Some(partial),
            tax_period_nu: Some(quarter(cmd.signed_on)),
            vat_period: Some(vat_reg.period.clone()),
            vat_sheet_kind: Some(VatSheetKind::Main.as_str().to_owned()),
        };
        RedStornoService::reverse(repo, rev_cmd, now_ms).await?
    } else if let Some(mut posting) = cmd.incremental_posting {
        posting.occurred_on = cmd.signed_on;
        posting.vat_period = Some(vat_reg.period.clone());
        posting.vat_sheet_kind = Some(VatSheetKind::Main.as_str().to_owned());
        PostingPipeline::commit_posting_group(repo, posting, now_ms).await?
    } else {
        return Err(invalid("missing UKD journal payload"));
    };

    let entry_id = sealed
        .identities
        .first()
        .ok_or_else(|| invalid("missing UKD entry identity"))?
        .id
        .clone();
    let reg_id = PrefixedUlid::generate("tax").map_err(invalid)?;
    let record = VatRegisterRecord {
        id: reg_id.clone(),
        source_document_id: cmd.adjustment_document_id,
        original_entry_id: Some(cmd.original_entry_id),
        source_entry_id: Some(entry_id.clone()),
        adjustment_kind: VatAdjustmentKind::AgreedChangeUkd,
        entry_role: VatEntryRole::AgreedChange,
        party_role: cmd.party_role,
        vat_period: vat_reg.period.clone(),
        vat_sheet_kind: vat_reg.sheet,
        vat_amount: vat_reg.amount,
        tax_point_date_override: Some(tax_point),
        applied_rate: hist_rate.rate,
        applied_rule_version_id: hist_rate.rule_version_id.clone(),
        buyer_consent_id: Some(consent_id.clone()),
        cancels_register_entry_id: None,
        snapshot_filing_unit_id: None,
        pack_sha256: hist_rate.pack_sha256.clone(),
        rule_snapshot_hash: hist_rate.rule_snapshot_hash.clone(),
        created_at_ms: now_ms,
    };
    repo.record_vat_registration(&record).await?;

    Ok(UkdReceipt {
        entry_id,
        posting_group_id: sealed.id,
        vat_registration_id: reg_id,
        buyer_consent_id: consent_id,
        vat_period: vat_reg.period,
        vat_sheet_kind: vat_reg.sheet,
        tax_point_date_override: tax_point,
        applied_rate: hist_rate.rate,
        applied_rule_version_id: hist_rate.rule_version_id,
        pack_sha256: hist_rate.pack_sha256,
        rule_snapshot_hash: hist_rate.rule_snapshot_hash,
    })
}

/// Atomically cancel the original VAT registration and append its replacement with snapshot linkage.
pub async fn post_isf_correction<R: PeriodRoutingRepository>(
    repo: &mut R,
    cmd: PostIsfCorrectionCommand,
    now_ms: i64,
) -> Result<IsfReceipt, ProblemDetails> {
    let policy = repo.load_statutory_policy(cmd.registration_date).await?;
    policy.validate()?;
    let orig_q = quarter(cmd.shipment_date);
    let orig_lock = repo.read_tax_period_state("VAT", &orig_q).await?;
    let hist_rate = repo.resolve_tax_rate("VAT", cmd.shipment_date).await?;
    let [cancel_reg, replace_reg] = VatRouting {
        shipment: cmd.shipment_date,
        accepted: cmd.accepted_on,
        received: cmd.edo_received_on,
        registration: cmd.registration_date,
        original_state: orig_lock.state,
        receipt_cutoff_day: policy.vat_receipt_cutoff_day,
        deduction_years: policy.vat_deduction_years,
    }
    .correct(
        cmd.old_vat,
        cmd.new_vat,
        cmd.party_role == VatPartyRole::Buyer,
    )?;

    let replace_lock = if replace_reg.period == orig_q {
        orig_lock.clone()
    } else {
        repo.read_tax_period_state("VAT", &replace_reg.period)
            .await?
    };

    let entry_id = if let Some(posting) = cmd.posting {
        let sealed = PostingPipeline::commit_posting_group(repo, posting, now_ms).await?;
        Some(
            sealed
                .identities
                .first()
                .ok_or_else(|| invalid("missing ISF entry"))?
                .id
                .clone(),
        )
    } else {
        None
    };

    let cancel_id = PrefixedUlid::generate("tax").map_err(invalid)?;
    let replace_id = PrefixedUlid::generate("tax").map_err(invalid)?;
    let cancel_pack = orig_lock
        .pack_sha256
        .clone()
        .unwrap_or_else(|| hist_rate.pack_sha256.clone());
    let cancel_rule = orig_lock
        .rule_snapshot_hash
        .clone()
        .unwrap_or_else(|| hist_rate.rule_snapshot_hash.clone());
    let cancel_record = VatRegisterRecord {
        id: cancel_id.clone(),
        source_document_id: cmd.source_document_id.clone(),
        original_entry_id: cmd.original_entry_id.clone(),
        source_entry_id: entry_id.clone(),
        adjustment_kind: VatAdjustmentKind::ErrorCorrectionIsf,
        entry_role: VatEntryRole::Cancellation,
        party_role: cmd.party_role,
        vat_period: cancel_reg.period.clone(),
        vat_sheet_kind: cancel_reg.sheet,
        vat_amount: cancel_reg.amount,
        tax_point_date_override: None,
        applied_rate: hist_rate.rate,
        applied_rule_version_id: hist_rate.rule_version_id.clone(),
        buyer_consent_id: None,
        cancels_register_entry_id: None,
        snapshot_filing_unit_id: orig_lock.filing_unit_id.clone(),
        pack_sha256: cancel_pack.clone(),
        rule_snapshot_hash: cancel_rule.clone(),
        created_at_ms: now_ms,
    };
    repo.record_vat_registration(&cancel_record).await?;

    let replace_record = VatRegisterRecord {
        id: replace_id.clone(),
        source_document_id: cmd.source_document_id,
        original_entry_id: cmd.original_entry_id,
        source_entry_id: entry_id.clone(),
        adjustment_kind: VatAdjustmentKind::ErrorCorrectionIsf,
        entry_role: VatEntryRole::Replacement,
        party_role: cmd.party_role,
        vat_period: replace_reg.period.clone(),
        vat_sheet_kind: replace_reg.sheet,
        vat_amount: replace_reg.amount,
        tax_point_date_override: None,
        applied_rate: hist_rate.rate,
        applied_rule_version_id: hist_rate.rule_version_id,
        buyer_consent_id: None,
        cancels_register_entry_id: Some(cancel_id.clone()),
        snapshot_filing_unit_id: replace_lock.filing_unit_id,
        pack_sha256: hist_rate.pack_sha256,
        rule_snapshot_hash: hist_rate.rule_snapshot_hash,
        created_at_ms: now_ms,
    };
    repo.record_vat_registration(&replace_record).await?;

    Ok(IsfReceipt {
        entry_id,
        cancellation_id: cancel_id,
        replacement_id: replace_id,
        cancel_period: cancel_reg.period,
        cancel_sheet: cancel_reg.sheet,
        replace_period: replace_reg.period,
        replace_sheet: replace_reg.sheet,
        applied_rate: hist_rate.rate,
        snapshot_filing_unit_id: orig_lock.filing_unit_id,
        pack_sha256: cancel_pack,
        rule_snapshot_hash: cancel_rule,
    })
}
