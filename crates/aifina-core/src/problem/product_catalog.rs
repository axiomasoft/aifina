//! Product-specific accounting, tax, treasury, and regulatory RFC 9457 problem catalog
//! (`urn:aifina:problem:*`).

use super::{ProblemCodeSpec, ProblemKind};

macro_rules! product_catalog {
    ($( $code:literal => $urn:literal, $status:literal, $kind:ident, $retry:literal,
        $title:literal, $hint:literal; )*) => {
        &[$(ProblemCodeSpec {
            code: concat!("aifina.", $code),
            problem_type: concat!("urn:aifina:problem:", $urn),
            status: $status,
            kind: ProblemKind::$kind,
            retryable: $retry,
            title: $title,
            default_hint: $hint,
        }),*]
    };
}

/// Product-domain RFC 9457 error catalog (`urn:aifina:problem:*`).
pub const PRODUCT_PROBLEM_CODES: &[ProblemCodeSpec] = product_catalog! {
    "auth.tax_hygiene_cross_inn_ban" => "auth:tax-hygiene-cross-inn-ban", 403, PermissionFailure, false,
        "Cross-INN Batch Signing Prohibited",
        "Sign each legal entity's INN in a separate session (SOD-08 / Art. 86 NK RF).";
    "auth.mchd_required" => "auth:mchd-required", 403, PermissionFailure, false,
        "Active MChD 003 Required for L0 Partner Gateway",
        "Register an active MChD 003 (mchd_registry_guid) in cp_partner_client_grant before transmitting from L0 partner gateway.";
    "ledger.worm_immutable" => "ledger:worm-immutable", 409, ConflictFailure, false,
        "WORM Append-Only Record Is Immutable",
        "Posted accounting and audit records are immutable (402-FZ); issue a red storno or temporal supersede version.";
    "archive.legal_hold_locked" => "archive:legal-hold-locked", 423, ConflictFailure, false,
        "Archive Object Locked by Legal Hold",
        "Objects under 402-FZ WORM retention or Legal Hold cannot be mutated or deleted.";
    "ledger.unbalanced_entry" => "ledger:unbalanced-entry", 422, ValidationFailure, false,
        "Unbalanced Journal Entry",
        "Ensure total debit minor units equal total credit minor units per currency and book.";
    "ledger.period_closed" => "ledger:period-closed", 409, PeriodClosedFailure, false,
        "Accounting Period Is Closed",
        "Post an adjustment in an open period or request a DualControl period reopen if not sealed.";
    "ledger.storno_ceiling_exceeded" => "ledger:storno-ceiling-exceeded", 422, ValidationFailure, false,
        "Red Storno Ceiling Exceeded",
        "Cumulative partial red stornos cannot exceed the original journal entry amount.";
    "bank.payment_58n_invalid" => "bank:payment-58n-invalid", 422, ValidationFailure, false,
        "Invalid 58n / 762-P Payment Order Requisites",
        "Validate 9-digit BIK key, 20-digit account checksum, UIN, and 58n tax fields.";
    "bank.bec_account_quarantined" => "bank:bec-account-quarantined", 409, ConflictFailure, false,
        "Counterparty Bank Account Quarantined (BEC Guard)",
        "Confirm new counterparty bank requisites via DualControl out-of-band verification.";
    "treasury.earmarked_igk_violation" => "treasury:earmarked-igk-violation", 422, ValidationFailure, false,
        "Earmarked IGK Account Violation",
        "Payments from earmarked 55.IGK accounts are restricted to matching state contract expenses.";
    "edo.mchd_invalid_or_revoked" => "edo:mchd-invalid-or-revoked", 422, ValidationFailure, false,
        "MChD 003 Invalid or Revoked",
        "Verify 7-step MChD 003 validity, authority code, and FNS CPRR revocation status.";
    "tax.ks_critical_refusal" => "tax:ks-critical-refusal", 422, ValidationFailure, false,
        "Tax Control Ratio or XSD Critical Refusal",
        "Fix failing control ratios or XSD violations listed in violations before submission.";
    "tax.unverified_territory_coverage" => "tax:unverified-territory-coverage", 422, ValidationFailure, false,
        "Unverified Territory Tax Pack Coverage",
        "Install the verified regional .atcp overlay for the target OKTMO territory.";
    "marking.fbs_kiz_scan_required" => "marking:fbs-kiz-scan-required", 422, ValidationFailure, false,
        "GS1 KIZ Scan Required for Marked Goods",
        "Scan full GS1 crypto KIZ codes for all marked line items before posting shipment.";
    "construction.netting_gen_fee_prohibited" => "construction:netting-gen-fee-prohibited", 422, ValidationFailure, false,
        "Netting General Contractor Fee Inside KS-2 Prohibited",
        "Issue a separate counter-UPD 5.03 and mutual offset act instead of netting inside KS-2.";
    "crypto.expired_skzi" => "crypto:expired-skzi", 422, ValidationFailure, false,
        "Uncertified or Expired SKZI Blocked by FSB Gate",
        "Upgrade to certified CryptoPro CSP 5.0 R3+ or ViPNet CSP 5 before signing.";
};
