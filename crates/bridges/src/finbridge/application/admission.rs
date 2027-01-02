//! Authenticated delivery and signed collection membership, before any accounting reads.
use super::{FactValidator, TrustedSource, adapters};
use crate::finbridge::{FactError, UnsupportedVersion, ValidatedFact};
use aifina_core::{Money, MoneyError, TenantId};
use serde_json::Value;

/// Operator-selected route, independent of the command payload.
#[derive(Clone, Debug)]
pub struct SubscriptionSource {
    /// Provisioned producer contract.
    pub profile: super::super::FinBridgeProducerProfile,
    /// Local owner of the source organization.
    pub tenant_id: TenantId,
    /// Expected producer tenant and subscriber.
    pub tenant_ref: String,
    /// Subscriber whose ordered feed is being consumed.
    pub subscriber_ref: String,
    /// Seller and signing key configuration.
    pub source: TrustedSource,
}

impl SubscriptionSource {
    /// Match all signed donor coordinates, independent of the local organization.
    pub fn matches_scope(&self, wire: &Value) -> bool {
        adapters::check_source(&self.source, wire).is_ok()
            && wire["tenantRef"] == self.tenant_ref
            && wire["subscriberRef"] == self.subscriber_ref
    }

    /// The scope sent to the donor, derived solely from provisioning.
    pub fn envelope<'a>(
        &'a self,
        schema: &'a str,
    ) -> std::collections::BTreeMap<&'static str, &'a str> {
        [
            ("schema", schema),
            ("tenantRef", self.tenant_ref.as_str()),
            ("subscriberRef", self.subscriber_ref.as_str()),
            ("installationRef", self.source.installation_ref.as_str()),
            ("environment", self.source.environment.as_str()),
            ("sellerRef", self.source.seller_ref.as_str()),
        ]
        .into()
    }

    /// Authenticate the exact receipt corresponding to a single outbound ACK.
    pub fn verify_ack(&self, cursor: i64, raw: &[u8], signature: &str) -> Result<(), FactError> {
        if self.profile.owned_ack() {
            return match crate::finbridge::verify_ack_receipt(self, cursor, raw, signature)? {
                crate::finbridge::AckReceiptOutcome::Confirmed { .. } => Ok(()),
                crate::finbridge::AckReceiptOutcome::ReconciliationRequired { .. } => Err(
                    FactError::Contract("producer cursor ahead of local prefix".into()),
                ),
                crate::finbridge::AckReceiptOutcome::NotRecorded => Err(FactError::Untrusted),
            };
        }
        adapters::signed_json(&self.source, raw, signature)?;
        let mut expected = self.ack_receipt_envelope();
        let position = cursor.to_string();
        expected.insert("ackedCursorSeq", &position);
        if cursor <= 0 || raw != aifina_core::canonicalize_jcs_bytes(&expected)? {
            return Err(FactError::Untrusted);
        }
        Ok(())
    }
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
        let page = adapters::signed_json(&binding.source, raw, signature)?;
        self.page_members(binding, after, page, None)?
            .into_iter()
            .map(|m| m.delivery)
            .collect()
    }

    fn page_members(
        &self,
        binding: &SubscriptionSource,
        after: i64,
        mut page: Value,
        requested_limit: Option<u8>,
    ) -> Result<Vec<CollectionMember>, FactError> {
        if self.profile != binding.profile || !binding.matches_scope(&page) {
            return Err(FactError::Untrusted);
        }
        let limit = page["limit"].as_u64().unwrap_or_default();
        let count = page["count"].as_u64();
        let through = position(&page["throughCursor"])?;
        if page["schema"] != binding.profile.page_schema
            || position(&page["afterCursor"])? != after
            || !(1..=100).contains(&limit)
            || after < 0
            || requested_limit.is_some_and(|n| u64::from(n) != limit)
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
            if fact
                .get("tenantRef")
                .is_some_and(|v| v != &binding.tenant_ref)
                || fact
                    .get("subscriberRef")
                    .is_some_and(|v| v != &binding.subscriber_ref)
            {
                return Err(FactError::Untrusted);
            }
            adapters::check_source(&binding.source, &fact)?;
            let cursor = position(&fact["cursorSeq"])?;
            if cursor <= previous {
                return Err(FactError::Contract(
                    "delivery outside ordered prefix".into(),
                ));
            }
            let delivery = self.admit_member(&binding.source, previous, fact);
            members.push(CollectionMember {
                previous,
                cursor,
                delivery,
            });
            previous = cursor;
        }
        if previous != through {
            return Err(FactError::Contract("signed throughCursor mismatch".into()));
        }
        Ok(members)
    }

    /// Admit a complete page or archive, including the requested range and limit.
    pub fn admit_collection(
        &self,
        binding: &SubscriptionSource,
        collection: &SignedCollection,
    ) -> Result<Vec<AdmittedDelivery>, FactError> {
        self.inspect_collection(binding, collection)?
            .into_iter()
            .map(|m| m.delivery)
            .collect()
    }

    /// Authenticate framing and the entire order even when a member's economics are invalid.
    pub fn inspect_collection(
        &self,
        binding: &SubscriptionSource,
        collection: &SignedCollection,
    ) -> Result<Vec<CollectionMember>, FactError> {
        use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
        use sha2::{Digest, Sha256};
        let raw = collection.body.as_bytes();
        let signature = &collection.signature;
        let page = if let Some(header) = &collection.manifest {
            let bytes = URL_SAFE_NO_PAD
                .decode(header)
                .map_err(|_| FactError::Header)?;
            let mut manifest = adapters::signed_json(&binding.source, &bytes, signature)?;
            if manifest["schema"] != binding.profile.archive_schema
                || !binding.matches_scope(&manifest)
                || aifina_core::canonicalize_jcs_bytes(&manifest)? != bytes
                || manifest["sha256"] != format!("sha256:{:x}", Sha256::digest(raw))
            {
                return Err(FactError::Contract(
                    "invalid signed archive manifest".into(),
                ));
            }
            let mut facts = Vec::new();
            for member in collection.body.split_inclusive('\n') {
                let line = member
                    .strip_suffix('\n')
                    .ok_or_else(|| FactError::Contract("missing archive LF".into()))?;
                aifina_core::scan_json_strict(line.as_bytes())?;
                let fact: Value = serde_json::from_str(line)?;
                if facts.len() >= 100
                    || aifina_core::canonicalize_jcs_bytes(&fact)? != line.as_bytes()
                {
                    return Err(FactError::Contract("invalid archive member".into()));
                }
                facts.push(fact);
            }
            manifest["schema"] = binding.profile.page_schema.clone().into();
            manifest["facts"] = Value::Array(facts);
            manifest
        } else {
            let page = adapters::signed_json(&binding.source, raw, signature)?;
            if aifina_core::canonicalize_jcs_bytes(&page)? != raw {
                return Err(FactError::Contract("noncanonical signed page".into()));
            }
            page
        };
        self.page_members(binding, collection.after, page, Some(collection.limit))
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

/// Original signature and the precise bytes it covered. Page positions are zero-based.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SignedDelivery {
    /// Individually signed envelope.
    Single {
        /// Previous delivered prefix.
        #[serde(with = "cursor_wire")]
        after: i64,
        /// Original bytes, including lexical whitespace.
        body: String,
        /// Signature header.
        signature: String,
    },
    /// Member of a complete signed collection, with its requested range.
    Collection {
        /// Full signed bytes for later replay.
        collection: SignedCollection,
        /// Dispatcher-bound disclosure scope, included in the persisted command fingerprint.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grant: Option<String>,
        /// Position in the authenticated order.
        index: usize,
    },
    /// One member in an authenticated ordered page.
    Page {
        /// Exclusive starting position.
        #[serde(with = "cursor_wire")]
        after: i64,
        /// Original signed page.
        body: String,
        /// Signature over the whole page.
        signature: String,
        /// Index of the selected record.
        index: usize,
    },
}

