//! Bounded VALUES lists for the document and asset transaction adapters.
use crate::SqlParam;
use aifina_core::ProblemDetails;
use std::fmt::Write;

/// Group fixed-width parameter rows below the shared SQLite/PostgreSQL bind limit.
/// Only placeholder indices enter the SQL. Each statement starts numbering at one.
pub fn value_batches<const N: usize>(
    mut rows: impl Iterator<Item = Result<[SqlParam; N], ProblemDetails>>,
) -> impl Iterator<Item = Result<(String, Vec<SqlParam>), ProblemDetails>> {
    const { assert!(N > 0 && N <= 999) };
    std::iter::from_fn(move || {
        // Even an unbounded iterator can reserve at most one batch.
        let capacity = rows.size_hint().0.min(999 / N);
        let mut values = String::with_capacity(capacity * (5 * N + 2));
        let mut args = Vec::with_capacity(capacity * N);
        for row in rows.by_ref().take(999 / N) {
            let row = match row {
                Ok(row) => row,
                Err(error) => return Some(Err(error)),
            };
            if !args.is_empty() {
                values.push(',');
            }
            values.push('(');
            for (column, param) in row.into_iter().enumerate() {
                if column != 0 {
                    values.push(',');
                }
                args.push(param);
                let _ = write!(values, "${}", args.len());
            }
            values.push(')');
        }
        (!args.is_empty()).then_some(Ok((values, args)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_batch_restarts_bind_numbers_and_keeps_remaining_values() -> Result<(), ProblemDetails> {
        let mut batches =
            value_batches((0..501).map(|i| Ok([SqlParam::Int(i), SqlParam::Int(-i)])));
        let (sql, args) = batches.next().expect("full batch")?;
        assert!(sql.starts_with("($1,$2),($3,$4)"));
        assert!(sql.ends_with("($997,$998)"));
        assert_eq!(args.len(), 998);
        let (sql, args) = batches.next().expect("tail batch")?;
        assert_eq!(sql, "($1,$2),($3,$4)");
        assert!(matches!(
            args.as_slice(),
            [
                SqlParam::Int(499),
                SqlParam::Int(-499),
                SqlParam::Int(500),
                SqlParam::Int(-500)
            ]
        ));
        assert!(batches.next().is_none());
        Ok(())
    }

    #[test]
    fn empty_input_and_failed_row_never_emit_partial_sql() {
        assert!(value_batches::<1>(std::iter::empty()).next().is_none());
        let error = ProblemDetails::from_code("aifina.validation.invalid_payload", "bad row");
        let mut batches = value_batches([Ok([SqlParam::Int(1)]), Err(error.clone())].into_iter());
        assert_eq!(
            batches
                .next()
                .expect("failed batch")
                .expect_err("row error"),
            error
        );
        assert!(batches.next().is_none());
    }
}
