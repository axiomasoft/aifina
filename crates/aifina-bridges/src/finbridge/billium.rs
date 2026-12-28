//! Billium producer contract (thin Layer-1 adapter over `axioma-integrations`).
use super::{FinBridgeProducerProfile, SubscriptionSource, adapters};
use crate::finbridge::FactError;
use aifina_core::{CurrencyCode, canonicalize_jcs_bytes};
use axioma_integrations::facts::FactTopic;
use serde::{Deserialize, Serialize};

pub(super) const FACT_SCHEMA_PREFIX: &str = "billium.accounting.fact.v";
const LEGACY_BASE: &str = "/api/v1/aifina";
const SELLER_PREFIX: &str = "/billium/v1/sellers/";
const SELLER_SUFFIX: &str = "/accounting";
const FACTS_SUFFIX: &str = "/facts";
const ARCHIVE_SUFFIX: &str = "/facts.jcs.ndjson";
const LEGACY_BALANCE_SUFFIX: &str = "/reconciliation/account-62";
const SELLER_BALANCE_SUFFIX: &str = "/reconciliation/subledger-balance";
const ACK_SUFFIX: &str = "/cursors/ack";

/// Versioned HTTP route profile for a single Billium subscription.
///
/// Switching route profiles preserves [`profile()`] identity schemas and
/// `billiumLegalDocId`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum BilliumRouteProfile {
    /// Historical `/api/v1/aifina` route family (no archive endpoint).
    #[default]
    #[serde(rename = "legacy_aifina_v1")]
    LegacyAifinaV1,
    /// Seller-scoped `/billium/v1/sellers/{sellerRef}/accounting` route family.
    #[serde(rename = "seller_accounting_v1")]
    SellerAccountingV1,
}

