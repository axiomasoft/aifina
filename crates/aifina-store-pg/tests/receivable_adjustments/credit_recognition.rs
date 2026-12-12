use super::*;
use aifina_testkit::finbridge::{AccountingSetup, SettlementSetup};
use signed_setup::SetupBus;

const DEFERRED: &[&str] = &[
    "RSBU/62.01/98.01/4",
    "MGMT/M.AR/M.DEFERRED_REV/4",
    "RSBU/98.01/68.02/1",
    "MGMT/M.DEFERRED_REV/M.VAT_PAY/1",
];
const IMMEDIATE: &[&str] = &[
    "RSBU/62.01/90.01.1/4",
    "MGMT/M.AR/M.REV/4",
    "RSBU/90.03/68.02/1",
    "MGMT/M.REV/M.VAT_PAY/1",
];
const REDUCE: &[&str] = &[
    "RSBU/62.01/98.01/-2",
    "MGMT/M.AR/M.DEFERRED_REV/-2",
    "RSBU/98.01/68.02/-1",
    "MGMT/M.DEFERRED_REV/M.VAT_PAY/-1",
];
const CANCEL: &[&str] = &["RSBU/62.01/98.01/-2", "MGMT/M.AR/M.DEFERRED_REV/-2"];
const REVERSE: &[&str] = &[
    "RSBU/62.01/98.01/-2",
    "MGMT/M.AR/M.DEFERRED_REV/-2",
    "RSBU/98.01/90.01.1/-1",
    "MGMT/M.DEFERRED_REV/M.REV/-1",
    "RSBU/98.01/90.01.1/-1",
    "MGMT/M.DEFERRED_REV/M.REV/-1",
];

fn shipment(deferred: bool, historical: bool) -> Value {
    fact(2, 0, |f| {
        let (id, doc) = if historical {
            ("inv_01JEF904A2B3C4D5E6F7G8H9JD", "9007199254741314")
        } else {
            ("inv_01JEF904A2B3C4D5E6F7G8H9JC", "9007199254741311")
        };
        change_identity(f, id);
        f["externalLegalDocId"] = json!(doc);
        f["money"]["amount"] = json!("0.04");
        f["advancePaymentRefs"] = json!([]);
        f["settledAdvanceRefs"] = json!([]);
        f["taxContext"]["vatRateCode"] = json!("VAT_22");
        if deferred {
            f["servicePeriod"] = json!({"startDate":"2026-04-01","endDate":"2026-06-30"});
        } else {
            f["servicePeriod"] = Value::Null;
            f["revenueRecognitionPolicy"] = json!("IMMEDIATE_ON_ISSUE");
        }
    })
}

fn credit(ship: &str, after: i64, doc: &str) -> Value {
    let (id, date) = match doc {
        "9007199254741312" => ("cn_01JEF960K6L7M8N9P0Q1R2S3TA", "2026-05-01"),
        "9007199254741313" => ("cn_01JEF960K6L7M8N9P0Q1R2S3TB", "2026-06-30"),
        "9007199254741315" => ("cn_01JEF960K6L7M8N9P0Q1R2S3TC", "2026-04-06"),
        _ => ("cn_01JEF960K6L7M8N9P0Q1R2S3TD", "2026-04-06"),
    };
    fact(3, after, |f| {
        change_identity(
            f,
            if after == 0 {
                "cn_01JEF960K6L7M8N9P0Q1R2S3TE"
            } else {
                id
            },
        );
        f["externalLegalDocId"] = json!(doc);
        f["originalFactRef"] = json!(ship);
        f["money"]["amount"] = json!("0.02");
        f["economicDate"] = json!(date);
        f["taxContext"]["vatRateCode"] = json!("VAT_22");
    })
}

