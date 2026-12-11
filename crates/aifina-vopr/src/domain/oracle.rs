//! White-box `ShadowOracle` enforcing `INV-01..INV-12` and 4 metamorphic accounting laws.

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{RationalRate, RoundingMode, canonicalize_jcs_bytes, div_rounded};
use aifina_ledger::domain::journal::storno::consume_ceiling;
use serde::Serialize;
use sha2::{Digest, Sha256};

/// Organization key (`PrefixedUlid`).
pub type OrgKey = String;
/// Book key (`RSBU`, `MGMT`, `MGMT_ELIM`).
pub type BookKey = String;
/// Account key.
pub type AccountKey = String;
/// ISO 4217 currency bytes.
pub type Currency = [u8; 3];
/// Journal line `(account, debit_minor, credit_minor, is_sensitive, contributor_id)`.
pub type OracleLine = (AccountKey, i64, i64, bool, Option<String>);
/// Rollup bucket key `(org, book, account, period_yyyymm, currency)`.
pub type RollupKey = (OrgKey, BookKey, AccountKey, i32, Currency);

/// Sealed journal entry tracked by the shadow oracle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OracleEntry {
    /// Owning organization.
    pub org: OrgKey,
    /// Entry identifier.
    pub entry_id: String,
    /// Book code.
    pub book: BookKey,
    /// Simulation day index.
    pub day: i32,
    /// Calendar period `YYYYMM`.
    pub period_yyyymm: i32,
    /// Currency bytes.
    pub cur: Currency,
    /// True when posted as negative red storno.
    pub is_red_storno: bool,
    /// Journal lines.
    pub lines: Vec<OracleLine>,
}

/// Progressive tax bracket `(upper_bound_minor, rational_rate)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaxBracket(pub Option<i64>, pub RationalRate);

/// Config-driven progressive tax schedule with explicit `RoundingMode`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaxScheduleConfig {
    /// Ordered progressive brackets.
    pub brackets: Vec<TaxBracket>,
    /// Explicit rounding mode.
    pub rounding: RoundingMode,
}

impl TaxScheduleConfig {
    /// Evaluates cumulative tax via integer `div_rounded`.
    pub fn evaluate(&self, base: i64) -> Result<i64, String> {
        let (mut prev, mut total) = (0i64, 0i128);
        for &TaxBracket(upper, rate) in &self.brackets {
            let cap = upper.unwrap_or(i64::MAX);
            if base <= prev {
                break;
            }
            let slice = base.min(cap).saturating_sub(prev);
            if slice > 0 {
                let n = i128::from(slice) * i128::from(rate.num());
                total += div_rounded(n, i128::from(rate.den()), self.rounding)
                    .map_err(|e| e.to_string())?;
            }
            prev = cap;
        }
        i64::try_from(total).map_err(|_| "tax overflow".to_owned())
    }
}

/// Commuting event `(lot_key, paid_delta_minor, shipped_delta_minor)` for `USN-MON-04`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThresholdEvent(pub String, pub i64, pub i64);

/// Commuting clearing event `(contract_key, delta_minor)` for `60/62` clearing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClearingEvent(pub String, pub i64);

/// Canonical 7-projection snapshot used by `VOPR-01` (`BLAKE3(JCS)`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GenesisProjection {
    /// 1. Book balance projection.
    pub balance_projection: BTreeMap<String, [String; 2]>,
    /// 2. 16-stripe rollup buckets.
    pub rpt_rollup: BTreeMap<String, [String; 2]>,
    /// 3. Cumulative tax threshold state.
    pub tax_threshold_state: BTreeMap<String, String>,
    /// 4. Open settlement items.
    pub fin_open_item: BTreeMap<String, [String; 2]>,
    /// 5. Stock cost lot state.
    pub stock_cost_lot_state: BTreeMap<String, [String; 2]>,
    /// 6. Tax lot settlement state.
    pub tax_usn_lot_settlement: BTreeMap<String, String>,
    /// 7. Group intercompany elimination balances.
    pub grp_vgo_elimination: BTreeMap<String, String>,
}

impl GenesisProjection {
    /// Computes canonical `BLAKE3(JCS(self))`.
    pub fn blake3_jcs(&self) -> Result<[u8; 32], String> {
        let jcs = canonicalize_jcs_bytes(self).map_err(|e| e.to_string())?;
        Ok(*blake3::hash(&jcs).as_bytes())
    }
}

