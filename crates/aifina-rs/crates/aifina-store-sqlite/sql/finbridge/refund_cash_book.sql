INSERT INTO ru_usn_kudir_entry(org_id,id,filing_unit_id,tax_event_id,source_entry_id,currency_code,book_section,
  tax_year,quarter_no,operation_date,primary_doc_ref_text,operation_content,entry_category,income_gr4_minor,
  expense_gr5_minor,vat_mode,effective_from,ytd_income_minor)
SELECT e.org_id,$3,e.filing_unit_id,e.id,$4,e.currency_code,'SEC1_USN',$5,$6,e.economic_date,$7,'cash_refund',
       'REFUND_INCOME_STORNO',$8,0,$9,$10,$11 FROM tax_event e
WHERE e.tenant_id=$1 AND e.org_id=$2 AND e.id=$12 AND e.event_status='COMMITTED'
