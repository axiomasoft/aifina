INSERT INTO sync_inbox (org_id,id,created_at,received_at,item_type,idempotency_key,payload,status)
SELECT org_id,id,$4,$4,'finbridge.signed_collection',$5,$6,$7
FROM finbridge_stream WHERE tenant_id=$1 AND org_id=$2 AND id=$3
ON CONFLICT (org_id,id) DO UPDATE SET received_at=excluded.received_at,
    idempotency_key=excluded.idempotency_key, payload=excluded.payload, status=excluded.status
WHERE sync_inbox.item_type=excluded.item_type AND sync_inbox.status='inactive'
  AND sync_inbox.idempotency_key='' AND sync_inbox.payload='{}' AND sync_inbox.reason IS NULL
