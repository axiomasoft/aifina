//! `3-of-5` tolerant hardware quorum (`os_machine_id`, `smbios_uuid`, `cpu_topology`,
//! `boot_volume_uuid`, `primary_nic_pcie`) and `3-of-5` Shamir secret sharing over `GF(2^256 + 297)`
//! in pure integer arithmetic (`#![forbid(unsafe_code)]`, zero floats).

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::ProblemDetails;
use hmac::{Hmac, Mac};
use rand_chacha::ChaCha20Rng;
use rand_chacha::rand_core::{RngCore, SeedableRng};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, Zeroizing};

use crate::envelope_codec::HwBindingV1;
use crate::gf256_297::{Fe, deserialize_be33, serialize_be33};

/// Non-overridable hardware quorum threshold `K = 3`.
pub const HW_QUORUM_THRESHOLD_K: u8 = 3;
/// Non-overridable hardware trait count `N = 5`.
pub const HW_QUORUM_TOTAL_N: u8 = 5;

/// Canonical 5 hardware trait keys required by `axioma-entitlement-envelope.v1.schema.json`.
pub const CANONICAL_HW_TRAITS: [HwTraitKind; 5] = [
    HwTraitKind::OsMachineId,
    HwTraitKind::SmbiosUuid,
    HwTraitKind::CpuTopology,
    HwTraitKind::BootVolumeUuid,
    HwTraitKind::PrimaryNicPcie,
];

/// Canonical hardware trait identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HwTraitKind {
    /// OS Machine ID / TPM EK.
    OsMachineId,
    /// SMBIOS motherboard UUID.
    SmbiosUuid,
    /// CPU model and core topology.
    CpuTopology,
    /// Boot volume UUID.
    BootVolumeUuid,
    /// Primary NIC MAC / PCIe topology.
    PrimaryNicPcie,
}

impl HwTraitKind {
    /// Canonical schema key string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OsMachineId => "os_machine_id",
            Self::SmbiosUuid => "smbios_uuid",
            Self::CpuTopology => "cpu_topology",
            Self::BootVolumeUuid => "boot_volume_uuid",
            Self::PrimaryNicPcie => "primary_nic_pcie",
        }
    }

    /// Parses canonical schema key string.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "os_machine_id" => Some(Self::OsMachineId),
            "smbios_uuid" => Some(Self::SmbiosUuid),
            "cpu_topology" => Some(Self::CpuTopology),
            "boot_volume_uuid" => Some(Self::BootVolumeUuid),
            "primary_nic_pcie" => Some(Self::PrimaryNicPcie),
            _ => None,
        }
    }
}

/// Hardware rebinding request emitted when `< 3/5` traits match (`HW_DRIFT`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HwRebindRequest {
    /// Instance ULID (`inst_...`).
    pub instance_id: String,
    /// Last accepted monotonic envelope sequence.
    pub last_accepted_envelope_seq: i64,
    /// Traits that diverged.
    pub mismatched_traits: Vec<String>,
    /// Reason tag (`"HW_DRIFT"`).
    pub reason: String,
}

/// Outcome of verifying the `3-of-5` hardware quorum.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HwQuorumVerdict {
    /// At least 3 of 5 traits matched (`ACTIVE` permitted).
    Valid {
        /// Matched trait count (`3..=5`).
        matched_count: usize,
        /// Traits that differed (`<= 2`).
        mismatched_traits: Vec<String>,
    },
    /// Fewer than 3 of 5 traits matched (`HW_DRIFT` -> deterministic read-only + rebind request).
    Drift {
        /// Matched trait count (`0..=2`).
        matched_count: usize,
        /// Traits that differed (`>= 3`).
        mismatched_traits: Vec<String>,
        /// Structured rebind request for support / LK.
        rebind_request: HwRebindRequest,
    },
}

/// Computes `<trait>:sha256:<64hex>` using salted `HMAC-SHA256(install_salt, trait:raw_value)`.
pub fn compute_hw_trait_digest(
    install_salt_hex: &str,
    trait_kind: HwTraitKind,
    raw_trait_value: &str,
) -> Result<String, ProblemDetails> {
    let salt_bytes = hex::decode(install_salt_hex.trim()).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("invalid installSaltHex: {e}"),
        )
    })?;
    if salt_bytes.len() != 16 {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "installSaltHex must decode to 16 bytes",
        ));
    }
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&salt_bytes).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            format!("HMAC init error: {e}"),
        )
    })?;
    mac.update(trait_kind.as_str().as_bytes());
    mac.update(b":");
    mac.update(raw_trait_value.trim().as_bytes());
    let digest = mac.finalize().into_bytes();
    Ok(format!(
        "{}:sha256:{}",
        trait_kind.as_str(),
        hex::encode(digest)
    ))
}

