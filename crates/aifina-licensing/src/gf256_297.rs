//! Pure integer arithmetic over prime field `GF(2^256 + 297)` (`#![forbid(unsafe_code)]`,
//! zero floats) and 33-byte hex serde helper for `ShamirShare`.

use aifina_core::ProblemDetails;
use serde::{Deserialize, Deserializer, Serializer};
use zeroize::Zeroize;

/// Prime `p = 2^256 + 297`.
const P_LIMBS: [u64; 5] = [297, 0, 0, 0, 1];
/// `p - 2 = 2^256 + 295` for Fermat inversion `a^(p-2) mod p`.
const P_MINUS_2_LIMBS: [u64; 5] = [295, 0, 0, 0, 1];

/// 5-limb little-endian unsigned 320-bit integer (holds values `< 2^257`, `p = 2^256 + 297`).
/// Limb 4 holds bits `256..319`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Fe(pub(crate) [u64; 5]);

impl Zeroize for Fe {
    fn zeroize(&mut self) {
        self.0.zeroize();
    }
}

impl Fe {
    pub(crate) const ZERO: Self = Self([0, 0, 0, 0, 0]);
    pub(crate) const ONE: Self = Self([1, 0, 0, 0, 0]);

    pub(crate) fn from_u64(v: u64) -> Self {
        Self([v, 0, 0, 0, 0])
    }

    pub(crate) fn from_be32(bytes: &[u8; 32]) -> Self {
        let mut limbs = [0u64; 5];
        for (i, limb) in limbs.iter_mut().take(4).enumerate() {
            let start = (3 - i) * 8;
            let mut buf = [0u8; 8];
            buf.copy_from_slice(&bytes[start..start + 8]);
            *limb = u64::from_be_bytes(buf);
        }
        Self(limbs)
    }

