//! Checkpoint and delta accounting, including retroactive movements.
use super::balance::invalid;
use aifina_core::{BusinessDate, ProblemDetails};
/// Closing balance through a date for rows observed up to a commit-ordered watermark.
#[derive(Debug, Clone, Copy)]
pub struct Checkpoint {
    /// Last effective date included.
    pub through: BusinessDate,
    /// Last committed sequence observed.
    pub watermark: i64,
    /// Signed minor units.
    pub closing: i64,
}
/// Sum only rows outside the checkpoint rectangle and within the requested date.
pub fn balance_as_of(
    as_of: BusinessDate,
    checkpoint: Option<Checkpoint>,
    movements: impl IntoIterator<Item = (BusinessDate, i64, i64)>,
) -> Result<i64, ProblemDetails> {
    let checkpoint = checkpoint.filter(|c| c.through <= as_of);
    let mut balance = i128::from(checkpoint.map_or(0, |c| c.closing));
    for (date, seq, amount) in movements {
        if date <= as_of && checkpoint.is_none_or(|c| date > c.through || seq > c.watermark) {
            balance = balance
                .checked_add(i128::from(amount))
                .ok_or_else(|| invalid("balance overflow"))?;
        }
    }
    i64::try_from(balance).map_err(|_| invalid("balance exceeds i64"))
}
