//! A child cannot acknowledge the last delivery until the parent releases it.
use super::{
    donor::{RUN, money},
    projection::Check,
};
use aifina_core::PrefixedUlid;
use aifina_migration::opening::{DIFF, REPORT, SYNC};
use aifina_testkit::document_scenario::Call;
use serde_json::{Value, json};
use std::{process::Command, time::Duration};
pub(super) const WORKER: &str = "OPENING_WORKER_STOP";
pub(super) const ISOLATED: &str = "doc_01J00000000000000000000090";

pub(super) async fn interrupt(mut cmd: Command) -> Check {
    let dir = tempfile::tempdir()?;
    let marker = dir.path().join("commit");
    for stop in [2500, 5000] {
        let mut child = cmd
            .env(WORKER, stop.to_string())
            .env("OPENING_MARKER", &marker)
            .spawn()?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(900);
        while !marker.exists() {
            if let Some(status) = child.try_wait()? {
                return Err(format!("worker terminated before commit {stop}: {status}").into());
            }
            if tokio::time::Instant::now() > deadline {
                child.kill()?;
                child.wait()?;
                return Err("worker deadline".into());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        child.kill()?;
        assert!(!child.wait()?.success());
        assert_eq!(std::fs::read_to_string(&marker)?, stop.to_string());
        std::fs::remove_file(&marker)?;
        eprintln!("Killed worker after {stop} committed documents");
    }
    Ok(())
}

pub(super) fn worker() -> Check<Command> {
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.args(["--nocapture", "--test-threads=1"]);
    Ok(cmd)
}

pub(super) const CHECKPOINT: &str = "SELECT source_doc_id FROM imp_doc_sync_state WHERE org_id=$1 AND is_active ORDER BY source_doc_id";
fn doc(i: u64) -> Check<String> {
    Ok(PrefixedUlid::from_parts("doc", 2, 0, i)?.to_string())
}
fn body(id: &str, date: &str, minor: i64) -> Value {
    json!({"runId":RUN,"documentId":id,"date":date,"entry":{"debit":"51","credit":"84","amount":money(minor)}})
}
pub(super) fn delivery(i: u64) -> Check<Call> {
    Ok(Call::new(
        SYNC,
        &format!("delivery-{i}"),
        body(&doc(i)?, "2026-04-01", 123),
    ))
}
pub(super) async fn process(
    stop: u64,
    ids: Vec<String>,
    send: impl AsyncFn(Call) -> Result<(String, bool), String>,
) -> Check {
    assert_eq!(ids.len(), if stop == 2500 { 0 } else { 2500 });
    for (i, id) in (1..).zip(&ids) {
        assert_eq!(id, &doc(i)?);
    }
    let start = u64::try_from(ids.len())?;
    if start != 0 {
        assert!(send(delivery(start)?).await?.1);
    }
    for i in start + 1..=stop {
        let (_, replayed) = send(delivery(i)?).await?;
        assert!(!replayed);
        if i % 500 == 0 {
            eprintln!("Committed {i} documents");
        }
    }
    let marker = std::env::var("OPENING_MARKER")?;
    let tmp = format!("{marker}.tmp");
    std::fs::write(&tmp, stop.to_string())?;
    std::fs::rename(tmp, marker)?;
    std::future::pending().await
}

pub(super) fn revision(key: &str, amount: i64) -> Call {
    Call::new(SYNC, key, body(ISOLATED, "2026-03-31", amount))
}

pub(super) fn wrong_currency() -> Call {
    let mut call = revision("currency-mismatch", 8_000_000);
    call.body["entry"]["amount"]["currency"] = json!("USD");
    call
}

pub(super) async fn races(write: impl AsyncFn(usize, Call) -> Result<bool, String>) -> Check {
    let barrier = tokio::sync::Barrier::new(2);
    let race = async |a: Call, b: Call| -> Check {
        let contend = async |peer, call| {
            barrier.wait().await;
            write(peer, call).await
        };
        let (a, b) = tokio::time::timeout(Duration::from_secs(45), async {
            tokio::join!(contend(0, a), contend(1, b))
        })
        .await?;
        assert!(!a? && !b?);
        Ok(())
    };
    race(
        revision("first", 10_000_000),
        revision("duplicate", 10_000_000),
    )
    .await?;
    race(revision("correct", 8_000_000), revision("retry", 8_000_000)).await?;
    let correction = |key, amount| -> Check<Call> {
        Ok(Call::new(SYNC, key, body(&doc(1)?, "2026-04-01", amount)))
    };
    race(correction("left", 222)?, correction("right", 333)?).await?;
    Ok(())
}

pub(super) const TOTALS:&str="SELECT 'versions:'||count(*)||':'||count(DISTINCT source_doc_id)||':'||sum(CASE WHEN is_active THEN 1 ELSE 0 END) FROM imp_doc_sync_state WHERE org_id=$1
 UNION ALL SELECT 'seals:'||count(*) FROM fin_entry_seal s JOIN fin_journal_entry e ON e.org_id=s.org_id AND e.id=s.entry_id
 WHERE e.org_id=$1 AND e.occurred_on IN ('2026-04-01','2026-03-31')
 UNION ALL SELECT 'isolated:'||l.currency||':'||l.amount_minor||':'||l.base_amount_minor||':'||coalesce(e.storno_mode,'normal')
 FROM imp_doc_sync_state v JOIN fin_journal_entry e ON v.org_id=e.org_id AND (e.id=v.posted_entry_id OR e.reversal_of_id=v.posted_entry_id)
 JOIN fin_journal_line l ON e.org_id=l.org_id AND e.id=l.entry_id
 WHERE v.org_id=$1 AND v.source_doc_id='doc_01J00000000000000000000090' AND l.book_code='RSBU' AND l.side='debit' AND e.posting_period BETWEEN '2026-01' AND '2026-03'
 UNION ALL SELECT 'second:'||sum(CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE 0 END)||':'||sum(CASE WHEN l.side='credit' THEN l.base_amount_minor ELSE 0 END)
 FROM fin_journal_entry e JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id
 WHERE e.org_id=$1 AND e.posting_period BETWEEN '2026-04' AND '2026-06' AND e.book_code='RSBU'
 UNION ALL SELECT 'rivals:'||count(*)||':'||sum(l.base_amount_minor)||':'||max(CASE WHEN v.is_active THEN l.base_amount_minor ELSE 0 END) FROM imp_doc_sync_state v
 JOIN fin_journal_line l ON l.org_id=v.org_id AND l.entry_id=v.posted_entry_id
 WHERE v.org_id=$1 AND v.source_doc_id=(SELECT min(source_doc_id) FROM imp_doc_sync_state WHERE org_id=$1 AND source_doc_id<>'doc_01J00000000000000000000090')
 AND l.book_code='RSBU' AND l.side='debit'";
pub(super) fn totals(mut rows: Vec<String>, hash: String) {
    assert_eq!(
        hash.to_ascii_lowercase(),
        "107221269880728d7e8c050f18c19b3e67ebcda07cfc5bc984fb92f477082bdc"
    );
    rows.sort();
    // 4,999 unchanged April documents at 123 minor plus the winning correction.
    let quarter = match rows[3].as_str() {
        "rivals:3:678:222" => "second:615099:615099",
        "rivals:3:678:333" => "second:615210:615210",
        _ => unreachable!("unexpected revision chain {rows:?}"),
    };
    rows.remove(3);
    assert_eq!(
        rows,
        [
            "isolated:RUB:-10000000:-10000000:red_negative",
            "isolated:RUB:10000000:10000000:normal",
            "isolated:RUB:8000000:8000000:normal",
            "seals:10014",
            quarter,
            "versions:5004:5001:5001"
        ]
    );
}

pub(super) async fn verify(read: impl AsyncFn(&str, Value) -> Check<Value>) -> Check {
    let report = read(REPORT, json!({"runId":RUN})).await?;
    assert_eq!(report["status"], "PARALLEL_RUN");
    let diff = read(
        DIFF,
        json!({"runId":RUN,"documentId":ISOLATED,"expected":money(8_000_000)}),
    )
    .await?;
    assert_eq!(
        diff,
        json!({"turnover":{"minor":"8000000","currency":"RUB"},"difference":{"minor":"0","currency":"RUB"}})
    );
    let export = read(REPORT, json!({"runId":RUN,"year":2026,"quarter":1})).await?;
    assert_eq!(
        export["enterpriseData"],
        r#"<Message FormatVersion="1.20"><Body><Document.Operation><Ref>doc_01J00000000000000000000090</Ref><Date>2026-03-31</Date><Currency>RUB</Currency><Amount>80000.00</Amount></Document.Operation></Body></Message>"#
    );
    Ok(())
}
