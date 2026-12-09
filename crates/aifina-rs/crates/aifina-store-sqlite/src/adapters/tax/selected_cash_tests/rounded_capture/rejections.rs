use super::*;

#[tokio::test]
async fn capture_requires_exact_owner_item_cash_and_signed_policy() -> TestResult {
    let _host = PACK_TEST.lock().await;
    let c = Capture::new().await?;
    let case = &c.case;
    let db = &case.db;
    let entry = statutory_entry(&c.cash);
    let sibling = statutory_entry(&case.vat);
    let other_item = PrefixedUlid::generate("oit")?;
    let reject = async |ctx: &TenantCtx, cap: RoundedAdvanceCapture<'_>, cutoff| -> TestResult {
        db.execute_batch("SAVEPOINT proof")?;
        assert!(
            ru_vat::register_rounded_advance(db, ctx, &cap, cutoff)
                .await
                .is_err()
        );
        db.execute_batch("ROLLBACK TO proof; RELEASE proof")?;
        for t in [
            "tax_event",
            "tax_ledger_entry",
            "tax_entry_tag",
            "ru_vat_invoice",
            "ru_vat_sales_book",
            "ru_vat_book_line_rate",
            "ru_vat_advance_ledger",
        ] {
            assert_eq!(c.count(t), 0, "{t}");
        }
        Ok(())
    };
    for ctx in [
        TenantCtx {
            tenant_id: TenantId::generate(),
            ..case.ctx.clone()
        },
        TenantCtx {
            org_id: OrgId::generate(),
            ..case.ctx.clone()
        },
        TenantCtx {
            active_role_id: "unprivileged".into(),
            ..case.ctx.clone()
        },
    ] {
        reject(&ctx, c.capture(&entry), case.now).await?;
    }
    reject(&case.ctx, c.capture(&entry), case.now - 1).await?;
    reject(&case.ctx, c.capture(&sibling), case.now).await?;
    let management = c.cash.identities.iter().find(|e| e.id != entry).unwrap();
    reject(&case.ctx, c.capture(&management.id), case.now).await?;
    reject(
        &case.ctx,
        RoundedAdvanceCapture {
            group: &case.vat.id,
            ..c.capture(&entry)
        },
        case.now,
    )
    .await?;
    reject(
        &case.ctx,
        RoundedAdvanceCapture {
            item: &other_item,
            ..c.capture(&entry)
        },
        case.now,
    )
    .await?;
    for fault in [
        "digest", "version", "pack", "snapshot", "rate", "rounding", "hint",
    ] {
        let mut receipt = c.receipt.clone();
        let pin = &mut receipt.vat_rule.pinned;
        match fault {
            "digest" => receipt.economic_digest = "bad".into(),
            "version" => pin.rule_version_id = PrefixedUlid::generate("tax")?,
            "pack" => pin.pack_sha256 = "b".repeat(64),
            "snapshot" => pin.rule_snapshot_hash = "a".repeat(64),
            "rate" => pin.rate = RationalRate::new(22, 100)?,
            "rounding" => pin.rounding = RoundingMode::Floor,
            _ => receipt.vat_rule.hint_codes.clear(),
        }
        reject(
            &case.ctx,
            RoundedAdvanceCapture {
                receipt: &receipt,
                ..c.capture(&entry)
            },
            case.now,
        )
        .await?;
    }
    db.execute_batch("SAVEPOINT ambiguous")?;
    item(case, "AR_ADVANCE", &c.doc, &entry, 1, 0, None)?;
    reject(&case.ctx, c.capture(&entry), case.now).await?;
    db.execute_batch("ROLLBACK TO ambiguous; RELEASE ambiguous")?;
    for assignment in [
        "vat_entry_id=source_entry_id",
        "vat_rate_den=100",
        "vat_rounding_mode='CEIL'",
        "vat_rate_code='0'",
        "source_document_id='doc_01J00000000000000000000422'",
        "book_code='MGMT'",
    ] {
        db.execute_batch("SAVEPOINT position")?;
        db.execute(
            &format!("UPDATE fin_open_item SET {assignment} WHERE id=?1"),
            [c.item.as_str()],
        )?;
        reject(&case.ctx, c.capture(&entry), case.now).await?;
        db.execute_batch("ROLLBACK TO position; RELEASE position")?;
    }

    // Ordinary public open has no authenticated fact even when its item and account are real.
    db.execute_batch("SAVEPOINT public_open")?;
    let request = json!({"filingUnitId":case.cash.filing_unit,"sourceDocId":c.doc,"buyerPartyId":BUYER_PARTY,
        "contractId":BUYER_CONTRACT,"openItemId":c.item,"invoiceKind":"ADVANCE_ASCHF","number":"ADV-1","kvoCode":"02"});
    assert!(
        ru_vat::command(
            db,
            &case.ctx,
            "ru.vat.advance.open",
            &request,
            "absent-proof",
            case.now
        )
        .is_err()
    );
    db.execute_batch("ROLLBACK TO public_open; RELEASE public_open")?;
    // Capture and books share the writer. Losing the final ledger row must undo the posted cash and item too.
    db.execute_batch("CREATE TEMP TRIGGER abort_lot BEFORE INSERT ON ru_vat_advance_ledger BEGIN SELECT RAISE(ABORT,'abort received lot'); END;")?;
    assert!(
        c.open()
            .await
            .unwrap_err()
            .to_string()
            .contains("abort received lot")
    );
    db.execute_batch("ROLLBACK; BEGIN IMMEDIATE")?;
    assert_eq!(c.count("fin_open_item"), 0);
    for t in [
        "tax_event",
        "ru_vat_invoice",
        "ru_vat_sales_book",
        "ru_vat_book_line_rate",
        "ru_vat_advance_ledger",
    ] {
        assert_eq!(c.count(t), 0, "{t}");
    }
    let cash_count: i64 = db.query_row(
        "SELECT COUNT(*) FROM fin_journal_entry WHERE org_id=?1 AND idempotency_key=?2",
        params![case.ctx.org_id.as_str(), c.fact.details().source_fact_ref],
        |r| r.get(0),
    )?;
    assert_eq!(cash_count, 0);
    Ok(())
}

