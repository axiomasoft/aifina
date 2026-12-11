SELECT i.item_type, i.payload, i.status, i.idempotency_key, i.reason
FROM finbridge_stream s JOIN sync_inbox i ON i.org_id=s.org_id AND i.id=s.id
WHERE s.tenant_id=$1 AND s.org_id=$2 AND s.id=$3
  AND NOT (i.item_type='finbridge.signed_collection' AND i.status='inactive'
           AND i.payload='{}' AND i.idempotency_key='' AND i.reason IS NULL)
