//! Pure-Rust GOST R 34.10-2012 (256-bit and 512-bit), GOST R 34.11-2012 ("Streebog"),
//! Mintcifry/TK26 OID parsing, X.509 certificate chain verification, and detached `CAdES-BES`
//! verification over raw untouched bytes (`windows-1251` or `UTF-8` without re-encoding).

use std::cmp::Ordering;
use std::str::FromStr;

use cms::cert::CertificateChoices;
use cms::content_info::{CmsVersion, ContentInfo};
use cms::signed_data::{
    CertificateSet, EncapsulatedContentInfo, SignedData, SignerIdentifier, SignerInfo, SignerInfos,
};
use der::asn1::{
    BitString, GeneralizedTime, ObjectIdentifier, OctetString, SetOfVec, Utf8StringRef,
};
use der::{Any, Decode, Encode, Sequence};
use streebog::{Digest, Streebog256, Streebog512};
use subtle::ConstantTimeEq;
use x509_cert::Certificate;
use x509_cert::attr::Attribute;
use x509_cert::name::{Name, RdnSequence, RelativeDistinguishedName};
use x509_cert::serial_number::SerialNumber;
use x509_cert::spki::{AlgorithmIdentifierOwned, SubjectPublicKeyInfoOwned};
use x509_cert::time::{Time, Validity};
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::CryptoGostError;

// ============================================================================
// Mintcifry / TK26 / CMS / CAdES Object Identifiers
// ============================================================================

/// GOST R 34.10-2012 public key (256-bit): `1.2.643.7.1.1.1.1`.
pub const OID_GOST3410_2012_256: &str = "1.2.643.7.1.1.1.1";
/// GOST R 34.10-2012 public key (512-bit): `1.2.643.7.1.1.1.2`.
pub const OID_GOST3410_2012_512: &str = "1.2.643.7.1.1.1.2";
/// GOST R 34.11-2012 Streebog-256: `1.2.643.7.1.1.2.2`.
pub const OID_STREEBOG_256: &str = "1.2.643.7.1.1.2.2";
/// GOST R 34.11-2012 Streebog-512: `1.2.643.7.1.1.2.3`.
pub const OID_STREEBOG_512: &str = "1.2.643.7.1.1.2.3";
/// GOST R 34.10-2012 256-bit signature with Streebog-256: `1.2.643.7.1.1.3.2`.
pub const OID_GOST3410_2012_256_SIG: &str = "1.2.643.7.1.1.3.2";
/// GOST R 34.10-2012 512-bit signature with Streebog-512: `1.2.643.7.1.1.3.3`.
pub const OID_GOST3410_2012_512_SIG: &str = "1.2.643.7.1.1.3.3";

/// Curve `id-tc26-gost-3410-12-256-paramSetA`: `1.2.643.7.1.2.1.1.1`.
pub const OID_TC26_256_PARAM_A: &str = "1.2.643.7.1.2.1.1.1";
/// Curve `id-tc26-gost-3410-12-256-paramSetB`: `1.2.643.7.1.2.1.1.2` (RFC 9215 alias of CryptoPro-A).
pub const OID_TC26_256_PARAM_B: &str = "1.2.643.7.1.2.1.1.2";
/// Curve `id-GostR3410-2001-CryptoPro-A-ParamSet` / `paramSetB`: `1.2.643.2.2.35.1`.
pub const OID_CRYPTOPRO_256_PARAM_A: &str = "1.2.643.2.2.35.1";
/// Curve `id-tc26-gost-3410-12-512-paramSetA`: `1.2.643.7.1.2.1.2.1`.
pub const OID_TC26_512_PARAM_A: &str = "1.2.643.7.1.2.1.2.1";
/// Test curve OID for RFC 7091 §A.1 test vector (`1.2.643.2.2.35.0`).
pub const OID_RFC7091_TEST_256: &str = "1.2.643.2.2.35.0";

/// X.509 `keyUsage` extension OID: `2.5.29.15`.
pub const OID_EXT_KEY_USAGE: &str = "2.5.29.15";
/// X.509 `basicConstraints` extension OID: `2.5.29.19`.
pub const OID_EXT_BASIC_CONSTRAINTS: &str = "2.5.29.19";
/// X.509 `extKeyUsage` extension OID: `2.5.29.37`.
pub const OID_EXT_EXTENDED_KEY_USAGE: &str = "2.5.29.37";
/// Extended Key Usage `id-kp-timeStamping` (RFC 3161 §2.3): `1.3.6.1.5.5.7.3.8`.
pub const OID_EKU_TIME_STAMPING: &str = "1.3.6.1.5.5.7.3.8";
/// Extended Key Usage `id-kp-OCSPSigning` (RFC 6960 §4.2.2.2): `1.3.6.1.5.5.7.3.9`.
pub const OID_EKU_OCSP_SIGNING: &str = "1.3.6.1.5.5.7.3.9";
/// Extended Key Usage for Russian Federal Notary Chamber (ФНП) qualified notary UKEP:
/// `1.2.643.6.3.1.1` (required by Art. 187 GK RF for sub-delegated MChD notarization).
pub const OID_EKU_NOTARY_FNP: &str = "1.2.643.6.3.1.1";

/// Russian OGRN certificate subject attribute: `1.2.643.100.1`.
pub const OID_OGRN: &str = "1.2.643.100.1";
/// Russian SNILS certificate subject attribute: `1.2.643.100.3`.
pub const OID_SNILS: &str = "1.2.643.100.3";
/// Russian INN UL (10 digits) certificate subject attribute: `1.2.643.100.4`.
pub const OID_INN_UL: &str = "1.2.643.100.4";
/// Russian INN FL (12 digits) certificate subject attribute: `1.2.643.3.131.1.1`.
pub const OID_INN_FL: &str = "1.2.643.3.131.1.1";
/// X.509 Common Name (`2.5.4.3`).
pub const OID_COMMON_NAME: &str = "2.5.4.3";
/// X.509 Title (`2.5.4.12`, used for notary/role markers).
pub const OID_TITLE: &str = "2.5.4.12";

/// CMS `id-data`: `1.2.840.113549.1.7.1`.
pub const OID_ID_DATA: &str = "1.2.840.113549.1.7.1";
/// CMS `id-signedData`: `1.2.840.113549.1.7.2`.
pub const OID_ID_SIGNED_DATA: &str = "1.2.840.113549.1.7.2";
/// CMS `contentType` signed attribute: `1.2.840.113549.1.9.3`.
pub const OID_CONTENT_TYPE: &str = "1.2.840.113549.1.9.3";
/// CMS `messageDigest` signed attribute: `1.2.840.113549.1.9.4`.
pub const OID_MESSAGE_DIGEST: &str = "1.2.840.113549.1.9.4";
/// CAdES-BES mandatory `signing-certificate-v2` signed attribute: `1.2.840.113549.1.9.16.2.47`.
pub const OID_SIGNING_CERTIFICATE_V2: &str = "1.2.840.113549.1.9.16.2.47";

/// Parses an OID string constant into `der::asn1::ObjectIdentifier`.
pub(crate) fn parse_oid(s: &str) -> Result<ObjectIdentifier, CryptoGostError> {
    ObjectIdentifier::from_str(s)
        .map_err(|err| CryptoGostError::GostSignatureInvalid(format!("invalid OID '{s}': {err}")))
}

/// Computes GOST R 34.11-2012 Streebog-256 over raw bytes.
#[must_use]
pub fn streebog_256(data: &[u8]) -> [u8; 32] {
    let mut hasher = Streebog256::new();
    hasher.update(data);
    let out = hasher.finalize();
    let mut digest = [0u8; 32];
    digest.copy_from_slice(&out);
    digest
}

/// Computes GOST R 34.11-2012 Streebog-512 over raw bytes.
#[must_use]
pub fn streebog_512(data: &[u8]) -> [u8; 64] {
    let mut hasher = Streebog512::new();
    hasher.update(data);
    let out = hasher.finalize();
    let mut digest = [0u8; 64];
    digest.copy_from_slice(&out);
    digest
}

// ============================================================================
// Pure-Rust Fixed-Width 512-Bit Prime Field & Elliptic Curve Arithmetic
// ============================================================================

/// Fixed-width 512-bit unsigned integer (8 little-endian 64-bit limbs), zeroized on drop.
#[derive(Clone, Debug, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
struct U512([u64; 8]);

impl U512 {
    const ZERO: Self = Self([0; 8]);
    const ONE: Self = Self([1, 0, 0, 0, 0, 0, 0, 0]);

    fn from_hex(hex_str: &str) -> Result<Self, CryptoGostError> {
        let raw = hex::decode(hex_str).map_err(|err| {
            CryptoGostError::GostSignatureInvalid(format!("invalid curve hex constant: {err}"))
        })?;
        Self::from_be_bytes(&raw)
    }

    fn from_be_bytes(bytes: &[u8]) -> Result<Self, CryptoGostError> {
        if bytes.len() > 64 {
            return Err(CryptoGostError::GostSignatureInvalid(
                "integer exceeds 512 bits".to_owned(),
            ));
        }
        let mut padded = [0u8; 64];
        padded[64 - bytes.len()..].copy_from_slice(bytes);
        let mut limbs = [0u64; 8];
        for (i, limb) in limbs.iter_mut().enumerate() {
            let offset = (7 - i) * 8;
            *limb = u64::from_be_bytes([
                padded[offset],
                padded[offset + 1],
                padded[offset + 2],
                padded[offset + 3],
                padded[offset + 4],
                padded[offset + 5],
                padded[offset + 6],
                padded[offset + 7],
            ]);
        }
        Ok(Self(limbs))
    }

    fn from_le_bytes(bytes: &[u8]) -> Result<Self, CryptoGostError> {
        if bytes.len() > 64 {
            return Err(CryptoGostError::GostSignatureInvalid(
                "integer exceeds 512 bits".to_owned(),
            ));
        }
        let mut padded = [0u8; 64];
        padded[..bytes.len()].copy_from_slice(bytes);
        let mut limbs = [0u64; 8];
        for (i, limb) in limbs.iter_mut().enumerate() {
            let offset = i * 8;
            *limb = u64::from_le_bytes([
                padded[offset],
                padded[offset + 1],
                padded[offset + 2],
                padded[offset + 3],
                padded[offset + 4],
                padded[offset + 5],
                padded[offset + 6],
                padded[offset + 7],
            ]);
        }
        Ok(Self(limbs))
    }

    fn to_be_bytes_len(&self, byte_len: usize) -> Vec<u8> {
        let mut full = [0u8; 64];
        for i in 0..8 {
            let offset = (7 - i) * 8;
            full[offset..offset + 8].copy_from_slice(&self.0[i].to_be_bytes());
        }
        full[64 - byte_len..].to_vec()
    }

    fn to_le_bytes_len(&self, byte_len: usize) -> Vec<u8> {
        let mut full = [0u8; 64];
        for i in 0..8 {
            let offset = i * 8;
            full[offset..offset + 8].copy_from_slice(&self.0[i].to_le_bytes());
        }
        full[..byte_len].to_vec()
    }

    fn is_zero(&self) -> bool {
        self.0 == [0; 8]
    }

    fn cmp_val(&self, other: &Self) -> Ordering {
        for i in (0..8).rev() {
            match self.0[i].cmp(&other.0[i]) {
                Ordering::Equal => continue,
                ord => return ord,
            }
        }
        Ordering::Equal
    }

    fn bit(&self, idx: usize) -> bool {
        let limb = idx / 64;
        let bit = idx % 64;
        if limb >= 8 {
            return false;
        }
        ((self.0[limb] >> bit) & 1) == 1
    }

    fn bit_len(&self) -> usize {
        for i in (0..8).rev() {
            if self.0[i] != 0 {
                return i * 64 + (64 - self.0[i].leading_zeros() as usize);
            }
        }
        0
    }

