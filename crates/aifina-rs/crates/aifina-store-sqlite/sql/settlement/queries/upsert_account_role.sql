INSERT INTO fin_settlement_account_role (org_id, role_code, book_scope, account_code, updated_at)
VALUES (?1, ?2, ?3, ?4, ?5)
ON CONFLICT (org_id, role_code) DO UPDATE SET
    book_scope = excluded.book_scope,
    account_code = excluded.account_code,
    updated_at = excluded.updated_at;
