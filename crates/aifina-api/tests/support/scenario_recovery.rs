//! Independent persisted expectations for the two real bank command hosts.
use super::bank::*;
use aifina_core::{CommandReceiptId, JournalEntryId, TenantCtx};
use aifina_ports::{QueryRequest, SemanticQuery};
use aifina_store_sqlite::adapters::scenario;
use serde_json::{Value, json};

pub(super) fn cursor(step: &str) -> Value {
    json!({"runId":RUN,"txId":step})
}

// Inject transaction aborts on both sides of the seal, savepoint release and
// step insert, then after the final cursor update but before outer commit.
pub(super) const STOPS: [(&str, &str, &str); 7] = [
    (
        "BEFORE INSERT",
        "fin_entry_seal",
        "aifina.ledger.storage_error",
    ),
    (
        "AFTER INSERT",
        "fin_entry_seal",
        "aifina.ledger.storage_error",
    ),
    ("AFTER INSERT", "agt_events", "aifina.tax.storage_error"),
    (
        "BEFORE INSERT",
        "agt_idempotency_records",
        "aifina.tax.storage_error",
    ),
    (
        "AFTER INSERT",
        "agt_idempotency_records",
        "aifina.tax.storage_error",
    ),
    (
        "BEFORE UPDATE",
        "agt_scenario_runs",
        "aifina.tax.storage_error",
    ),
    (
        "AFTER UPDATE",
        "agt_scenario_runs",
        "aifina.tax.storage_error",
    ),
];

pub(super) const CALENDAR: &str = "INSERT INTO fin_period_lock
    (org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at) VALUES
    ($1,'MGMT','2026-04','OPEN',1,$2,1),($1,'RSBU','2026-04','OPEN',1,$2,1),
    ($1,'MGMT','2026-05','OPEN',1,$2,1),($1,'RSBU','2026-05','OPEN',1,$2,1)";

pub(super) const PROGRESS_SQL: &str = "SELECT r.status,r.completed_steps,g.used_minor,
    (SELECT count(*) FROM agt_idempotency_records WHERE org_id=$1),
    (SELECT count(*) FROM agt_events WHERE org_id=$1 AND tool_name='TIER3_AUTO_APPROVED'),
    (SELECT count(*) FROM bnk_statement_tx WHERE org_id=$1 AND journal_entry_id IS NOT NULL),
    (SELECT count(*) FROM fin_journal_entry WHERE org_id=$1),
    (SELECT count(*) FROM fin_entry_seal WHERE org_id=$1),
    (SELECT count(*) FROM fin_journal_line WHERE org_id=$1),
    (SELECT count(*) FROM cmd_receipt WHERE org_id=$1 AND idempotency_key='metadata-contract-attempt-pivot')
    FROM agt_scenario_runs r JOIN agt_autonomy_grants g ON g.org_id=r.org_id
    WHERE r.org_id=$1 AND r.id=$2 AND g.currency='USD'";

pub(super) const STEPS_SQL: &str = "SELECT i.step_id,i.direction,i.lease_status,i.idempotency_key,
    c.id,c.result_json,coalesce(i.entry_id,'')
    FROM agt_idempotency_records i JOIN cmd_receipt c
    ON (c.org_id,c.id)=(i.org_id,i.receipt_id) AND c.status='COMPLETED'
    WHERE i.org_id=$1 AND i.scenario_run_id=$2
    ORDER BY i.direction DESC, CASE WHEN i.direction='execute' THEN i.step_id END, i.step_id DESC";

