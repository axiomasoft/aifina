use super::*;
use aifina_core::{BusinessDate, CurrencyCode, Money, RoundingMode, jcs_sha256_hex};
use aifina_tax::domain::{pack::PackData, quote::rule_hash};
use std::collections::BTreeSet;

type State = BTreeMap<&'static str, Vec<String>>;
type Line = (String, String, String);

impl Capture {
    // A re-export may append transport evidence but must preserve every accounting row.
    pub(super) async fn accounting(&self) -> TestResult<State> {
        let mut rows = State::new();
        for table in [
            "fin_posting_group",
            "fin_journal_sequence",
            "fin_entry_seal",
            "fin_journal_entry",
            "fin_journal_line",
            "fin_journal_corr_pair",
            "fin_open_item",
            "fin_group_anchor",
            "fin_storno_ceiling",
            "rpt_rollup_account_day",
            "rpt_rollup_analytic_month",
            "rpt_rollup_corr_month",
            "finbridge_inbox_fact",
            "finbridge_economic_identity",
            "finbridge_balance",
            "finbridge_fact_posting_group",
            "finbridge_posting_provenance",
            "finbridge_quarantine",
            "finbridge_deferred_rev_schedule",
            "tax_event",
            "tax_ledger_entry",
            "tax_entry_tag",
            "tax_threshold_state",
            "ru_usn_kudir_entry",
            "ru_vat_invoice",
            "ru_vat_sales_book",
            "ru_vat_book_line_rate",
            "ru_vat_advance_ledger",
            "ru_vat_deduction_cap",
            "ru_vat_purchase_book",
            "ru_vat_advance_clear",
        ] {
            rows.insert(table, self.db().snapshot(table).await?);
        }
        Ok(rows)
    }

    pub(super) async fn state(&self) -> TestResult<State> {
        let mut rows = self.accounting().await?;
        // Direct PgCommandBus claims its lease inside the same transaction. Even
        // IN_PROGRESS must disappear on rollback. HTTP uses a separate TX1.
        for table in [
            "fin_period_lock",
            "tax_period_lock",
            "fin_tax_period_lock",
            "finbridge_stream",
            "finbridge_delivery",
            "cmd_receipt",
            "sys_outbox",
            "sys_tenant_sync_seq",
            "sync_entity_changelog",
        ] {
            rows.insert(table, self.db().snapshot(table).await?);
        }
        Ok(rows)
    }

    pub(super) async fn verify(&self, receipt: &CommandReceipt, duplicate: bool) -> TestResult {
        let e = self.expected;
        let counts = self.accounting().await?;
        for (table, size) in [
            ("finbridge_inbox_fact", 1),
            ("finbridge_balance", 1),
            ("fin_posting_group", e.groups),
            ("finbridge_fact_posting_group", e.groups),
            ("fin_entry_seal", 2 * e.groups),
            ("fin_journal_entry", 2 * e.groups),
            ("fin_journal_line", e.lines),
            ("finbridge_posting_provenance", e.lines),
            ("fin_journal_corr_pair", e.lines / 2),
            ("fin_open_item", 1),
            ("ru_vat_advance_ledger", 1),
            ("ru_vat_invoice", 1),
            ("ru_vat_sales_book", 1),
            ("ru_vat_book_line_rate", 1),
            ("tax_event", 1),
            ("tax_entry_tag", usize::from(e.vat > 0)),
            ("tax_ledger_entry", usize::from(e.vat > 0)),
            ("ru_usn_kudir_entry", usize::from(self.svc.simplified_tax)),
            ("finbridge_quarantine", 0),
        ] {
            assert_eq!(
                counts[table].len(),
                self.opening.get(table).copied().unwrap_or_default() + size,
                "{table}"
            );
        }
        if e.vat == 0 {
            assert!(counts["ru_vat_deduction_cap"].is_empty());
        }
        let reference = source(&e.original());
        let keys = self.lines(&reference, receipt).await?;
        self.cutoffs(&reference, &keys, duplicate).await?;
        self.registers(&reference).await?;
        self.policy().await
    }

