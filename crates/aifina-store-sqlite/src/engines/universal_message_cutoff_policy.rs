//! Receipt selection and transport-envelope planning before any signing or dispatch.
use aifina_core::{BusinessDate, DocumentId, PrefixedUlid, UlidError};
use aifina_ports::edo::CounterpartyRoutingInfo;
use jiff::civil::Date;

/// Technological receipts applicable on the supplied business date.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UniversalMessageCutoffPolicy {
    /// Emit both the legacy receipt and the universal message.
    DualReceipt,
    /// Emit only the universal message.
    UsOnly,
}

impl UniversalMessageCutoffPolicy {
    /// The first universal-message-only day is 2027-01-11, inclusive.
    #[must_use]
    pub fn on(date: BusinessDate) -> Self {
        Self::for_mailbox(date, None)
    }

    pub(super) fn for_mailbox(date: BusinessDate, start: Option<BusinessDate>) -> Self {
        let default = Date::constant(2027, 1, 11);
        let cutoff = start.map_or(default, |day| day.inner().min(default));
        if date.inner() < cutoff {
            Self::DualReceipt
        } else {
            Self::UsOnly
        }
    }
}

/// A transport envelope with its own local identity and ordered primary documents.
#[derive(Debug, Eq, PartialEq)]
pub struct PlannedEnvelope<'a> {
    /// Fresh local transport identity allocated by the caller.
    pub id: PrefixedUlid,
    /// One UPD/UKD on roaming routes.
    pub documents: &'a [DocumentId],
}

/// Apply the provider preflight. Allocate one fresh ID per resulting envelope.
/// The caller supplies its ID generator so planning requires no clock, I/O or signer.
pub fn plan_envelopes<'a>(
    route: &CounterpartyRoutingInfo,
    documents: &'a [DocumentId],
    mut fresh_envelope_id: impl FnMut() -> Result<PrefixedUlid, UlidError>,
) -> Result<Vec<PlannedEnvelope<'a>>, UlidError> {
    let capacity = if route.is_roaming || route.roaming_requires_single_document_per_envelope {
        1
    } else {
        documents.len().max(1)
    };
    documents
        .chunks(capacity)
        .map(|documents| {
            Ok(PlannedEnvelope {
                id: fresh_envelope_id()?,
                documents,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn edo_cutoff_policy_and_roaming_split() {
        for (day, expected) in [
            (10, UniversalMessageCutoffPolicy::DualReceipt),
            (11, UniversalMessageCutoffPolicy::UsOnly),
        ] {
            assert_eq!(
                UniversalMessageCutoffPolicy::on(
                    BusinessDate::new(2027, 1, day).expect("business date")
                ),
                expected
            );
        }
        // Diadoc (2BM) preflight for an SBIS (2BE) recipient.
        let mut route = CounterpartyRoutingInfo {
            counterparty_participant_id: "2BE-recipient".into(),
            operator_code: "sbis".into(),
            is_roaming: true,
            roaming_requires_single_document_per_envelope: false,
        };
        let docs = [1, 2, 3].map(|i| DocumentId::from_parts(0, 0, i));
        let mut serial = 0;
        let mut fresh = || {
            serial += 1;
            PrefixedUlid::from_parts("env", 0, 0, serial)
        };
        let split = plan_envelopes(&route, &docs, &mut fresh).expect("roaming envelopes");
        assert_eq!(split.len(), 3);
        assert_eq!(
            split.iter().map(|e| &e.id).collect::<BTreeSet<_>>().len(),
            3
        );
        for (envelope, doc) in split.iter().zip(&docs) {
            assert_eq!(envelope.documents, std::slice::from_ref(doc));
        }
        route.is_roaming = false;
        let local = plan_envelopes(&route, &docs, &mut fresh).expect("local envelope");
        assert_eq!(local.len(), 1);
        assert_eq!(local[0].documents, docs);
        assert!(
            plan_envelopes(&route, &[], &mut fresh)
                .expect("empty batch")
                .is_empty()
        );
    }
}
