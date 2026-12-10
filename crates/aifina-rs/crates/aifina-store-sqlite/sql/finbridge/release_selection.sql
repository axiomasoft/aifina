UPDATE sync_inbox SET status='inactive', payload='{}', idempotency_key='', reason=NULL
WHERE org_id=$2 AND id=$3 AND item_type='finbridge.signed_collection'
  AND idempotency_key=$4 AND status=$5
  AND EXISTS (SELECT 1 FROM finbridge_stream WHERE tenant_id=$1 AND org_id=$2 AND id=$3)
