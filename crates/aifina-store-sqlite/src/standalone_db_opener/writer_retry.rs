//! Linear backoff for contention on BEGIN IMMEDIATE. No sleeps after admission.
use super::{Duration, SqliteOpenError};

/// Per-host writer retry policy. Keep the existing maximum cumulative sleep budget.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WriterRetryPolicy {
    retries: u8,
    step: Duration,
}

impl Default for WriterRetryPolicy {
    fn default() -> Self {
        Self {
            retries: 5,
            step: Duration::from_millis(4),
        }
    }
}

impl WriterRetryPolicy {
    /// Maximum total backoff, excluding the driver's own busy handler.
    pub const MAX_BACKOFF: Duration = Duration::from_millis(60);

    /// Validate the entire schedule up front. Zero retries disables backoff.
    pub fn new(retries: u8, step: Duration) -> Result<Self, SqliteOpenError> {
        let n = u32::from(retries);
        let total = step.checked_mul(n * (n + 1) / 2);
        if retries != 0 && (step.is_zero() || total.is_none_or(|d| d > Self::MAX_BACKOFF)) {
            return Err(SqliteOpenError::Backend(
                "SQLite writer retry schedule outside backoff budget".into(),
            ));
        }
        Ok(Self { retries, step })
    }

    pub(super) fn delays(self) -> impl Iterator<Item = Duration> {
        (1..=self.retries).map(move |n| self.step * u32::from(n))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn writer_schedule_respects_cumulative_budget() -> Result<(), SqliteOpenError> {
        let ms = Duration::from_millis;
        assert!(
            WriterRetryPolicy::default()
                .delays()
                .eq([4, 8, 12, 16, 20].map(ms))
        );
        assert!(
            WriterRetryPolicy::new(0, Duration::ZERO)?
                .delays()
                .next()
                .is_none()
        );
        assert!(
            WriterRetryPolicy::new(3, ms(10))?
                .delays()
                .eq([10, 20, 30].map(ms))
        );
        assert!(WriterRetryPolicy::new(1, Duration::ZERO).is_err());
        assert!(WriterRetryPolicy::new(3, ms(11)).is_err());
        assert!(WriterRetryPolicy::new(u8::MAX, Duration::MAX).is_err());
        Ok(())
    }
}
