-- CoA & Dimensions Data Plane Migration Part 1/3 (SQLite STRICT):
-- Switches `fin_account` unique index from `(org_id, code)` to `(org_id, book_scope, code)`
-- and installs `(org_id, id, code)` identity-code index.
-- Note: pre-flight conflict checks and additive `ALTER TABLE ADD COLUMN` statements run atomically
-- inside the active `BEGIN IMMEDIATE` transaction right before this script.

DROP INDEX IF EXISTS fin_account_org_code_uq;
CREATE UNIQUE INDEX IF NOT EXISTS fin_account_org_book_code_uq
    ON fin_account (org_id, book_scope, code);
CREATE UNIQUE INDEX IF NOT EXISTS fin_account_org_id_code_uq
    ON fin_account (org_id, id, code);