    fn add_with_carry(&self, other: &Self) -> (Self, bool) {
        let mut res = [0u64; 8];
        let mut carry = 0u128;
        for (i, slot) in res.iter_mut().enumerate() {
            let sum = u128::from(self.0[i]) + u128::from(other.0[i]) + carry;
            *slot = sum as u64;
            carry = sum >> 64;
        }
        (Self(res), carry != 0)
    }

    fn sub_with_borrow(&self, other: &Self) -> (Self, bool) {
        let mut res = [0u64; 8];
        let mut borrow = 0u128;
        for (i, slot) in res.iter_mut().enumerate() {
            let lhs = u128::from(self.0[i]);
            let rhs = u128::from(other.0[i]) + borrow;
            if lhs >= rhs {
                *slot = (lhs - rhs) as u64;
                borrow = 0;
            } else {
                *slot = ((1u128 << 64) + lhs - rhs) as u64;
                borrow = 1;
            }
        }
        (Self(res), borrow != 0)
    }

    fn reduce_once(&self, modulus: &Self) -> Self {
        if self.cmp_val(modulus) != Ordering::Less {
            self.sub_with_borrow(modulus).0
        } else {
            self.clone()
        }
    }

    fn rem(&self, modulus: &Self) -> Self {
        let mut rem = Self::ZERO;
        for bit_idx in (0..self.bit_len()).rev() {
            let (mut doubled, carry) = rem.add_with_carry(&rem);
            if self.bit(bit_idx) {
                doubled.0[0] |= 1;
            }
            if carry || doubled.cmp_val(modulus) != Ordering::Less {
                rem = doubled.sub_with_borrow(modulus).0;
            } else {
                rem = doubled;
            }
        }
        rem
    }

    fn add_mod(&self, other: &Self, modulus: &Self) -> Self {
        let (sum, carry) = self.add_with_carry(other);
        if carry || sum.cmp_val(modulus) != Ordering::Less {
            sum.sub_with_borrow(modulus).0
        } else {
            sum
        }
    }

    fn sub_mod(&self, other: &Self, modulus: &Self) -> Self {
        if self.cmp_val(other) != Ordering::Less {
            self.sub_with_borrow(other).0
        } else {
            let (diff, _) = other.sub_with_borrow(self);
            modulus.sub_with_borrow(&diff).0
        }
    }

    /// Computes `(-m0)^(-1) mod 2^64` via Newton-Raphson for odd `m0`.
    fn mont_n0_inv(m0: u64) -> u64 {
        let mut x = 1u64;
        for _ in 0..6 {
            x = x.wrapping_mul(2u64.wrapping_sub(m0.wrapping_mul(x)));
        }
        x.wrapping_neg()
    }

    /// Computes `2^(64 * 2 * n_limbs) mod modulus` (`R^2 mod m`) for Montgomery conversion.
    fn mont_r2(modulus: &Self, n_limbs: usize) -> Self {
        let mut acc = Self::ONE;
        let shifts = n_limbs * 64 * 2;
        for _ in 0..shifts {
            acc = acc.add_mod(&acc, modulus);
        }
        acc
    }

    /// CIOS Montgomery multiplication: computes `a * b * R^(-1) mod m` for odd `m` of `n_limbs`
    /// (`4` for 256-bit curves, `8` for 512-bit curves).
    fn mont_mul(a: &Self, b: &Self, m: &Self, n0_inv: u64, n_limbs: usize) -> Self {
        let mut t = [0u64; 10];
        for i in 0..n_limbs {
            let ai = u128::from(a.0[i]);
            let mut carry = 0u128;
            for (j, tj) in t.iter_mut().enumerate().take(n_limbs) {
                let prod = ai * u128::from(b.0[j]) + u128::from(*tj) + carry;
                *tj = prod as u64;
                carry = prod >> 64;
            }
            let sum = u128::from(t[n_limbs]) + carry;
            t[n_limbs] = sum as u64;
            t[n_limbs + 1] = (sum >> 64) as u64;

            let u = u128::from(t[0].wrapping_mul(n0_inv));
            let mut carry = (u128::from(t[0]) + u * u128::from(m.0[0])) >> 64;
            for j in 1..n_limbs {
                let prod = u128::from(t[j]) + u * u128::from(m.0[j]) + carry;
                t[j - 1] = prod as u64;
                carry = prod >> 64;
            }
            let sum = u128::from(t[n_limbs]) + carry;
            t[n_limbs - 1] = sum as u64;
            t[n_limbs] = t[n_limbs + 1].wrapping_add((sum >> 64) as u64);
            t[n_limbs + 1] = 0;
        }

        let mut out = [0u64; 8];
        out[..n_limbs].copy_from_slice(&t[..n_limbs]);
        let candidate = Self(out);
        if t[n_limbs] != 0 || candidate.cmp_val(m) != Ordering::Less {
            let mut sub = candidate.sub_with_borrow(m).0;
            for limb in sub.0.iter_mut().skip(n_limbs) {
                *limb = 0;
            }
            sub
        } else {
            candidate
        }
    }

    fn mul_mod(&self, other: &Self, modulus: &Self) -> Self {
        if (modulus.0[0] & 1) == 1 {
            let n_limbs =
                if modulus.0[4] == 0 && modulus.0[5] == 0 && modulus.0[6] == 0 && modulus.0[7] == 0
                {
                    4
                } else {
                    8
                };
            let n0_inv = Self::mont_n0_inv(modulus.0[0]);
            let r2 = Self::mont_r2(modulus, n_limbs);
            let a_red = self.reduce_once(modulus);
            let b_red = other.reduce_once(modulus);
            let a_m = Self::mont_mul(&a_red, &r2, modulus, n0_inv, n_limbs);
            let b_m = Self::mont_mul(&b_red, &r2, modulus, n0_inv, n_limbs);
            let prod_m = Self::mont_mul(&a_m, &b_m, modulus, n0_inv, n_limbs);
            return Self::mont_mul(&prod_m, &Self::ONE, modulus, n0_inv, n_limbs);
        }
        let mut acc = Self::ZERO;
        let mut addend = self.reduce_once(modulus);
        let bits = other.bit_len();
        for i in 0..bits {
            if other.bit(i) {
                acc = acc.add_mod(&addend, modulus);
            }
            addend = addend.add_mod(&addend, modulus);
        }
        acc
    }

    fn pow_mod(&self, exp: &Self, modulus: &Self) -> Self {
        if (modulus.0[0] & 1) == 1 {
            let n_limbs =
                if modulus.0[4] == 0 && modulus.0[5] == 0 && modulus.0[6] == 0 && modulus.0[7] == 0
                {
                    4
                } else {
                    8
                };
            let n0_inv = Self::mont_n0_inv(modulus.0[0]);
            let r2 = Self::mont_r2(modulus, n_limbs);
            let mut result = Self::mont_mul(&Self::ONE, &r2, modulus, n0_inv, n_limbs);
            let base_rem = self.rem(modulus);
            let mut base = Self::mont_mul(&base_rem, &r2, modulus, n0_inv, n_limbs);
            let bits = exp.bit_len();
            for i in 0..bits {
                if exp.bit(i) {
                    result = Self::mont_mul(&result, &base, modulus, n0_inv, n_limbs);
                }
                base = Self::mont_mul(&base, &base, modulus, n0_inv, n_limbs);
            }
            return Self::mont_mul(&result, &Self::ONE, modulus, n0_inv, n_limbs);
        }
        let mut result = Self::ONE;
        let mut base = self.rem(modulus);
        let bits = exp.bit_len();
        for i in 0..bits {
            if exp.bit(i) {
                result = result.mul_mod(&base, modulus);
            }
            base = base.mul_mod(&base, modulus);
        }
        result
    }

    fn inv_mod_prime(&self, prime: &Self) -> Result<Self, CryptoGostError> {
        if self.is_zero() {
            return Err(CryptoGostError::GostSignatureInvalid(
                "division by zero in prime field".to_owned(),
            ));
        }
        let two = Self([2, 0, 0, 0, 0, 0, 0, 0]);
        let (exp, _) = prime.sub_with_borrow(&two);
        Ok(self.pow_mod(&exp, prime))
    }
}

/// Supported GOST R 34.10-2012 elliptic curve parameter sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GostCurve {
    /// RFC 7091 / GOST R 34.10-2012 256-bit standard test curve (`1.2.643.2.2.35.0`).
    Rfc7091Test256,
    /// `id-tc26-gost-3410-12-256-paramSetA` (`1.2.643.7.1.2.1.1.1`).
    Tc26Gost3410_2012_256ParamSetA,
    /// `id-GostR3410-2001-CryptoPro-A-ParamSet` / `paramSetB` (`1.2.643.2.2.35.1`).
    CryptoPro256ParamSetA,
    /// `id-tc26-gost-3410-12-512-paramSetA` (`1.2.643.7.1.2.1.2.1`).
    Tc26Gost3410_2012_512ParamSetA,
}

#[derive(Clone)]
struct CurveParams {
    p: U512,
    a: U512,
    b: U512,
    q: U512,
    gx: U512,
    gy: U512,
    coord_bytes: usize,
    p_limbs: usize,
    p_n0_inv: u64,
    p_r2: U512,
}

impl CurveParams {
    fn new(p: U512, a: U512, b: U512, q: U512, gx: U512, gy: U512, coord_bytes: usize) -> Self {
        let p_limbs = if coord_bytes <= 32 { 4 } else { 8 };
        let p_n0_inv = U512::mont_n0_inv(p.0[0]);
        let p_r2 = U512::mont_r2(&p, p_limbs);
        Self {
            p,
            a,
            b,
            q,
            gx,
            gy,
            coord_bytes,
            p_limbs,
            p_n0_inv,
            p_r2,
        }
    }

    fn to_mont_p(&self, x: &U512) -> U512 {
        U512::mont_mul(x, &self.p_r2, &self.p, self.p_n0_inv, self.p_limbs)
    }

    fn unmont_p(&self, x: &U512) -> U512 {
        U512::mont_mul(x, &U512::ONE, &self.p, self.p_n0_inv, self.p_limbs)
    }

    fn mmul_p(&self, x: &U512, y: &U512) -> U512 {
        U512::mont_mul(x, y, &self.p, self.p_n0_inv, self.p_limbs)
    }
}

impl GostCurve {
    /// Returns the coordinate/digest byte length (`32` for 256-bit, `64` for 512-bit).
    #[must_use]
    pub const fn coord_bytes(self) -> usize {
        match self {
            Self::Rfc7091Test256
            | Self::Tc26Gost3410_2012_256ParamSetA
            | Self::CryptoPro256ParamSetA => 32,
            Self::Tc26Gost3410_2012_512ParamSetA => 64,
        }
    }

