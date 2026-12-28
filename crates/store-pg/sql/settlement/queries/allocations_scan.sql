WHERE a.org_id = $1
  AND ($2::TEXT IS NULL OR a.id = $2)
  AND (a.created_at, a.id) > ($3::BIGINT, $4::TEXT)
ORDER BY a.created_at ASC, a.id COLLATE "C" ASC
LIMIT $5;
