SELECT s.currency, i.recognition_date, CAST(i.pending_minor AS TEXT) AS pending
FROM finbridge_deferred_rev_schedule s
LEFT JOIN finbridge_installment i ON i.tenant_id=s.tenant_id
  AND i.org_id=s.org_id
  AND i.source_fact_ref=s.source_fact_ref
  AND i.pending_minor>0
WHERE s.tenant_id=$1
  AND s.org_id=$2
  AND s.source_fact_ref=$3
ORDER BY i.recognition_date
