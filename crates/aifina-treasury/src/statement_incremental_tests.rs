use crate::{
    dedup::{
        DedupError, IncrementalPositionMode as Mode, StatementDedupEngine as Eng,
        StatementMergeOutcome, StatementRow, StatementScope,
    },
    statement_tests::entry,
};
use aifina_core::{BusinessDate, CurrencyCode, JournalEntryId, Money, OrgId, PrefixedUlid};
use aifina_ports::{
    BankStatementEntryStatus::{self as Status, PendingHold, PostedSettled},
    RawBankStatementEntry,
    bank::SettledRail,
};
use proptest::{prelude::*, test_runner::RngSeed};

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Outcome = Result<StatementMergeOutcome, DedupError>;
type Row = StatementRow;
type Raw = RawBankStatementEntry;

struct Harness {
    scope: StatementScope,
    seq: u64,
}

fn next_id(seq: &mut u64) -> PrefixedUlid {
    *seq += 1;
    JournalEntryId::from_parts(1, 0, *seq).into()
}

impl Harness {
    fn new(seed: u64) -> Self {
        let account = PrefixedUlid::from_parts("acc", 1, 0, seed).expect("account id");
        let org = OrgId::from_parts(1, 0, 1);
        Self {
            scope: StatementScope { org, account },
            seq: seed * 1000,
        }
    }
    fn merge(&mut self, p: &[Row], e: &[Raw]) -> Result<Vec<Row>, DedupError> {
        Eng::merge(&self.scope, p, e, || next_id(&mut self.seq))
    }
    fn complete(&mut self, p: &[Row], e: &[Raw]) -> Outcome {
        Eng::merge_complete_with_ids(&self.scope, p, e, || next_id(&mut self.seq))
    }
    fn run(&mut self, m: Mode, p: &[Row], e: &[Raw]) -> Outcome {
        Eng::merge_incremental(&self.scope, p, e, m, || next_id(&mut self.seq))
    }
    fn inc(&mut self, p: &[Row], e: &[Raw]) -> Outcome {
        self.run(Mode::Unconfirmed, p, e)
    }
}

fn stable(id: &str, status: Status, seq: u64) -> RawBankStatementEntry {
    let mut e = entry().expect("entry");
    (e.external_entry_id, e.provider_tx_id_mutable) = (id.into(), false);
    (e.status, e.occurrence_seq) = (status, seq);
    e
}

fn dated(id: &str, status: Status, day: &str, seq: u64) -> RawBankStatementEntry {
    let mut e = stable(id, status, seq);
    e.booking_date = BusinessDate::parse(day).expect("date");
    e
}

fn twin(even: bool) -> RawBankStatementEntry {
    let mut e = entry().expect("entry");
    e.external_entry_id = if even { "000142" } else { "142" }.into();
    e
}

