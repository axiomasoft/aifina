SELECT a.id AS ledger, v.id AS invoice, b.id AS sales, b.source_entry_id, t.id AS event,
       t.source_doc_id,t.filing_unit_id,t.context_snapshot_jcs,t.rule_snapshot_hash,
       p.content_sha256,p.pack_data_jcs,r.id,r.tax_code,r.rule_key,r.rule_jcs,
       CAST(r.rate_num AS TEXT) AS num,CAST(r.rate_den AS TEXT) AS den,r.rounding_mode,
       CAST(r.valid_from AS TEXT) AS since,CAST(r.valid_to AS TEXT) AS until,detail.vat_rate_code
FROM finbridge_inbox_fact f
JOIN fin_journal_entry j ON j.org_id=f.org_id AND j.posting_group_id=f.posting_group_id
    AND j.book_code='RSBU' AND j.idempotency_key=f.source_fact_ref
JOIN fin_open_item i ON i.org_id=j.org_id AND i.source_entry_id=j.id AND i.source_document_id=j.document_id
JOIN doc_header h ON h.org_id=i.org_id AND h.id=i.source_document_id AND h.economic_date=i.economic_date
    AND h.party_id=i.party_id AND h.contract_id=i.contract_id AND h.currency=i.currency
JOIN ru_vat_advance_ledger a ON a.org_id=i.org_id AND a.open_item_id=i.id AND a.ledger_kind='RECEIVED_76AV'
JOIN ru_vat_invoice v ON v.org_id=a.org_id AND v.id=a.vat_invoice_id AND v.invoice_kind='ADVANCE_ASCHF'
JOIN tax_event t ON t.org_id=v.org_id AND t.id=v.tax_event_id AND t.tenant_id=f.tenant_id
JOIN tax_filing_unit u ON u.org_id=t.org_id AND u.tenant_id=t.tenant_id AND u.id=t.filing_unit_id
JOIN tax_regime g ON g.org_id=u.org_id AND g.id=u.regime_id
JOIN tax_pack_install p ON p.tenant_id=t.tenant_id AND p.org_id=t.org_id AND p.id=g.pack_install_id
    AND p.content_sha256=t.pack_sha256 AND p.semver=t.pack_semver AND p.activated_at_ms<=t.recorded_at_ms
JOIN tax_rule r ON r.org_id=p.org_id AND r.pack_install_id=p.id AND r.id=$4 AND r.rule_kind='RATE'
    AND r.rule_key=p.pack_code || '/' || r.tax_code AND r.rule_code=r.tax_code
    AND r.valid_from<=t.economic_date AND (r.valid_to IS NULL OR r.valid_to>t.economic_date)
    AND r.recorded_at<=t.recorded_at_ms AND (r.superseded_at IS NULL OR r.superseded_at>t.recorded_at_ms)
JOIN ru_vat_sales_book b ON b.org_id=v.org_id AND b.vat_invoice_id=v.id AND b.filing_unit_id=u.id
JOIN ru_vat_book_line_rate detail ON detail.org_id=b.org_id AND detail.sales_book_id=b.id
LEFT JOIN tax_ledger_entry l ON l.org_id=t.org_id AND l.event_id=t.id
WHERE f.tenant_id=$1 AND f.org_id=$2 AND f.source_fact_ref=$3 AND f.fact_kind='payment.captured'
  AND f.vat_rule_jcs=$9 AND f.economic_content_sha256=$10 AND b.vat_period=$11
  AND i.book_code='RSBU' AND i.item_kind='AR_ADVANCE' AND i.currency=$5 AND i.orig_amount_minor=$6
  AND i.orig_vat_minor=$7 AND CAST(i.economic_date AS TEXT)=$8 AND i.orig_bu_base_minor=$6
  AND (i.vat_rate_code IS NULL OR i.vat_rate_code=detail.vat_rate_code)
  AND i.vat_rate_num=r.rate_num AND i.vat_rate_den=r.rate_den AND i.vat_rounding_mode=r.rounding_mode
  AND a.orig_vat_minor=$7 AND v.vat_minor=$7 AND v.gross_minor=$6 AND v.net_minor=v.gross_minor-v.vat_minor
  AND b.sales_gross_minor=$6 AND detail.base_minor=v.net_minor AND detail.vat_minor=$7
  AND v.currency_code=$5 AND b.currency_code=$5 AND detail.currency_code=$5 AND a.currency_code=$5
  AND a.party_id=i.party_id AND v.counterparty_id=i.party_id AND b.buyer_party_id=i.party_id
  AND h.total_minor=i.orig_amount_minor AND h.total_tax_minor=i.orig_vat_minor
  AND EXISTS (SELECT 1 FROM fin_journal_entry e JOIN fin_entry_seal seal ON seal.org_id=e.org_id AND seal.entry_id=e.id
       JOIN finbridge_fact_posting_group m ON m.tenant_id=f.tenant_id AND m.org_id=e.org_id AND m.posting_group_id=e.posting_group_id
       WHERE e.org_id=f.org_id AND e.id=b.source_entry_id AND e.book_code='RSBU' AND e.document_id=h.id
         AND e.entry_kind='regular' AND NOT e.is_red_storno AND e.posted_at<=f.received_at_utc_ms
         AND seal.sealed_at<=f.received_at_utc_ms AND m.source_fact_ref=f.source_fact_ref)
  AND v.direction='ISSUED' AND v.invoice_date=i.economic_date AND v.number=h.number
  AND b.kvo_code='02' AND b.sheet_kind='main' AND detail.book_kind='SALES'
  AND b.source_entry_id=COALESCE(i.vat_entry_id,i.source_entry_id)
  AND t.source_doc_id=h.id AND t.economic_date=i.economic_date AND t.tax_point_date=t.economic_date
  AND t.currency_code=$5 AND u.reporting_currency=$5 AND t.reporting_basis_minor=$6
  AND t.event_status='COMMITTED' AND t.taxability_reason='TAXABLE' AND t.recorded_at_ms=f.received_at_utc_ms
  AND t.idempotency_key=f.source_fact_ref || ':tax'
  AND ((i.orig_vat_minor=0 AND l.id IS NULL AND i.vat_entry_id IS NULL)
    OR (i.orig_vat_minor>0 AND i.vat_entry_id IS NOT NULL AND l.rule_id=r.id AND l.filing_unit_id=u.id
        AND l.entry_kind='TAX_ADVANCE' AND l.sign=1 AND l.base_amount_minor=$6 AND l.reporting_base_minor=$6
        AND l.tax_amount_minor=$7 AND l.reporting_tax_minor=$7 AND l.currency_code=$5 AND l.reporting_currency=$5
        AND NOT EXISTS (SELECT 1 FROM tax_ledger_entry other WHERE other.org_id=l.org_id AND other.event_id=t.id AND other.id<>l.id)))
  AND (substr(g.code,1,7)<>'ru_usn_' OR EXISTS (
      SELECT 1 FROM ru_usn_kudir_entry k WHERE k.org_id=t.org_id AND k.filing_unit_id=u.id
        AND k.tax_event_id=t.id AND k.source_entry_id=i.source_entry_id AND k.operation_date=i.economic_date
        AND k.primary_doc_ref_text=h.number AND k.currency_code=$5 AND k.lot_lattice_id IS NULL
        AND k.entry_category='CASH_INCOME' AND k.income_gr4_minor=v.net_minor AND k.expense_gr5_minor=0))
