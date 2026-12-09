INSERT INTO finbridge_delivery(tenant_id, org_id, id, stream_id, cursor_seq, source_fact_ref,
    raw_envelope_jcs, signature_evidence_jcs, outcome, quarantine_id)
VALUES ($1, $2, $3, $4, $5, NULLIF($6,''), $7, $8, $9, NULLIF($10,''))
