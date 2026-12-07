INSERT INTO public.fin_settlement_account_role (org_id, role_code, book_scope, account_code, updated_at)
VALUES ($1, $2, $3, $4, $5)
ON CONFLICT (org_id, role_code) DO UPDATE SET
    book_scope = EXCLUDED.book_scope,
    account_code = EXCLUDED.account_code,
    updated_at = EXCLUDED.updated_at;
