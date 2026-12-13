use super::*;

async fn singleton(case: &Case, doc: &DocumentId) -> TestResult<String> {
    let payload = canonicalize_jcs_string(&json!({
        "filingUnitId":case.cash.filing_unit, "sourceDocId":doc,
    }))?;
    Ok(usn::command(
        &mut Transaction(&case.db),
        &CountryPackHost,
        &case.ctx,
        "tax.commit",
        &payload,
        doc.as_str(),
        case.now,
    )
    .await?)
}

#[tokio::test]
async fn legacy_singleton_retains_bank_date_threshold() -> TestResult {
    let _host = PACK_TEST.lock().await;
    let case = Case::new(true, false).await?;
    let opening = case.effects()?.3;
    let dated = opening + 6_000_000;
    // The April 2 document already has a seal. Book the subsequent receipt and refund first.
    for (number, date, kind, gross, vat, offset) in [
        ("APR3", "2026-04-03", "vat_advance_22", 122_i64, 22, 0),
        ("APR10", "2026-04-10", "cash_refund", -1, 0, 0),
        ("LATER-SEAL", "2026-04-11", "vat_advance_22", 122, 22, 1),
    ] {
        let doc = DocumentId::generate();
        case.db.execute("INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision)
            VALUES(?1,?2,1,?3,?4,1,?5,'POSTED','RUB',?6,?7,'manual','{}',1,'operator',1)",
            params![doc.as_str(), case.ctx.org_id.as_str(), kind, number, date, gross, vat])?;
        let accounts = if gross < 0 {
            [RECEIVABLE_VERSION, CASH_VERSION]
        } else {
            [CASH_VERSION, RECEIVABLE_VERSION]
        };
        let entry = JournalEntryId::generate();
        let posting =
            fixture(&case.ctx.org_id, &entry, &doc, date, accounts, gross.abs()).posting()?;
        post(&case.db, &case.ctx, posting, number, case.now + offset).await?;
        if offset == 0 {
            singleton(&case, &doc).await?;
        }
    }
    let before = case.effects()?;
    assert_eq!(
        (before.0, before.1, before.2, before.3),
        (2, 2, 2, dated + 99)
    );
    case.db.execute_batch("SAVEPOINT selected")?;
    case.book(&case.ctx, &case.cash).await?;
    assert_eq!(case.effects()?.3, dated + 99);
    case.db
        .execute_batch("ROLLBACK TO selected; RELEASE selected")?;
    assert_eq!(case.effects()?, before);

    let raw = singleton(&case, &case.cash.document).await?;
    let (id, ytd): (String, i64) = case.db.query_row(
        "SELECT tax_event_id,ytd_income_minor FROM ru_usn_kudir_entry WHERE source_entry_id=?1",
        [case.cash.entry.as_str()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_eq!(
        raw,
        canonicalize_jcs_string(&json!({"aggregateId":id,"amendment":false}))?
    );
    assert_eq!(ytd, dated);
    let booked = case.effects()?;
    assert_eq!(booked, (3, 3, 3, dated, "BELOW".into(), None));
    assert_eq!(
        singleton(&case, &case.cash.document).await?,
        canonicalize_jcs_string(&json!({"aggregateId":id}))?
    );
    assert_eq!(case.effects()?, booked);
    Ok(())
}

#[tokio::test]
async fn net_history_precedes_money_conversion_of_oversized_turnover() -> TestResult {
    let _host = PACK_TEST.lock().await;
    let case = Case::new(false, false).await?;
    let doc = DocumentId::generate();
    case.db.execute("INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision)
        VALUES(?1,?2,1,'vat_advance_22','APR1',1,'2026-04-01','POSTED','RUB',122,22,'manual','{}',1,'operator',1)",
        params![doc.as_str(), case.ctx.org_id.as_str()])?;
    let entry = JournalEntryId::generate();
    let posting = fixture(
        &case.ctx.org_id,
        &entry,
        &doc,
        "2026-04-01",
        [CASH_VERSION, RECEIVABLE_VERSION],
        122,
    )
    .posting()?;
    post(&case.db, &case.ctx, posting, "APR1", case.now).await?;
    singleton(&case, &doc).await?;
    case.book(&case.ctx, &case.cash).await?;
    let gross: i64 = case.db.query_row(
        "SELECT SUM(reporting_basis_minor) FROM tax_event WHERE filing_unit_id=?1",
        [case.cash.filing_unit.as_str()],
        |row| row.get(0),
    )?;
    assert_eq!(gross, 1_000_000_000_000_121);
    for (date, minor, count, status) in [
        ("2026-04-01", "28400020100", 1, "BELOW"),
        ("2026-04-02", "819700531167640", 2, "BREACHED"),
    ] {
        let filters = canonicalize_jcs_string(&json!({"asOfDate":date}))?;
        let raw = usn::query(
            &mut Transaction(&case.db),
            &case.ctx,
            "tax.evaluate_thresholds",
            &filters,
            case.now,
        )
        .await?;
        let rows: Vec<Value> = serde_json::from_str(&raw)?;
        let [row] = rows.as_slice() else {
            return Err("expected one threshold".into());
        };
        assert_eq!(row["gross"], json!({"minor":minor,"currency":"RUB"}));
        assert_eq!(row["txCount"], count);
        assert_eq!(row["status"], status);
        // Losing eligibility takes effect from the first of the same month.
        assert_eq!(row["vatMode"], "OSNO");
    }
    Ok(())
}
