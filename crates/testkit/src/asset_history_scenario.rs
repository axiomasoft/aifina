//! Shared asset history, month close and lost-response checks on real command hosts.
pub mod register;
use crate::{
    document_scenario::Call, month_close_fixtures::rub_json,
    month_close_scenario::exercise_month_close_and_payroll,
};
use aifina_core::{PrefixedUlid, canonicalize_jcs_string, jcs_sha256_hex};
use register::{ASSET, FIRST, checkpoint};
use serde_json::{Value, json};

/// Test host failures include SQL and transport errors.
pub type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;
/// Receipt identity, replay bit and aggregate ID.
pub type Receipt = (String, bool, String);
/// Status, problem code and diagnostic detail.
pub type Reply = Result<Receipt, (u16, String, String)>;

/// Operations that require the owning engine or runtime.
#[expect(
    async_fn_in_trait,
    reason = "Local integration test futures borrow the native observer"
)]
pub trait Host {
    /// Public transports redact storage details while direct bus tests see the trigger.
    fn storage_failure(&self, detail: &str, trigger: &str) -> bool {
        detail.contains(trigger)
    }
    /// Execute on the admitted bus and retain typed failures.
    async fn send(&self, c: Call) -> Reply;
    /// Use the semantic query port.
    async fn get(&self, key: &str, v: Value) -> Res<Value>;
    /// Ordered evidence under the authenticated organization.
    async fn rows(&self, sql: &str) -> Res<Vec<String>>;
    /// Close the old host and reopen it, enabling or removing the two interruption triggers.
    async fn reopen(&mut self, inject: bool) -> Res;
    /// Release both writers from a barrier with independent idempotency keys.
    async fn race(&self, a: Call, b: Call) -> Res<(Reply, Reply)>;
}

/// Prospective estimate for the remaining 100,000, with 4,000 residual.
pub fn revise(tag: &str, date: &str) -> Call {
    Call::new(
        "assets.revise",
        tag,
        json!({"assetId":ASSET,"effectiveOn":date,"expectedRevisionId":FIRST,
            "estimate":{"salvage":rub_json(4000),"lifeMonths":8,"method":"LINEAR"}}),
    )
}
fn success(reply: Reply) -> Res<Receipt> {
    Ok(reply.map_err(|e| format!("{e:?}"))?)
}
fn denied(reply: Reply, status: u16, code: &str) {
    assert_eq!(
        reply.as_ref().err().map(|(s, c, _)| (*s, c.as_str())),
        Some((status, code)),
        "{reply:?}"
    );
}
async fn card(h: &impl Host, day: Option<&str>, known: Option<i64>) -> Res<Value> {
    h.get(
        "assets.card",
        json!({"assetId":ASSET,"asOf":day,"knownAt":known}),
    )
    .await
}
const OVERLAP: &str = "aifina.assets.overlap_violation";

