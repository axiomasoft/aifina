//! Billium producer contract (thin Layer-1 adapter over `axioma-integrations`).
use super::FinBridgeProducerProfile;
use crate::finbridge::FactError;
use aifina_core::CurrencyCode;
use erp_sdk_integrations::facts::FactTopic;
use serde::{Deserialize, Serialize};

pub(super) const FACT_SCHEMA_PREFIX: &str = "billium.accounting.fact.v";
const SELLER_PREFIX: &str = "/billium/v1/sellers/";
const SELLER_SUFFIX: &str = "/accounting";
const FACTS_SUFFIX: &str = "/facts";
const ARCHIVE_SUFFIX: &str = "/facts.jcs.ndjson";
const SELLER_BALANCE_SUFFIX: &str = "/reconciliation/subledger-balance";
const ACK_SUFFIX: &str = "/cursors/ack";

/// Versioned HTTP route profile for a single Billium subscription.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum BilliumRouteProfile {
    #[default]
    /// Seller-scoped `/billium/v1/sellers/{sellerRef}/accounting` route family.
    #[serde(rename = "seller_accounting_v1")]
    SellerAccountingV1,
}

impl BilliumRouteProfile {
    /// Stable serialized identifier of this route profile.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SellerAccountingV1 => "seller_accounting_v1",
        }
    }

    /// Parse an exact persisted route profile identifier.
    pub fn parse(id: &str) -> Result<Self, FactError> {
        match id {
            "seller_accounting_v1" => Ok(Self::SellerAccountingV1),
            _ => Err(FactError::Contract(format!(
                "unknown Billium route profile: {id}"
            ))),
        }
    }

    /// Base path for all operations under this profile.
    pub fn base_path(self, seller_ref: &str) -> Result<String, FactError> {
        validate_seller_ref(seller_ref)?;
        // The signed target contains the escaped path. The scope keeps the original reference.
        let segment = seller_ref.replace(':', "%3A");
        Ok(format!("{SELLER_PREFIX}{segment}{SELLER_SUFFIX}"))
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

    /// Exact GET target for a signed NDJSON archive.
    pub fn archive_target(
        self,
        seller_ref: &str,
        after_cursor: i64,
        limit: u8,
    ) -> Result<String, FactError> {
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
        Ok(format!(
            "{}{SELLER_BALANCE_SUFFIX}?atCursorSeq={at_cursor_seq}&currency={currency}",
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
        let profile = Self::SellerAccountingV1;
        let base = profile.base_path(seller_ref)?;
        let suffix = path.strip_prefix(&base).ok_or(FactError::Untrusted)?;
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
            (Self::SellerAccountingV1, SELLER_BALANCE_SUFFIX, Some(q)) => {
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

pub use super::http::{AckReceiptOutcome, verify_ack_receipt};

fn validate_seller_ref(seller_ref: &str) -> Result<(), FactError> {
    if seller_ref.is_empty()
        || seller_ref.len() > 200
        || matches!(seller_ref, "." | "..")
        || seller_ref
            .bytes()
            .any(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-' | b'~' | b':')))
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

pub(super) fn parse_canonical_nonneg_i64(s: &str) -> Option<i64> {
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
        ack_owner: None,
        ack_schema: "billium.accounting.ack.v2".into(),
        ack_receipt_schema: "billium.accounting.ack_receipt.v2".into(),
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
    use crate::finbridge::{AckOwner, SubscriptionSource, TrustedSource};
    use aifina_core::canonicalize_jcs_bytes;
    use aifina_core::{OrgId, TenantId};
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
    use serde_json::json;

    fn test_source(key: &SigningKey) -> SubscriptionSource {
        SubscriptionSource {
            profile: profile()
                .with_ack_owner(AckOwner::new("primary", "1").unwrap())
                .unwrap(),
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
        let versioned = BilliumRouteProfile::SellerAccountingV1;
        assert!(BilliumRouteProfile::parse("legacy_aifina_v1").is_err());
        assert_eq!(
            BilliumRouteProfile::parse("seller_accounting_v1").unwrap(),
            versioned
        );
        assert!(BilliumRouteProfile::parse("seller_accounting_v2").is_err());

        let school = "seller:school:1";
        let ack = versioned.ack_target(school).unwrap();
        assert_eq!(
            ack,
            "/billium/v1/sellers/seller%3Aschool%3A1/accounting/cursors/ack"
        );
        assert_eq!(
            BilliumRouteProfile::from_target(&ack, school).unwrap(),
            versioned
        );
        assert!(BilliumRouteProfile::from_target(&ack.replace("%3A", ":"), school).is_err());
        assert!(BilliumRouteProfile::from_target(&ack.replace("%3A", "%3a"), school).is_err());
        assert!(versioned.ack_target("seller%3Aschool%3A1").is_err());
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

        for target in [&v1_facts, &v1_archive, &v1_balance, &v1_ack] {
            assert_eq!(
                BilliumRouteProfile::from_target(target, seller).unwrap(),
                versioned
            );
            versioned.verify_target(seller, target, target).unwrap();
        }

        // Reject query mutations, wrong seller, redirects, and invalid bounds.
        assert!(versioned.facts_target(seller, -1, 1).is_err());
        assert!(versioned.facts_target(seller, 0, 0).is_err());
        assert!(versioned.facts_target(seller, 0, 101).is_err());
        assert!(versioned.facts_target("../other", 0, 1).is_err());
        assert!(
            versioned
                .balance_target(seller, -1, CurrencyCode::RUB)
                .is_err()
        );
        for bad in [
            "/billium/v1/sellers/seller_axioma_ooo/accounting/facts?afterCursor=0&limit=100&extra=1",
            "/billium/v1/sellers/seller_axioma_ooo/accounting/facts?limit=100&afterCursor=0",
            "/billium/v1/sellers/seller_axioma_ooo/accounting/facts?afterCursor=%30&limit=100",
            "/billium/v1/sellers/seller_axioma_ooo/accounting/facts?afterCursor=00&limit=100",
            "/billium/v1/sellers/seller_axioma_ooo/accounting/reconciliation/subledger-balance?atCursorSeq=2&currency=rub",
            "/billium/v1/sellers/seller_axioma_ooo/accounting/reconciliation/subledger-balance?atCursorSeq=02&currency=RUB",
            "/billium/v1/sellers/seller_axioma_ooo/accounting/reconciliation/subledger-balance?currency=RUB&atCursorSeq=2",
            "/api/v1/aifina/facts?afterCursor=0&limit=10",
            "/billium/v1/sellers/seller_axioma_ooo/accounting/cursors/ack?extra=1",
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
    }

    #[test]
    fn ack_receipt_verification_detects_higher_cursor_and_rejects_foreign_or_regression() {
        let key = SigningKey::from_bytes(&[7; 32]);
        let source = test_source(&key);

        let mut receipt = json!(source.ack_receipt_envelope());
        receipt["ownerRef"] = json!("primary");
        receipt["generation"] = json!("1");
        receipt["attemptRef"] = json!(source.ack_attempt(2).unwrap());
        receipt["requestedSeq"] = json!("2");
        receipt["acceptedSeq"] = json!("2");
        let (raw, sig) = sign_wire(&key, &receipt);
        source.verify_ack(2, &raw, &sig).unwrap();
        for cursor in [-1, 0, 1, 3] {
            assert!(source.verify_ack(cursor, &raw, &sig).is_err());
        }
        for (field, bad) in [
            ("subscriberRef", "second"),
            ("sellerRef", "other"),
            ("ownerRef", "wrong"),
            ("generation", "2"),
            ("attemptRef", "wrong"),
            ("requestedSeq", "1"),
            ("acceptedSeq", "1"),
            ("acceptedSeq", "02"),
            ("schema", "billium.accounting.ack_receipt.v1"),
            ("extra", ""),
        ] {
            let mut other = receipt.clone();
            other[field] = json!(bad);
            let (raw, sig) = sign_wire(&key, &other);
            assert!(source.verify_ack(2, &raw, &sig).is_err(), "{field}");
        }
        receipt["acceptedSeq"] = json!("3");
        let (raw, sig) = sign_wire(&key, &receipt);
        assert_eq!(
            verify_ack_receipt(&source, 2, &raw, &sig).unwrap(),
            AckReceiptOutcome::ReconciliationRequired { acked_cursor: 3 }
        );
        assert!(source.verify_ack(2, &raw, &sig).is_err());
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
