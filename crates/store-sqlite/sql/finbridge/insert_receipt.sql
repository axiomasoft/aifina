INSERT INTO finbridge_inbox_fact (tenant_id, org_id, id, stream_id, cursor_seq, source_fact_ref,
    economic_content_sha256, spec_revision, fact_kind, schema_version, payload_jcs, currency,
    posting_group_id, processing_state, received_at_utc_ms, vat_rule_jcs, hint_codes_jcs,
    advance_vat_hints_jcs)
SELECT $1, $2, $3, id, $5, $6, $7, $8, $9, $10, $11, $12, $13,'POSTED_GL', $14, $15, $16, $17
FROM finbridge_stream
WHERE tenant_id=$1
  AND org_id=$2
  AND id=$4
  AND installation_ref=$18
  AND environment=$19
  AND seller_ref=$20
