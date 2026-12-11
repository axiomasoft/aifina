use super::*;

impl<D: Database, F: AccountingSetup> Matrix<'_, D, F> {
    pub(super) async fn settlements(&mut self) -> Result {
        let cash = self.fact(0, |f| {
            f["money"]["amount"] = json!("0.01");
            f["cursorSeq"] = json!("10401");
        });
        let tiny = source(&cash);
        let orphan = self.fact(7, |f| {
            f["money"]["amount"] = json!("0.01");
        });
        let parked = self.deliver(&orphan, "QUARANTINED").await?;
        let mut cash = cash;
        cash["after"] = json!(self.after.to_string());
        self.post(cash, &[("51", "62.02", 1)]).await?;
        self.lot(&tiny, 1, 1, 0, 0).await?;
        for outcome in ["POSTED", "ALREADY_RESOLVED"] {
            let r = self
                .command(
                    REPLAY,
                    json!({"opening":parked,"attempt":CommandReceiptId::generate()}),
                )
                .await?;
            assert_eq!(r.data["outcome"], outcome);
        }
        self.version += 1;
        self.postings(&source(&orphan), &[("76.02", "62.02", 1)])
            .await?;
        assert_eq!(self.inspect(json!({})).await?["openings"], json!([]));
        let card = self
            .post(
                second_capture(&self.key, self.after),
                &[("57.03", "62.02", 122), ("76.АВ", "68.02", 22)],
            )
            .await?;
        self.lot(&card, 122, 122, 22, 22).await?;
        let refs = [
            json!({"sourceFactRef":tiny,"docNo":"FB-1","docDate":"2026-04-02","settledGrossMinor":"1","vatRateCode":"VAT_22_122"}),
            json!({"sourceFactRef":card,"docNo":"FB-2","docDate":"2026-04-03","settledGrossMinor":"122","vatRateCode":"VAT_22_122"}),
        ];
        let deferred = self.svc.simplified_tax;
        let invoice = |m: &Self, changed| -> Result<Value> {
            let p = invoice_fact(&m.key, true, deferred, &refs, m.after, changed);
            let mut f: Value =
                serde_json::from_str(p["body"].as_str().ok_or("missing invoice body")?)?;
            if deferred {
                f["servicePeriod"] = json!({"startDate":"2026-04-01","endDate":"2026-04-30"});
            }
            f.as_object_mut()
                .ok_or("missing invoice facts")?
                .remove("digest");
            Ok(signed_fact(&m.key, m.after, 2, |body| {
                *body = f;
            }))
        };
        let rev = if deferred { "98.01" } else { "90.01.1" };
        let vat = if deferred { "98.01" } else { "90.03" };
        let ship = self
            .post(
                invoice(self, false)?,
                &[("62.01", rev, 123), (vat, "68.02", 22)],
            )
            .await?;
        self.balance(&ship, "INVOICE", 123, 22).await?;
        self.shipment_links(&ship, &tiny, &card).await?;
        let mut allocations = Vec::new();
        for (index, n, t) in [(0, 1, 0), (1, 122, 22)] {
            let mut pairs = vec![("62.02", "62.01", n)];
            if t > 0 {
                pairs.push(("68.02", "76.АВ", t));
            }
            let reference = self
                .post(
                    allocation_fact(&self.key, &refs, &ship, self.after, index),
                    &pairs,
                )
                .await?;
            self.balance(&reference, "ALLOCATION", n, t).await?;
            allocations.push(reference);
        }
        self.lot(&tiny, 1, 0, 0, 0).await?;
        self.lot(&card, 122, 0, 22, 0).await?;
        self.deliver(&invoice(self, false)?, "DUPLICATE").await?;
        self.deliver(&invoice(self, true)?, "QUARANTINED").await?;
        assert_eq!(
            self.inspect(json!({})).await?["openings"][0]["quarantine_reason_code"],
            "VAT_HINT_MISMATCH"
        );
        for (i, applied) in allocations.iter().enumerate() {
            let pairs = if i == 0 {
                vec![("62.02", "62.01", -1)]
            } else {
                vec![("62.02", "62.01", -122), ("76.АВ", "68.02", 22)]
            };
            self.post(reversal_fact(&self.key, applied, self.after, i), &pairs)
                .await?;
            self.balance(applied, "ALLOCATION", 0, 0).await?;
        }
        self.lot(&tiny, 1, 1, 0, 0).await?;
        self.lot(&card, 122, 122, 22, 22).await?;
        let refund = |m: &Self| {
            m.fact(1, |f| {
                f["money"]["amount"] = json!("0.01");
                f["economicDate"] = json!("2026-04-10");
                f["originalFactRef"] = json!(tiny);
            })
        };
        let returned = self.post(refund(self), &[("62.02", "51", 1)]).await?;
        if self.svc.simplified_tax {
            let history = format!("SELECT k.id||'/'||e.id||'/'||k.source_entry_id AS evidence,
                k.entry_category||'/'||k.income_gr4_minor||'/'||k.ytd_income_minor AS amounts,f.cursor_seq
                FROM finbridge_inbox_fact f JOIN tax_event e ON e.tenant_id=f.tenant_id AND e.org_id=f.org_id
                  AND e.idempotency_key=f.source_fact_ref||':tax' AND e.event_status='COMMITTED'
                JOIN ru_usn_kudir_entry k ON k.org_id=e.org_id AND k.tax_event_id=e.id AND k.filing_unit_id=e.filing_unit_id
                JOIN fin_entry_seal s ON s.org_id=k.org_id AND s.entry_id=k.source_entry_id AND s.sealed_at<=e.recorded_at_ms
                WHERE f.source_fact_ref IN ('{tiny}','{card}','{returned}')");
            self.db
                .expect(
                    &format!("SELECT amounts FROM ({history}) h ORDER BY cursor_seq"),
                    &[
                        "CASH_INCOME/1/28400020001",
                        "CASH_INCOME/100/28400020101",
                        "REFUND_INCOME_STORNO/-1/28400020100",
                    ],
                )
                .await?;
            let evidence = format!("SELECT evidence FROM ({history}) h ORDER BY cursor_seq");
            let before = self.db.rows(&evidence).await?;
            self.deliver(&refund(self), "DUPLICATE").await?;
            assert_eq!(self.db.rows(&evidence).await?, before);
        }
        self.lot(&tiny, 1, 0, 0, 0).await?;
        let correction = self.fact(8, |f| {
            f["originalFactRef"] = json!(card);
            f["money"]["amount"] = json!("1.22");
        });
        let reclassified = self
            .post(
                correction,
                &[("62.02", "76.09", 122), ("76.АВ", "68.02", -22)],
            )
            .await?;
        self.lot(&card, 122, 0, 22, 0).await?;
        let sql = super::super::sql::RECLASSIFIED_SALE
            .replace("?1", &format!("'{reclassified}'"))
            .replace("?2", &format!("'{card}'"))
            .replace("?3", "-122")
            .replace("?4", "-22");
        self.db
            .expect(
                &format!("WITH counts(n) AS ({sql}) SELECT CAST(n AS TEXT) FROM counts"),
                &["1"],
            )
            .await?;
        let credit = self.fact(3, |f| {
            f["originalFactRef"] = json!(ship);
            f["money"]["amount"] = json!("0.56");
            f["taxContext"]["vatRateCode"] = json!("VAT_22");
        });
        self.stale(
            &credit,
            "finbridge_inbox_fact",
            "UPDATE finbridge_balance SET gross_minor=gross_minor-1 WHERE balance_kind='INVOICE'",
            "stale",
        )
        .await?;
        let cn = self
            .post(credit, &[("62.01", rev, -56), (vat, "68.02", -10)])
            .await?;
        self.balance(&ship, "INVOICE", 67, 12).await?;
        self.credit_register(
            &cn,
            &ship,
            "22",
            "CN-1/SHIP-1/56/10/46/10/2026-Q2/2026-04-06",
        )
        .await?;
        if deferred {
            self.recognize(&ship).await?;
        }
        let write = self.fact(4, |f| {
            f["originalFactRef"] = json!(ship);
            f["money"]["amount"] = json!("0.67");
        });
        for (directions, sensitive) in [("*", false), ("dir_01J00000000000000000000002", true)] {
            let mut ctx = self.ctx.clone();
            ctx.visible_direction_ids = directions.into();
            ctx.read_sensitive = sensitive;
            assert_eq!(
                self.svc
                    .dispatch(self.bus, &ctx, INGEST, write.clone())
                    .await
                    .err()
                    .ok_or("expected the signed operation to be refused")?
                    .status,
                403
            );
        }
        self.post(write, &[("91.02", "62.01", 67), ("007", "000.OB", 67)])
            .await?;
        self.discrepancy(&tiny).await?;
        self.registers(&ship, &allocations[0], &allocations[1])
            .await
    }

    async fn recognize(&mut self, ship: &str) -> Result {
        self.db
            .expect(
                "SELECT recognition_date||'/'||pending_minor FROM finbridge_installment",
                &["2026-04-30/55"],
            )
            .await?;
        let cutoff = json!({"sourceFactRef":ship,"cursor":self.after,"effectVersion":self.version});
        let previous = self.inspect(cutoff.clone()).await?;
        self.recognize_once(ship, "2026-04-30").await?;
        assert_eq!(self.inspect(cutoff).await?["lines"], previous["lines"]);
        self.db
            .expect(
                include_str!("matrix_recognition.sql"),
                &[
                    "MGMT/55/M.DEFERRED_REV/M.REV/55/0",
                    "NU/55/98.01/90.01.1/55/55",
                    "RSBU/55/98.01/90.01.1/55/55",
                ],
            )
            .await?;
        self.db.expect("SELECT status||'/'||recognized_net_minor||'/'||pending_minor FROM finbridge_deferred_rev_schedule JOIN finbridge_installment USING(org_id,source_fact_ref)", &["COMPLETED/55/0"]).await?;
        Ok(())
    }
    async fn discrepancy(&mut self, tiny: &str) -> Result {
        let group=self.db.rows(&format!("SELECT g.payload FROM fin_posting_group g JOIN finbridge_inbox_fact f ON f.posting_group_id=g.id WHERE f.source_fact_ref='{tiny}'")).await?;
        let mut memo: Value = serde_json::from_str(&group[0])?;
        let posting = &mut memo["posting"];
        posting["occurredOn"] = json!("2026-04-12");
        posting["economicDate"] = json!("2026-04-12");
        for entry in posting["entries"]
            .as_array_mut()
            .ok_or("missing posting entries")?
        {
            for leg in entry["lines"]
                .as_array_mut()
                .ok_or("missing posting lines")?
            {
                for key in ["amount", "baseAmount"] {
                    leg["leg"][key]["minor"] = json!("4");
                }
            }
            entry["pairs"][0]["baseAmount"]["minor"] = json!("4");
        }
        let receipt = owner(
            self.bus,
            &self.owner,
            "ledger.post_manual_memo",
            posting.clone(),
        )
        .await?;
        let entry = receipt["aggregateId"]
            .as_str()
            .ok_or("missing posting aggregate ID")?;
        let aggregate = "exp_01JEF966K6L7M8N9P0Q1R2S3TB";
        let org = &self.ctx.org_id;
        let account = "bnk_01J00000000000000000000002";
        let settings = self
            .db
            .rows(&format!(
                "SELECT settings FROM core_organization WHERE id='{org}'"
            ))
            .await?;
        let ledger=self.db.rows(&format!("SELECT v.account_id FROM fin_journal_line l JOIN fin_account_version v ON v.id=l.account_version_id WHERE l.entry_id='{entry}' AND l.side='debit'")).await?;
        let mut settings: Value = serde_json::from_str(&settings[0])?;
        settings["bankLedgerAccounts"] = json!({account:&ledger[0]});
        self.db
            .execute(&format!(
                "UPDATE core_organization SET settings='{}' WHERE id='{org}'",
                canonicalize_jcs_string(&settings)?
            ))
            .await?;
        let sql = super::super::sql::DISCREPANCY_FIXTURE
            .replace("?1", "'bnk_01J00000000000000000000008'")
            .replace("?2", "'2026-04-12'")
            .replace("?3", "TRUE")
            .replace("?4", &format!("'{aggregate}'"))
            .replace("?5", &format!("'{}'", "1".repeat(64)))
            .replace("?6", &format!("'{entry}'"))
            .replace("?7", "3");
        self.db.execute(&sql).await?;
        let balance_sql = crate::adapters::finbridge::fixtures::sql::SPOT_BALANCE
            .replace("?1", &format!("'{org}'"))
            .replace("?2", "'RSBU'")
            .replace("?3", "'51'")
            .replace("?4", "'RUB'")
            .replace("?5", "'2026-04-12'");
        let balance_sql = balance_sql.trim().trim_end_matches(';');
        self.db.execute(&format!("WITH gl(n,bu,nu,currency,currencies) AS ({balance_sql}) INSERT INTO bnk_daily_balance(org_id,id,account_id,balance_date,currency_code,opening_minor,inflow_minor,outflow_minor,closing_minor,gl_closing_minor,movement_variance_minor,variance_minor,status)
           SELECT '{org}','bnk_01J00000000000000000000009','{account}','2026-04-12','RUB',n-4,3,0,n-1,n,0,-1,'GAP_DETECTED' FROM gl")).await?;
        let fact = self.fact(9, |f| {
            change_identity(f, aggregate);
            f["money"]["amount"] = json!("0.01");
        });
        self.post(fact, &[("76.19", "62.01", 1)]).await?;
        Ok(())
    }
    pub(super) async fn historical(&mut self) -> Result {
        let advance = self.fact(0, |f| {
            change_identity(f, "pay_01JEF901A2B3C4D5E6F7G8H9JA");
            f["money"]["amount"] = json!("0.04");
            f["economicDate"] = json!("2025-12-15");
            f["externalLegalDocId"] = json!("9007199254741212");
            f["taxContext"]["vatRateCode"] = json!("VAT_20_120_ARCHIVE_2025");
        });
        let adv = self
            .post(advance, &[("51", "62.02", 4), ("76.АВ", "68.02", 1)])
            .await?;
        let invoice=self.fact(2,|f|{
            change_identity(f,"inv_01JEF904A2B3C4D5E6F7G8H9JA");
            f["money"]["amount"]=json!("0.04");f["economicDate"]=json!("2025-12-15");
            f["externalLegalDocId"]=json!("9007199254741213");f["taxContext"]["vatRateCode"]=json!("VAT_20_ARCHIVE_2025");
            f["advancePaymentRefs"]=json!([adv]); f["settledAdvanceRefs"]=json!([{"docDate":"2025-12-15","docNo":"ADV-20","sourceFactRef":adv,"settledGrossMinor":"4","vatRateCode":"VAT_20_120_ARCHIVE_2025"}]);
            f["revenueRecognitionPolicy"]=json!("IMMEDIATE_ON_ISSUE"); f["servicePeriod"]=Value::Null;
        });
        let ship = self
            .post(invoice, &[("62.01", "90.01.1", 4), ("90.03", "68.02", 1)])
            .await?;
        let pin = self
            .db
            .rows(&format!(
                "SELECT vat_rule_jcs FROM finbridge_inbox_fact WHERE source_fact_ref='{ship}'"
            ))
            .await?;
        let pinned: Value = serde_json::from_str(&pin[0])?;
        assert_eq!(pinned["rate"], json!({"num":20,"den":120}));
        assert_eq!(pinned["rounding"], "HALF_UP");
        self.db.expect("SELECT v.number||'/'||b.kvo_code||'/'||b.col_14a_pre2026_base_minor||'/'||b.col_17a_pre2026_vat20_minor FROM ru_vat_sales_book b JOIN ru_vat_invoice v ON v.id=b.vat_invoice_id WHERE b.vat_period='2025-Q4' ORDER BY 1",&["ADV-20/02/3/1","SHIP-20/01/3/1"]).await?;
        let close = |epoch| json!({"periodDate":"2025-12-31","bookCode":"RSBU","expectedEpoch":epoch,"reason":"year complete"});
        let stale = owner(self.bus, &self.owner, "ledger.period.soft_close", close(2))
            .await
            .err()
            .ok_or("expected the signed operation to be refused")?;
        assert!(stale.to_string().contains("epoch"), "{stale}");
        for (command, epoch) in [
            ("ledger.period.soft_close", 1),
            ("ledger.period.hard_close", 2),
        ] {
            owner(self.bus, &self.owner, command, close(epoch)).await?;
        }
        self.balance(&ship, "INVOICE", 4, 1).await?;
        self.db
            .execute("UPDATE tax_pack_install SET status='SUPERSEDED' WHERE status='ACTIVE'")
            .await?;
        for (aggregate, document, remaining, vat, number) in [
            (
                "cn_01JEF960K6L7M8N9P0Q1R2S3T6",
                "9007199254741301",
                2,
                1,
                "CN-20",
            ),
            (
                "cn_01JEF960K6L7M8N9P0Q1R2S3T7",
                "9007199254741302",
                0,
                0,
                "CN-20B",
            ),
        ] {
            let credit = self.fact(3, |f| {
                change_identity(f, aggregate);
                f["originalFactRef"] = json!(ship);
                f["money"]["amount"] = json!("0.02");
                f["externalLegalDocId"] = json!(document);
                f["taxContext"]["vatRateCode"] = json!("VAT_20_ARCHIVE_2025");
            });
            let mut pairs = vec![("91.02", "62.01", 2)];
            if vat > 0 {
                pairs.push(("68.02", "91.01", vat));
            }
            let cn = self.post(credit, &pairs).await?;
            self.balance(&ship, "INVOICE", remaining, 0).await?;
            let expected = format!(
                "{number}/SHIP-20/2/{vat}/{}/{vat}/2026-Q2/2026-04-06",
                2 - vat
            );
            self.credit_register(&cn, &ship, "20", &expected).await?;
        }
        Ok(())
    }
}
