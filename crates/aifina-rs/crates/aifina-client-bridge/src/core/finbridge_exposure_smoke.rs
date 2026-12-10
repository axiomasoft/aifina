use super::*;
use crate::core::LocalCoreEngine;
use aifina_core::{DocumentId, PrefixedUlid, TenantCtx};
use aifina_ports::CommandEnvelope;
use aifina_store_sqlite::standalone_db_opener::LocalImmediateTx;
use aifina_testkit::vat_scenario::fixtures::{BUYER_CONTRACT, BUYER_PARTY};
type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Scenario<'a> {
    engine: &'a LocalCoreEngine,
    ctx: &'a TenantCtx,
    service: &'a Arc<Service>,
    key: &'a SigningKey,
    after: i64,
}
impl Scenario<'_> {
    fn fact(&self, index: usize, edit: impl FnOnce(&mut Value)) -> Value {
        signed_fact(self.key, self.after, index, |f| {
            f["cursorSeq"] = json!((self.after + 1).to_string());
            f["taxContext"]["vatRateCode"] = json!("VAT_22_122");
            edit(f);
        })
    }
    async fn dispatch(
        &self,
        fact: Value,
    ) -> std::result::Result<Value, aifina_core::ProblemDetails> {
        Ok(self
            .service
            .dispatch(self.engine.command_bus.as_ref(), self.ctx, INGEST, fact)
            .await?
            .data)
    }
    async fn apply(&mut self, fact: Value, outcome: &str) -> Result<Value> {
        let result = self.dispatch(fact).await?;
        assert_eq!(result["outcome"], outcome);
        self.after += 1;
        Ok(result)
    }
    async fn owner(&self, key: &str, payload: Value) -> Result<Value> {
        let ctx = self
            .engine
            .local_tenant_context(CommandReceiptId::generate())?;
        Ok(self
            .engine
            .command_bus
            .dispatch(
                &ctx,
                CommandEnvelope {
                    command_key: key.into(),
                    idempotency_key: jcs_sha256_hex(&(key, &payload))?,
                    payload,
                },
            )
            .await?
            .data)
    }
    async fn check(&self, reference: &str, pairs: &[(&str, &str, &str, &str, i64)]) -> Result {
        let tx = self.engine.host.begin_immediate_write().await?;
        let mut query = tx
            .conn()?
            .prepare(include_str!("finbridge_exposure_pairs.sql"))?;
        let mut actual = query
            .query_map([reference], |r| r.try_into())?
            .collect::<std::result::Result<Vec<(String, String, String, i64)>, _>>()?;
        let mut expected = Vec::new();
        for &(dr, cr, md, mc, n) in pairs {
            for (book, debit, credit) in [("RSBU", dr, cr), ("MGMT", md, mc)] {
                expected.push((book.to_string(), debit.to_string(), credit.to_string(), n));
            }
        }
        actual.sort();
        expected.sort();
        assert_eq!(actual, expected);
        let counts: (i64, i64, i64) = tx.conn()?.query_row(
            include_str!("finbridge_exposure_provenance.sql"),
            [reference],
            |r| r.try_into(),
        )?;
        let lines = i64::try_from(expected.len())? * 2;
        assert_eq!(counts, (lines, lines, 1));
        Ok(())
    }
    async fn denied_direction(&self, fact: &Value) -> Result {
        let mut restricted = self.ctx.clone();
        restricted.visible_direction_ids = "dir_01J00000000000000000000009".into();
        let err = self
            .service
            .dispatch(
                self.engine.command_bus.as_ref(),
                &restricted,
                INGEST,
                fact.clone(),
            )
            .await
            .unwrap_err();
        assert_eq!(err.status, 403, "{err:?}");
        Ok(())
    }
    async fn rollback(&self, fact: Value) -> Result {
        for point in [
            "INSERT ON finbridge_inbox_fact",
            "UPDATE ON finbridge_stream",
        ] {
            let tx = self.engine.host.begin_immediate_write().await?;
            let before = state(&tx)?;
            tx.conn()?.execute_batch(&format!(
                "CREATE TRIGGER reject_exposure BEFORE {point} BEGIN SELECT RAISE(ABORT,'exposure rollback'); END"
            ))?;
            tx.commit()?;
            let error = self.dispatch(fact.clone()).await.unwrap_err();
            assert!(error.detail.contains("exposure rollback"), "{error:?}");
            let tx = self.engine.host.begin_immediate_write().await?;
            assert_eq!(state(&tx)?, before);
            tx.conn()?.execute_batch("DROP TRIGGER reject_exposure")?;
            tx.commit()?;
        }
        Ok(())
    }
}
fn state(tx: &LocalImmediateTx) -> Result<Vec<i64>> {
    let count = |sql| {
        tx.conn()
            .unwrap()
            .query_row(sql, [], |r| r.get::<_, i64>(0))
    };
    let mut result = vec![count(include_str!("finbridge_capture_rollback.sql"))?];
    for sql in [
        "SELECT COUNT(*) FROM fin_settlement_batch",
        "SELECT COUNT(*) FROM fin_settlement_leg",
        "SELECT COUNT(*) FROM ru_vat_purchase_book",
        "SELECT SUM(open_amount_minor) FROM fin_open_item",
        "SELECT SUM(open_vat_minor) FROM ru_vat_advance_ledger",
        "SELECT SUM(gross_minor) FROM finbridge_balance",
        "SELECT SUM(vat_minor) FROM finbridge_balance",
        "SELECT processed_cursor FROM finbridge_stream",
        "SELECT effect_version FROM finbridge_stream",
        "SELECT pending_ack_cursor FROM finbridge_stream",
    ] {
        result.push(count(sql)?);
    }
    Ok(result)
}
pub(super) async fn exercise(
    engine: &LocalCoreEngine,
    ctx: &TenantCtx,
    service: &Arc<Service>,
    key: &SigningKey,
    gross: i64,
    tax: i64,
) -> Result {
    let mut s = Scenario {
        engine,
        ctx,
        service,
        key,
        after: 10402,
    };
    let payment = source(&delivery(key, 0, |_| {}));
    let capture = |s: &Scenario<'_>| {
        s.fact(8, |f| {
            f["originalFactRef"] = json!(payment);
            f["money"]["amount"] = json!(if gross == 1 { "0.01" } else { "500.00" });
        })
    };
    let tx = engine.host.begin_immediate_write().await?;
    let threshold = capture_checks::threshold(&tx)?;
    tx.commit()?;
    let fact = capture(&s);
    let reference = source(&fact);
    let mut admin = ctx.clone();
    admin.active_role_id = "org_admin".into();
    let admin_service = super::service(&admin, key);
    assert_eq!(
        admin_service
            .dispatch(engine.command_bus.as_ref(), &admin, INGEST, fact.clone())
            .await
            .unwrap_err()
            .status,
        403
    );
    s.denied_direction(&fact).await?;
    s.rollback(fact.clone()).await?;
    s.apply(fact, "POSTED").await?;
    s.apply(capture(&s), "DUPLICATE").await?;
    let (used, vat) = if gross == 1 { (1, 0) } else { (50000, 9016) };
    let mut pairs = vec![("62.02", "76.09", "M.ADV_IN", "M.AP", used)];
    if vat != 0 {
        pairs.push(("76.АВ", "68.02", "M.VAT_REC", "M.VAT_PAY", -vat));
    }
    s.check(&reference, &pairs).await?;
    let tx = engine.host.begin_immediate_write().await?;
    let pos = super::settlement_checks::position(&tx, &payment)?;
    assert_eq!(pos, (gross, gross - used, tax, tax - vat));
    assert_eq!(capture_checks::threshold(&tx)?, threshold);
    assert_eq!(
        tx.conn()?.query_row(
            "SELECT COUNT(*) FROM ru_usn_kudir_entry WHERE primary_doc_ref_text='FB-1'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    let payable:(i64,i64)=tx.conn()?.query_row("SELECT i.orig_amount_minor,i.open_amount_minor FROM fin_open_item i JOIN fin_journal_entry j ON j.org_id=i.org_id AND j.id=i.source_entry_id JOIN finbridge_inbox_fact f ON f.org_id=j.org_id AND f.posting_group_id=j.posting_group_id WHERE f.source_fact_ref=?1 AND i.item_kind='AP_BILL' AND i.status='OPEN'",[&reference],|r|r.try_into())?;
    assert_eq!(payable, (used, used));
    let corrections: i64 = tx.conn()?.query_row(
        include_str!("finbridge_reclassified_sale.sql"),
        (&reference, &payment, -used, -vat),
        |r| r.get(0),
    )?;
    assert_eq!(corrections, i64::from(vat != 0));
    let linked:i64=tx.conn()?.query_row("SELECT COUNT(*) FROM finbridge_posting_provenance p JOIN fin_journal_line l ON l.id=p.line_id AND l.org_id=p.org_id JOIN finbridge_posting_provenance orig ON orig.line_id=l.storno_of_line_id AND orig.org_id=p.org_id WHERE p.source_fact_ref=?1 AND orig.source_fact_ref=?2 AND l.is_red_storno AND l.amount_minor=?3",(&reference,&payment,-vat),|r|r.get(0))?;
    assert_eq!(linked, if vat == 0 { 0 } else { 4 });
    tx.commit()?;
    if gross != 50000 {
        return Ok(());
    }
    let wrong = s.fact(8, |f| {
        change_identity(f, "exp_01JEF965K6L7M8N9P0Q1R2S3TZ");
        f["originalFactRef"] = json!(payment);
        f["money"]["amount"] = json!("0.01");
    });
    let err = s.dispatch(wrong).await.unwrap_err();
    assert!(err.detail.contains("invalid_telescopic_slice"), "{err:?}");
    let missing = s.fact(8, |f| {
        change_identity(f, "exp_01JEF965K6L7M8N9P0Q1R2S3TZ");
    });
    assert!(
        s.dispatch(missing)
            .await
            .unwrap_err()
            .detail
            .contains("advance required")
    );

    let over_refund = s.fact(7, |_| {});
    let reference = source(&over_refund);
    s.denied_direction(&over_refund).await?;
    s.rollback(over_refund.clone()).await?;
    s.apply(over_refund, "POSTED").await?;
    s.apply(s.fact(7, |_| {}), "DUPLICATE").await?;
    s.check(&reference, &[("76.02", "62.02", "M.AR", "M.ADV_IN", 50000)])
        .await?;
    write_off(&mut s).await?;
    discrepancies(&mut s).await
}

async fn memo(
    s: &Scenario<'_>,
    reference: &str,
    day: &str,
    amount: i64,
    books: [[&str; 2]; 2],
) -> Result<String> {
    let tx = s.engine.host.begin_immediate_write().await?;
    let mut posting:Value=serde_json::from_str(&tx.conn()?.query_row("SELECT g.payload FROM fin_posting_group g JOIN finbridge_inbox_fact f ON f.posting_group_id=g.id WHERE f.source_fact_ref=?1",[reference],|r|r.get::<_,String>(0))?)?;
    let posting = &mut posting["posting"];
    posting["occurredOn"] = json!(day);
    posting["economicDate"] = json!(day);
    for entry in posting["entries"].as_array_mut().unwrap() {
        let rsbu = entry["bookCode"] == "RSBU";
        entry["lines"].as_array_mut().unwrap().truncate(2);
        entry["pairs"].as_array_mut().unwrap().truncate(1);
        entry["pairs"][0]["baseAmount"]["minor"] = json!(amount.to_string());
        for (i, code) in books[usize::from(!rsbu)].iter().enumerate() {
            let id: String = tx.conn()?.query_row(
                "SELECT id FROM fin_account_version WHERE code=?1 AND superseded_at IS NULL",
                [code],
                |r| r.get(0),
            )?;
            let leg = &mut entry["lines"][i]["leg"];
            leg["accountVersionId"] = json!(id);
            leg["amount"]["minor"] = json!(amount.to_string());
            leg["baseAmount"]["minor"] = json!(amount.to_string());
        }
    }
    tx.commit()?;
    let receipt = s.owner("ledger.post_manual_memo", posting.clone()).await?;
    Ok(receipt["aggregateId"]
        .as_str()
        .ok_or("missing memo entry")?
        .to_owned())
}

async fn write_off(s: &mut Scenario<'_>) -> Result {
    let doc = DocumentId::generate();
    let tx = s.engine.host.begin_immediate_write().await?;
    tx.conn()?.execute("INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision,party_id,contract_id,direction_id)
    VALUES(?1,?2,1,'vat_shipment_22','WO-INVOICE',1,'2026-04-05','POSTED','RUB',1000000,220000,'finbridge','{\"articleId\":\"art_01J00000000000000000000002\"}',1,'operator',1,?3,?4,'dir_01J00000000000000000000002')",(doc.as_str(),s.ctx.org_id.as_str(),BUYER_PARTY,BUYER_CONTRACT))?;
    tx.conn()?.execute("INSERT INTO ext_identity_link(id,org_id,external_system,entity_kind,external_id,internal_id,created_at) VALUES(?1,?2,'BILLIUM','document','9007199254741299',?3,1)",(PrefixedUlid::generate("ext")?.as_str(),s.ctx.org_id.as_str(),doc.as_str()))?;
    tx.commit()?;
    let invoice = |s: &Scenario<'_>| {
        s.fact(2, |f| {
            f["money"]["amount"] = json!("12200.00");
            f["settledAdvanceRefs"] = json!([]);
            f["advancePaymentRefs"] = json!([]);
            f["revenueRecognitionPolicy"] = json!("IMMEDIATE_ON_ISSUE");
            f["servicePeriod"] = Value::Null;
        })
    };
    let invoice_ref = source(&invoice(s));
    let write = |s: &Scenario<'_>, second| {
        s.fact(4, |f| {
            f["money"]["amount"] = json!("6100.00");
            f["originalFactRef"] = json!(invoice_ref);
            if second {
                change_identity(f, "wo_01JEF961K6L7M8N9P0Q1R2S3T7");
            }
        })
    };
    let missing = s.dispatch(s.fact(4, |_| {})).await.unwrap_err();
    assert!(
        missing.detail.contains("original open invoice"),
        "{missing:?}"
    );
    let first = source(&write(s, false));
    let opening = s.apply(write(s, false), "QUARANTINED").await?;
    s.apply(invoice(s), "POSTED").await?;
    memo(
        s,
        &invoice_ref,
        "2026-04-05",
        610_000,
        [["91.02", "63.01"], ["M.OPEX", "M.AR"]],
    )
    .await?;
    let replay = json!({"attempt":CommandReceiptId::generate(),"opening":opening["aggregateId"]});
    let error = s
        .service
        .dispatch(s.engine.command_bus.as_ref(), s.ctx, REPLAY, replay)
        .await
        .unwrap_err();
    assert!(
        error.detail.contains("missing MGMT account 007"),
        "{error:?}"
    );
    // The two missing local accounts are installed through the real CoA command, alongside stock MGMT v3.
    let mut accounts = vec![];
    for (code, class, kind) in [
        ("007", "off_balance", "off_balance"),
        ("76.19", "balance", "active_passive"),
    ] {
        accounts.push(json!({"code":code,"bookScope":"SHARED","accountClass":class,"accountKind":kind,"nameI18n":{"en":code},
        "parentCode":null,"isPostable":true,"disallowNegativeBalance":false,"isTaxTracked":false,"fxRevalMode":"none","deferredTaxCategory":"excluded","subkontoSchema":{"requiredDims":[],"turnoversOnly":false},"reportingRole":"none"}));
    }
    let profile = canonicalize_jcs_string(
        &json!({"profileId":"finbridge_observation","profileVersion":1,"defaultBookScope":"SHARED","accounts":accounts}),
    )?;
    s.owner(
        "coa.profile.bootstrap",
        json!({"profileJcs":profile,"effectiveOn":"2026-01-01","currency":"RUB"}),
    )
    .await?;
    for expected in ["POSTED", "ALREADY_RESOLVED"] {
        let replay =
            json!({"attempt":CommandReceiptId::generate(),"opening":opening["aggregateId"]});
        assert_eq!(
            s.service
                .dispatch(s.engine.command_bus.as_ref(), s.ctx, REPLAY, replay)
                .await?
                .data["outcome"],
            expected
        );
    }
    s.check(
        &first,
        &[
            ("63.01", "62.01", "M.AR", "M.AR", 610000),
            ("007", "000.OB", "007", "000.OB", 610000),
        ],
    )
    .await?;
    let next = write(s, true);
    let reference = source(&next);
    s.denied_direction(&next).await?;
    s.rollback(next.clone()).await?;
    s.apply(next, "POSTED").await?;
    s.apply(write(s, true), "DUPLICATE").await?;
    s.check(
        &reference,
        &[
            ("91.02", "62.01", "M.OPEX", "M.AR", 610000),
            ("007", "000.OB", "007", "000.OB", 610000),
        ],
    )
    .await?;
    let tx = s.engine.host.begin_immediate_write().await?;
    let rows: i64 = tx.conn()?.query_row(
        include_str!("finbridge_observation_checks.sql"),
        [&invoice_ref],
        |r| r.get(0),
    )?;
    assert_eq!(rows, 2);
    assert_eq!(
        tx.conn()?
            .query_row("SELECT COUNT(*) FROM ru_vat_purchase_book", [], |r| r
                .get::<_, i64>(0))?,
        0
    );
    tx.commit()?;
    Ok(())
}

