INSERT INTO finbridge_posting_provenance (tenant_id, org_id, id, source_fact_ref, cursor_seq, effect_version,
    posting_group_id, entry_id, line_id, open_item_id, fx_revaluation_id)
SELECT f.tenant_id, f.org_id, $3, f.source_fact_ref, $6, $7, e.posting_group_id, e.id, l.id, l.open_item_id,
    NULLIF($8,'')
FROM finbridge_inbox_fact f
JOIN fin_journal_line l ON l.org_id=f.org_id
  AND l.id=$5
JOIN fin_journal_entry e ON e.org_id=l.org_id
  AND e.id=l.entry_id
JOIN fin_entry_seal s ON s.org_id=e.org_id
  AND s.entry_id=e.id
WHERE f.tenant_id=$1
  AND f.org_id=$2
  AND f.source_fact_ref=$4
  AND f.cursor_seq <= $6
  AND ($8 = '' OR EXISTS (
      SELECT 1 FROM fin_fx_revaluation x
      WHERE x.org_id = e.org_id AND x.id = $8 AND (x.bu_entry_id = e.id OR x.nu_entry_id = e.id)
  ))
