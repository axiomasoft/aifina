  AND ($4::TEXT IS NULL OR e.posting_period = $4)
  AND ($5::TEXT IS NULL OR l.party_id = $5)
  AND ($6::TEXT IS NULL OR l.contract_id = $6)
