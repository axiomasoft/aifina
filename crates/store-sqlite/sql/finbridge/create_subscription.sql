INSERT INTO finbridge_stream(tenant_id, org_id, tenant_ref, installation_ref, environment, seller_ref,
    subscriber_ref, id, processed_cursor, pending_ack_cursor, confirmed_ack_cursor, effect_version)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8,0,0,0,0) ON CONFLICT(tenant_id, org_id, tenant_ref, installation_ref,
    environment, seller_ref, subscriber_ref) DO NOTHING