impl BilliumRouteProfile {
    /// Stable serialized identifier of this route profile.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LegacyAifinaV1 => "legacy_aifina_v1",
            Self::SellerAccountingV1 => "seller_accounting_v1",
        }
    }

    /// Parse an exact persisted route profile identifier.
    pub fn parse(id: &str) -> Result<Self, FactError> {
        match id {
            "legacy_aifina_v1" => Ok(Self::LegacyAifinaV1),
            "seller_accounting_v1" => Ok(Self::SellerAccountingV1),
            _ => Err(FactError::Contract(format!(
                "unknown Billium route profile: {id}"
            ))),
        }
    }

    /// Base path for all operations under this profile.
    pub fn base_path(self, seller_ref: &str) -> Result<String, FactError> {
        match self {
            Self::LegacyAifinaV1 => Ok(LEGACY_BASE.to_owned()),
            Self::SellerAccountingV1 => {
                validate_seller_ref(seller_ref)?;
                Ok(format!("{SELLER_PREFIX}{seller_ref}{SELLER_SUFFIX}"))
            }
        }
    }

    /// Exact GET target for a signed facts page.
    pub fn facts_target(
        self,
        seller_ref: &str,
        after_cursor: i64,
        limit: u8,
    ) -> Result<String, FactError> {
        validate_page_bounds(after_cursor, limit)?;
        Ok(format!(
            "{}{FACTS_SUFFIX}?afterCursor={after_cursor}&limit={limit}",
            self.base_path(seller_ref)?
        ))
    }

    /// Exact GET target for a signed NDJSON archive (unsupported in legacy profile).
    pub fn archive_target(
        self,
        seller_ref: &str,
        after_cursor: i64,
        limit: u8,
    ) -> Result<String, FactError> {
        if matches!(self, Self::LegacyAifinaV1) {
            return Err(FactError::Contract(
                "archive endpoint unavailable in legacy_aifina_v1".into(),
            ));
        }
        validate_page_bounds(after_cursor, limit)?;
        Ok(format!(
            "{}{ARCHIVE_SUFFIX}?afterCursor={after_cursor}&limit={limit}",
            self.base_path(seller_ref)?
        ))
    }

    /// Exact GET target for a signed reconciliation balance snapshot.
    pub fn balance_target(
        self,
        seller_ref: &str,
        at_cursor_seq: i64,
        currency: CurrencyCode,
    ) -> Result<String, FactError> {
        if at_cursor_seq < 0 {
            return Err(FactError::Contract("negative balance cursor".into()));
        }
        let suffix = match self {
            Self::LegacyAifinaV1 => LEGACY_BALANCE_SUFFIX,
            Self::SellerAccountingV1 => SELLER_BALANCE_SUFFIX,
        };
        Ok(format!(
            "{}{suffix}?atCursorSeq={at_cursor_seq}&currency={currency}",
            self.base_path(seller_ref)?
        ))
    }

    /// Exact POST target for a subscriber cursor acknowledgement.
    pub fn ack_target(self, seller_ref: &str) -> Result<String, FactError> {
        Ok(format!("{}{ACK_SUFFIX}", self.base_path(seller_ref)?))
    }

    /// Recover the exact historical route profile from a stored request target.
    ///
    /// Rejects redirects, absolute URIs, fragments, wrong `sellerRef`, and any
    /// query mutation (reordered/extra parameters, leading zeros, encoding).
    pub fn from_target(target: &str, seller_ref: &str) -> Result<Self, FactError> {
        if target.contains('#')
            || target.contains('\\')
            || target.starts_with("//")
            || target.contains("://")
            || target.bytes().any(|b| b.is_ascii_control() || b == b' ')
        {
            return Err(FactError::Untrusted);
        }
        let (path, query) = match target.split_once('?') {
            Some((p, q)) => (p, Some(q)),
            None => (target, None),
        };
        let (profile, suffix) = if let Some(rest) = path.strip_prefix(LEGACY_BASE) {
            (Self::LegacyAifinaV1, rest)
        } else if let Some(rest) = path.strip_prefix(SELLER_PREFIX) {
            validate_seller_ref(seller_ref)?;
            let expected_tail = rest
                .strip_prefix(seller_ref)
                .and_then(|tail| tail.strip_prefix(SELLER_SUFFIX))
                .ok_or(FactError::Untrusted)?;
            (Self::SellerAccountingV1, expected_tail)
        } else {
            return Err(FactError::Untrusted);
        };
        let rebuilt = match (profile, suffix, query) {
            (_, ACK_SUFFIX, None) => profile.ack_target(seller_ref)?,
            (_, FACTS_SUFFIX, Some(q)) => {
                let (after, limit) = parse_facts_query(q)?;
                profile.facts_target(seller_ref, after, limit)?
            }
            (Self::SellerAccountingV1, ARCHIVE_SUFFIX, Some(q)) => {
                let (after, limit) = parse_facts_query(q)?;
                profile.archive_target(seller_ref, after, limit)?
            }
            (Self::LegacyAifinaV1, LEGACY_BALANCE_SUFFIX, Some(q))
            | (Self::SellerAccountingV1, SELLER_BALANCE_SUFFIX, Some(q)) => {
                let (cursor, currency) = parse_balance_query(q)?;
                profile.balance_target(seller_ref, cursor, currency)?
            }
            _ => return Err(FactError::Untrusted),
        };
        if rebuilt != target {
            return Err(FactError::Untrusted);
        }
        Ok(profile)
    }

    /// Recover the historical route profile for a specific `(cursor, currency)` balance target.
    pub fn from_balance_target(
        target: &str,
        seller_ref: &str,
        cursor: i64,
        currency: CurrencyCode,
    ) -> Result<Self, FactError> {
        let profile = Self::from_target(target, seller_ref)?;
        let expected = profile.balance_target(seller_ref, cursor, currency)?;
        if target != expected {
            return Err(FactError::Untrusted);
        }
        Ok(profile)
    }

    /// Reject any mismatch, redirect, query mutation, or cross-profile drift.
    pub fn verify_target(
        self,
        seller_ref: &str,
        expected_target: &str,
        actual_target: &str,
    ) -> Result<(), FactError> {
        if actual_target != expected_target {
            return Err(FactError::Untrusted);
        }
        let detected = Self::from_target(actual_target, seller_ref)?;
        if detected != self {
            return Err(FactError::Untrusted);
        }
        Ok(())
    }
}

