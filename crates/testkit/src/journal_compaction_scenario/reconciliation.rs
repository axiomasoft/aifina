//! Reconcile physical source membership separately from the semantic result.
use super::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

/// Sequence, entry, fact, day, account, dr, cr, stripe, book and currency.
pub type Fact = (
    i64,
    String,
    String,
    String,
    String,
    i64,
    i64,
    i64,
    String,
    String,
);
/// Read sealed lines without using any projection.
pub const DIRECT: &str = "SELECT e.sequence,e.id,l.id,e.occurred_on,l.account_version_id,
 CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE 0 END,
 CASE WHEN l.side='credit' THEN l.base_amount_minor ELSE 0 END,
 e.sequence%16,e.book_code,e.functional_currency
 FROM fin_journal_entry e JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
 JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id
 WHERE e.org_id=$1 ORDER BY e.sequence,l.id";
/// Source index, including already published rows.
pub const DELTAS: &str = "SELECT committed_seq,entry_id,source_id,period_id,account_version_id,
 turnover_dr,turnover_cr,stripe,book_code,currency FROM rpt_bucket_delta
 WHERE org_id=$1 ORDER BY committed_seq,source_id";
/// Coverage is by entry/account, never by max(sequence).
pub const BUCKETS: &str = "SELECT committed_seq,entry_id,'',period_id,account_version_id,
 turnover_dr,turnover_cr,stripe,book_code,currency FROM rpt_turnover_bucket
 WHERE org_id=$1 ORDER BY committed_seq,entry_id,account_version_id";
/// Reconcile the independent pair allocation, including red signs and both endpoints.
pub const PAIRS: &str = "SELECT e.sequence,e.id,p.id,e.occurred_on,p.debit_account_ver_id,
 p.debit_line_no,p.credit_line_no,p.base_amount_minor,p.book_code,p.credit_account_ver_id
 FROM fin_journal_corr_pair p JOIN fin_journal_entry e ON e.org_id=p.org_id AND e.id=p.entry_id
 WHERE p.org_id=$1 AND e.is_red_storno=(p.base_amount_minor<0)
 ORDER BY e.sequence,p.debit_line_no,p.credit_line_no";
/// Physical bounds for staged and committed snapshots.
pub const COUNTS: &str = "SELECT
 coalesce((SELECT committed_seq FROM fin_journal_sequence WHERE org_id=$1),0),
 (SELECT count(*) FROM fin_journal_line WHERE org_id=$1),
 (SELECT count(*) FROM rpt_bucket_delta WHERE org_id=$1),
 (SELECT count(*) FROM rpt_turnover_bucket WHERE org_id=$1)";
/// Immutable recovery witness, with the original line identities retained by the backfill.
pub const HISTORY: &str = "SELECT g.payload,e.request_hash FROM fin_journal_entry e
 JOIN fin_posting_group g ON g.id=e.posting_group_id AND g.org_id=e.org_id
 WHERE e.org_id=$1 AND e.sequence=37 AND g.legacy_payload='{}'";
/// Organization in journal_history::history.
pub const LEGACY: &str = "org_01J00000000000000000000001";

/// Check the actual recovered hash and both distinct movements of the same account.
pub fn recovered((raw, hash): (String, String), lines: &[Fact], delta: &[Fact]) -> Check<String> {
    let value: Value = serde_json::from_str(&raw)?;
    assert_eq!(aifina_core::jcs_sha256_hex(&value)?, hash);
    assert_eq!(value["id"], crate::journal_history::GROUP);
    let want = [(1, 951, 0), (2, 0, 951)].map(|(i, dr, cr)| {
        (
            37,
            "jrn_01J00000000000000000000001".into(),
            format!("jln_01J0000000000000000000000{i}"),
            ODD.into(),
            "acv_01J00000000000000000000001".into(),
            dr,
            cr,
            5,
            "MGMT".into(),
            "USD".into(),
        )
    });
    assert_eq!(lines, want);
    assert_eq!(delta, want);
    Ok(hash)
}

fn xor(hash: &mut [u8; 32], f: &Fact) -> Check {
    let mut sha = Sha256::new();
    sha.update(f.2.as_bytes());
    sha.update(b"|");
    let currency = aifina_core::CurrencyCode::parse(&f.9)?;
    let wire = |v| aifina_core::Money::new(v, currency).map(aifina_core::WireMoney::from);
    sha.update(canonicalize_jcs_bytes(&(
        f.0,
        &f.1,
        &f.3,
        &f.4,
        wire(f.5)?,
        wire(f.6)?,
        f.7,
        &f.8,
    ))?);
    for (out, byte) in hash.iter_mut().zip(sha.finalize()) {
        *out ^= byte;
    }
    Ok(())
}

