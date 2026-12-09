-- Keyset by account code. Period, party and contract stay residual checks: no fin_journal_line
-- index leads with them, and the read aggregates the org's sealed lines of one book anyway.
SELECT
    av.code AS account_code,
    e.book_code,
    CAST(COALESCE(SUM(CASE WHEN l.side = 'debit' THEN l.base_amount_minor ELSE 0 END), 0) AS BIGINT) AS turnover_dr,
    CAST(COALESCE(SUM(CASE WHEN l.side = 'credit' THEN l.base_amount_minor ELSE 0 END), 0) AS BIGINT) AS turnover_cr
FROM public.fin_journal_entry e
JOIN public.fin_entry_seal s ON s.org_id = e.org_id AND s.entry_id = e.id
JOIN public.fin_journal_line l ON l.org_id = e.org_id AND l.entry_id = e.id
JOIN public.fin_account_version av ON av.org_id = l.org_id AND av.id = l.account_version_id
WHERE e.org_id = $1
  AND e.book_code = $2
  AND e.functional_currency = $3
  AND ($4::TEXT IS NULL OR e.posting_period = $4)
  AND ($5::TEXT IS NULL OR l.party_id = $5)
  AND ($6::TEXT IS NULL OR l.contract_id = $6)
  AND av.code COLLATE "C" > $7::TEXT
GROUP BY av.code, e.book_code
ORDER BY av.code COLLATE "C" ASC
LIMIT $8;
