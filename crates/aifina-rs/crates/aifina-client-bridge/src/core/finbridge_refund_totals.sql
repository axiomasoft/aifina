SELECT k.income_gr4_minor, k.ytd_income_minor, t.gross_amount_minor
FROM ru_usn_kudir_entry k
JOIN tax_threshold_state t ON t.org_id=k.org_id AND t.filing_unit_id=k.filing_unit_id
WHERE k.primary_doc_ref_text='RF-1' AND k.operation_date='2026-04-10' AND k.expense_gr5_minor=0
  AND t.window_key='2026-Q2' AND t.status='BREACHED' AND t.breached_at_ms IS NOT NULL
