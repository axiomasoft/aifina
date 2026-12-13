use super::*;

// Opening, debit, credit, closing. The November capital contribution is 100.00
// foreign units at 90. December's spot rate is 100. Tax is 25% of 1M or 1.1M.
type Balance = (i64, i64, i64, i64);
fn expect(fx: bool) -> BTreeMap<&'static str, Balance> {
    let mut rows = BTreeMap::from([
        ("52", (900_000, 0, 0, 900_000)),
        ("80", (-900_000, 0, 0, -900_000)),
        ("51", (0, 1_000_000, 0, 1_000_000)),
        ("90.01.1", (0, 1_000_000, 1_000_000, 0)),
        ("90.09", (0, 1_000_000, 1_000_000, 0)),
        ("99.01.1", (0, 1_000_000, 1_000_000, 0)),
        ("99.02.Т", (0, 250_000, 250_000, 0)),
        ("68.04.1", (0, 0, 250_000, -250_000)),
        ("99.09", (0, 1_000_000, 1_000_000, 0)),
        ("84.01", (0, 0, 750_000, -750_000)),
    ]);
    if fx {
        rows.extend([
            ("52", (900_000, 100_000, 0, 1_000_000)),
            ("91.01", (0, 100_000, 100_000, 0)),
            ("91.09", (0, 100_000, 100_000, 0)),
            ("99.01.1", (0, 1_100_000, 1_100_000, 0)),
            ("99.02.Т", (0, 275_000, 275_000, 0)),
            ("68.04.1", (0, 0, 275_000, -275_000)),
            ("99.09", (0, 1_100_000, 1_100_000, 0)),
            ("84.01", (0, 0, 825_000, -825_000)),
        ]);
    }
    rows
}

// Explicit proposed pairs from the policy, independent of the oracle's posted lines.
fn propose(ids: &Accounts, index: usize) -> Vec<Value> {
    let mut posts = Vec::new();
    let mut schedule = |fx: bool, sign: i64| {
        let mut add = |d: &str, c: &str, n: i64| {
            posts.push(json!({"debit":ids[d],"credit":ids[c],"amount":rub_json(n*sign)}));
        };
        if fx {
            add("52", "91.01", 100_000);
            add("91.09", "99.01.1", 100_000);
            add("91.01", "91.09", 100_000);
        }
        add("90.09", "99.01.1", 1_000_000);
        add("99.02.Т", "68.04.1", if fx { 88_000 } else { 80_000 });
        add("99.02.Т", "68.04.1", if fx { 187_000 } else { 170_000 });
        add("90.01.1", "90.09", 1_000_000);
        add("99.01.1", "99.09", if fx { 1_100_000 } else { 1_000_000 });
        add("99.09", "99.02.Т", if fx { 275_000 } else { 250_000 });
        add("99.09", "84.01", if fx { 825_000 } else { 750_000 });
    };
    if index > 0 {
        schedule(index == 2, -1);
    }
    schedule(index > 0, 1);
    posts
}

const LINES:&str="SELECT v.code||'|'||e.posting_period||'|'||l.side||'|'||l.base_amount_minor||'|'||e.functional_currency
    FROM fin_journal_entry e JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
    JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id
    JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id
    WHERE e.org_id=$1 AND e.book_code='RSBU' ORDER BY e.sequence,l.line_no";
async fn ledger(h: &impl Host) -> Res<BTreeMap<String, Balance>> {
    let mut totals = BTreeMap::new();
    for line in h.rows(LINES).await? {
        let parts = line.split('|').collect::<Vec<_>>();
        let [code, period, side, minor, "RUB"] = parts.as_slice() else {
            return Err(line.into());
        };
        let row = totals.entry((*code).to_owned()).or_insert((0, 0, 0, 0));
        let n = minor.parse::<i64>()?;
        let signed = if *side == "debit" {
            n
        } else {
            assert_eq!(*side, "credit");
            -n
        };
        if *period == "2026-11" {
            row.0 += signed;
        } else if *side == "debit" {
            row.1 += n;
        } else {
            row.2 += n;
        }
        row.3 += signed;
    }
    Ok(totals)
}

