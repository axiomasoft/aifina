ALTER ROLE aifina_migrator PASSWORD 'seller_migrate';
GRANT SET ON PARAMETER session_replication_role TO aifina_migrator WITH GRANT OPTION;
ALTER VIEW fin_posting_line OWNER TO aifina_owner;
ALTER VIEW journal_schema_version OWNER TO aifina_owner;
ALTER VIEW settlement_schema_version OWNER TO aifina_owner;
ALTER VIEW fx_revaluation_schema_version OWNER TO aifina_owner;
ALTER VIEW hr_staffing_over_capacity OWNER TO aifina_owner;
ALTER FUNCTION axioma.tax_check_posting_period() OWNER TO aifina_owner;
ALTER FUNCTION axioma.fn_ru_vat_advance_ledger_guard() OWNER TO aifina_owner;
ALTER FUNCTION axioma.fn_ru_vat_book_period_lock_guard() OWNER TO aifina_owner;
ALTER FUNCTION axioma.fn_ru_vat_deduction_cap_guard() OWNER TO aifina_owner;
GRANT SELECT ON tax_period_lock TO aifina_migrator;

-- Concurrent commands can wait behind a cold, unoptimized WASM compilation.
-- Scope the contention window to this disposable database and its runtime role.
DO $$ BEGIN
    EXECUTE format('ALTER ROLE aifina_runtime IN DATABASE %I SET lock_timeout = ''4500ms''', current_database());
END $$;
