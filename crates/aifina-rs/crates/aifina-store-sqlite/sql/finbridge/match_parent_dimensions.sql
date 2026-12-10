SELECT f.id FROM finbridge_inbox_fact f
WHERE f.tenant_id=$1 AND f.org_id=$2 AND f.source_fact_ref=$3
  AND EXISTS (
    SELECT 1 FROM fin_journal_entry e JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id
    WHERE e.org_id=f.org_id AND e.posting_group_id=f.posting_group_id AND e.book_code='RSBU'
      AND l.party_id=$4 AND COALESCE(l.contract_id,'')=$5 AND l.currency=$6
  )