    /// Returns the parameter set OID string.
    #[must_use]
    pub const fn param_oid(self) -> &'static str {
        match self {
            Self::Rfc7091Test256 => OID_RFC7091_TEST_256,
            Self::Tc26Gost3410_2012_256ParamSetA => OID_TC26_256_PARAM_A,
            Self::CryptoPro256ParamSetA => OID_CRYPTOPRO_256_PARAM_A,
            Self::Tc26Gost3410_2012_512ParamSetA => OID_TC26_512_PARAM_A,
        }
    }

    /// Returns the public key algorithm OID (`1.2.643.7.1.1.1.1` or `1.2.643.7.1.1.1.2`).
    #[must_use]
    pub const fn pubkey_oid(self) -> &'static str {
        match self {
            Self::Tc26Gost3410_2012_512ParamSetA => OID_GOST3410_2012_512,
            _ => OID_GOST3410_2012_256,
        }
    }

    /// Returns the digest algorithm OID (`Streebog-256` or `Streebog-512`).
    #[must_use]
    pub const fn digest_oid(self) -> &'static str {
        match self {
            Self::Tc26Gost3410_2012_512ParamSetA => OID_STREEBOG_512,
            _ => OID_STREEBOG_256,
        }
    }

    /// Returns the combined signature algorithm OID (`1.2.643.7.1.1.3.2` or `.3.3`).
    #[must_use]
    pub const fn signature_alg_oid(self) -> &'static str {
        match self {
            Self::Tc26Gost3410_2012_512ParamSetA => OID_GOST3410_2012_512_SIG,
            _ => OID_GOST3410_2012_256_SIG,
        }
    }

    /// Resolves curve from parameter OID string.
    #[must_use]
    pub fn from_param_oid(oid: &str) -> Option<Self> {
        match oid {
            OID_RFC7091_TEST_256 => Some(Self::Rfc7091Test256),
            OID_TC26_256_PARAM_A => Some(Self::Tc26Gost3410_2012_256ParamSetA),
            OID_CRYPTOPRO_256_PARAM_A | OID_TC26_256_PARAM_B => Some(Self::CryptoPro256ParamSetA),
            OID_TC26_512_PARAM_A => Some(Self::Tc26Gost3410_2012_512ParamSetA),
            _ => None,
        }
    }

    fn params(self) -> Result<CurveParams, CryptoGostError> {
        match self {
            Self::Rfc7091Test256 => Ok(CurveParams::new(
                U512::from_hex("8000000000000000000000000000000000000000000000000000000000000431")?,
                U512::from_hex("0000000000000000000000000000000000000000000000000000000000000007")?,
                U512::from_hex("5FBFF498AA938CE739B8E022FBAFEF40563F6E6A3472FC2A514C0CE9DAE23B7E")?,
                U512::from_hex("8000000000000000000000000000000150FE8A1892976154C59CFC193ACCF5B3")?,
                U512::from_hex("0000000000000000000000000000000000000000000000000000000000000002")?,
                U512::from_hex("08E2A8A0E65147D4BD6316030E16D19C85C97F0A9CA267122B96ABBCEA7E8FC8")?,
                32,
            )),
            Self::Tc26Gost3410_2012_256ParamSetA => Ok(CurveParams::new(
                U512::from_hex("FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFD97")?,
                U512::from_hex("C2173F1513981673AF4892C23035A27CE25E2013BF95AA33B22C656F277E7335")?,
                U512::from_hex("295F9BAE7428ED9CCC20E7C359A9D41A22FCCD9108E17BF7BA9337A6F8AE9513")?,
                U512::from_hex("400000000000000000000000000000000FD8CDDFC87B6635C115AF556C360C67")?,
                U512::from_hex("91E38443A5E82C0D880923425712B2BB658B9196932E02C78B2582FE742DAA28")?,
                U512::from_hex("32879423AB1A0375895786C4BB46E9565FDE0B5344766740AF268ADB32322E5C")?,
                32,
            )),
            Self::CryptoPro256ParamSetA => Ok(CurveParams::new(
                U512::from_hex("FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFD97")?,
                U512::from_hex("FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFD94")?,
                U512::from_hex("00000000000000000000000000000000000000000000000000000000000000A6")?,
                U512::from_hex("FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF6C611070995AD10045841B09B761B893")?,
                U512::from_hex("0000000000000000000000000000000000000000000000000000000000000001")?,
                U512::from_hex("8D91E471E0989CDA27DF505A453F2B7635294F2DDF23E3B122ACC99C9E9F1E14")?,
                32,
            )),
            Self::Tc26Gost3410_2012_512ParamSetA => Ok(CurveParams::new(
                U512::from_hex(
                    "FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFDC7",
                )?,
                U512::from_hex(
                    "FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFDC4",
                )?,
                U512::from_hex(
                    "E8C2505DEDFC86DDC1BD0B2B6667F1DA34B82574761CB0E879BD081CFD0B6265EE3CB090F30D27614CB4574010DA90DD862EF9D4EBEE4761503190785A71C760",
                )?,
                U512::from_hex(
                    "FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF27E69532F48D89116FF22B8D4E0560609B4B38ABFAD2B85DCACDB1411F10B275",
                )?,
                U512::from_hex(
                    "00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000003",
                )?,
                U512::from_hex(
                    "7503CFE87A836AE3A61B8816E25450E6CE5E1C93ACF1ABC1778064FDCBEFA921DF1626BE4FD036E93D75E6A50E3A41E98028FE5FC235F5B889A589CB5215F2A4",
                )?,
                64,
            )),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
enum EcPoint {
    Infinity,
    Affine(U512, U512),
}

fn ec_is_on_curve(pt: &EcPoint, c: &CurveParams) -> bool {
    match pt {
        EcPoint::Infinity => false,
        EcPoint::Affine(x, y) => {
            if x.cmp_val(&c.p) != Ordering::Less || y.cmp_val(&c.p) != Ordering::Less {
                return false;
            }
            let lhs = y.mul_mod(y, &c.p);
            let x2 = x.mul_mod(x, &c.p);
            let x3 = x2.mul_mod(x, &c.p);
            let ax = c.a.mul_mod(x, &c.p);
            let rhs = x3.add_mod(&ax, &c.p).add_mod(&c.b, &c.p);
            lhs == rhs
        }
    }
}

/// Jacobian projective point `(X : Y : Z)` in Montgomery form mod `p` (`Z == 0` is infinity).
#[derive(Clone)]
struct JacPoint {
    x: U512,
    y: U512,
    z: U512,
}

impl JacPoint {
    fn infinity() -> Self {
        Self {
            x: U512::ZERO,
            y: U512::ZERO,
            z: U512::ZERO,
        }
    }

    fn from_affine(pt: &EcPoint, c: &CurveParams) -> Self {
        match pt {
            EcPoint::Infinity => Self::infinity(),
            EcPoint::Affine(x, y) => Self {
                x: c.to_mont_p(x),
                y: c.to_mont_p(y),
                z: c.to_mont_p(&U512::ONE),
            },
        }
    }

    fn is_infinity(&self) -> bool {
        self.z.is_zero()
    }

    fn to_affine(&self, c: &CurveParams) -> Result<EcPoint, CryptoGostError> {
        if self.is_infinity() {
            return Ok(EcPoint::Infinity);
        }
        let z_std = c.unmont_p(&self.z);
        let z_inv = z_std.inv_mod_prime(&c.p)?;
        let z_inv_m = c.to_mont_p(&z_inv);
        let z_inv2_m = c.mmul_p(&z_inv_m, &z_inv_m);
        let z_inv3_m = c.mmul_p(&z_inv2_m, &z_inv_m);
        let x = c.unmont_p(&c.mmul_p(&self.x, &z_inv2_m));
        let y = c.unmont_p(&c.mmul_p(&self.y, &z_inv3_m));
        Ok(EcPoint::Affine(x, y))
    }
}

/// Jacobian point doubling in Montgomery form (`0` modular inversions).
fn jac_double(pt: &JacPoint, c: &CurveParams, a_mont: &U512) -> JacPoint {
    if pt.is_infinity() || pt.y.is_zero() {
        return JacPoint::infinity();
    }
    let p = &c.p;
    let y2 = c.mmul_p(&pt.y, &pt.y);
    let xy2 = c.mmul_p(&pt.x, &y2);
    let s = xy2.add_mod(&xy2, p);
    let s = s.add_mod(&s, p);

    let x2 = c.mmul_p(&pt.x, &pt.x);
    let three_x2 = x2.add_mod(&x2, p).add_mod(&x2, p);
    let z2 = c.mmul_p(&pt.z, &pt.z);
    let z4 = c.mmul_p(&z2, &z2);
    let m = three_x2.add_mod(&c.mmul_p(a_mont, &z4), p);

    let m2 = c.mmul_p(&m, &m);
    let two_s = s.add_mod(&s, p);
    let x3 = m2.sub_mod(&two_s, p);

    let y4 = c.mmul_p(&y2, &y2);
    let two_y4 = y4.add_mod(&y4, p);
    let four_y4 = two_y4.add_mod(&two_y4, p);
    let eight_y4 = four_y4.add_mod(&four_y4, p);
    let y3 = c.mmul_p(&m, &s.sub_mod(&x3, p)).sub_mod(&eight_y4, p);

    let yz = c.mmul_p(&pt.y, &pt.z);
    let z3 = yz.add_mod(&yz, p);

    JacPoint {
        x: x3,
        y: y3,
        z: z3,
    }
}

/// Jacobian point addition in Montgomery form (`0` modular inversions).
fn jac_add(p1: &JacPoint, p2: &JacPoint, c: &CurveParams, a_mont: &U512) -> JacPoint {
    if p1.is_infinity() {
        return p2.clone();
    }
    if p2.is_infinity() {
        return p1.clone();
    }
    let p = &c.p;
    let z1_2 = c.mmul_p(&p1.z, &p1.z);
    let z2_2 = c.mmul_p(&p2.z, &p2.z);
    let u1 = c.mmul_p(&p1.x, &z2_2);
    let u2 = c.mmul_p(&p2.x, &z1_2);
    let s1 = c.mmul_p(&c.mmul_p(&p1.y, &z2_2), &p2.z);
    let s2 = c.mmul_p(&c.mmul_p(&p2.y, &z1_2), &p1.z);

    if u1 == u2 {
        if s1 == s2 {
            return jac_double(p1, c, a_mont);
        }
        return JacPoint::infinity();
    }

    let h = u2.sub_mod(&u1, p);
    let r = s2.sub_mod(&s1, p);
    let h2 = c.mmul_p(&h, &h);
    let h3 = c.mmul_p(&h2, &h);
    let u1_h2 = c.mmul_p(&u1, &h2);
    let two_u1_h2 = u1_h2.add_mod(&u1_h2, p);

    let x3 = c.mmul_p(&r, &r).sub_mod(&h3, p).sub_mod(&two_u1_h2, p);
    let y3 = c
        .mmul_p(&r, &u1_h2.sub_mod(&x3, p))
        .sub_mod(&c.mmul_p(&s1, &h3), p);
    let z3 = c.mmul_p(&c.mmul_p(&h, &p1.z), &p2.z);

    JacPoint {
        x: x3,
        y: y3,
        z: z3,
    }
}

fn ec_add(p1: &EcPoint, p2: &EcPoint, c: &CurveParams) -> Result<EcPoint, CryptoGostError> {
    let a_mont = c.to_mont_p(&c.a);
    let j1 = JacPoint::from_affine(p1, c);
    let j2 = JacPoint::from_affine(p2, c);
    jac_add(&j1, &j2, c, &a_mont).to_affine(c)
}

fn ec_scalar_mul(
    scalar: &U512,
    base: &EcPoint,
    c: &CurveParams,
) -> Result<EcPoint, CryptoGostError> {
    let a_mont = c.to_mont_p(&c.a);
    let mut acc = JacPoint::infinity();
    let mut addend = JacPoint::from_affine(base, c);
    let bits = scalar.bit_len();
    for i in 0..bits {
        if scalar.bit(i) {
            acc = jac_add(&acc, &addend, c, &a_mont);
        }
        addend = jac_double(&addend, c, &a_mont);
    }
    acc.to_affine(c)
}

/// Zeroizing GOST R 34.10-2012 private signing key scalar `d`.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct GostSecretKey {
    #[zeroize(skip)]
    curve: GostCurve,
    scalar_be: Vec<u8>,
}

/// GOST R 34.10-2012 public key point `Q = d * P`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GostPublicKey {
    /// Elliptic curve parameter set.
    pub curve: GostCurve,
    /// Little-endian raw public key encoding `x_le || y_le` (64 bytes for 256-bit, 128 bytes for 512-bit)
    /// matching RFC 4491 / RFC 9215 X.509 `SubjectPublicKeyInfo`.
    pub raw_le_xy: Vec<u8>,
}

/// GOST R 34.10-2012 keypair with automatic secret zeroization on drop.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct GostKeyPair {
    /// Secret scalar (zeroized on drop).
    pub secret: GostSecretKey,
    /// Public key point.
    #[zeroize(skip)]
    pub public: GostPublicKey,
}

