use super::*;
use aifina_core::canonicalize_jcs_string;
use std::collections::BTreeMap;

impl Clearing {
    // Transport may advance on a new delivery. An aborted command or cached
    // receipt must also preserve the stream, command lease, outbox and sync log.
    pub(super) async fn state(
        &self,
        transport: bool,
    ) -> TestResult<BTreeMap<&'static str, Vec<String>>> {
        let db = self.db();
        let mut rows = BTreeMap::new();
        for table in [
            "fin_posting_group",
            "fin_journal_sequence",
            "fin_entry_seal",
            "fin_journal_entry",
            "fin_journal_line",
            "fin_journal_corr_pair",
            "fin_group_anchor",
            "fin_storno_ceiling",
            "rpt_rollup_account_day",
            "rpt_rollup_analytic_month",
            "rpt_rollup_corr_month",
            "fin_open_item",
            "fin_settlement_batch",
            "fin_settlement_leg",
            "finbridge_inbox_fact",
            "finbridge_balance",
            "finbridge_fact_posting_group",
            "finbridge_posting_provenance",
            "finbridge_deferred_rev_schedule",
            "finbridge_installment",
            "finbridge_recognition",
            "finbridge_schedule_adjustment",
            "tax_event",
            "tax_ledger_entry",
            "tax_entry_tag",
            "tax_threshold_state",
            "ru_vat_invoice",
            "ru_vat_sales_book",
            "ru_vat_book_line_rate",
            "ru_vat_advance_ledger",
            "ru_vat_deduction_cap",
            "ru_vat_purchase_book",
            "ru_vat_advance_clear",
        ] {
            rows.insert(table, db.snapshot(table).await?);
        }
        if transport {
            for table in [
                "fin_period_lock",
                "tax_period_lock",
                "fin_tax_period_lock",
                "finbridge_stream",
                "finbridge_delivery",
                "finbridge_economic_identity",
                "finbridge_quarantine",
                "cmd_receipt",
                "sys_outbox",
                "sys_tenant_sync_seq",
                "sync_entity_changelog",
            ] {
                rows.insert(table, db.snapshot(table).await?);
            }
        }
        Ok(rows)
    }

    pub(super) async fn positions(&self, expected: &[(i64, i64, i64, i64)]) -> TestResult {
        let rows: Vec<(i64,i64,i64,i64)> = sqlx::query_as(
            "SELECT i.orig_amount_minor,i.open_amount_minor,i.orig_vat_minor,i.open_vat_minor
             FROM finbridge_inbox_fact f
             JOIN finbridge_balance x USING(tenant_id,org_id,source_fact_ref)
             JOIN fin_journal_entry j ON j.org_id=f.org_id AND j.posting_group_id=f.posting_group_id
             JOIN fin_entry_seal z ON z.org_id=j.org_id AND z.entry_id=j.id
             JOIN fin_open_item i ON i.org_id=j.org_id AND i.source_entry_id=j.id AND i.source_document_id=j.document_id
             JOIN ru_vat_advance_ledger a ON a.org_id=i.org_id AND a.open_item_id=i.id AND a.party_id=i.party_id
             JOIN ru_vat_invoice v ON v.org_id=a.org_id AND v.id=a.vat_invoice_id AND v.invoice_date=i.economic_date
             JOIN tax_event t ON t.org_id=v.org_id AND t.id=v.tax_event_id AND t.source_doc_id=j.document_id
             JOIN ru_vat_sales_book s ON s.org_id=v.org_id AND s.vat_invoice_id=v.id AND s.filing_unit_id=t.filing_unit_id
             JOIN tax_rule r ON r.org_id=t.org_id AND r.id=f.vat_rule_jcs::jsonb->>'ruleVersionId'
             WHERE f.tenant_id=$1 AND f.org_id=$2 AND f.fact_kind='payment.captured'
               AND j.book_code='RSBU' AND j.idempotency_key=f.source_fact_ref AND z.sealed_at=j.posted_at
               AND i.item_kind='AR_ADVANCE' AND i.book_code='RSBU' AND i.currency='RUB'
               AND i.vat_rate_num=22 AND i.vat_rate_den=122 AND i.vat_rounding_mode='HALF_UP'
               AND r.rate_num=22 AND r.rate_den=122 AND r.rounding_mode='HALF_UP'
               AND x.balance_kind='LOT' AND x.gross_minor=i.open_amount_minor AND x.vat_minor=i.open_vat_minor
               AND a.orig_vat_minor=i.orig_vat_minor AND a.open_vat_minor=i.open_vat_minor
               AND v.invoice_kind='ADVANCE_ASCHF' AND v.gross_minor=i.orig_amount_minor AND v.vat_minor=i.orig_vat_minor
               AND s.kvo_code='02' AND s.corrects_row_id IS NULL AND s.sales_gross_minor=i.orig_amount_minor
               AND s.source_entry_id=j.id AND ((v.number='FB-1' AND i.vat_entry_id IS NULL)
                 OR (v.number='FB-2' AND i.vat_entry_id=j.id))
               AND t.tenant_id=f.tenant_id AND t.idempotency_key=f.source_fact_ref||':tax'
               AND t.reporting_basis_minor=i.orig_amount_minor AND t.taxability_reason='TAXABLE'
               AND t.event_status='COMMITTED' AND t.pack_sha256=$3 AND f.vat_rule_jcs::jsonb->>'packSha256'=$3
             ORDER BY v.number")
            .bind(self.host.ctx.tenant_id.as_str()).bind(self.host.ctx.org_id.as_str())
            .bind(&self.pack).fetch_all(&self.host.owner).await?;
        assert_eq!(rows, expected);
        Ok(())
    }

    pub(super) async fn debt(&self, remaining: i64) -> TestResult {
        let rows: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT i.orig_amount_minor,i.open_amount_minor FROM fin_open_item i
             JOIN doc_header h ON h.org_id=i.org_id AND h.id=i.source_document_id
             WHERE h.number='SHIP-1' AND i.item_kind='AR_INVOICE' AND i.currency='RUB'",
        )
        .fetch_all(&self.host.owner)
        .await?;
        assert_eq!(rows, [(123, remaining)]);
        Ok(())
    }

    pub(super) async fn links(&self) -> TestResult {
        let (docs,line,col):(String,String,String)=sqlx::query_as(
            "SELECT v.line_5_payment_docs_jcs,v.line_5b_advance_sf_jcs,b.col_11a_advance_sf_line5b
             FROM ru_vat_invoice v JOIN tax_event t ON t.org_id=v.org_id AND t.id=v.tax_event_id
             JOIN ru_vat_sales_book b ON b.org_id=v.org_id AND b.vat_invoice_id=v.id
             JOIN fin_journal_entry j ON j.org_id=v.org_id AND j.id=b.source_entry_id AND j.document_id=t.source_doc_id
             JOIN fin_entry_seal z ON z.org_id=j.org_id AND z.entry_id=j.id
             WHERE v.number='SHIP-1' AND v.invoice_kind='SHIPMENT_UPD1' AND b.kvo_code='01'
               AND b.sales_gross_minor=123 AND b.vat_22_minor=22 AND b.base_22_minor=101
               AND t.idempotency_key=$1||':tax' AND t.event_status='COMMITTED'")
            .bind(&self.shipment).fetch_one(&self.host.owner).await?;
        assert_eq!(
            line,
            canonicalize_jcs_string(&json!([
                {"advanceSfNo":"FB-1","advanceSfDate":"2026-04-02"},
                {"advanceSfNo":"FB-2","advanceSfDate":"2026-04-03"}
            ]))?
        );
        assert_eq!(col, "FB-1 от 2026-04-02; FB-2 от 2026-04-03");
        let mut payments: Vec<Value> = serde_json::from_str(&docs)?;
        payments.sort_by_key(|row| row["number"].as_str().map(str::to_owned));
        assert_eq!(payments.len(), 2);
        for (index, number, date, minor) in [
            (0, "FB-1", "2026-04-02", "1"),
            (1, "FB-2", "2026-04-03", "122"),
        ] {
            let (doc, invoice): (String, String) = sqlx::query_as(
                "SELECT t.source_doc_id,v.id FROM ru_vat_invoice v
                 JOIN tax_event t ON t.org_id=v.org_id AND t.id=v.tax_event_id
                 WHERE v.number=$1 AND t.idempotency_key=$2||':tax'",
            )
            .bind(number)
            .bind(
                self.refs[index]["sourceFactRef"]
                    .as_str()
                    .ok_or("payment reference")?,
            )
            .fetch_one(&self.host.owner)
            .await?;
            assert_eq!(
                payments[index],
                json!({"documentId":doc,"advanceInvoiceId":invoice,
                "sourceFactRef":self.refs[index]["sourceFactRef"],"number":number,"date":date,
                "gross":{"minor":minor,"currency":"RUB"}})
            );
        }
        Ok(())
    }

    async fn pairs(&self, reference: &str, expected: &[&str]) -> TestResult {
        let query = format!(
            "WITH pairs(book,dr,cr,n) AS ({}) SELECT book||'/'||dr||'/'||cr||'/'||n FROM pairs",
            sql::EXPOSURE_PAIRS.replace("?1", "$1")
        );
        let mut actual: Vec<String> = sqlx::query_scalar(AssertSqlSafe(query))
            .bind(reference)
            .fetch_all(&self.host.owner)
            .await?;
        actual.sort_unstable();
        assert_eq!(actual, expected);
        Ok(())
    }

    async fn allocation_history(&self) -> TestResult {
        for (leg, cursor, version, lines) in [(0, 10405, 4, 4), (1, 10406, 5, 8)] {
            let reference = source(&self.allocation(cursor - 1, leg));
            for (at, effect, count) in [
                (cursor - 1, version, 0),
                (cursor, version - 1, 0),
                (cursor, version, lines),
            ] {
                let view = self.svc.inspect(&self.host.query,&self.actor(),json!({
                    "sourceFactRef":reference,"cursor":at.to_string(),"effectVersion":effect.to_string()
                })).await?.data;
                let rows = view["lines"].as_array().ok_or("missing allocation lines")?;
                assert_eq!(rows.len(), count);
                for line in rows {
                    assert_eq!(line["cursor_seq"], cursor.to_string());
                }
            }
        }
        Ok(())
    }

    pub(super) async fn cleared(&self) -> TestResult {
        self.positions(&[(1, 0, 0, 0), (122, 0, 22, 0)]).await?;
        self.debt(0).await?;
        self.links().await?;
        self.allocation_history().await?;
        self.pairs(
            &source(&self.allocation(10404, 0)),
            &["MGMT/M.ADV_IN/M.AR/1", "RSBU/62.02/62.01/1"],
        )
        .await?;
        self.pairs(
            &source(&self.allocation(10405, 1)),
            &[
                "MGMT/M.ADV_IN/M.AR/122",
                "MGMT/M.VAT_PAY/M.VAT_REC/22",
                "RSBU/62.02/62.01/122",
                "RSBU/68.02/76.АВ/22",
            ],
        )
        .await?;
        // Use the shared matrix query with PG binds for both original allocations.
        let books = include_str!(
            "../../../aifina-store-sqlite/src/adapters/finbridge/fixtures/matrix/matrix_books.sql"
        )
        .replace("'?1'", "$1")
        .replace("'?2'", "$2")
        .replace("'?3'", "$3")
        .replace("'?4'", "$4");
        let rows: Vec<String> = sqlx::query_scalar(AssertSqlSafe(books))
            .bind(self.host.ctx.tenant_id.as_str())
            .bind(self.host.ctx.org_id.as_str())
            .bind(source(&self.allocation(10404, 0)))
            .bind(source(&self.allocation(10405, 1)))
            .fetch_all(&self.host.owner)
            .await?;
        assert_eq!(
            rows,
            [
                "ALLOCATION/POSITIVE/122/22/SHIP-1 от 2026-04-05",
                "ALLOCATION/ZERO/1/0/no deduction",
                "PURCHASE/22/FB-2/122/100/22/22/122",
                "SALES/01/SHIP-1/123/101/22/22",
                "SALES/02/FB-1/1/1/0/22/122",
                "SALES/02/FB-2/122/100/22/22/122",
            ]
        );
        self.db().expect(
            "SELECT gross_minor||'/'||vat_minor FROM finbridge_balance WHERE balance_kind='ALLOCATION'
             ORDER BY gross_minor",&["1/0","122/22"]).await?;
        self.db()
            .expect("SELECT count(*)::text FROM ru_vat_purchase_book", &["1"])
            .await
    }

    pub(super) async fn restored(&self) -> TestResult {
        self.positions(&[(1, 1, 0, 0), (122, 122, 22, 22)]).await?;
        self.debt(123).await?;
        self.links().await?;
        self.pairs(
            &source(&self.reversal(10408, 0)),
            &["MGMT/M.ADV_IN/M.AR/-1", "RSBU/62.02/62.01/-1"],
        )
        .await?;
        self.pairs(
            &source(&self.reversal(10409, 1)),
            &[
                "MGMT/M.ADV_IN/M.AR/-122",
                "MGMT/M.VAT_REC/M.VAT_PAY/22",
                "RSBU/62.02/62.01/-122",
                "RSBU/76.АВ/68.02/22",
            ],
        )
        .await?;
        self.db().expect(
            "SELECT gross_minor||'/'||vat_minor FROM finbridge_balance WHERE balance_kind='ALLOCATION'",
            &["0/0","0/0"]).await?;
        self.db().expect(
            "SELECT d.number||'/'||l.delta_amount_minor||'/'||l.delta_vat_minor||'/'||
                CASE WHEN b.vat_deduction_entry_id IS NULL AND sale.id IS NULL THEN 'gross'
                  WHEN sale.kvo_code='21' AND sale.sales_gross_minor=122 AND sale.vat_22_minor=22
                    AND z.entry_id=sale.source_entry_id THEN 'restored' END
             FROM fin_settlement_batch b JOIN fin_settlement_batch orig ON orig.org_id=b.org_id AND orig.id=b.reversal_of_batch_id
             JOIN fin_journal_entry j ON j.org_id=b.org_id AND j.id=b.clearing_entry_id AND j.reversal_of_id=orig.clearing_entry_id
             JOIN fin_settlement_leg l ON l.org_id=b.org_id AND l.batch_id=b.id AND l.leg_role='CREDIT_SETTLEMENT'
             JOIN fin_open_item i ON i.org_id=l.org_id AND i.id=l.open_item_id
             JOIN doc_header d ON d.org_id=i.org_id AND d.id=i.source_document_id
             LEFT JOIN ru_vat_sales_book sale ON sale.org_id=b.org_id AND sale.source_entry_id=b.vat_deduction_entry_id
             LEFT JOIN fin_entry_seal z ON z.org_id=b.org_id AND z.entry_id=sale.source_entry_id
             WHERE b.batch_kind='UNALLOCATION' AND j.is_red_storno ORDER BY d.number",
            &["FB-1/1/0/gross","FB-2/122/22/restored"]).await?;
        self.db()
            .expect(
                "SELECT count(*)::text FROM ru_vat_sales_book WHERE kvo_code='21'",
                &["1"],
            )
            .await?;
        self.db()
            .expect(
                "SELECT count(*)::text FROM finbridge_inbox_fact f
                 JOIN fin_journal_entry j ON j.org_id=f.org_id AND j.posting_group_id=f.posting_group_id
                 JOIN fin_settlement_batch b ON b.org_id=j.org_id AND b.clearing_entry_id=j.id
                 JOIN fin_settlement_leg l ON l.org_id=b.org_id AND l.batch_id=b.id AND l.leg_role='CREDIT_SETTLEMENT'
                 JOIN fin_open_item i ON i.org_id=l.org_id AND i.id=l.open_item_id
                 JOIN fin_journal_entry cash ON cash.org_id=i.org_id AND cash.id=i.source_entry_id
                 JOIN finbridge_inbox_fact c ON c.org_id=f.org_id AND c.tenant_id=f.tenant_id
                   AND c.posting_group_id=cash.posting_group_id AND c.fact_kind='payment.captured'
                   AND c.vat_rule_jcs=f.vat_rule_jcs
                 WHERE f.fact_kind IN ('allocation.applied','allocation.reversed')",
                &["4"],
            )
            .await
    }

    pub(super) async fn refunded(&self) -> TestResult {
        self.positions(&[(1, 0, 0, 0), (122, 0, 22, 0)]).await?;
        self.debt(123).await?;
        self.db().expect(
            "SELECT v.number||'/'||b.kvo_code||'/'||b.purchase_gross_minor||'/'||b.deductible_vat_minor||'/'||
               coalesce(b.col_7a_shipment_sf_ref,'refund')
             FROM ru_vat_purchase_book b JOIN ru_vat_invoice v ON v.org_id=b.org_id AND v.id=b.vat_invoice_id
             JOIN fin_settlement_leg l ON l.org_id=b.org_id AND l.id=b.allocation_key
             JOIN fin_settlement_batch s ON s.org_id=b.org_id AND s.id=l.batch_id AND s.vat_deduction_entry_id=b.source_entry_id
             JOIN fin_entry_seal z ON z.org_id=b.org_id AND z.entry_id=b.source_entry_id ORDER BY 1",
            &["FB-2/22/122/22/SHIP-1 от 2026-04-05","FB-2/22/122/22/refund"]).await?;
        let missing: i64 = sqlx::query_scalar(AssertSqlSafe(
            include_str!("../../../aifina-client-bridge/src/core/finbridge_settlement_pairs.sql")
                .replace("?1", "$1"),
        ))
        .bind(true)
        .fetch_one(&self.host.owner)
        .await?;
        assert_eq!(missing, 0);
        Ok(())
    }
}
