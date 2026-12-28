SELECT c.delivery_jcs FROM hr_efs1_delivery_claim c
JOIN hr_efs1_outbox o ON o.org_id = c.org_id AND o.id = c.id
JOIN hr_employment e ON e.org_id = o.org_id AND e.id = o.employment_id
WHERE c.org_id = ?1 AND c.id = ?2 AND c.actor_id = ?3
  AND c.idempotency_key = ?4 AND c.xml_vaulter_ref = ?5 AND o.status = 'QUEUED'
  AND (?6 = '*' OR instr(',' || ?6 || ',', ',' || e.direction_id || ',') > 0);