async fn split(h: &impl Host, race: bool) -> Res<String> {
    let initial = card(h, None, None).await?;
    assert_eq!(initial["revisionId"], FIRST);
    assert_eq!(initial["opening"], rub_json(120000));
    assert_eq!(
        initial["charges"],
        json!([{"revisionId":FIRST,"periodEnd":"2026-02-28","bu":rub_json(20000),"nu":rub_json(20000)}])
    );
    assert_eq!(
        card(h, Some("2026-03-01"), Some(1000)).await?["revisionId"],
        FIRST
    );
    let before = checkpoint(h).await?;
    let mut locked = revise("posted", "2026-02-20");
    locked.body["estimate"] = Value::Null;
    denied(h.send(locked).await, 409, "aifina.ledger.period_closed");
    let mut invalid = revise("bad-life", "2026-03-01");
    invalid.body["estimate"]["lifeMonths"] = json!(0);
    denied(
        h.send(invalid).await,
        422,
        "aifina.validation.invalid_payload",
    );
    assert_eq!(checkpoint(h).await?, before);
    let (a, b) = (revise("left", "2026-03-01"), revise("right", "2026-03-01"));
    let pair = if race {
        h.race(a, b).await?
    } else {
        (h.send(a).await, h.send(b).await)
    };
    let (ok, bad) = if pair.0.is_ok() {
        pair
    } else {
        (pair.1, pair.0)
    };
    assert!(!success(ok)?.1);
    denied(bad, 409, OVERLAP);
    let live = card(h, None, None).await?;
    let next = live["revisionId"].as_str().ok_or("March revision")?;
    PrefixedUlid::parse_with_prefix("rev", next)?;
    assert_ne!(next, FIRST);
    assert_eq!(h.rows("SELECT id FROM fa_asset_revision WHERE org_id=$1 AND valid_to IS NULL AND superseded_at IS NULL").await?,[next]);
    assert_eq!(live["validFrom"], "2026-03-01");
    assert_eq!(live["validTo"], Value::Null);
    assert_eq!(live["lifeMonths"], 8);
    assert_eq!(live["opening"], rub_json(100000));
    assert_eq!(live["salvage"], rub_json(4000));
    assert_eq!(live["charges"], initial["charges"]);
    assert_eq!(card(h, Some("2026-03-01"), None).await?["revisionId"], next);
    let old = card(h, Some("2026-02-28"), None).await?;
    assert_eq!(old["validTo"], "2026-03-01");
    assert_eq!(old["lifeMonths"], 6);
    assert_eq!(old["opening"], rub_json(120000));
    assert_eq!(old["charges"], initial["charges"]);
    assert_eq!(
        h.rows("SELECT CAST(count(*) AS TEXT) FROM fa_asset_revision WHERE org_id=$1")
            .await?,
        ["3"]
    );
    let before = checkpoint(h).await?;
    for day in ["2026-03-01", "2026-02-28"] {
        let mut c = revise(day, day);
        c.body["expectedRevisionId"] = json!(next);
        denied(
            h.send(c).await,
            409,
            if day == "2026-03-01" {
                OVERLAP
            } else {
                "aifina.ledger.period_closed"
            },
        );
    }
    denied(h.send(revise("stale", "2026-04-01")).await, 409, OVERLAP);
    assert_eq!(checkpoint(h).await?, before);
    Ok(next.into())
}

async fn recover(h: &mut impl Host, call: Call, inject: bool) -> Res<Receipt> {
    let before = checkpoint(h).await?;
    if inject {
        h.reopen(true).await?;
        let err = h.send(call.clone()).await;
        assert!(
            matches!(&err,Err((_,_,detail)) if h.storage_failure(detail, "asset_cut")),
            "{err:?}"
        );
        denied(err, 500, "aifina.tax.storage_error");
        h.reopen(false).await?;
        assert_eq!(checkpoint(h).await?, before);
    }
    let committed = success(h.send(call.clone()).await)?;
    assert!(!committed.1);
    PrefixedUlid::parse(&committed.0)?;
    let after = checkpoint(h).await?;
    assert_ne!(after, before);
    h.reopen(false).await?;
    let retry = success(h.send(call).await)?;
    assert!(retry.1);
    assert_eq!(retry.0, committed.0);
    assert_eq!(after, checkpoint(h).await?);
    Ok(committed)
}