#[test]
fn incremental_alignment_preserves_ids_links_and_orders() -> TestResult {
    let mut h = Harness::new(2);
    let mut a = stable("bank-a", PostedSettled, 0);
    let mut b = stable("bank-b", PostedSettled, 0);
    let c = stable("bank-c", PostedSettled, 0);
    let step1 = h.inc(&[], &[a.clone(), b.clone()])?;
    assert!(step1.resolved_ids == [step1.rows[0].id.clone(), step1.rows[1].id.clone()]);
    let mut prior = step1.rows;
    let (j_a, j_b) = (
        JournalEntryId::from_parts(9, 0, 1),
        JournalEntryId::from_parts(9, 0, 2),
    );
    (prior[0].journal_entry_id, prior[1].journal_entry_id) = (Some(j_a.clone()), Some(j_b.clone()));
    (b.rrn, b.purpose) = (Some("000777".into()), "Enriched B".into());
    let step2 = h.inc(&prior, &[b.clone(), c.clone()])?;
    let r = &step2.rows;
    assert!(r.len() == 3 && (0..3).all(|i| r[i].entry.occurrence_seq == i as u64));
    assert_eq!(step2.resolved_ids, [prior[1].id.clone(), r[2].id.clone()]);
    assert!(r[0].journal_entry_id.as_ref() == Some(&j_a));
    assert!(
        r[1].journal_entry_id.as_ref() == Some(&j_b) && r[1].entry.rrn.as_deref() == Some("000777")
    );
    let rep_c = h.inc(r, std::slice::from_ref(&c))?;
    assert!(rep_c.rows == *r && rep_c.resolved_ids == [r[2].id.clone()]);
    let full = h.inc(r, &[a.clone(), b.clone(), c])?;
    assert!(
        full.rows == *r && full.resolved_ids == [r[0].id.clone(), r[1].id.clone(), r[2].id.clone()]
    );
    a.purpose = "Enriched A".into();
    let rev = h.inc(r, &[b, a])?;
    assert_eq!(rev.resolved_ids, [r[1].id.clone(), r[0].id.clone()]);
    let r0 = &rev.rows[0];
    assert!(
        r0.entry.occurrence_seq == 0
            && r0.entry.purpose == "Enriched A"
            && r0.journal_entry_id.as_ref() == Some(&j_a)
    );
    let file = h.complete(&rev.rows, &[twin(true), twin(false), twin(true)])?;
    let f0 = &file.rows[0];
    assert!(
        file.rows.len() == 3
            && f0.id == r[0].id
            && f0.entry.external_entry_id == "bank-a"
            && f0.journal_entry_id.as_ref() == Some(&j_a)
    );
    Ok(())
}

#[test]
fn twins_two_accounts_confirmed_ordinals_and_cross_date_hold() -> TestResult {
    let (mut h1, mut h2) = (Harness::new(10), Harness::new(20));
    for k in 1_u64..=3 {
        let twins: Vec<_> = (0..k).map(|i| twin(i % 2 == 0)).collect();
        let mut seeded = h1.merge(&[], &twins)?;
        seeded = h2.merge(&seeded, &twins)?;
        let j0 = JournalEntryId::from_parts(3, 0, k);
        seeded[0].journal_entry_id = Some(j0.clone());
        let enr: Vec<_> = (0..k)
            .map(|i| stable(&format!("tx-{k}-{i}"), Status::PostedSettled, 0))
            .collect();
        let out = h1.inc(&seeded, &enr)?;
        let n = usize::try_from(k)?;
        assert_eq!(out.rows.len(), n * 2);
        for (i, (row, pr)) in out.rows.iter().zip(seeded.iter()).take(n).enumerate() {
            assert!(row.id == pr.id && row.entry.occurrence_seq == i as u64);
            assert_eq!(row.entry.external_entry_id, format!("tx-{k}-{i}"));
        }
        assert!(out.rows[0].journal_entry_id.as_ref() == Some(&j0) && out.rows[n..] == seeded[n..]);
    }

    let two = h1.merge(&[], &[twin(true), twin(false)])?;
    let ord = [
        stable("ord-1", Status::PostedSettled, 1),
        stable("ord-2", Status::PostedSettled, 2),
    ];
    let conf = h1.run(Mode::ConfirmedProviderOrdinal, &two, &ord)?;
    assert!(conf.rows.len() == 3 && conf.rows[0].entry.external_entry_id == "000142");
    assert!(
        conf.rows[1].entry.external_entry_id == "ord-1" && conf.rows[2].entry.occurrence_seq == 2
    );

    let (d1, d2, d3) = ("2026-04-13", "2026-04-14", "2026-04-15");
    let mk = |id, st, d| dated(id, st, d, 0);
    let mut hold0 = mk("hold-0", PendingHold, d1);
    (hold0.sbp_trx_id, hold0.settled_rail) = (Some("rail-hold-0".into()), Some(SettledRail::Sbp));
    let holds = h1.merge(&[], &[hold0.clone(), mk("hold-1", PendingHold, d1)])?;
    (hold0.booking_date, hold0.status) = (BusinessDate::parse(d2)?, PostedSettled);
    let prom = h1.inc(&holds, &[hold0])?;
    let p0 = &prom.rows[0];
    assert!(prom.rows.len() == 2 && p0.id == holds[0].id && p0.entry.status == PostedSettled);
    assert_eq!(p0.entry.booking_date, BusinessDate::parse(d2)?);
    let hole = h1.inc(&prom.rows, &[mk("hold-2", PendingHold, d1)])?;
    assert!(hole.rows[1].entry.occurrence_seq == 1 && hole.rows[2].entry.occurrence_seq == 2);
    let (sa, sb) = (mk("sp-a", PendingHold, d1), mk("sp-b", PendingHold, d2));
    let sp_prior = h1.inc(&[], &[sa.clone(), sb])?.rows;
    let (sa_s, sb_s) = (mk("sp-a", PostedSettled, d2), mk("sp-b", PostedSettled, d3));
    let split = h1.inc(&sp_prior, &[sb_s.clone(), sa.clone(), sa_s.clone()])?;
    let rows = &split.rows;
    for (id, w) in [("sp-a", 1), ("sp-b", 0)] {
        assert!(
            rows.iter()
                .any(|r| r.entry.external_entry_id == id && r.entry.occurrence_seq == w)
        );
    }
    let bad = h1.run(Mode::ConfirmedProviderOrdinal, &sp_prior, &[sb_s, sa, sa_s]);
    assert!(matches!(bad, Err(DedupError::Conflict)));
    Ok(())
}

