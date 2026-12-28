SELECT CAST(processed_cursor AS TEXT) AS processed, CAST(pending_ack_cursor AS TEXT) AS pending,
    CAST(confirmed_ack_cursor AS TEXT) AS confirmed, CAST(effect_version AS TEXT) AS version, ack_receipt_jcs
FROM finbridge_stream
WHERE tenant_id=$1
  AND org_id=$2
  AND id=$3