/// Deterministic white-box shadow oracle enforcing `INV-01..INV-12` and 4 metamorphic laws.
#[derive(Debug, Default, Clone)]
pub struct ShadowOracle {
    /// Sealed entries `(org, entry_id)`.
    pub entries: BTreeMap<(OrgKey, String), OracleEntry>,
    /// Online rollup buckets.
    pub rpt_buckets: BTreeMap<RollupKey, (i128, i128)>,
    /// Optional synthetic book-level drift for `INV-01`.
    pub book_balance_drift: BTreeMap<(OrgKey, BookKey, Currency), (i128, i128)>,
    /// Closed day ceiling per org (`INV-06`).
    pub closed_through: BTreeMap<OrgKey, i32>,
    /// Frozen SHA-256 digest per org (`INV-06`).
    pub closed_digests: BTreeMap<OrgKey, [u8; 32]>,
    /// Document numbers `(org, series, year, num)` (`INV-04`).
    pub doc_numbers: BTreeSet<(OrgKey, String, i32, String)>,
    /// Idempotency table `(org, key) -> (hash, entry_id)` (`INV-07`).
    pub idem_results: BTreeMap<(OrgKey, String), ([u8; 32], String)>,
    /// Remaining advance VAT per `(org, contract)` (`INV-05`).
    pub advance_vat_remaining: BTreeMap<(OrgKey, String), i64>,
    /// Invoice `(total, paid)` per `(org, invoice)` (`INV-05`).
    pub invoice_paid: BTreeMap<(OrgKey, String), (i64, i64)>,
    /// Stock lot `(qty_micro, cost_minor)` (`INV-10` / `ZQC-01`).
    pub stock_lots: BTreeMap<(OrgKey, String), (i64, i64)>,
    /// Storno ceiling `(orig_abs, used_abs)` (`INV-11` / `I3`).
    pub storno_ceiling: BTreeMap<(OrgKey, String), (i128, i128)>,
    /// Cumulative tax threshold income per org.
    pub tax_threshold_income: BTreeMap<OrgKey, i64>,
    /// Tax lot settlement per `(org, lot)`.
    pub tax_lot_settled: BTreeMap<(OrgKey, String), i64>,
    /// Elimination net totals per `(org, book)`.
    pub vgo_eliminations: BTreeMap<(OrgKey, BookKey), i128>,
    /// RLS or sensitive leaks (`INV-03`).
    pub rls_or_sensitive_leaks: u64,
    /// Duplicate doc-number count (`INV-04`).
    pub duplicate_doc_number_events: u64,
    /// Idempotency violations (`INV-07`).
    pub idempotency_violations: u64,
    /// CAS / `seal.jcs` / Slot B integrity violations (`INV-09`).
    pub integrity_violations: u64,
    /// Genesis / dual-DB parity mismatches (`INV-12`).
    pub genesis_or_dual_db_mismatches: u64,
}

fn add_to_buckets(dst: &mut BTreeMap<RollupKey, (i128, i128)>, org: &str, e: &OracleEntry) {
    for (acc, dt, kt, _, _) in &e.lines {
        let k = (
            org.to_owned(),
            e.book.clone(),
            acc.clone(),
            e.period_yyyymm,
            e.cur,
        );
        let b = dst.entry(k).or_default();
        b.0 += i128::from(*dt);
        b.1 += i128::from(*kt);
    }
}

fn eval_law4(th: &[ThresholdEvent], cl: &[ClearingEvent]) -> Result<[u8; 32], String> {
    let mut lots: BTreeMap<&str, (i64, i64)> = BTreeMap::new();
    for ThresholdEvent(k, p, s) in th {
        let e = lots.entry(k.as_str()).or_default();
        e.0 += *p;
        e.1 += *s;
    }
    let rec: BTreeMap<_, _> = lots
        .into_iter()
        .map(|(k, (p, s))| (k, p.min(s).max(0).to_string()))
        .collect();
    let mut clr: BTreeMap<&str, i128> = BTreeMap::new();
    for ClearingEvent(k, d) in cl {
        *clr.entry(k.as_str()).or_default() += i128::from(*d);
    }
    let cs: BTreeMap<_, _> = clr.into_iter().map(|(k, v)| (k, v.to_string())).collect();
    let jcs = canonicalize_jcs_bytes(&(rec, cs)).map_err(|e| e.to_string())?;
    Ok(*blake3::hash(&jcs).as_bytes())
}

