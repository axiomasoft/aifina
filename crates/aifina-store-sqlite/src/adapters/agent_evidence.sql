SELECT o.functional_currency, e.metadata, e.result, {cipher} AS cipher, m.state, m.usage_jcs, m.operation_key, m.request_fingerprint
FROM core_organization o
LEFT JOIN agt_session s ON s.org_id = o.id AND s.id = $3 AND s.actor_id = $4
LEFT JOIN agt_taint_envelope v ON (v.org_id, v.session_id) = (s.org_id, s.id)
LEFT JOIN agt_run r ON (r.org_id, r.session_id) = (s.org_id, s.id) AND r.id = $6
LEFT JOIN cllm_metering_records m ON (m.org_id, m.run_id) = (r.org_id, r.id) AND m.step = 1
LEFT JOIN agt_events e ON e.org_id = s.org_id AND (e.id = $5 OR {metadata}->>'request' = $5)
    AND EXISTS (SELECT 1 FROM agt_run er WHERE (er.org_id, er.id, er.session_id) = (s.org_id, e.run_id, s.id))
WHERE o.id = $1 AND (o.tenant_account_id = $2 OR (o.tenant_account_id IS NULL AND substr(o.id, 5) = substr($2, 5)))
