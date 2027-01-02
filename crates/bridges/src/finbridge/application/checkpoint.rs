//! Original response bytes and the authenticated request for one account-62 balance.
use super::{adapters, hash};
use crate::finbridge::{AccountingScope, BalanceCheckpoint, FactError, SubscriptionSource};
use aifina_core::{CurrencyCode, WireMoney, canonicalize_jcs_bytes};
use ed25519_dalek::VerifyingKey;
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
    /// Nonce and expiration covered by the signed GET of an owner-bound feed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_proof: Option<crate::finbridge::RequestProof>,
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
    /// against the configured seller route.
    pub fn verify(
        &self,
        source: &SubscriptionSource,
        route: &CheckpointRoute,
    ) -> Result<(BalanceCheckpoint, WireMoney), FactError> {
        self.verify_for_profile(source, route, crate::finbridge::SellerRoute::default())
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
        let frame = match (source.profile.owned_ack(), &self.request_proof) {
            (true, Some(proof)) => proof.frame(source, "GET", &target, &request)?,
            (false, None) => canonicalize_jcs_bytes(&request)?,
            _ => return Err(FactError::Untrusted),
        };
        adapters::signed_json(&credential, &frame, &self.request_signature)?;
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
    use aifina_core::{OrgId, TenantId};
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use ed25519_dalek::{Signer, SigningKey};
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
        let request_proof =
            crate::finbridge::RequestProof::new("ae".repeat(16), "2027-01-02T00:00:00Z".into());
        let frame = request_proof.frame(&source, "GET", &target, &req).unwrap();
        let (_, request_signature) =
            sign(&sub_key, "sub", &serde_json::from_slice(&frame).unwrap());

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
            request_proof: Some(request_proof),
            body,
            signature,
            cursor: 2,
            version: 1,
            currency: CurrencyCode::RUB,
        };
        (source, route, checkpoint, target)
    }

    #[test]
    fn checkpoint_replays_exact_request_proof_and_rejects_replaced_headers() {
        let (source, route, mut checkpoint, target) = fixture(BilliumRouteProfile::default(), None);
        let (profile, balance, exposure) = checkpoint
            .verify_historical(&source, &route, &target)
            .unwrap();
        assert_eq!(profile, BilliumRouteProfile::SellerAccountingV1);
        assert_eq!(balance.unapplied_cash.minor, 35050);
        assert_eq!(exposure.minor, 0);
        checkpoint.request_proof = Some(crate::finbridge::RequestProof::new(
            "ff".repeat(16),
            "2027-01-02T00:00:00Z".into(),
        ));
        assert!(checkpoint.verify(&source, &route).is_err());
        checkpoint.request_proof = None;
        assert!(checkpoint.verify(&source, &route).is_err());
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