/// Verifies `3-of-5` hardware binding quorum using constant-time digest comparison.
pub fn verify_hw_quorum(
    binding: &HwBindingV1,
    instance_id: &str,
    last_accepted_envelope_seq: i64,
    local_raw_traits: &BTreeMap<HwTraitKind, String>,
) -> Result<HwQuorumVerdict, ProblemDetails> {
    if binding.threshold_k != HW_QUORUM_THRESHOLD_K || binding.total_n != HW_QUORUM_TOTAL_N {
        return Err(ProblemDetails::from_code(
            "aifina.license.clock_rollback_detected",
            format!(
                "TAMPER_FAIL_CLOSED: invalid hwBinding quorum {}/{} (must be 3/5)",
                binding.threshold_k, binding.total_n
            ),
        ));
    }
    if binding.trait_digests.len() != usize::from(HW_QUORUM_TOTAL_N) {
        return Err(ProblemDetails::from_code(
            "aifina.license.clock_rollback_detected",
            "TAMPER_FAIL_CLOSED: hwBinding must contain exactly 5 traitDigests",
        ));
    }

    let mut expected_by_trait: BTreeMap<HwTraitKind, &str> = BTreeMap::new();
    for entry in &binding.trait_digests {
        let Some((trait_str, rest)) = entry.split_once(":sha256:") else {
            return Err(ProblemDetails::from_code(
                "aifina.license.clock_rollback_detected",
                format!("invalid traitDigest entry `{entry}`"),
            ));
        };
        let Some(kind) = HwTraitKind::parse(trait_str) else {
            return Err(ProblemDetails::from_code(
                "aifina.license.clock_rollback_detected",
                format!("unknown hw trait `{trait_str}`"),
            ));
        };
        if rest.len() != 64 || !rest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ProblemDetails::from_code(
                "aifina.license.clock_rollback_detected",
                format!("invalid hex digest in `{entry}`"),
            ));
        }
        expected_by_trait.insert(kind, entry.as_str());
    }
    if expected_by_trait.len() != usize::from(HW_QUORUM_TOTAL_N) {
        return Err(ProblemDetails::from_code(
            "aifina.license.clock_rollback_detected",
            "hwBinding must cover all 5 distinct hardware traits",
        ));
    }

    let mut matched = 0usize;
    let mut mismatched = Vec::new();
    for kind in CANONICAL_HW_TRAITS {
        let expected = expected_by_trait.get(&kind).copied().unwrap_or("");
        if let Some(raw_val) = local_raw_traits.get(&kind) {
            let actual = compute_hw_trait_digest(&binding.install_salt_hex, kind, raw_val)?;
            if bool::from(actual.as_bytes().ct_eq(expected.as_bytes())) {
                matched += 1;
            } else {
                mismatched.push(kind.as_str().to_owned());
            }
        } else {
            mismatched.push(kind.as_str().to_owned());
        }
    }

    if matched >= usize::from(HW_QUORUM_THRESHOLD_K) {
        Ok(HwQuorumVerdict::Valid {
            matched_count: matched,
            mismatched_traits: mismatched,
        })
    } else {
        Ok(HwQuorumVerdict::Drift {
            matched_count: matched,
            mismatched_traits: mismatched.clone(),
            rebind_request: HwRebindRequest {
                instance_id: instance_id.to_owned(),
                last_accepted_envelope_seq,
                mismatched_traits: mismatched,
                reason: "HW_DRIFT".to_owned(),
            },
        })
    }
}

// =============================================================================
// Shamir Secret Sharing 3-of-5 over GF(p) where p = 2^256 + 297
// =============================================================================

/// 33-byte big-endian share over `GF(2^256 + 297)` (`index` in `1..=5`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShamirShare {
    /// Non-zero x-coordinate (`1..=5`).
    pub index: u8,
    /// Big-endian 257-bit value in `[0, 2^256 + 297)`.
    #[serde(
        serialize_with = "serialize_be33",
        deserialize_with = "deserialize_be33"
    )]
    pub value_be: [u8; 33],
}

/// `Debug` never prints the share value: a stray `{:?}` must not write key material to logs.
impl std::fmt::Debug for ShamirShare {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShamirShare")
            .field("index", &self.index)
            .field("value_be", &"<redacted>")
            .finish()
    }
}

impl Drop for ShamirShare {
    fn drop(&mut self) {
        self.value_be.zeroize();
    }
}

fn random_fe_from_rng(rng: &mut impl RngCore) -> Fe {
    let mut buf = Zeroizing::new([0u8; 32]);
    rng.fill_bytes(buf.as_mut());
    Fe::from_be32(&buf)
}

fn split_with_rng(secret: &[u8; 32], rng: &mut impl RngCore) -> [ShamirShare; 5] {
    let mut a0 = Fe::from_be32(secret);
    let mut a1 = random_fe_from_rng(rng);
    let mut a2 = random_fe_from_rng(rng);

    let mut out: Vec<ShamirShare> = Vec::with_capacity(5);
    for idx in 1u8..=5u8 {
        let x = Fe::from_u64(u64::from(idx));
        let x2 = x.mul_mod(x);
        let y = a0.add_mod(a1.mul_mod(x)).add_mod(a2.mul_mod(x2));
        out.push(ShamirShare {
            index: idx,
            value_be: y.to_be33(),
        });
    }
    a0.zeroize();
    a1.zeroize();
    a2.zeroize();

    [
        out[0].clone(),
        out[1].clone(),
        out[2].clone(),
        out[3].clone(),
        out[4].clone(),
    ]
}

