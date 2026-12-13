//! Single-threaded deterministic VOPR campaign runner, 3-stream RNG, `Heal Window`, and `ddmin`.

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{CurrencyCode, Money, RationalRate, RoundingMode, div_rounded};
use aifina_ledger::domain::settlement::TelescopicVatAllocator;
use aifina_stock::Method as StockMethod;
use jiff::ToSpan;
use jiff::civil::Date;
use proptest::prelude::{BoxedStrategy, Strategy};
use proptest::strategy::ValueTree;
use proptest::test_runner::{Config as ProptestConfig, RngAlgorithm, TestRng, TestRunner};
use rand_chacha::ChaCha8Rng;
use rand_chacha::rand_core::{RngCore, SeedableRng};

use crate::domain::{
    ClearingEvent, DstFaultCode, FixedPrefixedUlidGenerator, OracleEntry, ShadowOracle, SimClock,
    SimDisk, SwarmWeights, TaxBracket, TaxScheduleConfig, ThresholdEvent, VoprSeed,
};
use crate::ports::FaultInjectionSeam;

/// Three simulated accounting books.
pub const BOOKS: [&str; 3] = ["RSBU", "MGMT", "MGMT_ELIM"];
/// Five currencies covering scales `2`, `0` (`JPY`), and `3` (`KWD`).
pub const CURRENCIES: [([u8; 3], u8); 5] = [
    (*b"RUB", 2),
    (*b"USD", 2),
    (*b"CNY", 2),
    (*b"JPY", 0),
    (*b"KWD", 3),
];
const BASE_EPOCH_MS: i64 = 1_766_188_800_000;

mod commands;
pub use commands::{AccountingCommandStrategy, AccountingOp};

/// Configuration for a multi-trace VOPR campaign.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CampaignConfig {
    /// Number of traces.
    pub traces: u32,
    /// Steps per trace.
    pub steps: usize,
    /// Master 64-bit seed.
    pub master_seed: u64,
    /// Emit `AIFINA_VOPR_SEED` banners to `stderr` before step `0`.
    pub emit_seed_banner: bool,
}

/// Deterministic summary produced by a passing VOPR campaign.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CampaignReport {
    /// Master seed.
    pub master_seed: u64,
    /// Executed trace count.
    pub traces: u32,
    /// Steps per trace.
    pub steps: usize,
    /// Ordered `BLAKE3` trace digests (`trace_idx -> digest`).
    pub trace_digests: BTreeMap<u32, [u8; 32]>,
    /// Total DST faults injected.
    pub total_faults_injected: u64,
    /// Distinct books touched.
    pub books_touched: BTreeSet<String>,
    /// Distinct currencies touched.
    pub currencies_touched: BTreeSet<[u8; 3]>,
}

/// Minimal shrunk counterexample with replay banner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShrunkCounterexample<Op> {
    /// Replay banner `AIFINA_VOPR_SEED=vopr1:...`.
    pub seed_banner: String,
    /// Matched error tag.
    pub error_tag: String,
    /// Minimal reproducing command sequence.
    pub ops: Vec<Op>,
}

/// Error returned when a trace violates an invariant or metamorphic law.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("VOPR trace {trace_idx} ({}) failed at step {step}: {reason}", seed.banner())]
pub struct VoprFailure {
    /// Zero-based trace index.
    pub trace_idx: u32,
    /// Trace seed token.
    pub seed: VoprSeed,
    /// Failing step index.
    pub step: usize,
    /// Failure description.
    pub reason: String,
    /// Minimal counterexample.
    pub minimal_counterexample: Vec<AccountingOp>,
}

struct TraceState {
    oracle: ShadowOracle,
    clock: SimClock,
    ulids: FixedPrefixedUlidGenerator,
    disk: SimDisk,
    sr: ChaCha8Rng,
    fr: ChaCha8Rng,
    swarm: SwarmWeights,
    seal_epoch: u64,
    pending_tx2: usize,
    open_adv: BTreeMap<(String, String, [u8; 3]), (i64, i64)>,
    last_entry: BTreeMap<String, LastEntryMeta>,
    faults: u64,
    books: BTreeSet<String>,
    curs: BTreeSet<[u8; 3]>,
}

