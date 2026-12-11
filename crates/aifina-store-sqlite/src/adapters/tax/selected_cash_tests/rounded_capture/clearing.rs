use super::*;

struct Leg<'a> {
    item: &'a PrefixedUlid,
    role: &'a str,
    gross: i64,
    vat: i64,
}

fn credit(item: &PrefixedUlid, gross: i64, vat: i64) -> Leg<'_> {
    Leg {
        item,
        role: CREDIT,
        gross: -gross,
        vat: -vat,
    }
}

fn obligation(item: &PrefixedUlid, gross: i64) -> Leg<'_> {
    Leg {
        item,
        role: DEBIT,
        gross: -gross,
        vat: 0,
    }
}

fn batch(
    case: &Case,
    clearing: &JournalEntryId,
    vat: Option<&JournalEntryId>,
    legs: &[Leg<'_>],
) -> TestResult<PrefixedUlid> {
    let id = PrefixedUlid::generate("sbt")?;
    case.db.execute("INSERT INTO fin_settlement_batch(id,org_id,book_code,batch_kind,allocation_mode,expected_legs,clearing_entry_id,vat_deduction_entry_id,created_at)
        VALUES(?1,?2,'RSBU','CLEARING','clearing_entry',?3,?4,?5,?6)",params![id.as_str(),case.ctx.org_id.as_str(),i64::try_from(legs.len())?,
            clearing.as_str(),vat.map(JournalEntryId::as_str),case.now])?;
    for (n, l) in legs.iter().enumerate() {
        case.db.execute("INSERT INTO fin_settlement_leg(id,org_id,batch_id,leg_no,open_item_id,leg_role,delta_amount_minor,delta_bu_base_minor,delta_nu_base_minor,delta_vat_minor,created_at)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?7,?7,?8,?9)",params![PrefixedUlid::generate("stl")?.as_str(),case.ctx.org_id.as_str(),id.as_str(),i64::try_from(n+1)?,l.item.as_str(),
                l.role,l.gross,l.vat,case.now])?;
    }
    Ok(id)
}

fn vat_cmd(case: &Case, operation: &str, body: &Value, key: &str) -> Result<Value, ProblemDetails> {
    let ctx = TenantCtx {
        correlation_id: CommandReceiptId::generate(),
        ..case.ctx.clone()
    };
    let raw = ru_vat::command(&case.db, &ctx, operation, body, key, case.now)?.unwrap();
    Ok(serde_json::from_str(&raw).unwrap())
}
fn allocation(id: &TaxId, vat: i64, batch: &PrefixedUlid) -> Value {
    json!({"advanceInvoiceId":id,"clearVat":{"currency":"RUB","minor":vat.to_string()},"settlementBatchId":batch})
}
fn shipment(case: &Case, doc: &DocumentId, items: Vec<Value>) -> Value {
    json!({"filingUnitId":case.cash.filing_unit,"sourceDocId":doc,"buyerPartyId":BUYER_PARTY,"contractId":BUYER_CONTRACT,
        "shipmentSfNo":"SF-SHIP","salesKvo":"01","advanceDeductionKvo":"22","clearedAdvances":items})
}
const CLEAR: &str = "ru.vat.advance.clear";
const CREDIT: &str = "CREDIT_SETTLEMENT";
const DEBIT: &str = "DEBIT_OBLIGATION";

