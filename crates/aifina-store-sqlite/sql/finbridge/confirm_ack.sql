UPDATE finbridge_stream
SET confirmed_ack_cursor=$4, ack_receipt_jcs=$5
WHERE tenant_id=$1
  AND org_id=$2
  AND id=$3
  AND confirmed_ack_cursor <= $4
  AND pending_ack_cursor >= $4