/// Physical evidence retained across a process restart.
#[derive(Debug, PartialEq, Eq)]
pub struct Scan {
    hashes: BTreeMap<String, [u8; 32]>,
    days: Vec<Days>,
}
impl Scan {
    /// Check every prefix, including sequence zero, against a fresh SemanticQuery.
    pub async fn prefixes(&self, q: &dyn SemanticQuery, c: &TenantCtx) -> Check {
        for (i, d) in self.days.iter().enumerate() {
            let mut r = request();
            r.cursor = Some(format!("{i}/0/|{CASH}"));
            full(q, c, r, &rows(d, true)?).await?;
        }
        Ok(())
    }
}

/// Compare complete per-account buckets to their original lines before attributing
/// the retained source IDs to the covered side. Partial entry coverage is legal.
pub fn reconcile(
    n: i64,
    covered: usize,
    lines: Vec<Fact>,
    deltas: Vec<Fact>,
    buckets: Vec<Fact>,
    pairs: Vec<Fact>,
) -> Check<Scan> {
    assert_eq!(lines.len(), usize::try_from(n)? * 4);
    assert_eq!(pairs.len(), lines.len());
    assert_eq!(deltas.len(), lines.len());
    assert_eq!(buckets.len(), covered);
    let mut keys = BTreeSet::new();
    let mut expected_buckets = BTreeMap::new();
    let mut direct = BTreeMap::new();
    let mut days = Days::new();
    let mut prefixes = vec![Days::new()];
    for (idx, (legs, matrix)) in lines
        .as_chunks::<4>()
        .0
        .iter()
        .zip(pairs.as_chunks::<4>().0)
        .enumerate()
    {
        let seq = i64::try_from(idx)? + 1;
        let red = matches!(seq, 50 | 150 | 250);
        let sign = if red { -1 } else { 1 };
        let basis = if red { seq - 1 } else { seq };
        let day = if matches!(seq, 101 | 201) {
            FEB
        } else if basis % 2 == 1 {
            ODD
        } else {
            EVEN
        };
        let entry = &legs[0].1;
        JournalEntryId::parse(entry)?;
        let mut amounts = Vec::new();
        for f in legs {
            assert_eq!(
                (f.0, &f.1, f.3.as_str(), f.7, f.8.as_str(), f.9.as_str()),
                (seq, entry, day, seq % 16, "MGMT", "USD")
            );
            assert!(keys.insert(&f.2));
            amounts.push((f.4.as_str(), f.5, f.6));
            let b = expected_buckets.entry((&f.1, &f.4)).or_insert_with(|| {
                (
                    seq,
                    entry.to_owned(),
                    String::new(),
                    day.to_owned(),
                    f.4.to_owned(),
                    0_i64,
                    0_i64,
                    seq % 16,
                    "MGMT".to_owned(),
                    "USD".to_owned(),
                )
            });
            b.5 = b.5.checked_add(f.5).ok_or("debit overflow")?;
            b.6 = b.6.checked_add(f.6).ok_or("credit overflow")?;
            xor(direct.entry(day.to_owned()).or_default(), f)?;
            let sum = days.entry(day.to_owned()).or_default();
            *sum = sum.checked_add(f.5).ok_or("day overflow")?;
        }
        let mut want = [
            (CASH, (basis + 3) * sign, 0),
            (CASH, 7 * sign, 0),
            (AR, 0, (basis + 4) * sign),
            (AR, 0, 6 * sign),
        ];
        amounts.sort();
        want.sort();
        assert_eq!(amounts, want);
        for (p, (d, c, v)) in
            matrix
                .iter()
                .zip([(1, 3, basis + 1), (1, 4, 2), (2, 3, 3), (2, 4, 4)])
        {
            assert!(keys.insert(&p.2));
            assert_eq!(
                (
                    p.0,
                    &p.1,
                    p.3.as_str(),
                    p.4.as_str(),
                    p.5,
                    p.6,
                    p.7,
                    p.8.as_str(),
                    p.9.as_str()
                ),
                (seq, entry, day, CASH, d, c, v * sign, "MGMT", AR)
            );
        }
        if EXPECT.iter().any(|(i, _)| *i == seq) {
            assert_eq!(days, expected(seq)?);
        }
        prefixes.push(days.clone());
    }
    let mut published = BTreeSet::new();
    for b in &buckets {
        assert!(published.insert((&b.1, &b.4)));
        assert_eq!(expected_buckets.get(&(&b.1, &b.4)), Some(b));
    }
    let mut merged = BTreeMap::new();
    let mut covered_lines = BTreeMap::new();
    for f in &deltas {
        if published.contains(&(&f.1, &f.4)) {
            covered_lines
                .entry((&f.1, &f.4))
                .or_insert_with(Vec::new)
                .push(f);
        } else {
            xor(merged.entry(f.3.to_owned()).or_default(), f)?;
        }
    }
    for b in &buckets {
        let sources = covered_lines.remove(&(&b.1, &b.4)).ok_or("orphan bucket")?;
        assert_eq!(sources.len(), 2);
        for f in sources {
            xor(merged.entry(b.3.to_owned()).or_default(), f)?;
        }
    }
    assert!(covered_lines.is_empty());
    assert_eq!(direct, merged);
    assert_eq!(lines, deltas);
    Ok(Scan {
        hashes: direct,
        days: prefixes,
    })
}
