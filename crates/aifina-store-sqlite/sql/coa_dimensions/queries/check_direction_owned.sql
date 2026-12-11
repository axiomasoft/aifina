SELECT EXISTS (SELECT 1 FROM ref_direction WHERE org_id = ?1 AND id = ?2);
