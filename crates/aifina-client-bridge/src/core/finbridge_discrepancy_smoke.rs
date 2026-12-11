use super::*;

const ACCOUNT: &str = "bnk_01J00000000000000000000002";

async fn refused(s: &Scenario<'_>, fact: Value, detail: &str) -> Result {
    let before = state(&s.engine.host.begin_immediate_write().await?)?;
    let err = s.dispatch(fact).await.unwrap_err();
    assert!(err.detail.contains(detail), "{err:?}");
    assert_eq!(
        state(&s.engine.host.begin_immediate_write().await?)?,
        before
    );
    Ok(())
}

pub(super) async fn exercise(s: &mut Scenario<'_>) -> Result {
    let payment = source(&delivery(s.key, 0, |_| {}));
    let incoming = [["51", "62.01"], ["M.CASH", "M.AR"]];
    let outgoing = [["62.01", "51"], ["M.AR", "M.CASH"]];
    let mapping = "UPDATE core_organization SET settings=json_set(settings,'$.bankLedgerAccounts',
        json_object(?2,(SELECT id FROM fin_account WHERE org_id=?1 AND code=?3 AND book_scope IN ('RSBU','SHARED')))) WHERE id=?1";
    let org = s.ctx.org_id.as_str();
    let mut previous_closing = None;
    let other_direction = PrefixedUlid::generate("dir")?;
    s.owner(
        "org.direction.create",
        json!({"id":other_direction,"name":"Other cash receipts"}),
    )
    .await?;
    for (day, aggregate, bank, cash_lines, variance) in [
        (
            "2026-04-12",
            "exp_01JEF966K6L7M8N9P0Q1R2S3TB",
            300_i64,
            &[400_i64][..],
            -100_i64,
        ),
        (
            "2026-04-13",
            "exp_01JEF966K6L7M8N9P0Q1R2S3TC",
            -350,
            &[-450],
            100,
        ),
        (
            "2026-04-14",
            "exp_01JEF966K6L7M8N9P0Q1R2S3TD",
            100,
            &[100],
            100,
        ),
        (
            "2026-04-15",
            "exp_01JEF966K6L7M8N9P0Q1R2S3TE",
            300,
            &[200, 100],
            100,
        ),
    ] {
        let fact = |s: &Scenario<'_>, revision, amount| {
            s.fact(9, |f| {
                f["revision"] = json!(revision);
                change_identity(f, aggregate);
                f["economicDate"] = json!(day);
                f["money"]["amount"] = json!(amount);
            })
        };
        let payload = fact(s, 1, "1.00");
        refused(s, payload.clone(), "independent bank discrepancy").await?;
        if bank < 0 {
            // Correct yesterday's overposted receipt. Today's outgoing line has a separate excess.
            memo(s, &payment, day, 100, outgoing, |_| {}).await?;
        }
        let posted: i64 = cash_lines.iter().sum();
        let entry = memo(
            s,
            &payment,
            day,
            posted.abs(),
            if posted > 0 { incoming } else { outgoing },
            |entry| {
                if let &[first, second] = cash_lines {
                    let mut extra = entry["lines"][0].clone();
                    for field in ["amount", "baseAmount"] {
                        entry["lines"][0]["leg"][field]["minor"] = json!(first.to_string());
                        extra["leg"][field]["minor"] = json!(second.to_string());
                    }
                    extra["leg"]["hotSlots"]["directionId"] = json!(other_direction);
                    entry["lines"].as_array_mut().unwrap().push(extra);
                    let mut pair = entry["pairs"][0].clone();
                    entry["pairs"][0]["baseAmount"]["minor"] = json!(first.to_string());
                    pair["debitLineNo"] = json!(3);
                    pair["baseAmount"]["minor"] = json!(second.to_string());
                    entry["pairs"].as_array_mut().unwrap().push(pair);
                }
            },
        )
        .await?;
        let tx = s.engine.host.begin_immediate_write().await?;
        let id = PrefixedUlid::generate("bnk")?;
        let balance = PrefixedUlid::generate("bnk")?;
        let db = tx.conn()?;
        let matched_entries = db.execute(
            aifina_store_sqlite::adapters::finbridge::fixtures::sql::DISCREPANCY_FIXTURE,
            (
                id.as_str(),
                day,
                bank > 0,
                aggregate,
                "1".repeat(64),
                &entry,
                bank.abs(),
            ),
        )?;
        assert_eq!(matched_entries, 1);
        let gl: i64 = db.query_row(
            aifina_store_sqlite::adapters::finbridge::fixtures::sql::SPOT_BALANCE,
            (org, "RSBU", "51", "RUB", day),
            |r| r.get(0),
        )?;
        let closing = gl + variance;
        let opening = closing - bank;
        if let Some(previous) = previous_closing {
            assert_eq!(opening, previous);
        }
        previous_closing = Some(closing);
        db.execute("INSERT INTO bnk_daily_balance(org_id,id,account_id,balance_date,currency_code,opening_minor,inflow_minor,outflow_minor,closing_minor,gl_closing_minor,movement_variance_minor,variance_minor,status)
            VALUES(?1,?2,?3,?4,'RUB',?5,?6,?7,?8,?9,0,?10,'GAP_DETECTED')",
            (org,balance.as_str(),ACCOUNT,day,opening,bank.max(0),(-bank).max(0),closing,gl,variance))?;
        db.execute(mapping, (org, ACCOUNT, "91.02"))?;
        tx.commit()?;
        refused(s, payload.clone(), "independent bank discrepancy").await?;
        let tx = s.engine.host.begin_immediate_write().await?;
        tx.conn()?.execute(mapping, (org, ACCOUNT, "51"))?;
        if cash_lines.len() == 2 {
            let mut query = tx.conn()?.prepare(
                "SELECT l.amount_minor,l.direction_id FROM fin_journal_line l
                JOIN fin_account_version a ON a.id=l.account_version_id AND a.org_id=l.org_id
                WHERE l.entry_id=?1 AND l.side='debit' AND a.code='51' ORDER BY l.line_no",
            )?;
            let lines = query
                .query_map([&entry], |r| r.try_into())?
                .collect::<std::result::Result<Vec<(i64, String)>, _>>()?;
            assert_eq!(
                lines,
                [
                    (200, "dir_01J00000000000000000000002".into()),
                    (100, other_direction.to_string())
                ]
            );
        }
        tx.commit()?;
        if cash_lines.len() == 2 {
            s.denied_incomplete_visibility(INGEST, || payload.clone(), "complete journal entry")
                .await?;
            refused(
                s,
                payload,
                "missing or ambiguous independent bank discrepancy",
            )
            .await?;
            continue;
        }
        if bank == posted {
            // Yesterday's +100 gap survives a correctly posted +100 receipt.
            refused(s, payload, "unsubstantiated bank discrepancy").await?;
            continue;
        }
        let statement_amount = if bank > 0 { "3.00" } else { "3.50" };
        refused(
            s,
            fact(s, 1, statement_amount),
            "unsubstantiated bank discrepancy",
        )
        .await?;
        let wrong_day = s.fact(9, |f| {
            change_identity(f, aggregate);
            f["economicDate"] = json!("2026-04-15");
            f["money"]["amount"] = json!("1.00");
        });
        refused(s, wrong_day, "independent bank discrepancy").await?;
        let wrong_origin = s.fact(9, |f| {
            change_identity(f, aggregate);
            f["economicDate"] = json!(day);
            f["money"]["amount"] = json!("1.00");
            f["originalFactRef"] = json!(payment);
        });
        refused(s, wrong_origin, "independent bank discrepancy").await?;
        let set_gap = "UPDATE bnk_daily_balance SET variance_minor=?2,gl_closing_minor=closing_minor-?2 WHERE id=?1";
        for insufficient in [-variance, variance / 2] {
            let tx = s.engine.host.begin_immediate_write().await?;
            tx.conn()?
                .execute(set_gap, (balance.as_str(), insufficient))?;
            tx.commit()?;
            refused(s, payload.clone(), "unsubstantiated bank discrepancy").await?;
        }
        let tx = s.engine.host.begin_immediate_write().await?;
        tx.conn()?.execute(set_gap, (balance.as_str(), variance))?;
        tx.commit()?;
        let reference = source(&payload);
        s.denied_direction(&payload).await?;
        s.rollback(payload.clone()).await?;
        s.apply(payload, "POSTED").await?;
        s.apply(fact(s, 1, "1.00"), "DUPLICATE").await?;
        let pair = if variance > 0 {
            ("62.02", "76.19", "M.ADV_IN", "76.19", 100)
        } else {
            ("76.19", "62.01", "76.19", "M.AR", 100)
        };
        s.check(&reference, &[pair]).await?;
        refused(s, fact(s, 2, "1.00"), "already posted").await?;
        let tx = s.engine.host.begin_immediate_write().await?;
        let count:i64=tx.conn()?.query_row("SELECT COUNT(*) FROM fin_journal_entry j JOIN finbridge_inbox_fact f ON f.org_id=j.org_id AND f.posting_group_id=j.posting_group_id
            JOIN fin_journal_line c ON c.org_id=j.org_id AND c.entry_id=?3 JOIN fin_account_version a ON a.org_id=c.org_id AND a.id=c.account_version_id AND a.code='51'
            WHERE f.source_fact_ref=?1 AND j.idempotency_key=?2 || c.id",
            (&reference,format!("finbridge:discrepancy:{balance}:{id}:{entry}:"), &entry),|r|r.get(0))?;
        assert_eq!(count, 2);
    }
    Ok(())
}
