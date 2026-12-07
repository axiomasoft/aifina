SELECT
    COALESCE(SUM(CASE WHEN l.side = 'debit' THEN l.amount_minor ELSE -l.amount_minor END), 0)::BIGINT AS f_m,
    COALESCE(SUM(CASE WHEN l.side = 'debit' THEN l.base_amount_minor ELSE -l.base_amount_minor END), 0)::BIGINT AS bu_m,
    COALESCE(SUM(CASE
        WHEN e.entry_kind = 'fx_revaluation' OR (e.reversal_of_id IS NOT NULL AND EXISTS (
            SELECT 1 FROM public.fin_journal_entry o WHERE o.org_id = e.org_id AND o.id = e.reversal_of_id AND o.entry_kind = 'fx_revaluation'
        )) THEN (CASE WHEN l.side = 'debit' THEN l.nu_amount_minor ELSE -l.nu_amount_minor END)
        ELSE (CASE WHEN l.side = 'debit' THEN l.base_amount_minor ELSE -l.base_amount_minor END)
    END), 0)::BIGINT AS nu_m,
    MIN(e.functional_currency) AS func_ccy,
    COUNT(DISTINCT e.functional_currency)::BIGINT AS distinct_fc
FROM public.fin_journal_line l
JOIN public.fin_journal_entry e ON e.org_id = l.org_id AND e.id = l.entry_id
JOIN public.fin_entry_seal s ON s.org_id = e.org_id AND s.entry_id = e.id
JOIN public.fin_account_version av ON av.org_id = l.org_id AND av.id = l.account_version_id
JOIN public.fin_account a ON a.org_id = av.org_id AND a.id = av.account_id
WHERE l.org_id = $1 AND e.book_code = $2 AND a.code = $3 AND l.currency = $4 AND e.economic_date <= $5;
