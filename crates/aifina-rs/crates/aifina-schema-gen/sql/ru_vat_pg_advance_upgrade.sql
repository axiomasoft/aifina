DO $advance$
DECLARE
    ledger oid := pg_catalog.to_regclass('public.ru_vat_advance_ledger');
    cap oid := 'public.ru_vat_deduction_cap'::regclass;
    old_name name;
    current_check boolean;
BEGIN
    IF ledger IS NULL THEN
        {fresh_ledger}
        RETURN;
    END IF;
    LOCK TABLE ONLY public.ru_vat_advance_ledger IN SHARE UPDATE EXCLUSIVE MODE;
    -- The compiler just installed the same mutable, no-delete policy set on the cap.
    -- Compare catalog expressions using each policy's own relation for column resolution.
    IF NOT EXISTS (SELECT FROM pg_catalog.pg_class WHERE oid=ledger AND relkind='r'
           AND relowner='aifina_owner'::regrole AND relrowsecurity AND relforcerowsecurity)
       OR (SELECT count(*) FROM pg_catalog.pg_policy WHERE polrelid=ledger) <> 7
       OR (SELECT count(*) FROM pg_catalog.pg_policy actual
           JOIN pg_catalog.pg_policy expected ON expected.polname=actual.polname
           WHERE actual.polrelid=ledger AND expected.polrelid=cap
             AND expected.polname IN ('axg_tenant','axg_scope_select','axg_scope_insert',
                 'axg_scope_update','axg_scope_delete','axg_guard_tenant','axg_guard_scope')
             AND (actual.polcmd, actual.polpermissive, actual.polroles) =
                 (expected.polcmd, expected.polpermissive, expected.polroles)
             AND pg_catalog.pg_get_expr(actual.polqual,ledger) IS NOT DISTINCT FROM
                 pg_catalog.pg_get_expr(expected.polqual,cap)
             AND pg_catalog.pg_get_expr(actual.polwithcheck,ledger) IS NOT DISTINCT FROM
                 pg_catalog.pg_get_expr(expected.polwithcheck,cap)) <> 7 THEN
        RAISE EXCEPTION 'Unexpected ru_vat_advance_ledger FORCE RLS catalog';
    END IF;
    old_name := (SELECT c.conname FROM pg_constraint c
      JOIN pg_attribute a ON a.attrelid=c.conrelid AND a.attname='orig_vat_minor'
      WHERE c.conrelid=ledger AND c.contype='c' AND c.conkey=ARRAY[a.attnum]
        AND c.convalidated AND c.conenforced AND pg_get_expr(c.conbin,ledger,true)='orig_vat_minor > 0');
    SELECT c.contype='c' AND c.convalidated AND c.conenforced AND
        pg_get_expr(c.conbin,ledger,true) =
        'orig_vat_minor > 0 OR orig_vat_minor = 0 AND ledger_kind = ''RECEIVED_76AV''::text AND open_item_id IS NOT NULL'
      INTO current_check FROM pg_constraint c
      WHERE c.conrelid=ledger AND c.conname='ru_vat_advance_original_check';
    IF old_name IS NULL AND current_check THEN
        RETURN;
    END IF;
    IF old_name IS NULL OR current_check IS NOT NULL THEN
        RAISE EXCEPTION 'Unexpected ru_vat_advance_ledger original VAT CHECK';
    END IF;
    EXECUTE format('ALTER TABLE public.ru_vat_advance_ledger DROP CONSTRAINT %I',old_name);
    ALTER TABLE public.ru_vat_advance_ledger ADD {original_check} NOT VALID;
    ALTER TABLE public.ru_vat_advance_ledger VALIDATE CONSTRAINT ru_vat_advance_original_check;
END $advance$;
