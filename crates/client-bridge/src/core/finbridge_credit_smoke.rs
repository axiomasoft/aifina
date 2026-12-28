use super::*;
use aifina_core::{DocumentId, PrefixedUlid};
use aifina_store_sqlite::{
    adapters::finbridge::service::RECOGNIZE, standalone_db_opener::LocalImmediateTx,
};
use aifina_testkit::vat_scenario::fixtures::*;
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn residual(tx: &LocalImmediateTx, invoice: &str) -> TestResult<(i64, i64)> {
    Ok(tx.conn()?.query_row("SELECT gross_minor,vat_minor FROM finbridge_balance WHERE source_fact_ref=?1 AND balance_kind='INVOICE'",[invoice],|r|r.try_into())?)
}
fn counts(tx: &LocalImmediateTx) -> TestResult<Vec<i64>> {
    let mut stmt=tx.conn()?.prepare("SELECT COUNT(*) FROM fin_posting_group UNION ALL SELECT COUNT(*) FROM ru_vat_invoice UNION ALL SELECT COUNT(*) FROM ru_vat_purchase_book UNION ALL SELECT COUNT(*) FROM fin_open_item UNION ALL SELECT COUNT(*) FROM finbridge_inbox_fact UNION ALL SELECT COUNT(*) FROM finbridge_posting_provenance UNION ALL SELECT COUNT(*) FROM finbridge_schedule_adjustment UNION ALL SELECT effect_version FROM finbridge_stream UNION ALL SELECT processed_cursor FROM finbridge_stream")?;
    Ok(stmt
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?)
}

#[tokio::test]
async fn signed_credits_reduce_pending_recognition_and_reverse_sealed_revenue() -> TestResult {
    for (prior, adjusted) in [(0, false), (1, false), (1, true), (3, false)] {
        exercise(Some(prior), false, adjusted, false).await?;
    }
    Ok(())
}
#[tokio::test]
async fn signed_historical_credits_roll_into_open_quarter() -> TestResult {
    exercise(None, true, false, false).await?;
    exercise(Some(1), true, false, false).await
}

#[tokio::test]
async fn immediate_shipment_credits_reverse_original_pairs() -> TestResult {
    exercise(None, false, false, false).await
}

#[tokio::test]
async fn later_credit_retains_signed_2025_shipment_rate() -> TestResult {
    exercise(None, false, false, true).await
}