/// Outcome of authenticating a Billium subscriber ACK receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AckReceiptOutcome {
    /// Producer confirmed the exact requested position.
    Confirmed {
        /// Confirmed inclusive cursor position.
        acked_cursor: i64,
    },
    /// Producer's stored maximum exceeds the requested position; reconciliation is required.
    ReconciliationRequired {
        /// Higher inclusive cursor stored by the producer.
        acked_cursor: i64,
    },
}

/// Verify a signed `billium.accounting.ack_receipt.v1` against scope and requested cursor.
///
/// Rejects foreign subscriber/scope, missing/zero/non-canonical cursors, and any
/// regression below `requested_cursor`.
pub fn verify_ack_receipt(
    source: &SubscriptionSource,
    requested_cursor: i64,
    raw: &[u8],
    signature: &str,
) -> Result<AckReceiptOutcome, FactError> {
    if requested_cursor <= 0 {
        return Err(FactError::Contract("ack cursor must be positive".into()));
    }
    let wire = adapters::signed_json(&source.source, raw, signature)?;
    if canonicalize_jcs_bytes(&wire)? != raw
        || wire.as_object().is_none_or(|o| o.len() != 7)
        || wire["schema"] != source.profile.ack_receipt_schema
        || !source.matches_scope(&wire)
    {
        return Err(FactError::Untrusted);
    }
    let acked_cursor = wire["ackedCursorSeq"]
        .as_str()
        .and_then(parse_canonical_nonneg_i64)
        .filter(|n| *n > 0)
        .ok_or_else(|| FactError::Contract("invalid ackedCursorSeq".into()))?;
    if acked_cursor < requested_cursor {
        return Err(FactError::Contract("ack cursor regressed".into()));
    }
    if acked_cursor > requested_cursor {
        Ok(AckReceiptOutcome::ReconciliationRequired { acked_cursor })
    } else {
        Ok(AckReceiptOutcome::Confirmed { acked_cursor })
    }
}

fn validate_seller_ref(seller_ref: &str) -> Result<(), FactError> {
    if seller_ref.is_empty()
        || seller_ref.len() > 200
        || matches!(seller_ref, "." | "..")
        || seller_ref.bytes().any(|b| {
            b.is_ascii_control()
                || matches!(b, b'/' | b'\\' | b'?' | b'#' | b'%' | b'@' | b':' | b' ')
        })
    {
        return Err(FactError::Contract("invalid sellerRef path segment".into()));
    }
    Ok(())
}

fn validate_page_bounds(after_cursor: i64, limit: u8) -> Result<(), FactError> {
    if after_cursor < 0 || !(1..=100).contains(&limit) {
        return Err(FactError::Contract("invalid facts page bounds".into()));
    }
    Ok(())
}

fn parse_canonical_nonneg_i64(s: &str) -> Option<i64> {
    s.parse::<i64>()
        .ok()
        .filter(|n| *n >= 0 && n.to_string() == s)
}

fn parse_facts_query(query: &str) -> Result<(i64, u8), FactError> {
    let (first, second) = query.split_once('&').ok_or(FactError::Untrusted)?;
    if second.contains('&') {
        return Err(FactError::Untrusted);
    }
    let after = first
        .strip_prefix("afterCursor=")
        .and_then(parse_canonical_nonneg_i64)
        .ok_or(FactError::Untrusted)?;
    let limit = second
        .strip_prefix("limit=")
        .and_then(|s| {
            s.parse::<u8>()
                .ok()
                .filter(|n| (1..=100).contains(n) && n.to_string() == s)
        })
        .ok_or(FactError::Untrusted)?;
    Ok((after, limit))
}

