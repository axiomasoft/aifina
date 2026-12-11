SELECT (
    EXISTS (SELECT 1 FROM cat_contract WHERE org_id = ?1 AND id = ?2)
    OR EXISTS (SELECT 1 FROM ext_identity_link WHERE org_id = ?1 AND entity_kind = ?3 AND internal_id = ?2)
);
