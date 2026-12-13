//! Shared two-post report oracle for host and native semantic ports.
use crate::journal_compaction_scenario::Check;
use aifina_core::{SessionId, TenantCtx};
use aifina_ports::{QueryRequest, SemanticQuery};
use serde_json::json;
use std::time::{Duration, Instant};

/// Cash detail in the two-by-two posting fixture.
pub fn card() -> QueryRequest {
    QueryRequest {
        view_key: "reports.card".into(),
        filters: json!({"period":{"start":"2026-03-01","end":"2026-03-31"},"bookCode":"MGMT","currency":"USD","accountId":"acc_01J00000000000000000000051"}),
        limit: 2,
        cursor: None,
    }
}

/// A different host, principal or session must not inherit cell membership.
pub async fn denied(q: &dyn SemanticQuery, c: &TenantCtx, request: QueryRequest) -> Check {
    let e = q.execute(c, request).await.err().ok_or("reused token")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (403, "aifina.analytics.scope_partial_restricted")
    );
    Ok(())
}

/// Posts 1 and 2 contribute (4+7) and (5+7), respectively.
pub async fn verify(
    q: &dyn SemanticQuery,
    c: &TenantCtx,
    peers: &[TenantCtx],
) -> Check<QueryRequest> {
    let mut request = card();
    let mut ids = std::collections::BTreeSet::new();
    for (date, amounts, more) in [
        ("2026-03-06", ["4", "7"], true),
        ("2026-03-07", ["5", "7"], false),
    ] {
        let page = q.execute(c, request.clone()).await?;
        assert_eq!(page.data["pinnedWatermark"], "2");
        assert_eq!(page.next_cursor.is_some(), more);
        let rows = page.data["rows"].as_array().ok_or("card rows")?;
        assert_eq!(rows.len(), 2);
        let mut actual = Vec::new();
        for row in rows {
            assert_eq!(row["occurredOn"], date);
            assert_eq!(row["amount"]["currency"], "USD");
            assert!(ids.insert(row["lineId"].as_str().ok_or("line")?.to_owned()));
            actual.push(row["amount"]["minor"].as_str().ok_or("minor")?);
        }
        actual.sort_unstable();
        assert_eq!(actual, amounts);
        request.cursor = page.next_cursor;
    }
    request.view_key = "reports.account_osv".into();
    let osv = q.execute(c, request.clone()).await?;
    let cash = &osv.data["rows"][0];
    assert_eq!(cash["turnoverDr"], json!({"minor":"23","currency":"USD"}));
    assert_eq!(cash["turnoverCr"], json!({"minor":"0","currency":"USD"}));
    request.view_key = "reports.drilldown".into();
    request.limit = 4;
    request.filters["token"] = cash["debitToken"].clone();
    let mut times = Vec::new();
    for n in 0..=100 {
        let start = Instant::now();
        let result = q.execute(c, request.clone()).await?;
        if n > 0 {
            times.push(start.elapsed());
        }
        let mut amounts = result.data["rows"]
            .as_array()
            .ok_or("drill rows")?
            .iter()
            .map(|r| {
                assert_eq!(r["amount"]["currency"], "USD");
                r["amount"]["minor"].as_str().ok_or("minor")
            })
            .collect::<Result<Vec<_>, _>>()?;
        amounts.sort_unstable();
        assert_eq!(amounts, ["4", "5", "7", "7"]);
    }
    times.sort_unstable();
    eprintln!("100 warmed drilldowns p95={:?}", times[94]);
    assert!(times[94] <= Duration::from_millis(150));
    for peer in peers {
        let control = q.execute(peer, card()).await?;
        assert_eq!(control.data["pinnedWatermark"], "1");
        assert_eq!(control.data["rows"].as_array().ok_or("peer")?.len(), 2);
        denied(q, peer, request.clone()).await?;
    }
    denied(
        q,
        &TenantCtx {
            session_id: SessionId::generate(),
            ..c.clone()
        },
        request.clone(),
    )
    .await?;
    Ok(request)
}
