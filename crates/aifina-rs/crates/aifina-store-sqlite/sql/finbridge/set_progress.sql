UPDATE finbridge_stream
SET processed_cursor=$4, pending_ack_cursor=$5, effect_version=$6
WHERE tenant_id=$1
  AND org_id=$2
  AND id=$3
  AND processed_cursor=$7
  AND effect_version=$8
  AND $4>=processed_cursor
  AND $5>=pending_ack_cursor
  AND $6>=effect_version