#[test]
fn incremental_rejects_conflicts_ambiguous_deltas_and_invalid_states() -> TestResult {
    let is_conflict = |r: Outcome| matches!(r, Err(DedupError::Conflict));
    let is_invalid = |r: Outcome| matches!(r, Err(DedupError::InvalidEntry));
    let (mut h, m) = (Harness::new(30), Mode::ConfirmedProviderOrdinal);
    let seed = h.merge(&[], &[stable("base-1", PostedSettled, 0)])?;
    let mutate = |f: fn(&mut RawBankStatementEntry)| {
        let mut e = stable("base-1", PostedSettled, 0);
        f(&mut e);
        e
    };
    let seeded_rail = h.merge(&[], &[mutate(|e| e.sbp_trx_id = Some("rail-x".into()))])?;
    let bad_amt = mutate(|e| e.amount = Money::new(9999, CurrencyCode::EUR).expect("amt"));
    let bad_dir = mutate(|e| e.is_credit = false);
    let bad_rail = mutate(|e| e.sbp_trx_id = Some("rail-y".into()));
    for (p, b) in [
        (&seed, entry()?),
        (&seed, bad_amt),
        (&seed, bad_dir),
        (&seeded_rail, bad_rail),
    ] {
        assert!(is_conflict(h.inc(p, &[b])));
    }
    let s_d2 = dated("dg-1", PostedSettled, "2026-04-14", 0);
    let hd0 = dated("dg-1", PendingHold, "2026-04-13", 0);
    let hd1 = dated("dg-1", PendingHold, "2026-04-13", 1);
    let dup = [
        stable("dup-1", PostedSettled, 0),
        stable("dup-1", PostedSettled, 1),
    ];
    let dg = [s_d2.clone(), hd0.clone(), hd1.clone()];
    assert!(is_conflict(h.run(m, &[], &dup)) && is_conflict(h.run(m, &[], &dg)));
    let settled = h.run(m, &[], &[s_d2])?.rows;
    assert!(is_conflict(h.run(m, &settled, &[hd0.clone(), hd1])));
    assert_eq!(h.run(m, &settled, &[hd0.clone(), hd0])?.rows, settled);
    let b_max = [stable("b2", PostedSettled, u64::MAX)];
    assert!(is_invalid(h.run(m, &seed, &b_max)));
    let near = h.run(m, &[], &[stable("b2", PostedSettled, i64::MAX as u64)])?;
    assert!(is_invalid(
        h.inc(&near.rows, &[stable("b3", PostedSettled, 0)])
    ));
    assert!(is_conflict(h.inc(&[seed[0].clone(), seed[0].clone()], &[])));
    let mut hold_j = h.merge(&[], &[stable("h", PendingHold, 0)])?;
    hold_j[0].journal_entry_id = Some(JournalEntryId::from_parts(5, 0, 1));
    assert!(is_conflict(h.inc(&hold_j, &[])));
    let mut hold = h.merge(&[], &[stable("h2", PendingHold, 0)])?;
    Eng::close_day(&h.scope, hold[0].entry.booking_date, &mut hold);
    let stale = h.inc(&hold, &[stable("h2", PendingHold, 0)])?;
    for r in [&hold[0], &stale.rows[0]] {
        assert!(r.expired && !r.needs_posting());
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 1000,
        rng_seed: RngSeed::Fixed(0xA1F1_0A43_0000_0126),
        ..ProptestConfig::default()
    })]
    #[test]
    fn incremental_alignment_property_preserves_twins_ids_and_links(
        k in 1_usize..=3,
        steps in proptest::collection::vec(0_u8..8, 1..8),
    ) {
        let (mut h1, mut h2) = (Harness::new(101), Harness::new(102));
        let mut exp: Vec<_> = (0..k).map(|i| stable(&format!("id-{i}"), Status::PostedSettled, 0)).collect();
        let s2_twins: Vec<_> = (0..k).map(|i| twin(i % 2 == 0)).collect();
        let mut rows = h1.inc(&[], &exp[..k.min(2)]).expect("init").rows;
        rows = h2.merge(&rows, &s2_twins).expect("s2");
        let journal = JournalEntryId::from_parts(8, 0, 1);
        rows[0].journal_entry_id = Some(journal.clone());

        for op in steps {
            let n1 = rows.iter().filter(|r| r.scope == h1.scope).count();
            match op {
                0 => {
                    let st = usize::from(n1 > 1 && k > 1);
                    let out = h1.inc(&rows, &exp[st..k]).expect("tail");
                    prop_assert_eq!(out.resolved_ids.len(), k - st);
                    rows = out.rows;
                }
                1 => {
                    let rev: Vec<_> = exp[..n1].iter().rev().cloned().collect();
                    rows = h1.inc(&rows, &rev).expect("rev").rows;
                }
                2 => {
                    let mut muts = s2_twins[..n1].to_vec();
                    for (m, e) in muts.iter_mut().zip(exp.iter_mut()) {
                        (m.purpose, e.purpose) = ("File".into(), "File".into());
                    }
                    rows = h1.complete(&rows, &muts).expect("file").rows;
                }
                3 => prop_assert_eq!(&h1.inc(&rows, std::slice::from_ref(&exp[n1 - 1])).expect("rep").rows, &rows),
                4 => prop_assert!(h1.inc(&rows, &[entry().expect("e")]).is_err()),
                5 => {
                    let mut bad = exp[0].clone();
                    bad.amount = Money::new(bad.amount.minor + 1, CurrencyCode::EUR).expect("m");
                    prop_assert!(h1.inc(&rows, &[bad]).is_err());
                }
                6 => rows = h2.inc(&rows, &exp[..k]).expect("s2").rows,
                _ => prop_assert_eq!(&h1.inc(&rows, &exp[..n1]).expect("full").rows, &rows),
            }
            let r1: Vec<_> = rows.iter().filter(|r| r.scope == h1.scope).collect();
            let s2_len = rows.iter().filter(|r| r.scope == h2.scope).count();
            prop_assert!(r1.len() <= k && s2_len == k && r1[0].journal_entry_id.as_ref() == Some(&journal));
            prop_assert!(r1.iter().enumerate().all(|(i, r)| r.entry.occurrence_seq == i as u64));
        }
    }
}