impl ShadowOracle {
    /// Computes exact tax via `aifina_core::div_rounded` with explicit `RoundingMode`.
    pub fn calc_tax(base: i64, rate: RationalRate, rounding: RoundingMode) -> Result<i64, String> {
        let num = i128::from(base) * i128::from(rate.num());
        let q = div_rounded(num, i128::from(rate.den()), rounding).map_err(|e| e.to_string())?;
        i64::try_from(q).map_err(|_| "tax overflow".to_owned())
    }

    /// Records an entry and optionally updates online `rpt_buckets`.
    pub fn record_entry(&mut self, entry: OracleEntry, apply_rollup: bool) {
        if apply_rollup {
            add_to_buckets(&mut self.rpt_buckets, &entry.org, &entry);
        }
        if entry.book == "MGMT_ELIM" {
            let net: i128 = entry
                .lines
                .iter()
                .map(|l| i128::from(l.1) - i128::from(l.2))
                .sum();
            *self
                .vgo_eliminations
                .entry((entry.org.clone(), entry.book.clone()))
                .or_default() += net;
        }
        if !entry.is_red_storno {
            let orig: i128 = entry.lines.iter().map(|l| i128::from(l.1).abs()).sum();
            self.storno_ceiling
                .insert((entry.org.clone(), entry.entry_id.clone()), (orig, 0));
        }
        self.entries
            .insert((entry.org.clone(), entry.entry_id.clone()), entry);
    }

    /// Consumes storno ceiling via `aifina_ledger::domain::journal::storno::consume_ceiling`.
    pub fn apply_storno_ceiling(&mut self, org: &str, oid: &str, delta: i64) -> Result<(), String> {
        let k = (org.to_owned(), oid.to_owned());
        let (orig, used) = self
            .storno_ceiling
            .get(&k)
            .copied()
            .ok_or_else(|| format!("unknown {oid}"))?;
        let o = i64::try_from(orig).map_err(|_| "orig overflow".to_owned())?;
        let u = i64::try_from(used).map_err(|_| "used overflow".to_owned())?;
        let next =
            consume_ceiling([o, 0, 0, 0], [u, 0, 0, 0], [delta, 0, 0, 0]).map_err(|e| e.detail)?;
        self.storno_ceiling.insert(k, (orig, i128::from(next[0])));
        Ok(())
    }

    /// Freezes a closed period's SHA-256 digest (`INV-06`).
    pub fn close_period(&mut self, org: &str, close_day: i32) {
        self.closed_through.insert(org.to_owned(), close_day);
        let d = self.compute_closed_digest(org, close_day);
        self.closed_digests.insert(org.to_owned(), d);
    }

    /// Recomputes online `rpt_buckets` from sealed `entries`.
    pub fn drain_rollups(&mut self) {
        let mut out = BTreeMap::new();
        for ((org, _), e) in &self.entries {
            add_to_buckets(&mut out, org, e);
        }
        self.rpt_buckets = out;
    }

    /// Computes SHA-256 digest of entries for `org` with `day <= close_day`.
    pub fn compute_closed_digest(&self, org: &str, close_day: i32) -> [u8; 32] {
        let mut h = Sha256::new();
        for ((o, eid), e) in &self.entries {
            if o == org && e.day <= close_day {
                h.update(eid.as_bytes());
                h.update(e.cur);
                for (acc, dt, kt, _, _) in &e.lines {
                    h.update(acc.as_bytes());
                    h.update(dt.to_le_bytes());
                    h.update(kt.to_le_bytes());
                }
            }
        }
        h.finalize().into()
    }

