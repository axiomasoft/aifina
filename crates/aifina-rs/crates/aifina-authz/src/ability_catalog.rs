//! Canonical `authz_ability` catalog (`Access 01 §1–3`), risk tiers, sensitivity classes,
//! and the immutable 9-key `ai_forbidden = true` lock list.

use serde::{Deserialize, Serialize};

/// Canonical 9 privilege keys with `ai_forbidden = true` (`Access 01 §3`).
///
/// Direct `ActorKind::Ai` and `delegated_by_ai == true` sessions are barred at PDP prepare,
/// TX2 commit, and `rmcp` `tools/list` / registration.
pub const AI_FORBIDDEN_KEYS: [&str; 9] = [
    "bank.payment.sign_send",
    "bank.draft.push_signed",
    "bank.draft.push_unsigned",
    "tax.declaration.sign_submit",
    "edo.document.sign_ukep",
    "ledger.period.hard_seal",
    "pii.subject.shred",
    "authz.role.grant",
    "lic.envelope.override",
];

/// Mutation risk tier (`write_tier 0..=3`, `Access 01 §1.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WriteTier {
    /// `0` (`tier_0_read`): read-only, calculations without mutations, `explain`.
    Tier0Read = 0,
    /// `1` (`tier_1_draft`): reversible drafts and staging without GL posting.
    Tier1Draft = 1,
    /// `2` (`tier_2_commit`): GL/subledger posting, master-data mutations.
    Tier2Commit = 2,
    /// `3` (`tier_3_critical`): irreversible external effects, signatures, seals, shredding.
    Tier3Critical = 3,
}

impl WriteTier {
    /// Canonical storage `risk_class` string (`Access 01 §1.1`).
    #[must_use]
    pub const fn as_risk_class(self) -> &'static str {
        match self {
            Self::Tier0Read => "tier_0_read",
            Self::Tier1Draft => "tier_1_draft",
            Self::Tier2Commit => "tier_2_commit",
            Self::Tier3Critical => "tier_3_critical",
        }
    }
}

/// Sensitivity classification of an ability (`Access 01 §1.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensitivityLevel {
    /// Non-sensitive public metadata.
    Public,
    /// Internal tenant operational metadata.
    Internal,
    /// Commercial accounting / banking / tax data.
    Commercial,
    /// Sensitive cash-flow / P&L article (`ref_article.is_sensitive`).
    SensitiveArticle,
    /// Personal data (`pii_vault_*`, requires `authz_read_audit`).
    PiiSubject,
    /// Individual / executive payroll (`pay_*`, requires `authz_read_audit`).
    ExecutivePayroll,
}

impl SensitivityLevel {
    /// Whether reads under this sensitivity unconditionally trigger `AuditReadObligation` (`Δ1`).
    #[must_use]
    pub const fn requires_audit_read(self) -> bool {
        matches!(self, Self::PiiSubject | Self::ExecutivePayroll)
    }

    /// Canonical storage string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Internal => "internal",
            Self::Commercial => "commercial",
            Self::SensitiveArticle => "sensitive_article",
            Self::PiiSubject => "pii_subject",
            Self::ExecutivePayroll => "executive_payroll",
        }
    }
}

/// Static specification of a seeded `authz_ability` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AbilitySpec {
    /// Dense bit index (`0..128`) used for O(1) bitmask PDP checks.
    pub bit_index: u8,
    /// Hierarchical ability key (`domain.resource[.sub].verb`).
    pub key: &'static str,
    /// Target resource type (`core_organization`, `fin_journal_entry`, ...).
    pub resource_type: &'static str,
    /// Mutation tier (`0..=3`).
    pub write_tier: WriteTier,
    /// Data sensitivity level.
    pub sensitivity: SensitivityLevel,
    /// Hard AI execution prohibition (`true` for the 9 canonical critical actions).
    pub ai_forbidden: bool,
    /// Whether `ConfirmObligation { step_up_mfa: true }` (`HumanActorProof`) is required.
    pub requires_mfa: bool,
    /// Whether an ABAC amount limit (`amount_minor <= limit` or `'unlimited'`) is mandatory.
    pub amount_limit_required: bool,
}

/// Compact 128-bit bitset of abilities for sub-microsecond PDP evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct AbilityBitMask(pub u128);

impl AbilityBitMask {
    /// Empty mask.
    pub const EMPTY: Self = Self(0);

