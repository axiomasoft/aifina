//! Independent tax views and ordered before/after evidence for the cash journal.
use super::*;
use aifina_ports::{QueryRequest, SemanticQuery};

impl Cash {
    pub(super) async fn thresholds(&self, q2: &str) -> TestResult {
        self.db()
            .expect(
                "SELECT window_key||'/'||tx_count||'/'||gross_amount_minor||'/'||status
             FROM tax_threshold_state t WHERE
             (status='BELOW' AND breached_at_ms IS NULL) OR
             (status='BREACHED' AND breached_at_ms=(
                SELECT e.recorded_at_ms FROM tax_event e JOIN ru_usn_kudir_entry k
                ON e.org_id=k.org_id AND e.id=k.tax_event_id
                WHERE k.primary_doc_ref_text='FB-MAX' AND e.event_status='COMMITTED'
                AND e.filing_unit_id=t.filing_unit_id AND e.reporting_period=t.window_key))
             ORDER BY window_key",
                &[q2, "2026-Q3/1/28400020200/BELOW"],
            )
            .await
    }

    pub(super) async fn dated(&self, count: i64, dated: &str) -> TestResult {
        let result = self
            .host
            .query
            .execute(
                &self.host.ctx,
                QueryRequest {
                    view_key: "tax.evaluate_thresholds".into(),
                    filters: json!({"asOfDate":"2026-04-02"}),
                    limit: 10,
                    cursor: None,
                },
            )
            .await?;
        let rows: Vec<_> = result
            .data
            .as_array()
            .ok_or("threshold history")?
            .iter()
            .filter(|r| r["windowKey"] == "2026-Q2")
            .collect();
        let [row] = rows.as_slice() else {
            return Err("ambiguous April history".into());
        };
        assert_eq!(row["txCount"], count);
        assert_eq!(row["gross"], json!({"minor":dated,"currency":"RUB"}));
        assert_eq!(row["status"], "BELOW");
        Ok(())
    }

    pub(super) async fn final_amounts(&self) -> TestResult {
        self.thresholds("2026-Q2/5/819700537167640/BREACHED")
            .await?;
        // The combined gross exceeds a single Money. Read the actual net
        // book lines and their dated YTD without constructing that gross.
        self.db().expect(
            "SELECT count(*)||'/'||sum(income_gr4_minor)||'/'||sum(expense_gr5_minor)
             FROM ru_usn_kudir_entry WHERE currency_code='RUB' AND operation_date BETWEEN '2026-04-01' AND '2026-06-30'",
            &["5/819672137147640/0"]).await?;
        self.db()
            .expect(
                "SELECT primary_doc_ref_text||'/'||ytd_income_minor FROM ru_usn_kudir_entry
             WHERE operation_date='2026-04-02' ORDER BY id",
                &[
                    "FB-1/28400020001",
                    "FB-ORD/28406020001",
                    "FB-MAX/819700537167541",
                ],
            )
            .await?;
        let unit: String = sqlx::query_scalar(
            "SELECT filing_unit_id FROM tax_threshold_state WHERE window_key='2026-Q2'",
        )
        .fetch_one(&self.host.owner)
        .await?;
        let book = self
            .host
            .query
            .execute(
                &self.host.ctx,
                QueryRequest {
                    view_key: "tax.usn.kudir".into(),
                    filters: json!({"filingUnitId":unit,"period":"2026-Q2"}),
                    cursor: None,
                    limit: 10,
                },
            )
            .await?;
        let entries = book.data.as_array().ok_or("missing cash book")?;
        let expected = [
            ("FB-1", "2026-04-02", "1"),
            ("FB-ORD", "2026-04-02", "6000000"),
            ("FB-MAX", "2026-04-02", "819672131147540"),
            ("FB-2", "2026-04-03", "100"),
            ("RF-1", "2026-04-10", "-1"),
        ];
        assert_eq!(entries.len(), expected.len());
        for (row, (document, date, minor)) in entries.iter().zip(expected) {
            assert_eq!(row["primaryDocRef"], document);
            assert_eq!(row["operationDate"], date);
            assert_eq!(row["incomeGr4"], json!({"minor":minor,"currency":"RUB"}));
            assert_eq!(row["expenseGr5"], json!({"minor":"0","currency":"RUB"}));
        }
        Ok(())
    }

    // Only transport and its command-side evidence may change on a new cursor.
    pub(super) async fn state(&self, transport: bool) -> TestResult<Vec<(&'static str, String)>> {
        let mut tables = vec![
            "fin_journal_sequence",
            "fin_posting_group",
            "fin_entry_seal",
            "fin_journal_entry",
            "fin_journal_line",
            "fin_journal_corr_pair",
            "fin_group_anchor",
            "fin_open_item",
            "finbridge_inbox_fact",
            "finbridge_balance",
            "finbridge_fact_posting_group",
            "finbridge_posting_provenance",
            "fin_period_lock",
            "tax_event",
            "tax_ledger_entry",
            "tax_entry_tag",
            "tax_threshold_state",
            "ru_usn_kudir_entry",
            "ru_vat_invoice",
            "ru_vat_sales_book",
            "ru_vat_book_line_rate",
            "ru_vat_advance_ledger",
            "rpt_rollup_account_day",
            "rpt_rollup_analytic_month",
            "rpt_rollup_corr_month",
        ];
        if transport {
            tables.extend([
                "finbridge_stream",
                "finbridge_delivery",
                "finbridge_quarantine",
                "finbridge_economic_identity",
                "cmd_receipt",
                "sys_outbox",
                "sys_tenant_sync_seq",
                "sync_entity_changelog",
            ]);
        }
        let mut rows = Vec::new();
        for table in tables {
            let contents = self.db().snapshot(table).await?;
            rows.push((table, aifina_core::jcs_sha256_hex(&contents)?));
        }
        Ok(rows)
    }
}
