//! Original response bytes and the authenticated request for one account-62 balance.
use super::{adapters, hash};
use crate::finbridge::{AccountingScope, BalanceCheckpoint, FactError, SubscriptionSource};
use ed25519_dalek::VerifyingKey;
use aifina_core::{CurrencyCode, WireMoney, canonicalize_jcs_bytes};
use serde::{Deserialize, Serialize};

/// Independently provisioned outbound credential and endpoint for one local owner.
pub struct CheckpointRoute {
    /// Signed opening cursor and effects version required for a partial restore.
    pub opening: Option<(i64, i64)>,
    /// First supported posting date.
    pub earliest_date: aifina_core::BusinessDate,
    /// Independently configured checkpoint currencies.
    pub currencies: std::collections::BTreeSet<CurrencyCode>,
    /// Allowlisted HTTPS origin.
    pub origin: String,
    /// Expected TLS certificate pin.
    pub pin: String,
    /// Subscriber signing key ID.
    pub kid: String,
    /// Subscriber public key, distinct from the donor response verification key.
    pub key: VerifyingKey,
}

/// Evidence collected by the host from its pinned signed GET.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignedCheckpoint {
    /// Pinned origin used by egress.
    pub origin: String,
    /// TLS pin used by egress.
    pub pin: String,
    /// Signature of the scoped GET with its exact path and query.
    pub request_signature: String,
    /// Unmodified response body.
    pub body: String,
    /// Donor signature header.
    pub signature: String,
    /// Requested position and local snapshot version.
    #[serde(with = "super::cursor_wire")]
    pub cursor: i64,
    /// Expected effects version before egress.
    #[serde(with = "super::cursor_wire")]
    pub version: i64,
    /// Requested currency.
    pub currency: CurrencyCode,
}

impl SignedCheckpoint {
    /// Canonical legacy target shared by historical receipts and verification.
    pub fn target(cursor: i64, currency: CurrencyCode) -> String {
        format!("/api/v1/aifina/reconciliation/account-62?atCursorSeq={cursor}&currency={currency}")
    }

    /// Canonical balance target for a specific versioned Billium route profile.
    pub fn target_for_profile(
        profile: crate::finbridge::billium::BilliumRouteProfile,
        seller_ref: &str,
        cursor: i64,
        currency: CurrencyCode,
    ) -> Result<String, FactError> {
        profile.balance_target(seller_ref, cursor, currency)
    }

    /// Verify request credentials and the original seven-field donor checkpoint
    /// against the legacy `/api/v1/aifina` route profile.
    pub fn verify(
        &self,
        source: &SubscriptionSource,
        route: &CheckpointRoute,
    ) -> Result<(BalanceCheckpoint, WireMoney), FactError> {
        self.verify_for_profile(
            source,
            route,
            crate::finbridge::billium::BilliumRouteProfile::LegacyAifinaV1,
        )
    }

    /// Verify request credentials and the donor checkpoint against one explicit route profile.
    ///
    /// Never mixes profiles or falls back to a different route on mismatch.
    pub fn verify_for_profile(
        &self,
        source: &SubscriptionSource,
        route: &CheckpointRoute,
        profile: crate::finbridge::billium::BilliumRouteProfile,
    ) -> Result<(BalanceCheckpoint, WireMoney), FactError> {
        if !route.currencies.contains(&self.currency)
            || self.origin != route.origin
            || self.pin != route.pin
            || self.cursor < 0
            || self.version < 0
        {
            return Err(FactError::Untrusted);
        }
        let target = Self::target_for_profile(
            profile,
            &source.source.seller_ref,
            self.cursor,
            self.currency,
        )?;
        let mut request = source.request_envelope();
        request.insert("method", "GET");
        request.insert("target", &target);
        let mut credential = source.source.clone();
        credential.keys = [(route.kid.clone(), route.key)].into();
        adapters::signed_json(
            &credential,
            &canonicalize_jcs_bytes(&request)?,
            &self.request_signature,
        )?;
        let mut wire =
            adapters::signed_json(&source.source, self.body.as_bytes(), &self.signature)?;
        if canonicalize_jcs_bytes(&wire)? != self.body.as_bytes()
            || wire.as_object().is_none_or(|o| o.len() != 7)
            || wire["schema"] != source.profile.recon_schema
            || wire["currency"] != self.currency.as_str()
            || wire["atCursorSeq"].as_str() != Some(self.cursor.to_string().as_str())
        {
            return Err(FactError::Untrusted);
        }
        let digest = wire
            .as_object_mut()
            .and_then(|o| o.remove("digest"))
            .ok_or(FactError::Digest)?;
        if digest != hash(&wire)? {
            return Err(FactError::Digest);
        }
        let amount = |name: &str| {
            wire[name]
                .as_str()
                .and_then(|s| s.parse::<i64>().ok().filter(|n| n.to_string() == s))
                .map(|n| WireMoney::new(n, self.currency))
                .ok_or_else(|| FactError::Contract(format!("invalid {name}")))
        };
        Ok((
            BalanceCheckpoint {
                scope: AccountingScope {
                    tenant_id: source.tenant_id.clone(),
                    org_id: source.source.org_id.clone(),
                },
                cursor: self.cursor,
                open_ar: amount("openReceivablesMinor")?,
                unapplied_cash: amount("unappliedCashMinor")?,
            },
            amount("openExposuresMinor")?,
        ))
    }

