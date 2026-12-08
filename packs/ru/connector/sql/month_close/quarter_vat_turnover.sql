SELECT COALESCE(MAX(e.sequence), 0) AS last_sequence,
       COUNT(*) AS line_count,
       COUNT(*) FILTER (WHERE e.functional_currency <> $5) AS wrong_currency,
       CAST(COALESCE(SUM(CASE l.side
           WHEN 'credit' THEN l.base_amount_minor
           ELSE -l.base_amount_minor
       END), 0) AS BIGINT) AS balance
FROM fin_journal_entry e
JOIN fin_journal_line l ON l.org_id = e.org_id AND l.entry_id = e.id
JOIN fin_account_version av ON av.org_id = l.org_id AND av.id = l.account_version_id
WHERE e.org_id = $1 AND e.book_code = 'RSBU'
  AND e.posting_period BETWEEN $2 AND $3 AND av.code = $4
  AND e.close_run_id IS NULL AND e.entry_kind NOT IN ('month_close', 'year_reformation')
