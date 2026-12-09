INSERT INTO finbridge_recognition(tenant_id, org_id, id, source_fact_ref, recognition_date, book_code,
    posting_group_id, recognized_minor)
SELECT tenant_id, org_id, $3, source_fact_ref, $5, $6, $7, $8
FROM finbridge_deferred_rev_schedule
WHERE tenant_id=$1
  AND org_id=$2
  AND source_fact_ref=$4
  AND currency=$9
