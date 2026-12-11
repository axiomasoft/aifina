//! Multi-country party identifiers (`is_group_shared`), temporal tax group memberships,
//! and polymorphic bank account schemes (`RU_BIK_ACC`, `IBAN_ISO13616`, `SWIFT_CORR`).

use aifina_core::{BusinessDate, CurrencyCode, PartyId, PrefixedUlid, ProblemDetails};
use serde::{Deserialize, Serialize};

use super::contracts::IdentifierSchemeConfig;
use super::invalid;

/// Multi-country party identifier (`party_identifiers`) supporting shared group TRNs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PartyIdentifier {
    /// Stable identifier record key.
    pub id: PrefixedUlid,
    /// Owning business partner or legal entity.
    pub party_id: PartyId,
    /// Registered scheme key (e.g. `"TIN"`, `"TRN"`, `"INN"`, `"BIN"`, `"UNP"`, `"PEPPOL_ID"`).
    pub scheme: String,
    /// Public identifier value, or `sub_...` vault reference for personal/vault-only schemes.
    pub value: String,
    /// When `true`, multiple legal entities may hold the same `(scheme, value)` simultaneously
    /// (e.g. VAT Tax Group sharing 1 TRN across N legal entities).
    #[serde(default)]
    pub is_group_shared: bool,
    /// Inclusive validity start date.
    pub valid_from: BusinessDate,
    /// Optional exclusive validity end date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<BusinessDate>,
}

impl PartyIdentifier {
    /// Validates scheme registration, interval ordering, and zero-PII ledger rules.
    pub fn validate(
        &self,
        is_person: bool,
        schemes: &IdentifierSchemeConfig<'_>,
    ) -> Result<(), ProblemDetails> {
        if self.scheme.trim().is_empty()
            || self.value.trim().is_empty()
            || self.valid_to.is_some_and(|end| end <= self.valid_from)
            || !schemes.allowed_schemes.contains(&self.scheme.as_str())
        {
            return Err(invalid(
                "invalid party identifier scheme, value, or interval",
            ));
        }
        if is_person && self.is_group_shared {
            return Err(invalid("personal identifier cannot be group-shared"));
        }
        if (is_person || schemes.vault_only_schemes.contains(&self.scheme.as_str()))
            && PrefixedUlid::parse_with_prefix("sub", &self.value).is_err()
        {
            return Err(invalid("INV-PII-ZERO-LEDGER"));
        }
        Ok(())
    }
}

/// Legal entity role inside a statutory tax group (`tax_group_memberships`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TaxGroupRole {
    /// Representative member filing on behalf of the tax group.
    Representative,
    /// Standard participating group member.
    Member,
}

impl TaxGroupRole {
    /// Canonical SQL enum string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Representative => "REPRESENTATIVE",
            Self::Member => "MEMBER",
        }
    }
}

/// Temporal membership of a legal entity in a shared VAT / corporate tax group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TaxGroupMembership {
    /// Stable membership key.
    pub id: PrefixedUlid,
    /// Two-letter uppercase ISO 3166-1 alpha-2 jurisdiction code.
    pub jurisdiction_code: String,
    /// Shared tax group registration number (e.g. VAT Group TRN).
    pub tax_group_trn: String,
    /// Participating member party identifier.
    pub member_party_id: PartyId,
    /// Role in the tax group.
    pub role: TaxGroupRole,
    /// Inclusive membership start date.
    pub valid_from: BusinessDate,
    /// Optional exclusive membership end date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<BusinessDate>,
}

impl TaxGroupMembership {
    /// Validates jurisdiction code, non-empty group TRN, and half-open validity interval.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        let iso_ok = self.jurisdiction_code.len() == 2
            && self
                .jurisdiction_code
                .bytes()
                .all(|b| b.is_ascii_uppercase());
        if !iso_ok
            || self.tax_group_trn.trim().is_empty()
            || self.valid_to.is_some_and(|end| end <= self.valid_from)
        {
            return Err(invalid("invalid tax group membership"));
        }
        Ok(())
    }
}

