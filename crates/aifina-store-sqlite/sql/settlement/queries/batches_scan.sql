WHERE b.org_id = ?1
  AND (?2 IS NULL OR b.id = ?2)
  AND (?3 IS NULL OR EXISTS (
      SELECT 1 FROM fin_settlement_leg l
      WHERE l.org_id = b.org_id AND l.batch_id = b.id AND l.open_item_id = ?3))
  AND (b.created_at, b.id) > (?4, ?5)
ORDER BY b.created_at ASC, b.id COLLATE BINARY ASC
LIMIT ?6;
