SELECT sum(CASE WHEN d.code=c.code THEN p.base_amount_minor ELSE 0 END),
       sum(CASE WHEN d.code=c.code THEN p.nu_amount_minor ELSE 0 END),
       sum(CASE WHEN d.code='20.01' AND c.code='94' THEN p.base_amount_minor ELSE 0 END),
       sum(CASE WHEN d.code='20.01' AND c.code='94' THEN p.nu_amount_minor ELSE 0 END),
       sum(CASE WHEN c.code LIKE '68.%' THEN p.base_amount_minor ELSE 0 END)
FROM fin_journal_corr_pair p
JOIN fin_entry_seal s ON s.org_id=p.org_id AND s.entry_id=p.entry_id
JOIN fin_account_version d ON d.org_id=p.org_id AND d.id=p.debit_account_ver_id
JOIN fin_account_version c ON c.org_id=p.org_id AND c.id=p.credit_account_ver_id
WHERE p.entry_id=?1 AND p.book_code='RSBU'