#[tokio::test]
async fn sealed_capture_needs_cash_pair_reference_and_matched_taxable_rule() -> TestResult {
    let _host = PACK_TEST.lock().await;
    for (doc, debit, reference, seal) in [
        ("vat_advance_22", VAT_DR, true, true),
        ("vat_advance_22", CASH_VERSION, false, true),
        ("vat_advance_22", CASH_VERSION, true, false),
        ("EXEMPT_CAPTURE", CASH_VERSION, true, true),
        ("vat_shipment_0", CASH_VERSION, true, true),
    ] {
        let c = Capture::with_cash(doc, debit, reference, seal).await?;
        c.case.db.execute_batch("SAVEPOINT register")?;
        assert!(c.open().await.is_err(), "{doc}/{debit}/{reference}/{seal}");
        c.case
            .db
            .execute_batch("ROLLBACK TO register; RELEASE register")?;
        assert_eq!(c.count("ru_vat_invoice"), 0);
        assert_eq!(c.count("tax_event"), 0);
    }
    Ok(())
}

#[tokio::test]
async fn tax_movement_survives_rounding_in_one_currency_only() -> TestResult {
    let _host = PACK_TEST.lock().await;
    let case = Case::new(true, false).await?;
    let db = &case.db;
    for (gross, base, expected) in [(1_i64, 90_i64, (0, 16)), (90, 1, (16, 0))] {
        let doc = DocumentId::generate();
        db.execute("INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision)
          VALUES(?1,?2,1,'vat_advance_22',?1,1,?3,'POSTED','USD',?4,?5,'manual','{}',1,'operator',1)",
            params![doc.as_str(),case.ctx.org_id.as_str(),DATE,gross,expected.0])?;
        db.execute("INSERT INTO fin_fx_revaluation (id,org_id,book_code,reval_trigger,eval_date,source_id,account_version_id,rate_ref,rate_date,currency,functional_currency,
            foreign_amount_minor,prev_rate_nano,new_rate_nano,unit_scale,prev_bu_base_minor,new_bu_base_minor,delta_bu_minor,prev_nu_base_minor,new_nu_base_minor,delta_nu_base_minor,
            settled_nu_hist_minor,delta_nu_realized_minor,pack_sha256,rule_snapshot_hash,created_at_ms)
            SELECT ?1,org_id,book_code,reval_trigger,?2,?3,account_version_id,rate_ref,?2,'USD','RUB',?4,?6,?6,1,?5,?5,0,?5,?5,0,0,0,pack_sha256,rule_snapshot_hash,1000
            FROM fin_fx_revaluation WHERE id='fxr_01J0000000000000000000042G' AND org_id=?7",
            params![PrefixedUlid::generate("fxr")?.as_str(),DATE,doc.as_str(),gross,base,base*1_000_000_000/gross,case.ctx.org_id.as_str()])?;
        let event = aifina_tax::adapters::events::commit(
            &mut Transaction(db),
            &case.ctx,
            &aifina_tax::adapters::records::TaxContext {
                filing_unit_id: case.cash.filing_unit.clone(),
                source_doc_id: doc.clone(),
            },
            doc.as_str(),
            None,
            case.now,
        )
        .await?;
        let amounts=db.query_row("SELECT l.tax_amount_minor,l.reporting_tax_minor FROM tax_ledger_entry l
            JOIN tax_entry_tag t ON t.org_id=l.org_id AND t.ledger_entry_id=l.id WHERE l.event_id=?1",[event.aggregate_id.as_str()],|r|Ok((r.get(0)?,r.get(1)?)))?;
        assert_eq!(amounts, expected);
    }
    Ok(())
}