async fn exercise(
    recognized_dates: Option<usize>,
    closed: bool,
    adjusted: bool,
    archival: bool,
) -> TestResult {
    let deferred = recognized_dates.is_some();
    let prior = recognized_dates.unwrap_or(0);
    let (_dir, _, _, org, init) = initialize().await?;
    let engine = &init.core.engine;
    let bus = engine.command_bus.as_ref();
    let mut ctx = engine.local_tenant_context(CommandReceiptId::generate())?;
    let signed_at = jiff::Timestamp::now().as_second();
    let mut release = build_ru_vat_release(signed_at)?;
    if closed {
        release::configure(&mut release, "HALF_EVEN", 1)?;
    }
    let tx = engine.host.begin_immediate_write().await?;
    tx.conn()?.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",[org.as_str(),ctx.tenant_id.as_str()])?;
    tx.conn()?
        .execute_batch(&seed_ru_vat_sql(&org, &release, false)?)?;
    tx.commit()?;
    configure(bus, &ctx).await?;
    let owner = async |key: &'static str, id: &str, payload: Value| -> TestResult {
        crate::api::dispatch_command(
            &init.core,
            super::super::journal_host::envelope(
                &org,
                aifina_testkit::document_scenario::Call::new(key, id, payload),
            )?,
        )
        .await?;
        Ok(())
    };
    owner("tax.install_pack", "pack", release.request).await?;
    let (quarter, start, end, ship_day, ship_type, hint) = if archival {
        (
            "2025-Q4",
            "2025-10-01",
            "2025-12-31",
            "2025-12-15",
            "vat_shipment_20",
            "VAT_20_ARCHIVE_2025",
        )
    } else {
        (
            "2026-Q2",
            "2026-04-01",
            "2026-06-30",
            "2026-04-05",
            "vat_shipment_22",
            "VAT_22",
        )
    };
    owner("tax.provision_filing_unit","unit",json!({"packCode":"pack.ru.vat.2026","preset":"ru_osno_vat_22","period":quarter,"start":start,"end":end})).await?;
    let tx = engine.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let credit_date = if prior == 3 {
        "2026-06-30"
    } else if prior == 1 {
        "2026-05-01"
    } else {
        "2026-04-06"
    };
    let second_date = if adjusted { "2026-06-30" } else { credit_date };
    let first_vat = i64::from(!closed);
    let mut links = vec![
        (
            "counterparty",
            "party_01963a80_7c10_7000_8000_001122334455",
            BUYER_PARTY.to_owned(),
        ),
        (
            "contract",
            "contract_saas_2026_0042",
            BUYER_CONTRACT.to_owned(),
        ),
    ];
    let mut documents = vec![
        (ship_type, "SHIP", "9007199254741299", ship_day, 3, 1),
        (
            "credit_note",
            "CN-1",
            "9007199254741300",
            credit_date,
            -2,
            -first_vat,
        ),
        (
            "credit_note",
            "CN-2",
            "9007199254741301",
            second_date,
            -2,
            first_vat - 1,
        ),
    ];
    if archival {
        documents.push(("vat_advance_20", "ADV", "9007199254741205", ship_day, 4, 1));
    }
    for (kind, num, external, day, total, vat) in documents {
        let doc = DocumentId::generate();
        db.execute("INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision,party_id,contract_id,direction_id) VALUES(?1,?2,1,?3,?4,1,?5,'POSTED','RUB',?6,?7,'finbridge','{\"articleId\":\"art_01J00000000000000000000002\"}',1,'operator',1,?8,?9,'dir_01J00000000000000000000002')",(doc.as_str(),org.as_str(),kind,num,day,total,vat,BUYER_PARTY,BUYER_CONTRACT))?;
        links.push(("document", external, doc.to_string()));
    }
    for (kind, id, local) in links {
        db.execute("INSERT INTO ext_identity_link(id,org_id,external_system,entity_kind,external_id,internal_id,created_at) VALUES(?1,?2,'SUBLEDGER',?3,?4,?5,1)",(PrefixedUlid::generate("ext")?.as_str(),org.as_str(),kind,id,local))?;
    }
    for month in ["2025-12", "2026-04", "2026-05", "2026-06", "2026-07"] {
        db.execute("INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at) VALUES(?1,'RSBU',?2,'OPEN',1,'books',1)",[org.as_str(),month])?;
    }
    tx.commit()?;
    ctx.actor_kind = ActorKind::Service;
    ctx.active_role_id = "chief_accountant".into();
    let signer = SigningKey::from_bytes(&[13; 32]);
    let svc = service(&ctx, &signer);
    let mut payments = Vec::new();
    let mut settlements = Vec::new();
    let after_capture = i64::from(archival);
    if archival {
        let payment = delivery(&signer, 0, |f| {
            f["cursorSeq"] = json!("1");
            f["economicDate"] = json!(ship_day);
            f["money"]["amount"] = json!("0.04");
            f["taxContext"]["vatRateCode"] = json!("VAT_20_120_ARCHIVE_2025");
        });
        let reference = source(&payment);
        assert_eq!(
            svc.dispatch(bus, &ctx, INGEST, payment).await?.data["outcome"],
            "POSTED"
        );
        let tx = engine.host.begin_immediate_write().await?;
        assert_eq!(settlement_checks::position(&tx, &reference)?, (4, 4, 1, 1));
        tx.commit()?;
        settlements.push(json!({"docDate":ship_day,"docNo":"ADV","sourceFactRef":reference,"settledGrossMinor":"4","vatRateCode":"VAT_20_120_ARCHIVE_2025"}));
        payments.push(reference);
    }
    let bill = signed_fact(&signer, after_capture, 2, |f| {
        f["cursorSeq"] = json!((after_capture + 1).to_string());
        f["money"]["amount"] = json!("0.04");
        f["economicDate"] = json!(ship_day);
        f["servicePeriod"] = json!({"startDate":"2026-04-01","endDate":"2026-06-30"});
        f["advancePaymentRefs"] = json!(payments);
        f["settledAdvanceRefs"] = json!(settlements);
        f["taxContext"]["vatRateCode"] = json!(hint);
        if !deferred {
            f["revenueRecognitionPolicy"] = json!("IMMEDIATE_ON_ISSUE");
            f["servicePeriod"] = Value::Null;
        }
    });
    let invoice = source(&bill);
    assert_eq!(
        svc.dispatch(bus, &ctx, INGEST, bill).await?.data["outcome"],
        "POSTED"
    );
    let tx = engine.host.begin_immediate_write().await?;
    assert_eq!(residual(&tx, &invoice)?, (4, 1));
    let pin: String = tx.conn()?.query_row(
        "SELECT vat_rule_jcs FROM finbridge_inbox_fact WHERE source_fact_ref=?1",
        [&invoice],
        |r| r.get(0),
    )?;
    if archival {
        let pinned: Value = serde_json::from_str(&pin)?;
        assert_eq!(pinned["rate"], json!({"num":20,"den":120}));
        assert_eq!(pinned["packSha256"], release.digest);
        assert_eq!(pinned["rounding"], "HALF_UP");
        let shipment:(String,i64,i64)=tx.conn()?.query_row("SELECT r.tax_code,b.col_14a_pre2026_base_minor,b.col_17a_pre2026_vat20_minor FROM ru_vat_sales_book b JOIN ru_vat_invoice v ON v.id=b.vat_invoice_id JOIN tax_ledger_entry l ON l.event_id=v.tax_event_id JOIN tax_rule r ON r.id=l.rule_id WHERE b.allocation_key=?1 AND b.kvo_code='01' AND b.vat_period='2025-Q4'",[&invoice],|r|r.try_into())?;
        assert_eq!(shipment, ("ru.vat.20.direct.pre2026".into(), 3, 1));
    }
    tx.commit()?;
    if closed || adjusted || archival {
        let mut next = build_ru_vat_release(signed_at)?;
        let mode = if closed { "HALF_UP" } else { "HALF_EVEN" };
        release::configure(&mut next, mode, 2)?;
        let tx = engine.host.begin_immediate_write().await?;
        tx.conn()?.execute("INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind) SELECT ?1,created_at,?2,channel,scope,content_schema_version,signature_meta,?3,pack_kind FROM regc_package WHERE manifest_hash=?4",(aifina_core::TaxId::generate().as_str(),&next.version,&next.digest,&release.digest))?;
        tx.commit()?;
        owner("tax.install_pack", "updated-rounding", next.request).await?;
        let tx = engine.host.begin_immediate_write().await?;
        let active:String=tx.conn()?.query_row("SELECT r.rounding_mode FROM tax_pack_install p JOIN tax_rule r ON r.pack_install_id=p.id WHERE p.status='ACTIVE' AND p.content_sha256=?1 AND r.tax_code='ru.vat.22_122.advance' AND r.superseded_at IS NULL",[&next.digest],|r|r.get(0))?;
        assert_eq!(active, mode);
        tx.commit()?;
    }
    let dispatch = async |op: &str, payload: Value| -> Result<Value, aifina_core::ProblemDetails> {
        Ok(svc.dispatch(bus, &ctx, op, payload).await?.data)
    };
    let dates = ["2026-04-30", "2026-05-31", "2026-06-30"];
    let recognize = async |date: &str| {
        dispatch(
            RECOGNIZE,
            json!({"invoice":invoice,"date":date,"attempt":CommandReceiptId::generate()}),
        )
        .await
    };
    for day in &dates[..prior] {
        assert_eq!(recognize(day).await?["outcome"], "RECOGNIZED");
        assert_eq!(recognize(day).await?["outcome"], "NO_PENDING_INSTALLMENT");
    }
    if closed {
        for date in ["2026-04-30", "2026-05-31", "2026-06-30"] {
            for (key, epoch) in [
                ("ledger.period.soft_close", 1),
                ("ledger.period.hard_close", 2),
            ] {
                owner(key,&format!("{date}-{epoch}"),json!({"periodDate":date,"bookCode":"RSBU","expectedEpoch":epoch,"reason":"quarter completed"})).await?;
            }
        }
    }
    if closed && deferred {
        let before = counts(&engine.host.begin_immediate_write().await?)?;
        let err = recognize(dates[1]).await.unwrap_err();
        assert_eq!(
            (err.status, err.code.as_str()),
            (409, "aifina.ledger.period_closed")
        );
        assert_eq!(counts(&engine.host.begin_immediate_write().await?)?, before);
    }
    let credit = |after: i64, index: usize, amount: &str| {
        signed_fact(&signer, after, 3, |f| {
            f["originalFactRef"] = json!(invoice);
            f["cursorSeq"] = json!((after + 1).to_string());
            f["money"]["amount"] = if !deferred && !closed {
                json!(format!("-{amount}"))
            } else {
                json!(amount)
            };
            f["economicDate"] = json!(credit_date);
            f["taxContext"]["vatRateCode"] = json!(hint);
            if index == 2 {
                f["economicDate"] = json!(second_date);
                change_identity(f, "cn_01JEF960K6L7M8N9P0Q1R2S3T6");
                f["externalLegalDocId"] = json!("9007199254741301");
            }
        })
    };
    let tx = engine.host.begin_immediate_write().await?;
    let before = counts(&tx)?;
    tx.conn()?.execute_batch("CREATE TRIGGER stale_credit AFTER INSERT ON finbridge_inbox_fact WHEN NEW.fact_kind='credit_note.issued' BEGIN UPDATE finbridge_balance SET gross_minor=gross_minor-1 WHERE balance_kind='INVOICE'; END;")?;
    tx.commit()?;
    assert!(
        dispatch(INGEST, credit(1 + after_capture, 1, "0.02"))
            .await
            .unwrap_err()
            .detail
            .contains("stale")
    );
    let tx = engine.host.begin_immediate_write().await?;
    assert_eq!(counts(&tx)?, before);
    assert_eq!(residual(&tx, &invoice)?, (4, 1));
    tx.conn()?.execute_batch("DROP TRIGGER stale_credit")?;
    tx.commit()?;
    for (index, after, vat) in [(1, 1, first_vat), (2, 3, 1 - first_vat)] {
        let after = after + after_capture;
        if index == 2 {
            let err = dispatch(INGEST, credit(after, 2, "0.03"))
                .await
                .unwrap_err();
            assert!(
                err.detail.contains("slice") || err.detail.contains("balance"),
                "{err:?}"
            );
        }
        let fact = credit(after, index, "0.02");
        let reference = source(&fact);
        if index == 1 && adjusted {
            // Different transport bytes retain the same valid canonical signature and prefix.
            let mut competing = fact.clone();
            competing["body"] = json!(format!("{}\n", fact["body"].as_str().unwrap()));
            let (left, right) = tokio::join!(dispatch(INGEST, fact), dispatch(INGEST, competing));
            match (left, right) {
                (Ok(result), Err(stale)) | (Err(stale), Ok(result)) => {
                    assert_eq!(result["outcome"], "POSTED");
                    assert!(stale.detail.contains("stale delivered prefix"), "{stale:?}");
                }
                outcomes => panic!("expected one committed claim, got {outcomes:?}"),
            }
        } else {
            assert_eq!(dispatch(INGEST, fact).await?["outcome"], "POSTED");
        }
        let tx = engine.host.begin_immediate_write().await?;
        assert_eq!(
            residual(&tx, &invoice)?,
            if index == 1 { (2, 1 - vat) } else { (0, 0) }
        );
        let register: (String, String, i64, i64, i64, i64, String, String) = tx.conn()?.query_row(
            aifina_store_sqlite::adapters::finbridge::fixtures::sql::CREDIT_REGISTER,
            [reference.as_str(), if archival { "20" } else { "22" }],
            |r| r.try_into(),
        )?;
        let credit_pin: String = tx.conn()?.query_row(
            "SELECT vat_rule_jcs FROM finbridge_inbox_fact WHERE source_fact_ref=?1",
            [&reference],
            |r| r.get(0),
        )?;
        assert_eq!(credit_pin, pin);
        let quarter = if closed { "2026-Q3" } else { "2026-Q2" };
        let posted = if closed {
            "2026-07-01"
        } else if index == 2 {
            second_date
        } else {
            credit_date
        };
        assert_eq!(
            register,
            (
                format!("CN-{index}"),
                "SHIP".into(),
                2,
                vat,
                2 - vat,
                vat,
                quarter.into(),
                posted.into()
            )
        );
        let prov: (i64, i64, i64) = tx.conn()?.query_row(
            include_str!("finbridge_exposure_provenance.sql"),
            [&reference],
            |r| r.try_into(),
        )?;
        let mut pairs = if closed {
            vec![("91.02", "62.01", "M.OPEX", "M.AR", 2)]
        } else if !deferred {
            vec![("62.01", "90.01.1", "M.AR", "M.REV", -2)]
        } else {
            vec![("62.01", "98.01", "M.AR", "M.DEFERRED_REV", -2)]
        };
        if vat != 0 {
            pairs.push(if closed {
                ("68.02", "91.01", "M.VAT_PAY", "M.REV", vat)
            } else if !deferred {
                ("90.03", "68.02", "M.REV", "M.VAT_PAY", -vat)
            } else {
                ("98.01", "68.02", "M.DEFERRED_REV", "M.VAT_PAY", -vat)
            });
        }
        if closed && deferred && index == 1 {
            pairs.push(("98.01", "91.01", "M.DEFERRED_REV", "M.REV", 2));
        }
        let reversed = match (prior, index) {
            _ if closed => 0,
            (3, 1) => 1,
            (3, 2) => 2,
            (1, 2) => 1 + usize::from(adjusted),
            _ => 0,
        };
        for _ in 0..reversed {
            pairs.push(("98.01", "90.01.1", "M.DEFERRED_REV", "M.REV", -1));
        }
        let mut expected = Vec::new();
        for (dr, cr, md, mc, n) in pairs {
            expected.extend([
                ("RSBU".to_string(), dr.to_string(), cr.to_string(), n),
                ("MGMT".to_string(), md.to_string(), mc.to_string(), n),
            ]);
        }
        let mut actual = tx
            .conn()?
            .prepare(aifina_store_sqlite::adapters::finbridge::fixtures::sql::EXPOSURE_PAIRS)?
            .query_map([&reference], |r| r.try_into())?
            .collect::<Result<Vec<(String, String, String, i64)>, _>>()?;
        actual.sort();
        expected.sort();
        assert_eq!(actual, expected);
        let lines = i64::try_from(expected.len())? * 2;
        assert_eq!(prov, (lines, lines, 1));
        if index == 1 && !closed && deferred {
            let expected = match prior {
                0 => [0, 1, 1],
                1 => [0, 0, 1],
                _ => [0, 0, 0],
            };
            let pending=tx.conn()?.prepare("SELECT pending_minor FROM finbridge_installment WHERE source_fact_ref=?1 ORDER BY recognition_date")?.query_map([&invoice],|r|r.get(0))?.collect::<Result<Vec<i64>,_>>()?;
            assert_eq!(pending, expected);
        }
        tx.commit()?;
        assert_eq!(
            dispatch(INGEST, credit(after + 1, index, "0.02")).await?["outcome"],
            "DUPLICATE"
        );
        if index == 1 && adjusted {
            let (left, right) = tokio::join!(recognize(dates[2]), recognize(dates[2]));
            let mut outcomes = [left?["outcome"].to_string(), right?["outcome"].to_string()];
            outcomes.sort();
            assert_eq!(
                outcomes,
                [
                    json!("NO_PENDING_INSTALLMENT").to_string(),
                    json!("RECOGNIZED").to_string()
                ]
            );
            assert_eq!(
                recognize(dates[2]).await?["outcome"],
                "NO_PENDING_INSTALLMENT"
            );
        }
    }
    if deferred {
        for day in dates {
            assert_eq!(recognize(day).await?["outcome"], "NO_PENDING_INSTALLMENT");
        }
        let tx = engine.host.begin_immediate_write().await?;
        let totals: (i64, i64, i64, i64, i64, i64, i64) = tx.conn()?.query_row(
            aifina_store_sqlite::adapters::finbridge::fixtures::sql::CREDIT_TOTALS,
            [&invoice],
            |r| r.try_into(),
        )?;
        let recognized = i64::try_from(prior + usize::from(adjusted))?;
        let marked:(i64,i64,i64,i64)=tx.conn()?.query_row("SELECT COUNT(DISTINCT r.posting_group_id),COUNT(*) FILTER (WHERE r.book_code='RSBU'),COUNT(*) FILTER (WHERE r.book_code='MGMT'),COUNT(*) FILTER (WHERE r.book_code='NU') FROM finbridge_recognition r WHERE r.source_fact_ref=?1 AND r.recognized_minor=1 AND EXISTS(SELECT 1 FROM finbridge_posting_provenance l WHERE l.source_fact_ref=r.source_fact_ref AND l.posting_group_id=r.posting_group_id)",[&invoice],|r|r.try_into())?;
        assert_eq!(marked, (recognized, recognized, recognized, recognized));
        let reversed = if closed { 0 } else { recognized };
        if closed {
            let nu:i64=tx.conn()?.query_row("SELECT SUM(l.nu_amount_minor) FROM fin_journal_line l JOIN fin_account_version a ON a.id=l.account_version_id JOIN finbridge_posting_provenance v ON v.line_id=l.id JOIN finbridge_inbox_fact f ON f.source_fact_ref=v.source_fact_ref WHERE f.fact_kind='credit_note.issued' AND a.code='91.02' AND l.book_code='RSBU' AND l.side='debit'",[],|r|r.get(0))?;
            assert_eq!(nu, recognized);
        }
        assert_eq!(
            totals,
            (
                recognized, recognized, recognized, -reversed, -reversed, -reversed, 0
            )
        );
        let state:(i64,i64,i64,String)=tx.conn()?.query_row("SELECT (SELECT SUM(pending_minor) FROM finbridge_installment),(SELECT COALESCE(SUM(reduction_minor),0) FROM finbridge_schedule_adjustment),recognized_net_minor,status FROM finbridge_deferred_rev_schedule WHERE source_fact_ref=?1",[&invoice],|r|r.try_into())?;
        assert_eq!(state, (0, 3 - recognized, 0, "CANCELLED_STORNO".into()));
    }
    Ok(())
}