impl GostKeyPair {
    /// Derives a GOST R 34.10-2012 keypair from a big-endian private scalar `d` (`0 < d < q`).
    pub fn from_secret_be(curve: GostCurve, secret_be: &[u8]) -> Result<Self, CryptoGostError> {
        let params = curve.params()?;
        if secret_be.len() != params.coord_bytes {
            return Err(CryptoGostError::GostSignatureInvalid(format!(
                "secret scalar must be {} bytes",
                params.coord_bytes
            )));
        }
        let d = U512::from_be_bytes(secret_be)?;
        if d.is_zero() || d.cmp_val(&params.q) != Ordering::Less {
            return Err(CryptoGostError::GostSignatureInvalid(
                "secret scalar outside (0, q)".to_owned(),
            ));
        }
        let g = EcPoint::Affine(params.gx.clone(), params.gy.clone());
        let q_pt = ec_scalar_mul(&d, &g, &params)?;
        let (qx, qy) = match q_pt {
            EcPoint::Affine(x, y) => (x, y),
            EcPoint::Infinity => {
                return Err(CryptoGostError::GostSignatureInvalid(
                    "derived public key at infinity".to_owned(),
                ));
            }
        };
        let mut raw_le_xy = qx.to_le_bytes_len(params.coord_bytes);
        raw_le_xy.extend_from_slice(&qy.to_le_bytes_len(params.coord_bytes));

        Ok(Self {
            secret: GostSecretKey {
                curve,
                scalar_be: secret_be.to_vec(),
            },
            public: GostPublicKey { curve, raw_le_xy },
        })
    }

    /// Signs a digest using a caller-supplied ephemeral nonce `k` (`0 < k < q`, e.g. RFC 7091
    /// deterministic vector or RFC 6979-style derived nonce) and returns CMS signature bytes `s || r`
    /// (big-endian `s` followed by big-endian `r`, per RFC 4491 §2.2.2 / GOST R 34.10-2012).
    pub fn sign_digest_with_nonce_be(
        &self,
        digest: &[u8],
        nonce_k_be: &[u8],
    ) -> Result<Vec<u8>, CryptoGostError> {
        let params = self.secret.curve.params()?;
        if digest.len() != params.coord_bytes || nonce_k_be.len() != params.coord_bytes {
            return Err(CryptoGostError::GostSignatureInvalid(
                "digest or nonce length mismatch for curve".to_owned(),
            ));
        }
        let d = U512::from_be_bytes(&self.secret.scalar_be)?;
        let k = U512::from_be_bytes(nonce_k_be)?;
        if k.is_zero() || k.cmp_val(&params.q) != Ordering::Less {
            return Err(CryptoGostError::GostSignatureInvalid(
                "ephemeral nonce k outside (0, q)".to_owned(),
            ));
        }

        // Per GOST R 34.10-2012 §6.1 / RFC 7091: alpha is interpreted as little-endian integer from
        // Streebog digest bytes (in RFC 7091 §7.2 vector, alpha is represented in BE hex directly;
        // we provide both `sign_digest_le` for standard CMS/RFC 4491 and `verify_gost_digest_le`).
        // Here we treat `digest` in standard CMS/GOST order: little-endian integer (reverse of Streebog bytes).
        let alpha = U512::from_le_bytes(digest)?;
        let mut e = alpha.rem(&params.q);
        if e.is_zero() {
            e = U512::ONE;
        }

        let g_pt = EcPoint::Affine(params.gx.clone(), params.gy.clone());
        let c_pt = ec_scalar_mul(&k, &g_pt, &params)?;
        let cx = match c_pt {
            EcPoint::Affine(x, _) => x,
            EcPoint::Infinity => {
                return Err(CryptoGostError::GostSignatureInvalid(
                    "nonce scalar multiplication produced infinity".to_owned(),
                ));
            }
        };
        let r = cx.rem(&params.q);
        if r.is_zero() {
            return Err(CryptoGostError::GostSignatureInvalid(
                "degenerate signature r == 0".to_owned(),
            ));
        }

        let rd = r.mul_mod(&d, &params.q);
        let ke = k.mul_mod(&e, &params.q);
        let s = rd.add_mod(&ke, &params.q);
        if s.is_zero() {
            return Err(CryptoGostError::GostSignatureInvalid(
                "degenerate signature s == 0".to_owned(),
            ));
        }

        // GOST R 34.10-2012 wire format in CMS/X.509 (RFC 4491 / RFC 7091): r_be || s_be or s_be || r_be;
        // RFC 4491 §2.2.2 encodes signature as big-endian `s || r` (or little-endian reversed `r || s`).
        // Standard CMS GOST signature octet string is `s_be || r_be` (64 bytes for 256-bit, 128 bytes for 512-bit).
        let mut sig = s.to_be_bytes_len(params.coord_bytes);
        sig.extend_from_slice(&r.to_be_bytes_len(params.coord_bytes));
        Ok(sig)
    }

    /// Deterministically derives an ephemeral nonce `k` via Streebog-256/512(d || digest) and
    /// signs `digest` (useful for deterministic test vectors and offline signing).
    pub fn sign_digest_deterministic(&self, digest: &[u8]) -> Result<Vec<u8>, CryptoGostError> {
        let params = self.secret.curve.params()?;
        let mut seed_input = ZeroizingBytes(Vec::with_capacity(
            self.secret.scalar_be.len() + digest.len() + 8,
        ));
        seed_input.0.extend_from_slice(b"AIFINA-K");
        seed_input.0.extend_from_slice(&self.secret.scalar_be);
        seed_input.0.extend_from_slice(digest);

        let mut raw_k = ZeroizingBytes(if params.coord_bytes == 32 {
            streebog_256(&seed_input.0).to_vec()
        } else {
            streebog_512(&seed_input.0).to_vec()
        });
        let mut k = U512::from_be_bytes(&raw_k.0)?.rem(&params.q);
        if k.is_zero() {
            k = U512::ONE;
        }
        let k_be = ZeroizingBytes(k.to_be_bytes_len(params.coord_bytes));
        raw_k.zeroize();
        self.sign_digest_with_nonce_be(digest, &k_be.0)
    }
}

/// Zeroizing wrapper for transient secret byte vectors.
#[derive(Zeroize, ZeroizeOnDrop)]
struct ZeroizingBytes(Vec<u8>);

/// Verifies a GOST R 34.10-2012 signature (`s_be || r_be`) over a Streebog digest using a
/// `GostPublicKey`.
pub fn verify_gost_digest_signature(
    public_key: &GostPublicKey,
    digest: &[u8],
    signature_s_r_be: &[u8],
) -> Result<(), CryptoGostError> {
    let params = public_key.curve.params()?;
    let n = params.coord_bytes;
    if digest.len() != n {
        return Err(CryptoGostError::GostSignatureInvalid(format!(
            "digest length {} does not match curve size {n}",
            digest.len()
        )));
    }
    if signature_s_r_be.len() != 2 * n {
        return Err(CryptoGostError::GostSignatureInvalid(format!(
            "signature length {} does not match expected {}",
            signature_s_r_be.len(),
            2 * n
        )));
    }
    if public_key.raw_le_xy.len() != 2 * n {
        return Err(CryptoGostError::GostSignatureInvalid(
            "malformed GOST public key length".to_owned(),
        ));
    }

    let qx = U512::from_le_bytes(&public_key.raw_le_xy[..n])?;
    let qy = U512::from_le_bytes(&public_key.raw_le_xy[n..])?;
    let q_pt = EcPoint::Affine(qx, qy);
    if !ec_is_on_curve(&q_pt, &params) {
        return Err(CryptoGostError::GostSignatureInvalid(
            "public key point is not on GOST curve".to_owned(),
        ));
    }

    let s = U512::from_be_bytes(&signature_s_r_be[..n])?;
    let r = U512::from_be_bytes(&signature_s_r_be[n..])?;
    if r.is_zero()
        || s.is_zero()
        || r.cmp_val(&params.q) != Ordering::Less
        || s.cmp_val(&params.q) != Ordering::Less
    {
        return Err(CryptoGostError::GostSignatureInvalid(
            "signature components (r, s) out of bounds".to_owned(),
        ));
    }

    let alpha = U512::from_le_bytes(digest)?;
    let mut e = alpha.rem(&params.q);
    if e.is_zero() {
        e = U512::ONE;
    }

    let v = e.inv_mod_prime(&params.q)?;
    let z1 = s.mul_mod(&v, &params.q);
    let z2 = params.q.sub_mod(&r.mul_mod(&v, &params.q), &params.q);

    let g = EcPoint::Affine(params.gx.clone(), params.gy.clone());
    let pt1 = ec_scalar_mul(&z1, &g, &params)?;
    let pt2 = ec_scalar_mul(&z2, &q_pt, &params)?;
    let c_pt = ec_add(&pt1, &pt2, &params)?;

    let cx = match c_pt {
        EcPoint::Affine(x, _) => x,
        EcPoint::Infinity => {
            return Err(CryptoGostError::GostSignatureInvalid(
                "verification point is at infinity".to_owned(),
            ));
        }
    };

    let big_r = cx.rem(&params.q);
    let r_bytes = r.to_be_bytes_len(n);
    let big_r_bytes = big_r.to_be_bytes_len(n);
    if bool::from(r_bytes.ct_eq(&big_r_bytes)) {
        Ok(())
    } else {
        Err(CryptoGostError::GostSignatureInvalid(
            "GOST R 34.10-2012 signature mathematical verification failed".to_owned(),
        ))
    }
}

// ============================================================================
// ASN.1 Helpers for GOST Public Key Parameters & CAdES `signing-certificate-v2`
// ============================================================================

/// GOST R 34.10-2012 public key parameters (`SEQUENCE { publicKeyParamSet OID, digestParamSet OID OPTIONAL }`).
/// Per RFC 9215 §4.2, `digestParamSet` is OPTIONAL and omitted for `id-tc26-gost-3410-12-256-paramSetA`
/// and 512-bit curves.
#[derive(Clone, Debug, PartialEq, Eq, Sequence)]
struct Gost3410PublicKeyParams {
    public_key_param_set: ObjectIdentifier,
    digest_param_set: Option<ObjectIdentifier>,
}

fn default_false() -> bool {
    false
}

/// X.509 `BasicConstraints` extension (`2.5.29.19`, RFC 5280 §4.2.1.9).
#[derive(Clone, Debug, PartialEq, Eq, Sequence)]
struct BasicConstraintsExt {
    #[asn1(default = "default_false")]
    is_ca: bool,
    path_len_constraint: Option<u32>,
}

/// X.509 `ExtKeyUsageSyntax` (`SEQUENCE OF KeyPurposeId`, `2.5.29.37`).
type ExtKeyUsageExt = Vec<ObjectIdentifier>;

/// KeyUsage bit index for `digitalSignature` (bit 0).
pub const KEY_USAGE_DIGITAL_SIGNATURE: usize = 0;
/// KeyUsage bit index for `contentCommitment` / `nonRepudiation` (bit 1).
pub const KEY_USAGE_CONTENT_COMMITMENT: usize = 1;
/// KeyUsage bit index for `keyCertSign` (bit 5).
pub const KEY_USAGE_KEY_CERT_SIGN: usize = 5;
/// KeyUsage bit index for `cRLSign` (bit 6).
pub const KEY_USAGE_CRL_SIGN: usize = 6;

/// RFC 5035 `ESSCertIDv2` (`SEQUENCE { hashAlgorithm AlgorithmIdentifier OPTIONAL, certHash OCTET STRING }`).
#[derive(Clone, Debug, PartialEq, Eq, Sequence)]
struct EssCertIdV2 {
    hash_algorithm: AlgorithmIdentifierOwned,
    cert_hash: OctetString,
}

/// RFC 5035 `SigningCertificateV2` (`SEQUENCE { certs SEQUENCE OF ESSCertIDv2 }`).
#[derive(Clone, Debug, PartialEq, Eq, Sequence)]
struct SigningCertificateV2 {
    certs: Vec<EssCertIdV2>,
}

