//! Deterministic clock, seed tokens, ULID generator, virtual disk, and `DST-F01..DST-F15`.

use std::cmp::{Ordering, Reverse};
use std::collections::{BTreeMap, BinaryHeap};
use std::io::Write;

use rand_chacha::ChaCha8Rng;
use rand_chacha::rand_core::{RngCore, SeedableRng};

/// Maximum simulated clock skew (`±30_000 ms`).
pub const MAX_CLOCK_SKEW_MS: i64 = 30_000;
/// Minimum swarm fault trigger probability in basis points.
pub const MIN_FAULT_PROB_BP: u32 = 150;
/// Maximum swarm fault trigger probability in basis points.
pub const MAX_FAULT_PROB_BP: u32 = 2_200;

/// Fifteen deterministic single-threaded fault injectors (`DST-F01..DST-F15`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DstFaultCode {
    /// PG drop mid-COMMIT (`DST-F01`).
    DstF01PgDropMidCommit = 0,
    /// PG serialization `40001` / deadlock `40P01` (`DST-F02`).
    DstF02PgSerializationOrDeadlock = 1,
    /// SQLite lock storm (`DST-F03`).
    DstF03SqliteBusyStorm = 2,
    /// Disk full `ENOSPC` / `EIO` (`DST-F04`).
    DstF04DiskEnospcOrEio = 3,
    /// Clock skew `±30_000 ms` (`DST-F05`).
    DstF05ClockSkew30s = 4,
    /// Single-bit CAS/backup corruption (`DST-F06`).
    DstF06CasOneByteBitflip = 5,
    /// WASM OOM or fuel exhaustion (`DST-F07`).
    DstF07WasmOomOrOutOfFuel = 6,
    /// Stale `seal.jcs` epoch replay (`DST-F08`).
    DstF08StaleSealJcsReplay = 7,
    /// Crash after `TX1` before `TX2` (`DST-F09`).
    DstF09CrashAfterTx1BeforeTx2 = 8,
    /// `WAIT FOR LSN` 8 KiB WAL timeout (`DST-F10`).
    DstF10WaitForLsnTimeout8kBoundary = 9,
    /// Dirty pooler connection after abort (`DST-F11`).
    DstF11OdysseyDirtyConnAfterAbort = 10,
    /// Expired zombie lease token (`DST-F12`).
    DstF12ZombieLeaseTokenExpiry = 11,
    /// Concurrent `policy_epoch` bump on rollup (`DST-F13`).
    DstF13PolicyEpochRaceOnRollup = 12,
    /// Kill-switch mid-batch (`DST-F14`).
    DstF14KillSwitchMidBatch = 13,
    /// Power-loss torn write on Slot B (`DST-F15`).
    DstF15SlotBTornWrite = 14,
}

impl DstFaultCode {
    /// All 15 deterministic fault injectors.
    pub const ALL: [Self; 15] = [
        Self::DstF01PgDropMidCommit,
        Self::DstF02PgSerializationOrDeadlock,
        Self::DstF03SqliteBusyStorm,
        Self::DstF04DiskEnospcOrEio,
        Self::DstF05ClockSkew30s,
        Self::DstF06CasOneByteBitflip,
        Self::DstF07WasmOomOrOutOfFuel,
        Self::DstF08StaleSealJcsReplay,
        Self::DstF09CrashAfterTx1BeforeTx2,
        Self::DstF10WaitForLsnTimeout8kBoundary,
        Self::DstF11OdysseyDirtyConnAfterAbort,
        Self::DstF12ZombieLeaseTokenExpiry,
        Self::DstF13PolicyEpochRaceOnRollup,
        Self::DstF14KillSwitchMidBatch,
        Self::DstF15SlotBTornWrite,
    ];

    /// Canonical code string (`DST-F01..DST-F15`).
    pub const fn code(self) -> &'static str {
        const C: [&str; 15] = [
            "DST-F01", "DST-F02", "DST-F03", "DST-F04", "DST-F05", "DST-F06", "DST-F07", "DST-F08",
            "DST-F09", "DST-F10", "DST-F11", "DST-F12", "DST-F13", "DST-F14", "DST-F15",
        ];
        C[self as usize]
    }
}

