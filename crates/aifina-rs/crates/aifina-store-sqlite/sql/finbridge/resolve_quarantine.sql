UPDATE finbridge_quarantine
SET status='REPLAYED_RESOLVED', resolved_cursor=$4, resolved_version=$5, resolved_at_utc_ms=$6
WHERE tenant_id=$1
  AND org_id=$2
  AND stream_id=$7
  AND id=$3
  AND status='OPEN'
