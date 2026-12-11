//! 4-Lane Outsourcer Conveyor (`conveyor.rs`):
//! `BANK_OPERATOR`, `PRIMARY_DOCS_OPERATOR` / `PRIMARY_OPERATOR`,
//! `PAYROLL_SPECIALIST`, and `LEAD_ACCOUNTANT` / `TAX_REVIEWER`.
//!
//! Enforces strict lane isolation:
//! - `BANK_OPERATOR`: bank statements & payment drafts, NO `bank.payment.sign_send`, NO `is_sensitive`, NO period close.
//! - `PRIMARY_DOCS_OPERATOR` / `PRIMARY_OPERATOR`: invoices/acts/UTD 5.03 OCR, NO closed period reopen, NO `is_sensitive`.
//! - `PAYROLL_SPECIALIST`: HR/payroll/NDFL/RSV/EFS-1, requires `AuditReadObligation` on `is_sensitive`.
//! - `LEAD_ACCOUNTANT` / `TAX_REVIEWER`: pool lead, `MonthCloseDAG`, tax KS check, MChD 003 prep.

use serde::{Deserialize, Serialize};

use crate::PartnerError;

/// Canonical conveyor role matching `cp_partner_staff.conveyor_role` and
/// `cp_partner_pool_assignment.conveyor_role` CHECK constraints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ConveyorRole {
    /// Lane 1: Bank statements & payment order drafts.
    #[serde(rename = "BANK_OPERATOR")]
    BankOperator,
    /// Lane 2: Primary documents / OCR / UTD 5.03.
    #[serde(rename = "PRIMARY_DOCS_OPERATOR")]
    PrimaryDocsOperator,
    /// Lane 2 alias synchronized with `DDL 01`.
    #[serde(rename = "PRIMARY_OPERATOR")]
    PrimaryOperator,
    /// Lane 3: Payroll, HR, NDFL, RSV, EFS-1 (`is_sensitive`).
    #[serde(rename = "PAYROLL_SPECIALIST")]
    PayrollSpecialist,
    /// Lane 4 sub-level: Tax reviewer.
    #[serde(rename = "TAX_REVIEWER")]
    TaxReviewer,
    /// Lane 4: Lead accountant supervising the pool.
    #[serde(rename = "LEAD_ACCOUNTANT")]
    LeadAccountant,
}

impl ConveyorRole {
    /// Parses a canonical database string into [`ConveyorRole`].
    pub fn parse(raw: &str) -> Result<Self, PartnerError> {
        match raw {
            "BANK_OPERATOR" => Ok(Self::BankOperator),
            "PRIMARY_DOCS_OPERATOR" => Ok(Self::PrimaryDocsOperator),
            "PRIMARY_OPERATOR" => Ok(Self::PrimaryOperator),
            "PAYROLL_SPECIALIST" => Ok(Self::PayrollSpecialist),
            "TAX_REVIEWER" => Ok(Self::TaxReviewer),
            "LEAD_ACCOUNTANT" => Ok(Self::LeadAccountant),
            other => Err(PartnerError::LanePermissionDenied(format!(
                "unknown conveyor_role `{other}`"
            ))),
        }
    }