    pub(crate) fn from_be33(bytes: &[u8; 33]) -> Result<Self, ProblemDetails> {
        let mut lo = [0u8; 32];
        lo.copy_from_slice(&bytes[1..33]);
        let mut fe = Self::from_be32(&lo);
        fe.0[4] = u64::from(bytes[0]);
        if !fe.lt_p() {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "Shamir share exceeds GF(2^256 + 297)",
            ));
        }
        Ok(fe)
    }

    pub(crate) fn to_be33(self) -> [u8; 33] {
        let mut out = [0u8; 33];
        out[0] = u8::try_from(self.0[4]).unwrap_or(0);
        for i in 0..4 {
            let start = 1 + (3 - i) * 8;
            out[start..start + 8].copy_from_slice(&self.0[i].to_be_bytes());
        }
        out
    }

    pub(crate) fn to_be32(self) -> Option<[u8; 32]> {
        if self.0[4] != 0 {
            return None;
        }
        let mut out = [0u8; 32];
        for i in 0..4 {
            let start = (3 - i) * 8;
            out[start..start + 8].copy_from_slice(&self.0[i].to_be_bytes());
        }
        Some(out)
    }

    fn lt_p(self) -> bool {
        for i in (0..5).rev() {
            if self.0[i] < P_LIMBS[i] {
                return true;
            }
            if self.0[i] > P_LIMBS[i] {
                return false;
            }
        }
        false
    }

    fn sub_p_if_needed(self) -> Self {
        if self.lt_p() {
            return self;
        }
        let mut out = [0u64; 5];
        let mut borrow = 0u128;
        for i in 0..5 {
            let a = u128::from(self.0[i]);
            let b = u128::from(P_LIMBS[i]) + borrow;
            if a >= b {
                out[i] = (a - b) as u64;
                borrow = 0;
            } else {
                out[i] = ((1u128 << 64) + a - b) as u64;
                borrow = 1;
            }
        }
        Self(out)
    }

    pub(crate) fn add_mod(self, rhs: Self) -> Self {
        let mut sum = [0u64; 5];
        let mut carry = 0u128;
        for (i, slot) in sum.iter_mut().enumerate() {
            let s = u128::from(self.0[i]) + u128::from(rhs.0[i]) + carry;
            *slot = s as u64;
            carry = s >> 64;
        }
        Self(sum).sub_p_if_needed()
    }

    pub(crate) fn sub_mod(self, rhs: Self) -> Self {
        let mut diff = [0u64; 5];
        let mut borrow = 0u128;
        let rhs_ge = (0..5).rev().find_map(|i| {
            if self.0[i] != rhs.0[i] {
                Some(self.0[i] < rhs.0[i])
            } else {
                None
            }
        });
        let lhs = if rhs_ge == Some(true) {
            let mut sum = [0u64; 5];
            let mut carry = 0u128;
            for (i, slot) in sum.iter_mut().enumerate() {
                let s = u128::from(self.0[i]) + u128::from(P_LIMBS[i]) + carry;
                *slot = s as u64;
                carry = s >> 64;
            }
            sum
        } else {
            self.0
        };
        for i in 0..5 {
            let a = u128::from(lhs[i]);
            let b = u128::from(rhs.0[i]) + borrow;
            if a >= b {
                diff[i] = (a - b) as u64;
                borrow = 0;
            } else {
                diff[i] = ((1u128 << 64) + a - b) as u64;
                borrow = 1;
            }
        }
        Self(diff).sub_p_if_needed()
    }

    /// Multiplies `self * rhs mod (2^256 + 297)` using `2^256 ≡ -297 (mod p)`.
    pub(crate) fn mul_mod(self, rhs: Self) -> Self {
        let mut w = [0u64; 10];
        for i in 0..5 {
            let mut carry = 0u128;
            for j in 0..5 {
                let cur =
                    u128::from(w[i + j]) + u128::from(self.0[i]) * u128::from(rhs.0[j]) + carry;
                w[i + j] = cur as u64;
                carry = cur >> 64;
            }
            if i + 5 < 10 {
                w[i + 5] = carry as u64;
            }
        }

        let low = Self([w[0], w[1], w[2], w[3], 0]).sub_p_if_needed();

        let mut hi_mul = [0u64; 7];
        let mut c = 0u128;
        for (i, w_hi) in w.iter().skip(4).take(6).enumerate() {
            let t = u128::from(*w_hi) * 297u128 + c;
            hi_mul[i] = t as u64;
            c = t >> 64;
        }
        hi_mul[6] = c as u64;

        let hi_lo = Self([hi_mul[0], hi_mul[1], hi_mul[2], hi_mul[3], 0]).sub_p_if_needed();
        let mut hi_hi_mul = [0u64; 4];
        let mut c2 = 0u128;
        for (i, hm) in hi_mul.iter().skip(4).take(3).enumerate() {
            let t = u128::from(*hm) * 297u128 + c2;
            hi_hi_mul[i] = t as u64;
            c2 = t >> 64;
        }
        hi_hi_mul[3] = c2 as u64;
        let hi_hi_term =
            Self([hi_hi_mul[0], hi_hi_mul[1], hi_hi_mul[2], hi_hi_mul[3], 0]).sub_p_if_needed();

        low.sub_mod(hi_lo).add_mod(hi_hi_term)
    }

    pub(crate) fn inv_mod(self) -> Result<Self, ProblemDetails> {
        if self == Self::ZERO {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "zero share coordinate cannot be inverted in GF(2^256 + 297)",
            ));
        }
        let mut base = self;
        let mut res = Self::ONE;
        for (limb_idx, &limb) in P_MINUS_2_LIMBS.iter().enumerate() {
            let max_bit = if limb_idx == 4 { 1 } else { 64 };
            for bit in 0..max_bit {
                if (limb >> bit) & 1 == 1 {
                    res = res.mul_mod(base);
                }
                base = base.mul_mod(base);
            }
        }
        Ok(res)
    }
}

/// Serializes `[u8; 33]` as lowercase hex string.
pub(crate) fn serialize_be33<S>(bytes: &[u8; 33], ser: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    ser.serialize_str(&hex::encode(bytes))
}

/// Deserializes `[u8; 33]` from 66-char hex string.
pub(crate) fn deserialize_be33<'de, D>(de: D) -> Result<[u8; 33], D::Error>
where
    D: Deserializer<'de>,
{
    let s = String::deserialize(de)?;
    let raw = hex::decode(s.trim()).map_err(serde::de::Error::custom)?;
    raw.try_into()
        .map_err(|_| serde::de::Error::custom("Shamir share value_be must be 33 hex-encoded bytes"))
}