pub(super) const BOOKS_SQL: &str = "SELECT i.step_id,e.book_code,e.id,s.sealed_at,e.occurred_on,
    coalesce(e.reversal_of_id,''),d.base_amount_minor,k.base_amount_minor,g.payload
    FROM agt_idempotency_records i
    JOIN fin_journal_entry h ON (h.org_id,h.id)=(i.org_id,i.entry_id)
    JOIN fin_journal_entry e ON (e.org_id,e.posting_group_id)=(h.org_id,h.posting_group_id)
    JOIN fin_posting_group g ON (g.org_id,g.id)=(e.org_id,e.posting_group_id)
    JOIN fin_entry_seal s ON (s.org_id,s.entry_id,s.sealed_by)=(e.org_id,e.id,e.posted_by)
    JOIN fin_journal_line d ON (d.org_id,d.entry_id)=(e.org_id,e.id) AND d.side='debit'
    JOIN fin_journal_line k ON (k.org_id,k.entry_id)=(e.org_id,e.id) AND k.side='credit'
    WHERE i.org_id=$1 AND i.scenario_run_id=$2 AND e.economic_date='2026-03-15'
      AND d.account_version_id='acv_01J00000000000000000000051'
      AND k.account_version_id='acv_01J00000000000000000000062'
      AND d.currency='USD' AND k.currency='USD' AND e.functional_currency='USD'
      AND d.amount_minor=d.base_amount_minor AND k.amount_minor=k.base_amount_minor
      AND d.is_red_storno=e.is_red_storno AND k.is_red_storno=e.is_red_storno
      AND ((i.direction='execute' AND NOT e.is_red_storno AND e.entry_kind='regular')
        OR (i.direction='compensate' AND e.is_red_storno AND e.storno_mode='red_negative'
           AND e.storno_scope='full' AND e.entry_kind='storno'))
    ORDER BY i.direction DESC, CASE WHEN i.direction='execute' THEN i.step_id END, i.step_id DESC,e.book_code";

pub(super) type State = (String, i64, i64, i64, i64, i64, i64, i64, i64, i64);
pub(super) type Record = (String, String, String, String, String, String, String);
pub(super) type Book = (
    String,
    String,
    String,
    i64,
    String,
    String,
    i64,
    i64,
    String,
);

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Snapshot(pub State, pub Vec<Record>, pub Vec<Book>);

#[derive(Clone, Copy)]
pub(super) enum Phase {
    Running,
    Blocked,
    Partial,
    Done,
}

