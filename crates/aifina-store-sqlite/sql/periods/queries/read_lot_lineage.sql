SELECT edge_kind,from_node,to_node,qty_micro,account_code,mgmt_account_code,target_economic_date
FROM fin_lot_lineage_edge WHERE org_id=?1 AND lot_id=?2 ORDER BY created_at_ms ASC,id ASC
