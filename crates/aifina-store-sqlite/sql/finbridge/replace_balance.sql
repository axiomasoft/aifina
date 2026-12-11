UPDATE finbridge_balance
SET gross_minor=$4, vat_minor=$5
WHERE tenant_id=$1
  AND org_id=$2
  AND source_fact_ref=$3
  AND balance_kind=$6
  AND currency=$7
  AND gross_minor=$8
  AND vat_minor=$9