/// Replayable deterministic seed token (`vopr1:<16-hex>:<steps>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VoprSeed {
    /// 64-bit simulation seed.
    pub seed: u64,
    /// Steps in trace.
    pub steps: usize,
}

impl VoprSeed {
    /// Parses `vopr1:<16-hex>:<steps>`, `vopr1:<16-hex>`, or `0x<hex>`.
    pub fn parse_token(raw: &str, default_steps: usize) -> Result<Self, String> {
        let t = raw.trim();
        let (hex, steps) = if let Some(rest) = t.strip_prefix("vopr1:") {
            let mut it = rest.split(':');
            let h = it.next().ok_or_else(|| "missing hex".to_owned())?;
            let st = match it.next() {
                Some(s) => s.parse().map_err(|e| format!("bad steps: {e}"))?,
                None => default_steps,
            };
            if it.next().is_some() {
                return Err("extra token segment".to_owned());
            }
            (h, st)
        } else {
            (
                t.trim_start_matches("0x").trim_start_matches("0X"),
                default_steps,
            )
        };
        let seed = u64::from_str_radix(hex, 16).map_err(|e| format!("bad hex: {e}"))?;
        Ok(Self { seed, steps })
    }
    /// Formats `vopr1:<16-hex>:<steps>`.
    pub fn token(&self) -> String {
        format!("vopr1:{:016x}:{}", self.seed, self.steps)
    }
    /// Formats `AIFINA_VOPR_SEED=vopr1:<16-hex>:<steps>`.
    pub fn banner(&self) -> String {
        format!("AIFINA_VOPR_SEED={}", self.token())
    }
    /// Writes the banner to `writer` before step `0`.
    pub fn write_banner(&self, writer: &mut impl Write) -> std::io::Result<()> {
        writeln!(writer, "{}", self.banner())
    }
    /// Emits the banner to `stderr` before step `0`.
    pub fn emit_stderr_banner(&self) {
        eprintln!("{}", self.banner());
    }
    /// Derives `BLAKE3(master_seed || u64::from(trace_idx))[..8]`.
    pub fn derive_trace_seed(master_seed: u64, trace_idx: u32) -> u64 {
        let mut buf = [0u8; 16];
        buf[..8].copy_from_slice(&master_seed.to_le_bytes());
        buf[8..].copy_from_slice(&u64::from(trace_idx).to_le_bytes());
        let mut out = [0u8; 8];
        out.copy_from_slice(&blake3::hash(&buf).as_bytes()[..8]);
        u64::from_le_bytes(out)
    }
}

/// Virtual clock with bounded skew (`±30_000 ms`) and monotonic HLC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimClock {
    monotonic_ms: i64,
    skew_ms: i64,
    hlc_last_ms: i64,
}

impl SimClock {
    /// Creates a clock starting at `start_epoch_ms`.
    pub const fn new(start_epoch_ms: i64) -> Self {
        Self {
            monotonic_ms: start_epoch_ms,
            skew_ms: 0,
            hlc_last_ms: start_epoch_ms,
        }
    }
    /// Monotonic time in ms.
    pub const fn monotonic_ms(&self) -> i64 {
        self.monotonic_ms
    }
    /// Skew in ms (`[-30_000, +30_000]`).
    pub const fn skew_ms(&self) -> i64 {
        self.skew_ms
    }
    /// Wall time `monotonic_ms + skew_ms`.
    pub const fn wall_ms(&self) -> i64 {
        self.monotonic_ms.saturating_add(self.skew_ms)
    }
    /// Advances monotonic time by `delta.max(0)`.
    pub fn advance_ms(&mut self, delta: i64) {
        self.monotonic_ms = self.monotonic_ms.saturating_add(delta.max(0));
    }
    /// Clamps skew to `[-30_000, +30_000]`.
    pub fn set_skew_ms(&mut self, skew: i64) {
        self.skew_ms = skew.clamp(-MAX_CLOCK_SKEW_MS, MAX_CLOCK_SKEW_MS);
    }
    /// Monotonic HLC tick invariant under negative wall jumps.
    pub fn tick_hlc(&mut self) -> i64 {
        self.hlc_last_ms = self.hlc_last_ms.max(self.wall_ms()).saturating_add(1);
        self.hlc_last_ms
    }
}

