//! Receipt, production and extension-notice dates for document demands.

use crate::engines::tks::demand_504_builder::{DemandArticle, DemandDeadlines, demand_deadlines};
use crate::engines::upd_503_ukd_502::invalid;
use aifina_core::{BusinessDate, ProblemDetails};
use std::{
    collections::BTreeSet,
    ops::Bound::{Excluded, Unbounded},
};

/// Inclusive working-day deadlines computed from the pack's production calendar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResponseDeadlines {
    /// Receipt and substantive response deadlines.
    pub demand: DemandDeadlines,
    /// Deadline to notify the authority that more time is required.
    pub notification_due_on: BusinessDate,
}

/// Apply the sixth-day acknowledgement, article-dependent answer, and next-day
/// notification rules. Transferred working days come from the supplied calendar.
pub fn response_deadlines(
    delivered: BusinessDate,
    received: BusinessDate,
    article: DemandArticle,
    calendar: &BTreeSet<BusinessDate>,
) -> Result<ResponseDeadlines, ProblemDetails> {
    if article == DemandArticle::Art88_3 {
        return Err(invalid("document production requires article 93 or 93.1"));
    }
    let demand = demand_deadlines(delivered, received, article, calendar)?;
    let notification_due_on = calendar
        .range((Excluded(received), Unbounded))
        .next()
        .copied()
        .ok_or_else(|| invalid("missing working date for extension notification"))?;
    Ok(ResponseDeadlines {
        demand,
        notification_due_on,
    })
}
