UPDATE finbridge_stream SET effect_version=effect_version+1
WHERE tenant_id=$1 AND org_id=$2 AND id IN (
    SELECT f.stream_id FROM fin_fx_revaluation x
    JOIN fin_open_item i ON i.org_id=x.org_id AND i.book_code=x.book_code AND i.id=x.open_item_id
    JOIN fin_journal_entry e ON e.org_id=i.org_id AND e.book_code=i.book_code AND e.id=i.source_entry_id
    JOIN finbridge_fact_posting_group m ON m.org_id=e.org_id AND m.posting_group_id=e.posting_group_id
    JOIN finbridge_inbox_fact f ON f.tenant_id=m.tenant_id AND f.org_id=m.org_id AND f.source_fact_ref=m.source_fact_ref
    WHERE x.org_id=$2 AND x.id=$3 AND x.book_code='RSBU' AND f.tenant_id=$1
)
