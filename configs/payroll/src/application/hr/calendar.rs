use super::{
    BusinessDate, PayrollRepo, PayrollRepoAnswer, PayrollRepoQuery, ProblemDetails,
    load_org_time_zone,
};
use crate::domain::{end_of_efs1_day, first_efs1_candidate, next_day, payroll_err};

pub(super) async fn signed_order_deadline<R: PayrollRepo>(
    repo: &mut R,
    event_code: &str,
    order_date: BusinessDate,
) -> Result<i64, ProblemDetails> {
    let mut day = first_efs1_candidate(event_code, order_date)?;
    loop {
        match repo
            .query(PayrollRepoQuery::LoadNonWorkingDates(day, day))
            .await?
        {
            PayrollRepoAnswer::Dates(days) if days.is_empty() => {
                return end_of_efs1_day(day, &load_org_time_zone(repo).await?);
            }
            PayrollRepoAnswer::Dates(days) if days.as_slice() == [day] => day = next_day(day)?,
            _ => {
                return Err(payroll_err(
                    "aifina.hr.calendar_incomplete",
                    format!("Calendar did not resolve {day}"),
                    422,
                )
                .with_hint(
                    "Install the signed production calendar for the organisation and date.",
                ));
            }
        }
    }
}