/// Parsed Russian UKEP subject identity extracted from an X.509 certificate.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GostSubjectIdentity {
    /// Common Name (`2.5.4.3`).
    pub common_name: Option<String>,
    /// Title / role (`2.5.4.12`, e.g. notary indicator).
    pub title: Option<String>,
    /// Individual INN (`1.2.643.3.131.1.1`).
    pub inn_fl: Option<String>,
    /// Legal entity INN (`1.2.643.100.4`).
    pub inn_ul: Option<String>,
    /// OGRN (`1.2.643.100.1`).
    pub ogrn: Option<String>,
    /// SNILS (`1.2.643.100.3`).
    pub snils: Option<String>,
    /// Certificate serial number in lowercase hex.
    pub serial_hex: String,
    /// Certificate `notBefore` Unix timestamp (seconds).
    pub not_before_unix: u64,
    /// Certificate `notAfter` Unix timestamp (seconds).
    pub not_after_unix: u64,
    /// CA-signed X.509 `ExtendedKeyUsage` (`2.5.29.37`) OID strings present on the certificate.
    #[serde(default)]
    pub extended_key_usages: Vec<String>,
}

/// Extracts Russian Mintcifry/TK26 subject attributes (INN FL/UL, OGRN, SNILS, CN, Title) and
/// CA-signed `ExtendedKeyUsage` OIDs from an X.509 certificate.
pub fn extract_subject_identity(
    cert: &Certificate,
) -> Result<GostSubjectIdentity, CryptoGostError> {
    let extended_key_usages = if let Some(ext) = find_extension(cert, OID_EXT_EXTENDED_KEY_USAGE) {
        let eku = ExtKeyUsageExt::from_der(ext.extn_value.as_bytes()).map_err(|err| {
            CryptoGostError::GostSignatureInvalid(format!(
                "malformed ExtendedKeyUsage extension: {err}"
            ))
        })?;
        eku.iter().map(ToString::to_string).collect()
    } else {
        Vec::new()
    };

    let mut id = GostSubjectIdentity {
        common_name: None,
        title: None,
        inn_fl: None,
        inn_ul: None,
        ogrn: None,
        snils: None,
        serial_hex: hex::encode(cert.tbs_certificate.serial_number.as_bytes()),
        not_before_unix: cert
            .tbs_certificate
            .validity
            .not_before
            .to_unix_duration()
            .as_secs(),
        not_after_unix: cert
            .tbs_certificate
            .validity
            .not_after
            .to_unix_duration()
            .as_secs(),
        extended_key_usages,
    };

    for rdn in &cert.tbs_certificate.subject.0 {
        for atv in rdn.0.iter() {
            let oid_str = atv.oid.to_string();
            let val_str = decode_x509_attr_string(&atv.value);
            match oid_str.as_str() {
                OID_COMMON_NAME => id.common_name = val_str,
                OID_TITLE => id.title = val_str,
                OID_INN_FL => id.inn_fl = val_str,
                OID_INN_UL => id.inn_ul = val_str,
                OID_OGRN => id.ogrn = val_str,
                OID_SNILS => id.snils = val_str,
                _ => {}
            }
        }
    }

    Ok(id)
}

fn decode_x509_attr_string(any: &Any) -> Option<String> {
    std::str::from_utf8(any.value()).ok().map(str::to_owned)
}

/// Extracts a `GostPublicKey` from an X.509 certificate's `SubjectPublicKeyInfo`.
pub(crate) fn extract_gost_public_key(
    cert: &Certificate,
) -> Result<GostPublicKey, CryptoGostError> {
    let spki = &cert.tbs_certificate.subject_public_key_info;
    let alg_oid = spki.algorithm.oid.to_string();
    if alg_oid != OID_GOST3410_2012_256 && alg_oid != OID_GOST3410_2012_512 {
        return Err(CryptoGostError::GostSignatureInvalid(format!(
            "unsupported public key OID '{alg_oid}' (expected GOST R 34.10-2012)"
        )));
    }

    let params_any = spki.algorithm.parameters.as_ref().ok_or_else(|| {
        CryptoGostError::GostSignatureInvalid("GOST SPKI missing curve parameters".to_owned())
    })?;
    let gost_params = Gost3410PublicKeyParams::from_der(&params_any.to_der().map_err(|e| {
        CryptoGostError::GostSignatureInvalid(format!("failed to encode SPKI params: {e}"))
    })?)
    .map_err(|e| {
        CryptoGostError::GostSignatureInvalid(format!("invalid GOST SPKI parameters: {e}"))
    })?;

    let curve = GostCurve::from_param_oid(&gost_params.public_key_param_set.to_string())
        .ok_or_else(|| {
            CryptoGostError::GostSignatureInvalid(format!(
                "unsupported GOST curve OID '{}'",
                gost_params.public_key_param_set
            ))
        })?;

    let expected_coord_bytes = if alg_oid == OID_GOST3410_2012_512 {
        64
    } else {
        32
    };
    if curve.coord_bytes() != expected_coord_bytes {
        return Err(CryptoGostError::GostSignatureInvalid(format!(
            "GOST SPKI algorithm OID '{alg_oid}' incompatible with curve '{}'",
            gost_params.public_key_param_set
        )));
    }
    if let Some(ref digest_oid) = gost_params.digest_param_set {
        let d_str = digest_oid.to_string();
        if d_str != curve.digest_oid() {
            return Err(CryptoGostError::GostSignatureInvalid(format!(
                "GOST SPKI digestParamSet '{d_str}' incompatible with curve (expected '{}')",
                curve.digest_oid()
            )));
        }
    }

    let bit_bytes = spki.subject_public_key.raw_bytes();
    // Per RFC 4491 / RFC 9215, BIT STRING contains an OCTET STRING of `x_le || y_le`.
    let raw_le_xy = if let Ok(oct) = OctetString::from_der(bit_bytes) {
        oct.as_bytes().to_vec()
    } else {
        bit_bytes.to_vec()
    };

    Ok(GostPublicKey { curve, raw_le_xy })
}

fn find_extension<'a>(
    cert: &'a Certificate,
    oid_str: &str,
) -> Option<&'a x509_cert::ext::Extension> {
    let exts = cert.tbs_certificate.extensions.as_ref()?;
    exts.iter().find(|ext| ext.extn_id.to_string() == oid_str)
}

fn parse_basic_constraints(
    cert: &Certificate,
) -> Result<Option<BasicConstraintsExt>, CryptoGostError> {
    let Some(ext) = find_extension(cert, OID_EXT_BASIC_CONSTRAINTS) else {
        return Ok(None);
    };
    let bc = BasicConstraintsExt::from_der(ext.extn_value.as_bytes()).map_err(|err| {
        CryptoGostError::GostSignatureInvalid(format!(
            "malformed BasicConstraints extension: {err}"
        ))
    })?;
    Ok(Some(bc))
}

/// Checks whether a certificate's `KeyUsage` extension (`2.5.29.15`) has `bit_index` set.
/// Returns `Ok(None)` if the `KeyUsage` extension is absent.
pub(crate) fn cert_has_key_usage_bit(
    cert: &Certificate,
    bit_index: usize,
) -> Result<Option<bool>, CryptoGostError> {
    let Some(ext) = find_extension(cert, OID_EXT_KEY_USAGE) else {
        return Ok(None);
    };
    let bs = BitString::from_der(ext.extn_value.as_bytes()).map_err(|err| {
        CryptoGostError::GostSignatureInvalid(format!("malformed KeyUsage extension: {err}"))
    })?;
    let bytes = bs.raw_bytes();
    let total_bits = bytes
        .len()
        .saturating_mul(8)
        .saturating_sub(usize::from(bs.unused_bits()));
    if bit_index >= total_bits {
        return Ok(Some(false));
    }
    let byte = bytes[bit_index / 8];
    let mask = 0x80u8 >> (bit_index % 8);
    Ok(Some((byte & mask) != 0))
}

/// Checks whether a certificate's `ExtendedKeyUsage` extension (`2.5.29.37`) contains `target_oid`.
pub(crate) fn cert_has_eku(cert: &Certificate, target_oid: &str) -> Result<bool, CryptoGostError> {
    let Some(ext) = find_extension(cert, OID_EXT_EXTENDED_KEY_USAGE) else {
        return Ok(false);
    };
    let eku = ExtKeyUsageExt::from_der(ext.extn_value.as_bytes()).map_err(|err| {
        CryptoGostError::GostSignatureInvalid(format!(
            "malformed ExtendedKeyUsage extension: {err}"
        ))
    })?;
    Ok(eku.iter().any(|oid| oid.to_string() == target_oid))
}

fn check_cert_validity_at(
    cert: &Certificate,
    at_time_unix: u64,
    role: &str,
) -> Result<(), CryptoGostError> {
    let not_before = cert
        .tbs_certificate
        .validity
        .not_before
        .to_unix_duration()
        .as_secs();
    let not_after = cert
        .tbs_certificate
        .validity
        .not_after
        .to_unix_duration()
        .as_secs();
    if not_before > not_after || at_time_unix < not_before || at_time_unix > not_after {
        return Err(CryptoGostError::GostSignatureInvalid(format!(
            "{role} certificate not valid at T_sig={at_time_unix} (valid {not_before}..={not_after})"
        )));
    }
    Ok(())
}

fn check_ca_constraints(
    ca_cert: &Certificate,
    intermediates_below: usize,
    require_explicit_key_usage: bool,
    role: &str,
) -> Result<(), CryptoGostError> {
    let bc = parse_basic_constraints(ca_cert)?.ok_or_else(|| {
        CryptoGostError::GostSignatureInvalid(format!(
            "{role} certificate missing mandatory BasicConstraints extension"
        ))
    })?;
    if !bc.is_ca {
        return Err(CryptoGostError::GostSignatureInvalid(format!(
            "{role} certificate BasicConstraints cA is false (not authorized to sign certificates)"
        )));
    }
    if let Some(max_len) = bc.path_len_constraint
        && intermediates_below > usize::try_from(max_len).unwrap_or(usize::MAX)
    {
        return Err(CryptoGostError::GostSignatureInvalid(format!(
            "{role} certificate pathLenConstraint={max_len} violated (intermediates below={intermediates_below})"
        )));
    }

    match cert_has_key_usage_bit(ca_cert, KEY_USAGE_KEY_CERT_SIGN)? {
        Some(true) => Ok(()),
        Some(false) => Err(CryptoGostError::GostSignatureInvalid(format!(
            "{role} certificate KeyUsage lacks keyCertSign bit"
        ))),
        None if require_explicit_key_usage => Err(CryptoGostError::GostSignatureInvalid(format!(
            "{role} certificate missing KeyUsage extension with keyCertSign"
        ))),
        None => Ok(()),
    }
}

/// Verifies that `leaf_cert_der` is cryptographically signed by one of `trusted_roots_der`
/// (either directly as a trusted self-signed root or via an intermediate chain) at trusted
/// timestamp `at_time_unix`, enforcing validity windows, `BasicConstraints` (`cA == true`,
/// `pathLenConstraint`), and `KeyUsage` (`keyCertSign`) on every issuing CA in the chain.
pub fn verify_cert_chain_gost(
    leaf_cert_der: &[u8],
    intermediates_der: &[Vec<u8>],
    trusted_roots_der: &[Vec<u8>],
    at_time_unix: u64,
) -> Result<GostSubjectIdentity, CryptoGostError> {
    let (id, _) = verify_cert_chain_gost_with_issuer(
        leaf_cert_der,
        intermediates_der,
        trusted_roots_der,
        at_time_unix,
    )?;
    Ok(id)
}

