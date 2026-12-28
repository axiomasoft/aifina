//! Gateway-side policy over authenticated verifier output. These types have no
//! wire decoder. Peer addresses and SANs come from the terminating transport.
use crate::{RuBankProfile as Bank, ru_bank_router};
use erp_sdk_banking::{BankWebhookNotice, webhook_denied};
use aifina_core::{OrgId, PaymentId, ProblemDetails};
use std::net::Ipv4Addr;

/// Method actually verified by the provider service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// Compact JWT against a trusted JWK.
    Rs256,
    /// Provider header signature.
    Header,
    /// Prescribed SHA1Hash HMAC.
    Sha1Hash,
    /// RFC 7515 application/jose with gost34.10-2012.
    GostJws,
    /// Deployment-provisioned authentication contract.
    Provisioned,
}

/// Deployment-owned subscription, including its currently trusted rotation set.
pub struct Subscription<'a> {
    /// Organization from the authenticated subscription.
    pub org: &'a OrgId,
    /// Registered connection for this profile.
    pub connection: &'a PaymentId,
    /// Registered provider.
    pub bank: Bank,
    /// Enrolled native authentication profile.
    pub profile: &'a str,
    /// Active verification key IDs in this profile.
    pub keys: &'a [&'a str],
}

/// Authenticated result produced only by the external native verification service.
/// Never construct this from inbound JSON, forwarded headers or a normalized signature.
pub struct Verification<'a> {
    /// Actual native method.
    pub method: Method,
    /// Profile selected at verification.
    pub profile: &'a str,
    /// Native verification key.
    pub key: &'a str,
    /// Socket peer before forwarding.
    pub peer: Option<Ipv4Addr>,
    /// SAN of a verified mutual TLS client certificate.
    pub client_san: Option<&'a str>,
    /// Event normalized by that verifier from the authenticated content.
    pub event: BankWebhookNotice,
}

/// Release a verified event for gateway signing only under the matching subscription.
pub fn admit(
    subscription: Option<&Subscription<'_>>,
    verified: Option<Verification<'_>>,
) -> Result<BankWebhookNotice, ProblemDetails> {
    let sub = subscription.ok_or_else(webhook_denied)?;
    let v = verified.ok_or_else(webhook_denied)?;
    if sub.org != &v.event.org_id
        || sub.connection != &v.event.connection_id
        || sub.profile.trim().is_empty()
        || sub.profile != v.profile
        || v.key.trim().is_empty()
        || !sub.keys.contains(&v.key)
        || ru_bank_router().select(&v.event.provider) != Some(&sub.bank)
        || v.event.event_id.trim().is_empty()
        || v.event.event_id.len() > 256
    {
        return Err(webhook_denied());
    }
    let peer = v.peer.map(|ip| ip.octets());
    let accepted = match sub.bank {
        Bank::Tochka => v.method == Method::Rs256,
        Bank::Tbank => {
            v.method == Method::Header
                && matches!(
                    peer,
                    Some(
                        [91, 194, 226..=227, _] | [91, 218, 132..=135, _] | [212, 233, 80..=83, _]
                    )
                )
        }
        Bank::Modulbank => {
            v.method == Method::Sha1Hash && matches!(peer, Some([185, 137, 76, 36..=39]))
        }
        Bank::SberGost => {
            v.method == Method::GostJws && v.client_san == Some("CI00854520PROMCSYNGXExternal")
        }
        Bank::Alfa | Bank::VtbCbrFapi => v.method == Method::Provisioned,
        Bank::Proxyma => false,
    };
    accepted.then_some(v.event).ok_or_else(webhook_denied)
}
