INSERT INTO finbridge_deferred_rev_schedule (tenant_id, org_id, id, source_fact_ref, buyer_party_id,
    contract_id, service_start_date, service_end_date, currency, total_net_minor, recognized_net_minor,
    status)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10,0,'ACTIVE')
