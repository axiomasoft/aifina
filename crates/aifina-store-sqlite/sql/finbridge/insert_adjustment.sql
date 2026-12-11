INSERT INTO finbridge_schedule_adjustment (
    tenant_id, org_id, id, source_fact_ref, adjustment_ref, recognition_date, reduction_minor
) VALUES ($1, $2, $3, $4, $5, $6, $7)