async fn discrepancies(s: &mut Scenario<'_>) -> Result {
    for (excess, day) in [(false, "2026-04-12"), (true, "2026-04-13")] {
        let aggregate = if excess {
            "exp_01JEF966K6L7M8N9P0Q1R2S3TC"
        } else {
            "exp_01JEF966K6L7M8N9P0Q1R2S3TB"
        };
        let fact = |s: &Scenario<'_>| {
            s.fact(9, |f| {
                change_identity(f, aggregate);
                f["economicDate"] = json!(day);
                f["money"]["amount"] = json!("1.00");
            })
        };
        let e = s.dispatch(fact(s)).await.unwrap_err();
        assert!(e.detail.contains("independent bank discrepancy"), "{e:?}");
        let books = if excess {
            [["51", "62.01"], ["M.CASH", "M.AR"]]
        } else {
            [["62.01", "51"], ["M.AR", "M.CASH"]]
        };
        let payment = source(&delivery(s.key, 0, |_| {}));
        let entry = memo(s, &payment, day, 100, books).await?;
        let tx = s.engine.host.begin_immediate_write().await?;
        let id = PrefixedUlid::generate("bnk")?;
        let balance = PrefixedUlid::generate("bnk")?;
        tx.conn()?.execute(
            include_str!("finbridge_discrepancy_fixture.sql"),
            (id.as_str(), day, excess, aggregate, "1".repeat(64), &entry),
        )?;
        tx.conn()?.execute("INSERT INTO bnk_daily_balance(org_id,id,account_id,balance_date,currency_code,opening_minor,inflow_minor,outflow_minor,closing_minor,gl_closing_minor,movement_variance_minor,variance_minor,status)
            VALUES(?1,?2,'bnk_01J00000000000000000000002',?3,'RUB',100,?4,?5,?6,100,0,?7,'GAP_DETECTED')",
            (s.ctx.org_id.as_str(),balance.as_str(),day,if excess{100}else{0},if excess{0}else{100},if excess{200}else{0},if excess{100}else{-100}))?;
        tx.commit()?;
        let payload = fact(s);
        let reference = source(&payload);
        s.denied_direction(&payload).await?;
        s.rollback(payload.clone()).await?;
        s.apply(payload, "POSTED").await?;
        s.apply(fact(s), "DUPLICATE").await?;
        let pair = if excess {
            ("62.02", "76.19", "M.ADV_IN", "76.19", 100)
        } else {
            ("76.19", "62.01", "76.19", "M.AR", 100)
        };
        s.check(&reference, &[pair]).await?;
        let again = s.fact(9, |f| {
            f["revision"] = json!(2);
            change_identity(f, aggregate);
            f["economicDate"] = json!(day);
            f["money"]["amount"] = json!("1.00");
        });
        assert!(
            s.dispatch(again)
                .await
                .unwrap_err()
                .detail
                .contains("already posted")
        );
        let tx = s.engine.host.begin_immediate_write().await?;
        let count:i64=tx.conn()?.query_row("SELECT COUNT(*) FROM fin_journal_entry j JOIN finbridge_inbox_fact f ON f.org_id=j.org_id AND f.posting_group_id=j.posting_group_id WHERE f.source_fact_ref=?1 AND j.idempotency_key=?2",
            (&reference,format!("finbridge:discrepancy:{balance}:{id}")),|r|r.get(0))?;
        assert_eq!(count, 2);
    }
    Ok(())
}
