SELECT org_id || ':' || book_scope || ':' || code
FROM fin_account
GROUP BY org_id, book_scope, code
HAVING COUNT(*) > 1
LIMIT 1;