/// Deterministic `PrefixedUlid` generator using domain-separated `ChaCha8Rng`.
#[derive(Debug, Clone)]
pub struct FixedPrefixedUlidGenerator {
    rng: ChaCha8Rng,
    counter: u64,
}

impl FixedPrefixedUlidGenerator {
    const CROCKFORD: &'static [u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

    /// Creates a domain-separated ULID generator for `seed`.
    pub fn new(seed: u64) -> Self {
        let mut rng = ChaCha8Rng::seed_from_u64(seed ^ 0x554C_4944_5F47_454E);
        rng.set_stream(0);
        Self { rng, counter: 1 }
    }

    /// Generates `^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$`.
    pub fn next_id(&mut self, prefix: &str, ts_ms: i64) -> String {
        self.counter = self.counter.wrapping_add(1);
        let ts = u64::try_from(ts_ms.max(0)).unwrap_or(0) & 0xFFFF_FFFF_FFFF;
        let lo = self.rng.next_u64() ^ self.counter;
        let hi = u16::try_from(self.rng.next_u32() & 0xFFFF).unwrap_or(0);
        let mut val = (u128::from(ts) << 80) | (u128::from(hi) << 64) | u128::from(lo);
        let mut chars = [b'0'; 26];
        for slot in chars.iter_mut().rev() {
            *slot = Self::CROCKFORD[(val & 31) as usize];
            val >>= 5;
        }
        chars[0] = Self::CROCKFORD[((ts >> 45) & 7) as usize];
        format!(
            "{prefix}_{}",
            std::str::from_utf8(&chars).unwrap_or("00000000000000000000000000")
        )
    }
}

/// Virtual disk with `enospc_armed`, power-loss reordering/torn-write, and 1-bit flip.
#[derive(Debug, Default, Clone)]
pub struct SimDisk {
    durable: BTreeMap<String, Vec<u8>>,
    unflushed: BTreeMap<String, Vec<Vec<u8>>>,
    /// When true, writes return `"ENOSPC"` and `fsync` returns `"EIO"`.
    pub enospc_armed: bool,
}

impl SimDisk {
    /// Buffers an unflushed write unless `enospc_armed`.
    pub fn write_unflushed(&mut self, path: &str, data: Vec<u8>) -> Result<(), &'static str> {
        if self.enospc_armed {
            return Err("ENOSPC");
        }
        self.unflushed
            .entry(path.to_owned())
            .or_default()
            .push(data);
        Ok(())
    }
    /// Flushes latest pending write to durable storage unless `enospc_armed`.
    pub fn fsync_file(&mut self, path: &str) -> Result<(), &'static str> {
        if self.enospc_armed {
            return Err("EIO");
        }
        if let Some(mut q) = self.unflushed.remove(path)
            && let Some(last) = q.pop()
        {
            self.durable.insert(path.to_owned(), last);
        }
        Ok(())
    }
    /// Simulates power loss: drop, `fsync`-reordering, or torn write.
    pub fn simulate_power_loss(&mut self, rng: &mut ChaCha8Rng) {
        for (path, mut writes) in std::mem::take(&mut self.unflushed) {
            if writes.is_empty() {
                continue;
            }
            match rng.next_u32() % 3 {
                0 => {}
                1 => {
                    let i = (rng.next_u32() as usize) % writes.len();
                    self.durable.insert(path, writes.swap_remove(i));
                }
                _ => {
                    let mut buf = writes.pop().unwrap_or_default();
                    if buf.len() > 1 {
                        buf.truncate(1 + ((rng.next_u64() as usize) % (buf.len() - 1)));
                    }
                    self.durable.insert(path, buf);
                }
            }
        }
    }
    /// Flips 1 deterministic bit inside a durable file.
    pub fn corrupt_one_byte(&mut self, path: &str, rng: &mut ChaCha8Rng) -> bool {
        if let Some(d) = self.durable.get_mut(path)
            && !d.is_empty()
        {
            let i = (rng.next_u64() as usize) % d.len();
            d[i] ^= 1u8 << (rng.next_u32() % 8);
            return true;
        }
        false
    }
    /// Reads durable bytes for `path`.
    pub fn read_durable(&self, path: &str) -> Option<&[u8]> {
        self.durable.get(path).map(Vec::as_slice)
    }
}

