WHERE b.org_id = ?1
  AND (?2 IS NULL OR b.id = ?2)
  AND b.id IN (
      SELECT l.batch_id FROM fin_settlement_leg l
      WHERE l.org_id = ?1 AND l.open_item_id = ?3
  )
  -- Unary `+` keeps the planner on the per-item leg index: one item has a handful of batches,
  -- so sorting them beats walking the organization's whole creation-order index.
  AND (+b.created_at, b.id) > (?4, ?5)
ORDER BY +b.created_at ASC, b.id COLLATE BINARY ASC
LIMIT ?6;