fn parse_balance_query(query: &str) -> Result<(i64, CurrencyCode), FactError> {
    let (first, second) = query.split_once('&').ok_or(FactError::Untrusted)?;
    if second.contains('&') {
        return Err(FactError::Untrusted);
    }
    let cursor = first
        .strip_prefix("atCursorSeq=")
        .and_then(parse_canonical_nonneg_i64)
        .ok_or(FactError::Untrusted)?;
    let raw_currency = second
        .strip_prefix("currency=")
        .ok_or(FactError::Untrusted)?;
    if raw_currency.len() != 3 || !raw_currency.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(FactError::Untrusted);
    }
    let currency = raw_currency
        .parse::<CurrencyCode>()
        .ok()
        .filter(|c| c.as_str() == raw_currency)
        .ok_or(FactError::Untrusted)?;
    Ok((cursor, currency))
}

/// Canonical fact topic emitted for admitted billing captures from this profile.
pub const CANONICAL_BILLING_TOPIC: FactTopic = FactTopic::BillingCaptureAdmitted;
/// Profile for existing signed Billium feeds.
pub fn profile() -> FinBridgeProducerProfile {
    FinBridgeProducerProfile {
        connector_key: "billium".into(),
        external_system: "BILLIUM".into(),
        request_schema: "billium.accounting.request.v1".into(),
        ack_schema: "billium.accounting.ack.v1".into(),
        ack_receipt_schema: "billium.accounting.ack_receipt.v1".into(),
        wakeup_schema: "billium.accounting.wakeup.v1".into(),
        page_schema: "billium.accounting.page.v1".into(),
        archive_schema: "billium.accounting.archive.v1".into(),
        fact_schema_prefix: FACT_SCHEMA_PREFIX.into(),
        recon_schema: "billium.reconciliation.subledger_balance.v1".into(),
        legal_doc_digest_field: "billiumLegalDocId".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finbridge::TrustedSource;
    use aifina_core::{OrgId, TenantId};
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
    use serde_json::json;

    fn test_source(key: &SigningKey) -> SubscriptionSource {
        SubscriptionSource {
            profile: profile(),
            tenant_id: TenantId::parse("ten_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
            tenant_ref: "ten_ref".into(),
            subscriber_ref: "books".into(),
            source: TrustedSource {
                org_id: OrgId::parse("org_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
                installation_ref: "inst_cloud".into(),
                environment: "test".into(),
                seller_ref: "seller_axioma_ooo".into(),
                keys: [("k1".into(), key.verifying_key())].into(),
            },
        }
    }

    fn sign_wire(key: &SigningKey, value: &serde_json::Value) -> (Vec<u8>, String) {
        let bytes = canonicalize_jcs_bytes(value).unwrap();
        let sig = URL_SAFE_NO_PAD.encode(key.sign(&bytes).to_bytes());
        (bytes, format!("ed25519;kid=k1;sig={sig}"))
    }

    #[test]
    fn route_profiles_build_and_recover_targets_without_changing_identity() {
        let p = profile();
        assert_eq!(p.connector_key, "billium");
        assert_eq!(p.external_system, "BILLIUM");
        assert_eq!(p.legal_doc_digest_field, "billiumLegalDocId");
        assert_eq!(
            p.recon_schema,
            "billium.reconciliation.subledger_balance.v1"
        );

        let seller = "seller_axioma_ooo";
        let legacy = BilliumRouteProfile::LegacyAifinaV1;
        let versioned = BilliumRouteProfile::SellerAccountingV1;
        assert_eq!(
            BilliumRouteProfile::parse("legacy_aifina_v1").unwrap(),
            legacy
        );
        assert_eq!(
            BilliumRouteProfile::parse("seller_accounting_v1").unwrap(),
            versioned
        );
        assert!(BilliumRouteProfile::parse("seller_accounting_v2").is_err());

        let legacy_facts = legacy.facts_target(seller, 0, 100).unwrap();
        let legacy_balance = legacy.balance_target(seller, 2, CurrencyCode::RUB).unwrap();
        let legacy_ack = legacy.ack_target(seller).unwrap();
        assert_eq!(legacy_facts, "/api/v1/aifina/facts?afterCursor=0&limit=100");
        assert_eq!(
            legacy_balance,
            "/api/v1/aifina/reconciliation/account-62?atCursorSeq=2&currency=RUB"
        );
        assert_eq!(legacy_ack, "/api/v1/aifina/cursors/ack");
        assert!(legacy.archive_target(seller, 0, 10).is_err());

        let v1_facts = versioned.facts_target(seller, 0, 100).unwrap();
        let v1_archive = versioned.archive_target(seller, 0, 10).unwrap();
        let v1_balance = versioned
            .balance_target(seller, 2, CurrencyCode::RUB)
            .unwrap();
        let v1_ack = versioned.ack_target(seller).unwrap();
        assert_eq!(
            v1_facts,
            "/billium/v1/sellers/seller_axioma_ooo/accounting/facts?afterCursor=0&limit=100"
        );
        assert_eq!(
            v1_archive,
            "/billium/v1/sellers/seller_axioma_ooo/accounting/facts.jcs.ndjson?afterCursor=0&limit=10"
        );
        assert_eq!(
            v1_balance,
            "/billium/v1/sellers/seller_axioma_ooo/accounting/reconciliation/subledger-balance?atCursorSeq=2&currency=RUB"
        );
        assert_eq!(
            v1_ack,
            "/billium/v1/sellers/seller_axioma_ooo/accounting/cursors/ack"
        );

        for target in [&legacy_facts, &legacy_balance, &legacy_ack] {
            assert_eq!(
                BilliumRouteProfile::from_target(target, seller).unwrap(),
                legacy
            );
            assert!(versioned.verify_target(seller, target, target).is_err());
        }
        for target in [&v1_facts, &v1_archive, &v1_balance, &v1_ack] {
            assert_eq!(
                BilliumRouteProfile::from_target(target, seller).unwrap(),
                versioned
            );
            assert!(legacy.verify_target(seller, target, target).is_err());
        }

        // Reject query mutations, wrong seller, redirects, and invalid bounds.
        assert!(legacy.facts_target(seller, -1, 1).is_err());
        assert!(legacy.facts_target(seller, 0, 0).is_err());
        assert!(legacy.facts_target(seller, 0, 101).is_err());
        assert!(versioned.facts_target("../other", 0, 1).is_err());
        assert!(
            versioned
                .balance_target(seller, -1, CurrencyCode::RUB)
                .is_err()
        );
        for bad in [
            "/api/v1/aifina/facts?afterCursor=0&limit=100&extra=1",
            "/api/v1/aifina/facts?limit=100&afterCursor=0",
            "/api/v1/aifina/facts?afterCursor=%30&limit=100",
            "/api/v1/aifina/facts?afterCursor=00&limit=100",
            "/api/v1/aifina/reconciliation/account-62?atCursorSeq=2&currency=rub",
            "/api/v1/aifina/reconciliation/account-62?atCursorSeq=02&currency=RUB",
            "/api/v1/aifina/reconciliation/account-62?currency=RUB&atCursorSeq=2",
            "/api/v1/aifina/facts.jcs.ndjson?afterCursor=0&limit=10",
            "/api/v1/aifina/cursors/ack?extra=1",
            "/billium/v1/sellers/other_seller/accounting/facts?afterCursor=0&limit=10",
            "https://evil.test/billium/v1/sellers/seller_axioma_ooo/accounting/facts?afterCursor=0&limit=10",
            "/billium/v1/sellers/seller_axioma_ooo/accounting/facts?afterCursor=0&limit=10#frag",
            "/billium/v1/sellers/seller_axioma_ooo/accounting/reconciliation/account-62?atCursorSeq=2&currency=RUB",
            "/api/v1/aifina/reconciliation/subledger-balance?atCursorSeq=2&currency=RUB",
        ] {
            assert!(
                BilliumRouteProfile::from_target(bad, seller).is_err(),
                "expected rejection for {bad}"
            );
        }
        assert!(
            versioned
                .verify_target(
                    seller,
                    &v1_balance,
                    &versioned
                        .balance_target(seller, 3, CurrencyCode::RUB)
                        .unwrap()
                )
                .is_err()
        );
        assert!(
            versioned
                .verify_target(seller, &v1_balance, &legacy_balance)
                .is_err()
        );
    }

    #[test]
    fn ack_receipt_verification_detects_higher_cursor_and_rejects_foreign_or_regression() {
        let key = SigningKey::from_bytes(&[7; 32]);
        let source = test_source(&key);

        let receipt = |subscriber: &str, acked: &str| {
            let mut env = source.ack_receipt_envelope();
            env.insert("subscriberRef", subscriber);
            env.insert("ackedCursorSeq", acked);
            json!(env)
        };

        // Exact confirmation (2 -> 2)
        let (raw, sig) = sign_wire(&key, &receipt("books", "2"));
        assert_eq!(
            verify_ack_receipt(&source, 2, &raw, &sig).unwrap(),
            AckReceiptOutcome::Confirmed { acked_cursor: 2 }
        );

        // Stale request (1 -> 2): stored max does not decrease, requires reconciliation.
        assert_eq!(
            verify_ack_receipt(&source, 1, &raw, &sig).unwrap(),
            AckReceiptOutcome::ReconciliationRequired { acked_cursor: 2 }
        );

        // Regression (3 -> 2): rejected.
        assert!(matches!(
            verify_ack_receipt(&source, 3, &raw, &sig),
            Err(FactError::Contract(_))
        ));

        // Zero / negative requested cursor rejected.
        assert!(matches!(
            verify_ack_receipt(&source, 0, &raw, &sig),
            Err(FactError::Contract(_))
        ));
        assert!(matches!(
            verify_ack_receipt(&source, -1, &raw, &sig),
            Err(FactError::Contract(_))
        ));

        // Foreign subscriber rejected.
        let (foreign_raw, foreign_sig) = sign_wire(&key, &receipt("second", "2"));
        assert!(matches!(
            verify_ack_receipt(&source, 2, &foreign_raw, &foreign_sig),
            Err(FactError::Untrusted)
        ));

        // Non-canonical / zero ackedCursorSeq rejected.
        for bad in ["0", "-1", "02"] {
            let (bad_raw, bad_sig) = sign_wire(&key, &receipt("books", bad));
            assert!(verify_ack_receipt(&source, 1, &bad_raw, &bad_sig).is_err());
        }
    }

    #[test]
    fn frozen_wakeup_authenticates_the_canonical_request() {
        let v: serde_json::Value =
            serde_json::from_str(include_str!("billium_wakeup.json")).unwrap();
        let body = v["canonicalBody"].as_str().unwrap();
        let wire: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(wire["schema"], profile().wakeup_schema);
        assert_eq!(aifina_core::canonicalize_jcs_string(&wire).unwrap(), body);
        assert_eq!(
            aifina_core::jcs_sha256_hex(&wire).unwrap(),
            v["idempotencyKey"]
        );
        let key = URL_SAFE_NO_PAD
            .decode(v["publicKey"].as_str().unwrap())
            .unwrap();
        let key = VerifyingKey::from_bytes(&key.try_into().unwrap()).unwrap();
        let text = |k: &str| v[k].as_str().unwrap();
        let ts = v["timestampSeconds"].as_i64().unwrap();
        let header = format!("ed25519;kid=key;ts={ts};nonce={};sig=", text("nonce"));
        let signature = text("signatureHeader").strip_prefix(&header).unwrap();
        let signed = format!(
            "AXIOMA-WIRE-V1\n{}\n{}\n{ts}\n{}\n{body}",
            text("method"),
            text("target"),
            text("nonce")
        );
        key.verify_strict(
            signed.as_bytes(),
            &Signature::from_slice(&URL_SAFE_NO_PAD.decode(signature).unwrap()).unwrap(),
        )
        .unwrap();
    }
}
