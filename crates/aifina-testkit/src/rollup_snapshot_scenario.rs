//! Shared journal snapshot checks for the encrypted and server hosts.
use crate::{
    document_scenario::Call,
    journal_compaction_scenario::{Check, Issued, OWNER, current, post, request, stream},
    journal_fixture::{
        CASH_VERSION as CASH, JournalFixture, RECEIVABLE_VERSION as AR,
        cash_and_receivable_accounts,
    },
};
use aifina_core::{
    CommandReceiptId, JournalEntryId, PrefixedUlid, TenantCtx, canonicalize_jcs_bytes,
};
use aifina_ports::{QueryRequest, SemanticQuery};
use serde_json::json;

/// A projection's row multiplicity for a single four-line posting.
pub const TABLES: [(&str, i64); 5] = [
    ("rpt_rollup_account_day", 2),
    ("rpt_rollup_analytic_month", 2),
    ("rpt_rollup_corr_month", 1),
    ("rpt_bucket_delta", 4),
    ("rpt_turnover_bucket", 2),
];

/// Pre-analytics tables, including the three unstriped WORM projections.
pub fn predecessor(pg: bool) -> Check<String> {
    use aifina_schema_gen::{DualDbDdlCompiler, rls_manifest::pre_ru_vat_table_specs};
    let mut ddl = String::new();
    for spec in pre_ru_vat_table_specs() {
        if spec.name.starts_with("rpt_rollup_") {
            assert!(!spec.columns.iter().any(|c| c.name == "stripe"));
        }
        let sql = if pg {
            DualDbDdlCompiler::compile_pg19(&spec)
        } else {
            DualDbDdlCompiler::compile_sqlite_strict(&spec)
        }?;
        ddl.push_str(&sql);
    }
    Ok(ddl)
}

/// Stable predecessor identity, with generated line IDs retained across both upgrades.
pub const OLD_ENTRY: &str = "jrn_01J00000000000000000000001";

/// One sealed, nonempty day that also hits one analytic and one correspondence month.
pub fn seed(org: &str) -> Check<String> {
    let mut fixture = JournalFixture::new(org, "operator", OLD_ENTRY, "2026-03-06", CASH, AR);
    fixture.currency = "USD";
    fixture.amount = 11;
    Ok(cash_and_receivable_accounts(org, "USD") + &fixture.sql()?.complete())
}

/// Identity, slice, snapshot, both measures and the complete payload hash witness.
pub fn history_sql(table: &str, upgraded: bool) -> String {
    let slice = match table {
        "rpt_rollup_account_day" => "slice_key",
        "rpt_rollup_analytic_month" => "analytic_slice_blake3",
        _ => "credit_account_ver_id",
    };
    let stripe = if upgraded { " AND r.stripe=0" } else { "" };
    format!(
        "SELECT r.entry_id,r.account_version_id,r.{slice},CAST(r.snapshot_xmin AS TEXT),
        r.period_id,r.turnover_dr,r.turnover_cr,e.request_hash,g.payload
        FROM {table} r JOIN fin_journal_entry e ON e.org_id=r.org_id AND e.id=r.entry_id
        JOIN fin_posting_group g ON g.org_id=e.org_id AND g.id=e.posting_group_id
        WHERE r.org_id=$1 AND r.committed_seq=1 AND r.currency='USD' AND r.book_code='MGMT'{stripe}
        ORDER BY r.account_version_id"
    )
}
/// Exact rows before and after the column addition.
pub type Legacy = (
    String,
    String,
    String,
    String,
    String,
    i64,
    i64,
    String,
    String,
);

/// Compare to the historical posting, independent of the clean-install schema comparison.
pub fn history(table: &str, rows: &[Legacy]) -> Check {
    let corr = table == "rpt_rollup_corr_month";
    assert_eq!(rows.len(), if corr { 1 } else { 2 });
    for (i, (entry, account, slice, xmin, period, dr, cr, hash, raw)) in rows.iter().enumerate() {
        assert_eq!(entry, OLD_ENTRY);
        assert_eq!(
            (account.as_str(), *dr, *cr),
            [(CASH, 11, 0), (AR, 0, 11)][i]
        );
        assert!(!xmin.is_empty());
        assert_eq!(
            period,
            if table == "rpt_rollup_account_day" {
                "2026-03-06"
            } else {
                "2026-03"
            }
        );
        match table {
            "rpt_rollup_account_day" => assert_eq!(slice, ""),
            "rpt_rollup_analytic_month" => assert_eq!(slice.len(), 64),
            _ => assert_eq!(slice, AR),
        }
        let v: serde_json::Value = serde_json::from_str(raw)?;
        assert_eq!(aifina_core::jcs_sha256_hex(&v["posting"])?, *hash);
        assert_eq!(v["identities"][0]["id"], OLD_ENTRY);
    }
    Ok(())
}

/// Verify one physical stripe and the expected leg multiplicity per commit.
pub fn stripes(rows: &[(i64, i64, i64)], n: i64, multiplicity: i64) {
    const CYCLE: [i64; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 0];
    let expected = (1..=n)
        .zip(CYCLE.into_iter().cycle())
        .map(|(i, stripe)| (i, stripe, multiplicity))
        .collect::<Vec<_>>();
    assert_eq!(rows, expected);
}

