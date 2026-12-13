use super::*;

impl ShadowOracle {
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
