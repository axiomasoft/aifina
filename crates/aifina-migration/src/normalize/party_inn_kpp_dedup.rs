//! Preflight and privacy-preserving normalization before account mapping.
use std::collections::BTreeMap;

use aifina_core::{
    BusinessDate, Money, MoneyError, PartyId, PrefixedUlid, QtyMicro, RationalRate, RoundingMode,
    scan_json_strict,
};
use aifina_ledger::domain::coa::{AccountClass, BRIDGE_ACCOUNT_CODE, LegSide};
use aifina_org::pii_vault::canonicalize_inn_fl_12;
use serde::Deserialize;
use thiserror::Error;

use crate::ingest::{
    DonorTopology, MigrationSourceAdapter, NormalizedImport, OperationalFirstSynthesizer,
    OperationalPosition,
};
use aifina_xml_xsd::XmlXsdError;

/// Archive metadata retained after inspecting the extractor's profile.json.
pub struct DonorProfile {
    transition_date: BusinessDate,
    topology: DonorTopology,
}

/// The donor projection could not be normalized safely.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum NormalizeError {
    /// Profile date, safety flag or JSON is invalid.
    #[error("invalid migration profile")]
    Profile,
    /// Party tax identity needs manual resolution.
    #[error("invalid ru.inn/ru.kpp")]
    Identity,
    /// Contradictory balance or unpostable account.
    #[error("invalid opening balance")]
    Balance,
}

impl DonorProfile {
    /// Cutoff verified against the requested migration.
    pub fn cutoff(&self) -> BusinessDate {
        self.transition_date
    }

    /// Verified accounting topology.
    pub fn topology(&self) -> DonorTopology {
        self.topology
    }

    /// Parse only operational metadata. The organization's passport stays in custody.
    pub fn preflight(bytes: &[u8], cutoff: BusinessDate) -> Result<Self, NormalizeError> {
        #[derive(Deserialize)]
        struct ProfileFields {
            transition_date: BusinessDate,
            #[serde(rename = "ТопологияДонора", alias = "donor_topology")]
            topology: DonorTopology,
            #[serde(rename = "БезопасныйРежимАктивен", alias = "safe_mode")]
            safe_mode: bool,
        }
        scan_json_strict(bytes).map_err(|_| NormalizeError::Profile)?;
        let profile: ProfileFields =
            serde_json::from_slice(bytes).map_err(|_| NormalizeError::Profile)?;
        if profile.transition_date != cutoff || !profile.safe_mode {
            return Err(NormalizeError::Profile);
        }
        Ok(Self {
            transition_date: cutoff,
            topology: profile.topology,
        })
    }

    /// Keep private archive routes separate and synthesize missing accounting data only for operational donors.
    pub fn normalize(
        &self,
        source: &impl MigrationSourceAdapter,
        org: &PrefixedUlid,
        positions: &[OperationalPosition],
    ) -> Result<NormalizedImport, XmlXsdError> {
        let mut import = source.normalize(org)?;
        if &import.org_id != org || import.topology != self.topology {
            return Err(XmlXsdError::AfmigContainerInvalid(
                "profile scope mismatch".into(),
            ));
        }
        if self.topology == DonorTopology::OperationalOnly && import.osv.is_empty() {
            import.osv = OperationalFirstSynthesizer::synthesize(self.topology, positions)?;
        } else if !positions.is_empty() {
            return Err(XmlXsdError::AfmigContainerInvalid(
                "unexpected operational positions".into(),
            ));
        }
        Ok(import)
    }
}

/// One private donor record. No identifier or free text from this record is serialized.
pub struct DonorParty<'a> {
    /// ru.inn external identifier.
    pub inn: &'a str,
    /// ru.kpp branch identifier for legal entities.
    pub kpp: Option<&'a str>,
    /// Proposed party identity, allocated by the caller.
    pub party_id: PartyId,
}

