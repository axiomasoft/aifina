SELECT posting_group_id, entry_id, line_id, open_item_id, fx_revaluation_id,
    CAST(cursor_seq AS TEXT) AS cursor_seq
FROM finbridge_posting_provenance
WHERE tenant_id=$1
  AND org_id=$2
  AND source_fact_ref=$3
  AND cursor_seq<=$4
  AND effect_version<=$5
ORDER BY id
