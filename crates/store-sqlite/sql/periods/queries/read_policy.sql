SELECT policy_jcs FROM fin_statutory_policy_version
WHERE org_id = ?1 AND valid_from <= ?2 AND recorded_at <= ?3
ORDER BY valid_from DESC, recorded_at DESC, id DESC LIMIT 1