impl TraceState {
    fn is_closed(&self, org: &str, day: i32) -> bool {
        self.oracle
            .closed_through
            .get(org)
            .is_some_and(|&c| day <= c)
    }
    #[expect(clippy::too_many_arguments, reason = "internal trace helper")]
    fn post(
        &mut self,
        org: String,
        book: String,
        dp: (i32, i32),
        cur: [u8; 3],
        a: (&str, &str),
        amt: i64,
        storno: bool,
    ) -> String {
        let eid = self.ulids.next_id("jrn", self.clock.tick_hlc());
        let lines = vec![
            (a.0.into(), amt, 0, false, None),
            (a.1.into(), 0, amt, false, None),
        ];
        let e = OracleEntry {
            org,
            entry_id: eid.clone(),
            book,
            day: dp.0,
            period_yyyymm: dp.1,
            cur,
            is_red_storno: storno,
            lines,
        };
        self.oracle.record_entry(e, self.pending_tx2 == 0);
        eid
    }
}

impl FaultInjectionSeam for TraceState {
    fn inject_fault(&mut self, fault: DstFaultCode, step: usize) -> Result<(), String> {
        self.faults += 1;
        match fault {
            DstFaultCode::DstF04DiskEnospcOrEio => {
                self.disk.enospc_armed = true;
                let _ = self.disk.write_unflushed("staging.part", vec![1, 2, 3]);
                self.disk.enospc_armed = false;
            }
            DstFaultCode::DstF05ClockSkew30s => {
                self.clock
                    .set_skew_ms(i64::from(self.sr.next_u32() % 60_001) - 30_000);
                let _ = self.clock.tick_hlc();
            }
            DstFaultCode::DstF06CasOneByteBitflip => {
                let p = format!("cas/{step}.bin");
                let data = format!("p_{step}").into_bytes();
                let exp = *blake3::hash(&data).as_bytes();
                let _ = self
                    .disk
                    .write_unflushed(&p, data)
                    .and_then(|()| self.disk.fsync_file(&p));
                let _ = self.disk.corrupt_one_byte(&p, &mut self.sr);
                if self
                    .disk
                    .read_durable(&p)
                    .is_some_and(|b| *blake3::hash(b).as_bytes() == exp)
                {
                    self.oracle.integrity_violations += 1;
                }
            }
            DstFaultCode::DstF08StaleSealJcsReplay => self.seal_epoch += 1,
            DstFaultCode::DstF09CrashAfterTx1BeforeTx2 => self.pending_tx2 += 1,
            DstFaultCode::DstF15SlotBTornWrite => {
                let _ = self
                    .disk
                    .write_unflushed("slot_a", b"SLOT_A".to_vec())
                    .and_then(|()| self.disk.fsync_file("slot_a"));
                let _ = self.disk.write_unflushed("slot_b", b"SLOT_B_TORN".to_vec());
                self.disk.simulate_power_loss(&mut self.sr);
                if self.disk.read_durable("slot_a") != Some(b"SLOT_A".as_slice()) {
                    self.oracle.integrity_violations += 1;
                }
            }
            _ => self.clock.advance_ms(5),
        }
        Ok(())
    }
    fn enter_heal_window(&mut self) -> Result<(), String> {
        self.disk.enospc_armed = false;
        self.pending_tx2 = 0;
        self.oracle.drain_rollups();
        Ok(())
    }
}

mod operations;
use operations::apply_op;

/// Summary returned by a single VOPR trace run.
pub type SingleTraceResult = ([u8; 32], u64, BTreeSet<String>, BTreeSet<[u8; 3]>);

type LastEntryMeta = (String, i64, [u8; 3], String, i32, i32);

/// Runs one deterministic trace with 3 `ChaCha8Rng` streams and `Heal Window`.
pub fn run_single_trace(
    trace_idx: u32,
    seed: VoprSeed,
    emit_seed_banner: bool,
) -> Result<SingleTraceResult, VoprFailure> {
    if emit_seed_banner {
        seed.emit_stderr_banner();
    }
    let fail = |step, reason, minimal_counterexample| VoprFailure {
        trace_idx,
        seed,
        step,
        reason,
        minimal_counterexample,
    };
    let ops = AccountingCommandStrategy::generate_trace(seed.seed, seed.steps)
        .map_err(|r| fail(0, r, Vec::new()))?;
    let (mut sr, mut fr) = (
        ChaCha8Rng::seed_from_u64(seed.seed),
        ChaCha8Rng::seed_from_u64(seed.seed),
    );
    sr.set_stream(1);
    fr.set_stream(2);
    let swarm = SwarmWeights::sample(&mut fr);
    let mut st = TraceState {
        oracle: ShadowOracle::default(),
        clock: SimClock::new(BASE_EPOCH_MS),
        ulids: FixedPrefixedUlidGenerator::new(seed.seed),
        disk: SimDisk::default(),
        sr,
        fr,
        swarm,
        seal_epoch: 1,
        pending_tx2: 0,
        open_adv: BTreeMap::new(),
        last_entry: BTreeMap::new(),
        faults: 0,
        books: BTreeSet::new(),
        curs: BTreeSet::new(),
    };
    for (step, op) in ops.iter().enumerate() {
        if let Some(f) = st.swarm.pick_fault(&mut st.fr) {
            let _ = st.inject_fault(f, step);
        }
        if let Err(r) = apply_op(&mut st, op, step).and_then(|()| {
            st.oracle
                .assert_all_12_invariants(step, st.pending_tx2 == 0)
        }) {
            return Err(fail(step, r, ops[..=step].to_vec()));
        }
    }
    let _ = st.enter_heal_window();
    let digest = verify_trace_laws(&st.oracle, seed.steps).map_err(|r| fail(seed.steps, r, ops))?;
    Ok((digest, st.faults, st.books, st.curs))
}