impl Snapshot {
    pub(super) fn verify(&self, phase: Phase) -> Check {
        let Self(state, steps, books) = self;
        let expected = match phase {
            Phase::Running => ("running", 2, 86, 2, 2, 2, 4, 4, 8, 0),
            Phase::Blocked => ("compensating", 2, 86, 3, 2, 2, 4, 4, 8, 1),
            Phase::Partial => ("compensating", 1, 86, 4, 2, 2, 6, 6, 12, 1),
            Phase::Done => ("compensated", 0, 86, 5, 2, 2, 8, 8, 16, 1),
        };
        assert_eq!(
            (
                state.0.as_str(),
                state.1,
                state.2,
                state.3,
                state.4,
                state.5,
                state.6,
                state.7,
                state.8,
                state.9
            ),
            expected
        );
        assert_eq!(steps.len(), usize::try_from(expected.3)?);
        assert_eq!(books.len(), usize::try_from(expected.6)?);
        let expect = [
            (
                FIRST,
                "execute",
                "executed",
                "3137d2bc5353b774384fa33ebda4e33ae4e79054bddf95dff1c583fa83f5949e",
                "running",
            ),
            (
                NEXT,
                "execute",
                "executed",
                "6410794c4cc66dfc8c17a45a0fb3ffa0ee5fb1654da43c290a5e20dcc7aae452",
                "running",
            ),
            (
                THIRD,
                "execute",
                "compensated_tombstone",
                "af4974e357386ba01d57ef6b859911beee54e9f973217a3d9f878d657877f06d",
                "compensating",
            ),
            (
                NEXT,
                "compensate",
                "reversed",
                "d314aa4b5f626f4592feb6ef8edecc1c7279071e62f396c378c2b2f4ae1deed5",
                "compensating",
            ),
            (
                FIRST,
                "compensate",
                "reversed",
                "a71b769785b22e7ab3918932ceeee6eef945673427bb78cb993fd65f5aff5125",
                "compensated",
            ),
        ];
        for ((step, dir, lease, key, id, raw, entry), (tx, d, l, k, status)) in
            steps.iter().zip(expect)
        {
            assert_eq!(
                (step.as_str(), dir.as_str(), lease.as_str(), key.as_str()),
                (tx, d, l, k)
            );
            CommandReceiptId::parse(id)?;
            let receipt: Value = serde_json::from_str(raw)?;
            let data = receipt.get("data").unwrap_or(&receipt);
            assert_eq!(data["status"], status);
            assert_eq!(data["aggregateId"], RUN);
            if tx == THIRD {
                assert!(entry.is_empty());
                assert_eq!(data["entryId"], Value::Null);
                assert_eq!(data["reviewReason"], "tier2_gate_1");
            } else {
                JournalEntryId::parse(entry)?;
                assert_eq!(data["entryId"], entry.as_str());
                assert_eq!(data["reviewReason"], Value::Null);
            }
        }
        let mut delta = [[0_i64; 2]; 2];
        for (i, (tx, book, id, _, date, original, dr, cr, _)) in books.iter().enumerate() {
            let n = i / 2;
            let b = i % 2;
            assert_eq!(tx, [FIRST, NEXT, NEXT, FIRST][n]);
            assert_eq!(book, ["MGMT", "RSBU"][b]);
            JournalEntryId::parse(id)?;
            let amount = if n < 2 { 43 } else { -43 };
            assert_eq!((*dr, *cr), (amount, amount));
            delta[b][0] += dr;
            delta[b][1] += cr;
            if n < 2 {
                assert_eq!(date, "2026-03-15");
                assert!(original.is_empty());
            } else {
                assert_eq!(original, &books[(3 - n) * 2 + b].2);
                if n == 2 {
                    assert!(matches!(date.as_str(), "2026-04-01" | "2026-05-01"));
                    assert_eq!(date, &books[4].4);
                } else {
                    assert_eq!(date, "2026-05-01");
                }
            }
        }
        assert_eq!(
            delta,
            match phase {
                Phase::Running | Phase::Blocked => [[86, 86], [86, 86]],
                Phase::Partial => [[43, 43], [43, 43]],
                Phase::Done => [[0, 0], [0, 0]],
            }
        );
        Ok(())
    }

    pub(super) fn preserves(&self, earlier: &Self) {
        assert!(self.1.starts_with(&earlier.1));
        assert!(self.2.starts_with(&earlier.2));
    }

    pub(super) async fn digest(
        &self,
        reads: &impl SemanticQuery,
        owner: &TenantCtx,
        peer: &TenantCtx,
        live: usize,
    ) -> Check {
        let hidden = TenantCtx {
            visible_direction_ids: String::new(),
            ..owner.to_owned()
        };
        for (ctx, date, n) in [
            (owner, "2026-03-15", live),
            (owner, "2026-03-16", 0),
            (owner, "2026-04-01", 0),
            (owner, "2026-05-01", 0),
            (&hidden, "2026-03-15", 0),
            (peer, "2026-03-15", 0),
        ] {
            let page = reads
                .execute(
                    ctx,
                    QueryRequest {
                        view_key: scenario::DIGEST.into(),
                        filters: json!({"posted_on":date}),
                        cursor: None,
                        limit: 10,
                    },
                )
                .await?;
            let mut ids = self.1[..n].iter().map(|r| &r.4).collect::<Vec<_>>();
            ids.sort();
            let rows = ids
                .into_iter()
                .map(|receipt| {
                    json!({
                        "org_id":ORG, "posted_on":"2026-03-15", "receipt_id":receipt,
                        "category":"62", "amount":{"minor":"43","currency":"USD"}
                    })
                })
                .collect::<Vec<_>>();
            assert_eq!(
                page.data,
                json!({"org_id":ctx.org_id,"posted_on":date,"postings":rows})
            );
            assert_eq!(page.next_cursor, None);
        }
        Ok(())
    }
}