async fn close(h: &impl Host, run: &str) -> Res {
    let filter = json!({"closeRunId":run});
    let vat = h.get("fin.vat_170_proportion", filter.clone()).await?;
    let [v] = vat["snapshots"].as_array().ok_or("VAT")?.as_slice() else {
        return Err("VAT snapshot count".into());
    };
    assert_eq!(v["deductible6802"], rub_json(80000));
    assert_eq!(v["capitalizedCost"], rub_json(20000));
    assert_eq!(v["barrier5pctPassed"], false);
    let allocation = h
        .rows(
            "SELECT dv.code||'|'||cv.code||'|'||CAST(SUM(c.base_amount_minor) AS TEXT)
        FROM fin_journal_entry e
        JOIN fin_journal_line c ON c.org_id=e.org_id AND c.entry_id=e.id AND c.side='credit'
        JOIN fin_journal_line d ON d.org_id=e.org_id AND d.entry_id=e.id AND d.side='debit'
        JOIN fin_account_version cv ON cv.org_id=c.org_id AND cv.id=c.account_version_id
        JOIN fin_account_version dv ON dv.org_id=d.org_id AND dv.id=d.account_version_id
        WHERE e.org_id=$1 AND e.book_code='RSBU' AND e.posting_period='2026-03' AND cv.code='19.01'
        GROUP BY dv.code,cv.code ORDER BY dv.code",
        )
        .await?;
    assert_eq!(allocation, ["08.04|19.01|5280", "68.02|19.01|21120"]);
    let balances = h.get("fin.deferred_tax_balance", filter).await?;
    let rows = balances["balances"].as_array().ok_or("balances")?;
    assert_eq!(rows.len(), 4);
    // 88,000 book less 80,000 tax at 1/4. The revaluation reserve and retained
    // earnings never enter the 625,000 + 2,000 charged to profit.
    for (category, origin, ona, ono) in [
        ("DEPRECIATION", "pnl_99", 0, 2000),
        ("FA_DEPR", "pnl_99", 0, 625000),
        ("FA_REVAL", "oci_83", 100, 2500100),
        ("RETRO_PBU22", "equity_84", 0, 1000000),
    ] {
        let b = rows
            .iter()
            .find(|r| r["pbu18Category"] == category)
            .ok_or(category)?;
        assert_eq!(b["pbu18Origin"], origin);
        assert_eq!(b["deltaOna09"], rub_json(ona));
        assert_eq!(b["deltaOno77"], rub_json(ono));
        if category == "DEPRECIATION" {
            assert_eq!(b["carryingBu"], rub_json(88000));
            assert_eq!(b["carryingNu"], rub_json(80000));
            assert_eq!(b["taxableTdSum"], rub_json(8000));
        }
        if origin == "oci_83" {
            let id = b["postedEntryId"].as_str().ok_or("OCI entry")?;
            let sql = format!(
                "SELECT v.code||'|'||l.side||'|'||l.base_amount_minor
                 FROM fin_journal_line l
                 JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id
                 WHERE l.org_id=$1 AND l.entry_id='{}' ORDER BY v.code,l.side",
                PrefixedUlid::parse(id)?
            );
            assert_eq!(
                h.rows(&sql).await?,
                [
                    "09|debit|100",
                    "77|credit|2500100",
                    "83.09|credit|100",
                    "83.09|debit|2500100"
                ]
            );
        }
    }
    Ok(())
}

const JOURNAL: &str = "SELECT v.code||'|'||l.side||'|'||l.base_amount_minor||'|'||l.nu_amount_minor||'|'||e.functional_currency
 FROM fin_journal_entry e
 JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
 JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id
 JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id
 WHERE e.org_id=$1 AND e.posting_period='2026-03' AND e.book_code='RSBU' AND v.code='02.01' ORDER BY e.sequence,l.line_no";

// Resize the two balanced books of a fixture memo without changing analytics.
fn amount(body: &mut Value, bu: i64, nu: i64) -> Res {
    for book in body["entries"].as_array_mut().ok_or("books")? {
        for line in book["lines"].as_array_mut().ok_or("lines")? {
            line["leg"]["amount"] = rub_json(bu);
            line["leg"]["baseAmount"] = rub_json(bu);
        }
        book["pairs"][0]["baseAmount"] = rub_json(bu);
        if book["bookCode"] == "RSBU" {
            book["lines"][0]["nuAmount"] = rub_json(nu);
            book["pairs"][0]["nuAmount"] = rub_json(nu);
        }
    }
    Ok(())
}

