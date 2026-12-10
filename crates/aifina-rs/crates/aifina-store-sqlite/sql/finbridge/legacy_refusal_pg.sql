SELECT CASE WHEN r.status='COMPLETED' THEN r.result_json END AS result, r.idempotency_key, r.payload_sha256 AS fingerprint
FROM core_organization o JOIN cmd_receipt r ON r.org_id=o.id
WHERE o.id=$2 AND (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5)))
  AND r.command_type='finbridge.ingest'
  AND (r.idempotency_key=$3 OR (r.status='COMPLETED' AND (
       jsonb_typeof(r.result_json::jsonb #> '{evidence,after}')='number'
       OR (jsonb_typeof(r.result_json::jsonb #> '{evidence,collection,after}')='number'
           AND r.result_json::jsonb ->> 'outcome' <> 'REFUSED_GL_RANGE'))))
