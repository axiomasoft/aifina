-- Keyset by account code over the sealed lines of one book and currency. One statement per index
-- path (`BalancesAccess`): the driving filter is a plain equality, the other two stay residual.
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
