SELECT (
    EXISTS (SELECT 1 FROM inv_availability_slot WHERE org_id = ?1 AND warehouse_id = ?2)
    OR EXISTS (SELECT 1 FROM ext_identity_link WHERE org_id = ?1 AND entity_kind = 'WAREHOUSE' AND internal_id = ?2)
);