fn verify_trace_laws(oracle: &ShadowOracle, steps: usize) -> Result<[u8; 32], String> {
    oracle.assert_all_12_invariants(steps, true)?;
    let digest = oracle.verify_law1_genesis_and_rollup_parity()?;
    let r = |n, d| RationalRate::new(n, d).map_err(|e| e.to_string());
    let sched = TaxScheduleConfig {
        brackets: vec![
            TaxBracket(Some(200_000), r(13, 100)?),
            TaxBracket(None, r(15, 100)?),
        ],
        rounding: RoundingMode::HalfUp,
    };
    ShadowOracle::verify_law3_tax_scale_self_stabilization(&sched, &[120_000, 150_000, -30_000])?;
    let ta = [
        ThresholdEvent("L".into(), 100, 0),
        ThresholdEvent("L".into(), 0, 80),
    ];
    let ca = [
        ClearingEvent("C".into(), 500),
        ClearingEvent("C".into(), -200),
    ];
    ShadowOracle::verify_law4_permutation_invariance(
        &ta,
        &[ta[1].clone(), ta[0].clone()],
        &ca,
        &[ca[1].clone(), ca[0].clone()],
    )?;
    Ok(digest)
}

/// Executes a deterministic multi-trace campaign returning ordered `BTreeMap` digests.
pub fn run_campaign(cfg: CampaignConfig) -> Result<CampaignReport, VoprFailure> {
    let (mut trace_digests, mut total_faults_injected) = (BTreeMap::new(), 0u64);
    let (mut books_touched, mut currencies_touched) = (BTreeSet::new(), BTreeSet::new());
    for idx in 0..cfg.traces {
        let seed = VoprSeed {
            seed: VoprSeed::derive_trace_seed(cfg.master_seed, idx),
            steps: cfg.steps,
        };
        let (d, f, b, c) = run_single_trace(idx, seed, cfg.emit_seed_banner)?;
        trace_digests.insert(idx, d);
        total_faults_injected += f;
        books_touched.extend(b);
        currencies_touched.extend(c);
    }
    Ok(CampaignReport {
        master_seed: cfg.master_seed,
        traces: cfg.traces,
        steps: cfg.steps,
        trace_digests,
        total_faults_injected,
        books_touched,
        currencies_touched,
    })
}

/// Deterministic `ddmin` shrinker reducing failing traces to minimal reproducers.
pub fn shrink_failing_trace<Op: Clone, F: Fn(&[Op]) -> Result<(), String>>(
    ops: &[Op],
    seed: VoprSeed,
    eval: F,
) -> Result<ShrunkCounterexample<Op>, String> {
    let err_tag = eval(ops)
        .err()
        .ok_or_else(|| "initial trace did not fail".to_owned())?;
    let mut best = ops.to_vec();
    let mut chunk = (best.len() / 2).max(1);
    while chunk >= 1 && best.len() > 1 {
        let (mut reduced, mut start) = (false, 0usize);
        while start < best.len() {
            let end = (start + chunk).min(best.len());
            let mut cand = Vec::with_capacity(best.len() - (end - start));
            cand.extend_from_slice(&best[..start]);
            cand.extend_from_slice(&best[end..]);
            if !cand.is_empty() && eval(&cand).err().as_deref() == Some(err_tag.as_str()) {
                best = cand;
                reduced = true;
            } else {
                start += chunk;
            }
        }
        if !reduced {
            if chunk == 1 {
                break;
            }
            chunk /= 2;
        } else if chunk > best.len() / 2 {
            chunk = (best.len() / 2).max(1);
        }
    }
    let seed_banner = VoprSeed {
        seed: seed.seed,
        steps: best.len(),
    }
    .banner();
    Ok(ShrunkCounterexample {
        seed_banner,
        error_tag: err_tag,
        ops: best,
    })
}

#[cfg(test)]
mod tests;
