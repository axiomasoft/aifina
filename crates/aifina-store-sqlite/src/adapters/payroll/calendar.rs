use super::{BusinessDate, Connection, PayrollRepoAnswer, ProblemDetails, db_err};

pub(super) fn non_working_dates(
    conn: &Connection,
    org: &str,
    mut day: BusinessDate,
    to: BusinessDate,
) -> Result<PayrollRepoAnswer, ProblemDetails> {
    let mut dates = Vec::new();
    while day <= to {
        let working: Option<bool> = conn
            .query_row(
                include_str!("../../../sql/payroll/calendar_day.sql"),
                (org, day.to_string()),
                |r| r.get(0),
            )
            .map_err(db_err)?;
        match working {
            Some(true) => {}
            Some(false) => dates.push(day),
            None => {
                return Err(ProblemDetails::from_code(
                    "aifina.hr.calendar_incomplete",
                    format!("Expected one recognized production calendar day for {day}"),
                )
                .with_status(422)
                .with_hint(
                    "Install the signed production calendar for the organisation and date.",
                ));
            }
        }
        if day == to {
            break;
        }
        day = day.checked_add_days(1).map_err(db_err)?;
    }
    Ok(PayrollRepoAnswer::Dates(dates))
}