    /// Recover the historical route profile from a stored request target and verify strictly.
    ///
    /// Rejects tampered queries, redirects, and cross-profile substitutions without retrying.
    pub fn verify_historical(
        &self,
        source: &SubscriptionSource,
        route: &CheckpointRoute,
        stored_target: &str,
    ) -> Result<
        (
            crate::finbridge::billium::BilliumRouteProfile,
            BalanceCheckpoint,
            WireMoney,
        ),
        FactError,
    > {
        let profile = crate::finbridge::billium::BilliumRouteProfile::from_balance_target(
            stored_target,
            &source.source.seller_ref,
            self.cursor,
            self.currency,
        )?;
        let (checkpoint, exposure) = self.verify_for_profile(source, route, profile)?;
        Ok((profile, checkpoint, exposure))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finbridge::{TrustedSource, billium::BilliumRouteProfile};
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use ed25519_dalek::{Signer, SigningKey};
    use aifina_core::{OrgId, TenantId};
    use serde_json::json;

    fn sign(key: &SigningKey, kid: &str, value: &serde_json::Value) -> (String, String) {
        let bytes = canonicalize_jcs_bytes(value).unwrap();
        let sig = URL_SAFE_NO_PAD.encode(key.sign(&bytes).to_bytes());
        (
            String::from_utf8(bytes).unwrap(),
            format!("ed25519;kid={kid};sig={sig}"),
        )
    }

    fn fixture(
        profile: BilliumRouteProfile,
        target_override: Option<&str>,
    ) -> (
        SubscriptionSource,
        CheckpointRoute,
        SignedCheckpoint,
        String,
    ) {
        let donor_key = SigningKey::from_bytes(&[11; 32]);
        let sub_key = SigningKey::from_bytes(&[22; 32]);
        let source = SubscriptionSource {
            profile: crate::finbridge::billium::profile(),
            tenant_id: TenantId::parse("ten_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
            tenant_ref: "ten_ref".into(),
            subscriber_ref: "books".into(),
            source: TrustedSource {
                org_id: OrgId::parse("org_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
                installation_ref: "inst_cloud".into(),
                environment: "test".into(),
                seller_ref: "seller_axioma_ooo".into(),
                keys: [("donor".into(), donor_key.verifying_key())].into(),
            },
        };
        let route = CheckpointRoute {
            opening: None,
            earliest_date: "2026-01-01".parse().unwrap(),
            currencies: [CurrencyCode::RUB].into(),
            origin: "https://billium.test".into(),
            pin: "ab".repeat(32),
            kid: "sub".into(),
            key: sub_key.verifying_key(),
        };
        let target = match target_override {
            Some(t) => t.to_owned(),
            None => SignedCheckpoint::target_for_profile(
                profile,
                &source.source.seller_ref,
                2,
                CurrencyCode::RUB,
            )
            .unwrap(),
        };
        let mut req = source.request_envelope();
        req.insert("method", "GET");
        req.insert("target", &target);
        let (_, request_signature) = sign(&sub_key, "sub", &json!(req));

        let mut resp = json!({
            "schema": source.profile.recon_schema,
            "atCursorSeq": "2",
            "currency": "RUB",
            "openReceivablesMinor": "0",
            "unappliedCashMinor": "35050",
            "openExposuresMinor": "0"
        });
        resp["digest"] = json!(hash(&resp).unwrap());
        let (body, signature) = sign(&donor_key, "donor", &resp);
        let checkpoint = SignedCheckpoint {
            origin: route.origin.clone(),
            pin: route.pin.clone(),
            request_signature,
            body,
            signature,
            cursor: 2,
            version: 1,
            currency: CurrencyCode::RUB,
        };
        (source, route, checkpoint, target)
    }

    #[test]
    fn historical_receipt_verifies_by_its_own_profile_without_cross_fallback() {
        let (src, route, old_cp, old_target) = fixture(BilliumRouteProfile::LegacyAifinaV1, None);
        let (recovered, bal, exp) = old_cp.verify_historical(&src, &route, &old_target).unwrap();
        assert_eq!(recovered, BilliumRouteProfile::LegacyAifinaV1);
        assert_eq!(bal.unapplied_cash.minor, 35050);
        assert_eq!(exp.minor, 0);
        // Legacy verify() continues to succeed on historical receipt.
        assert!(old_cp.verify(&src, &route).is_ok());
        // Cannot verify a legacy receipt under the new seller-scoped profile.
        assert!(matches!(
            old_cp.verify_for_profile(&src, &route, BilliumRouteProfile::SellerAccountingV1),
            Err(FactError::Signature)
        ));

        let (src2, route2, new_cp, new_target) =
            fixture(BilliumRouteProfile::SellerAccountingV1, None);
        let (recovered2, bal2, _) = new_cp
            .verify_historical(&src2, &route2, &new_target)
            .unwrap();
        assert_eq!(recovered2, BilliumRouteProfile::SellerAccountingV1);
        assert_eq!(bal2.unapplied_cash.minor, 35050);
        // Cannot verify a seller-scoped receipt under the legacy profile.
        assert!(matches!(
            new_cp.verify_for_profile(&src2, &route2, BilliumRouteProfile::LegacyAifinaV1),
            Err(FactError::Signature)
        ));
    }

    #[test]
    fn query_mutation_and_redirect_are_rejected_without_forwarding() {
        let tampered_targets = [
            "/billium/v1/sellers/seller_axioma_ooo/accounting/reconciliation/subledger-balance?atCursorSeq=2&currency=RUB&extra=1",
            "/billium/v1/sellers/seller_axioma_ooo/accounting/reconciliation/subledger-balance?currency=RUB&atCursorSeq=2",
            "/billium/v1/sellers/seller_axioma_ooo/accounting/reconciliation/subledger-balance?atCursorSeq=02&currency=RUB",
            "/billium/v1/sellers/seller_axioma_ooo/accounting/reconciliation/subledger-balance?atCursorSeq=2&currency=rub",
            "/billium/v1/sellers/seller_axioma_ooo/accounting/reconciliation/subledger-balance?atCursorSeq=%32&currency=RUB",
            "/billium/v1/sellers/other/accounting/reconciliation/subledger-balance?atCursorSeq=2&currency=RUB",
            "/billium/v1/sellers/seller_axioma_ooo/accounting/reconciliation/subledger-balance?atCursorSeq=3&currency=RUB",
            "https://redirect.test/billium/v1/sellers/seller_axioma_ooo/accounting/reconciliation/subledger-balance?atCursorSeq=2&currency=RUB",
        ];
        for bad_target in tampered_targets {
            let (src, route, cp, _) =
                fixture(BilliumRouteProfile::SellerAccountingV1, Some(bad_target));
            assert!(
                cp.verify_for_profile(&src, &route, BilliumRouteProfile::SellerAccountingV1)
                    .is_err(),
                "expected refusal for tampered request signature {bad_target}"
            );
            assert!(
                matches!(
                    cp.verify_historical(&src, &route, bad_target),
                    Err(FactError::Untrusted)
                ),
                "expected untrusted target refusal for {bad_target}"
            );
        }
    }
}
