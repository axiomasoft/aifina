//! Process-wide monotonic ULID timestamp and entropy generation.

use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use super::UlidError;

struct MonotonicUlidState {
    last_ms: Option<u64>,
    last_hi: u16,
    last_lo: u64,
}

impl MonotonicUlidState {
    const fn new() -> Self {
        Self {
            last_ms: None,
            last_hi: 0,
            last_lo: 0,
        }
    }

    /// Returns the next `(timestamp, rand_hi, rand_lo)` triple. A new millisecond draws fresh
    /// OS entropy so replicas sharing a PID (containers run as PID 1) and start time cannot emit
    /// the same IDs; within one millisecond the 80-bit part is incremented for monotonicity.
    fn advance(&mut self, now_ms: u64) -> Result<(u64, u16, u64), UlidError> {
        let mut timestamp = self.last_ms.unwrap_or(now_ms);
        if self.last_ms.is_none_or(|last| now_ms > last) {
            let (hi, lo) = fresh_entropy()?;
            timestamp = now_ms;
            // Keep the top bit clear so at least 2^79 monotonic increments fit in one millisecond.
            self.last_hi = hi & 0x7FFF;
            self.last_lo = lo;
        } else {
            let (next_lo, carry) = self.last_lo.overflowing_add(1);
            self.last_lo = next_lo;
            if carry {
                let (next_hi, hi_carry) = self.last_hi.overflowing_add(1);
                self.last_hi = next_hi;
                if hi_carry {
                    timestamp = timestamp.saturating_add(1) & 0x0000_FFFF_FFFF_FFFF;
                }
            }
        }
        self.last_ms = Some(timestamp);
        Ok((timestamp, self.last_hi, self.last_lo))
    }
}

fn fresh_entropy() -> Result<(u16, u64), UlidError> {
    let mut buf = [0u8; 10];
    getrandom::fill(&mut buf).map_err(|_| UlidError::EntropyUnavailable)?;
    let [h0, h1, l0, l1, l2, l3, l4, l5, l6, l7] = buf;
    Ok((
        u16::from_le_bytes([h0, h1]),
        u64::from_le_bytes([l0, l1, l2, l3, l4, l5, l6, l7]),
    ))
}

static MONO_STATE: Mutex<MonotonicUlidState> = Mutex::new(MonotonicUlidState::new());

pub(super) fn next_parts() -> Result<(u64, u16, u64), UlidError> {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0u64, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        & 0x0000_FFFF_FFFF_FFFF;

    MONO_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .advance(now_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_generators_in_same_millisecond_do_not_collide() -> Result<(), UlidError> {
        // Two replicas with the same PID, start time and counter must still diverge.
        let now_ms = 1_767_225_600_000;
        let a = MonotonicUlidState::new().advance(now_ms)?;
        let b = MonotonicUlidState::new().advance(now_ms)?;
        assert_eq!(a.0, b.0);
        assert_ne!(
            (a.1, a.2),
            (b.1, b.2),
            "entropy must come from the OS CSPRNG"
        );
        assert!(a.1 <= 0x7FFF && b.1 <= 0x7FFF);
        Ok(())
    }
}