fn check_report(page: &Value, ids: &Accounts, before: &BTreeMap<String, Balance>, fx: bool) -> Res {
    let expected = expect(fx);
    let rows = page["rows"].as_array().ok_or("OSV rows")?;
    assert_eq!(rows.len(), expected.len(), "{rows:?}");
    for (code, (opening, dr, cr, closing)) in expected {
        let r = rows
            .iter()
            .find(|r| r["account"] == ids[code])
            .ok_or(code)?;
        assert_eq!(r["offBalance"], false);
        for (field, n) in [
            ("openingDr", opening.max(0)),
            ("openingCr", (-opening).max(0)),
            ("turnoverDr", dr),
            ("turnoverCr", cr),
            ("closingDr", closing.max(0)),
            ("closingCr", (-closing).max(0)),
            ("before", before.get(code).map_or(0, |r| r.3)),
            ("after", closing),
        ] {
            assert_eq!(r[field], rub_json(n), "{code} {field}");
        }
    }
    Ok(())
}

const STAGES: [&str; 16] = [
    "STAGE0_PRECHECK",
    "STAGE1A_ASSETS",
    "STAGE1B_PREPAID_DEFERRED",
    "STAGE1C_VACATION_RESERVE",
    "STAGE1D_AVCO_TRUE_UP",
    "STAGE2_FX_REVALUATION",
    "STAGE3_DOUBTFUL_DEBT",
    "STAGE4_NORMATIVE_EXPENSES",
    "STAGE6V_VAT_PROPORTION",
    "STAGE5_COST_POOLS",
    "STAGE6_ADMIN_SELLING",
    "STAGE7_FINANCIAL_RESULT",
    "STAGE8_CURRENT_TAX",
    "STAGE9_DEFERRED_TAX",
    "STAGE10_FINALIZE",
    "STAGE11_YEAR_REFORMATION",
];

