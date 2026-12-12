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
        Self {
            scope: StatementScope {
                org: OrgId::from_parts(1, 0, 1),
                account,
            },
            seq: seed * 1000,
        }
    }
    fn merge(
        &mut self,
        p: &[StatementRow],
        e: &[RawBankStatementEntry],
    ) -> Result<Vec<StatementRow>, DedupError> {
        Eng::merge(&self.scope, p, e, || next_id(&mut self.seq))
    }
    fn complete(&mut self, p: &[StatementRow], e: &[RawBankStatementEntry]) -> Outcome {
        Eng::merge_complete_with_ids(&self.scope, p, e, || next_id(&mut self.seq))
    }
    fn run(&mut self, m: Mode, p: &[StatementRow], e: &[RawBankStatementEntry]) -> Outcome {
        Eng::merge_incremental(&self.scope, p, e, m, || next_id(&mut self.seq))
    }
    fn inc(&mut self, p: &[StatementRow], e: &[RawBankStatementEntry]) -> Outcome {
        self.run(Mode::Unconfirmed, p, e)
    }
}

fn stable(id: &str, status: Status, seq: u64) -> RawBankStatementEntry {
    let mut e = entry().expect("entry");
    (e.external_entry_id, e.provider_tx_id_mutable) = (id.into(), false);
    (e.status, e.occurrence_seq) = (status, seq);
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
    let mut a = stable("bank-a", Status::PostedSettled, 0);
    let mut b = stable("bank-b", Status::PostedSettled, 0);
    let c = stable("bank-c", Status::PostedSettled, 0);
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
    assert!(r0.entry.occurrence_seq == 0 && r0.entry.purpose == "Enriched A");
    assert_eq!(r0.journal_entry_id.as_ref(), Some(&j_a));

    let file = h.complete(&rev.rows, &[twin(true), twin(false), twin(true)])?;
    let f0 = &file.rows[0];
    assert!(file.rows.len() == 3 && f0.id == r[0].id && f0.entry.external_entry_id == "bank-a");
    assert_eq!(f0.journal_entry_id.as_ref(), Some(&j_a));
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

    let (d1, d2) = (
        BusinessDate::parse("2026-04-13")?,
        BusinessDate::parse("2026-04-14")?,
    );
    let mut hold0 = stable("hold-0", PendingHold, 0);
    (hold0.booking_date, hold0.sbp_trx_id) = (d1, Some("rail-hold-0".into()));
    hold0.settled_rail = Some(SettledRail::Sbp);
    let mut hold1 = stable("hold-1", PendingHold, 0);
    hold1.booking_date = d1;
    let holds = h1.merge(&[], &[hold0.clone(), hold1])?;
    (hold0.booking_date, hold0.status) = (d2, PostedSettled);
    let prom = h1.inc(&holds, &[hold0])?;
    assert_eq!((prom.rows.len(), &prom.rows[0].id), (2, &holds[0].id));
    assert!(prom.rows[0].entry.booking_date == d2 && prom.rows[0].entry.status == PostedSettled);
    let mut hold2 = stable("hold-2", PendingHold, 0);
    hold2.booking_date = d1;
    let hole = h1.inc(&prom.rows, &[hold2])?;
    assert!(hole.rows[1].entry.occurrence_seq == 1 && hole.rows[2].entry.occurrence_seq == 2);
    Ok(())
}

#[test]
fn incremental_rejects_conflicts_ambiguous_deltas_and_invalid_states() -> TestResult {
    let is_conflict = |r: Outcome| matches!(r, Err(DedupError::Conflict));
    let is_invalid = |r: Outcome| matches!(r, Err(DedupError::InvalidEntry));
    let (mut h, mode) = (Harness::new(30), Mode::ConfirmedProviderOrdinal);
    let seed = h.merge(&[], &[stable("base-1", PostedSettled, 0)])?;
    let mutate = |f: fn(&mut RawBankStatementEntry)| {
        let mut e = stable("base-1", PostedSettled, 0);
        f(&mut e);
        e
    };
    let wrong_amt = mutate(|e| e.amount = Money::new(9999, CurrencyCode::EUR).expect("amt"));
    let wrong_dir = mutate(|e| e.is_credit = false);
    let bad_rail = mutate(|e| e.sbp_trx_id = Some("rail-x".into()));
    let wrong_rail = mutate(|e| e.sbp_trx_id = Some("rail-y".into()));
    let seeded_rail = h.merge(&[], &[bad_rail])?;
    for (p, b) in [
        (&seed, entry()?),
        (&seed, wrong_amt),
        (&seed, wrong_dir),
        (&seeded_rail, wrong_rail),
    ] {
        assert!(is_conflict(h.inc(p, &[b])));
    }
    let dup = [
        stable("dup-1", PostedSettled, 0),
        stable("dup-1", PostedSettled, 1),
    ];
    assert!(is_conflict(h.run(mode, &[], &dup)));
    assert!(is_invalid(h.run(
        mode,
        &seed,
        &[stable("b2", PostedSettled, u64::MAX)]
    )));
    let near = h.run(mode, &[], &[stable("b2", PostedSettled, i64::MAX as u64)])?;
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
    assert!(hold[0].expired && !hold[0].needs_posting());
    assert!(stale.rows[0].expired && !stale.rows[0].needs_posting());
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
                    let mut rev = exp[..n1].to_vec();
                    rev.reverse();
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
            let r2: Vec<_> = rows.iter().filter(|r| r.scope == h2.scope).collect();
            prop_assert!(r1.len() <= k && r2.len() == k && r1[0].journal_entry_id.as_ref() == Some(&journal));
            for (idx, r) in r1.iter().enumerate() {
                prop_assert_eq!(r.entry.occurrence_seq, u64::try_from(idx).expect("seq"));
            }
        }
    }
}
