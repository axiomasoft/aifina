SELECT (
    EXISTS (SELECT 1 FROM tax_obligation WHERE org_id = ?1 AND id = ?2)
    OR EXISTS (SELECT 1 FROM ext_identity_link WHERE org_id = ?1 AND entity_kind = 'TAX_OBLIGATION' AND internal_id = ?2)
);
