SELECT f.id, f.tenant_id, f.org_id, f.source_fact_ref, f.posting_group_id
FROM finbridge_inbox_fact f
WHERE f.posting_group_id IS NOT NULL AND NOT EXISTS (
    SELECT 1 FROM finbridge_fact_posting_group m
    WHERE m.org_id=f.org_id AND m.posting_group_id=f.posting_group_id
      AND m.tenant_id=f.tenant_id AND m.source_fact_ref=f.source_fact_ref
)