impl Scenario {
    async fn balance(&self, ship: &str, expected: (i64, i64)) -> TestResult {
        let rows: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT gross_minor,vat_minor FROM finbridge_balance
            WHERE source_fact_ref=$1 AND currency='RUB' AND balance_kind='INVOICE'",
        )
        .bind(ship)
        .fetch_all(&self.host.owner)
        .await?;
        assert_eq!(rows, [expected]);
        Ok(())
    }

    async fn issue(&self, deferred: bool, historical: bool) -> TestResult<String> {
        let invoice = shipment(deferred, historical);
        let ship = source(&invoice);
        self.post(invoice).await?;
        self.pairs(
            &self.main,
            &ship,
            1,
            1,
            if deferred { DEFERRED } else { IMMEDIATE },
        )
        .await?;
        self.balance(&ship, (4, 1)).await?;
        SettlementSetup
            .install_rounding(
                &self.db(),
                &SetupBus(&self.host.bus),
                &self.host.ctx,
                self.signed_at,
                &self.pack,
                if historical { "HALF_UP" } else { "HALF_EVEN" },
            )
            .await?;
        Ok(ship)
    }

    async fn register(&self, ship: &str, cn: &str, mode: &str, expected: &str) -> TestResult {
        let stmt = format!(
            "WITH ukd(n,orig,g,v,base,tax,period,day) AS ({})
            SELECT concat_ws('/',n,orig,g,v,base,tax,period,day) FROM ukd",
            sql::CREDIT_REGISTER.replace('?', "$")
        );
        let rows: Vec<String> = sqlx::query_scalar(AssertSqlSafe(stmt))
            .bind(cn)
            .bind("22")
            .fetch_all(&self.host.owner)
            .await?;
        assert_eq!(rows, [expected]);
        let pins:Vec<String>=sqlx::query_scalar(
            "SELECT c.vat_rule_jcs::jsonb->>'rounding' FROM finbridge_inbox_fact c
             JOIN finbridge_inbox_fact i ON i.vat_rule_jcs=c.vat_rule_jcs AND i.org_id=c.org_id
             JOIN tax_pack_install p ON p.org_id=i.org_id AND p.content_sha256=$3 AND p.status='SUPERSEDED'
             WHERE c.source_fact_ref=$1 AND i.source_fact_ref=$2 AND i.vat_rule_jcs::jsonb->>'packSha256'=$3")
            .bind(cn).bind(ship).bind(&self.pack).fetch_all(&self.host.owner).await?;
        assert_eq!(pins, [mode]);
        Ok(())
    }

    async fn schedule(&self, expected: [i64; 3]) -> TestResult {
        let rows:Vec<(String,i64)>=sqlx::query_as(
            "SELECT recognition_date::text,pending_minor FROM finbridge_installment ORDER BY recognition_date")
            .fetch_all(&self.host.owner).await?;
        assert_eq!(
            rows,
            [
                ("2026-04-30".into(), expected[0]),
                ("2026-05-31".into(), expected[1]),
                ("2026-06-30".into(), expected[2])
            ]
        );
        Ok(())
    }
    async fn due(&self, ship: &str, date: &str, due: bool) -> TestResult {
        for expected in [
            if due {
                "RECOGNIZED"
            } else {
                "NO_PENDING_INSTALLMENT"
            },
            "NO_PENDING_INSTALLMENT",
            "NO_PENDING_INSTALLMENT",
        ] {
            let payload =
                json!({"invoice":ship,"date":date,"attempt":CommandReceiptId::generate()});
            let receipt = self.send(RECOGNIZE, payload).await?;
            accepted(&receipt, expected, false);
        }
        Ok(())
    }

    async fn totals(&self, ship: &str, recognized: bool) -> TestResult {
        let stmt = format!(
            "WITH totals(a,b,c,d,e,f,g) AS ({})
            SELECT concat_ws('/',a,b,c,d,e,f,g) FROM totals",
            sql::CREDIT_TOTALS.replace("?1", "$1")
        );
        let totals: String = sqlx::query_scalar(AssertSqlSafe(stmt))
            .bind(ship)
            .fetch_one(&self.host.owner)
            .await?;
        let (expected, adjustments) = if recognized {
            ("2/2/2/-2/-2/-2/0", "CANCELLED_STORNO/0/1")
        } else {
            ("0/0/0/0/0/0/0", "CANCELLED_STORNO/0/3")
        };
        assert_eq!(totals, expected);
        self.db()
            .expect(
                "SELECT concat_ws('/',status,recognized_net_minor,
            (SELECT sum(reduction_minor) FROM finbridge_schedule_adjustment))
            FROM finbridge_deferred_rev_schedule",
                &[adjustments],
            )
            .await?;
        let dates: &[&str] = if recognized {
            &[
                "2026-04-30/MGMT/1",
                "2026-04-30/NU/1",
                "2026-04-30/RSBU/1",
                "2026-06-30/MGMT/1",
                "2026-06-30/NU/1",
                "2026-06-30/RSBU/1",
            ]
        } else {
            &[]
        };
        self.db()
            .expect(
                "SELECT concat_ws('/',recognition_date,book_code,recognized_minor)
            FROM finbridge_recognition r WHERE EXISTS(SELECT FROM finbridge_posting_provenance l
            WHERE l.org_id=r.org_id AND l.source_fact_ref=r.source_fact_ref
            AND l.posting_group_id=r.posting_group_id) ORDER BY 1",
                dates,
            )
            .await
    }
    async fn finish_credit(&self, ship: &str, version: i64, expected: &[&str]) -> TestResult {
        let cn = source(&credit(ship, 2, "9007199254741313"));
        self.balance(ship, (0, 0)).await?;
        self.register(
            ship,
            &cn,
            "HALF_UP",
            "CN-P2/SHIP-PART/2/0/2/0/2026-Q2/2026-06-30",
        )
        .await?;
        self.pairs(&self.main, &cn, 3, version, expected).await?;
        self.progress("3", &version.to_string()).await
    }

    async fn close(&self, date: &str, hard: bool) -> Outcome {
        let (op, epoch) = if hard {
            ("ledger.period.hard_close", 2)
        } else {
            ("ledger.period.soft_close", 1)
        };
        self.owner(op,json!({"periodDate":date,"bookCode":"RSBU","expectedEpoch":epoch,"reason":"quarter completed"})).await
    }
}