impl SignedDelivery {
    /// Reverify the original container and each signed predecessor, including older JCS-signed page bytes.
    pub fn inspect(&self, source: &SubscriptionSource) -> Result<Vec<CollectionMember>, FactError> {
        let v = FactValidator::for_profile(&source.profile)?;
        match self {
            Self::Collection { collection, .. } => v.inspect_collection(source, collection),
            Self::Page {
                after,
                body,
                signature,
                ..
            } => {
                let wire = adapters::signed_json(&source.source, body.as_bytes(), signature)?;
                v.page_members(source, *after, wire, None)
            }
            Self::Single {
                after,
                body,
                signature,
            } => {
                let wire = adapters::signed_json(&source.source, body.as_bytes(), signature)?;
                adapters::check_source(&source.source, &wire)?;
                let cursor = position(&wire["cursorSeq"])?;
                if *after < 0 || cursor <= *after {
                    return Err(FactError::Contract("invalid signed successor".into()));
                }
                Ok(vec![CollectionMember {
                    previous: *after,
                    cursor,
                    delivery: v.admit_member(&source.source, *after, wire),
                }])
            }
        }
    }

    /// The member selected by this original proof.
    pub fn index(&self) -> usize {
        match self {
            Self::Page { index, .. } | Self::Collection { index, .. } => *index,
            Self::Single { .. } => 0,
        }
    }

