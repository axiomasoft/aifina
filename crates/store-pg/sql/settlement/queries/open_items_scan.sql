WHERE oi.org_id = $1
  AND ($2::TEXT IS NULL OR oi.book_code = $2)
  AND ($3::TEXT IS NULL OR oi.party_id = $3)
  AND ($4::TEXT IS NULL OR oi.contract_id = $4)
  AND ($5::TEXT IS NULL OR oi.currency = $5)
  AND ($6::TEXT IS NULL OR oi.status = $6)
  AND ($7::TEXT IS NULL OR oi.id = $7)
  AND (oi.economic_date, oi.id) > ($8::TEXT, $9::TEXT)
ORDER BY oi.economic_date ASC, oi.id COLLATE "C" ASC
LIMIT $10;
