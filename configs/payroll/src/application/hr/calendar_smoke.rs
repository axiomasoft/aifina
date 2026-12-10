use super::*;
use crate::ports::PayrollRepoReceipt;
use futures_util::FutureExt;

// Each expected lookup represents one authoritative calendar row.
struct Calendar {
    days: std::collections::VecDeque<(&'static str, bool)>,
}
impl PayrollRepo for Calendar {
    async fn query(&mut self, q: PayrollRepoQuery) -> Result<PayrollRepoAnswer, ProblemDetails> {
        match q {
            PayrollRepoQuery::LoadNonWorkingDates(from, to) => {
                let (expected, working) = self
                    .days
                    .pop_front()
                    .ok_or_else(|| payroll_err("unexpected_read", "unexpected date", 500))?;
                assert_eq!(from.to_string(), expected);
                assert_eq!(from, to);
                Ok(PayrollRepoAnswer::Dates(if working {
                    vec![]
                } else {
                    vec![from]
                }))
            }
            PayrollRepoQuery::LoadOrgTimeZone => Ok(PayrollRepoAnswer::TimeZone(
                OrgTimeZone::parse("Asia/Yekaterinburg")
                    .map_err(|e| payroll_err("invalid_zone", e.to_string(), 500))?,
            )),
            _ => Err(payroll_err("unexpected_read", "unexpected query", 500)),
        }
    }

    async fn mutate(
        &mut self,
        _: PayrollRepoMutation,
        _: i64,
    ) -> Result<PayrollRepoReceipt, ProblemDetails> {
        Err(payroll_err(
            "unexpected_write",
            "calendar is read-only",
            500,
        ))
    }
}

#[test]
fn signed_order_deadlines() -> Result<(), Box<dyn std::error::Error>> {
    let order = BusinessDate::parse("2026-03-06")?;
    let mut repo = Calendar {
        days: [
            ("2026-03-07", true),
            ("2026-04-25", false),
            ("2026-04-26", true),
        ]
        .into(),
    };
    for (event, expected) in [("HIRE", 1_772_909_999_000), ("TRANSFER", 1_777_229_999_000)] {
        assert_eq!(
            calendar::signed_order_deadline(&mut repo, event, order)
                .now_or_never()
                .ok_or("pending")??,
            expected
        );
    }
    for code in ["ДИСТ", "НДОМ"] {
        let err = calendar::signed_order_deadline(&mut repo, code, order)
            .now_or_never()
            .ok_or("pending")?
            .expect_err("retired code");
        assert_eq!(
            (err.status, err.code.as_str()),
            (422, "aifina.payroll.abolished_efs1_code")
        );
    }
    assert!(repo.days.is_empty());
    Ok(())
}
