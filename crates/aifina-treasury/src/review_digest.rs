//! Produce a deterministic tenant/day review from committed command receipts.
use aifina_core::{OrgId, ProblemDetails};
use aifina_ports::scenario::{MorningPostHocReviewDigest, ReviewDigestQuery, ReviewedPosting};
use std::collections::{BTreeMap, btree_map::Entry};

/// Replays of the same receipt contribute once. Conflicting evidence fails the query.
pub fn morning_post_hoc_review_digest(
    org: &OrgId,
    query: ReviewDigestQuery,
    rows: impl IntoIterator<Item = ReviewedPosting>,
) -> Result<MorningPostHocReviewDigest, ProblemDetails> {
    let mut receipts = BTreeMap::new();
    for row in rows
        .into_iter()
        .filter(|r| &r.org_id == org && r.posted_on == query.posted_on)
    {
        match receipts.entry(row.receipt_id.clone()) {
            Entry::Occupied(old) if old.get() != &row => {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    "conflicting posting receipts",
                ));
            }
            Entry::Occupied(_) => {}
            Entry::Vacant(slot) => {
                slot.insert(row);
            }
        }
    }
    Ok(MorningPostHocReviewDigest {
        org_id: org.clone(),
        posted_on: query.posted_on,
        postings: receipts.into_values().collect(),
    })
}
