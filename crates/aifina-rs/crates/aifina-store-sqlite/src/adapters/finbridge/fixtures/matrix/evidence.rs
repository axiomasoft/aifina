use super::*;

impl<D: Database, F: AccountingSetup> Matrix<'_, D, F> {
    pub(super) async fn admission(&self) -> Result {
        let payment = self.fact(0, |f| f["money"]["amount"] = json!("0.01"));
        let mut tenant = self.ctx.clone();
        tenant.tenant_id = aifina_core::TenantId::generate();
        let mut org = self.ctx.clone();
        org.org_id = aifina_core::OrgId::generate();
        let mut role = self.ctx.clone();
        role.active_role_id = "owner".into();
        for ctx in [tenant, org, role] {
            assert_eq!(
                self.svc
                    .inspect(self.read, &ctx, json!({}))
                    .await
                    .err()
                    .ok_or("expected the signed operation to be refused")?
                    .status,
                403
            );
            assert_eq!(
                self.svc
                    .dispatch(self.bus, &ctx, INGEST, payment.clone())
                    .await
                    .err()
                    .ok_or("expected the signed operation to be refused")?
                    .status,
                403
            );
        }
        let mut body: Value =
            serde_json::from_str(payment["body"].as_str().ok_or("missing body")?)?;
        body["money"]["amount"] = json!("0.02");
        let bad = signed_payload(&SigningKey::from_bytes(&[14; 32]), 0, &body);
        assert_eq!(
            self.command(INGEST, bad)
                .await
                .err()
                .ok_or("expected the signed operation to be refused")?
                .code,
            "aifina.finbridge.signature"
        );
        for (proof, outcome) in [
            (
                signed_payload(&self.key, 0, &body),
                "aifina.finbridge.digest_mismatch",
            ),
            (
                self.fact(0, |f| f["money"]["amount"] = json!("10000000000000.00")),
                "REFUSED_GL_RANGE",
            ),
        ] {
            let r = self.command(INGEST, proof.clone()).await?;
            assert_eq!(r.data["outcome"], outcome);
            assert_eq!(r.data["evidence"], proof);
        }
        assert!(self.inspect(json!({})).await?.is_null());
        Ok(())
    }
    pub(super) async fn balance(&self, reference: &str, kind: &str, g: i64, v: i64) -> Result {
        self.db.expect(&format!("SELECT gross_minor||'/'||vat_minor FROM finbridge_balance WHERE source_fact_ref='{reference}' AND currency='RUB' AND balance_kind='{kind}'"),&[&format!("{g}/{v}")]).await
    }
    pub(super) async fn lot(
        &self,
        reference: &str,
        g: i64,
        open: i64,
        v: i64,
        remaining: i64,
    ) -> Result {
        self.balance(reference, "LOT", open, remaining).await?;
        self.db.expect(&format!("SELECT i.orig_amount_minor||'/'||i.open_amount_minor||'/'||a.orig_vat_minor||'/'||a.open_vat_minor FROM finbridge_inbox_fact f
         JOIN fin_journal_entry j ON j.org_id=f.org_id AND j.posting_group_id=f.posting_group_id AND j.book_code='RSBU'
         JOIN fin_open_item i ON i.org_id=j.org_id AND i.source_entry_id=j.id AND i.source_document_id=j.document_id
         JOIN ru_vat_advance_ledger a ON a.org_id=i.org_id AND a.open_item_id=i.id AND a.open_vat_minor=i.open_vat_minor
         JOIN ru_vat_sales_book b ON b.org_id=a.org_id AND b.vat_invoice_id=a.vat_invoice_id AND b.corrects_row_id IS NULL AND b.kvo_code='02'
         JOIN ru_vat_book_line_rate r ON r.org_id=b.org_id AND r.sales_book_id=b.id AND r.base_minor={g}-{v} AND r.vat_minor={v}
         WHERE f.source_fact_ref='{reference}' AND b.sales_gross_minor={g} AND i.orig_vat_minor={v} AND b.source_entry_id=COALESCE(i.vat_entry_id,i.source_entry_id)
         AND (i.vat_entry_id IS NULL)=({v}=0) AND i.vat_rate_num=22 AND i.vat_rate_den=122 AND i.vat_rounding_mode='HALF_UP'"), &[&format!("{g}/{open}/{v}/{remaining}")]).await
    }
    pub(super) async fn credit_register(
        &self,
        credit: &str,
        invoice: &str,
        rate: &str,
        expected: &str,
    ) -> Result {
        let sql = super::super::sql::CREDIT_REGISTER
            .replace("?1", &format!("'{credit}'"))
            .replace("?2", &format!("'{rate}'"));
        self.db.expect(&format!("WITH ukd(n,orig,g,v,base,tax,period,day) AS ({sql}) SELECT n||'/'||orig||'/'||g||'/'||v||'/'||base||'/'||tax||'/'||period||'/'||day FROM ukd"),&[expected]).await?;
        self.db.expect(&format!("SELECT CAST(count(*) AS TEXT) FROM finbridge_inbox_fact c JOIN finbridge_inbox_fact i ON i.vat_rule_jcs=c.vat_rule_jcs AND i.org_id=c.org_id WHERE c.source_fact_ref='{credit}' AND i.source_fact_ref='{invoice}'"), &["1"]).await
    }
    pub(super) async fn registers(
        &self,
        ship: &str,
        zero_allocation: &str,
        positive_allocation: &str,
    ) -> Result {
        self.db.expect("SELECT (SELECT count(*) FROM ru_vat_sales_book)||'/'||(SELECT count(*) FROM ru_vat_purchase_book)||'/'||(SELECT count(*) FROM ru_vat_book_line_rate)||'/'||(SELECT count(*) FROM ru_vat_invoice)", &["5/2/7/4"]).await?;
        self.db
            .expect(
                &include_str!("matrix_books.sql")
                    .replace("?1", self.ctx.tenant_id.as_str())
                    .replace("?2", self.ctx.org_id.as_str())
                    .replace("?3", zero_allocation)
                    .replace("?4", positive_allocation),
                &[
                    "ALLOCATION/POSITIVE/122/22/SHIP-1 от 2026-04-05",
                    "ALLOCATION/ZERO/1/0/no deduction",
                    "PURCHASE/18/CN-1/56/46/10/22",
                    "PURCHASE/22/FB-2/122/100/22/22/122",
                    "SALES/01/SHIP-1/123/101/22/22",
                    "SALES/02/FB-1/1/1/0/22/122",
                    "SALES/02/FB-2/-122/-100/-22/22/122",
                    "SALES/02/FB-2/122/100/22/22/122",
                    "SALES/21/FB-2/122/100/22/22/122",
                ],
            )
            .await?;
        self.db.expect("SELECT col_7a_shipment_sf_ref FROM ru_vat_purchase_book WHERE kvo_code='22' AND deductible_vat_minor=22", &["SHIP-1 от 2026-04-05"]).await?;
        let rows=self.db.rows("SELECT write_off_reason FROM fin_settlement_batch WHERE batch_kind='WRITE_OFF' AND vat_deduction_entry_id IS NULL").await?;
        assert_eq!(rows.len(), 1);
        let observation: Value = serde_json::from_str(&rows[0])?;
        assert_eq!(observation["invoiceFactRef"], ship);
        assert_eq!(observation["observeFrom"], "2026-04-07");
        assert_eq!(observation["observeUntil"], "2031-04-07");
        let group = observation["observationGroupId"]
            .as_str()
            .ok_or("missing observationGroupId")?;
        self.db.expect(&format!("SELECT CAST(count(*) AS TEXT) FROM finbridge_fact_posting_group m JOIN finbridge_inbox_fact f ON f.source_fact_ref=m.source_fact_ref AND f.org_id=m.org_id WHERE m.posting_group_id='{group}' AND f.posting_group_id<>m.posting_group_id AND f.fact_kind='write_off.recorded'"), &["1"]).await?;
        let cash = if self.svc.simplified_tax {
            &[
                "FB-1/2026-04-02/1/0",
                "FB-2/2026-04-03/100/0",
                "RF-1/2026-04-10/-1/0",
            ][..]
        } else {
            &[]
        };
        self.db.expect("SELECT k.primary_doc_ref_text||'/'||k.operation_date||'/'||k.income_gr4_minor||'/'||k.expense_gr5_minor FROM ru_usn_kudir_entry k JOIN fin_entry_seal s ON s.entry_id=k.source_entry_id AND s.org_id=k.org_id JOIN tax_event t ON t.id=k.tax_event_id AND t.org_id=k.org_id AND t.event_status='COMMITTED' WHERE k.currency_code='RUB' ORDER BY 1",cash).await
    }

    async fn threshold(&self) -> Result<(i64, i64)> {
        let rows=self.db.rows("SELECT tx_count||'/'||gross_amount_minor FROM tax_threshold_state WHERE window_key='2026-Q2'").await?;
        let [row] = rows.as_slice() else {
            return Err("ambiguous Q2 threshold".into());
        };
        let (count, gross) = row
            .split_once('/')
            .ok_or("missing separator in evidence row")?;
        Ok((count.parse()?, gross.parse()?))
    }

    pub(super) async fn maximum(&mut self) -> Result {
        let ordinary = |m: &Self| {
            m.fact(0, |f| {
                change_identity(f, "pay_01JEF901A2B3C4D5E6F7G8H9JB");
                f["externalLegalDocId"] = json!("9007199254741214");
            })
        };
        let opening = self.threshold().await?;
        if self.svc.simplified_tax {
            assert_eq!(opening, (3, 28_400_020_100));
            self.db.execute(super::super::sql::JULY_CASH).await?;
            let july = self.fact(0, |f| {
                change_identity(f, "pay_01JEF901A2B3C4D5E6F7G8H9J3");
                f["money"]["amount"] = json!("1.22");
                f["externalLegalDocId"] = json!("9007199254741210");
                f["economicDate"] = json!("2026-07-01");
            });
            self.post(july, &[("51", "62.02", 122), ("76.АВ", "68.02", 22)])
                .await?;
            self.check_income("FB-4", "2026-07-01", 100, 28_400_020_200)
                .await?;
            self.check_july_threshold().await?;
            assert_eq!(self.threshold().await?, opening);
        }
        let reference = self
            .post(
                ordinary(self),
                &[("51", "62.02", 7_320_000), ("76.АВ", "68.02", 1_320_000)],
            )
            .await?;
        self.lot(&reference, 7_320_000, 7_320_000, 1_320_000, 1_320_000)
            .await?;
        self.db.expect(&format!("SELECT CAST(count(*) AS TEXT) FROM finbridge_fact_posting_group WHERE source_fact_ref='{reference}'"),&["1"]).await?;
        self.deliver(&ordinary(self), "DUPLICATE").await?;
        self.check_income("FB-ORD", "2026-04-02", 6_000_000, 28_406_020_001)
            .await?;
        let ordinary_threshold = self.threshold().await?;

        let split = |m: &Self| {
            m.fact(0, |f| {
                change_identity(f, "pay_01JEF901A2B3C4D5E6F7G8H9J9");
                f["money"]["amount"] = json!("9999999999999.99");
                f["externalLegalDocId"] = json!("9007199254741211");
            })
        };
        let capture = split(self);
        self.stale(&capture,"fin_journal_entry","UPDATE fin_period_lock SET lock_status='SOFT_CLOSED',lock_epoch=lock_epoch+1 WHERE org_id=NEW.org_id AND period_id='2026-04' AND book_code='RSBU' AND lock_status='OPEN'","period").await?;
        let before = self.state().await?;
        for (op, table, predicate) in [
            (
                "INSERT",
                "fin_posting_group",
                "EXISTS(SELECT 1 FROM fin_posting_group g WHERE g.source_document_id=NEW.source_document_id)",
            ),
            ("INSERT", "finbridge_inbox_fact", "TRUE"),
            (
                "INSERT",
                "finbridge_fact_posting_group",
                "EXISTS(SELECT 1 FROM finbridge_fact_posting_group m WHERE m.source_fact_ref=NEW.source_fact_ref)",
            ),
            (
                "INSERT",
                "finbridge_posting_provenance",
                "EXISTS(SELECT 1 FROM finbridge_inbox_fact f WHERE f.source_fact_ref=NEW.source_fact_ref AND f.posting_group_id<>NEW.posting_group_id)",
            ),
            ("UPDATE", "finbridge_stream", "TRUE"),
        ] {
            let (install, drop) = self.trigger(op, table, predicate, None);
            self.db.execute(&install).await?;
            let result = self.command(INGEST, capture.clone()).await;
            self.db.execute(&drop).await?;
            let e = result
                .err()
                .ok_or("expected the signed operation to be refused")?;
            assert!(e.detail.contains("matrix rollback"), "{table}: {e:?}");
            let actual = self.state().await?;
            for ((table, rows), (_, want)) in actual.iter().zip(&before) {
                assert_eq!(rows, want, "rollback failed for {table}");
            }
        }
        let reference = self
            .post(
                capture,
                &[
                    ("51", "62.02", 999_999_999_999_999),
                    ("76.АВ", "68.02", 180_327_868_852_459),
                ],
            )
            .await?;
        self.check_income(
            "FB-MAX",
            "2026-04-02",
            819_672_131_147_540,
            819_700_537_167_541,
        )
        .await?;
        self.lot(
            &reference,
            999_999_999_999_999,
            999_999_999_999_999,
            180_327_868_852_459,
            180_327_868_852_459,
        )
        .await?;
        self.db.expect(&format!("SELECT CAST(count(*) AS TEXT) FROM finbridge_fact_posting_group WHERE source_fact_ref='{reference}'"),&["2"]).await?;
        self.replay_split(&reference, split(self)).await?;
        let (ordinary_income, maximum_income) = if self.svc.simplified_tax {
            (6_000_000, 819_672_131_147_540)
        } else {
            (7_320_000, 999_999_999_999_999)
        };
        // Both later-dated sealed cash movements still belong to this live reporting window.
        assert_eq!(
            [ordinary_threshold, self.threshold().await?],
            [
                (opening.0 + 1, opening.1 + ordinary_income),
                (opening.0 + 2, opening.1 + ordinary_income + maximum_income)
            ],
            "live Q2 threshold (count, RUB minor) after ordinary and split captures"
        );
        if self.svc.simplified_tax {
            self.check_july_threshold().await?;
            self.db.expect("SELECT t.status FROM tax_threshold_state t JOIN tax_event e
                ON e.filing_unit_id=t.filing_unit_id AND e.org_id=t.org_id AND e.reporting_period=t.window_key
                JOIN ru_usn_kudir_entry k ON k.org_id=e.org_id AND k.tax_event_id=e.id
                WHERE k.primary_doc_ref_text='FB-MAX' AND t.breached_at_ms=e.recorded_at_ms", &["BREACHED"]).await?;
        }
        Ok(())
    }
    async fn check_july_threshold(&self) -> Result {
        self.db
            .expect(
                "SELECT tx_count||'/'||gross_amount_minor||'/'||status FROM tax_threshold_state
            WHERE window_key='2026-Q3' AND breached_at_ms IS NULL",
                &["1/28400020200/BELOW"],
            )
            .await
    }
    async fn check_income(&self, number: &str, day: &str, net: i64, ytd: i64) -> Result {
        let expected = if self.svc.simplified_tax {
            vec![format!("{net}/{ytd}")]
        } else {
            vec![]
        };
        let rows=self.db.rows(&format!("SELECT k.income_gr4_minor||'/'||k.ytd_income_minor FROM ru_usn_kudir_entry k
         JOIN tax_event e ON e.org_id=k.org_id AND e.id=k.tax_event_id AND e.filing_unit_id=k.filing_unit_id
         JOIN fin_entry_seal seal ON seal.org_id=k.org_id AND seal.entry_id=k.source_entry_id AND seal.sealed_at<=e.recorded_at_ms
         JOIN finbridge_inbox_fact f ON f.org_id=e.org_id AND f.tenant_id=e.tenant_id AND e.idempotency_key=f.source_fact_ref||':tax'
         JOIN fin_open_item i ON i.source_entry_id=k.source_entry_id AND i.org_id=k.org_id
         JOIN ru_vat_advance_ledger a ON a.open_item_id=i.id AND a.org_id=i.org_id
         JOIN ru_vat_invoice v ON v.id=a.vat_invoice_id AND v.tax_event_id=k.tax_event_id AND v.org_id=k.org_id
         WHERE k.primary_doc_ref_text='{number}' AND k.operation_date='{day}' AND e.economic_date=k.operation_date AND e.event_status='COMMITTED' AND k.currency_code='RUB' AND k.expense_gr5_minor=0")).await?;
        assert_eq!(rows, expected);
        Ok(())
    }
    pub(super) async fn shipment_links(&self, invoice: &str, tiny: &str, card: &str) -> Result {
        let doc=self.db.rows(&format!("SELECT j.document_id FROM finbridge_inbox_fact f JOIN fin_journal_entry j ON j.posting_group_id=f.posting_group_id AND j.book_code='RSBU' WHERE f.source_fact_ref='{invoice}'")).await?;
        let invoice_sql = " FROM ru_vat_invoice WHERE number='SHIP-1'";
        self.db
            .expect(
                &format!("SELECT line_5a_shipping_docs_jcs{invoice_sql}"),
                &[&canonicalize_jcs_string(
                    &json!([{"documentId":doc[0],"number":"SHIP-1","date":"2026-04-05"}]),
                )?],
            )
            .await?;
        let mut payments: Vec<Value> = serde_json::from_str(
            &self
                .db
                .rows(&format!("SELECT line_5_payment_docs_jcs{invoice_sql}"))
                .await?[0],
        )?;
        payments.sort_by_key(|row| row["number"].as_str().map(str::to_owned));
        assert_eq!(payments.len(), 2);
        let mut links = vec![];
        for (row, (reference, num, day, minor)) in payments.iter().zip([
            (tiny, "FB-1", "2026-04-02", "1"),
            (card, "FB-2", "2026-04-03", "122"),
        ]) {
            let ids=self.db.rows(&format!("SELECT i.source_document_id||'/'||v.id FROM fin_open_item i JOIN ru_vat_advance_ledger a ON a.open_item_id=i.id JOIN ru_vat_invoice v ON v.id=a.vat_invoice_id WHERE v.number='{num}'")).await?;
            let (document, advance) = ids[0]
                .split_once('/')
                .ok_or("missing separator in evidence row")?;
            assert_eq!(
                row,
                &json!({"documentId":document,"advanceInvoiceId":advance,"sourceFactRef":reference,"number":num,"date":day,"gross":{"minor":minor,"currency":"RUB"}})
            );
            links.push(json!({"advanceSfNo":num,"advanceSfDate":day}));
        }
        self.db
            .expect(
                &format!("SELECT line_5b_advance_sf_jcs{invoice_sql}"),
                &[&canonicalize_jcs_string(&links)?],
            )
            .await?;
        self.db
            .expect(
                "SELECT col_11a_advance_sf_line5b FROM ru_vat_sales_book WHERE kvo_code='01'",
                &["FB-1 от 2026-04-02; FB-2 от 2026-04-03"],
            )
            .await
    }
    fn trigger(
        &self,
        op: &str,
        table: &str,
        predicate: &str,
        write: Option<&str>,
    ) -> (String, String) {
        if D::PG {
            let action = write.unwrap_or("RAISE EXCEPTION 'matrix rollback'");
            (
                format!(
                    "CREATE FUNCTION fail_matrix() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF {predicate} THEN {action}; END IF; RETURN NEW; END $$; CREATE TRIGGER reject_matrix BEFORE {op} ON {table} FOR EACH ROW EXECUTE FUNCTION fail_matrix()"
                ),
                format!("DROP TRIGGER reject_matrix ON {table}; DROP FUNCTION fail_matrix()"),
            )
        } else {
            let action = write.unwrap_or("SELECT RAISE(ABORT,'matrix rollback')");
            (
                format!(
                    "CREATE TRIGGER reject_matrix BEFORE {op} ON {table} WHEN {predicate} BEGIN {action}; END"
                ),
                "DROP TRIGGER reject_matrix".into(),
            )
        }
    }

    pub(super) async fn stale(
        &self,
        fact: &Value,
        table: &str,
        statement: &str,
        reason: &str,
    ) -> Result {
        let before = self.state().await?;
        let (install, drop) = self.trigger("INSERT", table, "TRUE", Some(statement));
        self.db.execute(&install).await?;
        let result = self.command(INGEST, fact.clone()).await;
        self.db.execute(&drop).await?;
        let err = result
            .err()
            .ok_or("expected the signed operation to be refused")?;
        assert!(
            format!("{} {}", err.code, err.detail)
                .to_lowercase()
                .contains(reason),
            "{err:?}"
        );
        assert_eq!(self.state().await?, before);
        Ok(())
    }
    async fn state(&self) -> Result<Vec<(&str, Vec<String>)>> {
        let receipt = if D::PG {
            "cmd_receipt"
        } else {
            "local_cmd_receipt"
        };
        let mut state = self.accounting_state().await?;
        for table in [
            "finbridge_stream",
            "finbridge_delivery",
            if D::PG {
                "sys_outbox"
            } else {
                "_aifina_authority_state"
            },
            receipt,
        ] {
            state.push((table, self.db.snapshot(table).await?));
        }
        Ok(state)
    }
    pub(super) async fn accounting_state(&self) -> Result<Vec<(&'static str, Vec<String>)>> {
        let mut state = Vec::new();
        for table in [
            "fin_period_lock",
            "fin_posting_group",
            "fin_journal_sequence",
            "fin_storno_ceiling",
            "fin_group_anchor",
            "fin_tax_period_lock",
            "rpt_rollup_account_day",
            "rpt_rollup_analytic_month",
            "rpt_rollup_corr_month",
            "fin_journal_entry",
            "fin_journal_line",
            "fin_journal_corr_pair",
            "fin_entry_seal",
            "fin_open_item",
            "fin_settlement_batch",
            "fin_settlement_leg",
            "finbridge_economic_identity",
            "finbridge_quarantine",
            "finbridge_inbox_fact",
            "finbridge_fact_posting_group",
            "finbridge_posting_provenance",
            "finbridge_balance",
            "finbridge_installment",
            "finbridge_deferred_rev_schedule",
            "finbridge_recognition",
            "finbridge_schedule_adjustment",
            "tax_event",
            "tax_ledger_entry",
            "tax_entry_tag",
            "tax_threshold_state",
            "ru_usn_kudir_entry",
            "ru_vat_invoice",
            "ru_vat_sales_book",
            "ru_vat_purchase_book",
            "ru_vat_book_line_rate",
            "ru_vat_deduction_cap",
            "ru_vat_advance_ledger",
            "ru_vat_advance_clear",
        ] {
            state.push((table, self.db.snapshot(table).await?));
        }
        Ok(state)
    }
}
