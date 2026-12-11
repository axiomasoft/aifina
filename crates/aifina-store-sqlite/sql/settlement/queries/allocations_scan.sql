WHERE a.org_id = ?1
  AND (?2 IS NULL OR a.id = ?2)
  AND (a.created_at, a.id) > (?3, ?4)
ORDER BY a.created_at ASC, a.id COLLATE BINARY ASC
LIMIT ?5;
