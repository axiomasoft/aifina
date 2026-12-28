INSERT INTO sync_outbox(org_id,id,created_at,idempotency_key,item_type,aggregate_id,logical_version,payload,policy,status,attempt_count) VALUES(?1,?2,?3,?4,?5,?6,1,?7,'LOCAL_AUTHORITY','PENDING',0);
