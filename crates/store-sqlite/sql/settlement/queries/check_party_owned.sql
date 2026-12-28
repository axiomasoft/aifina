SELECT EXISTS (SELECT 1 FROM party_party WHERE org_id = ?1 AND id = ?2);