/// Same as `verify_cert_chain_gost`, additionally returning the DER bytes of the leaf
/// certificate's direct issuing CA (used by RFC 6960 OCSP `CertID` verification).
pub(crate) fn verify_cert_chain_gost_with_issuer(
    leaf_cert_der: &[u8],
    intermediates_der: &[Vec<u8>],
    trusted_roots_der: &[Vec<u8>],
    at_time_unix: u64,
) -> Result<(GostSubjectIdentity, Vec<u8>), CryptoGostError> {
    if trusted_roots_der.is_empty() {
        return Err(CryptoGostError::GostSignatureInvalid(
            "trusted roots list is empty".to_owned(),
        ));
    }

    let leaf = Certificate::from_der(leaf_cert_der).map_err(|err| {
        CryptoGostError::GostSignatureInvalid(format!("invalid leaf X.509 DER: {err}"))
    })?;
    check_cert_validity_at(&leaf, at_time_unix, "leaf")?;

    let mut roots = Vec::with_capacity(trusted_roots_der.len());
    for root_bytes in trusted_roots_der {
        let cert = Certificate::from_der(root_bytes).map_err(|err| {
            CryptoGostError::GostSignatureInvalid(format!("invalid trusted root DER: {err}"))
        })?;
        roots.push((root_bytes.as_slice(), cert));
    }

    let mut inters = Vec::with_capacity(intermediates_der.len());
    for inter_bytes in intermediates_der {
        let cert = Certificate::from_der(inter_bytes).map_err(|err| {
            CryptoGostError::GostSignatureInvalid(format!("invalid intermediate cert DER: {err}"))
        })?;
        inters.push((inter_bytes.as_slice(), cert));
    }

    // Walk chain up to 8 links (per ADR-035 AIA ceiling).
    let mut current = leaf.clone();
    let mut current_der = leaf_cert_der.to_vec();
    let mut visited: Vec<Vec<u8>> = vec![leaf_cert_der.to_vec()];
    let mut direct_issuer_der: Option<Vec<u8>> = None;
    let mut last_rejection_reason: Option<String> = None;

    for depth in 0..8usize {
        // Check trusted roots.
        for (root_der, root_cert) in &roots {
            if current_der.as_slice() == *root_der {
                check_cert_validity_at(root_cert, at_time_unix, "trusted root")?;
                verify_x509_cert_signature(&current, root_cert)?;
                if depth > 0 {
                    check_ca_constraints(root_cert, depth - 1, false, "trusted root CA")?;
                }
                let issuer_der = direct_issuer_der.unwrap_or_else(|| (*root_der).to_vec());
                return Ok((extract_subject_identity(&leaf)?, issuer_der));
            }
            if current.tbs_certificate.issuer == root_cert.tbs_certificate.subject
                && verify_x509_cert_signature(&current, root_cert).is_ok()
            {
                if let Err(err) = check_cert_validity_at(root_cert, at_time_unix, "trusted root") {
                    last_rejection_reason = Some(err.to_string());
                    continue;
                }
                if let Err(err) = check_ca_constraints(root_cert, depth, false, "trusted root CA") {
                    last_rejection_reason = Some(err.to_string());
                    continue;
                }
                let issuer_der = direct_issuer_der.unwrap_or_else(|| (*root_der).to_vec());
                return Ok((extract_subject_identity(&leaf)?, issuer_der));
            }
        }

        // Otherwise find a valid issuing CA in intermediates.
        let mut chosen: Option<(Vec<u8>, Certificate)> = None;
        for (cand_der, cand_cert) in &inters {
            if visited.iter().any(|v| v.as_slice() == *cand_der) {
                continue;
            }
            if cand_cert.tbs_certificate.subject != current.tbs_certificate.issuer {
                continue;
            }
            if verify_x509_cert_signature(&current, cand_cert).is_err() {
                continue;
            }
            if let Err(err) = check_cert_validity_at(cand_cert, at_time_unix, "intermediate CA") {
                last_rejection_reason = Some(err.to_string());
                continue;
            }
            if let Err(err) = check_ca_constraints(cand_cert, depth, true, "intermediate CA") {
                last_rejection_reason = Some(err.to_string());
                continue;
            }
            chosen = Some(((*cand_der).to_vec(), cand_cert.clone()));
            break;
        }

        match chosen {
            Some((parent_der, parent)) => {
                if direct_issuer_der.is_none() {
                    direct_issuer_der = Some(parent_der.clone());
                }
                visited.push(parent_der.clone());
                current_der = parent_der;
                current = parent;
            }
            None => {
                let reason = last_rejection_reason.unwrap_or_else(|| {
                    "certificate chain does not terminate at any trusted Mintcifry/FNS root"
                        .to_owned()
                });
                return Err(CryptoGostError::GostSignatureInvalid(reason));
            }
        }
    }

    Err(CryptoGostError::GostSignatureInvalid(
        "certificate chain exceeded maximum depth of 8 links".to_owned(),
    ))
}

fn verify_x509_cert_signature(
    child: &Certificate,
    issuer: &Certificate,
) -> Result<(), CryptoGostError> {
    let issuer_pubkey = extract_gost_public_key(issuer)?;
    let tbs_der = child.tbs_certificate.to_der().map_err(|err| {
        CryptoGostError::GostSignatureInvalid(format!("failed to encode TBS certificate: {err}"))
    })?;
    let digest: Vec<u8> = match issuer_pubkey.curve.coord_bytes() {
        32 => streebog_256(&tbs_der).to_vec(),
        _ => streebog_512(&tbs_der).to_vec(),
    };
    let sig_bytes = child.signature.raw_bytes();
    verify_gost_digest_signature(&issuer_pubkey, &digest, sig_bytes)
}

// ============================================================================
// Detached `CAdES-BES` Verification & Deterministic Builder
// ============================================================================

/// Result of verifying a detached GOST `CAdES-BES` signature over raw untouched bytes.
#[derive(Debug, Clone)]
pub struct VerifiedCadesBes {
    /// Extracted Russian UKEP subject identity of the signer.
    pub signer_identity: GostSubjectIdentity,
    /// Raw DER bytes of the matched signer X.509 certificate.
    pub signer_cert_der: Vec<u8>,
    /// Raw GOST signature value bytes (`s_be || r_be`).
    pub signature_value: Vec<u8>,
    /// Lowercase hex Streebog digest of the untouched input content bytes.
    pub content_digest_hex: String,
    /// Curve parameter set used by the signer.
    pub curve: GostCurve,
    /// Digest algorithm OID (`1.2.643.7.1.1.2.2` or `.2.3`).
    pub digest_alg_oid: String,
    /// Parsed `SignedData` structure (for downstream `CAdES-X Long Type 1` / `CAdES-A` enrichment).
    pub signed_data: SignedData,
}

/// Verifies a detached GOST R 34.10-2012 / Streebog `CAdES-BES` signature (`cades_bes_der`)
/// strictly over the exact raw `content_bytes` (e.g. `windows-1251` without re-encoding),
/// enforcing the mandatory `signing-certificate-v2` attribute.
pub fn verify_cades_bes_detached(
    content_bytes: &[u8],
    cades_bes_der: &[u8],
) -> Result<VerifiedCadesBes, CryptoGostError> {
    let content_info = ContentInfo::from_der(cades_bes_der).map_err(|err| {
        CryptoGostError::GostSignatureInvalid(format!("invalid CMS ContentInfo DER: {err}"))
    })?;

    if content_info.content_type.to_string() != OID_ID_SIGNED_DATA {
        return Err(CryptoGostError::GostSignatureInvalid(format!(
            "expected CMS SignedData OID {OID_ID_SIGNED_DATA}, got {}",
            content_info.content_type
        )));
    }

    let sd_bytes = content_info.content.to_der().map_err(|err| {
        CryptoGostError::GostSignatureInvalid(format!("failed to extract SignedData bytes: {err}"))
    })?;
    let signed_data = SignedData::from_der(&sd_bytes).map_err(|err| {
        CryptoGostError::GostSignatureInvalid(format!("invalid CMS SignedData DER: {err}"))
    })?;

    if signed_data.encap_content_info.econtent.is_some() {
        return Err(CryptoGostError::GostSignatureInvalid(
            "expected detached CAdES-BES signature (encapsulated content must be absent)"
                .to_owned(),
        ));
    }

    let signer_info = signed_data.signer_infos.0.iter().next().ok_or_else(|| {
        CryptoGostError::GostSignatureInvalid("CMS SignedData has no SignerInfo".to_owned())
    })?;

    let digest_alg_oid = signer_info.digest_alg.oid.to_string();
    let is_streebog_512 = match digest_alg_oid.as_str() {
        OID_STREEBOG_256 => false,
        OID_STREEBOG_512 => true,
        other => {
            return Err(CryptoGostError::GostSignatureInvalid(format!(
                "unsupported digest OID '{other}' (expected Streebog-256 or Streebog-512)"
            )));
        }
    };

    let sig_alg_oid = signer_info.signature_algorithm.oid.to_string();
    let expected_sig_oids = if is_streebog_512 {
        [OID_GOST3410_2012_512, OID_GOST3410_2012_512_SIG]
    } else {
        [OID_GOST3410_2012_256, OID_GOST3410_2012_256_SIG]
    };
    if !expected_sig_oids.contains(&sig_alg_oid.as_str()) {
        return Err(CryptoGostError::GostSignatureInvalid(format!(
            "signature algorithm OID '{sig_alg_oid}' incompatible with digest '{digest_alg_oid}'"
        )));
    }

    let signer_cert = find_signer_certificate(&signed_data, signer_info)?;
    let signer_cert_der = signer_cert.to_der().map_err(|err| {
        CryptoGostError::GostSignatureInvalid(format!(
            "failed to encode signer certificate DER: {err}"
        ))
    })?;
    let pubkey = extract_gost_public_key(&signer_cert)?;

    // Compute Streebog digest over exact raw untouched content_bytes.
    let expected_content_digest: Vec<u8> = if is_streebog_512 {
        streebog_512(content_bytes).to_vec()
    } else {
        streebog_256(content_bytes).to_vec()
    };

    let signed_attrs = signer_info.signed_attrs.as_ref().ok_or_else(|| {
        CryptoGostError::GostSignatureInvalid(
            "CAdES-BES requires signedAttrs (messageDigest + signing-certificate-v2)".to_owned(),
        )
    })?;

    let mut saw_content_type = false;
    let mut saw_message_digest = false;
    let mut saw_signing_cert_v2 = false;

    for attr in signed_attrs.iter() {
        let oid = attr.oid.to_string();
        match oid.as_str() {
            OID_CONTENT_TYPE => {
                saw_content_type = true;
            }
            OID_MESSAGE_DIGEST => {
                let first_val = attr.values.iter().next().ok_or_else(|| {
                    CryptoGostError::GostSignatureInvalid(
                        "messageDigest attribute has no value".to_owned(),
                    )
                })?;
                let md_oct = OctetString::from_der(&first_val.to_der().map_err(|e| {
                    CryptoGostError::GostSignatureInvalid(format!(
                        "failed to encode messageDigest value: {e}"
                    ))
                })?)
                .map_err(|e| {
                    CryptoGostError::GostSignatureInvalid(format!(
                        "invalid messageDigest OCTET STRING: {e}"
                    ))
                })?;
                if !bool::from(md_oct.as_bytes().ct_eq(&expected_content_digest)) {
                    return Err(CryptoGostError::GostSignatureInvalid(
                        "CMS messageDigest does not match Streebog digest of raw content bytes"
                            .to_owned(),
                    ));
                }
                saw_message_digest = true;
            }
            OID_SIGNING_CERTIFICATE_V2 => {
                let first_val = attr.values.iter().next().ok_or_else(|| {
                    CryptoGostError::GostSignatureInvalid(
                        "signing-certificate-v2 attribute has no value".to_owned(),
                    )
                })?;
                let sc_v2 = SigningCertificateV2::from_der(&first_val.to_der().map_err(|e| {
                    CryptoGostError::GostSignatureInvalid(format!(
                        "failed to encode signing-certificate-v2 value: {e}"
                    ))
                })?)
                .map_err(|e| {
                    CryptoGostError::GostSignatureInvalid(format!(
                        "invalid signing-certificate-v2 ASN.1: {e}"
                    ))
                })?;
                let ess = sc_v2.certs.first().ok_or_else(|| {
                    CryptoGostError::GostSignatureInvalid(
                        "signing-certificate-v2 contains empty cert list".to_owned(),
                    )
                })?;
                let expected_cert_hash: Vec<u8> = match ess.hash_algorithm.oid.to_string().as_str()
                {
                    OID_STREEBOG_256 => streebog_256(&signer_cert_der).to_vec(),
                    OID_STREEBOG_512 => streebog_512(&signer_cert_der).to_vec(),
                    other => {
                        return Err(CryptoGostError::GostSignatureInvalid(format!(
                            "signing-certificate-v2 uses non-Streebog hash OID '{other}'"
                        )));
                    }
                };
                if !bool::from(ess.cert_hash.as_bytes().ct_eq(&expected_cert_hash)) {
                    return Err(CryptoGostError::GostSignatureInvalid(
                        "signing-certificate-v2 certHash does not match signer certificate"
                            .to_owned(),
                    ));
                }
                saw_signing_cert_v2 = true;
            }
            _ => {}
        }
    }

    if !saw_content_type || !saw_message_digest || !saw_signing_cert_v2 {
        return Err(CryptoGostError::GostSignatureInvalid(format!(
            "missing mandatory CAdES-BES signed attributes (contentType={saw_content_type}, messageDigest={saw_message_digest}, signingCertV2={saw_signing_cert_v2})"
        )));
    }

    // Per RFC 5652 §5.4, compute digest over DER encoding of signedAttrs with EXPLICIT SET tag (0x31).
    let signed_attrs_set_der = signed_attrs.to_der().map_err(|err| {
        CryptoGostError::GostSignatureInvalid(format!("failed to DER-encode signedAttrs: {err}"))
    })?;
    let attrs_digest: Vec<u8> = if is_streebog_512 {
        streebog_512(&signed_attrs_set_der).to_vec()
    } else {
        streebog_256(&signed_attrs_set_der).to_vec()
    };

    let sig_bytes = signer_info.signature.as_bytes();
    verify_gost_digest_signature(&pubkey, &attrs_digest, sig_bytes)?;

    let signer_identity = extract_subject_identity(&signer_cert)?;

    Ok(VerifiedCadesBes {
        signer_identity,
        signer_cert_der,
        signature_value: sig_bytes.to_vec(),
        content_digest_hex: hex::encode(&expected_content_digest),
        curve: pubkey.curve,
        digest_alg_oid,
        signed_data,
    })
}

