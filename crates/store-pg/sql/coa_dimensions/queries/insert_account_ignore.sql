INSERT INTO public.fin_account
    (id, org_id, created_at, code, book_scope, kind, currency, opened_on)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
ON CONFLICT (org_id, book_scope, code) DO NOTHING;
