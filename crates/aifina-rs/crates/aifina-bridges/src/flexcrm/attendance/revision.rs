//! Decisions on the transaction's org-scoped inbox reads.
use super::invalid;
use super::{AttendanceBatch, AttendanceEnvelope, Mode, Payload};
use aifina_core::{BusinessDate, ProblemDetails};
use aifina_ledger::{domain::coa::BookScope, ports::settlement::SettlementRepository};

fn stale() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.seams.attendance_stale_revision",
        "conflicting attendance revision",
    )
    .with_status(409)
}

/// Apply an unseen UUID or return the original persisted result.
#[derive(Debug)]
pub enum Revision<T> {
    /// Continue with a locked stream lookup.
    Unseen(AttendanceBatch),
    /// Exact replay, including when later revisions exist.
    Replay(T),
}

impl AttendanceEnvelope {
    /// Supply the digest and outcome found by (org, batch UUID), before consulting the stream.
    pub fn identify<T>(self, known: Option<(&str, T)>) -> Result<Revision<T>, ProblemDetails> {
        match known {
            Some((digest, outcome)) if digest == self.digest => Ok(Revision::Replay(outcome)),
            Some(_) => Err(stale()),
            None => self.decode().map(Revision::Unseen),
        }
    }
}

impl AttendanceBatch {
    /// Verify the latest accepted revision and mode in this org/month/scope.
    pub fn check_revision(&self, latest: Option<(i64, Mode)>) -> Result<(), ProblemDetails> {
        let mode = match self.payload {
            Payload::Summary(_) => Mode::SummaryGlPostings,
            Payload::Timesheet(_) => Mode::RawTimesheetT13,
        };
        if latest.is_some_and(|(n, previous)| n >= self.revision_no || previous != mode) {
            return Err(stale());
        }
        Ok(())
    }
}

/// First date on or after the economic date open in both books for a replacement and reversal.
pub async fn posting_date(
    tx: &mut impl SettlementRepository,
    mut date: BusinessDate,
) -> Result<BusinessDate, ProblemDetails> {
    'search: loop {
        let period = format!("{:04}-{:02}", date.inner().year(), date.inner().month());
        for book in [BookScope::Rsbu, BookScope::Mgmt] {
            if !tx
                .load_period_lock(book, &period)
                .await?
                .is_open_for_rewind()
            {
                let next = tx.find_first_open_date(book, date).await?;
                if next <= date {
                    return Err(invalid("inconsistent open payroll period"));
                }
                date = next;
                continue 'search;
            }
        }
        return Ok(date);
    }
}
