WITH expected(side,statutory,management,minor) AS (
    VALUES ('debit',CASE WHEN ?4 THEN '57.03' ELSE '51' END,CASE WHEN ?4 THEN 'M.CASH_IN_TRANSIT' ELSE 'M.CASH' END,?1), ('credit','62.02','M.ADV_IN',?1), ('debit','76.АВ','M.VAT_REC',?2), ('credit','68.02','M.VAT_PAY',?2)
), books(code) AS (VALUES ('RSBU'),('MGMT'))
SELECT count(*) FROM (
    SELECT books.code,expected.side,CASE books.code WHEN 'RSBU' THEN expected.statutory ELSE expected.management END,expected.minor FROM books CROSS JOIN expected WHERE expected.minor>0
    EXCEPT
    SELECT e.book_code,l.side,v.code,l.amount_minor
    FROM finbridge_inbox_fact f
    JOIN finbridge_posting_provenance p ON p.org_id=f.org_id AND p.source_fact_ref=f.source_fact_ref
    JOIN fin_journal_line l ON l.org_id=p.org_id AND l.id=p.line_id AND l.entry_id=p.entry_id
    JOIN fin_journal_entry e ON e.org_id=l.org_id AND l.entry_id=e.id AND e.posting_group_id=p.posting_group_id
    JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id
    JOIN fin_open_item i ON i.org_id=f.org_id AND i.source_document_id=e.document_id
    JOIN ru_vat_advance_ledger a ON a.org_id=i.org_id AND a.open_item_id=i.id
    JOIN ru_vat_sales_book b ON b.org_id=a.org_id AND b.vat_invoice_id=a.vat_invoice_id
    JOIN ru_vat_book_line_rate rate ON rate.org_id=b.org_id AND rate.sales_book_id=b.id
    WHERE f.fact_kind='payment.captured' AND f.cursor_seq=10401 AND p.cursor_seq=f.cursor_seq
      AND p.effect_version=?3 AND l.currency='RUB' AND b.source_entry_id=COALESCE(i.vat_entry_id,i.source_entry_id) AND rate.vat_rate_code='22/122'
      AND (v.code NOT IN ('51','57.03','62.02','M.CASH','M.CASH_IN_TRANSIT','M.ADV_IN') OR e.posting_group_id=f.posting_group_id)
      AND (e.book_code<>'RSBU' OR e.id=CASE WHEN v.code IN ('51','57.03','62.02') THEN i.source_entry_id ELSE i.vat_entry_id END)
)
