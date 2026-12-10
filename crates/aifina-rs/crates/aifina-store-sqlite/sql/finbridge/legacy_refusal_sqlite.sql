SELECT r.result_jcs AS result
FROM finbridge_stream s JOIN local_cmd_receipt r ON r.org_id=s.org_id
WHERE s.tenant_id=$1 AND s.org_id=$2 AND s.id=$3 AND r.idempotency_key=$4
  AND r.command_type='finbridge.ingest'
