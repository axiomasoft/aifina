SELECT role_code, book_scope, account_code
FROM public.fin_settlement_account_role
WHERE org_id = $1
ORDER BY role_code COLLATE "C" ASC;
