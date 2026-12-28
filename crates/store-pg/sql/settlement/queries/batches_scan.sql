WHERE b.org_id = $1
  AND ($2::TEXT IS NULL OR b.id = $2)
  AND (
      $3::TEXT IS NULL OR EXISTS (
          SELECT 1 FROM public.fin_settlement_leg l
          WHERE l.org_id = b.org_id AND l.batch_id = b.id AND l.open_item_id = $3
      )
  )
  AND (b.created_at, b.id) > ($4::BIGINT, $5::TEXT)
ORDER BY b.created_at ASC, b.id COLLATE "C" ASC
LIMIT $6;