pub(crate) fn find_signer_certificate(
    signed_data: &SignedData,
    signer_info: &SignerInfo,
) -> Result<Certificate, CryptoGostError> {
    let certs = signed_data.certificates.as_ref().ok_or_else(|| {
        CryptoGostError::GostSignatureInvalid(
            "CMS SignedData missing embedded certificates".to_owned(),
        )
    })?;

    for choice in certs.0.iter() {
        if let CertificateChoices::Certificate(cert) = choice {
            match &signer_info.sid {
                SignerIdentifier::IssuerAndSerialNumber(ias) => {
                    if cert.tbs_certificate.issuer == ias.issuer
                        && cert.tbs_certificate.serial_number == ias.serial_number
                    {
                        return Ok(cert.clone());
                    }
                }
                SignerIdentifier::SubjectKeyIdentifier(_) => {
                    return Ok(cert.clone());
                }
            }
        }
    }

    Err(CryptoGostError::GostSignatureInvalid(
        "signer certificate not found in CMS SignedData".to_owned(),
    ))
}

/// Extension options when constructing a GOST X.509 v3 certificate.
#[derive(Debug, Clone)]
pub struct GostCertExtensions {
    /// Whether `BasicConstraints` sets `cA = true` (`None` omits `BasicConstraints` extension).
    pub is_ca: Option<bool>,
    /// Optional `pathLenConstraint` inside `BasicConstraints`.
    pub path_len_constraint: Option<u32>,
    /// Optional `KeyUsage` bit indices to set (e.g. `KEY_USAGE_KEY_CERT_SIGN`).
    pub key_usage_bits: Option<Vec<usize>>,
    /// Optional `ExtendedKeyUsage` OID strings (e.g. `OID_EKU_TIME_STAMPING`).
    pub extended_key_usage_oids: Vec<String>,
    /// Whether to include explicit `digestParamSet` in SPKI parameters (`false` omits it per
    /// RFC 9215 §4.2 for `256-paramSetA` and 512-bit curves).
    pub include_spki_digest_param: bool,
}

impl GostCertExtensions {
    /// Standard CA certificate extensions (`BasicConstraints(cA=true)`, `KeyUsage(keyCertSign | cRLSign)`).
    #[must_use]
    pub fn ca(path_len_constraint: Option<u32>) -> Self {
        Self {
            is_ca: Some(true),
            path_len_constraint,
            key_usage_bits: Some(vec![KEY_USAGE_KEY_CERT_SIGN, KEY_USAGE_CRL_SIGN]),
            extended_key_usage_oids: Vec::new(),
            include_spki_digest_param: false,
        }
    }

    /// Standard end-entity UKEP signer extensions (`BasicConstraints(cA=false)`, `digitalSignature | contentCommitment`).
    #[must_use]
    pub fn end_entity() -> Self {
        Self {
            is_ca: Some(false),
            path_len_constraint: None,
            key_usage_bits: Some(vec![
                KEY_USAGE_DIGITAL_SIGNATURE,
                KEY_USAGE_CONTENT_COMMITMENT,
            ]),
            extended_key_usage_oids: Vec::new(),
            include_spki_digest_param: false,
        }
    }

    /// RFC 3161 TSA certificate extensions (`id-kp-timeStamping` EKU).
    #[must_use]
    pub fn tsa() -> Self {
        Self {
            is_ca: Some(false),
            path_len_constraint: None,
            key_usage_bits: Some(vec![
                KEY_USAGE_DIGITAL_SIGNATURE,
                KEY_USAGE_CONTENT_COMMITMENT,
            ]),
            extended_key_usage_oids: vec![OID_EKU_TIME_STAMPING.to_owned()],
            include_spki_digest_param: false,
        }
    }

    /// RFC 6960 OCSP responder certificate extensions (`id-kp-OCSPSigning` EKU).
    #[must_use]
    pub fn ocsp_responder() -> Self {
        Self {
            is_ca: Some(false),
            path_len_constraint: None,
            key_usage_bits: Some(vec![KEY_USAGE_DIGITAL_SIGNATURE]),
            extended_key_usage_oids: vec![OID_EKU_OCSP_SIGNING.to_owned()],
            include_spki_digest_param: false,
        }
    }

    /// Russian Federal Notary Chamber (ФНП) qualified notary UKEP extensions
    /// (`OID_EKU_NOTARY_FNP` `1.2.643.6.3.1.1`, `digitalSignature | contentCommitment`).
    #[must_use]
    pub fn notary() -> Self {
        Self {
            is_ca: Some(false),
            path_len_constraint: None,
            key_usage_bits: Some(vec![
                KEY_USAGE_DIGITAL_SIGNATURE,
                KEY_USAGE_CONTENT_COMMITMENT,
            ]),
            extended_key_usage_oids: vec![OID_EKU_NOTARY_FNP.to_owned()],
            include_spki_digest_param: false,
        }
    }
}

/// Builds an X.509 v3 certificate signed with a GOST R 34.10-2012 issuer keypair (useful for
/// deterministic self-contained tests and CA chains without external OpenSSL/CryptoPro).
/// Self-signed certificates (`subject_attrs == issuer_attrs`) automatically receive CA extensions;
/// issued certificates receive end-entity extensions.
#[allow(clippy::too_many_arguments)]
pub fn build_gost_x509_cert(
    subject_attrs: &[(&str, &str)],
    issuer_attrs: &[(&str, &str)],
    serial_bytes: &[u8],
    not_before_unix: u64,
    not_after_unix: u64,
    subject_pubkey: &GostPublicKey,
    issuer_keypair: &GostKeyPair,
) -> Result<Vec<u8>, CryptoGostError> {
    let ext = if subject_attrs == issuer_attrs {
        GostCertExtensions::ca(None)
    } else {
        GostCertExtensions::end_entity()
    };
    build_gost_x509_cert_with_ext(
        subject_attrs,
        issuer_attrs,
        serial_bytes,
        not_before_unix,
        not_after_unix,
        subject_pubkey,
        issuer_keypair,
        &ext,
    )
}

/// Builds an X.509 v3 GOST R 34.10-2012 certificate with explicit X.509 v3 extensions and
/// RFC 9215 SPKI parameter encoding control.
#[allow(clippy::too_many_arguments)]
pub fn build_gost_x509_cert_with_ext(
    subject_attrs: &[(&str, &str)],
    issuer_attrs: &[(&str, &str)],
    serial_bytes: &[u8],
    not_before_unix: u64,
    not_after_unix: u64,
    subject_pubkey: &GostPublicKey,
    issuer_keypair: &GostKeyPair,
    ext_opts: &GostCertExtensions,
) -> Result<Vec<u8>, CryptoGostError> {
    let subject = build_x509_name(subject_attrs)?;
    let issuer = build_x509_name(issuer_attrs)?;

    let include_digest = ext_opts.include_spki_digest_param
        || matches!(
            subject_pubkey.curve,
            GostCurve::Rfc7091Test256 | GostCurve::CryptoPro256ParamSetA
        );
    let params_der = Gost3410PublicKeyParams {
        public_key_param_set: parse_oid(subject_pubkey.curve.param_oid())?,
        digest_param_set: if include_digest {
            Some(parse_oid(subject_pubkey.curve.digest_oid())?)
        } else {
            None
        },
    }
    .to_der()
    .map_err(|e| CryptoGostError::GostSignatureInvalid(format!("SPKI params encode error: {e}")))?;

    let spki_alg = AlgorithmIdentifierOwned {
        oid: parse_oid(subject_pubkey.curve.pubkey_oid())?,
        parameters: Some(Any::from_der(&params_der).map_err(|e| {
            CryptoGostError::GostSignatureInvalid(format!("SPKI Any decode error: {e}"))
        })?),
    };

    let pubkey_oct = OctetString::new(subject_pubkey.raw_le_xy.clone()).map_err(|e| {
        CryptoGostError::GostSignatureInvalid(format!("pubkey OctetString error: {e}"))
    })?;
    let pubkey_oct_der = pubkey_oct.to_der().map_err(|e| {
        CryptoGostError::GostSignatureInvalid(format!("pubkey OctetString DER error: {e}"))
    })?;

    let spki = SubjectPublicKeyInfoOwned {
        algorithm: spki_alg,
        subject_public_key: BitString::from_bytes(&pubkey_oct_der).map_err(|e| {
            CryptoGostError::GostSignatureInvalid(format!("SPKI BitString error: {e}"))
        })?,
    };

    let sig_alg = AlgorithmIdentifierOwned {
        oid: parse_oid(issuer_keypair.public.curve.signature_alg_oid())?,
        parameters: None,
    };

    let nb = GeneralizedTime::from_unix_duration(std::time::Duration::from_secs(not_before_unix))
        .map_err(|e| {
        CryptoGostError::GostSignatureInvalid(format!("invalid notBefore: {e}"))
    })?;
    let na = GeneralizedTime::from_unix_duration(std::time::Duration::from_secs(not_after_unix))
        .map_err(|e| CryptoGostError::GostSignatureInvalid(format!("invalid notAfter: {e}")))?;

    let serial = SerialNumber::new(serial_bytes).map_err(|e| {
        CryptoGostError::GostSignatureInvalid(format!("invalid serial number: {e}"))
    })?;

    let mut exts: Vec<x509_cert::ext::Extension> = Vec::new();
    if let Some(is_ca) = ext_opts.is_ca {
        let bc_der = BasicConstraintsExt {
            is_ca,
            path_len_constraint: ext_opts.path_len_constraint,
        }
        .to_der()
        .map_err(|e| {
            CryptoGostError::GostSignatureInvalid(format!("BasicConstraints DER encode error: {e}"))
        })?;
        exts.push(x509_cert::ext::Extension {
            extn_id: parse_oid(OID_EXT_BASIC_CONSTRAINTS)?,
            critical: is_ca,
            extn_value: OctetString::new(bc_der).map_err(|e| {
                CryptoGostError::GostSignatureInvalid(format!("BasicConstraints oct error: {e}"))
            })?,
        });
    }
    if let Some(ref bits) = ext_opts.key_usage_bits {
        let max_bit = bits.iter().copied().max().unwrap_or(0);
        let num_bytes = (max_bit / 8) + 1;
        let mut raw = vec![0u8; num_bytes];
        for &b in bits {
            raw[b / 8] |= 0x80u8 >> (b % 8);
        }
        let unused_bits = u8::try_from(7 - (max_bit % 8)).unwrap_or(0);
        let ku_bs = BitString::new(unused_bits, raw).map_err(|e| {
            CryptoGostError::GostSignatureInvalid(format!("KeyUsage BitString error: {e}"))
        })?;
        let ku_der = ku_bs.to_der().map_err(|e| {
            CryptoGostError::GostSignatureInvalid(format!("KeyUsage DER encode error: {e}"))
        })?;
        exts.push(x509_cert::ext::Extension {
            extn_id: parse_oid(OID_EXT_KEY_USAGE)?,
            critical: true,
            extn_value: OctetString::new(ku_der).map_err(|e| {
                CryptoGostError::GostSignatureInvalid(format!("KeyUsage oct error: {e}"))
            })?,
        });
    }
    if !ext_opts.extended_key_usage_oids.is_empty() {
        let mut oids = Vec::with_capacity(ext_opts.extended_key_usage_oids.len());
        for s in &ext_opts.extended_key_usage_oids {
            oids.push(parse_oid(s)?);
        }
        let eku_der = oids.to_der().map_err(|e| {
            CryptoGostError::GostSignatureInvalid(format!("EKU DER encode error: {e}"))
        })?;
        exts.push(x509_cert::ext::Extension {
            extn_id: parse_oid(OID_EXT_EXTENDED_KEY_USAGE)?,
            critical: ext_opts
                .extended_key_usage_oids
                .iter()
                .any(|o| o == OID_EKU_TIME_STAMPING),
            extn_value: OctetString::new(eku_der).map_err(|e| {
                CryptoGostError::GostSignatureInvalid(format!("EKU oct error: {e}"))
            })?,
        });
    }

    let tbs = x509_cert::certificate::TbsCertificate {
        version: x509_cert::certificate::Version::V3,
        serial_number: serial,
        signature: sig_alg.clone(),
        issuer,
        validity: Validity {
            not_before: Time::GeneralTime(nb),
            not_after: Time::GeneralTime(na),
        },
        subject,
        subject_public_key_info: spki,
        issuer_unique_id: None,
        subject_unique_id: None,
        extensions: if exts.is_empty() { None } else { Some(exts) },
    };

    let tbs_der = tbs
        .to_der()
        .map_err(|e| CryptoGostError::GostSignatureInvalid(format!("TBS DER encode error: {e}")))?;
    let tbs_digest: Vec<u8> = match issuer_keypair.public.curve.coord_bytes() {
        32 => streebog_256(&tbs_der).to_vec(),
        _ => streebog_512(&tbs_der).to_vec(),
    };
    let sig = issuer_keypair.sign_digest_deterministic(&tbs_digest)?;

    let cert = Certificate {
        tbs_certificate: tbs,
        signature_algorithm: sig_alg,
        signature: BitString::from_bytes(&sig).map_err(|e| {
            CryptoGostError::GostSignatureInvalid(format!("cert sig BitString error: {e}"))
        })?,
    };

    cert.to_der()
        .map_err(|e| CryptoGostError::GostSignatureInvalid(format!("cert DER encode error: {e}")))
}

