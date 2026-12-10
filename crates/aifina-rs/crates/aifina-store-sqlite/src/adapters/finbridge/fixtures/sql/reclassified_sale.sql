SELECT count(*) FROM finbridge_inbox_fact f
JOIN finbridge_fact_posting_group m ON m.tenant_id=f.tenant_id AND m.org_id=f.org_id AND m.source_fact_ref=f.source_fact_ref
JOIN fin_journal_entry j ON j.org_id=m.org_id AND j.posting_group_id=m.posting_group_id AND j.book_code='RSBU'
JOIN ru_vat_sales_book b ON b.org_id=j.org_id AND b.source_entry_id=j.id AND b.kvo_code='02'
JOIN ru_vat_book_line_rate r ON r.org_id=b.org_id AND r.sales_book_id=b.id AND r.book_kind='SALES'
JOIN ru_vat_sales_book orig ON orig.org_id=b.org_id AND orig.id=b.corrects_row_id AND orig.vat_invoice_id=b.vat_invoice_id
JOIN fin_journal_entry e ON e.org_id=orig.org_id AND e.id=orig.source_entry_id
JOIN finbridge_fact_posting_group src ON src.org_id=e.org_id AND src.posting_group_id=e.posting_group_id
WHERE f.source_fact_ref=?1 AND src.source_fact_ref=?2 AND b.sales_gross_minor=?3 AND r.vat_minor=?4
  AND b.vat_22_minor=r.vat_minor AND r.base_minor=b.sales_gross_minor-r.vat_minor AND orig.vat_period=b.vat_period
