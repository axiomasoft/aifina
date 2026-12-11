SELECT economic_content_sha256, vat_rule_jcs, hint_codes_jcs, advance_vat_hints_jcs
FROM finbridge_inbox_fact
WHERE tenant_id=$1
  AND org_id=$2
  AND source_fact_ref=$3
