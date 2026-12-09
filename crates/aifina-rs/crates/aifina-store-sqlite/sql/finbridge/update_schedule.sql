UPDATE finbridge_deferred_rev_schedule
SET recognized_net_minor=$4, status=$5
WHERE tenant_id=$1
  AND org_id=$2
  AND source_fact_ref=$3
  AND currency=$6