    /// Builds online (`use_rollup=true`) or genesis (`use_rollup=false`) 7-projection snapshot.
    pub fn snapshot_projection(&self, use_rollup: bool) -> GenesisProjection {
        let mut src = BTreeMap::new();
        if use_rollup {
            src.clone_from(&self.rpt_buckets);
        } else {
            for ((org, _), e) in &self.entries {
                add_to_buckets(&mut src, org, e);
            }
        }
        let (mut bal, mut rpt) = (BTreeMap::<_, (i128, i128)>::new(), BTreeMap::new());
        for ((o, b, a, p, c), (dt, kt)) in src {
            let cs = std::str::from_utf8(&c).unwrap_or("XXX");
            rpt.insert(
                format!("{o}|{b}|{a}|{p}|{cs}"),
                [dt.to_string(), kt.to_string()],
            );
            let s = bal.entry((o, b, c)).or_default();
            s.0 += dt;
            s.1 += kt;
        }
        let mut balance_projection = BTreeMap::new();
        for ((o, b, c), (dt, kt)) in bal {
            let cs = std::str::from_utf8(&c).unwrap_or("XXX");
            balance_projection.insert(format!("{o}|{b}|{cs}"), [dt.to_string(), kt.to_string()]);
        }
        let pm = |m: &BTreeMap<(String, String), (i64, i64)>| -> BTreeMap<String, [String; 2]> {
            m.iter()
                .map(|((a, b), (x, y))| (format!("{a}|{b}"), [x.to_string(), y.to_string()]))
                .collect()
        };
        let sm = |m: &BTreeMap<(String, String), i64>| -> BTreeMap<String, String> {
            m.iter()
                .map(|((a, b), v)| (format!("{a}|{b}"), v.to_string()))
                .collect()
        };
        GenesisProjection {
            balance_projection,
            rpt_rollup: rpt,
            tax_threshold_state: self
                .tax_threshold_income
                .iter()
                .map(|(o, v)| (o.clone(), v.to_string()))
                .collect(),
            fin_open_item: pm(&self.invoice_paid),
            stock_cost_lot_state: pm(&self.stock_lots),
            tax_usn_lot_settlement: sm(&self.tax_lot_settled),
            grp_vgo_elimination: self
                .vgo_eliminations
                .iter()
                .map(|((a, b), v)| (format!("{a}|{b}"), v.to_string()))
                .collect(),
        }
    }

    /// Verifies all 12 accounting/storage safety invariants (`INV-01..INV-12`).
    pub fn assert_all_12_invariants(&self, step: usize, drained: bool) -> Result<(), String> {
        let flags = [
            (self.rls_or_sensitive_leaks > 0, "INV-03"),
            (self.duplicate_doc_number_events > 0, "INV-04"),
            (self.idempotency_violations > 0, "INV-07"),
            (self.integrity_violations > 0, "INV-09"),
            (self.genesis_or_dual_db_mismatches > 0, "INV-12"),
            (
                self.advance_vat_remaining.values().any(|&r| r < 0)
                    || self.invoice_paid.values().any(|&(t, p)| p < 0 || p > t),
                "INV-05",
            ),
            (
                self.stock_lots
                    .values()
                    .any(|&(q, c)| q < 0 || (q == 0 && c != 0)),
                "INV-10",
            ),
            (self.storno_ceiling.values().any(|&(o, u)| u > o), "INV-11"),
        ];
        if let Some((_, tag)) = flags.into_iter().find(|(bad, _)| *bad) {
            return Err(format!("step {step} {tag} VIOLATION"));
        }
        let mut books: BTreeMap<(OrgKey, BookKey, Currency), (i128, i128)> = BTreeMap::new();
        let mut rec = BTreeMap::new();
        for ((org, eid), e) in &self.entries {
            let (mut dt, mut kt) = (0i128, 0i128);
            for (_, d, k, _, _) in &e.lines {
                dt += i128::from(*d);
                kt += i128::from(*k);
            }
            if dt != kt {
                return Err(format!(
                    "step {step} INV-02 VIOLATION: ({org},{eid}) {dt}!={kt}"
                ));
            }
            add_to_buckets(&mut rec, org, e);
            let bt = books
                .entry((org.clone(), e.book.clone(), e.cur))
                .or_default();
            bt.0 += dt;
            bt.1 += kt;
        }
        for (k, (d, c)) in &self.book_balance_drift {
            let bt = books.entry(k.clone()).or_default();
            bt.0 += *d;
            bt.1 += *c;
        }
        if books.values().any(|(d, k)| d != k) {
            return Err(format!("step {step} INV-01 VIOLATION"));
        }
        for (org, &day) in &self.closed_through {
            if self.compute_closed_digest(org, day)
                != self.closed_digests.get(org).copied().unwrap_or_default()
            {
                return Err(format!("step {step} INV-06 VIOLATION: {org}<={day}"));
            }
        }
        if drained && self.rpt_buckets != rec {
            return Err(format!("step {step} INV-08 VIOLATION"));
        }
        Ok(())
    }

