SELECT d.code AS debit, c.code AS credit,
    CAST(SUM(CASE WHEN e.posting_period>$3 THEN p.base_amount_minor ELSE 0 END) AS TEXT) AS current,
    CAST(SUM(CASE WHEN e.posting_period<=$3 THEN p.base_amount_minor ELSE 0 END) AS TEXT) AS prior
FROM fin_journal_entry e
JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
JOIN fin_journal_corr_pair p ON p.org_id=e.org_id AND p.entry_id=e.id
JOIN fin_account_version d ON d.org_id=p.org_id AND d.id=p.debit_account_ver_id
JOIN fin_account_version c ON c.org_id=p.org_id AND c.id=p.credit_account_ver_id
WHERE e.org_id=$1 AND e.book_code=$5 AND e.posting_period>$4 AND e.posting_period<=$2
GROUP BY d.code,c.code ORDER BY d.code,c.code
