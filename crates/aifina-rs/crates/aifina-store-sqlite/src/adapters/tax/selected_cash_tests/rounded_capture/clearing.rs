use super::*;

struct Leg<'a> {
    item: &'a PrefixedUlid,
    role: &'a str,
    gross: i64,
    vat: i64,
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
    let legs = [
        Leg {
            item: &c.item,
            role: CREDIT,
            gross: -1,
            vat: 0,
        },
        Leg {
            item: &debt,
            role: DEBIT,
            gross: -1,
            vat: 0,
        },
    ];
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

#[tokio::test]
async fn mixed_settlement_claims_only_positive_deduction() -> TestResult {
    let _host = PACK_TEST.lock().await;
    let c = Capture::new().await?;
    let case = &c.case;
    let zero = c.open().await?;
    let doc = document(case, "vat_advance_22", "ADV-122", 122, 22)?;
    let cash = journal(
        case,
        &doc,
        [CASH_VERSION, RECEIVABLE_VERSION],
        122,
        "positive-cash",
    )
    .await?;
    let vat = statutory_entry(&journal(case, &doc, [VAT_DR, VAT_CR], 22, "positive-vat").await?);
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
        "openItemId":positive,"invoiceKind":"ADVANCE_ASCHF","number":"ADV-122","kvoCode":"02"});
    let reg = vat_cmd(case, "ru.vat.advance.open", &open, "positive")?;
    assert_eq!(reg["sourceEntryId"], json!(vat));
    let invoice = TaxId::parse(reg["invoiceId"].as_str().unwrap())?;
    // The exempt shipment has a real gross obligation, and the positive advance has its own sealed deduction.
    let ship = document(case, "EXEMPT_SALE", "S-MIX", 123, 0)?;
    let obligation =
        statutory_entry(&journal(case, &ship, [AR, REVENUE], 123, "mixed-sale").await?);
    let debt = item(case, "AR_INVOICE", &ship, &obligation, 123, 0, None)?;
    let gl = statutory_entry(
        &journal(case, &ship, [RECEIVABLE_VERSION, AR], 123, "mixed-clearing").await?,
    );
    let ded =
        statutory_entry(&journal(case, &ship, [VAT_CR, VAT_DR], 22, "mixed-deduction").await?);
    let legs = [
        Leg {
            item: &debt,
            role: DEBIT,
            gross: -123,
            vat: 0,
        },
        Leg {
            item: &c.item,
            role: CREDIT,
            gross: -1,
            vat: 0,
        },
        Leg {
            item: &positive,
            role: CREDIT,
            gross: -122,
            vat: -22,
        },
    ];
    case.db.execute_batch("SAVEPOINT mixed")?;
    let partial = batch(case, &gl, Some(&ded), &legs)?;
    let body = shipment(case, &ship, vec![allocation(&zero.invoice_id, 0, &partial)]);
    assert!(
        vat_cmd(case, CLEAR, &body, "omitted-positive")
            .unwrap_err()
            .detail
            .contains("incomplete shipment settlement")
    );
    case.db.execute_batch("ROLLBACK TO mixed")?;
    let apply = || -> TestResult<Value> {
        let id = batch(case, &gl, Some(&ded), &legs)?;
        Ok(vat_cmd(
            case,
            CLEAR,
            &shipment(
                case,
                &ship,
                vec![
                    allocation(&zero.invoice_id, 0, &id),
                    allocation(&invoice, 22, &id),
                ],
            ),
            "mixed",
        )?)
    };
    case.db.execute_batch("CREATE TEMP TRIGGER fail_rate BEFORE INSERT ON ru_vat_book_line_rate WHEN NEW.book_kind='PURCHASE' BEGIN SELECT RAISE(ABORT,'last mixed rate'); END;")?;
    assert!(apply().unwrap_err().to_string().contains("last mixed rate"));
    case.db.execute_batch("ROLLBACK TO mixed")?;
    assert_eq!(c.balances()?, (1, 0));
    assert_eq!(c.count("ru_vat_advance_clear"), 0);
    assert_eq!(c.count("ru_vat_purchase_book"), 0);
    let res = apply()?;
    assert_eq!(res["purchaseBookRowIds"], json!([res["purchaseBookRowId"]]));
    assert_eq!(res["advanceDeductedVat"]["minor"], "22");
    let links: String = case.db.query_row(
        "SELECT line_5_payment_docs_jcs FROM ru_vat_invoice WHERE id=?1",
        [res["shipmentInvoiceId"].as_str().unwrap()],
        |r| r.get(0),
    )?;
    let links: Vec<Value> = serde_json::from_str(&links)?;
    assert_eq!(links.len(), 2);
    assert!(
        links
            .iter()
            .any(|link| link["documentId"] == json!(c.doc) && link["number"] == "ADV-1")
    );
    assert!(
        links
            .iter()
            .any(|link| link["documentId"] == json!(doc) && link["number"] == "ADV-122")
    );
    assert_eq!(
        res["col11aAdvanceSfLine5b"],
        "ADV-1 от 2026-04-02; ADV-122 от 2026-04-02"
    );
    assert_eq!(c.count("ru_vat_purchase_book"), 1);
    assert_eq!(c.count("ru_vat_advance_clear"), 1);
    let ids:i64=case.db.query_row("SELECT COUNT(*) FROM ru_vat_purchase_book p
        JOIN ru_vat_advance_clear c ON c.org_id=p.org_id AND c.purchase_book_id=p.id
        JOIN fin_settlement_leg l ON l.org_id=c.org_id AND l.id=c.id AND l.open_item_id=?1
        JOIN ru_vat_book_line_rate r ON r.org_id=p.org_id AND r.purchase_book_id=p.id
        WHERE p.id=?2 AND p.vat_invoice_id=?3 AND p.source_entry_id=?4 AND p.kvo_code='22'
        AND r.base_minor=100 AND r.vat_minor=22 AND r.vat_rate_code='22/122' AND p.col_7a_shipment_sf_ref=?5",
        params![positive.as_str(),res["purchaseBookRowId"].as_str(),invoice.as_str(),ded.as_str(),res["col7aShipmentSfRef"].as_str()],|r|r.get(0))?;
    assert_eq!(ids, 1);
    assert_eq!(c.balances()?, (0, 0));
    Ok(())
}
