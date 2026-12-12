use super::*;
#[path = "discrepancy.rs"]
mod discrepancy;
use aifina_core::DocumentId;

impl Scenario {
    async fn incomplete(&self, op: &str, payload: impl Fn() -> Value, detail: &str) -> TestResult {
        let before = self.state().await?;
        for (directions, sensitive) in [("*", false), ("dir_01J00000000000000000000002", true)] {
            let actor = TenantCtx {
                visible_direction_ids: directions.into(),
                read_sensitive: sensitive,
                ..self.actor()
            };
            let err = self
                .main
                .dispatch(&self.host.bus, &actor, op, payload())
                .await
                .err()
                .ok_or("incomplete scope accepted")?;
            refused(err, 403, "aifina.authz.access_denied", detail);
        }
        assert_eq!(self.state().await?, before);
        Ok(())
    }

    // Retain the document dimensions of the posted source. The memo supplies
    // independent reserve or bank evidence through the normal journal command.
    async fn memo(
        &self,
        reference: &str,
        day: &str,
        amount: i64,
        books: [[&str; 2]; 2],
        article: Option<&str>,
    ) -> TestResult<String> {
        let raw: String = sqlx::query_scalar(
            "SELECT g.payload::text FROM fin_posting_group g
            JOIN finbridge_inbox_fact f ON f.org_id=g.org_id AND f.posting_group_id=g.id
            WHERE f.source_fact_ref=$1",
        )
        .bind(reference)
        .fetch_one(&self.host.owner)
        .await?;
        let mut group: Value = serde_json::from_str(&raw)?;
        let mut posting = group["posting"].take();
        posting["occurredOn"] = json!(day);
        posting["economicDate"] = json!(day);
        for entry in posting["entries"].as_array_mut().ok_or("missing entries")? {
            let codes = books[usize::from(entry["bookCode"] != "RSBU")];
            entry["lines"]
                .as_array_mut()
                .ok_or("missing lines")?
                .truncate(2);
            entry["pairs"]
                .as_array_mut()
                .ok_or("missing pairs")?
                .truncate(1);
            entry["pairs"][0]["baseAmount"]["minor"] = json!(amount.to_string());
            for (i, code) in codes.into_iter().enumerate() {
                let id: String = sqlx::query_scalar(
                    "SELECT id FROM fin_account_version
                    WHERE org_id=$1 AND code=$2 AND superseded_at IS NULL",
                )
                .bind(self.host.ctx.org_id.as_str())
                .bind(code)
                .fetch_one(&self.host.owner)
                .await?;
                let leg = &mut entry["lines"][i]["leg"];
                leg["accountVersionId"] = json!(id);
                for field in ["amount", "baseAmount"] {
                    leg[field]["minor"] = json!(amount.to_string());
                }
                if let Some(id) = article {
                    leg["hotSlots"]["articleId"] = json!(id);
                }
            }
        }
        let receipt = self.owner("ledger.post_manual_memo", posting).await?;
        Ok(receipt.data["entryId"]
            .as_str()
            .ok_or("missing memo entry")?
            .to_owned())
    }
    async fn reserves(&self, invoice: &str) -> TestResult {
        let sensitive = PrefixedUlid::generate("art")?;
        self.owner(
            "org.article.create",
            json!({"id":sensitive,"name":"Reserve","articleKind":"PNL_REV",
            "nuDeductibleMode":"DEDUCTIBLE_100","isSensitive":true}),
        )
        .await?;
        for (amount, article) in [(410_000, None), (200_000, Some(sensitive.as_str()))] {
            self.memo(
                invoice,
                "2026-04-05",
                amount,
                [["91.02", "63.01"], ["M.OPEX", "M.AR"]],
                article,
            )
            .await?;
        }
        self.db().expect("SELECT concat_ws('/',l.side,l.is_sensitive_entry::text,l.amount_minor)
            FROM fin_journal_line l JOIN fin_account_version a ON a.id=l.account_version_id
            JOIN fin_entry_seal z ON z.entry_id=l.entry_id WHERE a.code='63.01' AND l.book_code='RSBU'
            ORDER BY 1",&["credit/false/410000","credit/true/200000"]).await
    }
    async fn observation(&self, invoice: &str) -> TestResult {
        let count:i64=sqlx::query_scalar(
            "SELECT count(*) FROM fin_settlement_batch b JOIN fin_settlement_leg l ON l.org_id=b.org_id AND l.batch_id=b.id
             JOIN fin_open_item i ON i.org_id=l.org_id AND i.id=l.open_item_id
             JOIN fin_journal_entry j ON j.org_id=b.org_id AND j.id=b.clearing_entry_id AND j.book_code='RSBU'
             JOIN finbridge_inbox_fact f ON f.org_id=j.org_id AND f.posting_group_id=j.posting_group_id AND f.fact_kind='write_off.recorded'
             JOIN finbridge_fact_posting_group obs ON obs.org_id=f.org_id AND obs.source_fact_ref=f.source_fact_ref
               AND obs.posting_group_id=b.write_off_reason::jsonb->>'observationGroupId' AND obs.posting_group_id<>j.posting_group_id
             JOIN fin_journal_corr_pair p ON p.org_id=b.org_id AND p.entry_id IN
               (SELECT id FROM fin_journal_entry WHERE posting_group_id=obs.posting_group_id AND book_code='RSBU')
             JOIN fin_account_version a ON a.id=p.debit_account_ver_id AND a.code='007'
             WHERE b.batch_kind='WRITE_OFF' AND b.expected_legs=1 AND b.vat_deduction_entry_id IS NULL
               AND i.orig_amount_minor=1220000 AND i.open_amount_minor=0 AND i.status='WRITTEN_OFF'
               AND l.delta_vat_minor=0 AND l.delta_amount_minor=-610000
               AND b.write_off_reason::jsonb->>'invoiceFactRef'=$1 AND b.write_off_reason::jsonb->>'sourceFactRef'=f.source_fact_ref
               AND b.write_off_reason::jsonb->>'observeFrom'='2026-04-07' AND b.write_off_reason::jsonb->>'observeUntil'='2031-04-07'")
            .bind(invoice).fetch_one(&self.host.owner).await?;
        assert_eq!(count, 2);
        self.db()
            .expect("SELECT count(*)::text FROM ru_vat_purchase_book", &["0"])
            .await?;
        self.db().expect("SELECT sum(CASE WHEN l.side='credit' THEN l.amount_minor ELSE -l.amount_minor END)::text
            FROM fin_journal_line l JOIN fin_account_version a ON a.id=l.account_version_id
            WHERE a.code='63.01' AND l.book_code='RSBU'",&["0"]).await
    }
}

#[tokio::test]
async fn replay_and_second_subscriber_spend_one_reserve_and_keep_both_observations() -> TestResult {
    let s = Scenario::new("reserve", Case::Osno).await?;
    let doc = DocumentId::generate();
    s.db().execute(&format!(
        "INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,
             total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision,party_id,contract_id,direction_id)
         SELECT '{doc}',org_id,1,doc_type,'WO-INVOICE',1,economic_date,status,currency,1000000,220000,
             origin,ext,1,posted_by,1,party_id,contract_id,direction_id FROM doc_header WHERE number='SHIP-1';
         INSERT INTO ext_identity_link(id,org_id,external_system,entity_kind,external_id,internal_id,created_at)
         VALUES('{}','{}','SUBLEDGER','document','9007199254741317','{doc}',1)",
         PrefixedUlid::generate("ext")?,s.host.ctx.org_id)).await?;
    let invoice = fact(2, 1, |f| {
        f["externalLegalDocId"] = json!("9007199254741317");
        f["money"]["amount"] = json!("12200.00");
        f["settledAdvanceRefs"] = json!([]);
        f["advancePaymentRefs"] = json!([]);
        f["revenueRecognitionPolicy"] = json!("IMMEDIATE_ON_ISSUE");
        f["servicePeriod"] = Value::Null;
    });
    let ship = source(&invoice);
    let write = |second| {
        fact(4, 0, |f| {
            f["money"]["amount"] = json!("6100.00");
            f["originalFactRef"] = json!(ship);
            if second {
                change_identity(f, "wo_01JEF961K6L7M8N9P0Q1R2S3T7");
            }
        })
    };
    let opening = s.send(INGEST, write(false)).await?;
    accepted(&opening, "QUARANTINED", false);
    s.post(invoice).await?;
    s.db()
        .expect(
            "SELECT open_amount_minor::text FROM fin_open_item WHERE item_kind='AR_INVOICE'",
            &["1220000"],
        )
        .await?;
    s.reserves(&ship).await?;
    let replay =
        |id: &CommandReceiptId| json!({"attempt":id,"opening":opening.data["aggregateId"]});
    s.incomplete(
        REPLAY,
        || replay(&CommandReceiptId::generate()),
        "write-off requires visibility of the complete invoice reserve history",
    )
    .await?;
    let attempt = CommandReceiptId::generate();
    s.interrupt(
        REPLAY,
        replay(&attempt),
        "UPDATE ON finbridge_stream",
        "IF EXISTS (SELECT FROM fin_open_item WHERE item_kind='AR_INVOICE' AND status='OPEN'
           AND open_amount_minor=610000 AND open_bu_base_minor=610000 AND open_nu_base_minor=610000)
         THEN RAISE EXCEPTION 'stop after first half of receivable'; END IF",
        "aifina.tax.storage_error",
        "error returned from database: stop after first half of receivable",
    )
    .await?;
    let (a, b) = s
        .race(s.send(REPLAY, replay(&attempt)), s.other(write(true)))
        .await?;
    accepted(&a, "POSTED", false);
    let b = b?;
    accepted(&b, "POSTED", false);
    s.observation(&ship).await?;
    let s = s.reopen().await?;
    s.cached(INGEST, write(false), &opening, "QUARANTINED")
        .await?;
    s.cached(REPLAY, replay(&attempt), &a, "POSTED").await?;
    let before = s.state().await?;
    let retry = s.other(write(true)).await?;
    accepted(&retry, "POSTED", true);
    assert_eq!(retry.cmd_receipt_id, b.cmd_receipt_id);
    assert_eq!(s.state().await?, before);
    let again = s
        .send(REPLAY, replay(&CommandReceiptId::generate()))
        .await?;
    accepted(&again, "ALREADY_RESOLVED", false);
    s.observation(&ship).await?;
    s.pairs(
        &s.main,
        &source(&write(false)),
        2,
        3,
        &[
            "RSBU/63.01/62.01/610000",
            "MGMT/M.AR/M.AR/610000",
            "RSBU/007/000.OB/610000",
            "MGMT/007/000.OB/610000",
        ],
    )
    .await?;
    s.pairs(
        &s.peer,
        &source(&write(true)),
        1,
        1,
        &[
            "RSBU/91.02/62.01/610000",
            "MGMT/M.OPEX/M.AR/610000",
            "RSBU/007/000.OB/610000",
            "MGMT/007/000.OB/610000",
        ],
    )
    .await?;
    let old = s.inspect(json!({"cursor":2,"effectVersion":2})).await?;
    assert_eq!(
        old["openings"][0]["quarantine_reason_code"],
        "MISSING_ORIGINAL_FACT_REF"
    );
    assert_eq!(old["openings"][0]["id"], opening.data["aggregateId"]);
    s.progress("2", "3").await?;
    s.isolation(&ship, [24, 0, 0, 0]).await
}

fn payment() -> Value {
    fact(0, 0, |f| {
        change_identity(f, "pay_01JEF901A2B3C4D5E6F7G8H9JB");
        f["externalLegalDocId"] = json!("9007199254741214");
    })
}

#[tokio::test]
async fn reclassification_preserves_cash_income_and_refund_mirrors_both_books() -> TestResult {
    let s = Scenario::new("reclassification", Case::Usn).await?;
    let advance = source(&payment());
    s.post(payment()).await?;
    let income = s.db().snapshot("ru_usn_kudir_entry").await?;
    let capture = |after| {
        fact(8, after, |f| {
            f["originalFactRef"] = json!(advance);
            f["money"]["amount"] = json!("73200.00");
            if after == 0 {
                change_identity(f, "exp_01JEF965K6L7M8N9P0Q1R2S3TZ");
            }
        })
    };
    s.rollback(INGEST, capture(1)).await?;
    let (posted, other) = s
        .race(s.send(INGEST, capture(1)), s.other(capture(0)))
        .await?;
    accepted(&posted, "POSTED", false);
    refused(
        other.err().ok_or("advance consumed twice")?,
        500,
        STORAGE,
        "[422 aifina.ledger.invalid_telescopic_slice] invalid telescopic inputs: settle=7320000, open_amount=0, open_measure=0",
    );
    s.rejected_peer().await?;
    let refund = || fact(7, 2, |f| f["originalFactRef"] = json!(advance));
    s.rollback(INGEST, refund()).await?;
    let refunded = s.post(refund()).await?;
    let s = s.reopen().await?;
    s.cached(INGEST, capture(1), &posted, "POSTED").await?;
    s.cached(INGEST, refund(), &refunded, "POSTED").await?;
    let reference = source(&capture(1));
    s.pairs(
        &s.main,
        &reference,
        2,
        2,
        &[
            "RSBU/62.02/76.09/7320000",
            "MGMT/M.ADV_IN/M.AP/7320000",
            "RSBU/76.АВ/68.02/-1320000",
            "MGMT/M.VAT_REC/M.VAT_PAY/-1320000",
        ],
    )
    .await?;
    s.pairs(
        &s.main,
        &source(&refund()),
        3,
        3,
        &["RSBU/76.02/62.02/50000", "MGMT/M.AR/M.ADV_IN/50000"],
    )
    .await?;
    let db = s.db();
    db.expect("SELECT concat_ws('/',i.orig_amount_minor,i.open_amount_minor,i.orig_vat_minor,i.open_vat_minor,a.open_vat_minor)
        FROM fin_open_item i JOIN ru_vat_advance_ledger a ON a.open_item_id=i.id WHERE i.item_kind='AR_ADVANCE'",
        &["7320000/0/1320000/0/0"]).await?;
    db.expect("SELECT concat_ws('/',i.orig_amount_minor,i.open_amount_minor,i.currency) FROM fin_open_item i
        JOIN fin_journal_entry j ON j.org_id=i.org_id AND j.id=i.source_entry_id
        JOIN finbridge_inbox_fact f ON f.org_id=j.org_id AND f.posting_group_id=j.posting_group_id
        WHERE f.fact_kind='exposure.over_capture' AND i.item_kind='AP_BILL' AND i.status='OPEN'",&["7320000/7320000/RUB"]).await?;
    let corrections: i64 =
        sqlx::query_scalar(AssertSqlSafe(sql::RECLASSIFIED_SALE.replace('?', "$")))
            .bind(&reference)
            .bind(&advance)
            .bind(-7_320_000_i64)
            .bind(-1_320_000_i64)
            .fetch_one(&s.host.owner)
            .await?;
    assert_eq!(corrections, 1);
    let linked:i64=sqlx::query_scalar("SELECT count(*) FROM finbridge_posting_provenance p
        JOIN fin_journal_line l ON l.id=p.line_id AND l.org_id=p.org_id
        JOIN finbridge_posting_provenance orig ON orig.line_id=l.storno_of_line_id AND orig.org_id=p.org_id
        WHERE p.source_fact_ref=$1 AND orig.source_fact_ref=$2 AND l.is_red_storno AND l.amount_minor=-1320000")
        .bind(&reference).bind(&advance).fetch_one(&s.host.owner).await?;
    assert_eq!(linked, 4);
    assert_eq!(db.snapshot("ru_usn_kudir_entry").await?, income);
    db.expect(
        "SELECT concat_ws('/',income_gr4_minor,ytd_income_minor) FROM ru_usn_kudir_entry
        WHERE primary_doc_ref_text='FB-ORD'",
        &["6000000/28406020000"],
    )
    .await?;
    db.expect("SELECT concat_ws('/',tx_count,gross_amount_minor) FROM tax_threshold_state WHERE window_key='2026-Q2'",
        &["1/28406020000"]).await?;
    s.progress("3", "3").await
}
