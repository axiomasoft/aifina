SELECT r.result_jcs AS result, r.idempotency_key, r.payload_jcs AS fingerprint
FROM core_organization o JOIN local_cmd_receipt r ON r.org_id=o.id
WHERE o.id=$2 AND (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5)))
  AND r.command_type='finbridge.ingest'
  AND (r.idempotency_key=$3
       OR json_type(r.result_jcs,'$.evidence.after')='integer'
       OR (json_type(r.result_jcs,'$.evidence.collection.after')='integer'
           AND json_extract(r.result_jcs,'$.outcome') <> 'REFUSED_GL_RANGE'))