    async fn lines(&self, reference: &str, receipt: &CommandReceipt) -> TestResult<BTreeSet<Line>> {
        let e = self.expected;
        let rows: Vec<(String,String,String,String,i64,bool)> = sqlx::query_as(
            "SELECT g.id,j.id,l.id,concat_ws('/',j.book_code,l.side,v.code),l.amount_minor,
                g.id=f.posting_group_id
             FROM finbridge_inbox_fact f
             JOIN finbridge_fact_posting_group m USING(tenant_id,org_id,source_fact_ref)
             JOIN fin_posting_group g ON g.org_id=f.org_id AND g.id=m.posting_group_id
             JOIN fin_journal_entry j ON j.org_id=g.org_id AND j.posting_group_id=g.id
             JOIN fin_entry_seal z ON z.org_id=j.org_id AND z.entry_id=j.id
             JOIN fin_journal_line l ON l.org_id=j.org_id AND l.entry_id=j.id AND l.book_code=j.book_code
             JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id
             JOIN finbridge_posting_provenance p ON p.tenant_id=f.tenant_id AND p.org_id=f.org_id
               AND p.source_fact_ref=f.source_fact_ref AND p.posting_group_id=g.id
               AND p.entry_id=j.id AND p.line_id=l.id
             JOIN fin_open_item i ON i.org_id=g.org_id AND i.source_document_id=g.source_document_id
             WHERE f.tenant_id=$1 AND f.org_id=$2 AND f.source_fact_ref=$3 AND f.posting_group_id=$4
               AND f.fact_kind='payment.captured' AND f.processing_state='POSTED_GL' AND f.currency='RUB'
               AND f.cursor_seq=10401 AND f.spec_revision='2026-12' AND p.cursor_seq=f.cursor_seq AND p.effect_version=1
               AND j.document_id=g.source_document_id AND j.posting_period='2026-04'
               AND j.occurred_on='2026-04-02' AND j.economic_date=j.occurred_on AND NOT j.is_red_storno
               AND j.posted_at=f.received_at_utc_ms AND z.sealed_at=j.posted_at AND j.functional_currency='RUB'
               AND l.currency='RUB' AND l.base_amount_minor=l.amount_minor AND NOT l.is_red_storno
               AND j.idempotency_key=CASE WHEN g.id=f.posting_group_id THEN f.source_fact_ref
                    ELSE f.source_fact_ref||':advance-vat' END
               AND (j.book_code<>'RSBU' OR j.id=CASE WHEN v.code IN ('51','62.02')
                    THEN i.source_entry_id ELSE i.vat_entry_id END)")
            .bind(self.host.ctx.tenant_id.as_str()).bind(self.host.ctx.org_id.as_str())
            .bind(reference).bind(receipt.data["aggregateId"].as_str().ok_or("missing group")?)
            .fetch_all(&self.host.owner).await?;
        let mut expected = vec![
            ("RSBU/debit/51", e.gross, true),
            ("RSBU/credit/62.02", e.gross, true),
            ("MGMT/debit/M.CASH", e.gross, true),
            ("MGMT/credit/M.ADV_IN", e.gross, true),
        ];
        if e.vat > 0 {
            let primary = e.groups == 1;
            expected.extend([
                ("RSBU/debit/76.АВ", e.vat, primary),
                ("RSBU/credit/68.02", e.vat, primary),
                ("MGMT/debit/M.VAT_REC", e.vat, primary),
                ("MGMT/credit/M.VAT_PAY", e.vat, primary),
            ]);
        }
        let mut actual: Vec<_> = rows.iter().map(|r| (r.3.as_str(), r.4, r.5)).collect();
        expected.sort_unstable();
        actual.sort_unstable();
        assert_eq!(actual, expected);
        let keys: BTreeSet<_> = rows.into_iter().map(|r| (r.0, r.1, r.2)).collect();
        assert_eq!(keys.len(), e.lines);
        Ok(keys)
    }

    async fn cutoffs(&self, reference: &str, keys: &BTreeSet<Line>, duplicate: bool) -> TestResult {
        let deliveries:Vec<String> = sqlx::query_scalar(
            "SELECT concat_ws('/',d.cursor_seq,d.outcome,d.raw_envelope_jcs::jsonb->>'specRevision')
            FROM finbridge_delivery d JOIN finbridge_inbox_fact f USING(tenant_id,org_id,stream_id,source_fact_ref)
            WHERE f.source_fact_ref=$1 AND (d.cursor_seq<>10401 OR d.raw_envelope_jcs=f.payload_jcs)
            ORDER BY d.cursor_seq").bind(reference).fetch_all(&self.host.owner).await?;
        let mut expected = vec!["10401/POSTED/2026-12"];
        if duplicate {
            expected.push("10402/DUPLICATE/2027-01");
        }
        assert_eq!(deliveries, expected);
        let (latest, version) = if duplicate {
            ("10402", "2")
        } else {
            ("10401", "1")
        };
        for (cursor, effect, visible) in [
            ("10400", "1", false),
            ("10401", "0", false),
            ("10401", "1", true),
            (latest, version, true),
        ] {
            let view = self
                .svc
                .inspect(
                    &self.host.query,
                    &self.actor(),
                    json!({"sourceFactRef":reference,"cursor":cursor,"effectVersion":effect}),
                )
                .await?
                .data;
            assert_eq!(
                view["cutoff"],
                json!({"cursor":cursor,"effectVersion":effect})
            );
            assert_eq!(view["processed"], latest);
            assert_eq!(view["pending"], latest);
            assert_eq!(view["effectVersion"], version);
            assert_eq!(view["openings"], json!([]));
            let lines = view["lines"].as_array().ok_or("missing lines")?;
            if !visible {
                assert!(lines.is_empty());
                continue;
            }
            assert_eq!(lines.len(), keys.len());
            let mut observed = BTreeSet::new();
            for row in lines {
                assert_eq!(row["cursor_seq"], "10401");
                let field = |key: &str| {
                    row[key]
                        .as_str()
                        .map(str::to_owned)
                        .ok_or("missing lineage")
                };
                observed.insert((
                    field("posting_group_id")?,
                    field("entry_id")?,
                    field("line_id")?,
                ));
            }
            assert_eq!(&observed, keys);
        }
        Ok(())
    }

    async fn registers(&self, reference: &str) -> TestResult {
        let e = self.expected;
        let rows:Vec<(String,String,i64,i64,i64)> = sqlx::query_as(
            "SELECT d.number,CASE WHEN i.vat_entry_id IS NULL THEN 'cash'
                WHEN i.vat_entry_id=i.source_entry_id THEN 'combined' ELSE 'split' END,
                i.orig_amount_minor,i.orig_vat_minor,v.net_minor
             FROM fin_open_item i JOIN doc_header d ON d.id=i.source_document_id AND d.org_id=i.org_id
             JOIN fin_journal_entry j ON j.org_id=i.org_id AND j.id=i.source_entry_id AND j.document_id=d.id
             JOIN finbridge_inbox_fact f ON f.org_id=j.org_id AND f.posting_group_id=j.posting_group_id
             JOIN finbridge_balance x ON x.org_id=f.org_id AND x.tenant_id=f.tenant_id AND x.source_fact_ref=f.source_fact_ref
             JOIN ru_vat_advance_ledger a ON a.org_id=i.org_id AND a.open_item_id=i.id AND a.party_id=i.party_id
             JOIN ru_vat_invoice v ON v.org_id=a.org_id AND v.id=a.vat_invoice_id AND v.number=d.number
             JOIN tax_event t ON t.org_id=v.org_id AND t.id=v.tax_event_id AND t.source_doc_id=d.id
             JOIN ru_vat_sales_book b ON b.org_id=v.org_id AND b.vat_invoice_id=v.id AND b.filing_unit_id=t.filing_unit_id
             JOIN ru_vat_book_line_rate r ON r.org_id=b.org_id AND r.sales_book_id=b.id
             WHERE f.source_fact_ref=$1 AND x.balance_kind='LOT' AND x.currency='RUB'
               AND x.gross_minor=i.orig_amount_minor AND x.vat_minor=i.orig_vat_minor
               AND i.item_kind='AR_ADVANCE' AND i.book_code='RSBU' AND j.book_code='RSBU' AND i.status='OPEN'
               AND i.party_id=d.party_id AND i.contract_id=d.contract_id AND i.economic_date='2026-04-02'
               AND i.orig_amount_minor=i.open_amount_minor AND i.orig_vat_minor=i.open_vat_minor
               AND i.orig_vat_minor=a.orig_vat_minor AND a.orig_vat_minor=a.open_vat_minor
               AND d.total_minor=i.orig_amount_minor AND d.total_tax_minor=i.orig_vat_minor
               AND i.vat_rate_num=22 AND i.vat_rate_den=122 AND i.vat_rate_code='22/122'
               AND i.vat_rounding_mode='HALF_UP' AND r.vat_rate_code='22/122'
               AND b.source_entry_id=coalesce(i.vat_entry_id,i.source_entry_id) AND b.kvo_code='02'
               AND b.sales_gross_minor=i.orig_amount_minor AND b.base_22_minor=r.base_minor
               AND b.vat_22_minor=r.vat_minor AND r.vat_minor=i.orig_vat_minor AND r.base_minor=v.net_minor
               AND v.invoice_kind='ADVANCE_ASCHF' AND v.gross_minor=i.orig_amount_minor AND v.vat_minor=i.orig_vat_minor
               AND v.invoice_date=i.economic_date AND v.currency_code='RUB' AND i.currency='RUB'
               AND a.currency_code='RUB' AND b.currency_code='RUB' AND r.currency_code='RUB'
               AND t.economic_date=i.economic_date AND t.tax_point_date=t.economic_date
               AND t.reporting_basis_minor=i.orig_amount_minor AND t.taxability_reason='TAXABLE'
               AND t.event_status='COMMITTED' AND t.recorded_at_ms=f.received_at_utc_ms
               AND t.tenant_id=f.tenant_id AND t.idempotency_key=f.source_fact_ref||':tax'")
            .bind(reference).fetch_all(&self.host.owner).await?;
        assert_eq!(
            rows,
            [(e.number.into(), e.link.into(), e.gross, e.vat, e.net)]
        );
        if self.svc.simplified_tax {
            self.income().await?;
        }
        Ok(())
    }

    async fn income(&self) -> TestResult {
        let e = self.expected;
        let rows: Vec<(String,i64,i64,i64,String)> = sqlx::query_as(
            "SELECT k.primary_doc_ref_text,k.income_gr4_minor,k.expense_gr5_minor,k.ytd_income_minor,t.status
             FROM ru_usn_kudir_entry k
             JOIN fin_open_item i ON i.org_id=k.org_id AND i.source_entry_id=k.source_entry_id
             JOIN ru_vat_advance_ledger a ON a.org_id=i.org_id AND a.open_item_id=i.id
             JOIN ru_vat_invoice v ON v.org_id=a.org_id AND v.id=a.vat_invoice_id AND v.tax_event_id=k.tax_event_id
             JOIN tax_event ev ON ev.org_id=k.org_id AND ev.id=k.tax_event_id AND ev.filing_unit_id=k.filing_unit_id
             JOIN tax_threshold_state t ON t.org_id=k.org_id AND t.filing_unit_id=k.filing_unit_id
             JOIN bnk_statement_tx s ON s.org_id=i.org_id AND s.provider_tx_id=$1
             WHERE s.status='POSTED_SETTLED' AND s.is_credit AND s.amount_minor=i.orig_amount_minor
               AND s.booking_date=k.operation_date AND k.operation_date='2026-04-02' AND k.operation_date=ev.economic_date
               AND k.entry_category='CASH_INCOME' AND k.currency_code='RUB' AND s.currency_code='RUB'
               AND t.window_key='2026-Q2' AND t.tx_count=1 AND t.gross_amount_minor=k.ytd_income_minor")
            .bind(e.payment).fetch_all(&self.host.owner).await?;
        let status = if e.groups == 2 { "BREACHED" } else { "BELOW" };
        assert_eq!(rows, [(e.number.into(), e.net, 0, e.ytd, status.into())]);
        Ok(())
    }

    async fn policy(&self) -> TestResult {
        let (data, id, key, since, until): (String,String,String,String,Option<String>) = sqlx::query_as(
            "SELECT p.pack_data_jcs,r.id,r.rule_key,r.valid_from::text,r.valid_to::text FROM tax_pack_install p
             JOIN tax_rule r ON r.org_id=p.org_id AND r.pack_install_id=p.id
             WHERE p.content_sha256=$1 AND r.rule_code='ru.vat.22_122.advance' AND r.rate_num=22
             AND r.rate_den=122 AND r.rounding_mode='HALF_UP'")
            .bind(&self.pack).fetch_one(&self.host.owner).await?;
        let pack: PackData = serde_json::from_str(&data)?;
        let day = BusinessDate::parse("2026-04-02")?;
        let hash = rule_hash(
            pack.rules
                .iter()
                .filter(|r| r.valid_from <= day && r.valid_to.is_none_or(|end| day < end)),
        )?;
        let pin = jcs_sha256_hex(
            &json!({"packSha256":self.pack,"rateDen":"122","rateNum":"22",
            "roundingMode":"HALF_UP","ruleId":id,"ruleKey":key,"taxCode":"ru.vat.22_122.advance",
            "validFrom":since,"validTo":until}),
        )?;
        let raw: String = sqlx::query_scalar(
            "SELECT e.context_snapshot_jcs FROM tax_event e
             JOIN finbridge_inbox_fact f ON f.org_id=e.org_id AND e.idempotency_key=f.source_fact_ref||':tax'
             LEFT JOIN tax_ledger_entry l ON l.org_id=e.org_id AND l.event_id=e.id
             WHERE e.pack_sha256=$1 AND e.rule_snapshot_hash=$2 AND e.reporting_period='2026-Q2'
               AND f.vat_rule_jcs::jsonb->>'packSha256'=$1 AND f.vat_rule_jcs::jsonb->>'ruleSnapshotHash'=$3
               AND f.vat_rule_jcs::jsonb->>'ruleVersionId'=$4 AND e.currency_code='RUB'
               AND (($5::bigint=0 AND l.id IS NULL) OR (l.rule_id=$4 AND l.sign=1 AND l.entry_kind='TAX_ADVANCE'
                 AND l.tax_amount_minor=$5 AND l.base_amount_minor=$6 AND l.reporting_currency='RUB'
                 AND l.currency_code='RUB' AND l.reporting_tax_minor=$5 AND l.reporting_base_minor=$6))")
            .bind(&self.pack).bind(hash).bind(pin).bind(&id).bind(self.expected.vat)
            .bind(self.expected.gross).fetch_one(&self.host.owner).await?;
        let (rules, quote) = aifina_tax::adapters::events::read_committed_quote(&raw)?;
        let [leg] = quote.legs.as_slice() else {
            return Err("expected one advance leg".into());
        };
        assert_eq!(leg.rule_id.as_str(), id);
        let rule = &rules[&leg.rule_id];
        assert_eq!(
            (rule.rate_num, rule.rate_den, rule.rounding_mode),
            (22, 122, RoundingMode::HalfUp)
        );
        assert_eq!(
            leg.base,
            Money::new(self.expected.gross, CurrencyCode::RUB)?
        );
        let vat = Money::new(self.expected.vat, CurrencyCode::RUB)?;
        assert_eq!(leg.tax, vat);
        assert_eq!(leg.reporting_tax, vat);
        assert_eq!(
            quote.basis.amount,
            Money::new(self.expected.gross, CurrencyCode::RUB)?
        );
        Ok(())
    }
}