// Caller has checked for ten ASCII digits. The final digit is the legal entity checksum.
fn valid_legal_inn(inn: &str) -> bool {
    let sum: u32 = inn
        .bytes()
        .zip([2, 4, 10, 3, 5, 9, 4, 6, 8])
        .map(|(c, w)| u32::from(c - b'0') * w)
        .sum();
    sum % 11 % 10 == u32::from(inn.as_bytes()[9] - b'0')
}

/// Resolve duplicate identities in one organization's import. Returned staging references have input order.
pub fn deduplicate_parties(parties: &[DonorParty<'_>]) -> Result<Vec<PartyId>, NormalizeError> {
    let mut identities = BTreeMap::new();
    parties
        .iter()
        .map(|party| {
            let inn = party.inn.trim();
            let kpp = party.kpp.unwrap_or_default().trim();
            if !inn.bytes().all(|c| c.is_ascii_digit()) {
                return Err(NormalizeError::Identity);
            }
            match inn.len() {
                10 if valid_legal_inn(inn)
                    && kpp.len() == 9
                    && kpp.bytes().enumerate().all(|(i, c)| {
                        c.is_ascii_digit() || ((4..6).contains(&i) && c.is_ascii_uppercase())
                    }) => {}
                12 if kpp.is_empty() && canonicalize_inn_fl_12(inn).is_ok() => {}
                _ => return Err(NormalizeError::Identity),
            }
            Ok((*identities.entry((inn, kpp)).or_insert(&party.party_id)).clone())
        })
        .collect()
}

/// Historical inclusive VAT fractions carried forward without applying current rates.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArchiveVat {
    /// 18/118.
    Eighteen,
    /// 20/120.
    Twenty,
}

impl ArchiveVat {
    /// Preserve the source fraction and the caller's explicit rounding rule.
    pub fn rule(self, rounding: RoundingMode) -> Result<(RationalRate, RoundingMode), MoneyError> {
        let num = match self {
            Self::Eighteen => 18,
            Self::Twenty => 20,
        };
        Ok((RationalRate::new(num, 100 + num)?, rounding))
    }
}

/// Source-side opening balance. Signed values are normalized onto the correct journal side.
pub struct DonorBalance<'a> {
    /// Source chart code.
    pub code: &'a str,
    /// Account may carry actual balances.
    pub is_postable: bool,
    /// Balance or off-balance partition.
    pub class: AccountClass,
    /// Original balance side.
    pub side: LegSide,
    /// Original transaction-currency value.
    pub amount: Money,
    /// Historical functional-currency carrying amount.
    pub base_amount: Money,
    /// Optional warehouse-precision quantity.
    pub qty: Option<QtyMicro>,
    /// Inclusive rate from archived VAT evidence with the applicable rounding rule.
    pub archive_vat: Option<(ArchiveVat, RoundingMode)>,
    /// Tax accounting attribute from donor metadata.
    pub is_tax_tracked_nu: bool,
}

/// Normalized balance with only typed accounting values.
#[derive(Debug)]
pub struct OpeningBalance<'a> {
    /// Effective chart code, including the renamed legacy account.
    pub source_code: &'a str,
    /// Bridge to use when posting the opening.
    pub(crate) bridge: &'static str,
    /// Debit or credit after sign normalization.
    pub side: LegSide,
    /// Original currency and magnitude.
    pub amount: Money,
    /// Historical functional-currency magnitude.
    pub base_amount: Money,
    /// Original stock quantity including residual zero-quantity lots.
    pub qty: Option<QtyMicro>,
    /// Historical inclusive VAT rule.
    pub archive_vat: Option<(RationalRate, RoundingMode)>,
    /// Explicit source tax tracking flag.
    pub is_tax_tracked_nu: bool,
    /// Reviewable dirty-lot exception.
    pub anomaly: Option<&'static str>,
}

