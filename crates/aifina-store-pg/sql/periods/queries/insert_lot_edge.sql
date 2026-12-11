INSERT INTO fin_lot_lineage_edge(
    org_id,id,lot_id,edge_kind,from_node,to_node,qty_micro,account_code,
    mgmt_account_code,target_economic_date,source_entry_id,created_at_ms
) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)