/// Compare independent stable fields across clean and interrupted runs.
pub async fn exercise(h: &mut impl Host, inject: bool, pack: Value) -> Res<(String, String)> {
    let original = h.rows(register::ORIGINAL).await?;
    assert_eq!(
        original,
        [format!(
            "{FIRST}|{ASSET}|2026-02-01|open|1000|120000|0|6|LINEAR|2026-02-01|120000|6|0"
        )]
    );
    let initial = h.rows(register::PRIOR).await?;
    assert_eq!(
        initial,
        [format!(
            "dep_01J00000000000000000000187|{ASSET}|{FIRST}|2026-02-28|20000|20000|100000|100000"
        )]
    );
    let next = split(h, inject).await?;
    let february = card(h, Some("2026-02-28"), None).await?;
    success(
        h.send(Call::new("tax.install_pack", "asset-pack", pack))
            .await,
    )?;
    let provision = Call::new(
        "tax.provision_filing_unit",
        "asset-unit",
        json!({
            "packCode":"pack.ru.vat.2026","preset":"ru_osno_vat_22",
            "period":"2026-Q1","start":"2026-01-01","end":"2026-03-31"
        }),
    );
    let unit = success(h.send(provision).await)?.2;
    let quote = h
        .get(
            "tax.quote",
            json!({"filingUnitId":unit,"sourceDocId":register::DOC}),
        )
        .await?;
    assert_eq!(quote["legs"][0]["tax"], rub_json(26400));
    let host = futures_util::lock::Mutex::new(&mut *h);
    let dispose = Call::new(
        "assets.dispose",
        "dispose",
        json!({"assetId":ASSET,"expectedRevisionId":next,"effectiveOn":"2026-04-01"}),
    );
    let driver = async |mut c: Call| -> Res<(String, bool)> {
        if c.idempotency.ends_with("-mc-inputs-dec") {
            // Use December GL sales within the signed pack's monetary range.
            c.body["stageData"]["vat170"]["taxableRevenueMinor"] = rub_json(2_000_000);
        }
        if c.idempotency.ends_with("-mc-inputs-mar") {
            c.body["stageData"]["vat170"]["monthlyRevenues"] = json!([
                {"month":2,"taxableRevenueMinor":"240000","exemptRevenueMinor":"60000"}
            ]);
            // The invoice enters the mixed pool as a capital item, never as overhead.
            c.body["stageData"]["vat170"]["objectItems"] = json!([
                {"entryId":"lin_01J00000000000000000000101","pool":"DIRECT_TAXABLE","monthInQuarter":3,"vatMinor":"10000"},
                {"entryId":"lin_01J00000000000000000000102","pool":"DIRECT_EXEMPT","monthInQuarter":3,"vatMinor":"5000"},
                {"entryId":"lin_01J00000000000000000000103","pool":"SHARED_OVERHEAD","monthInQuarter":3,"vatMinor":"73600"},
                {"entryId":register::DOC,"pool":"SHARED_OVERHEAD","isOsNma":true,"monthInQuarter":2,"vatMinor":"26400"}
            ]);
        }
        let mut locked = host.lock().await;
        let h = &mut **locked;
        if c.idempotency.ends_with("-gl-mar-25") {
            // Keep operating costs constant as 5,280 moves to capital investment.
            amount(&mut c.body, 1_005_280, 1_005_280)?;
        }
        if c.idempotency.ends_with("-gl-mar-vat") {
            let av = h
                .get(
                    "coa.account.as_of",
                    json!({"code":"19.01","bookScope":"RSBU",
                "slice":{"validOn":"2026-03-10","knownAtMs":4_000_000_000_000_i64}}),
                )
                .await?;
            let mut capital = c.body.clone();
            capital["entries"][0]["lines"][0]["leg"]["accountVersionId"] = av["id"].clone();
            amount(&mut capital, 26_400, 0)?;
            success(h.send(Call::new(c.key, "capital-vat", capital)).await)?;
            amount(&mut c.body, 88_600, 0)?;
        }
        if c.idempotency.ends_with("-mc-dir") {
            let before = checkpoint(h).await?;
            denied(
                h.send(register::half_claim(&unit)).await,
                422,
                "aifina.tax.vat_os_partial_deduction_forbidden",
            );
            assert_eq!(checkpoint(h).await?, before);
        }
        if c.idempotency.ends_with("-gl-dec-rev") {
            let current = card(h, None, None).await?;
            assert_eq!(current["revisionId"], next);
            assert_eq!(
                current["charges"][1],
                json!({"periodEnd":"2026-03-31","bu":rub_json(12000),"nu":rub_json(20000),"revisionId":next})
            );
            let before = checkpoint(h).await?;
            denied(
                h.send(revise("retroactive", "2026-03-15")).await,
                409,
                "aifina.ledger.period_closed",
            );
            assert_eq!(checkpoint(h).await?, before);
            recover(h, dispose.clone(), inject).await?;
            assert_eq!(card(h, None, None).await?["charges"], current["charges"]);
            register::recognize_exit(h, &c.body).await?;
        }
        let result = if c.idempotency.ends_with("-mc-run-mar-1") {
            recover(h, c, inject).await?
        } else {
            success(h.send(c).await)?
        };
        Ok((result.0, result.1))
    };
    let scenario = Box::pin(exercise_month_close_and_payroll(
        async |c: Call| {
            let key = c.idempotency.clone();
            driver(c).await.map_err(|e| format!("{key}: {e}"))
        },
        async |k: &str, v| host.lock().await.get(k, v).await.map_err(|e| e.to_string()),
    ))
    .await?;
    let h = host.into_inner();
    h.reopen(false).await?;
    let replay = success(h.send(scenario.replay_call).await)?;
    assert!(replay.1);
    assert_eq!(replay.0, scenario.replay_receipt);
    close(h, &scenario.second_run_id).await?;
    let released = h
        .get(
            "fin.deferred_tax_balance",
            json!({"closeRunId":scenario.dec_run_id}),
        )
        .await?;
    let exit = released["balances"]
        .as_array()
        .ok_or("exit balances")?
        .iter()
        .find(|r| r["pbu18Category"] == "DEPRECIATION")
        .ok_or("disposal release")?;
    assert_eq!(exit["pbu18Origin"], "pnl_99");
    assert_eq!(exit["deltaOno77"], rub_json(-2000));
    assert_eq!(exit["targetOno77"], rub_json(0));
    let ledger = h.rows(JOURNAL).await?;
    // One original, its exact red storno, then the active replacement.
    assert_eq!(
        ledger,
        [
            "02.01|credit|0|2500000|RUB",
            "02.01|credit|12000|20000|RUB",
            "02.01|credit|0|-2500000|RUB",
            "02.01|credit|-12000|-20000|RUB",
            "02.01|credit|0|2500000|RUB",
            "02.01|credit|12000|20000|RUB"
        ]
    );
    assert_eq!(card(h, Some("2026-02-28"), None).await?, february);
    let end = card(h, None, None).await?;
    assert_eq!(end["validTo"], "2026-04-01");
    assert_eq!(end["charges"].as_array().ok_or("charges")?.len(), 2);
    assert_eq!(
        card(h, Some("2026-03-31"), None).await?["revisionId"],
        end["revisionId"]
    );
    assert_eq!(
        card(h, Some("2026-03-31"), Some(1000)).await?["revisionId"],
        FIRST
    );
    assert_eq!(h.rows(register::PRIOR).await?, initial);
    assert_eq!(h.rows(register::ORIGINAL).await?, original);
    assert_eq!(h.rows("SELECT CAST(count(*) AS TEXT) FROM fa_asset_revision WHERE org_id=$1 AND superseded_at IS NULL AND valid_to IS NULL").await?,["0"]);
    let events = h
        .rows("SELECT payload_jcs FROM sys_outbox WHERE org_id=$1 AND topic='AssetDisposedEvent'")
        .await?;
    let expected = canonicalize_jcs_string(
        &json!({"assetId":ASSET,"disposedOn":"2026-04-01","carryingAmount":rub_json(88000),"taxBasis":rub_json(80000)}),
    )?;
    assert_eq!(events, [expected]);
    let digest = jcs_sha256_hex(&(original, initial, ledger, &events))?;
    // SHA-256 of the fixed JCS tuple (original slice, February row, six sealed
    // lines, canonical disposal message), also computed independently of Rust.
    assert_eq!(
        digest,
        "67dab5a408da683041ac008dc3015f47768a6f7868c60fbff85831de7e0ba2fd"
    );
    eprintln!("asset history interrupted={inject} sha256={digest}");
    Ok((digest, events.into_iter().next().ok_or("event")?))
}
