//! Roll a physical count back to a consistent movement-sequence snapshot.
use crate::*;

/// Count expressed at snapshot time and its signed difference from the book.
#[derive(Debug, PartialEq, Eq)]
pub struct StocktakeCount {
    /// Raw count less intervening signed movements.
    pub adjusted: QtyMicro,
    /// Positive surplus or negative shortage.
    pub variance: QtyMicro,
}

/// Reconcile one position over (snapshot_seq, scan_seq] in its organization.
pub fn reconcile<'a>(
    position: &Position,
    snapshot_seq: i64,
    scan_seq: i64,
    raw: QtyMicro,
    book_at_snapshot: QtyMicro,
    movements: impl IntoIterator<Item = (i64, &'a Movement)>,
) -> Result<StocktakeCount, StockError> {
    if snapshot_seq < 0 || scan_seq < snapshot_seq || raw.0 < 0 {
        return Err(StockError::Invalid("invalid stocktake scan"));
    }
    let mut adjusted = i128::from(raw.0);
    for (seq, movement) in movements {
        if seq > snapshot_seq && seq <= scan_seq && movement.position == *position {
            adjusted = adjusted
                .checked_sub(i128::from(movement.qty.0))
                .ok_or(MoneyError::Overflow)?;
        }
    }
    let adjusted = i64::try_from(adjusted).map_err(|_| MoneyError::Overflow)?;
    Ok(StocktakeCount {
        adjusted: QtyMicro(adjusted),
        variance: QtyMicro(
            adjusted
                .checked_sub(book_at_snapshot.0)
                .ok_or(MoneyError::Overflow)?,
        ),
    })
}
