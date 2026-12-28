SELECT
    EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'public.fin_account_version'::regclass
          AND conname = 'fk_fin_account_version_account_code'
    )
    AND to_regclass('public.fin_coa_profile') IS NOT NULL
    AND to_regclass('public.fin_dimension_set') IS NOT NULL
    AND to_regclass('public.fin_dimension_set_entry') IS NOT NULL;