    /// Law 1 (`VOPR-01`): `BLAKE3(JCS(online)) == BLAKE3(JCS(genesis))` + `use_rollup` parity.
    pub fn verify_law1_genesis_and_rollup_parity(&self) -> Result<[u8; 32], String> {
        let on = self.snapshot_projection(true).blake3_jcs()?;
        let genesis = self.snapshot_projection(false).blake3_jcs()?;
        if on != genesis {
            return Err("LAW-1 (VOPR-01) VIOLATION".to_owned());
        }
        Ok(on)
    }

    /// Law 2: red-storno group reversibility `[c_1..c_k, post(d), reverse_red(d)] == [c_1..c_k]`.
    pub fn verify_law2_red_storno_reversibility(before: &Self, after: &Self) -> Result<(), String> {
        let norm = |o: &Self| -> Result<[u8; 32], String> {
            let mut p = o.snapshot_projection(false);
            p.balance_projection
                .retain(|_, v| v[0] != "0" || v[1] != "0");
            p.rpt_rollup.retain(|_, v| v[0] != "0" || v[1] != "0");
            p.blake3_jcs()
        };
        if norm(before)? != norm(after)? {
            return Err("LAW-2 VIOLATION".to_owned());
        }
        Ok(())
    }

    /// Law 3: tax-scale self-stabilization `SUM(delta_j) == Schedule(SUM(b_j))`.
    pub fn verify_law3_tax_scale_self_stabilization(
        sched: &TaxScheduleConfig,
        increments: &[i64],
    ) -> Result<i64, String> {
        let (mut cum, mut prev, mut sum) = (0i64, 0i64, 0i128);
        for &inc in increments {
            cum = cum
                .checked_add(inc)
                .ok_or_else(|| "base overflow".to_owned())?;
            let next = sched.evaluate(cum)?;
            sum += i128::from(next) - i128::from(prev);
            prev = next;
        }
        let direct = sched.evaluate(cum)?;
        if sum != i128::from(direct) {
            return Err(format!("LAW-3 VIOLATION: {sum}!={direct}"));
        }
        Ok(direct)
    }

