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
    /// Canonical target shared by signing, transport and transaction verification.
    pub fn target(cursor: i64, currency: CurrencyCode) -> String {
        format!("/api/v1/aifina/reconciliation/account-62?atCursorSeq={cursor}&currency={currency}")
    }

    /// Verify request credentials and the original seven-field donor checkpoint.
    pub fn verify(
        &self,
        source: &SubscriptionSource,
        route: &CheckpointRoute,
    ) -> Result<(BalanceCheckpoint, WireMoney), FactError> {
        if !route.currencies.contains(&self.currency)
            || self.origin != route.origin
            || self.pin != route.pin
            || self.cursor < 0
            || self.version < 0
        {
            return Err(FactError::Untrusted);
        }
        let target = Self::target(self.cursor, self.currency);
        let mut request = source.envelope("billium.accounting.request.v1");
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
            || wire["schema"] != "billium.reconciliation.subledger_balance.v1"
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
}