/// Swarm fault profile (`3..=12` active injectors, `150..=2200` bp probability).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwarmWeights {
    /// Per-fault weight (`0` disabled, `1..=100` active).
    pub fault_weights: [u32; 15],
    /// Trigger probability in basis points (`150..=2200`).
    pub fault_probability_bp: u32,
}

impl SwarmWeights {
    /// Samples a deterministic swarm profile.
    pub fn sample(rng: &mut ChaCha8Rng) -> Self {
        let mut w = [0u32; 15];
        let k = 3 + ((rng.next_u32() as usize) % 10);
        let mut chosen = 0usize;
        for (i, slot) in w.iter_mut().enumerate() {
            let rem = u32::try_from(15 - i).unwrap_or(1);
            let need = u32::try_from(k.saturating_sub(chosen)).unwrap_or(0);
            if need > 0 && (rng.next_u32() % rem) < need {
                *slot = 1 + (rng.next_u32() % 100);
                chosen += 1;
            }
        }
        let span = MAX_FAULT_PROB_BP - MIN_FAULT_PROB_BP + 1;
        Self {
            fault_weights: w,
            fault_probability_bp: MIN_FAULT_PROB_BP + (rng.next_u32() % span),
        }
    }
    /// Active fault count.
    pub fn active_count(&self) -> usize {
        self.fault_weights.iter().filter(|&&x| x > 0).count()
    }
    /// Picks a fault according to probability and weights.
    pub fn pick_fault(&self, rng: &mut ChaCha8Rng) -> Option<DstFaultCode> {
        let total: u32 = self.fault_weights.iter().sum();
        if total == 0 || (rng.next_u32() % 10_000) >= self.fault_probability_bp {
            return None;
        }
        let mut roll = rng.next_u32() % total;
        for (f, &w) in DstFaultCode::ALL.iter().zip(self.fault_weights.iter()) {
            if roll < w {
                return Some(*f);
            }
            roll -= w;
        }
        Some(DstFaultCode::ALL[0])
    }
}

