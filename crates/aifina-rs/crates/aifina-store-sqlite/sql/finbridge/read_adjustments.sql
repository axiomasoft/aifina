SELECT adjustment_ref, recognition_date, CAST(reduction_minor AS TEXT) AS reduction_minor
FROM finbridge_schedule_adjustment
WHERE tenant_id = $1 AND org_id = $2 AND source_fact_ref = $3
ORDER BY recognition_date, adjustment_ref