/// Splits a 32-byte secret into `5` Shamir shares (`K = 3`) over `GF(2^256 + 297)` using OS CSPRNG.
pub fn split_secret_3_of_5(secret: &[u8; 32]) -> Result<[ShamirShare; 5], ProblemDetails> {
    let mut seed = Zeroizing::new([0u8; 32]);
    getrandom::fill(seed.as_mut()).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            format!("OS CSPRNG error: {e}"),
        )
    })?;
    let mut rng = ChaCha20Rng::from_seed(*seed);
    Ok(split_with_rng(secret, &mut rng))
}

/// Deterministic Shamir `3-of-5` split helper for reproducible tests.
#[must_use]
pub fn split_secret_3_of_5_deterministic(
    secret: &[u8; 32],
    rng_seed: [u8; 32],
) -> [ShamirShare; 5] {
    let mut rng = ChaCha20Rng::from_seed(rng_seed);
    split_with_rng(secret, &mut rng)
}

/// Reconstructs the 32-byte secret from `>= 3` distinct Shamir shares over `GF(2^256 + 297)`.
/// Rejects `< 3` shares, index `0`, or duplicate share indices.
pub fn reconstruct_secret_3_of_5(
    shares: &[ShamirShare],
) -> Result<Zeroizing<[u8; 32]>, ProblemDetails> {
    if shares.len() < usize::from(HW_QUORUM_THRESHOLD_K) {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!(
                "Shamir 3-of-5 requires at least 3 distinct shares (got {})",
                shares.len()
            ),
        ));
    }
    let mut seen = BTreeSet::new();
    let mut chosen = Vec::with_capacity(3);
    for sh in shares {
        if !(1..=HW_QUORUM_TOTAL_N).contains(&sh.index) {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!(
                    "Shamir share index {} is outside 1..={HW_QUORUM_TOTAL_N}",
                    sh.index
                ),
            ));
        }
        if !seen.insert(sh.index) {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("duplicate Shamir share index {}", sh.index),
            ));
        }
        let y = Fe::from_be33(&sh.value_be)?;
        chosen.push((Fe::from_u64(u64::from(sh.index)), y));
        if chosen.len() == 3 {
            break;
        }
    }

    let mut acc = Fe::ZERO;
    for i in 0..3 {
        let (xi, yi) = chosen[i];
        let mut num = Fe::ONE;
        let mut den = Fe::ONE;
        for (j, &(xj, _)) in chosen.iter().enumerate() {
            if i != j {
                // Lagrange basis at x = 0: prod (-xj) / (xi - xj) = prod xj / (xj - xi)
                num = num.mul_mod(xj);
                den = den.mul_mod(xj.sub_mod(xi));
            }
        }
        let lagrange = num.mul_mod(den.inv_mod()?);
        acc = acc.add_mod(yi.mul_mod(lagrange));
    }

    let recovered = acc.to_be32().ok_or_else(|| {
        acc.zeroize();
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "reconstructed Shamir secret exceeded 256 bits",
        )
    })?;
    acc.zeroize();
    Ok(Zeroizing::new(recovered))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_shares() -> [ShamirShare; 5] {
        split_secret_3_of_5_deterministic(&[0xAB; 32], [7; 32])
    }

    #[test]
    fn debug_output_redacts_the_share_value() {
        let shares = sample_shares();
        let printed = format!("{:?} {:#?}", shares[0], shares[0]);
        assert!(printed.contains("<redacted>"));
        assert!(printed.contains("index"));
        // Neither the decimal list nor the hex of the raw bytes may appear.
        let decimal_list = format!("{:?}", shares[0].value_be);
        assert!(!printed.contains(&decimal_list));
        assert!(!printed.contains(&hex::encode(shares[0].value_be)));
    }

    #[test]
    fn reconstruction_rejects_indices_outside_the_five_share_range() {
        let shares = sample_shares();
        let mut bad = shares[2].clone();
        bad.index = HW_QUORUM_TOTAL_N + 1;
        let attempt = [shares[0].clone(), shares[1].clone(), bad];
        assert!(reconstruct_secret_3_of_5(&attempt).is_err());
        let mut zero = shares[2].clone();
        zero.index = 0;
        assert!(reconstruct_secret_3_of_5(&[shares[0].clone(), shares[1].clone(), zero]).is_err());
        assert_eq!(
            *reconstruct_secret_3_of_5(&[shares[0].clone(), shares[1].clone(), shares[2].clone()])
                .unwrap(),
            [0xAB; 32]
        );
    }
}
