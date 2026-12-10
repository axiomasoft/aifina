UPDATE finbridge_installment
SET pending_minor = 0
WHERE tenant_id = $1 AND org_id = $2 AND source_fact_ref = $3 AND recognition_date = $4
  AND pending_minor = $5 AND pending_minor > 0
  AND EXISTS (
      SELECT 1 FROM finbridge_deferred_rev_schedule
      WHERE tenant_id = $1 AND org_id = $2 AND source_fact_ref = $3 AND currency = $6
  )
