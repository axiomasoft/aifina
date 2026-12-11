SELECT id
FROM finbridge_quarantine
WHERE tenant_id=$1
  AND org_id=$2
  AND stream_id=$3
  AND source_fact_ref=$4
  AND economic_content_sha256=$5
  AND status='OPEN'
