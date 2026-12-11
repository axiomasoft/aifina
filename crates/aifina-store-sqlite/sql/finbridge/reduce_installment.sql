UPDATE finbridge_installment
SET pending_minor=pending_minor-$5
WHERE tenant_id=$1
  AND org_id=$2
  AND source_fact_ref=$3
  AND recognition_date=$4
  AND $5>=0
  AND pending_minor >= $5
  AND EXISTS (SELECT 1
FROM finbridge_deferred_rev_schedule
WHERE tenant_id=$1
  AND org_id=$2
  AND source_fact_ref=$3
  AND currency=$6)