async fn deferred(name: &'static str, recognized: bool) -> TestResult {
    let s = Scenario::new(name, Case::Usn).await?;
    let ship = s.issue(true, false).await?;
    s.schedule([1, 1, 1]).await?;
    if recognized {
        s.due(&ship, "2026-04-30", true).await?;
        s.schedule([0, 1, 1]).await?;
    }
    let first = || credit(&ship, 1, "9007199254741312");
    let second = || credit(&ship, 2, "9007199254741313");
    let a = s.post(first()).await?;
    let version = if recognized { 3 } else { 2 };
    s.pairs(&s.main, &source(&first()), 2, version, REDUCE)
        .await?;
    s.balance(&ship, (2, 0)).await?;
    s.register(
        &ship,
        &source(&first()),
        "HALF_UP",
        "CN-P1/SHIP-PART/2/1/1/1/2026-Q2/2026-05-01",
    )
    .await?;
    if recognized {
        s.schedule([0, 0, 1]).await?;
        s.due(&ship, "2026-05-31", false).await?;
        s.due(&ship, "2026-06-30", true).await?;
        s.schedule([0, 0, 0]).await?;
    } else {
        s.schedule([0, 1, 1]).await?;
    }
    s.interrupt(
        INGEST,
        second(),
        "INSERT ON finbridge_inbox_fact",
        "UPDATE finbridge_balance SET gross_minor=gross_minor-1 WHERE balance_kind='INVOICE'",
        STORAGE,
        "FinBridge row missing, stale or outside transaction scope",
    )
    .await?;
    let b = s.post(second()).await?;
    let (version, pairs) = if recognized {
        (5, REVERSE)
    } else {
        (3, CANCEL)
    };
    s.finish_credit(&ship, version, pairs).await?;
    s.schedule([0, 0, 0]).await?;
    s.totals(&ship, recognized).await?;
    let s = s.reopen().await?;
    s.cached(INGEST, first(), &a, "POSTED").await?;
    s.cached(INGEST, second(), &b, "POSTED").await?;
    s.due(&ship, "2026-06-30", false).await?;
    s.finish_credit(&ship, version, pairs).await?;
    s.pairs(&s.main, &ship, 1, 1, DEFERRED).await?;
    s.totals(&ship, recognized).await?;
    if recognized {
        s.reversals(&ship, &["2026-04-05/12", "2026-04-30/4", "2026-06-30/4"])
            .await?;
        s.isolation(&ship, [36, 3, 6, 1]).await?;
    } else {
        s.reversals(&ship, &["2026-04-05/12"]).await?;
    }
    Ok(())
}

#[tokio::test]
async fn credits_before_recognition_cancel_all_three_shares() -> TestResult {
    deferred("unearned", false).await
}
#[tokio::test]
async fn credits_reverse_only_sealed_due_installments() -> TestResult {
    deferred("earned", true).await
}