/// Validates that no two memberships for the same `(jurisdiction_code, member_party_id)` overlap
/// in `[valid_from, valid_to)`.
pub fn validate_non_overlapping_memberships(
    memberships: &[TaxGroupMembership],
) -> Result<(), ProblemDetails> {
    for item in memberships {
        item.validate()?;
    }
    for (idx, left) in memberships.iter().enumerate() {
        for right in &memberships[idx + 1..] {
            if left.jurisdiction_code == right.jurisdiction_code
                && left.member_party_id == right.member_party_id
            {
                let overlaps = left.valid_to.is_none_or(|lt| right.valid_from < lt)
                    && right.valid_to.is_none_or(|rt| left.valid_from < rt);
                if overlaps {
                    return Err(invalid(
                        "overlapping tax group membership interval for party",
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Polymorphic international bank account scheme (`MP-2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BankAccountScheme {
    /// 9-digit national bank routing code (BIK) + 20-digit settlement account.
    RuBikAcc,
    /// ISO 13616 IBAN (15..=34 uppercase alphanumeric chars with MOD-97-10 checksum).
    IbanIso13616,
    /// ISO 9362 SWIFT/BIC (8 or 11 chars) + account number + optional intermediary BIC.
    SwiftCorr,
}

impl BankAccountScheme {
    /// Canonical SQL enum string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RuBikAcc => "RU_BIK_ACC",
            Self::IbanIso13616 => "IBAN_ISO13616",
            Self::SwiftCorr => "SWIFT_CORR",
        }
    }
}

/// Polymorphic validated bank account reference (`RU_BIK_ACC`, `IBAN_ISO13616`, `SWIFT_CORR`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "scheme", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BankAccountRef {
    /// Domestic BIK + 20-digit settlement account (+ optional 20-digit correspondent account).
    RuBikAcc {
        /// 9 ASCII digits.
        bik: String,
        /// 20 ASCII digits.
        account: String,
        /// Optional 20-digit correspondent account.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        correspondent_account: Option<String>,
        /// ISO 4217 account currency.
        currency: CurrencyCode,
    },
    /// ISO 13616 IBAN account (e.g. AE 23-char, KZ 20-char IIK, BY 28-char, EU IBAN).
    IbanIso13616 {
        /// Uppercase space-free IBAN (`15..=34` alphanumeric chars passing MOD-97-10).
        iban: String,
        /// Optional domestic routing / BIC code accompanying the IBAN.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bank_routing_code: Option<String>,
        /// ISO 4217 account currency.
        currency: CurrencyCode,
    },
    /// Cross-border SWIFT/BIC + account number + optional correspondent/intermediary BIC.
    SwiftCorr {
        /// 8- or 11-character ISO 9362 BIC/SWIFT code.
        bic_swift: String,
        /// Account number or beneficiary reference (`1..=34` ASCII alphanumeric/hyphen chars).
        account: String,
        /// Optional intermediary / correspondent bank BIC (8 or 11 chars).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        correspondent_bic: Option<String>,
        /// ISO 4217 account currency.
        currency: CurrencyCode,
    },
}

impl BankAccountRef {
    /// Returns the polymorphic [`BankAccountScheme`] discriminator.
    #[must_use]
    pub const fn scheme(&self) -> BankAccountScheme {
        match self {
            Self::RuBikAcc { .. } => BankAccountScheme::RuBikAcc,
            Self::IbanIso13616 { .. } => BankAccountScheme::IbanIso13616,
            Self::SwiftCorr { .. } => BankAccountScheme::SwiftCorr,
        }
    }

    /// Validates scheme-specific format and checksum invariants (zero floats, zero country hardcoding).
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        match self {
            Self::RuBikAcc {
                bik,
                account,
                correspondent_account,
                ..
            } => {
                let bik_ok = bik.len() == 9 && bik.bytes().all(|b| b.is_ascii_digit());
                let acc_ok = account.len() == 20 && account.bytes().all(|b| b.is_ascii_digit());
                let corr_ok = correspondent_account
                    .as_deref()
                    .is_none_or(|c| c.len() == 20 && c.bytes().all(|b| b.is_ascii_digit()));
                if !(bik_ok && acc_ok && corr_ok) {
                    return Err(invalid("invalid RU_BIK_ACC bank account reference"));
                }
            }
            Self::IbanIso13616 {
                iban,
                bank_routing_code,
                ..
            } => {
                if !is_valid_iban_iso13616(iban) {
                    return Err(invalid("invalid IBAN_ISO13616 format or MOD-97 checksum"));
                }
                if bank_routing_code
                    .as_deref()
                    .is_some_and(|code| code.trim().is_empty() || code.len() > 32)
                {
                    return Err(invalid("invalid bank_routing_code"));
                }
            }
            Self::SwiftCorr {
                bic_swift,
                account,
                correspondent_bic,
                ..
            } => {
                let acc_ok = !account.is_empty()
                    && account.len() <= 34
                    && account
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-');
                let corr_ok = correspondent_bic.as_deref().is_none_or(is_valid_swift_bic);
                if !(is_valid_swift_bic(bic_swift) && acc_ok && corr_ok) {
                    return Err(invalid("invalid SWIFT_CORR bank account reference"));
                }
            }
        }
        Ok(())
    }
}

/// Validates ISO 13616 IBAN syntax (15..=34 uppercase chars, 2-letter country + 2 check digits)
/// and ISO 7064 MOD-97-10 remainder (`== 1`) using pure integer arithmetic.
#[must_use]
pub fn is_valid_iban_iso13616(iban: &str) -> bool {
    let bytes = iban.as_bytes();
    if !(15..=34).contains(&bytes.len()) {
        return false;
    }
    if !(bytes[0].is_ascii_uppercase()
        && bytes[1].is_ascii_uppercase()
        && bytes[2].is_ascii_digit()
        && bytes[3].is_ascii_digit())
    {
        return false;
    }
    if !bytes[4..]
        .iter()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    {
        return false;
    }
    let mut rem: u32 = 0;
    for &b in bytes[4..].iter().chain(&bytes[..4]) {
        if b.is_ascii_digit() {
            rem = (rem * 10 + u32::from(b - b'0')) % 97;
        } else {
            let val = u32::from(b - b'A') + 10;
            rem = (rem * 100 + val) % 97;
        }
    }
    rem == 1
}

/// Validates an ISO 9362 SWIFT/BIC identifier (8 or 11 uppercase ASCII chars).
#[must_use]
pub fn is_valid_swift_bic(bic: &str) -> bool {
    let bytes = bic.as_bytes();
    if bytes.len() != 8 && bytes.len() != 11 {
        return false;
    }
    bytes[..6].iter().all(u8::is_ascii_uppercase)
        && bytes[6..]
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_shared_tax_group_identifiers_and_memberships() -> Result<(), ProblemDetails> {
        let schemes = IdentifierSchemeConfig {
            allowed_schemes: &["TIN", "TRN", "INN", "BIN", "UNP"],
            vault_only_schemes: &["PASSPORT"],
        };
        let p1 = PartyId::generate();
        let p2 = PartyId::generate();
        let d1 = BusinessDate::parse("2026-01-01").map_err(|_| invalid("date"))?;
        let d2 = BusinessDate::parse("2026-07-01").map_err(|_| invalid("date"))?;

        let shared_trn = PartyIdentifier {
            id: PrefixedUlid::generate("pid").map_err(|_| invalid("id"))?,
            party_id: p1.clone(),
            scheme: "TRN".to_owned(),
            value: "100123456789003".to_owned(),
            is_group_shared: true,
            valid_from: d1,
            valid_to: None,
        };
        shared_trn.validate(false, &schemes)?;
        assert!(shared_trn.validate(true, &schemes).is_err());

        let m1 = TaxGroupMembership {
            id: PrefixedUlid::generate("tgm").map_err(|_| invalid("id"))?,
            jurisdiction_code: "AE".to_owned(),
            tax_group_trn: "100123456789003".to_owned(),
            member_party_id: p1.clone(),
            role: TaxGroupRole::Representative,
            valid_from: d1,
            valid_to: Some(d2),
        };
        let m2 = TaxGroupMembership {
            id: PrefixedUlid::generate("tgm").map_err(|_| invalid("id"))?,
            jurisdiction_code: "AE".to_owned(),
            tax_group_trn: "100123456789003".to_owned(),
            member_party_id: p2,
            role: TaxGroupRole::Member,
            valid_from: d1,
            valid_to: None,
        };
        let m1_next = TaxGroupMembership {
            id: PrefixedUlid::generate("tgm").map_err(|_| invalid("id"))?,
            jurisdiction_code: "AE".to_owned(),
            tax_group_trn: "100123456789003".to_owned(),
            member_party_id: p1.clone(),
            role: TaxGroupRole::Member,
            valid_from: d2,
            valid_to: None,
        };
        validate_non_overlapping_memberships(&[m1.clone(), m2, m1_next])?;

        let m1_overlap = TaxGroupMembership {
            id: PrefixedUlid::generate("tgm").map_err(|_| invalid("id"))?,
            jurisdiction_code: "AE".to_owned(),
            tax_group_trn: "100123456789003".to_owned(),
            member_party_id: p1,
            role: TaxGroupRole::Member,
            valid_from: d1,
            valid_to: None,
        };
        assert!(validate_non_overlapping_memberships(&[m1, m1_overlap]).is_err());
        Ok(())
    }

    #[test]
    fn validates_polymorphic_bank_account_schemes() -> Result<(), ProblemDetails> {
        let ru = BankAccountRef::RuBikAcc {
            bik: "044525225".to_owned(),
            account: "40702810900000001234".to_owned(),
            correspondent_account: Some("30101810400000000225".to_owned()),
            currency: CurrencyCode::RUB,
        };
        ru.validate()?;
        assert_eq!(ru.scheme(), BankAccountScheme::RuBikAcc);

        let ae_iban = BankAccountRef::IbanIso13616 {
            iban: "AE070331234567890123456".to_owned(),
            bank_routing_code: None,
            currency: CurrencyCode::parse("AED").map_err(|_| invalid("ccy"))?,
        };
        ae_iban.validate()?;
        assert_eq!(ae_iban.scheme(), BankAccountScheme::IbanIso13616);

        let kz_iban = BankAccountRef::IbanIso13616 {
            iban: "KZ86125KZT5004100100".to_owned(),
            bank_routing_code: Some("NBRKKZKX".to_owned()),
            currency: CurrencyCode::parse("KZT").map_err(|_| invalid("ccy"))?,
        };
        kz_iban.validate()?;

        let bad_iban = BankAccountRef::IbanIso13616 {
            iban: "AE000331234567890123456".to_owned(),
            bank_routing_code: None,
            currency: CurrencyCode::USD,
        };
        assert!(bad_iban.validate().is_err());

        let swift = BankAccountRef::SwiftCorr {
            bic_swift: "EBILAEADXXX".to_owned(),
            account: "1012345678901".to_owned(),
            correspondent_bic: Some("CHASUS33".to_owned()),
            currency: CurrencyCode::USD,
        };
        swift.validate()?;
        assert_eq!(swift.scheme(), BankAccountScheme::SwiftCorr);
        Ok(())
    }
}