impl<'a> DonorBalance<'a> {
    /// Validate signed tax, permanent and temporary amounts before taking magnitudes.
    /// Deferred balances have their own snapshot and never participate in this identity.
    pub fn normalize_with_tax(
        self,
        components: Option<[Money; 3]>,
    ) -> Result<OpeningBalance<'a>, NormalizeError> {
        let major = self.code.trim().split('.').next().unwrap_or_default();
        if self.is_tax_tracked_nu && !matches!(major, "68" | "69" | "99" | "09" | "77" | "19") {
            let parts = components.ok_or(NormalizeError::Balance)?;
            let sum = parts.into_iter().try_fold(0_i128, |total, m| {
                if m.currency != self.base_amount.currency {
                    return Err(NormalizeError::Balance);
                }
                total
                    .checked_add(i128::from(m.minor))
                    .ok_or(NormalizeError::Balance)
            })?;
            if sum != i128::from(self.base_amount.minor) {
                return Err(NormalizeError::Balance);
            }
        }
        self.normalize()
    }

    /// Normalize signed sides, donor 000, off-balance accounts and stranded stock value.
    pub fn normalize(self) -> Result<OpeningBalance<'a>, NormalizeError> {
        if !self.is_postable
            || self.code.trim().is_empty()
            || (self.amount.minor != 0
                && self.base_amount.minor != 0
                && self.amount.minor.signum() != self.base_amount.minor.signum())
            || (self.amount.currency == self.base_amount.currency
                && self.amount != self.base_amount)
        {
            return Err(NormalizeError::Balance);
        }
        let magnitude = |m: Money| {
            m.minor
                .checked_abs()
                .and_then(|n| Money::new(n, m.currency).ok())
                .ok_or(NormalizeError::Balance)
        };
        let side = match (
            self.side,
            self.base_amount.minor < 0 || self.amount.minor < 0,
        ) {
            (LegSide::Credit, true) => LegSide::Debit,
            (LegSide::Debit, true) => LegSide::Credit,
            (side, _) => side,
        };
        Ok(OpeningBalance {
            source_code: if matches!(self.code.trim(), "00" | "000") {
                "000.LEGACY_1C"
            } else {
                self.code.trim()
            },
            bridge: if self.class == AccountClass::OffBalance {
                BRIDGE_ACCOUNT_CODE
            } else {
                "000.BAL"
            },
            amount: magnitude(self.amount)?,
            base_amount: magnitude(self.base_amount)?,
            side,
            qty: self.qty,
            is_tax_tracked_nu: self.is_tax_tracked_nu,
            archive_vat: self
                .archive_vat
                .map(|(rate, mode)| rate.rule(mode))
                .transpose()
                .map_err(|_| NormalizeError::Balance)?,
            anomaly: match self.qty {
                Some(QtyMicro(0)) if self.base_amount.minor != 0 => Some("zero_qty_residual_lot"),
                Some(QtyMicro(q)) if q < 0 => Some("inv_short_position"),
                _ if self.base_amount.minor < 0 => Some("OPENING_NEGATIVE_ALLOWED_ONCE"),
                _ => None,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::CurrencyCode;

    #[test]
    fn legacy_and_off_balance_openings_keep_the_original_partition()
    -> Result<(), Box<dyn std::error::Error>> {
        let amount = Money::new(-100, CurrencyCode::RUB)?;
        let balance = |code, class| {
            DonorBalance {
                code,
                class,
                amount,
                base_amount: amount,
                is_postable: true,
                side: LegSide::Credit,
                qty: None,
                is_tax_tracked_nu: false,
                archive_vat: None,
            }
            .normalize()
        };
        let legacy = balance("000", AccountClass::Balance)?;
        assert_eq!(
            (
                legacy.source_code,
                legacy.side,
                legacy.base_amount.minor,
                legacy.bridge
            ),
            ("000.LEGACY_1C", LegSide::Debit, 100, "000.BAL")
        );
        let memo = balance("001", AccountClass::OffBalance)?;
        assert_eq!(
            (memo.source_code, memo.bridge, memo.is_tax_tracked_nu),
            ("001", "000.OB", false)
        );
        Ok(())
    }
}
