//! Strict signed wire envelopes for construction stage acts and tolling material reports.

use crate::sibling::{deal::invalid, uuid_v7};
use aifina_core::{
    BusinessDate, CurrencyCode, Money, ProblemDetails, QtyMicro, WireMoney, scan_json_strict,
};
use serde::{Deserialize, Serialize};

/// Canonical schema for signed stage acceptance packages (`KS-2 / KS-3`).
pub const KS_PACKAGE_SCHEMA: &str = "construction.ks_package.signed.v1";
/// Canonical schema for signed customer-supplied material reports (`M-15`).
pub const M15_REPORT_SCHEMA: &str = "construction.materials.m15_reported.v1";

/// Party role carried by construction wire envelopes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ConstructionRoleWire {
    /// General contractor.
    GeneralContractor,
    /// Subcontractor.
    Subcontractor,
    /// Project owner / developer.
    Developer,
}

/// Tolling material operation carried by [`M15ReportEnvelope`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum M15OperationWire {
    /// Initial off-balance receipt (`RECEIPT_M15`).
    ReceiptM15,
    /// Internal transfer to site (`ISSUE_TO_SITE`).
    IssueToSite,
    /// Approved usage report write-off (`USAGE_REPORT_APPROVED`).
    UsageReportApproved,
    /// Physical return of unused materials (`RETURN_UNUSED`).
    ReturnUnused,
    /// Contractor buyout (`M15_BOUGHT_OUT`).
    M15BoughtOut,
    /// Overrun damage compensation (`M15_OVERRUN_COMPENSATED`).
    M15OverrunCompensated,
}

fn default_kind() -> String {
    "BILATERAL".to_owned()
}
fn sha256_hex(label: &str, v: &str) -> Result<(), ProblemDetails> {
    if v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(());
    }
    Err(invalid(format!("{label} must be 64-hex SHA-256")))
}
fn wire_money(w: WireMoney, cur: CurrencyCode) -> Result<Money, ProblemDetails> {
    Money::new(w.minor_in(cur).map_err(invalid)?, cur).map_err(invalid)
}

/// Signed wire envelope `construction.ks_package.signed.v1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KsPackageEnvelope {
    /// Must equal [`KS_PACKAGE_SCHEMA`].
    pub schema: String,
    /// External contract UUIDv7.
    pub contract_uuid: String,
    /// Counterparty role.
    pub role: ConstructionRoleWire,
    /// Acceptance mode (`BILATERAL`, `PARTIAL_WITH_PROTOCOL`, `UNILATERAL_753_4`).
    #[serde(default = "default_kind")]
    pub acceptance_kind: String,
    /// Stage number (`>= 1`).
    pub stage_number: u32,
    /// Acceptance date.
    pub accepted_on: BusinessDate,
    /// SHA-256 digest of the estimate package (`smeta421Digest`).
    pub smeta421_digest: String,
    /// Optional claimed net volume for partial acceptance.
    #[serde(default)]
    pub claimed_net: Option<WireMoney>,
    /// Accepted gross work volume (`minor` decimal string).
    pub ks2_total_gross: WireMoney,
    /// Accepted output VAT (`minor` decimal string).
    pub ks2_vat: WireMoney,
    /// Withheld guarantee retainage (`minor` decimal string).
    pub retainage_guarantee: WireMoney,
    /// Contractual release date (required when retainage > 0).
    #[serde(default)]
    pub retainage_release_date: Option<BusinessDate>,
    /// General contractor fee bps (`0..=10000`).
    #[serde(default)]
    pub gen_contractor_fee_bps: u32,
    /// Optional netted general contractor fee.
    #[serde(default)]
    pub gen_contractor_fee_netted: Option<WireMoney>,
    /// External electronic document envelope reference.
    pub edo_envelope_ref: String,
}