#[tokio::test]
async fn gross_only_settlement_links_and_unallocation() -> TestResult {
    let _host = PACK_TEST.lock().await;
    let c = Capture::new().await?;
    let registered = c.open().await?;
    let case = &c.case;
    let doc = document(case, "vat_shipment_22", "SHIP-1", 1, 0)?;
    let source = statutory_entry(&journal(case, &doc, [AR, REVENUE], 1, "ship").await?);
    let debt = item(case, "AR_INVOICE", &doc, &source, 1, 0, None)?;
    let gl = statutory_entry(&journal(case, &doc, [RECEIVABLE_VERSION, AR], 1, "allocate").await?);
    let legs = [credit(&c.item, 1, 0), obligation(&debt, 1)];
    case.db.execute_batch("SAVEPOINT application")?;
    let bad = batch(case, &gl, Some(&gl), &legs)?;
    let body = shipment(
        case,
        &doc,
        vec![allocation(&registered.invoice_id, 0, &bad)],
    );
    assert!(vat_cmd(case, CLEAR, &body, "fake-vat").is_err());
    case.db.execute_batch("ROLLBACK TO application")?;
    assert_eq!(c.balances()?, (1, 0));
    for kvo in ["22", "02"] {
        let invalid = batch(case, &gl, None, &legs)?;
        let mut body = shipment(
            case,
            &doc,
            vec![allocation(&registered.invoice_id, 0, &invalid)],
        );
        body["salesKvo"] = json!(kvo);
        let err = vat_cmd(case, CLEAR, &body, "wrong-sales-kvo").unwrap_err();
        assert!(
            err.detail.contains("shipment requires sales KVO 01"),
            "{err}"
        );
        case.db.execute_batch("ROLLBACK TO application")?;
        assert_eq!(c.balances()?, (1, 0));
        assert_eq!(c.count("fin_settlement_batch"), 0);
        assert_eq!(c.count("ru_vat_sales_book"), 1);
    }
    let interrupted = batch(case, &gl, None, &legs)?;
    let body = shipment(
        case,
        &doc,
        vec![allocation(&registered.invoice_id, 0, &interrupted)],
    );
    case.db.execute_batch(
        "CREATE TEMP TRIGGER fail_rate BEFORE INSERT ON ru_vat_book_line_rate
        WHEN NEW.book_kind='SALES' BEGIN SELECT RAISE(ABORT,'last shipment rate'); END;",
    )?;
    assert!(
        vat_cmd(case, CLEAR, &body, "interrupted")
            .unwrap_err()
            .detail
            .contains("last shipment rate")
    );
    case.db.execute_batch("ROLLBACK TO application")?;
    assert_eq!(c.balances()?, (1, 0));
    assert_eq!(c.count("fin_settlement_batch"), 0);
    for table in [
        "tax_event",
        "ru_vat_invoice",
        "ru_vat_sales_book",
        "ru_vat_book_line_rate",
    ] {
        assert_eq!(c.count(table), 1, "{table}");
    }
    let applied = batch(case, &gl, None, &legs)?;
    let body = shipment(
        case,
        &doc,
        vec![allocation(&registered.invoice_id, 0, &applied)],
    );
    let groups = c.count("fin_posting_group");
    for (name, alter) in [
        (
            "shipment",
            (|v: &mut Value| v["sourceDocId"] = json!(fixtures::DOC_SHP_2026)) as fn(&mut Value),
        ),
        ("invoice", |v| {
            v["clearedAdvances"][0]["advanceInvoiceId"] = json!(TaxId::generate())
        }),
        ("contract", |v| {
            v["contractId"] = json!(PrefixedUlid::generate("cnt").unwrap())
        }),
        ("batch", |v| {
            v["clearedAdvances"][0]["settlementBatchId"] =
                json!(PrefixedUlid::generate("stb").unwrap())
        }),
        ("duplicate", |v| {
            let a = v["clearedAdvances"][0].clone();
            v["clearedAdvances"].as_array_mut().unwrap().push(a);
        }),
    ] {
        case.db.execute_batch("SAVEPOINT mismatch")?;
        let mut bad = body.clone();
        alter(&mut bad);
        assert!(vat_cmd(case, CLEAR, &bad, name).is_err(), "{name}");
        case.db
            .execute_batch("ROLLBACK TO mismatch; RELEASE mismatch")?;
    }
    let result = vat_cmd(case, CLEAR, &body, "ship-clear")?;
    assert_eq!(result["sourceEntryId"], json!(source));
    assert_eq!(result["purchaseBookRowId"], Value::Null);
    assert_eq!(result["purchaseBookRowIds"], json!([]));
    assert_eq!(result["col7aShipmentSfRef"], Value::Null);
    assert_eq!(result["col11aAdvanceSfLine5b"], "ADV-1 от 2026-04-02");
    assert_eq!(result["advanceDeductedVat"]["minor"], "0");
    assert_eq!(c.count("fin_posting_group"), groups);
    assert_eq!(c.balances()?, (0, 0));
    for table in [
        "tax_ledger_entry",
        "tax_entry_tag",
        "ru_vat_purchase_book",
        "ru_vat_advance_clear",
        "ru_vat_deduction_cap",
    ] {
        assert_eq!(c.count(table), 0, "{table}");
    }
    let (line5, line5a): (String, String) = case.db.query_row(
        "SELECT line_5_payment_docs_jcs,line_5a_shipping_docs_jcs FROM ru_vat_invoice WHERE id=?1",
        [result["shipmentInvoiceId"].as_str().unwrap()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let payment = &serde_json::from_str::<Value>(&line5)?[0];
    assert_eq!(payment["documentId"], json!(c.doc));
    assert_eq!(payment["sourceFactRef"], c.fact.details().source_fact_ref);
    assert_eq!(payment["settlementBatchId"], json!(applied));
    assert_eq!(payment["gross"], json!({"minor":"1","currency":"RUB"}));
    assert_eq!(
        serde_json::from_str::<Value>(&line5a)?[0]["number"],
        "SHIP-1"
    );
    let mut again = body.clone();
    again["allocationKey"] = json!("another");
    again["shipmentSfNo"] = json!("OTHER");
    case.db.execute_batch("SAVEPOINT duplicate")?;
    assert!(
        vat_cmd(case, CLEAR, &again, "retry")
            .unwrap_err()
            .detail
            .contains("already consumed")
    );
    case.db
        .execute_batch("ROLLBACK TO duplicate; RELEASE duplicate")?;
    let undo = json!({"batchId":applied,"occurredOn":DATE,"reason":"reverse gross settlement"});
    let reverse = || {
        crate::adapters::settlement::dispatch(
            &case.db,
            &TenantCtx {
                correlation_id: CommandReceiptId::generate(),
                ..case.ctx.clone()
            },
            "settlement.batch.unallocate",
            &undo,
            "undo-gross",
            case.now,
        )
    };
    assert!(reverse()?.is_some());
    assert_eq!(reverse().unwrap_err().status, 409);
    let inverse: i64 = case.db.query_row("SELECT COUNT(*) FROM fin_settlement_batch b JOIN fin_journal_entry j
        ON j.org_id=b.org_id AND j.id=b.clearing_entry_id JOIN fin_entry_seal seal ON seal.org_id=j.org_id AND seal.entry_id=j.id
        WHERE b.reversal_of_batch_id=?1 AND j.reversal_of_id=?2 AND j.is_red_storno AND b.vat_deduction_entry_id IS NULL",
        params![applied.as_str(), gl.as_str()], |r|r.get(0))?;
    assert_eq!(inverse, 1);
    assert_eq!(c.balances()?, (1, 0));
    assert_eq!(c.open().await?, registered);
    assert!(vat_cmd(case, CLEAR, &again, "reversed").is_err());
    Ok(())
}

async fn positive_advance(
    case: &Case,
    number: &str,
) -> TestResult<(DocumentId, PrefixedUlid, TaxId)> {
    let doc = document(case, "vat_advance_22", number, 122, 22)?;
    let cash = journal(
        case,
        &doc,
        [CASH_VERSION, RECEIVABLE_VERSION],
        122,
        &format!("{number}-cash"),
    )
    .await?;
    let vat = statutory_entry(
        &journal(case, &doc, [VAT_DR, VAT_CR], 22, &format!("{number}-vat")).await?,
    );
    let positive = item(
        case,
        "AR_ADVANCE",
        &doc,
        &statutory_entry(&cash),
        122,
        22,
        Some(&vat),
    )?;
    let open = json!({"filingUnitId":case.cash.filing_unit,"sourceDocId":doc,"buyerPartyId":BUYER_PARTY,"contractId":BUYER_CONTRACT,
        "openItemId":positive,"invoiceKind":"ADVANCE_ASCHF","number":number,"kvoCode":"02"});
    let reg = vat_cmd(case, "ru.vat.advance.open", &open, number)?;
    assert_eq!(reg["sourceEntryId"], json!(vat));
    let invoice = TaxId::parse(reg["invoiceId"].as_str().unwrap())?;
    Ok((doc, positive, invoice))
}

#[tokio::test]
async fn mixed_settlement_claims_only_positive_deductions() -> TestResult {
    let _host = PACK_TEST.lock().await;
    for numbers in [&["ADV-A"][..], &["ADV-A", "ADV-B"]] {
        mixed_settlement(numbers).await?;
    }
    Ok(())
}

async fn clearing_shipment(
    case: &Case,
    gross: i64,
) -> TestResult<(DocumentId, PrefixedUlid, JournalEntryId)> {
    let ship = document(case, "EXEMPT_SALE", "S-MIX", gross, 0)?;
    let obligation =
        statutory_entry(&journal(case, &ship, [AR, REVENUE], gross, "mixed-sale").await?);
    let debt = item(case, "AR_INVOICE", &ship, &obligation, gross, 0, None)?;
    let gl = statutory_entry(
        &journal(
            case,
            &ship,
            [RECEIVABLE_VERSION, AR],
            gross,
            "mixed-clearing",
        )
        .await?,
    );
    Ok((ship, debt, gl))
}

async fn mixed_settlement(numbers: &[&str]) -> TestResult {
    let c = Capture::new().await?;
    let case = &c.case;
    let zero = c.open().await?;
    let (_, partial, _) = positive_advance(case, "ADV-PARTIAL").await?;
    let mut advances = Vec::new();
    for number in numbers {
        advances.push(positive_advance(case, number).await?);
    }
    let count = i64::try_from(numbers.len())?;
    let gross = 1 + 1 + 122 * count;
    let (ship, debt, gl) = clearing_shipment(case, gross).await?;
    let mut group = journal_group(case, &ship, [VAT_CR, VAT_DR], 22)?;
    if let [first, second] = advances.as_slice() {
        for book in &mut group.entries {
            book.lines.extend_from_within(..);
            if book.book_code == BookScope::Rsbu {
                book.lines[1].leg.hot_slots.open_item_id = Some(first.1.clone());
                book.lines[3].leg.hot_slots.open_item_id = Some(second.1.clone());
            }
            let mut pair = book.pairs[0].clone();
            pair.debit_line_no = 3;
            pair.credit_line_no = 4;
            book.pairs.push(pair);
        }
    }
    let ded =
        statutory_entry(&post(&case.db, &case.ctx, group, "mixed-deduction", case.now).await?);
    let mut legs = vec![
        obligation(&debt, gross),
        credit(&c.item, 1, 0),
        credit(&partial, 1, 0),
    ];
    legs.extend(advances.iter().map(|(_, item, _)| credit(item, 122, 22)));
    let items = |id: &PrefixedUlid| {
        let mut items = vec![allocation(&zero.invoice_id, 0, id)];
        items.extend(
            advances
                .iter()
                .map(|(_, _, invoice)| allocation(invoice, 22, id)),
        );
        items
    };
    case.db.execute_batch("SAVEPOINT mixed")?;
    for omitted in 0..=advances.len() {
        let id = batch(case, &gl, Some(&ded), &legs)?;
        let mut partial = items(&id);
        partial.remove(omitted);
        let err = vat_cmd(case, CLEAR, &shipment(case, &ship, partial), "incomplete").unwrap_err();
        assert!(
            err.detail.contains("incomplete shipment settlement"),
            "{err}"
        );
        case.db.execute_batch("ROLLBACK TO mixed")?;
        assert_eq!(c.balances()?, (1, 0));
        assert_eq!(c.count("ru_vat_purchase_book"), 0);
    }

    let max_key = "x".repeat(128);
    let apply = || -> TestResult<(Value, Value)> {
        let id = batch(case, &gl, Some(&ded), &legs)?;
        let mut body = shipment(case, &ship, items(&id));
        body["allocationKey"] = json!(max_key);
        Ok((vat_cmd(case, CLEAR, &body, &max_key)?, body))
    };
    case.db.execute_batch("CREATE TEMP TRIGGER fail_rate BEFORE INSERT ON ru_vat_book_line_rate WHEN NEW.book_kind='PURCHASE' BEGIN SELECT RAISE(ABORT,'last mixed rate'); END;")?;
    assert!(apply().unwrap_err().to_string().contains("last mixed rate"));
    case.db.execute_batch("ROLLBACK TO mixed")?;
    assert_eq!(c.balances()?, (1, 0));
    assert_eq!(c.count("fin_settlement_batch"), 0);
    assert_eq!(c.count("ru_vat_advance_clear"), 0);
    assert_eq!(c.count("ru_vat_purchase_book"), 0);

    let (res, mut body) = apply()?;
    let purchases = res["purchaseBookRowIds"].as_array().unwrap();
    assert_eq!(purchases.len(), advances.len());
    assert_eq!(res["purchaseBookRowId"], purchases[0]);
    assert_eq!(res["advanceDeductedVat"]["minor"], (22 * count).to_string());
    let links: String = case.db.query_row(
        "SELECT line_5_payment_docs_jcs FROM ru_vat_invoice WHERE id=?1",
        [res["shipmentInvoiceId"].as_str().unwrap()],
        |r| r.get(0),
    )?;
    let links: Vec<Value> = serde_json::from_str(&links)?;
    assert_eq!(links.len(), 1 + advances.len());
    assert!(
        links
            .iter()
            .any(|link| link["documentId"] == json!(c.doc) && link["number"] == "ADV-1")
    );
    let mut references = vec!["ADV-1 от 2026-04-02".to_owned()];
    for (((doc, item, invoice), number), purchase) in advances.iter().zip(numbers).zip(purchases) {
        references.push(format!("{number} от 2026-04-02"));
        assert!(
            links
                .iter()
                .any(|link| link["documentId"] == json!(doc) && link["number"] == **number)
        );
        assert_deduction(case, item, invoice, &ded, purchase, &res)?;
    }
    assert_eq!(res["col11aAdvanceSfLine5b"], references.join("; "));
    case.db.execute_batch("SAVEPOINT replay")?;
    body["allocationKey"] = json!("y".repeat(128));
    let err = vat_cmd(case, CLEAR, &body, &"z".repeat(128)).unwrap_err();
    assert!(err.detail.contains("already consumed"), "{err}");
    case.db.execute_batch("ROLLBACK TO replay")?;
    assert_eq!(c.count("ru_vat_purchase_book"), count);
    assert_eq!(c.count("ru_vat_advance_clear"), count);
    assert_eq!(c.balances()?, (0, 0));
    Ok(())
}

fn assert_deduction(
    case: &Case,
    item: &PrefixedUlid,
    invoice: &TaxId,
    ded: &JournalEntryId,
    purchase: &Value,
    res: &Value,
) -> TestResult {
    assert_eq!(res["col7aShipmentSfRef"], "SF-SHIP от 2026-04-02");
    let matches: i64 = case.db.query_row(
        "SELECT COUNT(*) FROM ru_vat_purchase_book p
            JOIN ru_vat_advance_clear c ON c.org_id=p.org_id AND c.purchase_book_id=p.id
            JOIN fin_settlement_leg l ON l.org_id=c.org_id AND l.id=c.id AND l.open_item_id=?1 AND p.allocation_key=l.id
            JOIN ru_vat_book_line_rate r ON r.org_id=p.org_id AND r.purchase_book_id=p.id
            WHERE p.id=?2 AND p.vat_invoice_id=?3 AND p.source_entry_id=?4 AND p.kvo_code='22'
            AND p.purchase_gross_minor=122 AND p.deductible_vat_minor=22 AND r.base_minor=100 AND r.vat_minor=22
            AND r.vat_rate_code='22/122' AND p.col_7a_shipment_sf_ref='SF-SHIP от 2026-04-02'",
        params![item.as_str(), purchase.as_str(), invoice.as_str(), ded.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(matches, 1);
    Ok(())
}

#[tokio::test]
async fn positive_advance_with_zero_vat_tranche_preserves_other_deduction() -> TestResult {
    let _host = PACK_TEST.lock().await;
    let c = Capture::new().await?;
    let case = &c.case;
    let (_, full, invoice) = positive_advance(case, "ADV-FULL").await?;
    let (_, partial, partial_invoice) = positive_advance(case, "ADV-PARTIAL").await?;
    let (ship, debt, gl) = clearing_shipment(case, 123).await?;
    let ded = statutory_entry(&journal(case, &ship, [VAT_CR, VAT_DR], 22, "deduction").await?);
    let legs = [
        obligation(&debt, 123),
        credit(&full, 122, 22),
        credit(&partial, 1, 0),
    ];
    let id = batch(case, &gl, Some(&ded), &legs)?;
    let actual = allocation(&invoice, 22, &id);
    let extra = shipment(
        case,
        &ship,
        vec![actual.clone(), allocation(&partial_invoice, 0, &id)],
    );
    case.db.execute_batch("SAVEPOINT extra")?;
    let err = vat_cmd(case, CLEAR, &extra, "claim-tranche").unwrap_err();
    assert!(
        err.detail
            .contains("expected original rounded-zero advance"),
        "{err}"
    );
    case.db.execute_batch("ROLLBACK TO extra; RELEASE extra")?;

    let body = shipment(case, &ship, vec![actual]);
    let res = vat_cmd(case, CLEAR, &body, "positive-clear")?;
    assert_eq!(res["purchaseBookRowIds"], json!([res["purchaseBookRowId"]]));
    assert_deduction(case, &full, &invoice, &ded, &res["purchaseBookRowId"], &res)?;
    assert_eq!(c.count("ru_vat_purchase_book"), 1);
    assert_eq!(c.count("ru_vat_advance_clear"), 1);
    assert_eq!(res["advanceDeductedVat"]["minor"], "22");
    let balance: (i64, i64) = case.db.query_row(
        "SELECT open_amount_minor,open_vat_minor FROM fin_open_item WHERE org_id=?1 AND id=?2",
        params![case.ctx.org_id.as_str(), partial.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(balance, (121, 22));
    Ok(())
}