fn build_x509_name(attrs: &[(&str, &str)]) -> Result<Name, CryptoGostError> {
    let mut rdns = Vec::with_capacity(attrs.len());
    for &(oid_str, val_str) in attrs {
        let oid = parse_oid(oid_str)?;
        let utf8 = Utf8StringRef::new(val_str).map_err(|e| {
            CryptoGostError::GostSignatureInvalid(format!("invalid UTF8 subject value: {e}"))
        })?;
        let val_der = utf8.to_der().map_err(|e| {
            CryptoGostError::GostSignatureInvalid(format!("UTF8String DER error: {e}"))
        })?;
        let any_val = Any::from_der(&val_der).map_err(|e| {
            CryptoGostError::GostSignatureInvalid(format!("Any subject value error: {e}"))
        })?;
        let atv = x509_cert::attr::AttributeTypeAndValue {
            oid,
            value: any_val,
        };
        let mut set = SetOfVec::new();
        set.insert(atv)
            .map_err(|e| CryptoGostError::GostSignatureInvalid(format!("RDN insert error: {e}")))?;
        rdns.push(RelativeDistinguishedName(set));
    }
    Ok(RdnSequence(rdns))
}

/// Builds a standards-compliant detached GOST `CAdES-BES` CMS `ContentInfo` DER container over
/// raw `content_bytes` (including mandatory `contentType`, `messageDigest`, and
/// `signing-certificate-v2` signed attributes).
pub fn build_cades_bes_detached(
    content_bytes: &[u8],
    signer_cert_der: &[u8],
    signer_keypair: &GostKeyPair,
    extra_chain_certs_der: &[Vec<u8>],
) -> Result<Vec<u8>, CryptoGostError> {
    let signer_cert = Certificate::from_der(signer_cert_der).map_err(|e| {
        CryptoGostError::GostSignatureInvalid(format!("invalid signer cert DER: {e}"))
    })?;
    let curve = signer_keypair.public.curve;
    let is_512 = curve.coord_bytes() == 64;

    let content_digest: Vec<u8> = if is_512 {
        streebog_512(content_bytes).to_vec()
    } else {
        streebog_256(content_bytes).to_vec()
    };
    let cert_digest: Vec<u8> = if is_512 {
        streebog_512(signer_cert_der).to_vec()
    } else {
        streebog_256(signer_cert_der).to_vec()
    };

    let digest_alg = AlgorithmIdentifierOwned {
        oid: parse_oid(curve.digest_oid())?,
        parameters: None,
    };

    // 1. contentType attribute
    let id_data_oid = parse_oid(OID_ID_DATA)?;
    let ct_any =
        Any::from_der(&id_data_oid.to_der().map_err(|e| {
            CryptoGostError::GostSignatureInvalid(format!("id-data DER error: {e}"))
        })?)
        .map_err(|e| CryptoGostError::GostSignatureInvalid(format!("id-data Any error: {e}")))?;
    let mut ct_set = SetOfVec::new();
    ct_set
        .insert(ct_any)
        .map_err(|e| CryptoGostError::GostSignatureInvalid(format!("ct set error: {e}")))?;
    let ct_attr = Attribute {
        oid: parse_oid(OID_CONTENT_TYPE)?,
        values: ct_set,
    };

    // 2. messageDigest attribute
    let md_oct = OctetString::new(content_digest)
        .map_err(|e| CryptoGostError::GostSignatureInvalid(format!("md oct error: {e}")))?;
    let md_any =
        Any::from_der(&md_oct.to_der().map_err(|e| {
            CryptoGostError::GostSignatureInvalid(format!("md oct DER error: {e}"))
        })?)
        .map_err(|e| CryptoGostError::GostSignatureInvalid(format!("md Any error: {e}")))?;
    let mut md_set = SetOfVec::new();
    md_set
        .insert(md_any)
        .map_err(|e| CryptoGostError::GostSignatureInvalid(format!("md set error: {e}")))?;
    let md_attr = Attribute {
        oid: parse_oid(OID_MESSAGE_DIGEST)?,
        values: md_set,
    };

    // 3. signing-certificate-v2 attribute
    let sc_v2 = SigningCertificateV2 {
        certs: vec![EssCertIdV2 {
            hash_algorithm: digest_alg.clone(),
            cert_hash: OctetString::new(cert_digest).map_err(|e| {
                CryptoGostError::GostSignatureInvalid(format!("certHash oct error: {e}"))
            })?,
        }],
    };
    let sc_any = Any::from_der(&sc_v2.to_der().map_err(|e| {
        CryptoGostError::GostSignatureInvalid(format!("signing-cert-v2 DER error: {e}"))
    })?)
    .map_err(|e| {
        CryptoGostError::GostSignatureInvalid(format!("signing-cert-v2 Any error: {e}"))
    })?;
    let mut sc_set = SetOfVec::new();
    sc_set
        .insert(sc_any)
        .map_err(|e| CryptoGostError::GostSignatureInvalid(format!("sc set error: {e}")))?;
    let sc_attr = Attribute {
        oid: parse_oid(OID_SIGNING_CERTIFICATE_V2)?,
        values: sc_set,
    };

    let mut signed_attrs = SetOfVec::new();
    for attr in [ct_attr, md_attr, sc_attr] {
        signed_attrs.insert(attr).map_err(|e| {
            CryptoGostError::GostSignatureInvalid(format!("signedAttrs insert error: {e}"))
        })?;
    }

    let signed_attrs_der = signed_attrs.to_der().map_err(|e| {
        CryptoGostError::GostSignatureInvalid(format!("signedAttrs DER encode error: {e}"))
    })?;
    let attrs_digest: Vec<u8> = if is_512 {
        streebog_512(&signed_attrs_der).to_vec()
    } else {
        streebog_256(&signed_attrs_der).to_vec()
    };
    let signature_bytes = signer_keypair.sign_digest_deterministic(&attrs_digest)?;

    let sid = SignerIdentifier::IssuerAndSerialNumber(cms::cert::IssuerAndSerialNumber {
        issuer: signer_cert.tbs_certificate.issuer.clone(),
        serial_number: signer_cert.tbs_certificate.serial_number.clone(),
    });

    let signer_info = SignerInfo {
        version: CmsVersion::V1,
        sid,
        digest_alg: digest_alg.clone(),
        signed_attrs: Some(signed_attrs),
        signature_algorithm: AlgorithmIdentifierOwned {
            oid: parse_oid(curve.signature_alg_oid())?,
            parameters: None,
        },
        signature: OctetString::new(signature_bytes).map_err(|e| {
            CryptoGostError::GostSignatureInvalid(format!("sig OctetString error: {e}"))
        })?,
        unsigned_attrs: None,
    };

    let mut digest_algs = SetOfVec::new();
    digest_algs.insert(digest_alg).map_err(|e| {
        CryptoGostError::GostSignatureInvalid(format!("digest_algs insert error: {e}"))
    })?;

    let mut cert_choices = vec![CertificateChoices::Certificate(signer_cert)];
    for extra_der in extra_chain_certs_der {
        let extra = Certificate::from_der(extra_der).map_err(|e| {
            CryptoGostError::GostSignatureInvalid(format!("invalid extra chain cert DER: {e}"))
        })?;
        cert_choices.push(CertificateChoices::Certificate(extra));
    }
    let cert_set = CertificateSet(SetOfVec::try_from(cert_choices).map_err(|e| {
        CryptoGostError::GostSignatureInvalid(format!("CertificateSet build error: {e}"))
    })?);

    let mut signer_infos_set = SetOfVec::new();
    signer_infos_set.insert(signer_info).map_err(|e| {
        CryptoGostError::GostSignatureInvalid(format!("SignerInfos insert error: {e}"))
    })?;

    let signed_data = SignedData {
        version: CmsVersion::V1,
        digest_algorithms: digest_algs,
        encap_content_info: EncapsulatedContentInfo {
            econtent_type: id_data_oid,
            econtent: None,
        },
        certificates: Some(cert_set),
        crls: None,
        signer_infos: SignerInfos(signer_infos_set),
    };

    let sd_der = signed_data.to_der().map_err(|e| {
        CryptoGostError::GostSignatureInvalid(format!("SignedData DER encode error: {e}"))
    })?;
    let content_info = ContentInfo {
        content_type: parse_oid(OID_ID_SIGNED_DATA)?,
        content: Any::from_der(&sd_der).map_err(|e| {
            CryptoGostError::GostSignatureInvalid(format!("SignedData Any error: {e}"))
        })?,
    };

    content_info.to_der().map_err(|e| {
        CryptoGostError::GostSignatureInvalid(format!("ContentInfo DER encode error: {e}"))
    })
}
