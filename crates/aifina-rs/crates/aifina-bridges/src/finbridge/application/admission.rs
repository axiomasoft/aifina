//! Authenticated delivery and signed collection membership, before any accounting reads.
use super::{FactValidator, TrustedSource, adapters};
use crate::finbridge::{FactError, UnsupportedVersion, ValidatedFact};
use aifina_core::{Money, MoneyError, TenantId};
use serde_json::Value;

/// Operator-selected route, independent of the command payload.
#[derive(Clone, Debug)]
pub struct SubscriptionSource {
    /// Local owner of the source organization.
    pub tenant_id: TenantId,
    /// Expected Billium tenant and subscriber.
    pub tenant_ref: String,
    /// Subscriber whose ordered feed is being consumed.
    pub subscriber_ref: String,
    /// Seller and signing key configuration.
    pub source: TrustedSource,
}

/// Classified evidence after authenticating the route and signed position.
#[derive(Debug)]
pub enum DeliveryRecord {
    /// Known schema, valid transport and economic identity, bounded amounts.
    Known(Box<ValidatedFact>),
    /// Authenticated future version with uninterpreted economics.
    Opaque(UnsupportedVersion),
    /// Authenticated v1 amounts outside the GL domain.
    OutsideLedger(Box<ValidatedFact>, MoneyError),
}

/// Only a verified signature or a verified collection can construct this proof.
#[derive(Debug)]
pub struct AdmittedDelivery {
    previous: i64,
    cursor: i64,
    record: DeliveryRecord,
}

impl AdmittedDelivery {
    /// Immediately preceding position of the admitted prefix.
    pub fn previous(&self) -> i64 {
        self.previous
    }
    /// Signed position.
    pub fn cursor(&self) -> i64 {
        self.cursor
    }
    /// Authenticated evidence for this position.
    pub fn record(&self) -> &DeliveryRecord {
        &self.record
    }
}

fn position(value: &Value) -> Result<i64, FactError> {
    value
        .as_str()
        .and_then(|s| {
            s.parse::<i64>()
                .ok()
                .filter(|n| *n >= 0 && n.to_string() == s)
        })
        .ok_or_else(|| FactError::Contract("invalid signed cursor".into()))
}

impl FactValidator {
    /// Authenticate a single record on a trusted delivery after the supplied prefix.
    pub fn admit_single(
        &self,
        source: &TrustedSource,
        previous: i64,
        raw: &[u8],
        signature: &str,
    ) -> Result<AdmittedDelivery, FactError> {
        let wire = adapters::signed_json(source, raw, signature)?;
        self.admit_member(source, previous, wire)
    }

    /// Verify the signed page and its complete ordered range before returning any members.
    pub fn admit_page(
        &self,
        binding: &SubscriptionSource,
        after: i64,
        raw: &[u8],
        signature: &str,
    ) -> Result<Vec<AdmittedDelivery>, FactError> {
        let mut page = adapters::signed_json(&binding.source, raw, signature)?;
        adapters::check_source(&binding.source, &page)?;
        if page["tenantRef"] != binding.tenant_ref
            || page["subscriberRef"] != binding.subscriber_ref
        {
            return Err(FactError::Untrusted);
        }
        let limit = page["limit"].as_u64().unwrap_or_default();
        let count = page["count"].as_u64();
        let through = position(&page["throughCursor"])?;
        if page["schema"] != "billium.accounting.page.v1"
            || position(&page["afterCursor"])? != after
            || !(1..=100).contains(&limit)
            || count.is_none_or(|n| n > limit)
        {
            return Err(FactError::Contract("invalid signed page range".into()));
        }
        let Value::Array(facts) = page["facts"].take() else {
            return Err(FactError::Contract("signed page missing records".into()));
        };
        if u64::try_from(facts.len()).ok() != count {
            return Err(FactError::Contract("signed page count mismatch".into()));
        }
        let mut previous = after;
        let mut members = Vec::with_capacity(facts.len());
        for fact in facts {
            let member = self.admit_member(&binding.source, previous, fact)?;
            previous = member.cursor;
            members.push(member);
        }
        if previous != through {
            return Err(FactError::Contract("signed throughCursor mismatch".into()));
        }
        Ok(members)
    }

    fn admit_member(
        &self,
        source: &TrustedSource,
        previous: i64,
        wire: Value,
    ) -> Result<AdmittedDelivery, FactError> {
        adapters::check_source(source, &wire)?;
        let cursor = position(&wire["cursorSeq"])?;
        if previous < 0 || cursor <= previous {
            return Err(FactError::Contract(
                "delivery outside ordered prefix".into(),
            ));
        }
        let record = match self.decode_authenticated(source, wire, true) {
            Err(FactError::UnsupportedVersion(e)) => DeliveryRecord::Opaque(e),
            Err(e) => return Err(e),
            Ok(fact) => {
                let d = fact.details();
                let bounded = d.ledger_money().and_then(|_| {
                    d.settled_advance_refs.iter().try_for_each(|a| {
                        Money::new(a.settled_gross_minor, d.money.currency).map(|_| ())
                    })
                });
                match bounded {
                    Ok(()) => DeliveryRecord::Known(Box::new(fact)),
                    Err(error) => DeliveryRecord::OutsideLedger(Box::new(fact), error),
                }
            }
        };
        Ok(AdmittedDelivery {
            previous,
            cursor,
            record,
        })
    }
}
