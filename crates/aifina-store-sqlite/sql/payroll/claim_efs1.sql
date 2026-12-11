INSERT INTO hr_efs1_delivery_claim (org_id, id, actor_id, idempotency_key, xml_vaulter_ref)
SELECT o.org_id, o.id, ?3, ?4, ?5
FROM hr_efs1_outbox o
JOIN hr_employment e ON e.org_id = o.org_id AND e.id = o.employment_id
WHERE o.org_id = ?1 AND o.id = ?2 AND o.status = 'QUEUED'
  AND (?6 = '*' OR instr(',' || ?6 || ',', ',' || e.direction_id || ',') > 0)
ON CONFLICT DO NOTHING;