    /// Authenticate the delivery using the contract of its stored proof.
    pub fn admit(&self, source: &SubscriptionSource) -> Result<AdmittedDelivery, FactError> {
        let members = self.inspect(source)?;
        if matches!(self, Self::Page { .. }) {
            // Historical Page admission required every member to be valid.
            let page: Result<Vec<_>, _> = members.into_iter().map(|m| m.delivery).collect();
            return page?
                .into_iter()
                .nth(self.index())
                .ok_or_else(|| FactError::Contract("invalid page index".into()));
        }
        Self::indexed(members, self.index())
    }

    /// Select a member after verifying the complete stored container and its order.
    pub fn admit_indexed(
        &self,
        source: &SubscriptionSource,
    ) -> Result<AdmittedDelivery, FactError> {
        Self::indexed(self.inspect(source)?, self.index())
    }

    fn indexed(
        members: Vec<CollectionMember>,
        index: usize,
    ) -> Result<AdmittedDelivery, FactError> {
        members
            .into_iter()
            .nth(index)
            .ok_or_else(|| FactError::Contract("invalid member index".into()))?
            .delivery
    }
}

/// Original transport evidence plus the expected exclusive start and requested limit.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedCollection {
    /// Exclusive prefix in the request.
    #[serde(with = "cursor_wire")]
    pub after: i64,
    /// Requested number of facts, from one to one hundred.
    pub limit: u8,
    /// Exact UTF-8 bytes of the page or LF-terminated archive.
    pub body: String,
    /// Donor wire signature over the page or manifest.
    pub signature: String,
    /// Base64url manifest header for an offline archive.
    pub manifest: Option<String>,
}

impl SignedCollection {
    /// Original individual proof format used by already committed page members.
    pub fn page_member(&self, index: usize) -> SignedDelivery {
        SignedDelivery::Page {
            after: self.after,
            body: self.body.clone(),
            signature: self.signature.clone(),
            index,
        }
    }

    /// Recover the request limit from the stored page. Admission checks it against the signed range.
    pub fn historical_page(after: i64, body: String, signature: String) -> Result<Self, FactError> {
        #[derive(serde::Deserialize)]
        struct Range {
            limit: u8,
        }
        let limit = serde_json::from_str::<Range>(&body)?.limit;
        Ok(Self {
            after,
            body,
            signature,
            limit,
            manifest: None,
        })
    }
}

/// Member of an authenticated, structurally valid selection.
pub struct CollectionMember {
    /// Signed predecessor, including the requested start for member zero.
    pub previous: i64,
    /// Signed cursor.
    pub cursor: i64,
    /// Independent economic classification, including authenticated refusal.
    pub delivery: Result<AdmittedDelivery, FactError>,
}

/// Decimal-string positions with backward-compatible safe-integer reads.
pub mod cursor_wire {
    pub use aifina_core::money::decimal_i64::serialize;
    use serde::{Deserialize, Deserializer, de};
    use serde_json::Value;

    /// Read a nonnegative canonical decimal or a historical I-JSON safe integer.
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
        let v = Value::deserialize(d)?;
        v.as_i64()
            .filter(|n| (0..=aifina_core::IJSON_MAX_SAFE_INT).contains(n))
            .or_else(|| super::position(&v).ok())
            .ok_or_else(|| de::Error::custom("invalid cursor"))
    }
}