#[tokio::test]
async fn immediate_credit_exhausts_the_invoice_across_subscribers() -> TestResult {
    let s = Scenario::new("immediate", Case::Usn).await?;
    let ship = s.issue(false, false).await?;
    let first = credit(&ship, 1, "9007199254741312");
    let cn = source(&first);
    s.post(first).await?;
    s.balance(&ship, (2, 0)).await?;
    s.pairs(
        &s.main,
        &cn,
        2,
        2,
        &[
            "RSBU/62.01/90.01.1/-2",
            "MGMT/M.AR/M.REV/-2",
            "RSBU/90.03/68.02/-1",
            "MGMT/M.REV/M.VAT_PAY/-1",
        ],
    )
    .await?;
    s.register(
        &ship,
        &cn,
        "HALF_UP",
        "CN-P1/SHIP-PART/2/1/1/1/2026-Q2/2026-05-01",
    )
    .await?;
    let terminal = |after| credit(&ship, after, "9007199254741313");
    let (winner, peer) = s
        .race(s.send(INGEST, terminal(2)), s.other(terminal(0)))
        .await?;
    accepted(&winner, "POSTED", false);
    let excess = "[422 aifina.ledger.invalid_telescopic_slice] invalid telescopic inputs: settle=2, open_amount=0, open_measure=0";
    refused(peer.err().ok_or("over-credit")?, 500, STORAGE, excess);
    s.rejected_peer().await?;
    let before = s.state().await?;
    refused(
        s.other(terminal(0))
            .await
            .err()
            .ok_or("over-credit retry")?,
        500,
        STORAGE,
        excess,
    );
    assert_eq!(s.state().await?, before);
    s.db()
        .expect("SELECT count(*)::text FROM finbridge_installment", &["0"])
        .await?;
    s.db().expect("SELECT count(*)::text FROM cmd_receipt WHERE command_type='finbridge.ingest' AND status='COMPLETED'",&["3"]).await?;
    let s = s.reopen().await?;
    s.cached(INGEST, terminal(2), &winner, "POSTED").await?;
    s.pairs(&s.main, &ship, 1, 1, IMMEDIATE).await?;
    s.reversals(&ship, &["2026-04-05/12"]).await?;
    s.finish_credit(&ship, 3, &["RSBU/62.01/90.01.1/-2", "MGMT/M.AR/M.REV/-2"])
        .await
}

#[tokio::test]
async fn quarter_close_precedes_credit_and_preserves_even_rounding() -> TestResult {
    let s = Scenario::new("closed_quarter", Case::ClosedQuarter).await?;
    let ship = s.issue(false, true).await?;
    for day in ["2026-04-30", "2026-05-31", "2026-06-30"] {
        s.close(day, false).await?;
        if day != "2026-06-30" {
            s.close(day, true).await?;
        }
    }
    let first = || credit(&ship, 1, "9007199254741315");
    let second = || credit(&ship, 2, "9007199254741316");
    let (_, posted) = s
        .race(s.close("2026-06-30", true), s.send(INGEST, first()))
        .await?;
    let a = posted?;
    accepted(&a, "POSTED", false);
    s.db()
        .expect(
            "SELECT period_id||'/'||lock_status||'/'||lock_epoch FROM fin_period_lock
        WHERE book_code='RSBU' ORDER BY 1",
            &[
                "2026-04/HARD_CLOSED/3",
                "2026-05/HARD_CLOSED/3",
                "2026-06/HARD_CLOSED/3",
                "2026-07/OPEN/1",
            ],
        )
        .await?;
    s.balance(&ship, (2, 1)).await?;
    s.register(
        &ship,
        &source(&first()),
        "HALF_EVEN",
        "CN-E1/SHIP-EVEN/2/0/2/0/2026-Q3/2026-07-01",
    )
    .await?;
    s.pairs(
        &s.main,
        &source(&first()),
        2,
        2,
        &["RSBU/91.02/62.01/2", "MGMT/M.OPEX/M.AR/2"],
    )
    .await?;
    let b = s.post(second()).await?;
    s.balance(&ship, (0, 0)).await?;
    let s = s.reopen().await?;
    s.cached(INGEST, first(), &a, "POSTED").await?;
    s.cached(INGEST, second(), &b, "POSTED").await?;
    s.pairs(&s.main, &ship, 1, 1, IMMEDIATE).await?;
    s.pairs(
        &s.main,
        &source(&second()),
        3,
        3,
        &[
            "RSBU/91.02/62.01/2",
            "MGMT/M.OPEX/M.AR/2",
            "RSBU/68.02/91.01/1",
            "MGMT/M.VAT_PAY/M.REV/1",
        ],
    )
    .await?;
    s.register(
        &ship,
        &source(&second()),
        "HALF_EVEN",
        "CN-E2/SHIP-EVEN/2/1/1/1/2026-Q3/2026-07-01",
    )
    .await?;
    s.reversals(&ship, &[]).await?;
    s.progress("3", "3").await
}