/// Independent bound checks against a real installed table. Only rolled-back fixture rows use this.
pub const STRIPE_PROBE:&str="INSERT INTO rpt_bucket_delta(org_id,id,source_id,entry_id,book_code,
    period_id,account_version_id,currency,turnover_dr,turnover_cr,stripe,committed_seq,is_sensitive_entry)
    SELECT $1,'jln_01J00000000000000000000098','jln_01J00000000000000000000098',
    entry_id,book_code,period_id,account_version_id,currency,turnover_dr,turnover_cr,$2,$3,FALSE
    FROM rpt_bucket_delta WHERE org_id=$1 ORDER BY source_id LIMIT 1";

/// No committed journal entry at sequence zero. The first and last stripe are legal.
pub const PROBES: [(i64, i64, bool); 5] = [
    (0, 0, false),
    (0, 16, true),
    (15, 15, true),
    (-1, 15, false),
    (16, 16, false),
];

/// Start at the last debit before a negative reversal.
pub async fn prefix(
    q: &dyn SemanticQuery,
    c: &TenantCtx,
    send: impl AsyncFnMut(Call) -> Check<Issued>,
) -> Check<(String, Issued)> {
    current(q, c, 0).await?;
    let issued = stream(1..=49, send).await?;
    current(q, c, 49).await?;
    let mut r = request();
    r.limit = 1;
    let page = q.execute(c, r).await?;
    let cursor = page.next_cursor.ok_or("missing continuation")?;
    assert_eq!(cursor, format!("49/0/2026-03-06|{CASH}"));
    assert_eq!(
        page.data["rows"][0]["turnoverDr"],
        json!({"currency":"USD","minor":"875"})
    );
    Ok((cursor, issued))
}

/// The interrupted command and every retry retain the original ID, payload and key.
pub fn reversal(id: &str) -> Call {
    Call::new(
        "ledger.red_storno",
        "cancel-50",
        json!({"entryId":id,"occurredOn":"2026-03-06","reason":"duplicate"}),
    )
}

const DIR: &str = "dir_01J00000000000000000000001";
const ARTICLE: &str = "art_01J00000000000000000000001";
/// Add four distinct contributors. Each dimension alone and their intersection are represented.
pub async fn classified(mut send: impl AsyncFnMut(Call) -> Check<Issued>) -> Check<(Call, Issued)> {
    send(Call::new(
        "org.direction.create",
        "direction",
        json!({"id":DIR,"name":"Trade"}),
    ))
    .await?;
    send(Call::new("org.article.create","article",json!({"id":ARTICLE,"name":"Private","articleKind":"PNL_REV","nuDeductibleMode":"DEDUCTIBLE_100","isSensitive":true}))).await?;
    let mut last = None;
    for (n, direction, sensitive) in [
        (51, true, false),
        (53, true, false),
        (55, false, true),
        (57, true, true),
    ] {
        let party = PrefixedUlid::from_parts("pty", 0, 0, n)?;
        send(Call::new(
            "party.create",
            &format!("party-{n}"),
            json!({"id":party,"kind":"org","name":format!("Supplier {n}")}),
        ))
        .await?;
        let mut call = post(i64::try_from(n)?);
        let lines = call.body["entries"][0]["lines"]
            .as_array_mut()
            .ok_or("missing lines")?;
        for line in lines {
            let slots = &mut line["leg"]["hotSlots"];
            slots["partyId"] = json!(party);
            if direction {
                slots["directionId"] = json!(DIR);
            }
            if sensitive {
                slots["articleId"] = json!(ARTICLE);
            }
        }
        let issued = send(call.clone()).await?;
        JournalEntryId::parse(&issued.0)?;
        CommandReceiptId::parse(&issued.1)?;
        assert!(!issued.2);
        last = Some((call, issued));
    }
    last.ok_or_else(|| "no postings".into())
}

