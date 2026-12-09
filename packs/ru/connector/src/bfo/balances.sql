WITH entries AS (
    SELECT v.code, e.functional_currency, e.posting_period, CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE -l.base_amount_minor END AS signed_minor
    FROM fin_journal_entry e
    JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
    JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id
    JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id
    WHERE e.org_id=$1 AND e.book_code='RSBU' AND e.posting_period<=$2
)
SELECT code, CAST(SUM(signed_minor) AS TEXT) AS current,
    CAST(SUM(CASE WHEN posting_period<=$3 THEN signed_minor ELSE 0 END) AS TEXT) AS prior,
    CAST(SUM(CASE WHEN posting_period<=$4 THEN signed_minor ELSE 0 END) AS TEXT) AS opening,
    CAST(MAX(CASE WHEN functional_currency<>'RUB' THEN 1 ELSE 0 END) AS TEXT) AS currency_mismatch,
    CAST(MAX(CASE WHEN posting_period>$4 AND signed_minor<0 THEN 1 ELSE 0 END) AS TEXT) AS has_decrease
FROM entries GROUP BY code ORDER BY code
