INSERT INTO sync_inbox (org_id,id,created_at,received_at,item_type,idempotency_key,payload,status)
SELECT org_id,id,$4,$4,'finbridge.signed_collection',$5,$6,$7
FROM finbridge_stream WHERE tenant_id=$1 AND org_id=$2 AND id=$3
