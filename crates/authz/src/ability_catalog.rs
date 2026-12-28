//! Canonical `authz_ability` catalog (`Access 01 §1–3`), re-exporting core types from
//! [`erp_sdk_authz::ability`] alongside AiFina's 88-ability catalog and 9-key `ai_forbidden` lock.

pub use erp_sdk_authz::ability::{AbilitySpec, SensitivityLevel, WriteTier};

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

const fn concat_catalog() -> [AbilitySpec; 88] {
    let a = crate::ability_catalog_part_a::ABILITIES_PART_A;
    let b = crate::ability_catalog_part_b::ABILITIES_PART_B;
    [
        a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12], a[13],
        a[14], a[15], a[16], a[17], a[18], a[19], a[20], a[21], a[22], a[23], a[24], a[25], a[26],
        a[27], a[28], a[29], a[30], a[31], a[32], a[33], a[34], a[35], a[36], a[37], a[38], a[39],
        a[40], a[41], a[42], b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10],
        b[11], b[12], b[13], b[14], b[15], b[16], b[17], b[18], b[19], b[20], b[21], b[22], b[23],
        b[24], b[25], b[26], b[27], b[28], b[29], b[30], b[31], b[32], b[33], b[34], b[35], b[36],
        b[37], b[38], b[39], b[40], b[41], b[42], b[43], b[44],
    ]
}

const CATALOG_ARRAY: [AbilitySpec; 88] = concat_catalog();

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