    /// Law 4: permutation invariance for `USN-MON-04` lattice & `60/62` clearing.
    pub fn verify_law4_permutation_invariance(
        th_a: &[ThresholdEvent],
        th_b: &[ThresholdEvent],
        cl_a: &[ClearingEvent],
        cl_b: &[ClearingEvent],
    ) -> Result<[u8; 32], String> {
        let (da, db) = (eval_law4(th_a, cl_a)?, eval_law4(th_b, cl_b)?);
        if da != db {
            return Err("LAW-4 VIOLATION".to_owned());
        }
        Ok(da)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(id: &str, day: i32, dt: i64, kt: i64, storno: bool) -> OracleEntry {
        OracleEntry {
            org: "org_1".into(),
            entry_id: id.into(),
            book: "RSBU".into(),
            day,
            period_yyyymm: 202601,
            cur: *b"RUB",
            is_red_storno: storno,
            lines: vec![
                ("62.01".into(), dt, 0, false, None),
                ("90.01".into(), 0, kt, false, None),
            ],
        }
    }

    #[test]
    fn vopr_12_safety_invariants_and_4_metamorphic_laws() -> Result<(), String> {
        let mut base = ShadowOracle::default();
        base.record_entry(mk("jrn_1", 10, 10_000, 10_000, false), true);
        base.advance_vat_remaining
            .insert(("org_1".into(), "cnt_1".into()), 2_000);
        base.invoice_paid
            .insert(("org_1".into(), "inv_1".into()), (10_000, 5_000));
        base.stock_lots
            .insert(("org_1".into(), "lot_1".into()), (1_000_000, 4_000));
        base.close_period("org_1", 10);
        base.assert_all_12_invariants(1, true)?;

        let chk = |tag: &str, f: fn(&mut ShadowOracle)| -> Result<(), String> {
            let mut c = base.clone();
            f(&mut c);
            let err = c
                .assert_all_12_invariants(2, true)
                .err()
                .ok_or_else(|| format!("{tag} missed"))?;
            assert!(err.contains(tag), "expected {tag}, got {err}");
            Ok(())
        };
        chk("INV-01", |o| {
            o.book_balance_drift
                .insert(("org_1".into(), "RSBU".into(), *b"RUB"), (1, 0));
        })?;
        chk("INV-02", |o| {
            o.record_entry(mk("jrn_b", 12, 500, 499, false), true)
        })?;
        chk("INV-03", |o| o.rls_or_sensitive_leaks = 1)?;
        chk("INV-04", |o| o.duplicate_doc_number_events = 1)?;
        chk("INV-05", |o| {
            o.advance_vat_remaining
                .insert(("org_1".into(), "cnt_1".into()), -1);
        })?;
        chk("INV-06", |o| {
            o.record_entry(mk("jrn_l", 9, 100, 100, false), true)
        })?;
        chk("INV-07", |o| o.idempotency_violations = 1)?;
        chk("INV-08", |o| {
            o.record_entry(mk("jrn_n", 12, 100, 100, false), false)
        })?;
        chk("INV-09", |o| o.integrity_violations = 1)?;
        chk("INV-10", |o| {
            o.stock_lots
                .insert(("org_1".into(), "lot_1".into()), (0, 1));
        })?;
        chk("INV-11", |o| {
            o.storno_ceiling
                .insert(("org_1".into(), "jrn_1".into()), (10_000, 10_001));
        })?;
        chk("INV-12", |o| o.genesis_or_dual_db_mismatches = 1)?;

        assert_ne!(base.verify_law1_genesis_and_rollup_parity()?, [0u8; 32]);
        let mut drifted = base.clone();
        drifted.record_entry(mk("jrn_2", 15, 200, 200, false), false);
        assert!(drifted.verify_law1_genesis_and_rollup_parity().is_err());

        let mut st = base.clone();
        st.record_entry(mk("jrn_d", 15, 5_000, 5_000, false), true);
        st.apply_storno_ceiling("org_1", "jrn_d", 5_000)?;
        st.record_entry(mk("jrn_d_rev", 15, -5_000, -5_000, true), true);
        ShadowOracle::verify_law2_red_storno_reversibility(&base, &st)?;
        assert!(ShadowOracle::verify_law2_red_storno_reversibility(&base, &drifted).is_err());

        let r = |n, d| RationalRate::new(n, d).map_err(|e| e.to_string());
        let sched = TaxScheduleConfig {
            brackets: vec![
                TaxBracket(Some(240_000_000), r(13, 100)?),
                TaxBracket(Some(500_000_000), r(15, 100)?),
                TaxBracket(None, r(18, 100)?),
            ],
            rounding: RoundingMode::HalfUp,
        };
        let incs = [100_000_000, 200_000_000, -10_000_000, 300_000_000];
        let tax_total = ShadowOracle::verify_law3_tax_scale_self_stabilization(&sched, &incs)?;
        assert_eq!(tax_total, sched.evaluate(590_000_000)?);
        let naive = incs
            .iter()
            .try_fold(0i64, |a, &x| Ok::<_, String>(a + sched.evaluate(x)?))?;
        assert_ne!(naive, tax_total);

        let ta = [
            ThresholdEvent("L1".into(), 500, 0),
            ThresholdEvent("L1".into(), 0, 700),
            ThresholdEvent("L2".into(), 300, 300),
        ];
        let tb = [ta[2].clone(), ta[1].clone(), ta[0].clone()];
        let ca = [
            ClearingEvent("C1".into(), 1_000),
            ClearingEvent("C2".into(), -400),
            ClearingEvent("C1".into(), -250),
        ];
        let cb = [ca[2].clone(), ca[0].clone(), ca[1].clone()];
        assert_ne!(
            ShadowOracle::verify_law4_permutation_invariance(&ta, &tb, &ca, &cb)?,
            [0u8; 32]
        );
        assert!(
            ShadowOracle::verify_law4_permutation_invariance(
                &ta,
                &tb,
                &ca,
                &[ClearingEvent("C1".into(), 751)]
            )
            .is_err()
        );
        Ok(())
    }
}
