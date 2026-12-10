SELECT basis_ref, currency, CAST(gross_minor AS TEXT) AS gross, CAST(vat_minor AS TEXT) AS vat
FROM finbridge_balance
WHERE tenant_id=$1
  AND org_id=$2
  AND source_fact_ref=$3
  AND balance_kind=$4