/// Reader, detail count in commits, visible debit and permitted sealed amount.
pub fn scopes(c: &TenantCtx) -> [(TenantCtx, i64, i64, Option<&'static str>); 5] {
    [
        ("*", true, 54, 1912, None),
        (DIR, true, 54, 1912, None),
        ("*", false, 52, 1780, None),
        // Suppress even a pool of 3 or 4 contributors when differencing
        // the sensitive and direction slices would identify a single party.
        ("", true, 51, 1721, None),
        ("", false, 50, 1656, None),
    ]
    .map(|(directions, sensitive, n, total, sealed)| {
        let mut reader = c.clone();
        reader.visible_direction_ids = directions.into();
        reader.read_sensitive = sensitive;
        (reader, n, total, sealed)
    })
}

/// The sole permitted partial wire shape. No amount, count or cursor on suppression.
pub fn sealed(amount: Option<&str>) -> Check<Vec<u8>> {
    let rows = amount
        .into_iter()
        .map(|n| {
            json!({"scope":"__SEALED__","grpMask":3,
        "turnoverDr":{"minor":n,"currency":"USD"},"turnoverCr":{"minor":n,"currency":"USD"}})
        })
        .collect::<Vec<_>>();
    Ok(canonicalize_jcs_bytes(
        &json!({"partialScope":true,"rows":rows}),
    )?)
}

/// Partial scope must fail before disclosing even the first leaf.
pub const DENIED: (&str, &str) = (
    "aifina.analytics.scope_partial_restricted",
    "urn:axioma:problem:unknown:aifina:analytics:scope_partial_restricted",
);

/// Exact control and denial across the same groups, including the continuation from sequence 49.
pub async fn visibility(q: &dyn SemanticQuery, c: &TenantCtx, cursor: &str) -> Check<Vec<u8>> {
    let mut full = None;
    for (reader, count, total, amount) in scopes(c) {
        let mut pinned = request();
        pinned.cursor = Some(cursor.into());
        let old = q.execute(&reader, pinned).await?;
        assert_eq!(old.data["rows"].as_array().ok_or("rows")?.len(), 8);
        assert_eq!(
            old.data["rows"][0]["turnoverCr"],
            json!({"minor":"875","currency":"USD"})
        );
        assert_eq!(
            old.data["rows"][7]["turnoverDr"],
            json!({"minor":"1715","currency":"USD"})
        );
        let balance = q
            .execute(
                &reader,
                QueryRequest {
                    view_key: "fin.trial_balance".into(),
                    filters: json!({"currency":"USD"}),
                    limit: 100,
                    cursor: None,
                },
            )
            .await?;
        let money = |n: i64| json!({"currency":"USD","minor":n.to_string()});
        let detail = |day: &str, account: &str, dr: i64, cr: i64| {
            json!({
            "period":day,"bookCode":"MGMT","slice":"","accountVersionId":account,
            "turnoverDr":money(dr),"turnoverCr":money(cr),"balance":money(dr-cr)})
        };
        let odd = total - 840;
        assert_eq!(
            balance.data,
            json!([
                detail("2026-03-06", CASH, odd, 0),
                detail("2026-03-06", AR, 0, odd),
                detail("2026-03-07", CASH, 840, 0),
                detail("2026-03-07", AR, 0, 840)
            ])
        );
        let result = q.execute(&reader, request()).await;
        if count == 54 {
            let page = result?;
            assert_eq!(page.next_cursor, None);
            let odd = Some("2026-03-06");
            let even = Some("2026-03-07");
            let want = [
                (0, odd, Some(CASH), 1072, 0),
                (0, odd, Some(AR), 0, 1072),
                (0, even, Some(CASH), 840, 0),
                (0, even, Some(AR), 0, 840),
                (1, odd, None, 1072, 1072),
                (1, even, None, 840, 840),
                (2, None, Some(CASH), 1912, 0),
                (2, None, Some(AR), 0, 1912),
                (3, None, None, 1912, 1912),
            ]
            .map(|(mask, date, account, dr, cr)| {
                json!({
                    "period":date,"grpMask":mask,"accountVersionId":account,
                    "turnoverDr":money(dr),"turnoverCr":money(cr)
                })
            });
            assert_eq!(page.data, json!({"partialScope":false,"rows":want}));
            let bytes = canonicalize_jcs_bytes(&page.data)?;
            if let Some(first) = full.replace(bytes) {
                assert_eq!(Some(first), full);
            }
        } else {
            let e = result.err().ok_or("partial details")?;
            assert_eq!(
                (e.status, e.code.as_str(), e.problem_type.as_str()),
                (403, DENIED.0, DENIED.1)
            );
            let mut r = request();
            r.filters["partialPolicy"] = json!("sealed_contour_partial");
            let page = q.execute(&reader, r).await?;
            assert_eq!(page.next_cursor, None);
            assert_eq!(canonicalize_jcs_bytes(&page.data)?, sealed(amount)?);
        }
    }
    full.ok_or_else(|| "no control".into())
}

/// Close the exact month through both legal transitions before replay.
pub async fn close(mut send: impl AsyncFnMut(Call) -> Check<Issued>) -> Check {
    for (key, epoch) in [
        ("ledger.period.soft_close", 1),
        ("ledger.period.hard_close", 2),
    ] {
        let r=send(Call::new(key,key,json!({"bookCode":"MGMT","periodDate":"2026-03-31","expectedEpoch":epoch,"reason":"monthly review"}))).await?;
        assert!(!r.2);
    }
    Ok(())
}

/// Owner-only lookup and peer isolation for a command-issued business identity.
pub async fn isolation(q: &dyn SemanticQuery, c: &TenantCtx, peer: &TenantCtx, id: &str) -> Check {
    assert_eq!(c.org_id.as_str(), OWNER);
    let lookup = || QueryRequest {
        view_key: "fin.journal_entry".into(),
        filters: json!({"entryId":id}),
        cursor: None,
        limit: 1,
    };
    assert_eq!(
        q.execute(c, lookup()).await?.data["identities"][0]["id"],
        id
    );
    assert!(q.execute(peer, lookup()).await?.data.is_null());
    current(q, peer, 1).await?;
    Ok(())
}