    /// Inserts `bit_index` into the mask.
    #[must_use]
    pub const fn with_bit(self, bit_index: u8) -> Self {
        if bit_index >= 128 {
            return self;
        }
        Self(self.0 | (1u128 << bit_index))
    }

    /// Returns `true` iff `bit_index` is set.
    #[must_use]
    pub const fn contains_bit(self, bit_index: u8) -> bool {
        if bit_index >= 128 {
            return false;
        }
        (self.0 & (1u128 << bit_index)) != 0
    }

    /// Bitwise intersection (`user_abilities ∩ persona_mask`).
    #[must_use]
    pub const fn intersect(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    /// Bitwise union (`∪ abilities(roles)`).
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Clears all 9 `ai_forbidden` bits for `ActorKind::Ai` / `delegated_by_ai`.
    #[must_use]
    pub const fn without_ai_forbidden(self) -> Self {
        Self(self.0 & !AI_FORBIDDEN_BITMASK.0)
    }

    /// Builds a mask from ability keys, ignoring unknown keys.
    #[must_use]
    pub fn from_keys(keys: &[&str]) -> Self {
        let mut mask = Self::EMPTY;
        for key in keys {
            if let Some(spec) = lookup_ability(key) {
                mask = mask.with_bit(spec.bit_index);
            }
        }
        mask
    }

    /// Returns canonical sorted ability keys set in this mask.
    #[must_use]
    pub fn to_sorted_keys(self) -> Vec<&'static str> {
        let mut keys: Vec<&'static str> = ABILITY_CATALOG
            .iter()
            .filter(|a| self.contains_bit(a.bit_index))
            .map(|a| a.key)
            .collect();
        keys.sort_unstable();
        keys
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) const fn ab(
    bit_index: u8,
    key: &'static str,
    resource_type: &'static str,
    write_tier: WriteTier,
    sensitivity: SensitivityLevel,
    ai_forbidden: bool,
    requires_mfa: bool,
    amount_limit_required: bool,
) -> AbilitySpec {
    AbilitySpec {
        bit_index,
        key,
        resource_type,
        write_tier,
        sensitivity,
        ai_forbidden,
        requires_mfa,
        amount_limit_required,
    }
}

const fn concat_catalog() -> [AbilitySpec; 87] {
    let a = crate::ability_catalog_part_a::ABILITIES_PART_A;
    let b = crate::ability_catalog_part_b::ABILITIES_PART_B;
    [
        a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12], a[13],
        a[14], a[15], a[16], a[17], a[18], a[19], a[20], a[21], a[22], a[23], a[24], a[25], a[26],
        a[27], a[28], a[29], a[30], a[31], a[32], a[33], a[34], a[35], a[36], a[37], a[38], a[39],
        a[40], a[41], a[42], b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10],
        b[11], b[12], b[13], b[14], b[15], b[16], b[17], b[18], b[19], b[20], b[21], b[22], b[23],
        b[24], b[25], b[26], b[27], b[28], b[29], b[30], b[31], b[32], b[33], b[34], b[35], b[36],
        b[37], b[38], b[39], b[40], b[41], b[42], b[43],
    ]
}

const CATALOG_ARRAY: [AbilitySpec; 87] = concat_catalog();

/// Complete deterministic seed of all canonical `authz_ability` entries (`Access 01 §2.1–2.6`).
pub const ABILITY_CATALOG: &[AbilitySpec] = &CATALOG_ARRAY;

/// Precomputed bitmask of the 9 `ai_forbidden` abilities.
pub const AI_FORBIDDEN_BITMASK: AbilityBitMask = AbilityBitMask(
    (1u128 << 13) // authz.role.grant
        | (1u128 << 16) // pii.subject.shred
        | (1u128 << 18) // lic.envelope.override
        | (1u128 << 27) // ledger.period.hard_seal
        | (1u128 << 38) // edo.document.sign_ukep
        | (1u128 << 43) // bank.draft.push_unsigned
        | (1u128 << 44) // bank.draft.push_signed
        | (1u128 << 45) // bank.payment.sign_send
        | (1u128 << 53), // tax.declaration.sign_submit
);

/// Looks up an ability specification by canonical key.
#[must_use]
pub fn lookup_ability(key: &str) -> Option<&'static AbilitySpec> {
    ABILITY_CATALOG.iter().find(|spec| spec.key == key)
}

/// Returns `true` iff `key` is one of the 9 `ai_forbidden = true` keys.
#[must_use]
pub fn is_ai_forbidden_key(key: &str) -> bool {
    AI_FORBIDDEN_KEYS.contains(&key)
}
