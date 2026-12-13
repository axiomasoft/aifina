//! Route a full red reversal only to a calendar month open in every emitted book.
use super::{Param, ProblemDetails, ScenarioJournal, Step, invalid};
use aifina_core::BusinessDate;
use std::collections::BTreeSet;

pub(super) async fn posting_date<D: ScenarioJournal>(
    db: &mut D,
    org: &str,
    step: &Step,
) -> Result<BusinessDate, ProblemDetails> {
    let original = step.posting.occurred_on;
    let date = original.to_string();
    let books = step
        .posting
        .entries
        .iter()
        .map(|e| e.book_code.as_str())
        .collect::<BTreeSet<_>>();
    let first = books.first().ok_or_else(|| invalid("empty posting"))?;
    // Only installed periods are candidates. Never let the journal create an
    // unapproved future month just because no lock row was found.
    let months = db
        .rows(
            "SELECT period_id FROM fin_period_lock WHERE org_id=$1 AND book_code=$2
         AND period_id >= $3 AND lock_status='OPEN' ORDER BY period_id",
            bind![org, *first, &date[..7]],
        )
        .await?;
    'month: for row in months {
        let month = row["period_id"].as_str();
        for book in &books {
            if D::PG {
                // transition_book_period takes this key exclusively. FOR SHARE
                // would also apply the register-only UPDATE policy under RLS.
                db.execute(
                    "SELECT pg_advisory_xact_lock_shared(hashtextextended($1,0))",
                    bind![format!("{org}:period:{book}:{month}")],
                )
                .await?;
            }
            // Fresh statement snapshot after waiting for a competing close.
            if db
                .rows(
                    "SELECT period_id FROM fin_period_lock WHERE org_id=$1 AND book_code=$2
                 AND period_id=$3 AND lock_status='OPEN'",
                    bind![org, *book, month],
                )
                .await?
                .is_empty()
            {
                continue 'month;
            }
        }
        let day = BusinessDate::parse(&format!("{month}-01"))
            .map_err(invalid)?
            .max(original);
        let share = if D::PG { " FOR SHARE" } else { "" };
        if db
            .rows(
                &format!(
                    "SELECT lock_status FROM tax_period_lock WHERE org_id=$1
            AND period_start<=$2 AND period_end>=$2 ORDER BY id{share}"
                ),
                bind![org, day.to_string()],
            )
            .await?
            .iter()
            .all(|r| r["lock_status"] == "OPEN")
        {
            return Ok(day);
        }
    }
    Err(aifina_core::problem_from_code(
        "aifina.ledger.period_closed",
        "No open posting period for scenario compensation",
    )
    .with_status(409))
}