    /// Canonical uppercase DB representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BankOperator => "BANK_OPERATOR",
            Self::PrimaryDocsOperator => "PRIMARY_DOCS_OPERATOR",
            Self::PrimaryOperator => "PRIMARY_OPERATOR",
            Self::PayrollSpecialist => "PAYROLL_SPECIALIST",
            Self::TaxReviewer => "TAX_REVIEWER",
            Self::LeadAccountant => "LEAD_ACCOUNTANT",
        }
    }

    /// Whether this lane is permitted to read `is_sensitive = true` payroll/HR data
    /// (subject to `AuditReadObligation`).
    #[must_use]
    pub const fn can_read_sensitive_payroll(self) -> bool {
        matches!(self, Self::PayrollSpecialist | Self::LeadAccountant)
    }

    /// Whether this lane requires an explicit `AuditReadObligation` when reading `is_sensitive`.
    #[must_use]
    pub const fn requires_audit_read_obligation(self) -> bool {
        matches!(self, Self::PayrollSpecialist | Self::LeadAccountant)
    }

    /// Whether this lane can execute `MonthCloseDAG` / close accounting periods.
    #[must_use]
    pub const fn can_close_period(self) -> bool {
        matches!(self, Self::LeadAccountant)
    }

    /// Whether this lane can reopen closed periods.
    #[must_use]
    pub const fn can_reopen_closed_period(self) -> bool {
        matches!(self, Self::LeadAccountant)
    }

    /// Whether this lane can sign and send bank payment orders (`bank.payment.sign_send`).
    /// `BANK_OPERATOR` may only prepare drafts, never sign/send.
    #[must_use]
    pub const fn can_sign_send_bank_payment(self) -> bool {
        matches!(self, Self::LeadAccountant)
    }

    /// Whether this lane can prepare/submit tax declarations under MChD 003.
    #[must_use]
    pub const fn can_prepare_tax_package(self) -> bool {
        matches!(self, Self::TaxReviewer | Self::LeadAccountant)
    }

    /// Authorizes a specific lane action, returning [`PartnerError::LanePermissionDenied`] on breach.
    pub fn authorize_action(self, action: ConveyorAction) -> Result<(), PartnerError> {
        let allowed = match action {
            ConveyorAction::ReadBankStatements | ConveyorAction::PreparePaymentDraft => {
                matches!(self, Self::BankOperator | Self::LeadAccountant)
            }
            ConveyorAction::SignSendBankPayment => self.can_sign_send_bank_payment(),
            ConveyorAction::ImportPrimaryDoc => matches!(
                self,
                Self::PrimaryDocsOperator | Self::PrimaryOperator | Self::LeadAccountant
            ),
            ConveyorAction::ReadSensitivePayroll => self.can_read_sensitive_payroll(),
            ConveyorAction::ClosePeriod => self.can_close_period(),
            ConveyorAction::ReopenClosedPeriod => self.can_reopen_closed_period(),
            ConveyorAction::ReviewTaxPackage => self.can_prepare_tax_package(),
        };
        if allowed {
            Ok(())
        } else {
            Err(PartnerError::LanePermissionDenied(format!(
                "conveyor role `{}` is not permitted to perform `{}`",
                self.as_str(),
                action.as_str()
            )))
        }
    }

    /// Maps a canonical ability or command key onto a lane-guarded [`ConveyorAction`].
    #[must_use]
    pub fn action_for_ability(ability_or_cmd: &str) -> Option<ConveyorAction> {
        match ability_or_cmd {
            "bank.statement.read" => Some(ConveyorAction::ReadBankStatements),
            "bank.draft.create" | "bank.draft.push_unsigned" | "bank.push_payment_order_draft" => {
                Some(ConveyorAction::PreparePaymentDraft)
            }
            "bank.payment.sign_send"
            | "bank.draft.push_signed"
            | "bank.batch_sign_payment_orders" => Some(ConveyorAction::SignSendBankPayment),
            "doc.primary.draft"
            | "doc.primary.post"
            | "doc.primary.post_incoming"
            | "doc.primary.post_outgoing"
            | "edo.envelope.stage_reply" => Some(ConveyorAction::ImportPrimaryDoc),
            "payroll.sensitive.read"
            | "payroll.summary.read"
            | "payroll.run.calculate"
            | "payroll.run.post"
            | "hr.employee.read"
            | "hr.order.manage" => Some(ConveyorAction::ReadSensitivePayroll),
            "ledger.month_close.run"
            | "ledger.period.soft_close"
            | "ledger.period.hard_seal"
            | "ledger.period.close" => Some(ConveyorAction::ClosePeriod),
            "ledger.period.reopen" => Some(ConveyorAction::ReopenClosedPeriod),
            "tax.declaration.sign_submit"
            | "tax.calculation.run"
            | "tax.ens_notification.prepare"
            | "statutory.submit_report" => Some(ConveyorAction::ReviewTaxPackage),
            _ => None,
        }
    }

    /// Enforces conveyor lane isolation for any mapped ability/command key.
    pub fn authorize_ability(self, ability_or_cmd: &str) -> Result<(), PartnerError> {
        if let Some(action) = Self::action_for_ability(ability_or_cmd) {
            self.authorize_action(action)
        } else {
            Ok(())
        }
    }
}

/// Discrete conveyor actions checked at lane boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConveyorAction {
    /// Reading bank statements.
    ReadBankStatements,
    /// Preparing payment order drafts (no signing).
    PreparePaymentDraft,
    /// Signing and sending bank payment orders (`bank.payment.sign_send`).
    SignSendBankPayment,
    /// Entering/OCR primary documents (invoices, acts, UTD 5.03).
    ImportPrimaryDoc,
    /// Reading `is_sensitive = true` payroll/HR records.
    ReadSensitivePayroll,
    /// Closing accounting period (`MonthCloseDAG`).
    ClosePeriod,
    /// Reopening a closed accounting period.
    ReopenClosedPeriod,
    /// Reviewing tax declarations / KS checks / MChD 003 prep.
    ReviewTaxPackage,
}

impl ConveyorAction {
    /// Canonical action name for error diagnostics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadBankStatements => "bank.statement.read",
            Self::PreparePaymentDraft => "bank.payment.prepare_draft",
            Self::SignSendBankPayment => "bank.payment.sign_send",
            Self::ImportPrimaryDoc => "docs.primary.import",
            Self::ReadSensitivePayroll => "payroll.sensitive.read",
            Self::ClosePeriod => "ledger.period.close",
            Self::ReopenClosedPeriod => "ledger.period.reopen",
            Self::ReviewTaxPackage => "tax.package.review",
        }
    }
}
