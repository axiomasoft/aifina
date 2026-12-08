UPDATE hr_efs1_delivery_claim SET delivery_jcs = $6
WHERE org_id = $1 AND id = $2 AND actor_id = $3
  AND idempotency_key = $4 AND xml_vaulter_ref = $5 AND (delivery_jcs IS NULL OR delivery_jcs = $6);
