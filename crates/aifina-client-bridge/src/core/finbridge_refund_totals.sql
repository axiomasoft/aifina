SELECT k.income_gr4_minor, k.ytd_income_minor, t.gross_amount_minor
FROM ru_usn_kudir_entry k
JOIN tax_threshold_state t ON t.org_id=k.org_id AND t.filing_unit_id=k.filing_unit_id
WHERE k.org_id=?1 AND k.primary_doc_ref_text='RF-1' AND k.operation_date='2026-04-10' AND k.expense_gr5_minor=0
  AND t.window_key='2026-Q2' AND t.status='BREACHED' AND t.breached_at_ms IS NOT NULL
  AND EXISTS (
    SELECT 1 FROM ru_usn_kudir_entry july
    JOIN fin_entry_seal seal ON seal.org_id=july.org_id AND seal.entry_id=july.source_entry_id
    JOIN tax_event refund ON refund.org_id=k.org_id AND refund.id=k.tax_event_id
    WHERE july.org_id=k.org_id AND july.filing_unit_id=k.filing_unit_id AND july.primary_doc_ref_text='FB-4'
      AND july.operation_date='2026-07-01' AND july.income_gr4_minor=100 AND seal.sealed_at<=refund.recorded_at_ms)