async fn evidence(h: &impl Host, index: usize) -> Res {
    let report = h.get("fin.month_close_run", period()).await?;
    let runs = report["runs"].as_array().ok_or("runs")?;
    assert_eq!(runs.len(), index + 1);
    let run = &runs[index];
    let stages: Vec<String> = serde_json::from_str(string(&run["completedStagesJcs"])?)?;
    assert_eq!(stages, STAGES);
    assert_eq!(run["isYearReformation"], true);
    assert_eq!(string(&run["inputFingerprint"])?.len(), 64);
    assert_eq!(run["status"], "SUCCEEDED");
    assert_eq!(run["pbu18IdentityResidual"], rub_json(0));
    if index > 0 {
        assert_eq!(runs[index - 1]["status"], "SUPERSEDED");
        assert_eq!(run["supersededRunId"], runs[index - 1]["id"]);
        let links=h.rows("SELECT o.id||'|'||coalesce(r.id,'missing')
            FROM fin_month_close_run a JOIN fin_journal_entry o ON o.org_id=a.org_id AND o.close_run_id=a.superseded_run_id
            LEFT JOIN fin_journal_entry r ON r.org_id=o.org_id AND r.reversal_of_id=o.id AND r.close_run_id=a.id AND r.is_red_storno
            WHERE a.org_id=$1 AND a.status='SUCCEEDED' AND o.reversal_of_id IS NULL ORDER BY o.id").await?;
        assert_eq!(links.len(), if index == 1 { 7 } else { 10 });
        assert!(links.iter().all(|l| !l.ends_with("missing")), "{links:?}");
    }
    let fx=h.rows("SELECT CAST(f.delta_bu_minor AS TEXT)||'|'||f.new_rate_nano||'|'||coalesce(o.delta_bu_minor,0)
        FROM fin_fx_revaluation f LEFT JOIN fin_fx_revaluation o ON o.org_id=f.org_id AND o.id=f.reversal_of_id
        WHERE f.org_id=$1 AND f.reval_trigger='MONTH_END_STAGE2' ORDER BY f.delta_bu_minor").await?;
    let expected = match index {
        0 => vec![],
        1 => vec!["100000|100000000000|0"],
        _ => vec![
            "-100000|100000000000|100000",
            "100000|100000000000|0",
            "100000|100000000000|0",
        ],
    };
    assert_eq!(fx, expected);
    Ok(())
}

pub(super) async fn inverted_balances(h: &impl Host, ids: &Accounts) -> Res {
    let frozen = h.hash().await?;
    let mut request = filters("RSBU");
    request["pinnedWatermark"] = json!(pin(h).await?);
    request["postings"] =
        json!([{"debit":ids["80"],"credit":ids["51"],"amount":rub_json(1_000_127)}]);
    let page = h.get(OSV, request).await?;
    for (code, before, dr, cr, after, warning) in [
        (
            "80",
            -900_000,
            0,
            -100_127,
            100_127,
            "SYS_PASSIVE_RED_SALDO",
        ),
        ("51", 1_000_000, -127, 0, -127, "SYS_ACTIVE_RED_SALDO"),
    ] {
        let row = page["rows"]
            .as_array()
            .ok_or("balances")?
            .iter()
            .find(|r| r["account"] == ids[code])
            .ok_or(code)?;
        assert_eq!(row["before"], rub_json(before));
        assert_eq!(row["after"], rub_json(after));
        assert_eq!(row["closingDr"], rub_json(dr));
        assert_eq!(row["closingCr"], rub_json(cr));
        assert_eq!(row["warning"], warning);
    }
    assert_eq!(h.hash().await?, frozen);
    Ok(())
}

async fn pin(h: &impl Host) -> Res<String> {
    Ok(
        h.rows("SELECT CAST(committed_seq AS TEXT) FROM fin_journal_sequence WHERE org_id=$1")
            .await?
            .pop()
            .ok_or("prefix")?,
    )
}
pub(super) async fn compare(
    oracle: &impl Host,
    twin: &impl Host,
    ids: &Accounts,
    twin_ids: &Accounts,
    index: usize,
    tag: &str,
) -> Res<String> {
    let before = ledger(twin).await?;
    assert_eq!(ledger(oracle).await?, before);
    let watermark = pin(twin).await?;
    assert_eq!(pin(oracle).await?, watermark);
    let mut request = filters("RSBU");
    request["pinnedWatermark"] = json!(watermark);
    request["postings"] = json!(propose(twin_ids, index));
    let frozen = twin.hash().await?;
    // Race the same pinned preview against a writer on that very organization.
    // Whether the close commits first or last it cannot change the selected prefix.
    let mut concurrent = filters("RSBU");
    concurrent["pinnedWatermark"] = json!(watermark);
    concurrent["postings"] = json!(propose(ids, index));
    let start = tokio::sync::Barrier::new(2);
    let writer = async {
        start.wait().await;
        oracle.write(run(tag)).await
    };
    let reader = async {
        start.wait().await;
        oracle.get(OSV, concurrent).await
    };
    let ((receipt, replay), raced) =
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            tokio::try_join!(writer, reader)
        })
        .await??;
    assert_eq!(raced["pinnedWatermark"], watermark);
    check_report(&raced, ids, &before, index > 0)?;
    assert!(!replay);
    evidence(oracle, index).await?;
    let actual = ledger(oracle).await?;
    let fx = index > 0;
    assert_eq!(
        actual,
        expect(fx)
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect()
    );
    let preview = twin.get(OSV, request).await?;
    assert_eq!(preview["pinnedWatermark"], watermark);
    check_report(&preview, twin_ids, &before, fx)?;
    assert_eq!(twin.hash().await?, frozen);
    let mut booked = filters("RSBU");
    booked["pinnedWatermark"] = json!(pin(oracle).await?);
    let frozen = oracle.hash().await?;
    let regular = BTreeMap::from([
        ("52".into(), (900_000, 0, 0, 900_000)),
        ("80".into(), (-900_000, 0, 0, -900_000)),
        ("51".into(), (0, 1_000_000, 0, 1_000_000)),
        ("90.01.1".into(), (0, 0, 1_000_000, -1_000_000)),
    ]);
    check_report(&oracle.get(OSV, booked).await?, ids, &regular, fx)?;
    assert_eq!(oracle.hash().await?, frozen);
    Ok(receipt)
}