/// Ordered event `(deliver_at_ms, seq, op)` in the single-threaded simulation queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledEvent<Op>(pub i64, pub u64, pub Op);
impl<Op: Eq> PartialOrd for ScheduledEvent<Op> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl<Op: Eq> Ord for ScheduledEvent<Op> {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.0, self.1).cmp(&(other.0, other.1))
    }
}
/// Single-threaded min-heap event queue ordered by `(deliver_at_ms, seq)`.
pub type DeterministicEventQueue<Op> = BinaryHeap<Reverse<ScheduledEvent<Op>>>;

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::PrefixedUlid;
    use std::collections::BTreeSet;

    #[test]
    fn vopr_seed_sim_clock_ulid_sim_disk_and_all_15_dst_faults() -> Result<(), String> {
        let s1 = VoprSeed::parse_token("vopr1:a1f1aa2026000001:500", 60)?;
        assert_eq!((s1.seed, s1.steps), (0xA1F1_AA20_2600_0001, 500));
        assert_eq!(
            VoprSeed::parse_token("0x2a", 60)?,
            VoprSeed {
                seed: 42,
                steps: 60
            }
        );
        let mut b = Vec::new();
        s1.write_banner(&mut b).map_err(|e| e.to_string())?;
        assert_eq!(b, b"AIFINA_VOPR_SEED=vopr1:a1f1aa2026000001:500\n");
        assert_ne!(
            VoprSeed::derive_trace_seed(s1.seed, 0),
            VoprSeed::derive_trace_seed(s1.seed, 1)
        );

        let mut c = SimClock::new(1_767_225_600_000);
        c.set_skew_ms(95_000);
        let h1 = c.tick_hlc();
        c.set_skew_ms(-95_000);
        assert_eq!(c.skew_ms(), -30_000);
        assert!(c.tick_hlc() > h1);
        c.advance_ms(-10);
        c.advance_ms(250);
        assert_eq!(c.monotonic_ms(), 1_767_225_600_250);

        let (mut ua, mut ub) = (
            FixedPrefixedUlidGenerator::new(s1.seed),
            FixedPrefixedUlidGenerator::new(s1.seed),
        );
        for p in ["org", "doc", "jrn", "tax"] {
            let x = ua.next_id(p, c.monotonic_ms());
            assert_eq!(x, ub.next_id(p, c.monotonic_ms()));
            assert_eq!(
                PrefixedUlid::parse(&x).map_err(|e| e.to_string())?.prefix(),
                p
            );
        }

        let mut d = SimDisk {
            enospc_armed: true,
            ..SimDisk::default()
        };
        assert_eq!(
            (d.write_unflushed("w", vec![1]), d.fsync_file("w")),
            (Err("ENOSPC"), Err("EIO"))
        );
        d.enospc_armed = false;
        d.write_unflushed("cas", b"0123456789abcdef".to_vec())?;
        d.fsync_file("cas")?;
        let orig = d
            .read_durable("cas")
            .ok_or_else(|| "missing".to_owned())?
            .to_vec();
        let mut r1 = ChaCha8Rng::seed_from_u64(s1.seed);
        r1.set_stream(1);
        assert!(d.corrupt_one_byte("cas", &mut r1));
        let cur = d.read_durable("cas").ok_or_else(|| "missing".to_owned())?;
        assert_eq!(
            orig.iter()
                .zip(cur)
                .map(|(x, y)| (x ^ y).count_ones())
                .sum::<u32>(),
            1
        );

        let (mut loss, mut reord, mut torn) = (false, false, false);
        for t in 0u64..48 {
            let mut dm = SimDisk::default();
            dm.write_unflushed("sb", b"FIRST_FULL_PAYLOAD".to_vec())?;
            dm.write_unflushed("sb", b"SECOND_FULL_PAYLOAD".to_vec())?;
            let mut r = ChaCha8Rng::seed_from_u64(t + 100);
            r.set_stream(1);
            dm.simulate_power_loss(&mut r);
            match dm.read_durable("sb") {
                None => loss = true,
                Some(b"FIRST_FULL_PAYLOAD" | b"SECOND_FULL_PAYLOAD") => reord = true,
                Some(v) if !v.is_empty() && v.len() < 19 => torn = true,
                _ => return Err("unexpected torn state".into()),
            }
        }
        assert!(loss && reord && torn);

        let mut fr = ChaCha8Rng::seed_from_u64(s1.seed);
        fr.set_stream(2);
        let mut seen = BTreeSet::new();
        for _ in 0..80 {
            let sw = SwarmWeights::sample(&mut fr);
            assert!((3..=12).contains(&sw.active_count()));
            assert!((MIN_FAULT_PROB_BP..=MAX_FAULT_PROB_BP).contains(&sw.fault_probability_bp));
            for _ in 0..80 {
                if let Some(f) = sw.pick_fault(&mut fr) {
                    seen.insert(f);
                }
            }
        }
        assert_eq!(seen.len(), 15);
        assert!(
            DstFaultCode::ALL
                .iter()
                .all(|f| f.code().starts_with("DST-F"))
        );
        let mut q: DeterministicEventQueue<u8> = DeterministicEventQueue::new();
        for (ms, seq, op) in [(20, 2, 2), (10, 3, 1), (10, 1, 0)] {
            q.push(Reverse(ScheduledEvent(ms, seq, op)));
        }
        assert_eq!(
            (0..3)
                .filter_map(|_| q.pop().map(|x| x.0.2))
                .collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
        Ok(())
    }
}