impl KsPackageEnvelope {
    /// Decodes strictly via [`scan_json_strict`] and validates identity, digest, and amounts.
    pub fn parse(bytes: &[u8]) -> Result<Self, ProblemDetails> {
        scan_json_strict(bytes).map_err(invalid)?;
        let e: Self = serde_json::from_slice(bytes).map_err(invalid)?;
        uuid_v7(&e.contract_uuid).map_err(invalid)?;
        sha256_hex("smeta421Digest", &e.smeta421_digest)?;
        let ok_kind = matches!(
            e.acceptance_kind.as_str(),
            "BILATERAL" | "PARTIAL_WITH_PROTOCOL" | "UNILATERAL_753_4"
        );
        if e.schema != KS_PACKAGE_SCHEMA
            || !ok_kind
            || e.stage_number == 0
            || e.gen_contractor_fee_bps > 10_000
            || e.edo_envelope_ref.trim().is_empty()
        {
            return Err(invalid("invalid KS package metadata"));
        }
        let cur = e.ks2_total_gross.currency;
        let gross = wire_money(e.ks2_total_gross, cur)?;
        let vat = wire_money(e.ks2_vat, cur)?;
        let ret = wire_money(e.retainage_guarantee, cur)?;
        if gross.minor <= 0
            || vat.minor < 0
            || vat.minor > gross.minor
            || ret.minor < 0
            || ret.minor > gross.minor
        {
            return Err(invalid("invalid KS package amounts"));
        }
        if ret.minor > 0 && e.retainage_release_date.is_none() {
            return Err(invalid("retainageReleaseDate required"));
        }
        let accepted = gross.checked_sub(vat).map_err(invalid)?;
        if let Some(c) = e.claimed_net
            && wire_money(c, cur)?.minor < accepted.minor
        {
            return Err(invalid("claimedNet < accepted net"));
        }
        if let Some(f) = e.gen_contractor_fee_netted {
            let _ = wire_money(f, cur)?;
        }
        Ok(e)
    }

    /// Returns accepted net work volume (`ks2_total_gross - ks2_vat`).
    pub fn accepted_net(&self) -> Result<Money, ProblemDetails> {
        let c = self.ks2_total_gross.currency;
        wire_money(self.ks2_total_gross, c)?
            .checked_sub(wire_money(self.ks2_vat, c)?)
            .map_err(invalid)
    }

    /// Returns claimed net volume (defaults to [`Self::accepted_net`]).
    pub fn claimed_net_money(&self) -> Result<Money, ProblemDetails> {
        match self.claimed_net {
            Some(w) => wire_money(w, self.ks2_total_gross.currency),
            None => self.accepted_net(),
        }
    }
}

/// Signed wire envelope `construction.materials.m15_reported.v1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct M15ReportEnvelope {
    /// Must equal [`M15_REPORT_SCHEMA`].
    pub schema: String,
    /// External contract UUIDv7.
    pub contract_uuid: String,
    /// Counterparty role.
    pub role: ConstructionRoleWire,
    /// Tolling operation kind.
    pub operation: M15OperationWire,
    /// Reporting date.
    pub reported_on: BusinessDate,
    /// SHA-256 digest of the estimate package (`smeta421Digest`).
    pub smeta421_digest: String,
    /// Material nomenclature code.
    pub item_code: String,
    /// Positive warehouse quantity (`10^6` scale, decimal string on wire).
    pub qty_micro: QtyMicro,
    /// Monetary amount (`minor` decimal string).
    pub amount: WireMoney,
    /// Primary M-15 or usage report document reference.
    pub m15_doc_ref: String,
}

impl M15ReportEnvelope {
    /// Decodes strictly via [`scan_json_strict`] and validates identity, digest, quantity, and amount.
    pub fn parse(bytes: &[u8]) -> Result<Self, ProblemDetails> {
        scan_json_strict(bytes).map_err(invalid)?;
        let e: Self = serde_json::from_slice(bytes).map_err(invalid)?;
        uuid_v7(&e.contract_uuid).map_err(invalid)?;
        sha256_hex("smeta421Digest", &e.smeta421_digest)?;
        let money = wire_money(e.amount, e.amount.currency)?;
        if e.schema != M15_REPORT_SCHEMA
            || e.qty_micro.0 <= 0
            || money.minor <= 0
            || e.item_code.trim().is_empty()
            || e.m15_doc_ref.trim().is_empty()
        {
            return Err(invalid("invalid M-15 report envelope"));
        }
        Ok(e)
    }
}
